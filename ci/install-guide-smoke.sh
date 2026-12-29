#!/bin/sh
# Smoke for docs/install.md (ticket 3679). Usage: ci/install-guide-smoke.sh <arm>
# Arms: static run planted real all (all = static, run, planted)
# static : the guide's shape (markers, ordered ids, Expected lines, first lines, the uname choice of the engine, no comment or placeholder in a code block) and the README link.
# run    : builds a scratch repo from the worktree's tracked files, tags v0.1.0, builds the engine and runs ci/release-build.sh into
#          dist-0.1.0, bumps the scratch copy to 0.1.1, tags, rebuilds and makes dist-0.1.1 (plus git archive sources). Then it runs
#          the guide's own blocks in ONE `sh` (env -i, fresh empty HOME) and asserts each block's Expected: line. Only the right-hand
#          side of the BASE=, SRC_URL= and SRC_GIT= lines is replaced (the scratch dist, source archive and repo); the uname choice picks the engine.
#          Last it runs source-build and then overlay to own-done, in a HOME of their own.
# planted: a tampered plugin tarball, a HARNESS_ overlay value, a deleted marker, an upgrade version with no dist, a download file
#          that is missing, a tool that fails or is absent, a stubbed uname, the other system's checksum tool, a failed upgrade, Windows line ends,
#          something of the reader where a block makes a folder, two faults in the own job, and nine runs of the arm real behind a stand-in curl.
# real   : the guide's step blocks from prereqs to status with no line changed (a check compares each step file with its block),
#          in a new HOME under a scratch folder, against the public addresses the guide names. No block runs after the first one that
#          fails its Expected: line or ends the shell. It builds nothing and runs the downloaded
#          release; with no release, on a machine the guide supports and with the tools of prereqs present, the first FAIL is download. SMOKE_REAL_PATH names a folder put first in PATH (the planted k rows).
# The fixture git identity and the planted HARNESS_ value are built at run time; a home path is never typed.
# Prints "ok <id>" / "FAIL <id>" per check, then "N ok, M failed". Exit 0 only if every check holds, 1 otherwise, 2 on setup error.
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 2
exec python3 -I - "$here/.." "$@" <<'PY'
import glob, os, re, shutil, subprocess, sys, tempfile

ROOT = os.path.realpath(sys.argv[1])
ARM = sys.argv[2] if len(sys.argv) > 2 else ""
ARMS = ("static", "run", "planted", "real", "all")
MAX_COPY = 5000
MAX_GUIDE = 200000
IDS = ("prereqs vars download verify install overlay plugin setup intake hook-edit-listed hook-edit-other workspace-create hook-before gate-wrong hook-wrong "
       "gate-right hook-right status own-files own-workspace own-done upgrade-download upgrade-verify upgrade-install upgrade-switch upgrade-status source-build").split()
MAIN = IDS[:-1]
REAL = IDS[:IDS.index("status") + 1]
AFTER = IDS[IDS.index("overlay"):IDS.index("upgrade-download")]
DEFAULT_TRIPLE = "x86_64-unknown-linux-gnu"
TRIPLES = {"Linux:x86_64": DEFAULT_TRIPLE, "Darwin:arm64": "aarch64-apple-darwin"}
OLD, NEW = "0.1.0", "0.1.1"
LAST = {}
oks = 0
fails = 0
S = None


class Setup(Exception):
    pass


def ok(i):
    global oks
    print("ok   " + i)
    oks += 1


def bad(i, why=""):
    global fails
    print("FAIL " + i)
    if why:
        sys.stdout.write("     " + why.replace("\n", "\n     ")[:1500] + "\n")
    fails += 1


def check(i, cond, why=""):
    ok(i) if cond else bad(i, why)


def rd(p):
    with open(os.path.join(ROOT, p), encoding="utf-8", newline="") as fh:
        data = fh.read(MAX_GUIDE + 1)
    if len(data) > MAX_GUIDE:
        raise Setup(p + " is over the size bound")
    return data


# ------------------------------------------------------------------ guide parsing
FENCE_RE = re.compile(r"^```sh\n(.*?)^```\n", re.M | re.S)
STEP_RE = re.compile(r"^<!-- step: ([a-z-]+) -->\n```sh\n(.*?)^```\nExpected: ([^\n]*)\n", re.M | re.S)
FENCE_ALL_RE = re.compile(r"^```[a-z]*\n(.*?)^```", re.M | re.S)
RUSTUP = "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh && . \"$HOME/.cargo/env\"\n"
SRC_GIT_LINE = "SRC_GIT=https://github.com/ziyilam3999/bridlework-harness.git\n"
OLD_ENGINE = "<!-- step: old-engine -->\n```sh\nPREFIX=$HOME/bridlework\ntest -x \"$PREFIX/bin/harness\" && \"$PREFIX/bin/harness\" --version\n```\nExpected: exit 0; `harness 0.1.0`\n"


def parse(text):
    return STEP_RE.findall(text), len(FENCE_RE.findall(text))


