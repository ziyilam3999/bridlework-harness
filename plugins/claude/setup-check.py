#!/usr/bin/env python3
"""setup-check.py (ticket setup-check): measure each setup of one list against its limit.

Usage: python3 plugins/claude/setup-check.py [<list>]
The list is ~/.bridlework/setups.tsv (the user's own file, not in the repo) unless one is named. A line holds
7 cells split by one tab: id, probe, arg, max or min, limit, tell (now or log), why. Lines of blanks only and
lines that start with # are skipped. Probes: getconf_exit, sysctl, swap_used_mb, proc_rss_mb, proc_open_files,
dir_entries, file_age_min, disk_free_gb, launchd_unlisted, systemd_unlisted; none means listed but not measured
(cells 3 to 6 are -). A path may start with ~ or a variable (not for swap_used_mb) and must then be a
full path. max is over at one above the limit and quiet at the limit; min is over at one below and quiet at
the limit. The program only reads: it writes no file, starts no command that stands in the list and sets no value.
It shows signs of a setup that grew to a limit of the machine; it does not prevent a fault.
Outside commands, found on PATH: getconf, sysctl, ps, lsof. Exit codes: 0 no finding, 1 an OVER or an UNKNOWN
line, 2 a refused list or call. docs/setup-check.md says how to write a list; plugins/claude/setups.example.tsv
is one to start from.
"""
import errno, hashlib, os, plistlib, re, stat, subprocess, sys, time

CUT = 30  # seconds one of the four commands may run
ENV = dict(os.environ, LC_ALL="C")  # the four commands run with LC_ALL=C
IDS = set()  # the ids of the list: a job Label or a unit file name that is one of them is listed
NAMED = ("launchd_unlisted", "systemd_unlisted")  # the probes that return a number and the names behind it


class Refused(Exception):
    """The list or the call is damaged: nothing is measured."""


class Unknown(Exception):
    """One measure could not be taken."""


def put(stream, text):
    """Write one line now: a character that cannot be printed is ?, one that the stream cannot hold is its code."""
    enc = stream.encoding or "utf-8"
    fixed = "".join(c if c.isprintable() else "?" for c in text)
    stream.buffer.write(fixed.encode(enc, "xmlcharrefreplace") + b"\n")
    stream.buffer.flush()


def read_list(path):
    """The lines of the list and the first 8 hex digits of the sha256 of its file."""
    for reason, hit in (("is missing or cannot be reached", not os.path.lexists(path)),
                        ("is a dead link", os.path.islink(path) and not os.path.exists(path)),
                        ("is a folder", os.path.isdir(path)), ("is no file", os.path.exists(path) and not os.path.isfile(path))):
        if hit:
            raise Refused("list file " + reason)
    try:
        with open(path, "rb") as handle:
            data = handle.read()
        data.decode("utf-8")
    except UnicodeDecodeError:
        raise Refused("list file is not UTF-8")
    except OSError:
        raise Refused("list file cannot be read")
    for reason, hit in (("is empty", not data), ("has no final line end", not data.endswith(b"\n")),
                        ("holds a NUL", b"\0" in data), ("holds a CR", b"\r" in data)):
        if hit:
            raise Refused("list file " + reason)
    return data.decode("utf-8").split("\n")[:-1], hashlib.sha256(data).hexdigest()[:8]


def need(ok, why, n=0):
    """Refuse, with the line number of a bad line, when ok does not hold."""
    if not ok:
        raise Refused(("line %d: %s" % (n, why)) if n else why)


