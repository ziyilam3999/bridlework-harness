#!/bin/sh
# Release build. Usage: ci/release-build.sh <github-ref> <dist-dir> [<extra-engine>...]
# Packs the tracked plugins/claude bundle at HEAD into a reproducible tarball and writes release-notes.md and SHA256SUMS.
# It also packs the engine at core/rust/target/release/harness (the same binary that ran the scan and the plugin check) into a
# reproducible tarball named from the engine's own header (ELF or Mach-O), not from the host; each extra engine path given after
# the dist folder is packed the same way.
# Exit 0 clean, 1 on any refusal (fail closed). Prints dist_files=<count> and the file names.
# It refuses when SECURITY.md is missing or does not name, in backticks, each guard that a .json file of the bundle switches
# on (a hook's script name, a permissions.deny entry; no other setting is looked at). It looks only that the name stands in the
# page, not that the sentence about it is true. A name in a fenced code block, in a line indented by four blanks or in a comment
# alone on its line does not count. It also refuses when hooks/hooks.json or managed-settings.template.json switches on no guard,
# when a hook command is not one script of the bundle, and when such a .json file cannot be read.
# It refuses a page with a form it cannot read: a code block that starts on the line of a quote or list sign, an indented fence,
# a < right before a letter or one of / ? ! (HTML, a link in angle brackets; a comment alone on its line is left out), an image,
# a link with a title or with a blank, a ( or a backtick in its target, the signs ]: (a link definition), a first line that
# starts with ---, an indented line with a [ or a <, and a backtick with no partner before the next blank line, indented line
# or line that starts with a digit, a fence or one of # > * + - <. A fenced code block may hold these forms; so may a code word in
# a line that is not indented (the signs ]: can be refused there too).
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 1
root="$here/.."
eng="$root/core/rust/target/release/harness"
ref="$1"
dist="$2"
if [ "$#" -lt 2 ] || [ -z "$ref" ] || [ -z "$dist" ]; then
  echo "release-build: usage: ci/release-build.sh <github-ref> <dist-dir> [<extra-engine>...]" >&2
  exit 1
fi
if [ ! -x "$eng" ]; then
  echo "release-build: engine missing; build it first" >&2
  exit 1
fi
exec python3 -I - "$root" "$eng" "$@" <<'PY'
import gzip, io, json, os, re, subprocess, sys, tarfile

root, eng, ref, dist = sys.argv[1:5]
MAX_FILES = 2000
MAX_ENGINE = 64 * 1024 * 1024


def die(msg):
    sys.stderr.write("release-build: %s\n" % msg)
    sys.exit(1)


