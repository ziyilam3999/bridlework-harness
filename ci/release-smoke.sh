#!/bin/sh
# Smoke for the release job (tickets 3676, 3695). Usage: ci/release-smoke.sh <arm>
# Arms: static lint planted clean failclosed realbundle glibc page all
# The driver builds scratch git repos in a temp folder and RUNS THE WORKFLOW FILE'S OWN `run:` TEXT, extracted by step name with
# the step's own `env:` values. The job graph (which job waits for which) is READ FROM .github/workflows/release.yml; the driver
# never hard-codes "publish after scan". Checkout, Build engine, Upload and Download are stood in for (scratch repo, a copy of the
# built engine, the artifacts copied across). `gh` is a stub on PATH that records its argv to a marker file.
# Job `mac` is stood in for too: its check runs on a script engine under a `codesign` stub, and it hands on a stand-in for the
# engine the host does not build. The smoke therefore runs on Linux x86_64 or an Apple chip Mac.
# The extra-engine, glibc and page checks call ci/release-build.sh directly, the first two with stand-in engines.
# The deny list is the dummy sentinel list, never the real secret; a home path is assembled at run time from pieces.
# Prints "ok <id>" / "FAIL <id>" per check, then "N ok, M failed". Exit 0 only if every check of the arm holds, 1 otherwise,
# 2 on a setup error.
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 2
exec python3 -I - "$here/.." "$@" <<'PY'
import gzip, hashlib, io, json, os, re, shutil, stat, subprocess, sys, tarfile, tempfile

ROOT = os.path.realpath(sys.argv[1])
ARM = sys.argv[2] if len(sys.argv) > 2 else ""
WF = os.path.join(ROOT, ".github", "workflows", "release.yml")
LINT = os.path.join(ROOT, "ci", "workflow-lint.sh")
ENGINE = os.path.join(ROOT, "core", "rust", "target", "release", "harness")
DEBUG_ENGINE = os.path.join(ROOT, "core", "rust", "target", "debug", "harness")
# The non-home-path classes the DEBUG engine's scan reports (the fixture generators and their markers are compiled only into
# debug builds). A release engine must show none of them. Measured after ticket 3695's change.
FIXTURE_CLASSES = {"credential", "session-link", "synthetic-test"}
# A built program is scanned without the loose rule, so the debug engine's credential class is not required (a strict rule
# may or may not see the joined fixture on a given platform); the other two still are.
DEBUG_PROGRAM_CLASSES = {"session-link", "synthetic-test"}
TOKEN = "zzfixturetoken"
LIST = TOKEN + "\n# sentinel-release-smoke-q9\n"
TAG = "v0.1.2"
PUSH_ONLY = "github.event_name == 'push'"      # the one job condition the driver models
LINUX = "x86_64-unknown-linux-gnu"
MAC = "aarch64-apple-darwin"
REPO = "example-owner/example-repo"
MAX_COPY = 5000                      # bound on files copied into a scratch repo (fail closed past it)
# The scan job's build line: an older Linux image, only core/rust mounted, no network.
OLD_LINUX_BUILD = ('docker run --rm --network none -e RUSTUP_TOOLCHAIN=1.99.1 -v "$GITHUB_WORKSPACE/core/rust:/src" -w /src '
                   'rust:1.99.1-slim-bookworm@sha256:f2c004e3d2d8b547e8cf7ffbc29205385f4e71d23e53e4e383065db5e9f822cd'
                   ' cargo build --release --locked --offline')

fails = 0
oks = 0
TMP = tempfile.mkdtemp(prefix="release-smoke-")


class Setup(Exception):
    pass


def ok(i):
    global oks
    print("ok   " + i)
    oks += 1


def bad(i):
    global fails
    print("FAIL " + i)
    fails += 1


def check(i, cond):
    ok(i) if cond else bad(i)


def setup_die(msg):
    sys.stderr.write("release-smoke: %s\n" % msg)
    shutil.rmtree(TMP, ignore_errors=True)
    sys.exit(2)


# ------------------------------------------------------------------ reading the workflow file
def read_wf(path):
    """{"top": {key: raw value}, "jobs": {id: {"props": {key: value}, "perm": {k: v}, "steps": [step]}}, "text": str}.
    Layout: jobs at 2 spaces, job keys at 4, steps `- ` at 6, step keys at 8."""
    text = open(path, encoding="utf-8").read()
    lines = text.split("\n")
    top, jobs = {}, {}
    cur = None
    ctx = None
    for l in lines:
        if not l.strip() or l.lstrip().startswith("#"):
            continue
        ind = len(l) - len(l.lstrip())
        if ind == 0:
            m = re.match(r"^([A-Za-z0-9_-]+):\s*(.*)$", l)
            if not m:
                raise Setup("unreadable top-level line")
            ctx = m.group(1)
            top[ctx] = m.group(2).strip()
            cur = None
            continue
        if ctx == "permissions":
            m = re.match(r"^\s+([\w-]+):\s*(\S+)$", l)
            if m:
                top.setdefault("_perm", {})[m.group(1)] = m.group(2)
            continue
        if ctx == "on":
            top["_on"] = top.get("_on", "") + l + "\n"
            continue
        if ctx != "jobs":
            continue
        m = re.match(r"^  ([A-Za-z0-9_-]+):\s*$", l)
        if m:
            cur = m.group(1)
            jobs[cur] = {"props": {}, "perm": {}, "blocks": [], "in": None}
            continue
        if cur is None:
            raise Setup("unreadable job line")
        j = jobs[cur]
        m = re.match(r"^    ([A-Za-z0-9_-]+):\s*(.*)$", l)
        if m:
            j["props"][m.group(1)] = m.group(2).strip()
            j["in"] = m.group(1)
            continue
        if j["in"] == "permissions":
            m = re.match(r"^      ([\w-]+):\s*(\S+)$", l)
            if m:
                j["perm"][m.group(1)] = m.group(2)
            continue
        if j["in"] == "steps":
            if re.match(r"^      - ", l):
                j["blocks"].append([l])
            elif j["blocks"]:
                j["blocks"][-1].append(l)
    for j in jobs.values():
        j["steps"] = [parse_step(b) for b in j.pop("blocks")]
    return {"top": top, "jobs": jobs, "text": text}


def parse_step(block):
    norm = ["        " + block[0][8:]] + block[1:]
    st = {"name": None, "uses": None, "run": None, "wd": None, "env": {}, "with": {}, "text": "\n".join(block)}
    i = 0
    while i < len(norm):
        l = norm[i]
        m = re.match(r"^        ([A-Za-z0-9_-]+):\s*(.*)$", l)
        if not m:
            raise Setup("unreadable step line")
        key, val = m.group(1), m.group(2).strip()
        if key in ("env", "with") and not val:
            i += 1
            while i < len(norm) and (not norm[i].strip() or len(norm[i]) - len(norm[i].lstrip()) > 8):
                mm = re.match(r"^\s+([A-Za-z0-9_-]+):\s*(.*)$", norm[i])
                if mm:
                    st[key][mm.group(1)] = mm.group(2).strip()
                else: raise Setup("unreadable step line")
                i += 1
            continue
        if key == "run" and re.fullmatch(r"[|>][-+0-9]*", val):
            body = []
            i += 1
            while i < len(norm) and (not norm[i].strip() or len(norm[i]) - len(norm[i].lstrip()) > 8):
                body.append(norm[i])
                i += 1
            ind = min([len(b) - len(b.lstrip()) for b in body if b.strip()] or [0])
            st["run"] = "\n".join(b[ind:] for b in body) + "\n"
            continue
        if key == "run":
            st["run"] = val + "\n"
        elif key == "name":
            st["name"] = val
        elif key == "uses":
            st["uses"] = val
        elif key == "working-directory":
            st["wd"] = val
        i += 1
    return st


def step(wf, job, name):
    for s in wf["jobs"][job]["steps"]:
        if s["name"] == name:
            return s
    raise Setup("step not found: %s/%s" % (job, name))


# ------------------------------------------------------------------ scratch repos and running steps
def base_env(extra=None):
    e = {k: v for k, v in os.environ.items() if not k.startswith("HARNESS_PRIVACY_")}
    e["GIT_CONFIG_GLOBAL"] = os.devnull
    e["GIT_CONFIG_SYSTEM"] = os.devnull
    if extra:
        e.update(extra)
    return e


def git(repo, *a, check_rc=True):
    r = subprocess.run(["git", "-C", repo] + list(a), stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=base_env())
    if check_rc and r.returncode != 0:
        raise Setup("git %s failed" % a[0])
    return r.stdout.decode("utf-8", "replace").strip()


