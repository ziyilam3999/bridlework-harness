#!/usr/bin/env python3
"""job.py: one bridlework job from a repo folder, a line of text, the files that may change and a check command.

  python3 job.py new <name> --repo <folder> --job "<one line>" --files <path>... --check "<command>" [--stays-green]

A path in --files counts from the top of the repo; a folder covers what is in it. The check runs in a fresh copy of the repo.
--stays-green is for a check that passes already, such as a test suite. A job lives in ~/bridlework-jobs/<name>.
A folder .new-... beside the jobs is of a call that still runs or could not clean up; with no call running, it can be removed.
job.py itself changes no file or branch of your repo and no Claude settings. Exit 0: done. 2: refused, or it could not run.
"""
import argparse, json, os, re, shutil, signal, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.realpath(__file__))
ENGINE = os.path.join(os.path.dirname(os.path.dirname(HERE)), "bin", "harness")
JOBS = os.path.join(os.path.expanduser("~"), "bridlework-jobs")
MINUTES = 10
# Left out: the caller's variables that start with GIT_ or HARNESS_. With GIT_OPTIONAL_LOCKS=0, git status writes no index.
ENV = dict({k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "HARNESS_"))}, GIT_OPTIONAL_LOCKS="0")
STOP = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT)


class No(Exception):
    pass


def deaf():
    for s in STOP:
        signal.signal(s, signal.SIG_IGN)


def stop(*_):
    """The first stop signal ends the call; the next ones do not break off its clean-up."""
    deaf()
    sys.exit(2)


def run(args, **kw):
    if "input" not in kw:
        kw["stdin"] = subprocess.DEVNULL
    return subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=kw.pop("env", ENV), **kw)


