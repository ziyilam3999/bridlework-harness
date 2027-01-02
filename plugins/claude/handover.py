#!/usr/bin/env python3
"""handover.py: the notes of a working session, for the session that takes over.

  python3 handover.py note ask|question|fact "<one line>"     keep it, with a number and the time
  python3 handover.py note answer <question> "<one line>"     answer an open question, such as q1, and close it
  python3 handover.py note open <fact> "<one line>"           leave a fact, such as f1, open: say why it is on no page
  python3 handover.py write [--late]                          write the handover, ~/bridlework-notes/handover.json
  python3 handover.py read                                    print the asks, what is open now and the facts on a page, with or without a handover

The notes are in ~/bridlework-notes, a git repo of yours: log.md is written by this program, the pages are yours.
This program commits nothing: do that yourself, or git cannot give a lost log.md back.
note refuses a text when the engine's privacy scan finds a known shape in it, such as a mail address; it does not know each key or password. A privacy list of your own is not used.
A fact is placed when a page (*.md, but not the log) of the last commit holds its number in square brackets, such as [f1].
note refuses a new fact whose number such a page already holds, as after a log that was lost and begun again, or when git cannot read that commit.
write is refused while a fact is neither placed nor left open, or the jobs, the log or the repo cannot be read; --late writes then too, if the engine can judge it, and says so.
read changes no file. It prints each fact with its words, the placed ones last and with their pages; it cuts no row.
It lays the handover, if there is one that passes packet-check, beside the log, the jobs and the last commit: the number of asks and of facts, and the questions, jobs and facts on no page as they are cut in the handover.
Exit 0: done. 2: refused, or it could not run, or read could not print or could not read a part; each such part is then named first.
"""
import fcntl, json, os, re, subprocess, sys, time

HERE = os.path.dirname(os.path.realpath(__file__))
ENGINE = os.path.join(os.path.dirname(os.path.dirname(HERE)), "bin", "harness")
HOME = os.path.expanduser("~")
NOTES = os.path.join(HOME, "bridlework-notes")
JOBS = os.path.join(HOME, "bridlework-jobs")
LOG = os.path.join(NOTES, "log.md")
PACKET = os.path.join(NOTES, "handover.json")
FIELDS = ("objective focus_groups active_tickets acceptance_criteria completed_work decisions constraints blockers "
          "do_not_repeat wiki_pages controls git_state verification review_status main_plan next_action").split()
CUT = 3000  # characters of a field; so the engine's limit of 65536 bytes holds
# Left out: the caller's variables that start with GIT_ or HARNESS_.
ENV = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "HARNESS_"))}
KINDS = ("ask", "question", "answer", "fact", "open")
STAMP = "%Y-%m-%dT%H:%M:%SZ"
CONTROL = re.compile("[\x00-\x1f\x7f-\x9f\u2028\u2029]")


class No(Exception):
    pass


def run(args, env=ENV, **kw):
    if "input" not in kw:
        kw["stdin"] = subprocess.DEVNULL
    try:
        return subprocess.run(args, stdout=subprocess.PIPE, stderr=kw.pop("stderr", subprocess.STDOUT), env=env, **kw)
    except OSError as e:
        return subprocess.CompletedProcess(args, 127, str(e).encode("utf-8", "replace"))


def there(path):
    """As os.path.lexists, but a path that may not be looked at is an error, not a no."""
    try:
        return bool(os.lstat(path))
    except (FileNotFoundError, NotADirectoryError):
        return False


def scan(text):
    """The engine's privacy scan. It asks for a list; the one given here holds a single word that no note holds."""
    env = dict(ENV, HARNESS_PRIVACY_LIST_SECRET="bridlework-notes-list-of-no-word")
    r = run([ENGINE, "privacy", "scan", "--text"], env=env, input=text.encode("utf-8"))
    if r.returncode != 0:
        raise No("the privacy scan did not let this text through, so nothing was kept:\n" + r.stdout.decode("utf-8", "replace").strip())


def hold():
    """Makes the notes folder and keeps other note and write calls waiting until this one ends or is killed."""
    os.makedirs(NOTES, exist_ok=True)
    fcntl.flock(os.open(NOTES, os.O_RDONLY), fcntl.LOCK_EX)


def make_notes():
    """log.md comes before the repo: a repo with no log.md has lost it."""
    for path in (LOG, os.path.join(NOTES, "notes.md")):
        if not os.path.lexists(path):
            open(path, "w").close()
    r = run(["git", "init", "-q", NOTES])  # in a repo that is there git may write some of its own settings and sample files again
    if r.returncode != 0:
        raise No("git could not make the notes repo: " + r.stdout.decode("utf-8", "replace").strip())