def parse(lines):
    """The rows of the list: id, probe, arg, side, limit, tell, why (the limit is 0 on a none row)."""
    rows, ids = [], IDS
    for n, line in enumerate(lines, 1):
        if not line.strip() or line.startswith("#"):
            continue
        cells = line.split("\t")
        need(len(cells) == 7, "%d cells where 7 are needed" % len(cells), n)
        need(all(c and c == c.strip(" ") for c in cells), "an empty cell or a blank at its edge", n)
        rid, probe, arg, side, limit, tell, why = cells
        need(re.fullmatch(r"[A-Za-z0-9._@-]+", rid), "the id has a character outside A-Z a-z 0-9 . _ @ -", n)
        need(rid not in ids, "id %s twice" % rid, n)
        ids.add(rid)
        need(probe in MEASURES or probe == "none", "unknown probe", n)
        if probe == "none":
            need(cells[2:6] == ["-"] * 4, "a none line needs - in cells 3 to 6", n)
            rows.append((rid, probe, arg, side, 0, tell, why))
            continue
        need(not arg.startswith("-"), "the arg starts with -", n)
        need(not ("=" in arg or ":" in arg) or probe not in ("sysctl", "swap_used_mb"), "the arg of sysctl or swap_used_mb holds = or :", n)
        need(side in ("max", "min"), "the limit word is not max or min", n)
        need(re.fullmatch(r"[0-9]{1,9}", limit), "the limit is not 1 to 9 digits", n)
        need(tell in ("now", "log"), "tell is not now or log", n)
        rows.append((rid, probe, arg, side, int(limit), tell, why))
    need(any(r[1] != "none" for r in rows), "the list measures nothing")
    return rows


def command(argv, code=False):
    """stdout of one command that ended 0, or its exit code when code is set."""
    try:
        done = subprocess.run(argv, capture_output=True, env=ENV, timeout=CUT)
    except subprocess.TimeoutExpired:
        raise Unknown("%s still ran after %d s and was stopped" % (argv[0], CUT))
    except OSError as e:
        raise Unknown(argv[0] + (" is not on PATH" if isinstance(e, FileNotFoundError) else " cannot be started"))
    if done.returncode < 0:
        raise Unknown("%s ended by signal %d" % (argv[0], -done.returncode))
    if not code and done.returncode:
        raise Unknown("%s ended %d" % (argv[0], done.returncode))
    return done.returncode if code else done.stdout.decode("utf-8", "replace")


def sysctl(arg, swap=False):
    """What `sysctl -n arg` prints: the first whole number of its one line (fs.file-nr prints three), or the used
    number cut at the dot when swap is set. Without swap, more than one line or other text is UNKNOWN."""
    out = command(["sysctl", "-n", arg]).strip()
    if swap:
        out = " ".join(re.findall(r"used = (\S+)", out)).split(".")[0]
    if not re.fullmatch(r"-?[0-9]+" + ("" if swap else r"([ \t]+-?[0-9]+)*"), out):
        raise Unknown("sysctl printed no %s number" % ("used" if swap else "whole"))
    return int(out.split()[0])


def swap_used_mb(arg):
    """SwapTotal less SwapFree of a file in the form of /proc/meminfo, in MB cut; its other lines are not judged."""
    path = path_of(arg)
    if os.path.isdir(path):
        raise Unknown("%s is a folder" % path)
    if not stat.S_ISREG(os.stat(path).st_mode):  # a missing path or a dead link raises; a pipe would block the open
        raise Unknown("%s is no file" % path)
    with open(path, "rb") as handle:
        lines = handle.read().decode("utf-8", "replace").split("\n")
    used = []
    for key in ("SwapTotal", "SwapFree"):
        found = [m.group(1) for m in (re.fullmatch(key + ":[ \t]+([0-9]+) kB", line) for line in lines) if m]
        if len(found) != 1:
            raise Unknown("%s holds %d %s lines in kB where 1 is needed" % (path, len(found), key))
        used.append(int(found[0]))
    if used[0] < used[1]:
        raise Unknown("%s holds more SwapFree than SwapTotal" % path)
    return (used[0] - used[1]) // 1024


def processes(name):
    """(pid, rss in KB) of the processes with this name: the whole last part of what ps prints as comm."""
    found = []
    for line in command(["ps", "-axwwo", "pid=,rss=,comm="]).splitlines():
        p = line.split(None, 2)
        if p and p[-1].rsplit("/", 1)[-1] == name:  # a line of another name is skipped
            if len(p) < 3 or not p[1].isdigit():
                raise Unknown("ps printed no whole memory in the line that starts with %s" % p[0])
            found.append((p[0], int(p[1])))
    if not found:
        raise Unknown("no process named %s" % name)
    return found


def proc_open_files(arg):
    """The open files of the processes with the name, without the head line lsof prints for each; NOFD in the
    fourth column of a line means that lsof may not read that process."""
    total = 0
    for pid, _ in processes(arg):
        lines = command(["lsof", "-nP", "-p", pid]).splitlines()
        if not lines:
            raise Unknown("lsof printed nothing")
        if any(line.split()[3:4] == ["NOFD"] for line in lines):
            raise Unknown("lsof may not read process %s" % pid)
        total += len(lines) - 1
    return total


