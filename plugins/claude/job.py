#!/usr/bin/env python3
"""job.py: one bridlework job from a repo folder, a line of text, the files that may change and a check command.

  python3 job.py new <name> --repo <folder> --job "<one line>" --files <path>... --check "<command>" [--stays-green]

A path in --files counts from the top of the repo; a folder covers what is in it. The check runs in a fresh copy of the repo.
--stays-green is for a check that passes already, such as a test suite. A job lives in ~/bridlework-jobs/<name>.
job.py itself changes no file or branch of your repo and no Claude settings. Exit 0: done. 2: refused, or it could not run.
"""
import argparse, json, os, re, shutil, signal, subprocess, sys, time

HERE = os.path.dirname(os.path.realpath(__file__))
ENGINE = os.path.join(os.path.dirname(os.path.dirname(HERE)), "bin", "harness")
JOBS = os.path.join(os.path.expanduser("~"), "bridlework-jobs")
MINUTES = 10
# Left out: the caller's variables that start with GIT_ or HARNESS_. With GIT_OPTIONAL_LOCKS=0, git status writes no index.
ENV = dict({k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "HARNESS_"))}, GIT_OPTIONAL_LOCKS="0")
STOP = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
STATE = {"hold": False, "seen": False}


class No(Exception):
    pass


def calm():
    """From here on a stop signal changes nothing, so that the end of the call runs whole."""
    STATE["hold"] = True  # for a stop between these lines
    for s in STOP:
        signal.signal(s, signal.SIG_IGN)


def stop(*_):
    """The first stop signal ends the call; during a hold it is kept until the hold is over."""
    STATE["seen"] = True
    if not STATE["hold"]:
        calm()
        sys.exit(2)


def end(p):
    """p leads a process group of its own. That group is killed here, and waited for up to 10 seconds."""
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        p.kill()  # p has ended already
    p.wait()
    for _ in range(200):  # 10 seconds at most; a child started late gets the signal too
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except ProcessLookupError:
            return
        except PermissionError:  # on macOS also for a dead child that is not collected yet
            pass
        time.sleep(0.05)


def run(args, **kw):
    """Runs one child in a process group of its own, so that end() also reaches what the child started in that group."""
    data, limit = kw.pop("input", None), kw.pop("timeout", None)
    STATE["hold"] = True  # until p is known, so that a stop reaches the child too
    p = subprocess.Popen(args, stdin=subprocess.PIPE if data is not None else subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                         env=kw.pop("env", ENV), start_new_session=True, **kw)
    try:
        STATE["hold"] = False
        if STATE["seen"]:
            stop()
        out, _ = p.communicate(data, timeout=limit)
    except BaseException:  # the time limit, or a stop
        calm()
        raise
    finally:
        end(p)
    return subprocess.CompletedProcess(args, p.returncode, out)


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


def guard_env(name):
    d = folder(name)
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
    try:
        r = run([work + "/gates/" + args.name + ".sh"], cwd=work, timeout=MINUTES * 60)
    except subprocess.TimeoutExpired:
        raise No("the check ran over %d minutes. Give a shorter one." % MINUTES)
    text = tail(r.stdout.decode("utf-8", "replace"))
    if r.returncode in (126, 127) or r.returncode < 0:
        raise No("the check could not run to its end:\n%s    It runs in a fresh copy of the repo: what git does not hold, such as installed packages, is not there." % text)
    if args.stays_green and r.returncode != 0:
        raise No("the check fails before any change, so --stays-green does not fit:\n" + text)
    if not args.stays_green and r.returncode == 0:
        raise No("the check passes before any change, so it cannot show that the job is done. Give a check that fails now, or add --stays-green for one that must go on passing, such as a test suite.")
    left = changed(work)
    if left:
        raise No("the check writes files that git sees (%s). A new file: name it in the repo's .gitignore and commit that. A file git holds: the check must leave it as it was." % ", ".join(e[3:] for e in left[:5]))
    return text


def ask_hook(name, path):
    r = run(["bash", HERE + "/path-restriction-hook.sh"], input=json.dumps({"tool_name": "Edit", "tool_input": {"file_path": path}}).encode(), env=guard_env(name))
    return r.returncode, r.stdout.decode("utf-8", "replace").strip()


def fill(d, args, repo, who, files):
    work, name = d + "/work", args.name
    for sub in ("res", "caps"):
        os.mkdir(os.path.join(d, sub))
    git(d, "clone", "-q", "-o", "origin", "--", repo, work)
    git(work, "remote", "remove", "origin")
    git(work, "config", "user.name", who[0])
    git(work, "config", "user.email", who[1])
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
    yes, no = ask_hook(name, inside), ask_hook(name, work + "/gates/path-map.json")
    if yes[0] != 0 or no != (2, "refused: the edit is outside the declared scope"):
        raise No("the guard did not answer as it should (%s; %s)." % (yes[1] or yes[0], no[1] or no[0]))
    base = git(work, "rev-parse", "HEAD").strip()
    text = first_run(work, args)
    # Written last, after the guard and the check.
    put(d + "/job.json", json.dumps({"repo": repo, "start": start, "base": base, "files": files, "job": args.job, "check": args.check}) + "\n")
    return text


def unlock(p):
    """Gives the owner read, write and entry rights on this folder and on the folders in it."""
    os.chmod(p, (os.stat(p).st_mode & 0o777) | 0o700)
    for n in os.listdir(p):
        q = os.path.join(p, n)
        if not os.path.islink(q) and os.path.isdir(q):
            unlock(q)


def remove(d):
    """The folder of a call that did not end well goes. Returns False while something of it is still there."""
    calm()  # a stop that comes now must not break this off
    try:
        if os.path.islink(d):  # not the folder of this call any more: the link goes, not what it leads to
            os.unlink(d)
        else:
            shutil.rmtree(d, ignore_errors=True)
            if os.path.lexists(d):  # as after a check that took the write rights from a folder
                unlock(d)
                shutil.rmtree(d)
    except (OSError, RecursionError):
        pass
    return not os.path.lexists(d)


def new(args):
    d = folder(args.name)
    for what, v in (("--job", args.job), ("--check", args.check)):
        if not v.strip() or any(ord(c) < 32 or ord(c) == 127 for c in v):
            raise No("%s must be one line, not blank, with no tab." % what)
    if not os.access(ENGINE, os.X_OK):
        raise No("the engine is not at %s, or it cannot be started. Install it again." % ENGINE)
    repo, who = look_at_repo(args.repo)
    files = scope_of(repo, args.files)
    if os.path.lexists(d) or git(repo, "rev-parse", "-q", "--verify", "refs/heads/bridlework-" + args.name, ok=False):
        raise No("the job name %s is in use (its folder, or a branch bridlework-%s in the repo). Take another name." % (args.name, args.name))
    os.makedirs(JOBS, exist_ok=True)
    for s in STOP:  # on these the folder goes too
        signal.signal(s, stop)
    STATE["hold"] = True  # the first run() in fill() ends it
    os.mkdir(d)
    try:
        text = fill(d, args, repo, who, files)
        calm()  # the job is made: it stays
    except BaseException as e:
        if not remove(d):
            raise No("%sThe job folder %s is still there, so the name %s is in use until you remove it by hand."
                     % ("" if isinstance(e, (SystemExit, KeyboardInterrupt)) else "%s\n" % e, d, args.name))
        raise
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
