#!/usr/bin/env python3
"""handover.py: the notes of a working session, for the session that takes over.

  python3 handover.py note ask|question|fact "<one line>"     keep it, with a number and the time
  python3 handover.py note answer <question> "<one line>"     answer an open question, such as q1, and close it
  python3 handover.py note open <fact> "<one line>"           leave a fact, such as f1, open: say why it is on no page

The notes are in ~/bridlework-notes, a git repo of yours: log.md is written by this program, the pages are yours.
This program commits nothing: do that yourself, or git cannot give a lost log.md back.
A text is refused when the engine's privacy scan finds a known shape in it, such as a mail address; it does not know each key or password. A privacy list of your own is not used.
Exit 0: done. 2: refused, or it could not run.
"""
import argparse, fcntl, os, re, subprocess, sys, time

HERE = os.path.dirname(os.path.realpath(__file__))
ENGINE = os.path.join(os.path.dirname(os.path.dirname(HERE)), "bin", "harness")
NOTES = os.path.join(os.path.expanduser("~"), "bridlework-notes")
LOG = os.path.join(NOTES, "log.md")
# Left out: the caller's variables that start with GIT_ or HARNESS_.
ENV = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "HARNESS_"))}
KINDS = ("ask", "question", "answer", "fact", "open")
STAMP = "%Y-%m-%dT%H:%M:%SZ"
CONTROL = re.compile("[\x00-\x1f\x7f-\x9f\u2028\u2029]")


class No(Exception):
    pass


class Parser(argparse.ArgumentParser):
    def error(self, message):  # argparse's own message shows what was typed, and that was not scanned
        raise No("this is no call of handover.py; --help lists them.")


def run(args, env=ENV, **kw):
    if "input" not in kw:
        kw["stdin"] = subprocess.DEVNULL
    try:
        return subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env, **kw)
    except OSError as e:
        return subprocess.CompletedProcess(args, 127, str(e).encode("utf-8", "replace"))


def scan(text):
    """The engine's privacy scan. It asks for a list; the one given here holds a single word that no note holds."""
    env = dict(ENV, HARNESS_PRIVACY_LIST_SECRET="bridlework-notes-list-of-no-word")
    r = run([ENGINE, "privacy", "scan", "--text"], env=env, input=text.encode("utf-8"))
    if r.returncode != 0:
        raise No("the privacy scan did not let this text through, so nothing was kept:\n" + r.stdout.decode("utf-8", "replace").strip())


def hold():
    """Makes the notes folder and keeps the other calls waiting until this one ends or is killed."""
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
        if ".git" in names:
            raise No("%s is gone. Put it back from git, or make an empty one to begin again." % LOG)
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


def note(args):
    kind, second = args.kind, args.kind in ("answer", "open")
    if len(args.words) != (2 if second else 1):
        raise No("answer and open take a number and one text; the other kinds take one text, in quotes.")
    text = args.words[-1]
    if not text.strip() or CONTROL.search(text):
        raise No("the text must be one line, not blank, with no tab or other control character.")
    scan(text)
    hold()
    log = {k: {} for k in KINDS}
    replay(log)
    ident = args.words[0] if second else kind[0] + str(len(log[kind]) + 1)
    if not fits(log, kind, ident):  # what was typed is not shown: it was not scanned
        raise No("the number after %s must be that of %s." % (kind, {"answer": "an open question, such as q1", "open": "a fact, such as f1"}[kind]))
    make_notes()
    line = ("%s %s %s %s\n" % (time.strftime(STAMP, time.gmtime()), kind, ident, text)).encode("utf-8")
    with open(LOG, "ab", buffering=0) as f:
        size = f.tell()
        if f.write(line) != len(line):
            f.truncate(size)
            raise No("the disk took a part of the line only, so nothing was kept.")
    print("Noted %s %s." % (kind, ident))


def main():
    p = Parser(prog="handover.py", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter, usage=argparse.SUPPRESS, allow_abbrev=False)
    sub = p.add_subparsers(dest="verb", required=True, metavar="note")
    s = sub.add_parser("note", add_help=False, allow_abbrev=False)  # with -h known here, a text such as "-host is down" would print the help or be refused, by the Python version
    s.add_argument("kind", choices=KINDS)
    s.add_argument("words", nargs="+")
    s.set_defaults(do=note)
    try:
        args = p.parse_args(["--help"] if sys.argv[1:] in (["note", "-h"], ["note", "--help"]) else None)
        return args.do(args) or 0
    except (No, OSError, ValueError) as e:
        print("Stopped: %s" % e, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
