#!/usr/bin/env python3
"""job.py: one bridlework job from a repo folder, a line of text, the files that may change and a check command.

  python3 job.py new <name> --repo <folder> --job "<one line>" --files <path>... --check "<command>" [--stays-green]
  python3 job.py open <name> [options]          open Claude Code on the job, with the guard on
  python3 job.py check <name>                   run the check; say passed or not
  python3 job.py remove <name>                  remove a job; refused while work is seen in it that its repo does not hold
  python3 job.py remove-old                     list what is named bridlework.old... in your home folder
  python3 job.py remove-old <folder>            remove that one

A path in --files counts from the top of the repo; a folder covers what is in it. new tries the check in a fresh copy of the repo.
--stays-green is for a check that passes already, such as a test suite. A job lives in ~/bridlework-jobs/<name>.
remove wants the work in the commit checked out in the repo, or the passed result merged there.
It does not see, and removes: files that git ignores and that neither --files nor git status names, and an edit that only puts files back to the start of the job or takes out what the job added.
A folder .new-... beside the jobs is of a call that still runs or could not clean up; with no call running, it can be removed.
When the check has passed, your repo gets one new branch, bridlework-<name>. job.py itself changes no Claude settings.
Exit 0: done or passed. 1: the check has not passed. 2: refused, or it could not run or not finish. After open has started claude, the exit code is claude's.
Options of open, handed on to claude: --model, --permission-mode, --output-format (each with a value), -p, --print, --verbose, -c, --continue.
"""
import argparse, fcntl, json, os, re, shlex, shutil, signal, subprocess, sys, tempfile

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
    return subprocess.run(args, stdout=subprocess.PIPE, stderr=kw.pop("stderr", subprocess.STDOUT), env=kw.pop("env", ENV), **kw)