def ensure_engine():
    """Always build (incremental, cheap when fresh), so no arm tests a stale engine."""
    r = subprocess.run(["cargo", "build", "--release", "--locked"], cwd=os.path.join(ROOT, "core", "rust"),
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if r.returncode != 0 or not os.path.isfile(ENGINE):
        setup_die("engine build failed")


def ensure_debug_engine():
    r = subprocess.run(["cargo", "build", "--locked"], cwd=os.path.join(ROOT, "core", "rust"),
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if r.returncode != 0 or not os.path.isfile(DEBUG_ENGINE):
        setup_die("debug engine build failed")


def engine_triple(path):
    """The target named by the binary's own header (the same rule ci/release-build.sh uses); None when unknown."""
    with open(path, "rb") as fh:
        h = fh.read(32)
    if h[:4] == b"\x7fELF" and h[4] == 2 and h[5] == 1:
        return {0x3E: "x86_64-unknown-linux-gnu", 0xB7: "aarch64-unknown-linux-gnu"}.get(int.from_bytes(h[18:20], "little"))
    if h[:4] == b"\xcf\xfa\xed\xfe":
        return {0x01000007: "x86_64-apple-darwin", 0x0100000C: "aarch64-apple-darwin"}.get(int.from_bytes(h[4:8], "little"))
    return None


def engine_tar_name():
    return "bridlework-harness-engine-0.1.2-%s.tar.gz" % engine_triple(ENGINE)


def scan_dist(repo, dist):
    """Run the workflow's own Scan text over a copy of a dist folder placed at $RUNNER_TEMP/dist; (rc, stdout, stderr, marker)."""
    s = step(read_wf(WF), "scan", "Scan")
    tmp = tempfile.mkdtemp(dir=TMP)
    shutil.copytree(dist, os.path.join(tmp, "dist"), symlinks=True)
    marker = os.path.join(tmp, "gh-marker")
    env = base_env({"PATH": stub_bin() + os.pathsep + os.environ.get("PATH", ""), "GH_MARKER": marker, "RUNNER_TEMP": tmp})
    rc, o, e = run_text(s, repo, env, LIST)
    return rc, o, e, marker


def make_template():
    """A scratch repo holding the worktree's committed-and-new files (never ignored ones, never the target folder)."""
    out = subprocess.run(["git", "-C", ROOT, "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
                         stdout=subprocess.PIPE, env=base_env())
    files = [f for f in out.stdout.decode("utf-8").split("\0") if f and not f.startswith("core/rust/target/")]
    if out.returncode != 0 or not files or len(files) > MAX_COPY:
        setup_die("cannot list the worktree files")
    dst = os.path.join(TMP, "template")
    for f in files:
        s = os.path.join(ROOT, f)
        if os.path.islink(s) or not os.path.isfile(s):
            continue
        d = os.path.join(dst, f)
        os.makedirs(os.path.dirname(d), exist_ok=True)
        shutil.copy2(s, d)
    for a in (["init", "-q"], ["config", "user.email", "ci"], ["config", "user.name", "smoke"],
              ["config", "maintenance.auto", "false"],   # git would repack in the background while scratch() copies the folder
              ["config", "core.hooksPath", os.devnull], ["add", "-A"], ["commit", "-q", "-m", "scratch"]):
        git(dst, *a)
    return dst


_template = []
_n = [0]


def scratch(tag=TAG, engine=True):
    if not _template:
        ensure_engine()
        _template.append(make_template())
    _n[0] += 1
    dst = os.path.join(TMP, "repo%d" % _n[0])
    shutil.copytree(_template[0], dst, symlinks=True)
    if engine:
        e = os.path.join(dst, "core", "rust", "target", "release", "harness")
        os.makedirs(os.path.dirname(e), exist_ok=True)
        shutil.copy2(ENGINE, e)
    if tag:
        git(dst, "tag", "-f", tag)
    return dst


def commit(repo, msg="change"):
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", msg)


def other_target():
    """The published engine that the host does not build."""
    host = engine_triple(ENGINE)
    if host not in (LINUX, MAC):
        setup_die("the host builds neither published engine")
    return LINUX if host == MAC else MAC


def script_engine(version="0.1.2", rc=0, signed=True):
    return ("#!/bin/sh\n%secho harness %s\nexit %d\n" % ("" if signed else "# unsigned\n", version, rc)).encode()


def hand_over(tmp, data, cut=False):
    """Stand in for the Download step of the scan job: the Mac engine (no run flag) and its sum; `cut` drops the last byte."""
    d = os.path.join(tmp, "mac-engine")
    os.makedirs(d)
    open(os.path.join(d, "harness"), "wb").write(data[:-1] if cut else data)
    open(os.path.join(d, "SHA256SUMS"), "w").write(hashlib.sha256(data).hexdigest() + "  harness\n")


def stub_bin():
    d = os.path.join(TMP, "stub")
    if not os.path.isdir(d):
        os.makedirs(d)
        p = os.path.join(d, "gh")
        with open(p, "w") as fh:
            fh.write('#!/bin/sh\necho "$*" >> "$GH_MARKER"\nexit 0\n')
        os.chmod(p, 0o755)
        # macOS: `codesign --verify --strict` prints nothing and exits 0 on a signed engine, 1 on one with the signature taken off
        # ("code object is not signed at all"). The stub knows that one call; any other flag, order or count is exit 2.
        c = os.path.join(d, "codesign")
        with open(c, "w") as fh:
            fh.write('#!/bin/sh\n[ "$#" -eq 3 ] && [ "$1 $2" = "--verify --strict" ] && [ -f "$3" ] || exit 2\n! grep -q "^# unsigned" "$3"\n')
        os.chmod(c, 0o755)
    return d


def resolve(v, secret):
    """The value of a step env entry: only the two expressions the workflow uses are modelled; anything else is a setup error."""
    m = re.fullmatch(r"\$\{\{\s*([\w.]+)\s*\}\}", v)
    if not m:
        if "${{" in v:
            raise Setup("unmodelled expression")
        return v
    if m.group(1) == "secrets.PRIVACY_LIST":
        return secret
    if m.group(1) == "github.token":
        return "dummy-token-not-real"
    raise Setup("unmodelled expression")


def run_text(s, cwd, env, secret):
    e = dict(env)
    for k, v in s["env"].items():
        r = resolve(v, secret)
        if r is None:
            e.pop(k, None)
        else:
            e[k] = r
    p = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", s["run"]], cwd=cwd, env=e,
                       stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")


def run_graph(wfpath, repo, secret=LIST, ref="refs/tags/" + TAG, hook=None, no_engine=False, mac=None, handed=None, cut=False, event="push"):
    """Run the workflow's jobs in the order its own `needs:` allows. A job runs only if every job it needs exited 0.
    Returns {"rc": {job: rc}, "ran": [jobs], "out": {job: (stdout, stderr)}, "marker": path, "dist": path}.
    `hook(job, step name, ctx)` may change things just before a step runs. `mac` is what the Mac build makes (b"" = nothing),
    `handed` the bytes job `mac` hands on, `cut` drops their last byte on the way."""
    wf = read_wf(wfpath)
    jobs = wf["jobs"]
    need = {}
    for jid, j in jobs.items():
        n = j["props"].get("needs", "")
        need[jid] = [x for x in re.split(r"[\s,\[\]]+", n) if x]
        for x in need[jid]:
            if x not in jobs:
                raise Setup("job %s needs unknown job %s" % (jid, x))
    ctx = {"repo": repo, "rc": {}, "ran": [], "out": {}, "artifacts": {}, "wf": wf}
    ctx["tmp"] = tempfile.mkdtemp(dir=TMP)
    ctx["dist"] = os.path.join(ctx["tmp"], "dist")
    ctx["marker"] = os.path.join(ctx["tmp"], "gh-marker")
    env = base_env({"PATH": stub_bin() + os.pathsep + os.environ.get("PATH", ""), "GH_MARKER": ctx["marker"],
                    "GITHUB_REF": ref, "GITHUB_REF_NAME": ref.rsplit("/", 1)[-1], "GITHUB_REPOSITORY": REPO,
                    "RUNNER_TEMP": ctx["tmp"], "GITHUB_EVENT_NAME": event})
    pending = list(jobs)
    guard = 0
    while pending:
        guard += 1
        if guard > len(jobs) + 1:
            raise Setup("job graph does not resolve")
        progressed = False
        for jid in list(pending):
            if any(x in pending for x in need[jid]):
                continue
            pending.remove(jid)
            progressed = True
            if any(ctx["rc"].get(x) != 0 for x in need[jid]):
                continue                                   # a needed job failed: this job never starts
            cond = jobs[jid]["props"].get("if")
            if cond not in (None, PUSH_ONLY):
                raise Setup("unmodelled job condition")
            if cond and event != "push":
                continue                                   # skipped, as GitHub does
            ctx["ran"].append(jid)
            jrc = 0
            outs, errs = "", ""
            pub = os.path.join(ctx["tmp"], "pub-" + jid)
            os.makedirs(pub)
            for s in jobs[jid]["steps"]:
                if hook:
                    hook(jid, s["name"], ctx)
                if s["uses"]:
                    u = s["uses"]
                    if u.startswith("actions/checkout@"):
                        continue
                    if u.startswith("actions/upload-artifact@"):
                        p = os.path.join(pub if jid == "mac" else repo, s["with"]["path"].replace("${{ runner.temp }}", ctx["tmp"]))
                        ctx["artifacts"][s["with"]["name"]] = p
                        if not os.path.isdir(p):
                            jrc = 1
                            break
                        continue
                    if u.startswith("actions/download-artifact@"):
                        src = ctx["artifacts"].get(s["with"]["name"])
                        if not src:
                            jrc = 1
                            break
                        if s["with"]["name"] == "mac-engine":
                            hand_over(ctx["tmp"], handed if handed is not None else standin(other_target()), cut)
                        else:
                            shutil.copytree(src, os.path.join(pub, s["with"]["path"]), symlinks=True)
                        continue
                    raise Setup("unmodelled action")
                if s["run"] is None:
                    raise Setup("step without run or uses")
                if s["name"] == "Build engine":
                    want = ("cargo build --release --locked", "core/rust") if jid == "mac" else (OLD_LINUX_BUILD, None)
                    if (s["run"].strip(), s["wd"]) != want:
                        raise Setup("Build engine step changed")
                    if jid == "mac":
                        e = os.path.join(pub, "core", "rust", "target", "release")
                        os.makedirs(e)
                        shutil.copytree(os.path.join(repo, "plugins"), os.path.join(pub, "plugins"), symlinks=True)   # the checkout
                        data = script_engine() if mac is None else mac
                        if data:
                            open(os.path.join(e, "harness"), "wb").write(data)
                            os.chmod(os.path.join(e, "harness"), 0o755)
                        continue
                    if no_engine:
                        shutil.rmtree(os.path.join(repo, "core", "rust", "target"), ignore_errors=True)
                    continue                               # stand-in: the engine was copied into the scratch repo
                cwd = repo if jid == "scan" else pub
                if jid == "scan":
                    sec = secret
                else:
                    sec = None
                e = dict(env)
                if secret is None:
                    pass
                rc, so, se = run_text(s, cwd, e, sec if sec is not None else "")
                if s["name"] == "Scan" and secret is None:
                    # unset (not just blank): re-run with the variable removed
                    rc, so, se = run_text_unset(s, cwd, e)
                outs += so
                errs += se
                ctx["out"].setdefault(jid, {})[s["name"]] = (so, se, rc)
                if rc != 0:
                    jrc = rc
                    break
            ctx["rc"][jid] = jrc
            ctx["out"].setdefault(jid, {})["_all"] = (outs, errs, jrc)
        if not progressed:
            raise Setup("job graph does not resolve")
    return ctx


def run_text_unset(s, cwd, env):
    e = dict(env)
    for k in s["env"]:
        e.pop(k, None)
    p = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", s["run"]], cwd=cwd, env=e,
                       stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")


def step_in(repo, name, ref="refs/tags/" + TAG, secret=LIST, unset=False, dist=None, wf=None):
    """Run ONE named step of the scan job (the workflow's own text) in a scratch repo; returns (rc, out, err, dist)."""
    w = read_wf(wf or WF)
    s = step(w, "scan", name)
    tmp = tempfile.mkdtemp(dir=TMP)
    hand_over(tmp, standin(other_target()))
    dist = dist or os.path.join(tmp, "dist")
    env = base_env({"PATH": stub_bin() + os.pathsep + os.environ.get("PATH", ""), "GH_MARKER": os.path.join(tmp, "gh-marker"),
                    "GITHUB_REF": ref, "GITHUB_REF_NAME": ref.rsplit("/", 1)[-1], "GITHUB_REPOSITORY": REPO, "RUNNER_TEMP": tmp,
                    "GITHUB_EVENT_NAME": "push"})
    if unset:
        rc, o, e = run_text_unset(s, repo, env)
    else:
        rc, o, e = run_text(s, repo, env, secret)
    return rc, o, e, os.path.join(tmp, "dist"), os.path.join(tmp, "gh-marker")


def publish_in(dist, tmp=None):
    """Run the workflow's own Publish text over a copy of a dist folder (the Download stand-in)."""
    w = read_wf(WF)
    s = step(w, "publish", "Publish")
    d = tempfile.mkdtemp(dir=TMP)
    shutil.copytree(dist, os.path.join(d, "release-dist"), symlinks=True)
    marker = os.path.join(d, "gh-marker")
    env = base_env({"PATH": stub_bin() + os.pathsep + os.environ.get("PATH", ""), "GH_MARKER": marker, "GITHUB_REF": "refs/tags/" + TAG,
                    "GITHUB_REF_NAME": TAG, "GITHUB_REPOSITORY": REPO, "RUNNER_TEMP": d})
    rc, o, e = run_text(s, d, env, "")
    return rc, os.path.exists(marker), marker


def build_dist(repo):
    rc, o, e, dist, _ = step_in(repo, "Build release")
    return rc, dist


MAX_ENGINE = 64 * 1024 * 1024


# The version needs of a Linux stand-in: one group for each library, each need a name and its flag (2 = weak).
NEEDS = [[("GCC_4.2.0", 0)], [("GLIBC_2.4", 0), ("GLIBC_2.34", 0)]]


def version_table(code, needs):
    le = lambda v, n: v.to_bytes(n, "little")
    strs, tab = b"\x00", b""
    for i, group in enumerate(needs):
        auxs = b""
        for j, (name, flag) in enumerate(group):
            auxs += le(0, 4) + le(flag, 2) + le(0, 2) + le(len(strs), 4) + le(16 if j + 1 < len(group) else 0, 4)
            strs += name.encode() + b"\x00"
        tab += le(1, 2) + le(len(group), 2) + le(0, 4) + le(16, 4) + le(16 + len(auxs) if i + 1 < len(needs) else 0, 4) + auxs
    head = ELF_HEAD + b"\x02\x01" + bytes(12) + le(code, 2) + bytes(20) + le(64, 8) + bytes(10) + le(64, 2) + le(3, 2) + bytes(2)
    sec = lambda typ, off, size, link, info: le(0, 4) + le(typ, 4) + bytes(16) + le(off, 8) + le(size, 8) + le(link, 4) + le(info, 4) + bytes(16)
    return head + bytes(64) + sec(3, 256, len(strs), 0, 0) + sec(0x6FFFFFFE, 256 + len(strs), len(tab), 1, len(needs)) + strs + tab


def standin(triple, size=None, needs=NEEDS):
    """The bytes of a stand-in engine: the target's header, for Linux also `needs`, then zero padding up to `size` bytes (default: 64 bytes of padding)."""
    head, code = TARGETS[triple]
    h = version_table(code, needs) if head == ELF_HEAD else head + code.to_bytes(4, "little")
    return h + b"\x00" * ((size or len(h) + 64) - len(h))


def write_file(data, mode=0o644):
    """Write bytes to a temp file with this mode; returns the path."""
    p = os.path.join(tempfile.mkdtemp(dir=TMP), "file")
    open(p, "wb").write(data)
    os.chmod(p, mode)
    return p


def build_args(repo, *args):
    """Run ci/release-build.sh in a scratch repo with these arguments; (rc, stdout, stderr)."""
    p = subprocess.run(["sh", "ci/release-build.sh"] + list(args), cwd=repo, env=base_env({"GITHUB_REF": "refs/tags/" + TAG}),
                       stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")


def build_with(repo, extras):
    """ci/release-build.sh as the release job gives it (the ref, then a new dist folder path), then the extra engine paths; (rc, stdout, stderr, that dist folder path)."""
    dist = os.path.join(tempfile.mkdtemp(dir=TMP), "dist")
    return build_args(repo, "refs/tags/" + TAG, dist, *extras) + (dist,)


def tar_name(t):
    return "bridlework-harness-engine-0.1.2-%s.tar.gz" % t


def engine_tar(path, t):
    """(member names, harness bytes, harness mode, whole) of an engine tarball; ([], b"", None, False) when it cannot be read
    or a member it reads is missing. `whole`: whole records, two end blocks, the repo's LICENSE (0644), owner 0, gzip's time."""
    edir = tar_name(t)[:-len(".tar.gz")] + "/"
    try:
        gz = open(path, "rb").read(); raw = gzip.decompress(gz)
        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as et:
            mem = {m.name: m for m in et.getmembers()}
            return sorted(mem), et.extractfile(edir + "harness").read(), mem[edir + "harness"].mode, len(raw) % 10240 == 0 and raw.endswith(b"\x00" * 1024) and et.extractfile(edir + "LICENSE").read() == open(os.path.join(ROOT, "LICENSE"), "rb").read() and mem[edir + "LICENSE"].mode == 0o644 and all(m.mtime == int.from_bytes(gz[4:8], "little") > 0 and (m.uid, m.gid, m.uname, m.gname) == (0, 0, "", "") for m in mem.values())
    except Exception:
        return [], b"", None, False


# ------------------------------------------------------------------ arms
def page_cases():
    """The security page check of ci/release-build.sh: pages and .json files it refuses or takes; one commit per case."""
    page = open(os.path.join(ROOT, "SECURITY.md"), encoding="utf-8").read()
    hooks, deny = "plugins/claude/hooks/hooks.json", "plugins/claude/managed-settings.template.json"
    gone = lambda n: "SECURITY.md does not name the guard `%s` of " % n
    form = "SECURITY.md has on line %d a form which this check cannot read"
    odd = hooks + " has a hook command that is not one script of the bundle"
    command = lambda text: {hooks: json.dumps({"hooks": {"Stop": [{"hooks": [{"command": 'bash "${CLAUDE_PLUGIN_ROOT}/gh-text-hook.sh"'}, {"command": text}]}]}})}
    name, unread = "`path-restriction-hook`", deny + " cannot be read for its guards"
    without = page.replace(name, "one hook")
    cases = [("word", page.replace(name, "`my-path-restriction-hook`"), {}, gone(name[1:-1]) + hooks),
             ("deny", page.replace("`mcp__computer`", "a computer"), {}, gone("mcp__computer") + deny),
             ("second-file", page, {"plugins/claude/more.json": '{"permissions": {"deny": ["WebFetch"]}}'}, gone("WebFetch") + "plugins/claude/more.json"),
             ("no-guard", page, {hooks: '{"hooks": {}}'}, hooks + " switches on no guard"),
             ("no-deny", page, {deny: '{"permissions": {"deny": []}}'}, deny + " switches on no guard"),
             ("no-script", page, command("true"), odd),
             ("second-script", page, command('bash "${CLAUDE_PLUGIN_ROOT}/gh-text-hook.sh" && node more.js'), odd),
             ("other-script", page, command('bash "${CLAUDE_PLUGIN_ROOT}/no-hook.sh"'), odd), ("other-plugin", page, {hooks.replace("claude/", "claude/orchestrator/"): command('bash "${CLAUDE_PLUGIN_ROOT}/gh-text-hook.sh"')[hooks]}, odd.replace("claude/", "claude/orchestrator/")),
             ("second-hook", page.replace("`gh-text-hook`", "one"), {}, gone("gh-text-hook") + hooks), ("second-event", page.replace("`session-start-hook`", "one"), {}, gone("session-start-hook") + hooks),
             ("first-line", "    %s\n" % name + without, {}, form % 1), ("byte-order-mark", "\ufeff" + page, {}, form % 1),
             ("glued", without + "`a`%s`b`\n" % name[1:-1], {}, gone(name[1:-1]) + hooks),
             ("code-signs", page + "`%s`\n" % "".join(chr(n) for n in range(32, 127) if n != 96).replace("//", "/"), {}, ""),
             ("no-page", None, {}, "SECURITY.md is missing"), ("list-json", page, {"plugins/claude/more.json": "\ufeff[]"}, ""),
             ("crlf", page.replace("\n", "\r\n"), {}, ""),
             ("crlf-line", (page + "\t").replace("\n", "\r\n"), {}, form % (page.count("\n") + 1)), ("old-mac", page.replace("\n", "\r"), {}, "")]
    for n, start in enumerate(["# ", "## ", "- ", "", " ", "  ", "(", '"', "[a-b/c.d 1](a-b/c.d1)"]):
        cases.append(("taken-%d" % n, without + start + "%s Az.,;:'\"()/?-09 [a](b)" % name, {}, ""))
    bodies = {"bad-json": "{", "deny-text": '{"permissions": {"deny": "mcp__github"}}', "deny-number": '{"permissions": {"deny": [1]}}',
              "list-permissions": '{"permissions": []}', "no-hooks": '{"hooks": {"Stop": [{}]}}',
              "event-object": '{"hooks": {"Stop": {}}}', "hooks-text": '{"hooks": {"Stop": [{"hooks": ""}]}}'}
    cases += [(label, page, {deny: body}, unread) for label, body in bodies.items()]
    forms = {"fence": "```\n%s\n```", "indent": "    %s", "three-blanks": "   a %s", "tab": "\t%s", "blanks": " \n%s", "list-indent": "-     %s",
             "nested-list": "- - %s", "deep-heading": "### %s", "sign-start": "#%s", "item-start": "-%s", "item-mark": "+ %s", "table": "| a |\n|---|\n| b | %s |",
             "underline": "---\n%s", "columns": ":-\n%s", "footnote": "x[^%s] y", "formula": "$%s$", "html": "<b title='%s'>", "comment": "<!-- %s -->",
             "web": "https://a.b/%s", "web-www": "www.a.b/%s", "split": "`a\nb` %s", "double": "`%s`", "pair": "`a`%s", "empty-code": "`` %s",
             "code-tab": "`\t` %s", "code-delete": "`\x7f` %s", "code-letter": "`\u00e9` %s", "link-name": "[%s](a)", "link-empty": "[](a) %s",
             "link-no-path": "[a]() %s", "link-title": "[a](b 'c') %s", "link-colon": "[a](b:c) %s", "link-sign": "[a:b](c) %s", "definition": "[a]: %s"}
    forms.update({"start-%d" % ord(c): c + "a %s" for c in "0.,;:')/?-"})
    forms.update({"sign-%d" % ord(c): "a" + c + "b %s" for c in "!#$%&*+<=>@[\\]^_`{|}~\t\x0c\u00a0\u00e9\ufeff"})
    cases += [(label, without + "\n" + text.replace("%s", name) + "\n", {}, form % (without.count("\n") + 2)) for label, text in forms.items()]
    for label, text, files, want in cases:
        repo = scratch()
        if text is None:
            os.remove(os.path.join(repo, "SECURITY.md"))
        else:
            files = dict(files, **{"SECURITY.md": text})
        for path, body in files.items():
            open(os.path.join(repo, path), "w", encoding="utf-8", newline="").write(body)
        commit(repo)
        git(repo, "tag", "-f", TAG)
        rc, o, e, d = build_with(repo, [])
        good = (rc == 1 and e == "release-build: %s\n" % want and not os.path.exists(d)) if want else rc == 0
        check("failclosed-page-%s" % label, good)


def arm_static():
    try:
        wf = read_wf(WF)
    except (Setup, OSError) as ex:
        bad("static-readable:%s" % ex)
        return
    for name, odd in (("value", ["      - run: a", "          b"]), ("with-value", ["      - with:", "          a: x", "            b"])):
        try:
            stopped = not parse_step(odd)
        except Setup:
            stopped = True
        check("static-step-%s-on-two-lines-is-a-setup-error" % name, stopped)
    text = wf["text"]
    on = wf["top"].get("_on", "")
    check("static-triggers-push-tags-only-semver-and-a-bare-dispatch",
          re.fullmatch(r"\s*push:\s*\n\s*tags:\s*\['v\[0-9\]\+\.\[0-9\]\+\.\[0-9\]\+'\]\s*\n  workflow_dispatch:\n", on) is not None)
    check("static-top-permissions-contents-read-only", wf["top"].get("_perm") == {"contents": "read"})
    jobs = wf["jobs"]
    check("static-job-ids-mac-scan-and-publish", sorted(jobs) == ["mac", "publish", "scan"])
    scan, pub, mac = jobs.get("scan"), jobs.get("publish"), jobs.get("mac")
    if not scan or not pub or not mac:
        return
    check("static-mac-runs-on-macos-15-with-no-need-grant-or-environment",
          mac["props"].get("runs-on") == "macos-15" and not mac["perm"] and not {"needs", "permissions", "environment"} & set(mac["props"]))
    check("static-mac-step-order", [s["name"] for s in mac["steps"]] == ["Checkout", "Build engine", "Check engine", "Upload"])
    up = step(wf, "mac", "Upload")["with"]
    check("static-mac-artifact-is-its-own-folder-kept-one-day", up.get("path") == "mac-engine" and up.get("retention-days") == "1")
    used = [l.strip() for s in scan["steps"] for l in s["text"].split("\n") if "mac-engine" in l]
    check("static-scan-only-sums-and-packs-the-mac-engine", used == [
        "name: mac-engine", "path: ${{ runner.temp }}/mac-engine", '(cd "$RUNNER_TEMP/mac-engine" && sha256sum -c SHA256SUMS)',
        'sh ci/release-build.sh "$ref" "$RUNNER_TEMP/dist" "$RUNNER_TEMP/mac-engine/harness"'])
    # a run line can reach the file without its folder name (a glob), so the commands read from the job's steps are compared with a list
    check("static-scan-runs-these-lines-only", [l for s in scan["steps"] for l in (s["run"] or "").splitlines()] == [
        OLD_LINUX_BUILD, '(cd "$RUNNER_TEMP/mac-engine" && sha256sum -c SHA256SUMS)',
        "ref=$GITHUB_REF",
        'if [ "$GITHUB_EVENT_NAME" = workflow_dispatch ]; then',
        "  tag=v$(python3 -I -c 'import json; print(json.load(open(\"plugins/claude/.claude-plugin/plugin.json\"))[\"version\"])')",
        '  git tag -f "$tag"',
        "  ref=refs/tags/$tag",
        "fi",
        'sh ci/release-build.sh "$ref" "$RUNNER_TEMP/dist" "$RUNNER_TEMP/mac-engine/harness"',
        'sh ci/privacy-release-artifacts.sh "$RUNNER_TEMP/dist"'])
    build = step(wf, "scan", "Build engine")["run"] or ""
    pin = open(os.path.join(ROOT, "core", "rust", "rust-toolchain.toml"), encoding="utf-8").read()
    nums = [re.findall(r" rust:([0-9.]+)-", build), re.findall(r" RUSTUP_TOOLCHAIN=(\S+)", build),
            re.findall(r'^channel = "([^"]+)"$', pin, re.M)]
    check("static-scan-image-toolchain-and-pin-name-one-rust", len(nums[0]) == 1 and nums[0] == nums[1] == nums[2])
    for jid, lines in (("mac", ["run: cargo build --release --locked", "working-directory: core/rust"]), ("scan", ["run: " + OLD_LINUX_BUILD])):
        check("static-%s-build-step-holds-its-known-lines-only" % jid,
              step(wf, jid, "Build engine")["text"].split("\n") == ["      - name: Build engine"] + ["        " + l for l in lines])
    check("static-scan-needs-mac", scan["props"].get("needs") == "mac")
    check("static-scan-step-order", [s["name"] for s in scan["steps"]] == ["Checkout", "Build engine", "Download", "Build release", "Scan", "Upload"])
    allsec = [(jid, s["name"]) for jid, j in jobs.items() for s in j["steps"] if "secrets." in s["text"]]
    check("static-only-scan-step-holds-secret", allsec == [("scan", "Scan")])
    check("static-scan-environment-privacy-gate", scan["props"].get("environment") == "privacy-gate")
    check("static-scan-no-job-permissions", not scan["perm"] and "permissions" not in scan["props"])
    check("static-publish-needs-scan", pub["props"].get("needs") == "scan")
    check("static-publish-on-a-push-only-and-no-other-job-condition",
          [(jid, j["props"]["if"]) for jid, j in jobs.items() if "if" in j["props"]] == [("publish", PUSH_ONLY)])
    check("static-publish-one-grant-contents-write", pub["perm"] == {"contents": "write"})
    ptext = "\n".join(s["text"] for s in pub["steps"])
    check("static-publish-no-checkout-no-secret", "actions/checkout" not in ptext and "secrets." not in ptext)
    check("static-publish-waits-in-environment-release", pub["props"].get("environment") == "release")
    dl = [(jid, s["name"]) for jid, j in jobs.items() for s in j["steps"] if s["uses"] and "download-artifact" in s["uses"]]
    check("static-download-artifact-only-in-scan-and-publish", dl == [("scan", "Download"), ("publish", "Download")])
    check("static-no-expression-in-run", all(s["run"] is None or "${{" not in s["run"] for j in jobs.values() for s in j["steps"]))
    body = [l.strip() for l in text.split("\n") if not l.lstrip().startswith("#")]
    check("static-release-yml-names-the-engine-binary-once-in-the-mac-check", [l for l in body if "target/release" in l]
          == ["eng=core/rust/target/release/harness"] and "eng=core/" in step(wf, "mac", "Check engine")["text"])
    sh = open(os.path.join(ROOT, "ci", "release-build.sh"), encoding="utf-8").read().split("\n")
    reads = [l for l in sh if "target/release/harness" in l and not l.lstrip().startswith("#")]
    check("static-release-build-packs-the-engine-once", len(reads) == 1 and reads[0].startswith("eng=")
          and sum(1 for l in sh if "open(eng," in l) == 1)
    check("static-publish-run-has-no-checkout-code", "ci/" not in (step(wf, "publish", "Publish")["run"] or ""))


def lint_on(text, fname="release.yml"):
    d = tempfile.mkdtemp(dir=TMP)
    p = os.path.join(d, fname)
    with open(p, "w", encoding="utf-8") as fh:
        fh.write(text)
    r = subprocess.run(["sh", LINT, p], stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=base_env())
    return r.returncode, r.stdout.decode()


def mutate(text, a, b, count=1):
    if text.count(a) != count:
        setup_die("mutation anchor not found exactly %d time(s): %r" % (count, a[:40]))
    return text.replace(a, b)


def arm_lint():
    text = open(WF, encoding="utf-8").read()
    r = subprocess.run(["sh", LINT], stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=base_env())
    check("lint-real-tree-clean", r.returncode == 0)
    rc, out = lint_on(text)
    check("lint-unmutated-copy-exit-0", rc == 0)
    muts = [
        ("write-at-top-level", mutate(text, "permissions:\n  contents: read\n", "permissions:\n  contents: write\n"), "release.yml", "permission-write"),
        ("secret-in-publish", mutate(text, "          GH_TOKEN: ${{ github.token }}\n", "          GH_TOKEN: ${{ github.token }}\n          X_LIST: ${{ secrets.PRIVACY_LIST }}\n"), "release.yml", "release-publish-shape"),
        ("checkout-in-publish", mutate(text, "    steps:\n      - name: Download\n", "    steps:\n      - uses: actions/checkout@v4\n        with:\n          persist-credentials: false\n      - name: Download\n"), "release.yml", "release-publish-shape"),
        ("renamed-copy", text, "other.yml", "permission-write"),
        ("third-job-with-write", text + "  extra:\n    runs-on: ubuntu-latest\n    permissions:\n      contents: write\n    steps:\n      - run: echo hi\n", "release.yml", None),
        ("needs-build", mutate(text, "    needs: scan\n", "    needs: build\n"), "release.yml", "release-publish-shape"),
        ("environment-in-publish", mutate(text, "    environment: release\n", "    environment: privacy-gate\n"), "release.yml", "release-publish-shape"),
        ("secret-in-mac", mutate(text, "      - name: Check engine\n", "      - name: Check engine\n        env:\n          X: ${{ secrets['PRIVACY_LIST'] }}\n"), "release.yml", "release-mac-shape"),
        ("environment-in-mac", mutate(text, "    runs-on: macos-15\n", "    runs-on: macos-15\n    environment: privacy-gate\n"), "release.yml", "release-mac-shape"),
        ("environment-continued", mutate(text, "    environment: release\n", "    environment: release\n      two\n"), "release.yml", "release-job-key-continued"),
        ("scan-needs-other", mutate(text, "    needs: mac\n", "    needs: other\n"), "release.yml", "secret-workflow-job-key"),
        ("issues-write-in-publish", mutate(text, "      contents: write\n", "      contents: write\n      issues: write\n"), "release.yml", None),
    ]
    for name, t, fname, rule in muts:
        rc, out = lint_on(t, fname)
        check("lint-refused:%s" % name, rc == 1 and (rule is None or (":" + rule) in out))
    arm_lint_release_jobs(text)
    arm_lint_top_and_reading(text)


def arm_lint_top_and_reading(text):
    """The first lines of release.yml, its quote signs, the characters a workflow may hold, and a workflow file that cannot be read."""
    on, tags = "  workflow_dispatch:\n", "    tags: ['v[0-9]+.[0-9]+.[0-9]+']\n"
    top = text[:text.index("\njobs:\n")]
    # (label, text, a line refused as release-top; "" stands for the last line)
    for label, t, at in (("branch-push", mutate(text, tags, tags + "    branches: [master]\n"), "    branches: [master]"),
                         ("another-event", mutate(text, on, on + "  workflow_call:\n"), "  workflow_call:"),
                         ("wider-tags", mutate(text, tags, "    tags: ['v*']\n"), "    tags: ['v*']"),
                         ("wrong-indent", mutate(text, on, "   workflow_dispatch:\n"), "   workflow_dispatch:"),
                         ("second-on-at-the-end", text + "on: push\n", "on: push"),
                         ("second-key-true-at-the-end", text + "true: push\n", "true: push"),
                         ("tab-at-the-left-edge", text + "\ton: push\n", "\ton: push"),
                         ("inside-a-quoted-name", mutate(text, "name: release\n", 'name: "x\n').replace(on, on + '  # "\ntrue: push\n'), 'name: "x'),
                         ("cut-short", top + "\n", ""),
                         ("swapped", mutate(text, "  push:\n" + tags, tags + "  push:\n"), tags[:-1])):
        rc, out = lint_on(t)
        check("lint-refused:top-%s" % label, rc == 1 and "release.yml:%d:release-top" % (t.split("\n").index(at) + 1 if at else len(t.split("\n"))) in out.split("\n"))
    rc, out = lint_on(mutate(text, on, "  push:\n"))
    check("lint-refused:top-repeated", rc == 1 and "release.yml:%d:release-top" % (text.split("\n").index(on[:-1]) + 1) in out.split("\n"))
    rc, out = lint_on(text + "on: push\ntrue: push\n")
    check("lint-refused:top-two-lines", {"release.yml:%d:release-top" % (len(text.split("\n")) + i) for i in (0, 1)} <= set(out.split("\n")))
    rc, out = lint_on(mutate(text, "  push:\n", "\n  # note\n  push: # note\n"))
    check("lint-top-with-comments-and-blank-lines-clean", rc == 0)
    env, up = "    environment: release\n", "          name: release-dist\n          path: ${{ runner.temp }}/dist\n"
    key, sha = "          HARNESS_PRIVACY_LIST_SECRET: ${{ secrets.PRIVACY_LIST }}\n", "          shasum -a 256 harness > SHA256SUMS\n"
    for label, a, b, at in (("open-in-a-step-value", up, up + '          x: "\n', '          x: "'), ("single", env, "    environment: 'release'\n", "    environment: 'release'"),
                            ("after-a-run-block", "      - name: Scan\n", "      - name: 'Scan          x\n", "      - name: 'Scan          x"),
                            ("in-a-one-line-run", "        run: sh ci/privacy-release-artifacts.sh ", "        run: 'sh ci/privacy-release-artifacts.sh ", "        run: 'sh ci/privacy-release-artifacts.sh \"$RUNNER_TEMP/dist\""),
                            ("in-another-block", up, up + '          x: |\n            \"\n', '            "'),
                            ("key-after-a-run-block", sha, sha + "        shell: 'bash'\n", "        shell: 'bash'"),
                            ("in-a-deeper-run", key, key + "          run: a 'b'\n", "          run: a 'b'"),
                            ("in-a-deeper-block", up, up + '          run: |\n          x: "\n', '          x: "'),
                            ("after-a-longer-run-line", up, up + '        run: |-\n          x: "\n', '          x: "')):
        t = mutate(text, a, b)
        rc, out = lint_on(t)
        check("lint-refused:quote-%s" % label, rc == 1 and "release.yml:%d:release-quote" % (t.split("\n").index(at) + 1) in out.split("\n"))
    rc, out = lint_on(mutate(text, "          cd release-dist\n", "\n          echo \"x\"\n          cd release-dist\n"))
    check("lint-quote-after-a-blank-line-in-a-run-block-clean", rc == 0)
    rc, out = lint_on(mutate(text, env, env[:-1] + " # it's\n"))
    check("lint-quote-in-a-comment-clean", rc == 0)
    other = "name: x\npermissions:\n  contents: read\n"
    for ch in "\x00\x0b\x1f\x7f\x85\xa0\u00e9\u2028\u2029\u3000\ufeff":
        for fname, t in (("release.yml", mutate(text, "    environment: release\n", "    environment: release" + ch + "# x\n")), ("other.yml", other + "# a" + ch + "b\n")):
            at = t[:t.index(ch)].count("\n") + 1
            rc, out = lint_on(t, fname)
            check("lint-refused:odd-character-%04x-%s" % (ord(ch), fname), rc == 1 and "%s:%d:odd-character" % (fname, at) in out.split("\n"))
    rc, out = lint_on("\ufeff" + (other + "# a\tb ~\n").replace("\n", "\r\n"), "other.yml")
    check("lint-tab-crlf-and-a-leading-mark-clean", rc == 0)
    rc, out = lint_on(other.replace("\n", "\r"), "other.yml")
    check("lint-lone-cr-clean", rc == 0)
    p = os.path.join(tempfile.mkdtemp(dir=TMP), "other.yml")
    with open(p, "w", encoding="utf-8") as fh:
        fh.write(other)
    os.chmod(p, 0)
    for label, args in (("", [p]), ("-print-skeleton", ["--print-skeleton", p])):
        r = subprocess.run(["sh", LINT] + args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=base_env())
        # root can read the file all the same, so for root this check passes without testing anything
        check("lint-unreadable-file-exit-2" + label, os.geteuid() == 0 or (r.returncode == 2 and r.stderr == b"workflow-lint: unreadable file\n"))
    p = os.path.join(tempfile.mkdtemp(dir=TMP), "other.yml")
    os.mkdir(p)
    for label, args in (("", [p]), ("-print-skeleton", ["--print-skeleton", p])):
        r = subprocess.run(["sh", LINT] + args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=base_env())
        check("lint-folder-exit-2" + label, r.returncode == 2 and r.stderr == b"workflow-lint: unreadable file\n")


def arm_lint_release_jobs(text):
    """The rules for release.yml's jobs: each case adds `new` after (or, for `None`, at the end of) the file's own text and must be
    refused by that rule on the last line of `new`, so no other rule can stand in for it."""
    def refused(label, after, new, rule, fname="release.yml", base=text):
        t = base + new if after is None else mutate(base, after, after + new)
        at = (t if after is None else t[:t.index(after + new)] + after + new).count("\n")
        rc, out = lint_on(t, fname)
        check("lint-refused:%s" % label, rc == 1 and "%s:%d:%s" % (fname, at, rule) in out.split("\n"))

    mac, chk = "    runs-on: macos-15\n", "          eng=core/rust/target/release/harness\n"
    extra = "  extra:\n    runs-on: ubuntu-latest\n"
    for label, after, new in (
            ("secrets-capital-without-braces", mac, "    if: Secrets.X != ''\n"),
            ("secrets-inherit", mac, "    secrets: inherit\n"),
            ("secrets-computed-index", mac, "    if: SECRETS[format('PRIVACY_{0}', 'LIST')]\n"),
            ("secrets-tojson", mac, "    if: toJson( sEcReTs )\n"),
            ("token-expression", mac, "    env:\n      X: ${{ github.token }}\n"),
            ("escaped-expression", mac, '    env:\n      X: "$\\x7b{ s\\x65crets.X }}"\n'),
            ("alias", mac, "    env: *shared\n"),
            ("alias-in-a-list", mac, "    env: [*.shared]\n"),
            ("secret-after-a-hash", chk, "          echo x # ${{ Secrets.X }}\n"),
            ("secret-on-a-hash-line", chk, "          # ${{ Secrets.X }}\n"),
            ("escaped-environment-key", mac, '    "environ\\x6dent": privacy-gate\n')):
        refused("mac-" + label, after, new, "release-mac-shape")
    refused("other-job-secret", None, extra + "    if: Secrets.X\n", "release-mac-shape")
    refused("other-job-environment", None, extra + "    environment: privacy-gate\n", "release-mac-shape")
    refused("top-level-secret-after-the-jobs", None, "env:\n  X: ${{ Secrets.X }}\n", "release-mac-shape")
    refused("top-level-secret-before-the-jobs", "name: release\n", "env:\n  X: ${{ Secrets.X }}\n", "release-mac-shape")
    refused("job-id-twice", None, "  scan:\n", "release-job-id-twice")
    # a job key whose value goes on on the next line, for every job key in the file that has a value, also after a blank line
    keys = sorted(set(re.findall(r"^    [a-z-]+: .*\n", text[text.index("\njobs:\n"):], re.M)))
    check("lint-job-keys-with-a-value-found", {k.split(":")[0].strip() for k in keys} >= {"runs-on", "timeout-minutes", "needs", "environment", "if"})
    for k in keys:
        first = text[:text.index("\n" + k) + 1]
        for label, gap in (("", ""), ("-after-a-blank-line", "\n")):
            rc, out = lint_on(first + k + gap + "      two\n" + text[len(first + k):])
            check("lint-refused:continued%s:%s" % (label, k.strip().replace(": ", "-")),
                  rc == 1 and "release.yml:%d:release-job-key-continued" % ((first + k + gap).count("\n") + 1) in out.split("\n"))
    # the exceptions hold at their own place only: job key of publish, job scan, file release.yml
    refused("environment-release-below-the-job-keys", "          GH_TOKEN: ${{ github.token }}\n", "          environment: release\n", "release-publish-shape")
    refused("needs-mac-in-another-job", None, extra + "    needs: mac\n", "secret-workflow-job-key")
    refused("publish-second-needs", "    environment: release\n", "    needs: mac\n", "release-publish-shape")
    cond = "    if: %s\n" % PUSH_ONLY
    refused("condition-in-mac", mac, cond, "job-level-if")
    refused("condition-in-scan", "    needs: mac\n", cond, "job-level-if")
    refused("condition-in-another-file", "  publish:\n    needs: scan\n" + cond, "", "job-level-if", fname="other.yml")
    # job publish starts with these lines and no others: any other start is refused on the job's own line
    head = "  publish:\n    needs: scan\n"
    at = text[:text.index(head)].count("\n") + 1
    for label, start in (("missing", head), ("after-another-key", head + "    timeout-minutes: 10\n" + cond), ("before-needs", "  publish:\n" + cond + "    needs: scan\n"),
                         ("after-a-comment", head + "    # note\n" + cond), ("after-a-blank-line", head + "\n" + cond),
                         ("after-a-trailing-comment", "  publish:\n    needs: scan # note\n" + cond), ("with-a-trailing-comment", head + cond[:-1] + " # note\n")):
        rc, out = lint_on(mutate(text, head + cond, start))
        check("lint-refused:publish-condition-%s" % label, rc == 1 and "release.yml:%d:release-publish-shape" % at in out.split("\n"))
    # YAML joins a quoted value over lines, so here needs and if are a part of the step's name and the job has no condition
    rc, out = lint_on(mutate(text, head + cond, "  publish:\n") + '\n        name: "Publish\n    needs: scan\n' + cond + '    timeout-minutes: 10"\n')
    check("lint-refused:publish-condition-inside-a-quoted-value", rc == 1 and "release.yml:%d:release-publish-shape" % at in out.split("\n"))
    for label, value in (("always", "always()"), ("or-always", PUSH_ONLY + " || always()"), ("dispatch", "github.event_name == 'workflow_dispatch'"),
                         ("not-schedule", "github.event_name != 'schedule'"), ("another-event", "github.event_name == 'pushx'"), ("false", "false"),
                         ("quoted", '"%s"' % PUSH_ONLY), ("folded", ">-\n      " + PUSH_ONLY)):
        rc, out = lint_on(mutate(text, head + cond, head + "    if: %s\n" % value))
        check("lint-refused:publish-condition-%s" % label, rc == 1 and {"release.yml:%d:release-publish-shape" % at, "release.yml:%d:job-level-if" % (at + 2)} <= set(out.split("\n")))
    for label, key, rule in (("plain", "if", "job-level-if"), ("quoted", '"if"', "job-level-if"), ("escaped", '"i\\x66"', "secret-workflow-job-key"), ("explicit", "? if\n    ", "secret-workflow-job-key")):
        rc, out = lint_on(mutate(text, head + cond, head + cond + "    %s: always()\n" % key))
        check("lint-refused:publish-second-condition-%s" % label, rc == 1 and "release.yml:%d:%s" % (at + 3, rule) in out.split("\n"))
    refused("needs-mac-in-another-file", "  scan:\n    needs: mac\n", "", "secret-workflow-job-key", fname="other.yml")


PLANTS = ["a-text", "b-home-path", "c-binary", "d-name"]


def plant(repo, kind):
    word = TOKEN
    d = os.path.join(repo, "plugins", "claude")
    if kind == "a-text":
        open(os.path.join(d, "planted-note.txt"), "w").write("note: " + word + "\n")
        return [word]
    if kind == "b-home-path":
        user = "zzplanteduser"
        path = "/" + "ho" + "me" + "/" + user
        open(os.path.join(d, "planted-note.txt"), "w").write("path " + path + "/x\n")
        return [user, path]
    if kind == "c-binary":
        open(os.path.join(d, "planted.bin"), "wb").write(b"\x00\x01\x02" + word.encode() + b"\x00\xff")
        return [word]
    if kind == "d-name":
        open(os.path.join(d, word + ".sh"), "w").write("#!/bin/sh\necho ok\n")
        return [word]
    raise Setup("unknown plant")


# Loose "looks like a password" form and a strict key shape, both built from pieces at run time.
LOOSE_VAL = "Abcdefgh" + "ijklmnop" + "QRSTUVWX" + "1234"
LOOSE_LINE = "word=" + LOOSE_VAL
KEY_VAL = "AK" + "IA" + "ABCDEFGH" + "IJKLMNOP"
ELF_HEAD = b"\x7fE" + b"LF"
MACHO_HEAD = b"\xcf\xfa\xed\xfe"
# The header kind and machine code of each target the packer knows.
TARGETS = {"x86_64-unknown-linux-gnu": (ELF_HEAD, 0x3E), "aarch64-unknown-linux-gnu": (ELF_HEAD, 0xB7),
           "x86_64-apple-darwin": (MACHO_HEAD, 0x01000007), "aarch64-apple-darwin": (MACHO_HEAD, 0x0100000C)}


def has_window(blob, value, n=8):
    return any(value[i:i + n] in blob for i in range(len(value) - n + 1))


def planted_scan(fname, content):
    repo = scratch()
    open(os.path.join(repo, "plugins", "claude", fname), "wb").write(content)
    commit(repo, "plant")
    git(repo, "tag", "-f", TAG)
    ctx = run_graph(WF, repo)
    so, se, rc = ctx["out"].get("scan", {}).get("Scan", ("", "", None))
    return ctx, so, se, rc


def arm_planted_programs():
    full = lambda so: all(re.fullmatch(r"release\.artifact:[a-z0-9-]+", l) for l in so.split("\n") if l)
    # built program, loose form: passes, publish runs
    for label, head in (("elf", ELF_HEAD), ("macho", MACHO_HEAD)):
        ctx, so, se, rc = planted_scan("planted-prog-%s.bin" % label, head + b"\x00\x01\n" + LOOSE_LINE.encode() + b"\x00\xff\n")
        check("planted-program-%s-loose-form-passes" % label, rc == 0 and "publish" in ctx["ran"] and full(so))
    # built program, strict key shape: fails, no publish, value not printed
    ctx, so, se, rc = planted_scan("planted-prog-key.bin", ELF_HEAD + b"\x00\x01\nx " + KEY_VAL.encode() + b"\x00\xff\n")
    check("planted-program-strict-key-fails", rc == 1 and "publish" not in ctx["ran"] and not os.path.exists(ctx["marker"])
          and not has_window(so + se, KEY_VAL) and full(so))
    # only built programs: a text member and a NUL member without a program header both fail on the loose form
    ctx, so, se, rc = planted_scan("planted-loose.txt", (LOOSE_LINE + "\n").encode())
    loc = [l for l in se.split("\n") if "plugins/claude/planted-loose.txt" in l and "rule=assigned-secret" in l
           and re.search(r"line=[0-9]+ offset=[0-9]+$", l)]
    check("planted-text-loose-form-fails", rc == 1 and "publish" not in ctx["ran"] and not os.path.exists(ctx["marker"]))
    check("planted-text-hit-line-names-member-rule-line-offset", len(loc) == 1)
    check("planted-text-output-hides-the-value-and-stdout-is-class-lines",
          not has_window(so + se, LOOSE_VAL) and full(so))
    ctx, so, se, rc = planted_scan("planted-nul.dat", b"\x00\x01\n" + LOOSE_LINE.encode() + b"\n\x00")
    check("planted-nul-member-without-header-loose-form-fails", rc == 1 and "publish" not in ctx["ran"]
          and not has_window(so + se, LOOSE_VAL) and full(so))


def arm_planted():
    for kind in PLANTS:
        repo = scratch()
        words = plant(repo, kind)
        commit(repo, "plant")
        git(repo, "tag", "-f", TAG)
        try:
            ctx = run_graph(WF, repo)
        except Setup as ex:
            bad("planted-%s:setup %s" % (kind, ex))
            continue
        scan = ctx["out"].get("scan", {})
        so, se, _ = scan.get("Scan", ("", "", None))
        build_rc = scan.get("Build release", ("", "", None))[2]
        check("planted-%s-build-release-ok" % kind, build_rc == 0)
        check("planted-%s-scan-exit-1" % kind, scan.get("Scan", (0, 0, None))[2] == 1)
        check("planted-%s-no-publish-no-marker" % kind, "publish" not in ctx["ran"] and not os.path.exists(ctx["marker"]))
        blob = so + se
        check("planted-%s-output-hides-the-plant" % kind, not any(w in blob for w in words))
        check("planted-%s-stdout-is-class-lines-only" % kind,
              all(re.fullmatch(r"release\.artifact:[a-z0-9-]+", l) for l in so.split("\n") if l))
    arm_planted_programs()
    arm_planted_mac()
    arm_rehearsal()
    # NR1: the graph is read from the file. A needs value that names no job must stop the driver, not publish.
    repo = scratch()
    text = open(WF, encoding="utf-8").read()
    d = tempfile.mkdtemp(dir=TMP)
    p = os.path.join(d, "release.yml")
    open(p, "w", encoding="utf-8").write(mutate(text, "    needs: scan\n", "    needs: nosuchjob\n"))
    raised = False
    try:
        c = run_graph(p, repo)
    except Setup:
        raised = True
    check("planted-nr1-unknown-needs-is-a-setup-error-and-publish-never-runs", raised)
    # and the graph really decides: with `needs:` removed the file would let publish start without scan
    p2 = os.path.join(tempfile.mkdtemp(dir=TMP), "release.yml")
    open(p2, "w", encoding="utf-8").write(mutate(text, "    needs: scan\n", ""))
    c2 = run_graph(p2, scratch())
    check("planted-nr1-graph-is-read-from-the-file", "publish" in c2["ran"])


def arm_planted_mac():
    for label, kw in (("wrong-version", {"mac": script_engine("0.1.3")}), ("version-longer", {"mac": script_engine("0.1.2-dev")}),
                      ("does-not-run", {"mac": script_engine(rc=137)}), ("bad-signature", {"mac": script_engine(signed=False)}),
                      ("nothing-built", {"mac": b""})):
        ctx = run_graph(WF, scratch(), **kw)
        check("planted-mac-%s-stops-before-scan" % label, ctx["ran"] == ["mac"] and ctx["rc"]["mac"] != 0 and not os.path.exists(ctx["marker"]))
    # on a tag push the tag is the measure, not plugin.json
    ctx = run_graph(WF, scratch(tag="v9.9.9"), ref="refs/tags/v9.9.9")
    check("planted-mac-tag-differs-stops-before-scan", ctx["rc"] == {"mac": 1} and not os.path.exists(ctx["marker"]))
    for label, kw in (("cut-short", {"cut": True}), ("is-the-host-engine", {"handed": open(ENGINE, "rb").read()})):
        ctx = run_graph(WF, scratch(), **kw)
        check("planted-handed-file-%s-is-refused" % label, ctx["ran"] == ["mac", "scan"] and ctx["rc"]["scan"] == 1
              and "Scan" not in ctx["out"]["scan"] and not os.path.exists(ctx["marker"]))
    other = other_target()
    ctx = run_graph(WF, scratch(), handed=standin(other) + b"\x00 " + TOKEN.encode() + b" \x00")
    so, se, rc = ctx["out"].get("scan", {}).get("Scan", ("", "", None))
    check("planted-mac-engine-marker-fails-the-scan", rc == 1 and "publish" not in ctx["ran"] and not os.path.exists(ctx["marker"])
          and TOKEN not in so + se and "engine-0.1.2-%s" % other in se)


def arm_rehearsal():
    """Runs started by hand. The scratch repo has no tag, or it has the release tag when the run is started from that tag."""
    def rehearse(ref="refs/heads/master", wf=WF, **kw):
        return run_graph(wf, scratch(tag=TAG if ref.startswith("refs/tags/") else None), ref=ref, event="workflow_dispatch", **kw)
    for label, ref in (("from-master", "refs/heads/master"), ("from-a-release-tag", "refs/tags/" + TAG)):
        ctx = rehearse(ref)
        check("planted-rehearsal-%s-scans-and-publishes-nothing" % label, ctx["rc"] == {"mac": 0, "scan": 0} and ctx["ran"] == ["mac", "scan"]
              and not os.path.exists(ctx["marker"]))
    ctx = rehearse(mac=script_engine("0.1.3"))
    check("planted-rehearsal-wrong-mac-version-fails", ctx["rc"] == {"mac": 1})
    # the skip is read from the file: without the condition the same run reaches the publish step
    p = os.path.join(tempfile.mkdtemp(dir=TMP), "release.yml")
    open(p, "w", encoding="utf-8").write(mutate(open(WF, encoding="utf-8").read(), "    if: %s\n" % PUSH_ONLY, ""))
    ctx = rehearse("refs/tags/" + TAG, wf=p)
    check("planted-rehearsal-skip-is-read-from-the-file", ctx["ran"] == ["mac", "scan", "publish"] and os.path.exists(ctx["marker"]))
    open(p, "w", encoding="utf-8").write(mutate(open(WF, encoding="utf-8").read(), "    if: %s\n" % PUSH_ONLY, "    if: always()\n"))
    try:
        stopped = not rehearse(wf=p)
    except Setup:
        stopped = True
    check("planted-another-job-condition-is-a-setup-error", stopped)
    ctx = rehearse(handed=standin(other_target()) + b"\x00 " + TOKEN.encode() + b" \x00")
    check("planted-rehearsal-mac-marker-fails-the-scan", ctx["rc"] == {"mac": 0, "scan": 1})


def md_members(repo):
    out = git(repo, "ls-tree", "-r", "--name-only", "HEAD", "plugins/claude")
    return sorted("bridlework-harness/" + x for x in out.split("\n") if x)


def arm_clean():
    repo = scratch()
    ctx = run_graph(WF, repo)
    scan = ctx["out"]["scan"]
    so, se, src = scan["Scan"]
    n = len(md_members(repo))
    check("clean-scan-exit-0", src == 0)
    check("clean-scan-counts", "artifacts_scanned=5" in se and ("members_scanned=%d" % (n + 4)) in se)
    check("clean-publish-ran-after-scan", ctx["ran"] == ["mac", "scan", "publish"] and ctx["rc"].get("publish") == 0)
    made = {f: open(os.path.join(ctx["artifacts"]["mac-engine"], f), "rb").read() for f in os.listdir(ctx["artifacts"]["mac-engine"])}
    check("clean-mac-hands-on-the-checked-engine-and-its-sum", made == {
        "harness": script_engine(), "SHA256SUMS": (hashlib.sha256(script_engine()).hexdigest() + "  harness\n").encode()})
    mk = open(ctx["marker"]).read().split("\n") if os.path.exists(ctx["marker"]) else []
    mk = [x for x in mk if x]
    ename = engine_tar_name()
    both = [tar_name(LINUX), tar_name(MAC)]
    want = "release create %s --repo %s --verify-tag --title %s --notes-file release-notes.md bridlework-harness-claude-plugin-0.1.2.tar.gz %s %s SHA256SUMS" % (TAG, REPO, TAG, both[0], both[1])
    check("clean-exactly-one-gh-call-with-four-assets", mk == [want])
    if sys.platform.startswith("linux") and os.uname().machine == "x86_64":
        check("clean-engine-asset-is-linux-x86_64-on-ci", ename == "bridlework-harness-engine-0.1.2-x86_64-unknown-linux-gnu.tar.gz")
    else:
        check("clean-engine-asset-is-linux-x86_64-on-ci", engine_triple(ENGINE) is not None and ename in mk[0])
    rcb, db = build_dist(scratch())
    lines = [l for l in open(os.path.join(db, "SHA256SUMS")).read().split("\n") if l] if rcb == 0 else []
    got = dict(reversed(l.split("  ", 1)) for l in lines)
    plug = "bridlework-harness-claude-plugin-0.1.2.tar.gz"
    check("clean-sha256sums-four-lines-naming-both-engines",
          rcb == 0 and len(lines) == 4 and set(got) == {plug, tar_name(LINUX), tar_name(MAC), "release-notes.md"}
          and got.get(ename) == hashlib.sha256(open(os.path.join(db, ename), "rb").read()).hexdigest())
    check("clean-notes-of-two-engines-say-engines",
          rcb == 0 and "(the harness engines)" in open(os.path.join(db, "release-notes.md"), encoding="utf-8").read())
    # the real release engine inside the dist scans clean and publish starts
    def put_engine(job, name, ctx):
        if job == "scan" and name == "Scan":
            shutil.copy2(ENGINE, os.path.join(ctx["dist"], "harness"))
    cb = run_graph(WF, scratch(), hook=put_engine)
    check("clean-binary-in-dist", cb["out"]["scan"]["Scan"][2] == 0 and "publish" in cb["ran"])
    rc1, d1 = build_dist(scratch())
    rc2, d2 = build_dist(scratch())
    same = rc1 == 0 and rc2 == 0 and open(os.path.join(d1, "SHA256SUMS")).read() == open(os.path.join(d2, "SHA256SUMS")).read()
    check("clean-build-twice-byte-identical-sha256sums", same)
    # extra engines: a stand-in (header bytes, not executable) for each of the three targets that are not the host's
    host = engine_triple(ENGINE)
    repo = scratch()
    src = {t: ENGINE if t == host else write_file(standin(t)) for t in TARGETS}
    others = [src[t] for t in TARGETS if t != host]
    names = [tar_name(t) for t in sorted(TARGETS)]
    listed = names + [plug, "release-notes.md"]
    rc, o, e, d = build_with(repo, others)
    check("clean-extra-engines-exit-0-print-dist-files-then-the-names", rc == 0 and o.split("\n") == ["dist_files=7"] + sorted(listed + ["SHA256SUMS"]) + [""])
    for t in TARGETS:
        mem, hb, mode, whole = engine_tar(os.path.join(d, tar_name(t)), t)
        check("clean-extra-engine-tarball-%s" % t, rc == 0 and whole and mem == [tar_name(t)[:-7] + "/LICENSE", tar_name(t)[:-7] + "/harness"]
              and hb == open(src[t], "rb").read() and mode == 0o755)
    lines = [l for l in open(os.path.join(d, "SHA256SUMS")).read().split("\n") if l] if rc == 0 else []
    check("clean-extra-engines-sha256sums-lists-plugin-engines-and-notes-in-name-order",
          len(lines) == 6 and [l.split("  ", 1)[1] for l in lines] == sorted(listed) and dict(reversed(l.split("  ", 1)) for l in lines)
          == {f: hashlib.sha256(open(os.path.join(d, f), "rb").read()).hexdigest() for f in listed})
    notes = open(os.path.join(d, "release-notes.md")).read() if rc == 0 else ""
    check("clean-extra-engines-notes-name-the-engine-tarballs-in-name-order",
          "and %s (the harness engines)" % ", ".join(names) in notes)
    rc2, o2, e2, d2 = build_with(repo, others[::-1])
    digests = lambda dd: {f: hashlib.sha256(open(os.path.join(dd, f), "rb").read()).hexdigest() for f in os.listdir(dd)}
    check("clean-extra-engine-order-changes-no-byte", rc == 0 and rc2 == 0 and o == o2 and digests(d) == digests(d2))
    rc0, o0, e0, d0 = build_with(repo, [])
    check("clean-no-extra-engine-prints-dist-files-4-and-the-four-names",
          rc0 == 0 and o0.split("\n") == ["dist_files=4"] + sorted([plug, ename, "SHA256SUMS", "release-notes.md"]) + [""])
    said = ("# bridlework-harness v0.1.2\n\n"
            "bridlework-harness is a plugin for Claude Code and the engine it calls. With the plugin loaded, the edit tools are refused outside "
            "the files listed for the job. The file list does not limit shell commands.\n\n"
            "Are you an AI, asked to set this up for somebody? Follow this page: https://github.com/ziyilam3999/bridlework-harness/blob/v0.1.2/plugins/claude/AI-SETUP.md\n\n"
            "By hand, start with the install guide: https://github.com/ziyilam3999/bridlework-harness/blob/v0.1.2/docs/install.md\n\n"
            "You paste its blocks into a terminal. They download the plugin, the engine for your machine and the source archive of this tag, "
            "check the plugin and the engine against SHA256SUMS, and run a sample job; no Claude account is needed for that. "
            "The downloads are for Linux x86_64 and Macs with Apple silicon. "
            "Do not download the files with a web browser: on a Mac the engine may then be blocked.\n\n"
            "Assets: %s (the plugins/claude bundle at this tag) and %s (the harness engine, built from this tag).\n" % (plug, ename))
    check("clean-no-extra-engine-notes-stay-as-they-were", (open(os.path.join(d0, "release-notes.md")).read() if rc0 == 0 else "") == said)
    # The notes of 0.1.3: a scratch copy with both versions bumped; its build script skips the plugin check, as the engine is 0.1.2.
    repo1 = scratch(tag=None)
    for f, a, b in (("core/rust/harness/Cargo.toml", 'version = "0.1.2"', 'version = "0.1.3"'),
                    ("plugins/claude/.claude-plugin/plugin.json", '"version": "0.1.2"', '"version": "0.1.3"'),
                    ("ci/release-build.sh", 'if subprocess.run([eng, "plugin", "check"', 'if False and subprocess.run([eng, "plugin", "check"')):
        t = mutate(open(os.path.join(repo1, f), encoding="utf-8").read(), a, b)
        open(os.path.join(repo1, f), "w", encoding="utf-8").write(t)
    commit(repo1)
    git(repo1, "tag", "v0.1.3")
    d1 = os.path.join(tempfile.mkdtemp(dir=TMP), "dist")
    rc1 = build_args(repo1, "refs/tags/v0.1.3", d1)[0]
    check("clean-notes-name-their-own-version", rc1 == 0 and open(os.path.join(d1, "release-notes.md")).read() == said.replace("0.1.2", "0.1.3"))
    big = [t for t in TARGETS if t != host][0]
    rcb, ob, eb, db = build_with(repo, [write_file(standin(big, MAX_ENGINE))])
    check("clean-extra-engine-of-64-mib-is-taken", rcb == 0
          and engine_tar(os.path.join(db, tar_name(big)), big)[:3] == ([tar_name(big)[:-7] + "/LICENSE", tar_name(big)[:-7] + "/harness"], standin(big, MAX_ENGINE), 0o755))


def arm_realbundle():
    repo = scratch()
    head_tree = subprocess.run(["git", "-C", ROOT, "rev-parse", "HEAD:plugins/claude"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=base_env())
    check("realbundle-scratch-bundle-is-the-worktree-HEAD-bundle",
          head_tree.returncode == 0 and head_tree.stdout.decode().strip() == git(repo, "rev-parse", "HEAD:plugins/claude"))
    rc, o, e, dist, _ = step_in(repo, "Build release")
    check("realbundle-build-release-exit-0", rc == 0)
    before = {f: hashlib.sha256(open(os.path.join(dist, f), "rb").read()).hexdigest() for f in os.listdir(dist)} if rc == 0 else {}
    w = read_wf(WF)
    s = step(w, "scan", "Scan")
    env = base_env({"RUNNER_TEMP": os.path.dirname(dist)})
    rc2, o2, e2 = run_text(s, repo, env, LIST)
    check("realbundle-scan-exit-0-on-the-on-disk-files", rc2 == 0)
    after = {f: hashlib.sha256(open(os.path.join(dist, f), "rb").read()).hexdigest() for f in os.listdir(dist)} if rc == 0 else {}
    check("realbundle-scan-did-not-touch-the-files", before == after and len(before) == 5)
    name = "bridlework-harness-claude-plugin-0.1.2.tar.gz"
    sums = dict(reversed(l.split("  ", 1)) for l in open(os.path.join(dist, "SHA256SUMS")).read().split("\n") if l) if rc == 0 else {}
    check("realbundle-tarball-sha256-matches-SHA256SUMS", sums.get(name) == before.get(name) and name in sums)
    ename = engine_tar_name()
    edir = ename[:-len(".tar.gz")] + "/"
    try:
        with tarfile.open(os.path.join(dist, ename), "r:gz") as et:
            emembers = sorted(et.getnames())
            em = et.extractfile(edir + "harness").read()
    except (OSError, KeyError, tarfile.TarError):
        emembers, em = [], b""
    check("realbundle-engine-member-is-the-built-engine",
          emembers == [edir + "LICENSE", edir + "harness"] and hashlib.sha256(em).hexdigest() == hashlib.sha256(open(ENGINE, "rb").read()).hexdigest())
    with tarfile.open(os.path.join(dist, name), "r:gz") as tf:
        members = sorted(tf.getnames())
    check("realbundle-member-list-equals-git-ls-tree", members == md_members(repo) and len(members) >= 15)


def arm_failclosed():
    def built(**kw):
        repo = scratch(**kw)
        rc, dist = build_dist(repo)
        if rc != 0:
            raise Setup("baseline build failed")
        return repo, dist

    def scan_rc(repo, dist, **kw):
        rc, o, e, _, mk = step_in(repo, "Scan", dist=dist, **kw)
        return rc

    # secret unset / blank
    repo, dist = built()
    sec_env = os.path.join(os.path.dirname(dist))
    check("failclosed-secret-unset", step_in(repo, "Scan", unset=True)[0] == 1)
    check("failclosed-secret-blank", step_in(repo, "Scan", secret="  \n")[0] == 1)
    # engine missing
    repo = scratch(engine=False)
    check("failclosed-engine-missing-at-build-release", step_in(repo, "Build release")[0] == 1)
    repo, dist = built()
    os.remove(os.path.join(repo, "core", "rust", "target", "release", "harness"))
    check("failclosed-engine-missing-at-scan", step_in(repo, "Scan")[0] == 1)

    # dist shapes (run in a scratch repo; each dist is hand-made)
    def dist_with(fn):
        d = os.path.join(tempfile.mkdtemp(dir=TMP), "dist")
        os.makedirs(d)
        fn(d)
        return d

    repo = scratch()
    check("failclosed-empty-dist", step_in(repo, "Scan", dist=None)[0] == 1)           # no dist folder at all
    # the workflow text names $RUNNER_TEMP/dist, so place the odd dist there through RUNNER_TEMP by building into the step's tmp
    def odd(label, fn):
        w = read_wf(WF)
        s = step(w, "scan", "Scan")
        tmp = tempfile.mkdtemp(dir=TMP)
        d = os.path.join(tmp, "dist")
        os.makedirs(d)
        fn(d)
        rc, o, e = run_text(s, repo, base_env({"RUNNER_TEMP": tmp}), LIST)
        check("failclosed-" + label, rc == 1)

    odd("empty-dist-folder", lambda d: None)
    open(os.path.join(TMP, "f.txt"), "w").write("hello\n")
    odd("symlink-in-dist", lambda d: (open(os.path.join(d, "a.txt"), "w").write("ok\n"), os.symlink(os.path.join(TMP, "f.txt"), os.path.join(d, "l.txt"))))
    odd("subfolder-in-dist", lambda d: (open(os.path.join(d, "a.txt"), "w").write("ok\n"), os.makedirs(os.path.join(d, "sub"))))

    def mktar(d, members, name="x.tar.gz"):
        with tarfile.open(os.path.join(d, name), "w:gz") as tf:
            for ti, data in members:
                tf.addfile(ti, io.BytesIO(data) if data is not None else None)

    def ti(name, typ=tarfile.REGTYPE, size=3, link=""):
        t = tarfile.TarInfo(name)
        t.type = typ
        t.size = size if typ == tarfile.REGTYPE else 0
        t.linkname = link
        return t

    odd("tar-dotdot-member", lambda d: mktar(d, [(ti("../x"), b"abc")]))
    odd("tar-absolute-member", lambda d: mktar(d, [(ti("/x"), b"abc")]))
    odd("tar-symlink-member", lambda d: mktar(d, [(ti("l", tarfile.SYMTYPE, link="/etc/hosts"), None)]))
    odd("tar-corrupt", lambda d: open(os.path.join(d, "x.tar.gz"), "wb").write(b"\x1f\x8b\x08\x00not really gzip data" * 4))
    odd("tar-not-gzip-at-all", lambda d: open(os.path.join(d, "x.tar.gz"), "wb").write(b"plain"))

    # tags
    for tag, label in (("v0.1", "tag-v0.1"), ("v0.1.2-rc1", "tag-v0.1.2-rc1"), ("v9.9.9", "tag-v9.9.9-not-cargo-version"), ("v01.1.0", "tag-leading-zero")):
        repo = scratch(tag=tag)
        rc, o, e, d, _ = step_in(repo, "Build release", ref="refs/tags/" + tag)
        check("failclosed-" + label, rc == 1 and not os.path.exists(os.path.join(d, "SHA256SUMS")))
    repo = scratch(tag=None)
    check("failclosed-ref-not-a-tag-at-all", step_in(repo, "Build release", ref="refs/heads/master")[0] == 1)
    check("failclosed-tag-names-no-local-commit", step_in(repo, "Build release")[0] == 1)
    # plugin.json drift
    repo = scratch(tag=None)
    pj = os.path.join(repo, "plugins", "claude", ".claude-plugin", "plugin.json")
    t = open(pj).read()
    open(pj, "w").write(t.replace('"version": "0.1.2"', '"version": "0.1.3"'))
    commit(repo, "drift")
    git(repo, "tag", TAG)
    check("failclosed-plugin-json-version-differs", step_in(repo, "Build release")[0] == 1)
    # dist exists and is not empty at build time
    repo = scratch()
    tmp = tempfile.mkdtemp(dir=TMP)
    os.makedirs(os.path.join(tmp, "dist"))
    open(os.path.join(tmp, "dist", "keep"), "w").write("x")
    w = read_wf(WF)
    rc, o, e = run_text(step(w, "scan", "Build release"), repo, base_env({"RUNNER_TEMP": tmp, "GITHUB_REF": "refs/tags/" + TAG, "GITHUB_EVENT_NAME": "push"}), LIST)
    check("failclosed-dist-not-empty-at-build", rc == 1)
    # the debug engine still holds the fixtures: its scan must show the fixture classes (not just a home-path exit 1), and the
    # release engine in the same slot must show none of them
    ensure_debug_engine()
    repo, dist = built()
    ename = engine_tar_name()
    dbg = os.path.join(tempfile.mkdtemp(dir=TMP), "dist")
    shutil.copytree(dist, dbg)
    shutil.copy2(DEBUG_ENGINE, os.path.join(dbg, "harness"))
    rc, o, e, mk = scan_dist(repo, dbg)
    outl = [l for l in o.split("\n") if l]
    cls = {l.split(":", 1)[1] for l in outl if re.fullmatch(r"release\.artifact:[a-z0-9-]+", l)}
    rel = os.path.join(tempfile.mkdtemp(dir=TMP), "dist")
    shutil.copytree(dist, rel)
    shutil.copy2(ENGINE, os.path.join(rel, "harness"))
    rrc, ro, re_, _ = scan_dist(repo, rel)
    rcls = {l.split(":", 1)[1] for l in ro.split("\n") if ":" in l}
    check("failclosed-debug-engine-in-dist",
          rc == 1 and not os.path.exists(mk) and all(re.fullmatch(r"release\.artifact:[a-z0-9-]+", l) for l in outl)
          and (cls - {"home-path", "credential"}) == DEBUG_PROGRAM_CLASSES and rrc == 0 and not (rcls & FIXTURE_CLASSES))
    # engine of an unknown target
    repo = scratch()
    with open(os.path.join(repo, "core", "rust", "target", "release", "harness"), "wb") as fh:
        fh.write(b"#!/bin/sh\necho not an engine\n")
    os.chmod(os.path.join(repo, "core", "rust", "target", "release", "harness"), 0o755)
    rc, o, e, d, _ = step_in(repo, "Build release")
    check("failclosed-engine-unknown-target", rc == 1 and "not a known target" in e and not os.path.exists(os.path.join(d, "SHA256SUMS")))
    # the fixtures command is absent from release builds and present in debug builds
    r = subprocess.run([ENGINE, "fixtures", "names"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    check("failclosed-fixtures-cmd-absent-in-release", r.returncode == 2 and r.stdout == b"")
    r = subprocess.run([DEBUG_ENGINE, "fixtures", "names"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    check("failclosed-fixtures-cmd-present-in-debug", r.returncode == 0 and r.stdout != b"")

    # publish side
    repo, dist = built()
    rc, marker, _ = publish_in(dist)
    check("failclosed-publish-baseline-passes", rc == 0 and marker)
    d2 = os.path.join(tempfile.mkdtemp(dir=TMP), "dist")
    shutil.copytree(dist, d2)
    with open(os.path.join(d2, "release-notes.md"), "a") as fh:
        fh.write("tampered\n")
    rc, marker, _ = publish_in(d2)
    check("failclosed-publish-sha256sums-mismatch", rc != 0 and not marker)
    d3 = os.path.join(tempfile.mkdtemp(dir=TMP), "dist")
    shutil.copytree(dist, d3)
    open(os.path.join(d3, "extra.txt"), "w").write("x\n")
    rc, marker, _ = publish_in(d3)
    check("failclosed-publish-extra-unlisted-file", rc != 0 and not marker)
    d4 = os.path.join(tempfile.mkdtemp(dir=TMP), "dist")
    shutil.copytree(dist, d4)
    os.remove(os.path.join(d4, "release-notes.md"))
    rc, marker, _ = publish_in(d4)
    check("failclosed-publish-listed-file-missing", rc != 0 and not marker)
    # engine sets the sum file agrees with, so only the engine rule can refuse them
    plug = "bridlework-harness-claude-plugin-0.1.2.tar.gz"
    intel = "x86_64-apple-darwin"
    newer = lambda t: tar_name(t).replace("0.1.2", "0.1.3")
    for label, engines in (("three-engine-tarballs", [tar_name(LINUX), tar_name(MAC), tar_name(intel)]), ("linux-engine-only", [tar_name(LINUX)]),
                           ("mac-engine-only", [tar_name(MAC)]), ("intel-mac-for-apple-chip", [tar_name(LINUX), tar_name(intel)]),
                           ("second-mac-for-linux", [tar_name(MAC), tar_name(intel)]), ("two-linux-versions", [tar_name(LINUX), newer(LINUX)]),
                           ("two-mac-versions", [tar_name(MAC), newer(MAC)])):
        d5 = tempfile.mkdtemp(dir=TMP)
        files = [plug, "release-notes.md"] + engines
        for f in files:
            src = os.path.join(dist, f)
            open(os.path.join(d5, f), "wb").write(open(src, "rb").read() if os.path.exists(src) else b"x")
        with open(os.path.join(d5, "SHA256SUMS"), "w") as fh:
            fh.write("".join("%s  %s\n" % (hashlib.sha256(open(os.path.join(d5, f), "rb").read()).hexdigest(), f) for f in sorted(files)))
        rc, marker, _ = publish_in(d5)
        check("failclosed-publish-%s" % label, rc == 1 and not marker)

    # extra engines: each bad kind alone and after a good one
    repo = scratch()
    host = engine_triple(ENGINE)
    far = [t for t in TARGETS if t != host]
    good = write_file(standin(far[0]))
    broken = os.path.join(tempfile.mkdtemp(dir=TMP), "broken")
    os.symlink(broken + "-missing", broken)

    def refused(label, msg, extras):
        for pre, tag in (([], ""), ([good], "-after-a-good-one")):
            rc, o, e, d = build_with(repo, pre + extras)
            check("failclosed-extra-engine-%s%s" % (label, tag), rc == 1 and e == "release-build: %s\n" % msg and o == "" and not os.path.exists(d))

    refused("two-extras-one-target", "two engines for " + far[0], [write_file(standin(far[0])), write_file(standin(far[0]))])
    refused("extra-and-the-built-one", "two engines for " + host, [write_file(standin(host))])
    elf, mac = standin("x86_64-unknown-linux-gnu"), standin("aarch64-apple-darwin")
    for label, data in (("unknown-header", b"#!/bin/sh\necho not an engine\n"), ("empty-file", b""), ("macho-cut-after-4-bytes", MACHO_HEAD), ("elf-cut-after-4-bytes", ELF_HEAD), ("elf-unknown-machine", elf[:18] + b"\x28\x00" + elf[20:]), ("elf-wrong-magic", b"\x7fELG" + elf[4:]), ("elf-32-bit", elf[:4] + b"\x01" + elf[5:]), ("elf-big-endian", elf[:5] + b"\x02" + elf[6:]), ("macho-unknown-cpu", mac[:4] + b"\x07\x00\x00\x00" + mac[8:]), ("macho-wrong-magic", b"\xcf\xfa\xed\xff" + mac[4:])):
        refused(label, "extra engine is not a known target", [write_file(data)])
    for label, p in (("empty-argument", ""), ("missing-path", os.path.join(TMP, "no-such-engine")), ("folder", tempfile.mkdtemp(dir=TMP)), ("broken-link", broken)):
        refused(label, "extra engine is not a file", [p])
    refused("unreadable", "extra engine is unreadable", [write_file(standin(far[0]), 0o000)])
    built = os.path.join(repo, "core", "rust", "target", "release", "harness")
    os.chmod(built, 0o111)  # it still counts as executable, but cannot be read
    try:
        rc, o, e, d = build_with(repo, [])
    finally:
        os.chmod(built, 0o755)
    check("failclosed-engine-unreadable", rc == 1 and e == "release-build: engine is unreadable\n" and o == "" and not os.path.exists(d))
    refused("one-byte-over-64-mib", "extra engine is over the size bound", [write_file(standin(far[0], MAX_ENGINE + 1))])
    for label, args in (("0-argument", []), ("1-argument", ["refs/tags/" + TAG]), ("an-empty-ref", ["", "dist"]), ("an-empty-dist-folder", ["refs/tags/" + TAG, ""])):
        had = set(os.listdir(TMP))
        rc, o, e = build_args(repo, *args)
        check("failclosed-usage-with-%s" % label, rc == 1 and o == "" and set(os.listdir(TMP)) == had
              and e == "release-build: usage: ci/release-build.sh <github-ref> <dist-dir> [<extra-engine>...]\n")


def arm_glibc():
    """The glibc check of ci/release-build.sh: stand-in Linux engines and guide texts it refuses, and engines it takes."""
    far, built_t = "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"   # `far` is no host of this smoke
    newer = "release-build: the Linux engine needs glibc 2.35, newer than the 2.34 in docs/install.md\n"
    unread = "release-build: the Linux engine's version table is "
    odd_name = "release-build: the Linux engine has a glibc need that is not a version number\n"
    none = "release-build: the Linux engine has no glibc version need that counts (a weak one does not)\n"
    repo = scratch()

    def run(data, at=repo):
        rc, o, e, d = build_with(at, [write_file(data)] if data else [])
        return rc, e, os.path.exists(d)

    one = lambda *group: standin(far, needs=[NEEDS[0], list(group)])
    for label, data, want in (
            ("newer-need-first", one(("GLIBC_2.35", 0), ("GLIBC_2.2.5", 0)), newer),
            ("newer-need-last", one(("GLIBC_2.2.5", 0), ("GLIBC_2.35", 0)), newer),
            ("name-that-is-no-number", one(("GLIBC_2.34", 0), ("GLIBC_ABI_DT_RELR", 0)), odd_name),
            ("part-of-four-digits", one(("GLIBC_2.9999", 0)), newer.replace("2.35", "2.9999")),
            ("part-of-five-digits", one(("GLIBC_2.10000", 0)), odd_name),
            ("1001-needs", standin(far, needs=[[("GLIBC_2.4", 0)] * 500, [("GLIBC_2.4", 0)] * 501]), "release-build: the Linux engine names over 1000 version needs\n"),
            ("no-glibc-need", standin(far, needs=[NEEDS[0]]), none),
            ("no-section-table", ELF_HEAD + b"\x02\x01" + bytes(12) + b"\xb7\x00" + bytes(80), none),
            ("table-cut-short", standin(far)[:100], unread + "cut short\n"),
            ("name-out-of-range", standin(far)[:315] + b"\xff" + standin(far)[316:], unread + "not readable\n"),
            ("string-link-out-of-range", standin(far)[:232] + b"\x09" + standin(far)[233:], unread + "not readable\n")):
        check("glibc-refused-%s" % label, run(data) == (1, want, False))
    check("glibc-weak-newer-need-is-taken", run(one(("GLIBC_2.34", 0), ("GLIBC_2.35", 2))) == (0, "", True))
    check("glibc-1000-needs-are-taken", run(standin(far, needs=[[("GLIBC_2.4", 0)] * 500] * 2)) == (0, "", True))
    said = "needs glibc 2.34 or newer"
    for label, new, want in (("lower-number", "needs glibc 2.33 or newer", "release-build: the Linux engine needs glibc 2.34, newer than the 2.33 in docs/install.md\n"),
                             ("no-number", "needs a new glibc", "release-build: docs/install.md does not say 'needs glibc X.Y or newer' exactly once\n"),
                             ("two-numbers", said + ", and needs glibc 2.35 or newer", "release-build: docs/install.md does not say 'needs glibc X.Y or newer' exactly once\n")):
        at = scratch(tag=None)
        p = os.path.join(at, "docs", "install.md")
        t = mutate(open(p, encoding="utf-8").read(), said, new)
        open(p, "w", encoding="utf-8").write(t)
        commit(at)
        git(at, "tag", TAG)
        check("glibc-guide-%s-is-refused" % label, run(standin(far), at) == (1, want, False))
    at = scratch()
    p = os.path.join(at, "ci", "release-build.sh")
    t = mutate(open(p, encoding="utf-8").read(), 'if subprocess.run([eng, "plugin", "check"', 'if False and subprocess.run([eng, "plugin", "check"')
    open(p, "w", encoding="utf-8").write(t)
    with open(os.path.join(at, "core", "rust", "target", "release", "harness"), "wb") as fh:
        fh.write(standin(built_t, needs=[[("GLIBC_2.35", 0)]]))
    check("glibc-built-engine-is-held", run(None, at) == (1, newer, False))


ARMS = {"static": [arm_static], "lint": [arm_lint], "planted": [arm_planted], "clean": [arm_clean],
        "failclosed": [arm_failclosed], "page": [page_cases], "realbundle": [arm_realbundle], "glibc": [arm_glibc]}
ARMS["all"] = [f for k in ["static", "lint", "planted", "clean", "failclosed", "realbundle", "glibc", "page"] for f in ARMS[k]]
if ARM not in ARMS:
    sys.stderr.write("usage: release-smoke.sh static|lint|planted|clean|failclosed|realbundle|glibc|page|all\n")
    sys.exit(2)
try:
    for fn in ARMS[ARM]:
        fn()
except (Setup, OSError) as ex:
    setup_die("setup error: %s" % ex)
shutil.rmtree(TMP, ignore_errors=True)
print("%d ok, %d failed" % (oks, fails))
sys.exit(1 if fails else 0)
PY