def git(*a, raw=False):
    r = subprocess.run(["git", "-C", root] + list(a), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    if r.returncode != 0:
        die("git %s failed" % a[0])
    return r.stdout if raw else r.stdout.decode("utf-8", "replace")


m = re.fullmatch(r"refs/tags/v((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))", ref)
if not m:
    die("ref is not a strict semver release tag")
ver = m.group(1)
cargo = open(os.path.join(root, "core/rust/harness/Cargo.toml"), encoding="utf-8").read()
pk = re.search(r"^\[package\]\n(.*?)(?=^\[|\Z)", cargo, re.M | re.S)
cv = re.search(r'^version\s*=\s*"([^"]+)"\s*$', pk.group(1) if pk else "", re.M)
if not cv or cv.group(1) != ver:
    die("tag version differs from the harness package version")
try:
    pv = json.load(open(os.path.join(root, "plugins/claude/.claude-plugin/plugin.json"), encoding="utf-8")).get("version")
except Exception:
    die("plugin.json unreadable")
if pv != ver:
    die("tag version differs from the plugin.json version")
head = git("rev-parse", "HEAD").strip()
tagc = subprocess.run(["git", "-C", root, "rev-parse", "-q", "--verify", ref + "^{commit}"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
if tagc.returncode != 0 or tagc.stdout.decode().strip() != head:
    die("tag does not name the checked-out commit")


def engine_of(data, what):
    """Name the target from the header of these bytes; refuse bytes over the size bound or an unknown target."""
    if len(data) > MAX_ENGINE:
        die("%s is over the size bound" % what)
    h = data[:32]
    if h[:4] == b"\x7fELF" and len(h) >= 20 and h[4] == 2 and h[5] == 1:
        mach = int.from_bytes(h[18:20], "little")
        if mach == 0x3E:
            return "x86_64-unknown-linux-gnu"
        if mach == 0xB7:
            return "aarch64-unknown-linux-gnu"
    if h[:4] == b"\xcf\xfa\xed\xfe":
        cpu = int.from_bytes(h[4:8], "little")
        if cpu == 0x01000007:
            return "x86_64-apple-darwin"
        if cpu == 0x0100000C:
            return "aarch64-apple-darwin"
    die("%s is not a known target" % what)


def read_extra(path):
    """The target and the bytes of one extra engine, read once, so the header names the bytes that are packed."""
    try:
        if not os.path.isfile(path):
            die("extra engine is not a file")
        data = open(path, "rb").read(MAX_ENGINE + 1)
    except OSError:
        die("extra engine is unreadable")
    return engine_of(data, "extra engine"), data


def num(data, off, n):
    if off + n > len(data):
        die("the Linux engine's version table is cut short")
    return int.from_bytes(data[off:off + n], "little")


def glibc_need(data):
    """The highest GLIBC_ version in the ELF version needs, weak ones left out: a missing weak one does not stop the start."""
    shoff, shent = num(data, 0x28, 8), num(data, 0x3A, 2)
    secs = [shoff + i * shent for i in range(num(data, 0x3C, 2))]
    found, seen = [], 0
    for s in secs:
        if num(data, s + 4, 4) != 0x6FFFFFFE:  # SHT_GNU_verneed
            continue
        link = num(data, s + 0x28, 4)
        if link >= len(secs):
            die("the Linux engine's version table is not readable")
        strs, off = num(data, secs[link] + 0x18, 8), num(data, s + 0x18, 8)
        while True:  # one entry for each library; a next offset of 0 ends a list
            aux = off + num(data, off + 8, 4)
            while True:
                seen += 1
                if seen > 1000:  # a bound on the walk
                    die("the Linux engine names over 1000 version needs")
                start = strs + num(data, aux + 8, 4)
                end = data.find(b"\0", start)
                name = data[start:end] if end >= 0 else die("the Linux engine's version table is not readable")
                if name.startswith(b"GLIBC_") and not num(data, aux + 4, 2) & 2:
                    v = re.fullmatch(rb"GLIBC_([0-9](?:\.[0-9]{1,4})+)", name)
                    if not v:
                        die("the Linux engine has a glibc need that is not a version number")
                    found.append(tuple(int(x) for x in v.group(1).split(b".")))
                if not num(data, aux + 12, 4):
                    break
                aux += num(data, aux + 12, 4)
            if not num(data, off + 12, 4):
                break
            off += num(data, off + 12, 4)
    if not found:
        die("the Linux engine has no glibc version need that counts (a weak one does not)")
    return max(found)


MARK = r"(?:[>*+-]|[0-9]+[.)])"  # of a quote or a list item
PAGE_PARTS = re.compile(
    r"^(([`~])\2{2,})(?:(?<=~)|(?![^\n]*`)).*?(?:^ {0,3}\1\2* *$|\Z)"  # a fenced code block
    r"|^ {0,3}<!--[^\n]*--> *$"  # a comment alone on its line
    r"|(?P<tick>`+)(?!`)(?P<code>(?:[^\n]|\n(?! {4}| *(?:[#>*+<\n-]|[0-9]|```|~~~)))+?)(?<!`)(?P=tick)(?!`)"
    r"|(?P<odd>\A---|^(?:" + MARK + r"| )+(?:```|~~~)|^ *" + MARK + r"(?:" + MARK + r"| )* {5}"
    r"|^ {4}[^\n]*[\[<]|(?:^[^\n]*)?\]:|\]\((?![^\s()`]*\))|!\[|<[A-Za-z/?!]|`)"
    r"|^ {4}[^\n]*|\\[^\n]", re.M | re.S)  # an indented line, an escaped sign


def guards_of(path, paths):
    """The guards one committed .json file of the bundle switches on: hook script names and permissions.deny entries."""
    try:
        doc = json.loads(git("cat-file", "blob", "HEAD:" + path, raw=True).decode("utf-8-sig"))
        if not isinstance(doc, dict):
            return []
        found = doc.get("permissions", {}).get("deny", [])
        if not isinstance(found, list) or not all(isinstance(n, str) for n in found):
            raise TypeError
        for groups in doc.get("hooks", {}).values():
            for hook in [h for g in groups for h in g["hooks"]]:
                script = re.fullmatch(r'bash "\$\{CLAUDE_PLUGIN_ROOT\}/([A-Za-z0-9_-]+)\.sh"', hook["command"])
                if not script or "%s/%s.sh" % (os.path.dirname(os.path.dirname(path)), script.group(1)) not in paths:
                    die("%s has a hook command that is not one script of the bundle" % path)
                found.append(script.group(1))
    except (ValueError, KeyError, TypeError, AttributeError):
        die("%s cannot be read for its guards" % path)
    return found


def check_security_page():
    """Each guard is a code word of the page's own text: a comment, a code block or an indented line does not count."""
    if not git("ls-tree", "HEAD", "SECURITY.md"):
        die("SECURITY.md is missing")
    text = re.sub(r"\r\n?", "\n", git("cat-file", "blob", "HEAD:SECURITY.md")).expandtabs(4)
    parts = list(PAGE_PARTS.finditer(text))
    for part in parts:
        if part.group("odd"):
            die("SECURITY.md has on line %d a code block in a quote or a list, or another form which this check cannot read"
                % (text.count("\n", 0, part.start()) + 1))
    named = {part.group("code") for part in parts}
    paths = git("ls-tree", "-r", "-z", "--name-only", "HEAD", "plugins/claude").split("\0")
    found = {p: guards_of(p, paths) for p in paths if p.endswith(".json")}
    for path in ("plugins/claude/hooks/hooks.json", "plugins/claude/managed-settings.template.json"):
        if not found.get(path):
            die("%s switches on no guard" % path)
    for path in sorted(found):
        for name in found[path]:
            if name not in named:
                die("SECURITY.md does not name the guard `%s` of %s" % (name, path))


check_security_page()
try:
    edata = open(eng, "rb").read(MAX_ENGINE + 1)
except OSError:
    die("engine is unreadable")
triple = engine_of(edata, "engine")
if subprocess.run([eng, "plugin", "check", "--repo", root], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode != 0:
    die("plugin check failed")
if os.path.lexists(dist) and (not os.path.isdir(dist) or os.listdir(dist)):
    die("dist folder exists and is not empty")
# The extra engines are checked before the dist folder is made, so a bad one refuses the whole run.
packed = [(triple, edata)]
for path in sys.argv[5:]:
    et, xdata = read_extra(path)
    if any(et == t for t, _ in packed):
        die("two engines for %s" % et)
    packed.append((et, xdata))
packed.sort()
for t, data in packed:
    if t.endswith("-linux-gnu"):
        said = re.findall(r"needs glibc ([0-9])\.([0-9]+) or newer", git("cat-file", "blob", "HEAD:docs/install.md"))
        if len(said) != 1:
            die("docs/install.md does not say 'needs glibc X.Y or newer' exactly once")
        need, limit = glibc_need(data), tuple(int(x) for x in said[0])
        if need > limit:
            die("the Linux engine needs glibc %s, newer than the %s in docs/install.md" % (".".join(map(str, need)), ".".join(map(str, limit))))
ctime = int(git("show", "-s", "--format=%ct", "HEAD").strip())

entries = []
for line in git("ls-tree", "-r", "-z", "HEAD", "plugins/claude", raw=True).split(b"\0"):
    if not line:
        continue
    meta, _, path = line.partition(b"\t")
    mode, typ, sha = meta.decode().split()
    if typ != "blob" or mode not in ("100644", "100755"):
        die("tracked plugin entry is not a regular file")
    entries.append((path.decode("utf-8"), sha))
if not entries or len(entries) > MAX_FILES:
    die("plugin file count out of bounds")
entries.sort()

os.makedirs(dist, exist_ok=True)
name = "bridlework-harness-claude-plugin-%s.tar.gz" % ver
raw = io.BytesIO()
with tarfile.open(fileobj=raw, mode="w", format=tarfile.GNU_FORMAT) as tf:
    for path, sha in entries:
        data = git("cat-file", "blob", sha, raw=True)
        ti = tarfile.TarInfo("bridlework-harness/" + path)
        ti.size = len(data)
        ti.mtime = ctime
        ti.uid = ti.gid = 0
        ti.uname = ti.gname = ""
        ti.mode = 0o755 if path.endswith(".sh") else 0o644
        ti.type = tarfile.REGTYPE
        tf.addfile(ti, io.BytesIO(data))
with open(os.path.join(dist, name), "wb") as fh:
    with gzip.GzipFile(filename="", mode="wb", fileobj=fh, mtime=ctime, compresslevel=9) as gz:
        gz.write(raw.getvalue())
enames = []
for t, edata in packed:
    ename = "bridlework-harness-engine-%s-%s.tar.gz" % (ver, t)
    edir = "bridlework-harness-engine-%s-%s/" % (ver, t)
    license_blob = git("cat-file", "blob", "HEAD:LICENSE", raw=True)
    eraw = io.BytesIO()
    with tarfile.open(fileobj=eraw, mode="w", format=tarfile.GNU_FORMAT) as tf:
        for mname, mdata, mmode in ((edir + "harness", edata, 0o755), (edir + "LICENSE", license_blob, 0o644)):
            ti = tarfile.TarInfo(mname)
            ti.size = len(mdata)
            ti.mtime = ctime
            ti.uid = ti.gid = 0
            ti.uname = ti.gname = ""
            ti.mode = mmode
            ti.type = tarfile.REGTYPE
            tf.addfile(ti, io.BytesIO(mdata))
    with open(os.path.join(dist, ename), "wb") as fh:
        with gzip.GzipFile(filename="", mode="wb", fileobj=fh, mtime=ctime, compresslevel=9) as gz:
            gz.write(eraw.getvalue())
    enames.append(ename)
engines = "(the harness engines)" if len(enames) > 1 else "(the harness engine, built from this tag)"
guide = "https://github.com/ziyilam3999/bridlework-harness/blob/v%s/docs/install.md" % ver
page = "https://github.com/ziyilam3999/bridlework-harness/blob/v%s/plugins/claude/AI-SETUP.md" % ver
notes = (
    "# bridlework-harness v%s\n\n"
    "bridlework-harness is a plugin for Claude Code and the engine it calls. With the plugin loaded, the edit tools are refused "
    "outside the files listed for the job. The file list does not limit shell commands.\n\n"
    "Are you an AI, asked to set this up for somebody? Follow this page: %s\n\n"
    "By hand, start with the install guide: %s\n\n"
    "You paste its blocks into a terminal. They download the plugin, the engine for your machine and the source archive of this "
    "tag, check the plugin and the engine against SHA256SUMS, and run a sample job; no Claude account is needed for that. "
    "The downloads are for Linux x86_64 and Macs with Apple silicon. "
    "Do not download the files with a web browser: on a Mac the engine may then be blocked.\n\n"
    "Assets: %s (the plugins/claude bundle at this tag) and %s %s.\n" % (ver, page, guide, name, ", ".join(enames), engines)
)
with open(os.path.join(dist, "release-notes.md"), "w", encoding="utf-8", newline="\n") as fh:
    fh.write(notes)
import hashlib
sums = ""
for fn in sorted([name, "release-notes.md"] + enames):
    sums += "%s  %s\n" % (hashlib.sha256(open(os.path.join(dist, fn), "rb").read()).hexdigest(), fn)
with open(os.path.join(dist, "SHA256SUMS"), "w", encoding="utf-8", newline="\n") as fh:
    fh.write(sums)
print("dist_files=%d" % len(os.listdir(dist)))
for fn in sorted(os.listdir(dist)):
    print(fn)
PY