def fits(log, kind, ident):
    if kind == "answer":
        return ident in log["question"] and ident not in log["answer"]
    return ident in log["fact"] if kind == "open" else ident == kind[0] + str(len(log[kind]) + 1)


def replay(log):
    """Reads log.md into log: for each kind a dict of number, such as f1, and text. When it refuses a line by its number, the lines before are in log."""
    names = os.listdir(NOTES) if os.path.lexists(NOTES) else []
    if "log.md" not in names:
        if ".git" in names or "handover.json" in names:
            raise No("%s is gone. Put it back from git if you can, or make an empty one to begin again." % LOG)
        return
    if os.path.islink(LOG) or not os.path.isfile(LOG):
        raise No("%s is a link or no file." % LOG)
    with open(LOG, encoding="utf-8", newline="") as f:
        try:
            lines = f.read().split("\n")
        except UnicodeDecodeError:
            raise No("%s is not utf-8 text. Mend it by hand." % LOG)
    end = lines.pop()
    for n, line in enumerate(lines, 1):
        try:
            stamp, kind, ident, text = line.split(" ", 3)
            good = time.strftime(STAMP, time.strptime(stamp, STAMP)) == stamp and fits(log, kind, ident) and text.strip() and not CONTROL.search(line)
        except (ValueError, KeyError, IndexError):
            good = False
        if not good:
            raise No("line %d of %s is not as this program writes it. Mend it by hand." % (n, LOG))
        log[kind][ident] = text
    if end:
        raise No("%s does not end with a line end. Mend its last line by hand." % LOG)


def note(kind, words):
    second = kind in ("answer", "open")
    if len(words) != (2 if second else 1):
        raise No("answer and open take a number and one text; the other kinds take one text, in quotes.")
    text = words[-1]
    if not text.strip() or CONTROL.search(text):
        raise No("the text must be one line, not blank, with no tab or other control character.")
    scan(text)
    hold()
    log = {k: {} for k in KINDS}
    replay(log)
    ident = words[0] if second else kind[0] + str(len(log[kind]) + 1)
    if not fits(log, kind, ident):  # what was typed is not shown: it was not scanned
        raise No("the number after %s must be that of %s." % (kind, {"answer": "an open question, such as q1", "open": "a fact, such as f1"}[kind]))
    make_notes()
    # A log begun again counts from the start, so a page kept from before can hold the next number: it would place the new fact.
    held = placed({"fact": {ident: text}}).get(ident) if kind == "fact" else None
    if held:
        raise No("[%s] already stands on %s of the last commit, but no fact in log.md has that number yet, so this one was not kept. If log.md lost lines, put them back from git if you can. Otherwise write that mark, and each with a higher number, as (old %s) and so on, leave the lower ones, commit, and note the fact again."
                 % (ident, ", ".join(held), ident))
    line = ("%s %s %s %s\n" % (time.strftime(STAMP, time.gmtime()), kind, ident, text)).encode("utf-8")
    with open(LOG, "ab", buffering=0) as f:
        size = f.tell()
        if f.write(line) != len(line):
            f.truncate(size)
            raise No("the disk took a part of the line only, so nothing was kept.")
    print("Noted %s %s." % (kind, ident))


def read_job(name):
    """The line of a job of job.py, or that the scan did not pass it or could not run; None when its work copy holds the mark of a passed job."""
    d = os.path.join(JOBS, name)
    try:
        if not os.path.isfile(os.path.join(d, "job.json")):  # a pipe would hold the call
            raise ValueError
        with open(os.path.join(d, "job.json"), encoding="utf-8") as f:
            line = CONTROL.sub(" ", json.load(f)["job"])
        (name + line).encode("utf-8")  # half a character is refused
        if not line.strip() or CONTROL.search(name):
            raise ValueError
    except (ValueError, KeyError, TypeError, RecursionError):
        raise No("%r is no job that can be read: its name or its job.json is not as job.py makes it. Mend it or move it away." % d)
    git = os.path.join(d, "work", ".git")
    r = run(["git", "--git-dir", git, "show-ref", "--verify", "-q", "refs/heads/bridlework-result"])
    if r.returncode not in (0, 1) or r.returncode == 1 and there(os.path.join(git, "refs", "heads", "bridlework-result")):  # git takes an empty or torn mark for none
        raise No("the work copy of %s cannot be read. Mend it or move the job away." % d)
    if r.returncode == 0:  # a job begun on a branch of that name works on it: its commits hold the job's gates folder, which the mark does not
        r = run(["git", "--git-dir", git, "ls-tree", "--name-only", "refs/heads/bridlework-result", "gates"], stderr=subprocess.PIPE)  # git can complain and still answer
        if r.returncode != 0:
            raise No("the work copy of %s cannot be read. Mend it or move the job away." % d)
        if not r.stdout:
            return None
    try:
        scan(line)
    except No:
        return "(the privacy scan did not pass its line, or could not run)"
    return line