def static_checks(text, readme):
    """Returns a list of (check id, passed, why)."""
    res = []
    steps, nfences = parse(text)
    ids = [s[0] for s in steps]
    res.append(("static-every-sh-block-has-marker-and-expected", nfences == len(steps), "sh blocks=%d marked+expected=%d" % (nfences, len(steps))))
    res.append(("static-step-ids-in-order", ids == IDS, "got %s" % ids))
    blocks = dict((s[0], s[1]) for s in steps)
    exps = dict((s[0], s[2]) for s in steps)
    vb = blocks.get("vars", "")
    res.append(("static-vars-picks-triple-by-uname", 'case "$(uname -s):$(uname -m)" in' in vb and all(t in vb for t in TRIPLES.values()),
                "vars block lacks the uname choice of %s" % sorted(TRIPLES.values())))
    res.append(("static-vars-has-literal-triple", all("TRIPLE=" + t in vb for t in TRIPLES.values()), "vars block lacks a literal TRIPLE= value"))
    others = [i for i, b in blocks.items() if i != "vars" and any(t in b for t in TRIPLES.values())]
    res.append(("static-triple-only-in-vars", not others, "also in %s" % others))
    res.append(("static-plugin-exports-six", all(("export " + v + "=") in blocks.get("plugin", "") for v in
               ("HARNESS_BIN", "HARNESS_TICKET_FILE", "HARNESS_SCOPE_FILE", "HARNESS_REPO_MAP", "HARNESS_RESULT_DIR", "HARNESS_CAPS_DIR"))))
    res.append(("static-expected-nonempty", all(s[2].strip() for s in steps)))
    badnet = []
    for i, b, _ in steps:
        for line in b.split("\n"):
            if re.search(r"(^|[;&|(]\s*)(curl|wget)\b", line) and not (('"$BASE/' in line or '"$SRC_URL"' in line) and "http" not in line):
                badnet.append(i)
    res.append(("static-downloads-only-via-BASE-and-SRC_URL", not badnet, "in %s" % badnet))
    soft = [l for i in ("download", "upgrade-download") for l in blocks.get(i, "").split("\n") if l.startswith("curl ") and not (l.startswith("curl -f") and l.endswith(" &&"))]
    res.append(("static-download-lines-fail-on-http-error-and-chain", not soft, "%s" % soft))
    res.append(("static-repo-line", re.search(r"^REPO=ziyilam3999/bridlework-harness$", vb, re.M) is not None and "<owner>" not in text, "REPO line or owner placeholder"))
    head = text.split("\n## ", 1)[0]
    want = ("Linux x86_64", "Apple silicon Mac (arm64)", "in order", "one terminal window", "stop at the first block", "404", "Build from source",
            "On Linux the downloaded engine needs glibc 2.34 or newer, for example Ubuntu 22.04 or Debian 12 (`ldd --version` shows yours).\nOn an older system it does not start.")
    res.append(("static-first-lines-both-systems-and-404", all(w in head for w in want), "the first lines lack %s" % [w for w in want if w not in head]))
    res.append(("static-no-publish-claim", not re.search(r"(?i)\bpublish", text), "a sentence says what is published"))
    fences = FENCE_ALL_RE.findall(text)
    badc = [b[:60] for b in fences if re.search(r"(^|[\s;&|(])#|<[A-Za-z][A-Za-z_-]*>", b, re.M)]
    res.append(("static-no-comment-or-placeholder-in-code-blocks", not badc, "in %r" % badc[:3]))
    up = text.split("\n## Upgrade\n", 1)[1].split("<!-- step:", 1)[0] if "\n## Upgrade\n" in text else ""
    res.append(("static-upgrade-says-when-and-which-blocks", all(w in up for w in ("only when", "newer version", "new terminal window", "vars", "plugin")), "Upgrade before its first block: %r" % up[:200]))
    before = text.split("<!-- step: prereqs -->", 1)[0].rstrip().split("\n\n")[-1]
    res.append(("static-browser-line-before-prereqs", "curl" in before and "web browser" in before, "before prereqs: %r" % before[:200]))
    res.append(("static-guide-has-unix-line-ends", "\r" not in text, "the guide holds a carriage return"))
    sb, se = blocks.get("source-build", ""), exps.get("source-build", "")
    res.append(("static-source-build-shape", sb.startswith(SRC_GIT_LINE) and "PREFIX=$HOME/bridlework\n" in sb and "git clone" in sb and "cargo build --release --locked" in sb
                and '"$PREFIX/plugins/claude"' in sb and sb.rstrip().endswith('"$PREFIX/bin/harness" --version'), "source-build block: %r" % sb[:300]))
    res.append(("static-source-build-expected-names-no-version", "last output line starts with `harness `" in se and not re.search(r"\d+\.\d+\.\d+", se), "source-build Expected: %r" % se))
    res.append(("static-source-build-names-the-compiler-packages",
                all(w in text.split("\n## Build from source\n")[-1] for w in ("xcode-select --install", "apt-get install build-essential"))))
    res.append(("static-rustup-block-is-one-line", [b for b in fences if "sh.rustup.rs" in b] == [RUSTUP], "the rustup block is not the one-line command"))
    if readme is not None:
        res.append(("static-readme-links-guide", "docs/install.md" in readme))
        res.append(("static-readme-no-stale-placeholder",
                    not [l for l in readme.split("\n") if re.search(r"(examples|docs|plugins/claude)/.*placeholder", l)]))
    return res


def arm_static():
    for r in static_checks(rd("docs/install.md"), rd("README.md")):
        check(r[0], r[1], r[2] if len(r) > 2 else "")


# ------------------------------------------------------------------ setup: scratch repo, two dists, two source archives
def run(args, **kw):
    return subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, **kw)


def out(r):
    return r.stdout.decode("utf-8", "replace")