def git(where, *args, ok=True, **kw):
    r = run(["git", "-C", where, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false"] + list(args), **kw)
    text = r.stdout.decode("utf-8", "surrogateescape")
    if r.returncode != 0 and ok:
        raise No("git %s did not work in %s: %s" % (args[0], where, text.strip()[-300:]))
    return text if r.returncode == 0 else None


def changed(where):
    return [e for e in git(where, "status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all").split("\0") if e]


def tail(text):
    return "".join("    | %s\n" % l for l in (text.strip() or "(it printed nothing)").split("\n")[-12:])


def folder(name):
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", name):
        raise No("a job name is 1 to 40 small letters, digits and hyphens, no hyphen first, such as fix-greeting.")
    return os.path.join(JOBS, name)


def guard_env(d):
    return dict(ENV, HARNESS_BIN=ENGINE, HARNESS_TICKET_FILE=d + "/ticket.json", HARNESS_SCOPE_FILE=d + "/scope.txt", HARNESS_REPO_MAP="repo=" + d + "/work",
                HARNESS_RESULT_DIR=d + "/res", HARNESS_CAPS_DIR=d + "/caps", HARNESS_EVENT_LOG=d + "/events.jsonl")


def scope_of(repo, files):
    out = []
    for p in files:
        parts = (p[:-1] if p.endswith("/") else p).split("/")
        if re.search(r'[\x00-\x1f\x7f\\*?\[\]"]', p) or p.startswith("#") or p != p.strip() or any(c in ("", ".", "..") or c.lower() in (".git", ".claude") for c in parts):
            raise No("%r cannot be in --files: name a file or a folder from the top of the repo, with no wildcard, double quote or backslash, no # in front and no space at an end, and not .git or .claude." % p)
        if parts[0].lower() == "gates":
            raise No("%r cannot be in --files: the job keeps its check in a folder of that name." % p)
        full = os.path.join(repo, *parts)
        if os.path.realpath(full) != full:
            raise No("%r is a link or lies behind one: name what it leads to, if that is in the repo." % p)
        if p.endswith("/") and os.path.isfile(full):
            raise No("%r is a file: leave out the / at its end." % p)
        if os.path.exists(full) and not git(repo, "--literal-pathspecs", "ls-files", "--", "/".join(parts)):
            raise No("%r is there, but git does not hold it under this name. Look at the capital letters, at .gitignore and for an empty folder." % p)
        p = "/".join(parts) + ("/" if p.endswith("/") or os.path.isdir(os.path.join(repo, p)) else "")
        if p not in out:
            out.append(p)
    return out


def look_at_repo(path):
    repo = os.path.realpath(os.path.expanduser(path))
    top = git(repo, "rev-parse", "--show-toplevel", ok=False) if os.path.isdir(repo) else None
    if top is None:
        raise No("%s is not a git repo with files that git can work in. Make one with git init or git clone." % repo)
    top = os.path.realpath(top.rstrip("\n"))
    if top != repo:
        raise No("%s is not the top folder of a repo as git names it. Give the top folder: %s" % (repo, top))
    if git(repo, "rev-parse", "-q", "--verify", "HEAD", ok=False) is None:
        raise No("%s has no commit yet. Make a first commit, then run this again." % repo)
    dirty = changed(repo)
    if dirty:
        raise No("%s has changes that are not committed (%s). Commit them or put them away, then run this again." % (repo, ", ".join(e[3:] for e in dirty[:5])))
    if "160000 commit" in git(repo, "ls-tree", "-r", "HEAD"):
        raise No("%s holds a git submodule; a job cannot run there." % repo)
    if any(n.lower() == "gates" for n in git(repo, "ls-tree", "-z", "--name-only", "HEAD").split("\0")):
        raise No('%s has a folder "gates" of its own, or a file of that name. For such a folder, use the part "Your first job of your own" of docs/install.md.' % repo)
    who = [(git(repo, "config", k, ok=False) or "").strip() for k in ("user.name", "user.email")]
    if not all(who):
        raise No("git does not know your name or your email yet. Set both with git config --global user.name and user.email, then run this again.")
    return repo, who


def first_run(work, args):
    """The check must run before the change: red for a job that mends something, green with --stays-green. Returns its last lines."""
    p = subprocess.Popen([work + "/gates/" + args.name + ".sh"], cwd=work, env=ENV, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
    try:
        out = p.communicate(timeout=MINUTES * 60)[0]
    except subprocess.TimeoutExpired:
        raise No("the check ran over %d minutes. Give a shorter one." % MINUTES)
    finally:
        try:
            os.killpg(p.pid, signal.SIGKILL)  # with what it started, but for a child in a group of its own
        except OSError:
            pass
    text = tail(out.decode("utf-8", "replace"))
    if p.returncode in (126, 127) or p.returncode < 0:
        raise No("the check could not run to its end:\n%s    It runs in a fresh copy of the repo: what git does not hold, such as installed packages, is not there." % text)
    if args.stays_green and p.returncode != 0:
        raise No("the check fails before any change, so --stays-green does not fit:\n" + text)
    if not args.stays_green and p.returncode == 0:
        raise No("the check passes before any change, so it cannot show that the job is done. Give a check that fails now, or add --stays-green for one that must go on passing, such as a test suite.")
    left = changed(work)
    if left:
        raise No("the check writes files that git sees (%s). A new file: name it in the repo's .gitignore and commit that. A file git holds: the check must leave it as it was." % ", ".join(e[3:] for e in left[:5]))
    return text


def ask_hook(d, path):
    r = run(["bash", HERE + "/path-restriction-hook.sh"], input=json.dumps({"tool_name": "Edit", "tool_input": {"file_path": path}}).encode(), env=guard_env(d))
    return r.returncode, r.stdout.decode("utf-8", "replace").strip()


def copy(source, to, who):
    """A clone with no remote and with the user's git name: the work copy and the copy the check is tried in are made alike."""
    git(os.path.dirname(to), "clone", "-q", "-o", "origin", "--", source, to)
    git(to, "remote", "remove", "origin")
    git(to, "config", "user.name", who[0])
    git(to, "config", "user.email", who[1])


def fill(d, args, repo, who, files):
    os.mkdir(d)
    work, name = d + "/work", args.name
    for sub in ("res", "caps"):
        os.mkdir(os.path.join(d, sub))
    copy(repo, work, who)
    start = git(work, "rev-parse", "HEAD").strip()
    os.mkdir(work + "/gates")

    def put(path, text):
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)

    put(work + "/gates/" + name + ".sh", "#!/bin/sh\n" + args.check + "\n")
    os.chmod(work + "/gates/" + name + ".sh", 0o755)
    put(work + "/gates/" + name + ".json", json.dumps({"id": name, "program": "gates/" + name + ".sh", "args": [], "timeout_ms": MINUTES * 60000,
                                                     "max_output_bytes": 65536, "both_ends": not args.stays_green}) + "\n")
    put(work + "/gates/path-map.json", json.dumps({p.rstrip("/"): [name] for p in files}, ensure_ascii=False) + "\n")
    git(work, "add", "-f", "gates")
    git(work, "commit", "-q", "-m", "the check of job " + name)
    put(d + "/scope.txt", "ticket=%s\n%s\n" % (name, "\n".join(files)))
    put(d + "/ticket.json", json.dumps({"id": name, "repo_id": "repo", "title": args.job, "group": "job", "size": "S", "objective": args.job, "acceptance_criteria": ["the check passes"],
                                        "dependencies": [], "risk": "normal", "owner_role": "execution_verification", "evidence_links": []}, ensure_ascii=False) + "\n")
    inside = work + "/" + files[0] + ("a-file" if files[0].endswith("/") else "")
    yes, no = ask_hook(d, inside), ask_hook(d, work + "/gates/path-map.json")
    if yes[0] != 0 or no != (2, "refused: the edit is outside the declared scope"):
        raise No("the guard did not answer as it should (%s; %s)." % (yes[1] or yes[0], no[1] or no[0]))
    base = git(work, "rev-parse", "HEAD").strip()
    # The check is tried in a copy that is thrown away.
    copy(work, d + "-try", who)
    text = first_run(d + "-try", args)
    put(d + "/job.json", json.dumps({"repo": repo, "start": start, "base": base, "files": files, "job": args.job, "check": args.check}) + "\n")
    return text


def new(args):
    d = folder(args.name)
    for what, v in (("--job", args.job), ("--check", args.check)):
        if not v.strip() or any(ord(c) < 32 or ord(c) == 127 for c in v):
            raise No("%s must be one line, not blank, with no tab." % what)
    if not os.access(ENGINE, os.X_OK):
        raise No("the engine is not at %s, or it cannot be started. Install it again." % ENGINE)
    used = "the job name %s is in use (its folder, or a branch bridlework-%s in the repo). Take another name." % (args.name, args.name)
    repo, who = look_at_repo(args.repo)
    files = scope_of(repo, args.files)
    if os.path.lexists(d) or git(repo, "rev-parse", "-q", "--verify", "refs/heads/bridlework-" + args.name, ok=False):
        raise No(used)
    os.makedirs(JOBS, exist_ok=True)
    for s in STOP:
        signal.signal(s, stop)
    # Made under another name and renamed when all is well: what is left of a call that was stopped never takes the job's name.
    tmp = tempfile.mkdtemp(prefix=".new-", dir=JOBS)
    try:
        text = fill(tmp + "/job", args, repo, who, files)
        deaf()  # from here on a stop changes nothing
        try:
            os.rename(tmp + "/job", d)
        except OSError:
            if os.path.lexists(d):  # another call with this name was faster
                raise No(used)
            raise
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    shown = ", ".join(p + ("" if os.path.exists(os.path.join(repo, p)) else " (new)") for p in files)
    print("Job %s is ready. Its repo: %s\n  Files that may be edited: %s\n  Work copy: %s/work" % (args.name, repo, shown, d))
    print("  The check %s before the change:\n%s" % ("passes" if args.stays_green else "fails, as it should,", text), end="")
    print("  Path hook tried on two paths: the listed one goes through, the other one is refused.")


def main():
    p = argparse.ArgumentParser(prog="job.py", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter, usage=argparse.SUPPRESS, allow_abbrev=False)
    sub = p.add_subparsers(dest="verb", required=True, metavar="new")
    for verb in ("new",):
        s = sub.add_parser(verb, allow_abbrev=False)
        s.add_argument("name")
        if verb == "new":
            for o in ("--repo", "--job", "--check"):
                s.add_argument(o, required=True)
            s.add_argument("--files", required=True, nargs="+")
            s.add_argument("--stays-green", action="store_true")
    args = p.parse_args()
    try:
        return new(args) or 0
    except (No, OSError, UnicodeError) as e:
        print("Stopped: %s" % e, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