def path_of(arg):
    path = os.path.expandvars(os.path.expanduser(arg))
    if not path.startswith("/"):
        raise Unknown("%s is not a full path" % path)
    return path


def file_age_min(arg):
    """Whole minutes since the last change of the file; a time up to a minute ahead counts as 0."""
    path = path_of(arg)
    if not stat.S_ISREG(os.stat(path).st_mode):
        raise Unknown("%s is no file" % path)
    age = time.time() - os.stat(path).st_mtime
    if age < -60:
        raise Unknown("%s was changed over a minute ahead" % path)
    return int(max(age, 0) // 60)


def launchd_unlisted(arg):
    """The number and names of the .plist files whose Label is no id of the list; an unreadable Label goes by the file name."""
    path, names = path_of(arg), []
    for name in sorted(os.listdir(path)):
        if not name.endswith(".plist"):
            continue
        try:
            if not os.path.isfile(os.path.join(path, name)):
                raise ValueError  # a pipe would block the open
            with open(os.path.join(path, name), "rb") as handle:
                label = plistlib.load(handle)["Label"]
            if not isinstance(label, str) or not label.strip():
                raise ValueError
        except Exception:
            label = name
        if label not in IDS:
            names.append(label)
    return len(names), names


def systemd_unlisted(arg):
    """The number and names of the .service and .timer entries whose file name is no id of the list, in the order of the names."""
    names = sorted(n for n in os.listdir(path_of(arg)) if n.endswith((".service", ".timer")) and n not in IDS)
    return len(names), names


def why_not(e):
    """Why a measure is UNKNOWN: the word of an OSError of a path, else the text of the error."""
    if isinstance(e, OSError):
        return "%s %s" % (e.filename, {errno.ENOENT: "is missing", errno.ENOTDIR: "has a part that is no folder"}.get(e.errno, "cannot be read"))
    return str(e)


MEASURES = {"getconf_exit": lambda a: command(["getconf", a], True), "sysctl": sysctl,
            "swap_used_mb": lambda a: swap_used_mb(a) if a.startswith("/") else sysctl(a, True),  # a slash: a file
            "proc_rss_mb": lambda a: sum(kb for _, kb in processes(a)) // 1024, "proc_open_files": proc_open_files,
            "dir_entries": lambda a: len(os.listdir(path_of(a))), "file_age_min": file_age_min,
            "disk_free_gb": lambda a: os.statvfs(path_of(a)).f_bavail * os.statvfs(path_of(a)).f_frsize // 2 ** 30,
            "launchd_unlisted": launchd_unlisted, "systemd_unlisted": systemd_unlisted}


def main(argv):
    if len(argv) > 2 or "" in argv[1:]:
        raise Refused("one list path or none")
    lines, digest = read_list(os.path.expanduser(argv[1] if len(argv) == 2 else "~/.bridlework/setups.tsv"))
    rows = parse(lines)
    over = unknown = unmeasured = 0
    for rid, probe, arg, side, limit, tell, why in rows:
        if probe == "none":
            unmeasured += 1
            continue
        try:
            got = MEASURES[probe](arg)
            value, names = got if probe in NAMED else (got, [])
        except (Unknown, OSError) as e:
            unknown += 1
            put(sys.stdout, "UNKNOWN %s: %s; tell=%s" % (rid, why_not(e), tell))
            continue
        if value > limit if side == "max" else value < limit:
            over += 1
            put(sys.stdout, "OVER %s: %d%s, limit %s %d; tell=%s; why this limit: %s"
                % (rid, value, " (%s)" % ", ".join(names) if names else "", side, limit, tell, why))
    put(sys.stdout, "SETUP-CHECK ok=%d rows=%d over=%d unknown=%d unmeasured=%d list=%s at=%s"
        % (int(not over and not unknown), len(rows), over, unknown, unmeasured, digest,
           time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())))
    return 1 if over or unknown else 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv))
    except Refused as e:
        put(sys.stderr, "setup-check: refused: %s" % e)
        sys.exit(2)