def placed(log):
    """The facts given in log whose [number] stands on a page of the last commit of the notes repo, each with the names of those pages."""
    if not os.path.lexists(os.path.join(NOTES, ".git")) and not (os.lstat(LOG).st_size if os.path.lexists(LOG) else os.path.lexists(PACKET)):  # nothing noted yet, or a folder that may not be looked at, which replay names
        return {}
    git = ["git", "-C", NOTES, "--git-dir", ".git"]
    # No commit yet: no ref, and git can name the branch. For a branch file that git cannot read show-ref prints a line; a branch that may not be looked at git does not name.
    if not run(git + ["show-ref", "--head"]).stdout and run(git + ["symbolic-ref", "-q", "HEAD"]).returncode == 0:
        return {}
    r = run(git + ["grep", "-a", "-z", "--no-color", "-F", "-e", "[f", "HEAD", "--", "*.md", ":(exclude)log.md"], stderr=subprocess.PIPE)
    if r.returncode not in (0, 1) or r.stderr:
        raise No("git cannot read a last commit of %s." % NOTES)
    pages, out = {}, r.stdout  # HEAD:<page>, a zero byte, <line>, a line end; the user's git settings can put numbers, each with a zero byte, before <line>; a page name may hold a line end, a line a zero byte
    while out:
        name, _, out = out.partition(b"\0")
        line, _, out = out.partition(b"\n")
        name = CONTROL.sub(" ", name.partition(b":")[2].decode("utf-8", "replace"))
        pages[name] = pages.get(name, b"") + line + b"\n"
    on = {f: [n for n, text in pages.items() if ("[%s]" % f).encode() in text] for f in log["fact"]}
    return {f: names for f, names in on.items() if names}


def state():
    """The asks, the facts on a page and what is open now, from the log, the last commit and the job folders; what could not be read is in "damaged"."""
    log, jobs, damaged = {k: {} for k in KINDS}, {}, []

    def part(do):
        try:
            return do()
        except (No, OSError) as e:
            damaged.append(str(e).replace(HOME, "~"))

    part(lambda: replay(log))
    on = part(lambda: placed(log)) or {}
    for name in part(lambda: sorted(os.listdir(JOBS)) if os.path.lexists(JOBS) else []) or []:
        line = None if name.startswith(".") else part(lambda: read_job(name))
        if line is not None:
            jobs[name] = line
    facts = {n: t for n, t in log["fact"].items() if n not in on}
    return {"asks": log["ask"], "questions": {n: t for n, t in log["question"].items() if n not in log["answer"]}, "jobs": jobs, "damaged": damaged,
            "placed": {n: "%s (on %s)" % (t, ", ".join(on[n])) for n, t in log["fact"].items() if n in on},
            "nowhere": [n for n in facts if n not in log["open"]], "facts": len(log["fact"]),
            "open": {n: "%s (%s)" % (t, "left open: " + log["open"][n] if n in log["open"] else "not seen on a page of the last commit") for n, t in facts.items()}}


def fields(s):
    """The engine's handover packet: v and 16 text fields."""
    def cut(rows):
        text = "; ".join(rows) or "none"
        return text if len(text) <= CUT else "%s ... cut here, %d characters in all" % (text[:CUT], len(text))

    d = dict.fromkeys(FIELDS, "none")
    d["v"] = 1
    d["objective"] = "asks noted in log.md: %d" % len(s["asks"])
    d["active_tickets"] = cut("%s: %s" % j for j in s["jobs"].items())
    d["blockers"] = cut("%s: %s" % q for q in s["questions"].items())
    counts = "facts=%d placed=%d open=%d" % (s["facts"], s["facts"] - len(s["open"]), len(s["open"]) - len(s["nowhere"]))
    d["wiki_pages"] = cut([counts + (" nowhere=%d" % len(s["nowhere"]) if s["nowhere"] else "")] + ["%s: %s" % f for f in s["open"].items()])
    d["verification"] = cut("could not be read: " + t for t in s["damaged"])
    d["next_action"] = "run handover.py read; look at the open jobs, questions and facts, and at what could not be read"
    return d