def setup():
    global S, D0, D1, SRC0, SRC1, TRIPLE
    S = tempfile.mkdtemp(prefix="install-guide-smoke-")
    r = run(["git", "-C", ROOT, "ls-files", "-z", "-c"])
    files = [f for f in out(r).split("\0") if f]
    if not files or len(files) > MAX_COPY:
        raise Setup("tracked file count out of bounds")
    repo = os.path.join(S, "repo")
    for f in files:
        src = os.path.join(ROOT, f)
        if not os.path.isfile(src):
            continue
        dst = os.path.join(repo, f)
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        shutil.copy2(src, dst)
    ctoml = os.path.join(repo, "core/rust/harness/Cargo.toml")
    clock = os.path.join(repo, "core/rust/Cargo.lock")
    pjson = os.path.join(repo, "plugins/claude/.claude-plugin/plugin.json")
    cargo = open(ctoml, encoding="utf-8").read()
    ver = re.search(r'^version\s*=\s*"([^"]+)"', cargo, re.M).group(1)
    if ver != OLD:
        raise Setup("the guide's example versions are %s -> %s but Cargo.toml says %s" % (OLD, NEW, ver))
    dom = "example"
    dom += ".invalid"
    env = dict(os.environ, GIT_AUTHOR_NAME="smoke", GIT_AUTHOR_EMAIL="smoke@" + dom,
               GIT_COMMITTER_NAME="smoke", GIT_COMMITTER_EMAIL="smoke@" + dom)
    g = ["git", "-C", repo, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"]

    def git(*a):
        r = run(g + list(a), env=env)
        if r.returncode != 0:
            raise Setup("scratch git %s failed: %s" % (a[0], out(r)[-300:]))

    def build(v, dist, srcarc):
        r = run(["cargo", "build", "--release", "--locked"], cwd=os.path.join(repo, "core/rust"))
        if r.returncode != 0:
            raise Setup("engine build failed:\n" + out(r)[-800:])
        r = run(["sh", "ci/release-build.sh", "refs/tags/v" + v, dist], cwd=repo)
        if r.returncode != 0:
            raise Setup("release-build failed:\n" + out(r)[-800:])
        git("archive", "--format=tar.gz", "--prefix=bridlework-harness-%s/" % v, "-o", srcarc, "v" + v)

    D0, D1 = os.path.join(S, "dist-" + OLD), os.path.join(S, "dist-" + NEW)
    SRC0, SRC1 = os.path.join(S, "src-%s.tar.gz" % OLD), os.path.join(S, "src-%s.tar.gz" % NEW)
    git("init", "-q", "-b", "master")
    git("add", "-A")
    git("commit", "-q", "-m", "scratch")
    git("tag", "v" + OLD)
    build(OLD, D0, SRC0)
    # bump the scratch copy only: Cargo.toml, the harness entry of Cargo.lock (--locked), then plugin.json from the new engine
    open(ctoml, "w", encoding="utf-8").write(cargo.replace('version = "%s"' % OLD, 'version = "%s"' % NEW, 1))
    lock = open(clock, encoding="utf-8").read()
    lock2 = re.sub(r'(name = "harness"\nversion = ")%s(")' % re.escape(OLD), r"\g<1>%s\g<2>" % NEW, lock, count=1)
    if lock2 == lock:
        raise Setup("Cargo.lock has no harness entry at " + OLD)
    open(clock, "w", encoding="utf-8").write(lock2)
    r = run(["cargo", "build", "--release", "--locked"], cwd=os.path.join(repo, "core/rust"))
    if r.returncode != 0:
        raise Setup("engine rebuild failed:\n" + out(r)[-800:])
    pj = run([os.path.join(repo, "core/rust/target/release/harness"), "plugin", "plugin-json"])
    if pj.returncode != 0:
        raise Setup("plugin-json failed")
    open(pjson, "wb").write(pj.stdout)
    opjson = os.path.join(repo, "plugins/claude/orchestrator/.claude-plugin/plugin.json")
    opj = run([os.path.join(repo, "core/rust/target/release/harness"), "plugin", "plugin-json", "--profile", "orchestrator"])
    if opj.returncode != 0:
        raise Setup("orchestrator plugin-json failed")
    open(opjson, "wb").write(opj.stdout)
    git("add", "-A")
    git("commit", "-q", "-m", "bump")
    git("tag", "v" + NEW)
    build(NEW, D1, SRC1)
    m = glob.glob(os.path.join(D0, "bridlework-harness-engine-%s-*.tar.gz" % OLD))
    if len(m) != 1:
        raise Setup("expected exactly one engine asset in dist-" + OLD)
    TRIPLE = os.path.basename(m[0])[len("bridlework-harness-engine-%s-" % OLD):-len(".tar.gz")]
    for d in (D0, D1):
        os.chmod(d, 0o755)
        for f in os.listdir(d):
            os.chmod(os.path.join(d, f), 0o644)
    for f in (SRC0, SRC1):
        os.chmod(f, 0o644)


# ------------------------------------------------------------------ run the guide's blocks in one shell
def tool_path():
    dirs = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
    for t in ("curl", "sha256sum", "tar", "git", "bash", "python3", "cargo"):
        p = shutil.which(t)
        if p and os.path.dirname(p) not in dirs:
            dirs.append(os.path.dirname(p))
    return ":".join(dirs)


COUNTER = [0]


def override(step, block, dist, srcarc, triple, mutate):
    lines = []
    for line in block.split("\n"):
        for var, val in (("BASE", "file://" + dist), ("SRC_URL", "file://" + srcarc), ("SRC_GIT", os.path.join(S, "repo"))):
            if line.startswith(var + "="):
                line = var + "=" + val
        lines.append(line)
    b = "\n".join(lines)
    return mutate(step, b) if mutate else b


def run_guide(guide, only=None, extra_env=None, dists=None, mutate=None, resume=False, rust=False, raw=False, stop=False):
    """Run the guide's blocks (in the order `only` lists them, else in guide order) in ONE sh. Returns [(id, passed, why)]. resume: the folder and HOME of the last call; rust: the real cargo homes; raw: each block as the guide holds it (dists and mutate unused, RUSTUP_HOME not passed on); stop: no block runs after the first one that fails its Expected: line, and the list ends there."""
    if not resume:
        COUNTER[0] += 1
    d = os.path.join(S, "run%d" % COUNTER[0])
    home = os.path.join(d, "h")
    if not resume:
        os.makedirs(home)
        os.makedirs(os.path.join(d, "cargo-home"))
        os.makedirs(os.path.join(d, "rustup-home"))
    d0, s0, d1, s1 = dists or (D0, SRC0, D1, SRC1)
    steps, _ = parse(guide)
    if only is not None:
        steps.sort(key=lambda s: only.index(s[0]) if s[0] in only else len(steps))
    drv = []
    sel = []
    for n, (i, block, exp) in enumerate(steps):
        if only is not None and i not in only:
            continue
        if raw:
            blk = block
        elif i.startswith("upgrade"):
            blk = override(i, block, d1, s1, TRIPLE, mutate)
        else:
            blk = override(i, block, d0, s0, TRIPLE, mutate)
        with open(os.path.join(d, "step%d.sh" % n), "w", encoding="utf-8") as fh:
            fh.write(blk)
        drv.append('. "%s/step%d.sh" > "%s/out%d" 2>&1%s\necho $? > "%s/rc%d"' % (d, n, d, n, " </dev/null" if stop else "", d, n))
        sel.append((n, i, exp))
    with open(os.path.join(d, "driver.sh"), "w", encoding="utf-8") as fh:
        fh.write("\n".join(drv) + "\n")
    env = {"HOME": home, "PATH": tool_path(), "CARGO_HOME": os.path.join(d, "cargo-home"), "RUSTUP_HOME": os.path.join(d, "rustup-home")}
    if not raw and shutil.which("rustup") and os.environ.get("RUSTUP_HOME"):
        env["RUSTUP_HOME"] = os.environ["RUSTUP_HOME"]
    if rust:
        real = os.path.expanduser("~")
        env["CARGO_HOME"] = os.environ.get("CARGO_HOME") or os.path.join(real, ".cargo")
        env["RUSTUP_HOME"] = os.environ.get("RUSTUP_HOME") or os.path.join(real, ".rustup")
    if extra_env:
        env.update(extra_env)
    args = ["env", "-i"] + ["%s=%s" % kv for kv in env.items()] + ["sh"]
    if stop:
        sel = feed(args, d, drv, sel)
    else:
        run(args + [os.path.join(d, "driver.sh")], cwd=d)
    res = []
    for n, i, exp in sel:
        LAST.pop(i, None)
        try:
            rc, text = step_result(d, n)
        except OSError:
            res.append((i, False, "step did not finish (the shell ended early)"))
            continue
        LAST[i] = (rc, text)
        okk, why = expect(exp, rc, text)
        res.append((i, okk, why + "\n" + text[-600:] if not okk else ""))
    return res


def step_result(d, n):
    rc = int(open(os.path.join(d, "rc%d" % n)).read().strip())
    return rc, open(os.path.join(d, "out%d" % n), encoding="utf-8", errors="replace").read()


def feed(args, d, drv, sel):
    """One sh that reads the driver a block at a time; the next block is sent only when this one met its Expected: line. Returns the blocks sent."""
    p = subprocess.Popen(args, cwd=d, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    sent = []
    for line, (n, i, exp) in zip(drv, sel):
        sent.append((n, i, exp))
        p.stdin.write((line + "\necho next\n").encode("utf-8"))
        p.stdin.flush()
        # no line comes back when the block ended the shell
        if p.stdout.readline() != b"next\n" or not expect(exp, *step_result(d, n))[0]:
            break
    p.stdin.close()
    p.wait()
    return sent


def expect(exp, rc, text):
    m = re.search(r"\bexit (\d+)", exp)
    want = int(m.group(1)) if m else 0
    if rc != want:
        return False, "exit %d, expected %d" % (rc, want)
    lines = [l.strip() for l in text.split("\n") if l.strip()]
    m = re.search(r"first output line is `([^`]+)`", exp)
    if m and (not lines or lines[0] != m.group(1)):
        return False, "first line is not %r" % m.group(1)
    for t in TRIPLES.values():
        if t != TRIPLE:
            exp = re.sub(r"`[^`\n]*%s[^`\n]*`" % re.escape(t), "", exp)
    m = re.search(r"last output line (is|starts with) `([^`]+)`", exp)
    if m and (not lines or (lines[-1] != m.group(2) if m.group(1) == "is" else not lines[-1].startswith(m.group(2)))):
        return False, "last line is %r, not %r" % (lines[-1:], m.group(2))
    for tok, n in re.findall(r"`([^`]+)`(?: ×(\d+))?", exp):
        if n:
            if sum(1 for l in lines if tok in l) != int(n):
                return False, "expected %s lines with %r" % (n, tok)
        elif tok.isdigit():
            if tok not in lines:
                return False, "no output line equal to %s" % tok
        elif tok not in text:
            return False, "output lacks %r" % tok
    return True, ""


# ------------------------------------------------------------------ run
def arm_run():
    guide = rd("docs/install.md")
    res = run_guide(guide, only=MAIN)
    for i, passed, why in res:
        check(i, passed, why)
    check("run-all-steps-ran", [r[0] for r in res] == MAIN, "ran %s" % [r[0] for r in res])
    res = run_guide(guide, only=("source-build",) + tuple(AFTER), rust=True)
    for i, passed, why in res:
        check(i, passed, why)
    check("run-source-build-then-overlay-to-the-own-job", [r[0] for r in res] == ["source-build"] + AFTER and AFTER[-1] == "own-done", "ran %s" % [r[0] for r in res])


# ------------------------------------------------------------------ planted
def lt(i):
    return LAST.get(i, (-9, ""))


def first(*dirs):
    return ":".join(tuple(dirs) + (tool_path(),))


def stub(sdir, name, body):
    os.makedirs(sdir, exist_ok=True)
    with open(os.path.join(sdir, name), "w", encoding="utf-8") as fh:
        fh.write("#!/bin/sh\n" + body + "\n")
    os.chmod(os.path.join(sdir, name), 0o755)
    return sdir


def red(r, i, word):
    return bool(r) and r[0][0] == i and r[0][1] is False and word in r[0][2]


def arm_planted():
    guide = rd("docs/install.md")
    # (a) one flipped byte in the plugin tarball: verify must go red
    d = os.path.join(S, "tampered")
    shutil.copytree(D0, d)
    p = glob.glob(os.path.join(d, "bridlework-harness-claude-plugin-*.tar.gz"))[0]
    b = bytearray(open(p, "rb").read())
    b[len(b) // 2] ^= 0xFF
    open(p, "wb").write(bytes(b))
    res = dict((i, c) for i, c, _ in run_guide(guide, only=("prereqs", "vars", "download", "verify"), dists=(d, SRC0, D1, SRC1)))
    check("planted-a-tampered-tarball-fails-verify", res.get("download") and res.get("verify") is False, "results %s" % res)
    # (b) a HARNESS_ value at overlay time: overlay must go red (the real output, no special case)
    val = "plan" + "ted"
    res = dict((i, c) for i, c, _ in run_guide(guide, only=("prereqs", "vars", "download", "verify", "install", "overlay"),
                                               extra_env={"HARNESS_PRIVACY_LIST": val}))
    check("planted-b-harness-overlay-fails-overlay", res.get("install") and res.get("overlay") is False, "results %s" % res)
    # (c) a deleted marker: static must go red
    broken = guide.replace("<!-- step: verify -->\n", "", 1)
    sres = static_checks(broken, None)
    check("planted-c-deleted-marker-fails-static", broken != guide and any(not r[1] for r in sres), "static stayed green")
    # (d) an upgrade version with no dist: download must go red (curl -f)
    res = dict((i, c) for i, c, _ in run_guide(guide, only=("vars", "download", "upgrade-download"),
                                               mutate=lambda s, b: b.replace("VERSION=" + NEW, "VERSION=9.9.9", 1) if s == "upgrade-download" else b))
    check("planted-d-missing-dist-fails-download", res.get("download") and res.get("upgrade-download") is False and lt("upgrade-download")[0] != 0,
          "results %s" % res)
    # (e) each of the four download files missing: download must go red
    names = ("bridlework-harness-claude-plugin-%s.tar.gz" % OLD, "bridlework-harness-engine-%s-%s.tar.gz" % (OLD, TRIPLE), "SHA256SUMS")
    for n, fn in enumerate(names + ("src.tar.gz",)):
        d = os.path.join(S, "nofile%d" % n)
        shutil.copytree(D0, d)
        n < 3 and os.remove(os.path.join(d, fn))
        res = dict((i, c) for i, c, _ in run_guide(guide, only=("prereqs", "vars", "download"), dists=(d, os.path.join(d, fn) if n == 3 else SRC0, D1, SRC1)))
        check("planted-e%d-download-without-%s-is-red" % (n, fn), res.get("download") is False and lt("download")[0] != 0, "results %s" % res)
    # (f) a git or python3 that exits 1, and curl, tar, bash or the checksum tool absent from PATH: prereqs must go red and name the fix
    for n, t in enumerate(("git", "python3")):
        r = run_guide(guide, only=("prereqs",), extra_env={"PATH": first(stub(os.path.join(S, "bad%d" % n), t, "exit 1"))})
        check("planted-f%d-%s-exiting-1-fails-prereqs" % (n, t), red(r, "prereqs", "xcode-select --install") and "apt-get install" in r[0][2], "results %s" % r)
    sums = "shasum" if sys.platform == "darwin" else "sha256sum"
    for n, t in enumerate(("curl", "tar", "bash", sums)):
        sd = os.path.join(S, "nop%d" % n)
        os.makedirs(sd)
        for u in ("sh", "uname", "curl", "tar", "git", "python3", "bash", "shasum", "sha256sum"):
            if u != t and shutil.which(u):
                os.symlink(shutil.which(u), os.path.join(sd, u))
        r = run_guide(guide, only=("prereqs",), extra_env={"PATH": sd})
        check("planted-f%d-%s-absent-fails-prereqs" % (n + 2, t), red(r, "prereqs", "xcode-select --install"), "results %s" % r)
    # (g) a stubbed uname: vars picks its engine, or refuses and download runs no curl
    log = os.path.join(S, "curl-calls")
    for sysname, machine in (("Linux", "x86_64"), ("Darwin", "arm64"), ("Darwin", "x86_64"), ("Linux", "aarch64"), ("Linux", "arm64")):
        ud = stub(os.path.join(S, "un-" + sysname), "uname", '[ "$1" = -s ] && echo %s || echo %s' % (sysname, machine))
        cd = stub(os.path.join(S, "cu"), "curl", 'echo call >> "$SMOKE_CURL_LOG"\nexec "$SMOKE_CURL" "$@"')
        open(log, "w").close()
        r = run_guide(guide, only=("vars", "download"), extra_env={"PATH": first(ud, cd), "SMOKE_CURL_LOG": log, "SMOKE_CURL": shutil.which("curl")})
        tri = TRIPLES.get(sysname + ":" + machine)
        tag = "planted-g-uname-%s-%s-" % (sysname, machine)
        if tri:
            check(tag + "picks-its-engine", lt("vars")[0] == 0 and lt("vars")[1].strip() == OLD + " " + tri and r[1][1] == (tri == TRIPLE),
                  "vars %r, download %r" % (lt("vars")[1][-200:], r[1][2][-300:]))
        else:
            check(tag + "vars-refuses-and-download-fetches-nothing", r[0][1] is False and lt("vars")[0] != 0 and ("%s %s" % (sysname, machine)) in lt("vars")[1]
                  and r[1][1] is False and lt("download")[0] != 0 and not os.path.getsize(log), "vars %r, download %r" % (lt("vars")[1][-200:], r[1][2][-300:]))
    # (h) the other system's checksum tool exits 1: verify and upgrade-verify must still pass
    r = run_guide(guide, only=("prereqs", "vars", "download", "verify", "install", "upgrade-download", "upgrade-verify"),
                  extra_env={"PATH": first(stub(os.path.join(S, "oth"), "sha256sum" if sums == "shasum" else "shasum", "exit 1"))})
    check("planted-h-verify-uses-this-systems-tool", len(r) == 7 and all(c for _, c, _ in r), "results %s" % r)
    # (i) a failed upgrade download, or a missing source archive alone: the old engine stays
    up, got = ("vars", "plugin", "upgrade-download", "upgrade-verify", "upgrade-install", "upgrade-switch"), []
    for src1, ver, red_ids in ((SRC1, "9.9.9", up[2:]), (SRC1 + ".none", NEW, ("upgrade-download", "upgrade-install", "upgrade-switch"))):
        run_guide(guide, only=("prereqs", "vars", "download", "verify", "install", "plugin"))
        res = dict((i, c) for i, c, _ in run_guide(guide, only=up, dists=(D0, SRC0, D1, src1), resume=True,
                                                mutate=lambda s, b: b.replace("VERSION=" + NEW, "VERSION=" + ver, 1) if s == "upgrade-download" else b))
        r = run_guide(guide + OLD_ENGINE, only=("old-engine",), resume=True)
        got.append((all(res.get(i) is False for i in red_ids) and r[0][1] is True, res, r))
    check("planted-i-failed-upgrade-keeps-old-install", all(g[0] for g in got), "results %s" % got)
    # (j) Windows line ends: static must go red
    crlf = guide.replace("\n", "\r\n")
    sres = dict((r[0], r[1]) for r in static_checks(crlf, None))
    check("planted-j-windows-line-ends-fail-static", crlf != guide and sres.get("static-guide-has-unix-line-ends") is False, "static stayed green")
    # (l) something of the reader where a block makes a folder: the block stops, HOME stays as it was, and each block but source-build passes once that thing has another name
    def snap(top):
        paths = [os.path.join(a, n) for a, ds, fs in os.walk(top) for n in ds + fs]
        return dict((p, os.readlink(p) if os.path.islink(p) else open(p, "rb").read() if os.path.isfile(p) else None) for p in paths)

    for step, name, earlier in (("download", "downloads/" + OLD, ("vars",)), ("install", "bridlework", ("vars", "download")),
                                ("setup", "bridlework-example", ("vars", "plugin")), ("upgrade-download", "downloads/" + NEW, ("vars",)),
                                ("upgrade-install", "bridlework.new", ("vars", "upgrade-download")),
                                ("upgrade-switch", "bridlework.old", ("vars", "plugin")), ("own-files", "bridlework-mine", ("vars",)), ("source-build", "bridlework", ())):
        if step in ("download", "source-build"):
            run_guide(guide, only=())   # a new HOME
        home = os.path.join(S, "run%d" % COUNTER[0], "h")
        top = os.path.join(home, name)
        os.makedirs(os.path.dirname(top), exist_ok=True)
        for kind in ("folder", "empty-folder", "file", "broken-link", "earlier-try"):
            if kind == "earlier-try":
                if step == "source-build":   # the arm run builds from source
                    break
                r = run_guide(guide, only=earlier + (step,), resume=True)[-1:]
                check("planted-l-%s-passes-after-the-rename" % step, len(r) == 1 and r[0][:2] == (step, True), "results %s" % r)
                if step == "upgrade-switch":   # a second run finds no new version to switch to
                    break
            elif kind == "broken-link":
                os.symlink(top + ".gone", top)
            elif kind != "file":
                os.mkdir(top)
            if kind in ("folder", "file"):
                with open(os.path.join(top, "README.md") if kind == "folder" else top, "w", encoding="utf-8") as fh:
                    fh.write("mine\n")
            was = snap(home)
            # a new shell: the blocks before it set its variables, and a download block among them stops at the folder it made
            r = run_guide(guide, only=earlier + (step,), resume=True)[-1:]
            # the mkdir of a newer Linux says "Already exists" at a broken link
            check("planted-l-%s-stops-at-%s" % (step, kind), (red(r, step, "File exists") or kind == "broken-link" and red(r, step, "mkdir: Already exists")) and snap(home) == was, "results %s, unchanged %s" % (r, snap(home) == was))
            if (step, kind) == ("setup", "folder"):
                r = run_guide(guide, only=("vars", "plugin", "setup"), resume=True, mutate=lambda s, b: b.replace('/bridlework-example"', '/other"', 1))
                check("planted-l-setup-passes-with-another-W", len(r) == 3 and all(c for _, c, _ in r), "results %s" % r)
            if kind != "earlier-try":   # the next steps use what the earlier try made
                os.rename(top, top + "." + kind)
    # (m) the own job: the path hook's setting left on the project, then a change the check does not pass
    own = ("prereqs", "vars", "download", "verify", "install", "own-files", "own-workspace", "own-done")
    for tag, step, was, now, words in (("setting-on-the-project-is-refused", "own-workspace", 'mine=$MT"', 'mine=$P"', ("exit 2, expected 0", "\nrefused: the edit is outside the repo")),
                                      ("wrong-change-fails-the-gate", "own-done", "printf 'two", "printf 'three", ("exit 1, expected 0", "result=fail"))):
        res = dict((i, (c, w)) for i, c, w in run_guide(guide, only=own, mutate=lambda s, b: b.replace(was, now, 1) if s == step else b))
        check("planted-m-own-job-" + tag, res.get(own[own.index(step) - 1], (0,))[0] and res.get(step, (1, ""))[0] is False and all(w in res[step][1] for w in words), "results %s" % res)
    # (k) the arm real through main, with stand-ins for curl and tar first in PATH: curl serves the public addresses from a dist and logs each one it is asked; tar logs each call and runs the real tar
    rel = "https://github.com/ziyilam3999/bridlework-harness/releases/download/v" + OLD + "/"
    addrs = [rel + "bridlework-harness-claude-plugin-%s.tar.gz" % OLD, rel + "bridlework-harness-engine-%s-%s.tar.gz" % (OLD, TRIPLE),
             rel + "SHA256SUMS", "https://github.com/ziyilam3999/bridlework-harness/archive/refs/tags/v" + OLD + ".tar.gz"]
    empty, tam, root = os.path.join(S, "kempty"), os.path.join(S, "ktam"), os.path.join(S, "kroot")
    os.makedirs(empty)
    shutil.copytree(D0, tam)
    p = glob.glob(os.path.join(tam, "bridlework-harness-claude-plugin-*.tar.gz"))[0]
    b = bytearray(open(p, "rb").read())
    b[len(b) // 2] ^= 0xFF
    open(p, "wb").write(bytes(b))
    short = os.path.join(S, "kshort")   # SHA256SUMS without the plugin's line: sha256 -c --ignore-missing exits 0, with one OK
    shutil.copytree(D0, short)
    with open(os.path.join(D0, "SHA256SUMS"), encoding="utf-8") as fh:
        kept = [l for l in fh if "claude-plugin" not in l]
    with open(os.path.join(short, "SHA256SUMS"), "w", encoding="utf-8") as fh:
        fh.write("".join(kept))
    for part in ("ci", "docs"):
        os.makedirs(os.path.join(root, part))
    shutil.copy2(os.path.join(ROOT, "ci/install-guide-smoke.sh"), os.path.join(root, "ci"))
    with open(os.path.join(root, "docs/install.md"), "w", encoding="utf-8") as fh:
        fh.write(guide.split("<!-- step: status -->\n", 1)[0])
    changed = os.path.join(S, "kchanged")   # a copy of the script that adds a comment line to each block it runs as written
    shutil.copytree(root, changed)
    with open(os.path.join(changed, "docs/install.md"), "w", encoding="utf-8") as fh:
        fh.write(guide)
    # guides whose vars block first reads a line of input, ends the shell with exit 0, or prints what is wanted and exits 3
    vb, odd = dict((x[0], x[1]) for x in parse(guide)[0])["vars"], {}
    for tag, blk in (("reads", "read -r x || :\n" + vb), ("quits", "exit 0\n" + vb), ("code", vb + "(exit 3)\n")):
        odd[tag] = os.path.join(S, "k" + tag)
        shutil.copytree(changed, odd[tag])
        with open(os.path.join(odd[tag], "docs/install.md"), "w", encoding="utf-8") as fh:
            fh.write(guide.replace(vb, blk, 1))
    sc = os.path.join(changed, "ci/install-guide-smoke.sh")
    text = open(sc, encoding="utf-8").read().replace("            blk = block\n", '            blk = block + "\\n#"\n', 1)
    open(sc, "w", encoding="utf-8").write(text)
    # (tag, dist served, exit code, first FAIL, addresses asked in order, the root the script runs from)
    rows = (("release-is-green", D0, 0, [], addrs, ROOT), ("no-release-is-red-at-download", empty, 1, ["download"], addrs[:1], ROOT),
            ("tampered-release-is-red-at-verify", tam, 1, ["verify"], addrs, ROOT), ("short-checksum-list-is-red-at-verify", short, 1, ["verify"], addrs, ROOT),
            ("guide-without-status-is-red", D0, 1, ["real-all-blocks-ran"], addrs, root),
            ("changed-block-is-red", D0, 1, ["real-blocks-run-as-written"], addrs, changed),
            ("block-that-reads-input-is-green", D0, 0, [], addrs, odd["reads"]), ("block-that-ends-the-shell-is-red-there", D0, 1, ["vars"], [], odd["quits"]),
            ("wanted-output-with-a-wrong-exit-code-is-red-there", D0, 1, ["vars"], [], odd["code"]))
    for n, (tag, dist, code, first_fail, asked, at) in enumerate(rows):
        sd = os.path.join(S, "k%d" % n)
        os.makedirs(sd)
        for f in os.listdir(dist):
            shutil.copy2(os.path.join(dist, f), sd)
        shutil.copy2(SRC0, os.path.join(sd, "v" + OLD + ".tar.gz"))
        log, tars = os.path.join(sd, "calls"), os.path.join(sd, "tar-calls")
        open(log, "w").close()
        open(tars, "w").close()
        # the install block unpacks with tar: a call in this log says a block after verify ran
        stub(sd, "tar", 'echo call >> "%s"\nexec "%s" "$@"' % (tars, shutil.which("tar")))
        # -O keeps the last path part, -o names the file; an address with no file behind it is a 404
        stub(sd, "curl", 'u=""; o=""\nwhile [ $# -gt 0 ]; do case "$1" in -o) o="$2" ;; http*) u="$1" ;; esac; shift; done\necho "$u" >> "%s"\n'
             'f="${u##*/}"\n[ -f "%s/$f" ] && cp "%s/$f" "${o:-$f}" || { echo "curl: (22) The requested URL returned error: 404" >&2; exit 22; }\n' % (log, sd, sd))
        r = run(["sh", os.path.join(at, "ci/install-guide-smoke.sh"), "real"], env={"PATH": os.environ.get("PATH", ""), "SMOKE_REAL_PATH": sd})
        fails_ = [l[5:] for l in out(r).split("\n") if l.startswith("FAIL ")]
        got = (r.returncode, fails_[:1], [l for l in open(log, encoding="utf-8").read().split("\n") if l])
        under = out(r).split("FAIL download\n")[-1].split("FAIL ")[0]   # the output shown under a failed download
        listed = [l[5:] for l in out(r).split("\n") if l.startswith(("ok   ", "FAIL ")) and l[5:] in REAL]
        early = first_fail in (["vars"], ["download"], ["verify"])
        ends = not early or (listed == REAL[:REAL.index(first_fail[0]) + 1] and not os.path.getsize(tars))
        whole = (listed == REAL) == ("real-all-blocks-ran" not in fails_)
        check("planted-k-real-" + tag, got == (code, first_fail, asked) and whole and (first_fail != ["download"] or "error: 404" in under) and ends
              and (early or os.path.getsize(tars) > 0), "exit %d, first FAIL %s, asked %s" % got + ", listed %s" % listed)


# ------------------------------------------------------------------ real
def arm_real():
    """The guide's step blocks from prereqs to status, as docs/install.md holds them, up to the first one that fails. The scratch folder holds the step files and the new HOME the blocks run with."""
    global S, TRIPLE
    S = tempfile.mkdtemp(prefix="install-guide-real-")
    u = os.uname()
    TRIPLE = TRIPLES.get(u.sysname + ":" + u.machine, "")
    guide = rd("docs/install.md")
    seam = os.environ.get("SMOKE_REAL_PATH")
    res = run_guide(guide, only=REAL, raw=True, stop=True, dists=(None,) * 4, extra_env={"PATH": first(seam)} if seam else None)
    for i, passed, why in res:
        check(i, passed, why)
    files = glob.glob(os.path.join(S, "run%d" % COUNTER[0], "step*.sh"))
    ran = [open(f, encoding="utf-8").read() for f in sorted(files, key=lambda f: int(re.sub(r"\D", "", os.path.basename(f))))]
    blocks = dict((s[0], s[1]) for s in parse(guide)[0])
    check("real-blocks-run-as-written", bool(ran) and ran == [blocks[i] for i in REAL if i in blocks], "the step files differ from the guide's blocks in number, order or text")
    check("real-all-blocks-ran", [r[0] for r in res] == REAL, "ran %s" % [r[0] for r in res])


def main():
    global S
    if ARM not in ARMS:
        sys.stderr.write("usage: install-guide-smoke.sh <static|run|planted|real|all>\n")
        return 2
    try:
        if ARM == "real":
            arm_real()
        if ARM in ("static", "all"):
            arm_static()
        if ARM in ("run", "planted", "all"):
            setup()
            if ARM in ("run", "all"):
                arm_run()
            if ARM in ("planted", "all"):
                arm_planted()
    except Setup as e:
        sys.stderr.write("setup error: %s\n" % e)
        return 2
    finally:
        if S:
            shutil.rmtree(S, ignore_errors=True)
    print("%d ok, %d failed" % (oks, fails))
    return 0 if fails == 0 else 1


sys.exit(main())
PY