def git(where, *args, ok=True, conf=(), **kw):
    r = run(["git", "-C", where, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", *conf, *args], **kw)
    text = r.stdout.decode("utf-8", "surrogateescape")
    if r.returncode != 0 and ok:
        raise No("git %s did not work in %s: %s" % (args[0], where, text.strip()[-300:]))
    return text if r.returncode == 0 else None


def changed(where, **kw):
    return [e for e in git(where, "status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all", **kw).split("\0") if e]


def tail(text):
    return "".join("    | %s\n" % l for l in (text.strip() or "(it printed nothing)").split("\n")[-12:])


def line(*args):
    return " ".join(shlex.quote(a) for a in ("python3", os.path.join(HERE, "job.py")) + args)


def folder(name):
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", name):
        raise No("a job name is 1 to 40 small letters, digits and hyphens, no hyphen first, such as fix-greeting.")
    return os.path.join(JOBS, name)


def guard_env(d):
    return dict(ENV, HARNESS_BIN=ENGINE, HARNESS_TICKET_FILE=d + "/ticket.json", HARNESS_SCOPE_FILE=d + "/scope.txt", HARNESS_REPO_MAP="repo=" + d + "/work",
                HARNESS_RESULT_DIR=d + "/res", HARNESS_CAPS_DIR=d + "/caps", HARNESS_EVENT_LOG=d + "/events.jsonl")


def load(name):
    try:
        with open(os.path.join(folder(name), "job.json"), encoding="utf-8") as f:
            j = json.load(f)
        return {k: j[k] for k in ("repo", "start", "base", "files", "job")}
    except (OSError, ValueError, KeyError, TypeError):
        raise No("there is no job named %s in %s, or its job.json cannot be read." % (name, JOBS))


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
    branch = git(repo, "symbolic-ref", "-q", "--short", "HEAD", ok=False)  # a clone of a detached HEAD can stand on a branch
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
    print("It starts from %s, commit %s." % ("branch " + branch.strip() if branch else "no branch (detached HEAD)", load(args.name)["start"][:12]))
    print("Job %s is ready. Its repo: %s\n  Files that may be edited: %s\n  Work copy: %s/work" % (args.name, repo, shown, d))
    print("  The check %s before the change:\n%s" % ("passes" if args.stays_green else "fails, as it should,", text), end="")
    print("  Path hook tried on two paths: the listed one goes through, the other one is refused.\n")
    print("Type this in a terminal to open Claude Code on the job, with the guard on:\n\n  %s\n" % line("open", args.name))
    print("After the edit, this line says passed or not:\n\n  %s" % line("check", args.name))


def look_at_options(more):
    """Refuses what is not on this list: other options of claude can switch the hooks off or leave the work copy."""
    rest = list(more)
    while rest:
        o = rest.pop(0)
        key, eq, value = o.partition("=")
        if key in ("--model", "--permission-mode", "--output-format"):
            value = value if eq else rest.pop(0) if rest else ""
            if value and not value.startswith("-"):
                continue
        elif o in ("-p", "--print", "--verbose", "-c", "--continue"):
            continue
        raise No("open cannot hand on %s. It takes --model, --permission-mode and --output-format, each with a value, and -p, --print, --verbose, -c and --continue." % o)


def open_job(args, more):
    look_at_options(more)
    j, work = load(args.name), folder(args.name) + "/work"
    if not shutil.which("claude"):
        raise No("there is no command named claude on the PATH. Install Claude Code, or add its folder to the PATH.")
    text = "The job: %s\nEdit only: %s\nTry the check with: ./gates/%s.sh\nWhen it passes, run this and tell me what it says: %s" % (j["job"], ", ".join(j["files"]), args.name, line("check", args.name))
    # These two of the caller would start claude without its hooks.
    env = {k: v for k, v in guard_env(folder(args.name)).items() if k not in ("CLAUDE_CODE_SIMPLE", "CLAUDE_CODE_SAFE_MODE")}
    os.chdir(work)
    sys.stdout.flush()
    os.execvpe("claude", ["claude", text, "--plugin-dir", HERE] + more, env)


def in_scope(path, files):
    return any(path == f or (f.endswith("/") and path.startswith(f)) for f in files)


def check(args):
    j, d = load(args.name), folder(args.name)
    work, branch = d + "/work", "bridlework-" + args.name
    merge = "It is on the branch %s of %s. To take it over, type:\n\n  %s" % (branch, j["repo"], " ".join(shlex.quote(a) for a in ("git", "-C", j["repo"], "merge", "refs/heads/" + branch)))
    lock = open(d + "/lock", "w")  # one check of a job at a time; the system frees it when this call ends or is killed
    fcntl.flock(lock, fcntl.LOCK_EX)
    if git(j["repo"], "rev-parse", "-q", "--verify", "refs/heads/" + branch, ok=False):
        mine = git(work, "rev-parse", "-q", "--verify", "refs/heads/bridlework-result", ok=False)
        if mine is None or git(j["repo"], "merge-base", "--is-ancestor", mine.strip(), "refs/heads/" + branch, ok=False) is None:
            raise No("%s has a branch %s that does not hold this job's result. Rename that branch, then run this again." % (j["repo"], branch))
        print("Job %s has passed already and is closed. A further change is a new job.\n%s" % (args.name, merge))
        return 0
    names = [e[3:] for e in changed(work)] + git(work, "diff", "--name-only", "-z", "--no-renames", j["base"], "HEAD", "--").split("\0")
    names = sorted({n for n in names if n})
    out = [n for n in names if not in_scope(n, j["files"])]
    if out:
        print("NOT PASSED: files outside the job were changed in the work copy: %s\nPut them back, then run this again. The work copy is %s" % (", ".join(out[:10]), work))
        return 1
    if not names:
        print("NOT PASSED: no change of a listed file was seen. A file that git ignores (.gitignore) is not seen. The work copy is %s" % work)
        return 1
    if changed(work):
        git(work, "add", "-A")
        git(work, "commit", "-q", "--cleanup=verbatim", "-m", j["job"])
    g = guard_env(folder(args.name))
    r = run([ENGINE, "ticket", "gate", g["HARNESS_TICKET_FILE"], "--repo-map", g["HARNESS_REPO_MAP"], "--base", j["base"], "--result-dir", g["HARNESS_RESULT_DIR"], "--caps-dir", g["HARNESS_CAPS_DIR"]])
    said = r.stdout.decode("utf-8", "replace")
    if re.search("reason=(replan-threshold|fix-round-cap)", said):
        print("NOT PASSED, and job %s is closed: too many runs did not pass. Find out why it fails, then start a new job.\nThe edits so far are in %s" % (args.name, work))
        return 1
    if r.returncode == 1 and "result=fail" in said:
        with open(os.path.join(d, "res", args.name + ".json"), encoding="utf-8") as f:
            print("NOT PASSED. The engine says:\n" + tail(json.load(f)["message"]), end="")
        if "the next run is refused" in said:
            print("This job is closed now: too many runs did not pass. Find out why it fails, then start a new job.\nThe edits so far are in %s" % work)
        else:
            print("Edit the work copy again, try the check there (./gates/%s.sh), then run this again. The job is closed when runs keep failing." % args.name)
        return 1
    passed = re.search(r"^ticket=%s head=(\S+) result=pass done=allowed$" % args.name, said, re.M)
    if r.returncode != 0 or not passed:
        raise No("the check could not be judged: " + said.strip()[-300:])
    # The passed files, without the job's own gates folder, as one commit on the commit the job started from.
    tree = "".join(e + "\0" for e in git(work, "ls-tree", "-z", passed.group(1)).split("\0") if e and not e.endswith("\tgates"))
    tree = git(work, "mktree", "-z", input=tree.encode("utf-8", "surrogateescape")).strip()
    # With the time of the passed commit, a second try makes the same commit again.
    when = git(work, "show", "-s", "--no-show-signature", "--format=%cI", passed.group(1)).strip()
    made = git(work, "commit-tree", tree, "-p", j["start"], "-m", j["job"], env=dict(ENV, GIT_AUTHOR_DATE=when, GIT_COMMITTER_DATE=when)).strip()
    git(work, "update-ref", "refs/heads/bridlework-result", made)
    git(j["repo"], "fetch", "-q", "--no-tags", "--no-write-fetch-head", work, "refs/heads/bridlework-result:refs/heads/" + branch)
    print("PASSED: job %s. Changed: %s\n%s" % (args.name, ", ".join(git(work, "diff", "--name-only", "-z", "--no-renames", j["start"], tree).split("\0")[:-1]), merge))
    return 0


def wipe(top):
    try:
        shutil.rmtree(top)  # refuses a link
    except OSError as e:
        raise No("removing %s did not finish, part of it may still be there: %s" % (top, e))


def files_in(where, commit):
    """The files of a commit or tree: path to mode and content id."""
    return dict(e.split("\t", 1)[::-1] for e in git(where, "ls-tree", "-r", "-z", commit).split("\0") if e)


def remove(args):
    j, d = load(args.name), folder(args.name)
    work, kept = d + "/work", "job %s is kept: " % args.name
    if os.path.islink(d):
        raise No(kept + "%s is a link." % d)
    lock = open(d + "/lock", "w")  # not while a check of the job runs
    fcntl.flock(lock, fcntl.LOCK_EX)
    shut = [p for top, names, _ in os.walk(d) for p in (os.path.join(top, n) for n in names) if not os.path.islink(p) and not os.access(p, os.R_OK | os.W_OK | os.X_OK)]
    if shut:
        raise No(kept + "a folder in it cannot be read or changed: %s" % ", ".join(shut[:5]))
    tags = ["for-each-ref", "--format=%(objectname)", "refs/tags"]
    tags = set(git(work, *tags).split()) - set((git(j["repo"], *tags, ok=False) or "").split())
    if git(work, "rev-list", "-n", "1", "--ignore-missing", "--exclude=refs/tags/*", "--all", *tags, "--not", "HEAD", "refs/heads/bridlework-result"):
        raise No(kept + "a stash or another branch, tag or work tree of the work copy %s holds commits." % work)
    busy = [n for n in ("worktrees", "rebase-merge", "rebase-apply", "MERGE_AUTOSTASH", "MERGE_HEAD") if os.path.lexists(work + "/.git/" + n)]
    if busy:  # there may be edits in a linked work tree, or put away by git for a rebase, am or merge
        raise No(kept + "the work copy %s has a linked work tree, or a rebase, am or merge under way: .git/%s is there. See git worktree list and git status." % (work, busy[0]))
    # An index of its own: the work copy's stays as it is.
    env = dict(ENV, GIT_INDEX_FILE=d + "/look-index", GIT_WORK_TREE=work)
    shutil.copyfile(work + "/.git/index", d + "/look-index")
    staged = git(work, "write-tree", env=env).strip()
    # What git names in the work copy; write-tree leaves out a file of git add -N.
    told = {e[3:].rstrip("/") for e in changed(work, env=env, stderr=subprocess.DEVNULL)} | set(git(work, "ls-files", "-z", env=env).split("\0")[:-1])
    # Filled anew: a flag in the index, a sparse checkout, core.fileMode or core.worktree can hide an edit from git.
    conf = ("-c", "core.sparseCheckout=false", "-c", "core.fileMode=true")
    git(work, "read-tree", staged, env=env)
    ignored = [n for n in git(work, "ls-files", "-z", "--others", "--ignored", "--exclude-standard", env=env, stderr=subprocess.DEVNULL).split("\0") if n and in_scope(n, j["files"])]
    if ignored:
        raise No(kept + "a listed file that git ignores is in the work copy %s: %s" % (work, ", ".join(ignored[:5])))
    git(work, "add", "-A", env=env, conf=conf)
    last = git(work, "write-tree", env=env).strip()
    old = {**files_in(work, "HEAD"), **files_in(work, staged)}
    unseen = sorted(n for n in told - set(files_in(work, last)) if n not in old or os.path.lexists(work + "/" + n))
    if unseen:
        raise No(kept + "git names a file in the work copy %s that it ignores or that is gone: %s" % (work, ", ".join(unseen[:5])))
    result = (git(work, "rev-parse", "-q", "--verify", "refs/heads/bridlework-result", ok=False) or "").strip()
    held = ["HEAD"]  # the commits of the repo that may hold the work: also the result, once it is merged
    if result and git(j["repo"], "merge-base", "--is-ancestor", result, "HEAD", ok=False) is not None:
        held.append(result)
    base = files_in(work, j["base"])
    subs = set()  # a commit of the work copy holds only the pointer of a submodule
    for tree in ["HEAD", staged, last] + [result] * bool(result):
        mine = files_in(work, tree)
        names = sorted(n for n in set(base) | set(mine) if base.get(n) != mine.get(n))
        if names and not any(all(mine.get(n) == h.get(n) for n in names) for h in (files_in(j["repo"], c) for c in held)):
            raise No(kept + "taken together, %s is not as in the commit checked out in %s, nor as in a merged result. Take the work over, or, if the job has not passed, undo it in the files, the index and the commits of %s." % (", ".join(names[:5]), j["repo"], work))
        subs.update(n for n in names if (mine.get(n) or "").startswith("160000"))
    if subs:
        raise No(kept + "%s is a git submodule: edits in it do not show in the commits of the work copy, so they are not looked at from here. Look in it for work to take over, then remove %s by hand." % (", ".join(sorted(subs)[:5]), d))
    wipe(d)
    print("Removed job %s. Nothing was changed in its repo %s; a branch bridlework-%s there, if any, stays." % (args.name, j["repo"], args.name))
    return 0


def version(top):
    """The exit code and first line of --version of the engine in an install folder; 1 and the error when it cannot be started."""
    try:
        r = run([os.path.join(top, "bin", "harness"), "--version"])
    except OSError as e:
        return 1, str(e)
    return r.returncode, r.stdout.decode("utf-8", "replace").strip().split("\n")[0]


def link_near(top):
    """Whether top, an entry in it or an entry of a folder in it is a link."""
    if os.path.islink(top) or not os.path.isdir(top):
        return os.path.islink(top)
    return any(e.is_symlink() or e.is_dir() and any(x.is_symlink() for x in os.scandir(e.path)) for e in os.scandir(top))


def git_inside(top):
    """Whether something whose name ends in .git is under top; so too when a folder there cannot be read."""
    def fail(e):
        raise e
    try:
        return any(n.lower().endswith(".git") for _, folders, files in os.walk(top, onerror=fail) for n in folders + files)
    except OSError:
        return True


def list_old(home, keep):
    for n in sorted(os.listdir(home)):
        old = os.path.join(home, n)
        if not n.startswith("bridlework.old"):
            continue
        if os.path.islink(old) or not os.path.isdir(old):
            print("%s: a link or a file. Leave it." % old)
        else:
            size = run(["du", "-sh", old]).stdout.decode("utf-8", "replace").strip().split("\n")[-1].split("\t")[0]
            print("%s: %s, %s" % (old, version(old)[1], size))
    print(version(keep)[1])
    return 0


def look_at_old(home, keep, path):
    """Refuses a path that is not an old folder of this home, and an old folder that fails one of the looks below."""
    # The words as typed: a slash at the end, /../ or another folder does not match.
    if path not in [home + "/" + n for n in os.listdir(home) if re.fullmatch(r"bridlework\.old(-[0-9]{14})?", n)]:
        raise No("%s is not the path of an old bridlework folder: ~/bridlework.old or ~/bridlework.old-<14 digits>, written out in full, with no slash at its end." % path)
    if os.path.islink(path) or not os.path.isfile(path + "/bin/harness"):
        raise No("%s is a link or holds no engine." % path)
    if os.lstat(path).st_uid != os.geteuid():
        raise No("%s belongs to another user." % path)
    if link_near(keep):
        raise No("%s is a link or holds one, so it may need %s." % (keep, path))
    for n in os.listdir(home):
        if home + "/" + n != path and (os.path.realpath(home + "/" + n) + "/").startswith(os.path.realpath(path) + "/"):
            raise No("%s/%s leads into %s." % (home, n, path))
    if version(keep)[0] != 0:
        raise No("There is no working %s to keep." % keep)
    if git_inside(path):
        raise No("It may be that %s holds a git repo or cannot be read whole." % path)


def remove_old(args):
    home = os.path.expanduser("~")
    keep = os.path.join(home, "bridlework")
    try:
        if not home.startswith("/") or home == "/":
            raise No("HOME names no home folder.")
        if args.path is None:
            return list_old(home, keep)
        look_at_old(home, keep, args.path)
    except (No, OSError) as e:
        raise No("%s. Nothing was removed." % str(e).rstrip("."))
    wipe(args.path)
    print("Removed %s\n%s" % (args.path, version(keep)[1]))
    return 0


def main():
    p = argparse.ArgumentParser(prog="job.py", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter, usage=argparse.SUPPRESS, allow_abbrev=False)
    sub = p.add_subparsers(dest="verb", required=True, metavar="new | open | check | remove | remove-old")
    sub.add_parser("remove-old").add_argument("path", nargs="?")
    for verb in ("new", "open", "check", "remove"):
        s = sub.add_parser(verb, allow_abbrev=False)
        s.add_argument("name")
        if verb == "new":
            for o in ("--repo", "--job", "--check"):
                s.add_argument(o, required=True)
            s.add_argument("--files", required=True, nargs="+")
            s.add_argument("--stays-green", action="store_true")
    args, more = p.parse_known_args()
    if more and args.verb != "open":
        p.error("not known: " + " ".join(more))
    try:
        if args.verb == "open":
            return open_job(args, more)
        return {"new": new, "check": check, "remove": remove, "remove-old": remove_old}[args.verb](args) or 0
    except (No, OSError, UnicodeError) as e:
        print("Stopped: %s" % e, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