def check(path):
    r = run([ENGINE, "session", "packet-check", "--packet", path])
    if r.returncode != 0:
        raise No("%s did not pass packet-check: %s" % (path, r.stdout.decode("utf-8", "replace").strip()))


def write(late):
    hold()
    if not {"log.md", ".git", "handover.json"} & set(os.listdir(NOTES)):  # so that a handover with no log beside it has lost it
        open(LOG, "w").close()
    s = state()
    if s["damaged"] and not late:
        raise No("\n".join(s["damaged"]) + "\nNo handover was written. Mend this, or use write --late.")
    if s["nowhere"] and not late:
        raise No("facts on no page of the last commit: %s. Write each on a page with its number, such as [%s], and commit it, or say with note open why it is left open. Then run this again, or use write --late."
                 % (", ".join(s["nowhere"]), s["nowhere"][0]))
    d = fields(s)
    if late:
        d["review_status"] = "late: written with --late"
    if os.path.lexists(PACKET + ".new"):  # of a call that was killed or refused
        os.unlink(PACKET + ".new")
    with open(PACKET + ".new", "x", encoding="utf-8") as f:
        json.dump(d, f, ensure_ascii=False, indent=1)
    check(PACKET + ".new")
    os.replace(PACKET + ".new", PACKET)
    print("Handover written%s: %s" % (" LATE" if late else "", PACKET))
    print("  open jobs: %d, open questions: %d, %s" % (len(s["jobs"]), len(s["questions"]), d["wiki_pages"].split(";")[0]))
    for t in s["damaged"]:
        print("  could not be read: " + t)


def read():
    """Prints the asks, what is open now, the facts on a page, and where the handover says otherwise."""
    if not sys.stdout:
        raise No("the output is closed, so nothing can be printed.")
    s, old, end = state(), None, []
    now = fields(s)
    try:
        if not there(PACKET):
            end.append("There is no handover.json; the lists above do not need one.")
        else:
            check(PACKET)
            with open(PACKET, encoding="utf-8") as f:
                old = json.load(f)
    except (No, OSError) as e:
        s["damaged"].append(str(e).replace(HOME, "~"))
    out = ["COULD NOT BE READ: " + t for t in s["damaged"]] + ["Where a list rests on that, it can lack something, show as open what is not, or differ for that reason alone."] * bool(s["damaged"])
    for title, rows in (("Facts not seen on a page", s["open"]), ("Open jobs", s["jobs"]), ("Open questions", s["questions"]), ("Asks", s["asks"]), ("Facts on a page", s["placed"])):  # that one last: it can be long
        out += ["%s: %d" % (title, len(rows))] + ["  %s: %s" % row for row in rows.items()]
    if old and old["review_status"].startswith("late:"):
        end.append("The handover was written late.")
    for key in ("objective", "active_tickets", "blockers", "wiki_pages") if old else ():
        if old[key] != now[key]:
            end.append("DIFFERS %s: the handover says %r, this call reads %r." % (key, old[key], now[key]))
    try:
        print("\n".join(out + end), flush=True)
    except OSError as e:
        os.dup2(os.open(os.devnull, os.O_WRONLY), 1)  # or the end of the program tries once more to print, and exits with 120
        if not isinstance(e, BrokenPipeError):  # as in read | head
            raise
        return 2
    return 2 if s["damaged"] else 0


def main():
    args = sys.argv[1:]
    if sys.stdout:  # None when the caller closed it
        sys.stdout.reconfigure(encoding="utf-8")
    if args[-1:] in (["-h"], ["--help"]) and args[:-1] in ([], ["note"], ["write"], ["read"]):
        print(__doc__.strip())
        return 0
    try:
        if args in (["write"], ["write", "--late"]):
            write(len(args) == 2)
        elif args == ["read"]:
            return read()
        elif len(args) > 2 and args[0] == "note" and args[1] in KINDS and args[-1] not in ("-h", "--help"):
            note(args[1], args[2:])
        else:  # what was typed is not shown: it was not scanned
            raise No("this is no call of handover.py; --help lists them.")
        return 0
    except (No, OSError, ValueError) as e:
        print("Stopped: %s" % e, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
