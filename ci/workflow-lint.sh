#!/bin/sh
# Workflow lint. Usage: ci/workflow-lint.sh [workflow file ...]   (default: every workflow in .github/workflows)
# Layout assumed: jobs at 2 spaces, job keys at 4, steps ("- ") at 6.
# Exit 0 clean, 1 at least one refusal (file:line:rule printed, never content), 2 usage or unreadable file.
# A file that is not valid UTF-8 is refused as <file>:<line>:not-utf8 (the line of the first bad byte), with no traceback,
# and the files named after it are still linted. A YAML merge key is refused as merge-key in every file, in the forms listed
# at MERGE_KEY_RE (`<<` as a key in its plain, quoted and flow spellings, `? <<`, a double-quoted key with a backslash
# escape), after a leading byte order mark is dropped; other YAML spellings of the key are not refused.
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 2
if [ "$#" -eq 0 ]; then
  # GitHub runs both spellings, so the default list covers both (a missing pattern is skipped, not an error).
  for f in "$here"/../.github/workflows/*.yml "$here"/../.github/workflows/*.yaml; do
    [ -f "$f" ] && set -- "$@" "$f"
  done
  if [ "$#" -eq 0 ]; then
    echo "workflow-lint: no workflow files" >&2
    exit 2
  fi
fi
exec python3 -I - "$@" <<'PY'
import os, re, sys

ALLOWED_PERMS = {"contents", "issues", "pull-requests"}
# The four workflows that hold the list secret (ticket 163, review r1 F1): every step, job and top-level key must be one the
# smoke driver (ci/gate-secret-smoke.sh) models or allows, because a key it does not model (working-directory, shell, defaults,
# container, services, strategy ...) can move where the secret step runs without any smoke noticing. Keep the sets in step with it.
SECRET_WORKFLOWS = {"privacy-gate.yml", "privacy-gate-next.yml", "privacy-text.yml", "privacy-release-text.yml"}
SECRET_STEP_KEYS = {"name", "run", "env", "uses", "with", "id", "working-directory"}
SECRET_JOB_KEYS = {"runs-on", "timeout-minutes", "environment", "steps"}
SECRET_TOP_KEYS = {"name", "on", "permissions", "jobs"}
# The ONE named exception to the write ban (ticket 3676): release.yml, job `publish`, the exact grant `contents: write`, and the
# job keys `needs` and `permissions`. It holds only while that job has no secrets., no actions/checkout, no environment: and
# `needs: scan`; each line that breaks that is refused as release-publish-shape. Every other file and job keeps today's rules.
RELEASE_WORKFLOW = "release.yml"
RELEASE_PUBLISH_JOB = "publish"
RELEASE_NEEDS = "scan"
SECRET_WD = "core/rust"        # the engine build dir: allowed as a working-directory only, and never on a step that holds the secret
FILTERS = {"paths", "paths-ignore", "branches", "branches-ignore", "types"}
# A YAML mapping key, with optional quotes and optional space before the colon: `if: x`, `"if": x`, `'if' : x`.
KEY_RE = re.compile(r"""^(\s*)(-\s+)?(?:"([^"]*)"|'([^']*)'|([A-Za-z0-9_.-]+))\s*:(?:\s+(.*))?$""")
# A YAML merge key (KEY_RE does not match `<<`, so the rules that read a key never saw it, and only final-gate.yml refused it
# by its strict line shape). Whether GitHub honours a merge key was not measured, so the lint refuses these forms in every
# workflow file, rule merge-key (merge_key() below; the leading BOM of a file is dropped first):
#   - `<<` as a key, quoted with " or ' or not, with or without `- ` before it, with or without a space before the colon,
#     at the start of a line or inside a flow mapping `{...}`, also after a flow-mapping key that holds ` #` in quotes;
#   - an explicit key `? <<` (plain or quoted), whose `:` is on a later line;
#   - any double-quoted key that holds a backslash escape (`"\x3c<": v` reads as `<<`; the lint cannot tell what an escape
#     decodes to, so it refuses them all), also as an explicit key `? "..."`.
# Not refused: other YAML spellings of the key (an alias, an anchor or a tag standing for it, a block-scalar line, a key
# split over lines), and a `<<` inside a comment. The char before the key is the line start, a space, `{` or `,`, never a
# letter, a digit or a quote: `run: echo "a<<:b"` is a value, not a key.
MERGE_KEY_RE = re.compile(r"""(?:^|[\s{,])(?:[-?]\s+)?(?:"<<"|'<<'|<<)\s*:""")
MERGE_EXPLICIT_RE = re.compile(r"""(?:^|[\s{,])\?\s+(?:"<<"|'<<'|<<)\s*(?:$|[,}:])""")
QKEY_RE = re.compile(r"""(?:^|[\s{,])(\?\s+|-\s+)?("(?:[^"\\]|\\.)*")\s*(:|$|[,}])""")
# final-gate.yml only: the one line shape allowed, an unquoted ASCII key, optional `- ` before it, optional value (never `<<`).
STRICT_RE = re.compile(r"^ *(?:- +)?[A-Za-z0-9_.-]+:(?: +(.*))?$")
PR_FLOW = re.compile(r"pull_request[\"']?\s*:\s*\{[^}]*\b(paths|paths-ignore|branches|branches-ignore|types)\b")
# The ONE named exception to the pull_request filter ban: privacy-text.yml may carry, under the `pull_request:` key of
# `on:`, a filter line with the key `types` and the value `[opened, edited, reopened]`. The job scans the pull request
# body on edit, and a pull_request trigger without types skips the edited event, so the types line has to stay. It holds
# only for that file name (a renamed or copied file is refused), only for the key `types`, and only for that exact
# value: any other types value, and paths / paths-ignore / branches / branches-ignore, stay refused there too.
# The test reads the parsed line, not its spelling: file name privacy-text.yml, key `types` unquoted and not a `- ` list
# item, and the value `[opened, edited, reopened]` once its outer whitespace is trimmed. The indent (any depth under the
# pull_request key), the spaces around the colon and a trailing ` # comment` are not compared, so
# `    types:   [opened, edited, reopened]   ` passes as well.
PR_TEXT_WORKFLOW = "privacy-text.yml"
PR_TEXT_TYPES = "[opened, edited, reopened]"

# final-gate.yml only: the EXACT expected file (EXACT-SKELETON compare). Whole-line comments, blank lines, trailing comments
# and trailing spaces or tabs are dropped from both sides; every other line must match, in order, character for character.
# The variable values (checkout@v4, fetch-depth 2, timeout-minutes 60) are fixed here too, as the 14b plan fixes them.
# TO UPDATE (one reviewed change in both places): edit .github/workflows/final-gate.yml, run
#   sh ci/workflow-lint.sh --print-skeleton .github/workflows/final-gate.yml
# and paste its output between the SKELETON markers below.
# SKELETON-BEGIN
SKELETON = """\
name: final-gate
on:
  pull_request:
permissions:
  contents: read
jobs:
  final-gate:
    runs-on: ubuntu-latest
    timeout-minutes: 60
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 2
          persist-credentials: false
      - name: Workflow lint
        run: sh ci/workflow-lint.sh
      - name: Smoke
        run: sh ci/final-gate-smoke.sh
      - name: Final gate
        run: sh ci/final-gate.sh
"""
# SKELETON-END


def code(line):
    s = line.strip()
    if s.startswith("#"):
        return ""
    return re.sub(r"\s+#.*$", "", line.rstrip())


def live(line):
    """The line without its YAML comment: cut at the first `#` that is at the line start or after a space or tab and is not
    inside a quoted scalar. A quote opens a scalar only where a scalar starts (line start, after `- `, `? `, `: `, `{`, `[`,
    `,`, or after an anchor or tag); an unterminated quote keeps the rest of the line (more text is read, never less)."""
    n = len(line)
    i = 0
    start = True
    tok = ""
    while i < n:
        ch = line[i]
        if ch == "#" and (i == 0 or line[i - 1] in " \t"):
            return line[:i]
        if start and ch in "\"'":
            i += 1
            while i < n:
                if ch == '"' and line[i] == "\\":
                    i += 2
                    continue
                if line[i] == ch:
                    if ch == "'" and line[i + 1:i + 2] == "'":
                        i += 2
                        continue
                    break
                i += 1
            i += 1
            start = False
            tok = ""
            continue
        if ch in " \t":
            if tok[:1] in ("&", "!"):
                start = True
            tok = ""
        elif ch in "{[,":
            start = True
            tok = ""
        elif ch in "-?:" and line[i + 1:i + 2] in ("", " ", "\t"):
            start = True
            tok = ""
        else:
            start = False
            tok += ch
        i += 1
    return line


def merge_key(line):
    """True when the raw line holds a merge key in one of the refused forms (see MERGE_KEY_RE)."""
    c = live(line)
    if MERGE_KEY_RE.search(c) or MERGE_EXPLICIT_RE.search(c):
        return True
    for m in QKEY_RE.finditer(c):
        if "\\" in m.group(2) and (m.group(3) == ":" or (m.group(1) or "").startswith("?")):
            return True
    return False


def indent(line):
    n = len(line) - len(line.lstrip())
    if line.lstrip().startswith("- "):
        n += 2
    return n


def kv(c):
    """(indent, key, quoted, value, dash) of a mapping-key line, else None."""
    m = KEY_RE.match(c)
    if not m:
        return None
    quoted = m.group(3) is not None or m.group(4) is not None
    key = m.group(3) if m.group(3) is not None else (m.group(4) if m.group(4) is not None else m.group(5))
    dash = m.group(2) is not None
    return len(m.group(1)) + (2 if dash else 0), key, quoted, (m.group(6) or "").strip(), dash


def section(cl, key):
    """(start, end) line span of the top-level key, else None."""
    start = None
    for i, c in enumerate(cl):
        if not c.strip():
            continue
        top = not c[0].isspace()
        if start is None:
            k = kv(c) if top else None
            if k and k[1] == key:
                start = i
        elif top:
            return start, i
    return (start, len(cl)) if start is not None else None


def lint_14c(path, cl, lines):
    """Rules that stop a gate being switched off. All file-local. cl: the comment-stripped lines; lines: the raw ones."""
    bad = []
    name = os.path.basename(path)
    fg = name == "final-gate.yml"
    # trigger filters under pull_request (not pull_request_target / pull_request_review)
    sec = section(cl, "on")
    if sec:
        in_pr = False
        pr_ind = 0
        for i in range(sec[0], sec[1]):
            c = cl[i]
            if not c.strip():
                continue
            if PR_FLOW.search(c):
                bad.append((i + 1, "pull-request-filter"))
            k = kv(c)
            if in_pr:
                if indent(c) <= pr_ind:
                    in_pr = False
                elif k and k[1] in FILTERS and not (
                    name == PR_TEXT_WORKFLOW and k[1] == "types" and not k[2] and not k[4] and k[3] == PR_TEXT_TYPES
                ):
                    bad.append((i + 1, "pull-request-filter"))
            if not in_pr and k and k[1] == "pull_request":
                in_pr = True
                pr_ind = k[0]
    for i, c in enumerate(cl):
        # merge key, the refused forms, read on the raw line (its own comment cut), in every workflow
        if merge_key(lines[i]):
            bad.append((i + 1, "merge-key"))
        if not c.strip():
            continue
        n = i + 1
        k = kv(c)
        # fail-swallow, every workflow
        if re.search(r"\|\|\s*(true|exit\s+0)\s*[\"']?\s*$", c):
            bad.append((n, "fail-swallow"))
        # caches
        if re.search(r"uses[\"']?\s*:\s*[\"']?[^\s\"']*cache", c, re.I):
            bad.append((n, "cache-action"))
        if re.search(r"(^|[\s{,\"'])cache(-[\w-]+)?[\"']?\s*:", c):
            bad.append((n, "cache-input"))
        if not fg:
            continue
        # final-gate.yml only: the exit code cannot be swallowed or the gate step skipped by any route
        if k and k[1] == "if":
            bad.append((n, "if-in-final-gate"))
        if "||" in c:
            bad.append((n, "final-gate-or"))
        if re.search(r"set\s+\+\w*e|set\s+\+o\s+errexit", c):
            bad.append((n, "final-gate-set-plus-e"))
        if k and k[1] == "shell":
            bad.append((n, "final-gate-shell"))
        if k and k[1] == "run" and not re.fullmatch(r"sh ci/[a-z0-9_-]+\.sh", k[3]):
            bad.append((n, "final-gate-run-allowlist"))
        if k and k[2]:
            bad.append((n, "final-gate-quoted-key"))
        if k and re.fullmatch(r"[|>][-+0-9]*", k[3]):
            bad.append((n, "final-gate-block-scalar"))
        if re.search(r"\b(BASH_ENV|ENV)\b", c):
            bad.append((n, "final-gate-shell-env"))
        if "{" in re.sub(r"\$\{\{.*?\}\}", "", c):
            bad.append((n, "final-gate-flow-style"))
        # strict line shape: the matcher only sees plain `key:` / `- key:` lines, so refuse any YAML syntax it cannot see
        # (plain-scalar continuation, `? ` explicit key, anchor, alias, tag, `<<` merge key, directive, document marker,
        # tab, and any non-ASCII or control char, since NEL / LS / PS / lone CR are YAML line breaks too).
        sm = STRICT_RE.match(c)
        if not sm or (sm.group(1) or "")[:1] in ("&", "*", "!", "?") or re.search(r"[^\x20-\x7e]", c):
            bad.append((n, "final-gate-line-shape"))
    # job reported names (the name: when set, else the job id) that collide with a required check
    sec = section(cl, "jobs")
    if sec:
        jind = None
        bind = None
        jobs = []
        for i in range(sec[0] + 1, sec[1]):
            c = cl[i]
            if not c.strip():
                continue
            k = kv(c)
            if jind is None:
                jind = indent(c)
            if k and not k[4] and k[0] == jind:
                jobs.append([i + 1, k[1], None, None])
                bind = None
                continue
            if not jobs:
                continue
            if bind is None:
                bind = indent(c)
            if k and not k[4] and k[0] == bind and k[1] == "name":
                jobs[-1][2] = k[3].strip("\"'")
                jobs[-1][3] = i + 1
        for line, jid, nm, nline in jobs:
            rep = nm if nm else jid
            at = nline if nm else line
            if rep == "gate" and name not in ("privacy-gate.yml", "privacy-gate-next.yml"):
                bad.append((at, "required-name-gate"))
            if rep == "final-gate" and not fg:
                bad.append((at, "required-name-final-gate"))
            if fg and rep != "final-gate":
                bad.append((at, "final-gate-job-name"))
    return bad


def skeleton_lines(raw):
    """[(line number, text)] of a raw file text with comment-only lines, blank lines, trailing comments and trailing space/tab dropped."""
    out = []
    for n, line in enumerate(raw.split("\n"), 1):
        s = line.rstrip(" \t")
        t = s.lstrip(" \t")
        if not t or t.startswith("#"):
            continue
        out.append((n, re.sub(r"[ \t]+#.*$", "", s)))
    return out


def read_raw(path):
    """File text, one char per byte (latin-1), so no newline translation and no unicode whitespace rewriting happens."""
    return open(path, "rb").read().decode("latin-1")


def skeleton_bad(path):
    """final-gate.yml must equal the expected skeleton; anything else is refused at the first differing line."""
    if os.path.islink(path):
        # a symlinked workflow file: the lint would read the target, GitHub reads the link itself; never accept that
        return [(1, "final-gate-skeleton")]
    raw = read_raw(path)
    bad = []
    # raw bytes: only tab, LF and printable ASCII are allowed anywhere (comments too): CR, NEL, LS, PS and every other
    # byte some YAML parser might treat as a line break are refused on the raw line, before any trimming.
    for n, line in enumerate(raw.split("\n"), 1):
        if re.search(r"[^\x20-\x7e\t]", line):
            bad.append((n, "final-gate-line-shape"))
    got = skeleton_lines(raw)
    exp = SKELETON.rstrip("\n").split("\n")
    for i in range(max(len(got), len(exp))):
        if i >= len(got) or i >= len(exp) or got[i][1] != exp[i]:
            at = got[i][0] if i < len(got) else len(raw.split("\n"))
            bad.append((at, "final-gate-skeleton"))
            break
    return bad


def release_publish(path, cl):
    """(allowed, bad): for release.yml only, the line indexes inside job `publish` that the named exception accepts (the exact
    `contents: write` grant under the job's own `permissions:`, and the job keys `needs` / `permissions`), and the
    release-publish-shape refusals (line numbers). Any other file name gets ((), ())."""
    if os.path.basename(path) != RELEASE_WORKFLOW:
        return set(), []
    sec = section(cl, "jobs")
    if not sec:
        return set(), []
    start = end = None
    for i in range(sec[0] + 1, sec[1]):
        c = cl[i]
        if not c.strip():
            continue
        k = kv(c)
        if len(c) - len(c.lstrip()) == 2 and k and not k[4]:
            if k[1] == RELEASE_PUBLISH_JOB and not k[3]:
                start = i
            elif start is not None and end is None:
                end = i
    if start is None:
        return set(), []
    end = end if end is not None else sec[1]
    allowed, bad = set(), []
    needs = None
    prev = None
    for i in range(start + 1, end):
        c = cl[i]
        if not c.strip():
            continue
        n = i + 1
        ind = len(c) - len(c.lstrip())
        k = kv(c)
        if "secrets." in c:
            bad.append((n, "release-publish-shape"))
        if re.search(r"actions/checkout", c):
            bad.append((n, "release-publish-shape"))
        if k and k[1] == "environment":
            bad.append((n, "release-publish-shape"))
        if ind == 4 and k and k[1] == "needs":
            needs = n
            allowed.add(i)
            if k[3] != RELEASE_NEEDS:
                bad.append((n, "release-publish-shape"))
        if ind == 4 and k and k[1] == "permissions" and not k[3]:
            allowed.add(i)
        if ind == 6 and re.fullmatch(r"\s*contents:\s*write", c) and prev is not None and re.fullmatch(r"    permissions:", cl[prev]):
            allowed.add(i)
        prev = i if ind <= 6 else prev
    if needs is None:
        bad.append((start + 1, "release-publish-shape"))
    return allowed, bad


def secret_keys_bad(cl, allowed=frozenset()):
    """(line, rule) for each unmodelled step / job / top-level key in a secret-holding workflow (never prints a value)."""
    bad = []
    jobs_sec = section(cl, "jobs")
    for i, c in enumerate(cl):
        if not c.strip():
            continue
        n = i + 1
        k = kv(c)
        ind = len(c) - len(c.lstrip())
        if i in allowed and ind == 4:
            continue
        if ind == 0:
            if not k or k[1] not in SECRET_TOP_KEYS:
                bad.append((n, "secret-workflow-top-key"))
            continue
        if not jobs_sec or not (jobs_sec[0] < i < jobs_sec[1]):
            continue
        if ind == 2:
            if not k or k[3]:
                bad.append((n, "secret-workflow-job-id"))
        elif ind == 4:
            if not k or k[1] not in SECRET_JOB_KEYS:
                bad.append((n, "secret-workflow-job-key"))
        elif indent(c) == 8 and ind in (6, 8) and (ind == 8 or c.lstrip().startswith("- ")):
            if c.lstrip().startswith("-   "):
                bad.append((n, "secret-workflow-step-key"))
            elif not k or k[1] not in SECRET_STEP_KEYS:
                bad.append((n, "secret-workflow-step-key"))
            elif k[1] == "working-directory":
                s0 = i
                while s0 > 0 and not re.match(r"^      - ", cl[s0]):
                    s0 -= 1
                e0 = i + 1
                while e0 < len(cl) and not re.match(r"^      - ", cl[e0]) and not (cl[e0].strip() and indent(cl[e0]) <= 4):
                    e0 += 1
                if k[3] != SECRET_WD or any("secrets." in x for x in cl[s0:e0]):
                    bad.append((n, "secret-workflow-working-directory"))
    return bad


def read_text(path):
    """(text, None): the file read as UTF-8 with the line endings a text-mode read gives (CRLF and a lone CR become LF);
    or (None, line): the 1-based line of the first byte that is not valid UTF-8. Nothing is printed here."""
    data = open(path, "rb").read()
    try:
        text = data.decode("utf-8")
        if text.startswith("﻿"):
            text = text[1:]     # a leading byte order mark is not part of line 1 (`\s` does not match it)
        return re.sub(r"\r\n?", "\n", text), None
    except UnicodeDecodeError as e:
        return None, data[:e.start].count(b"\n") + 1


def lint(path, lines):
    bad = []
    cl = [code(x) for x in lines]
    has_perm = False
    rel_ok, rel_bad = release_publish(path, cl)
    bad.extend(rel_bad)
    for i, c in enumerate(cl):
        if not c.strip():
            continue
        n = i + 1
        if "continue-on-error" in c:
            bad.append((n, "continue-on-error"))
        k = kv(c)
        if k and k[1] == "if" and k[0] == 4:
            bad.append((n, "job-level-if"))
        if re.search(r"github\.event\.pull_request\.head|github\.head_ref", c):
            bad.append((n, "checkout-pr-head"))
        if re.search(r"toJSON\(\s*secrets|secrets:\s*inherit", c):
            bad.append((n, "secret-wide"))
        if re.search(r":\s*write\b|write-all", c) and i not in rel_ok:
            bad.append((n, "permission-write"))
        if re.match(r"^permissions:", c):
            has_perm = True
    if not has_perm:
        bad.append((1, "no-permissions"))
    # permission grants: only the allowed keys, read only
    in_perm = False
    pind = 0
    for i, c in enumerate(cl):
        if not c.strip():
            continue
        m = re.match(r"^(\s*)permissions:\s*(\S*)$", c)
        if m:
            if m.group(2):
                bad.append((i + 1, "permission-inline"))
            in_perm = True
            pind = len(m.group(1))
            continue
        if in_perm:
            if indent(c) <= pind:
                in_perm = False
            else:
                g = re.match(r"\s*([\w-]+):\s*(\S+)$", c)
                if i in rel_ok and g and g.group(1) == "contents" and g.group(2) == "write":
                    pass
                elif not g or g.group(1) not in ALLOWED_PERMS or g.group(2) != "read":
                    bad.append((i + 1, "permission-grant"))
    # steps
    starts = [i for i, c in enumerate(cl) if re.match(r"^      - ", c)]
    covered = set()
    for k, s in enumerate(starts):
        e = starts[k + 1] if k + 1 < len(starts) else len(cl)
        for j in range(s + 1, e):
            if cl[j].strip() and indent(cl[j]) <= 4:
                e = j
                break
        covered.update(range(s, e))
        body = cl[s:e]
        text = "\n".join(body)
        if re.search(r"uses:\s*actions/checkout", text):
            if not re.search(r"persist-credentials:\s*false", text):
                bad.append((s + 1, "checkout-persist-credentials"))
            if re.search(r"^\s*(-\s+)?(ref|repository):", text, re.M):
                bad.append((s + 1, "checkout-ref"))
        if "secrets." in text and not re.search(r"ci/privacy-(gate|text|release-text|release-artifacts)\.sh", text):
            bad.append((s + 1, "secret-outside-scan-step"))
        # ${{ github.event.* }} inside a run: script
        for j, line in enumerate(body):
            m = re.match(r"^(\s*(?:-\s+)?)run:\s*(.*)$", line)
            if not m:
                continue
            rind = indent(line)
            chunk = [m.group(2)]
            for r in body[j + 1:]:
                if r.strip() and indent(r) <= rind:
                    break
                chunk.append(r)
            if re.search(r"\$\{\{[^}]*github\.event", "\n".join(chunk)):
                bad.append((s + j + 1, "event-text-in-run"))
    for i, c in enumerate(cl):
        if "secrets." in c and i not in covered:
            bad.append((i + 1, "secret-outside-scan-step"))
    bad.extend(lint_14c(path, cl, lines))
    # by name, or by content (a renamed or copied workflow that reads the list secret is held to the same rule)
    if os.path.basename(path) in SECRET_WORKFLOWS or "PRIVACY_LIST" in "\n".join(lines):
        bad.extend(secret_keys_bad(cl, rel_ok))
    if os.path.basename(path) == "final-gate.yml":
        bad.extend(skeleton_bad(path))
    return bad


rc = 0
if len(sys.argv) == 3 and sys.argv[1] == "--print-skeleton":
    # maintainer helper: print the skeleton form of a workflow file (the text to paste into SKELETON above)
    if not os.path.isfile(sys.argv[2]):
        sys.stderr.write("workflow-lint: unreadable file\n")
        sys.exit(2)
    sys.stdout.write("".join(t + "\n" for _, t in skeleton_lines(read_raw(sys.argv[2]))))
    sys.exit(0)
for f in sys.argv[1:]:
    if not os.path.isfile(f):
        sys.stderr.write("workflow-lint: unreadable file\n")
        sys.exit(2)
    text, badline = read_text(f)
    if text is None:
        # not UTF-8: one file:line:rule line and no traceback; the files named after this one are still linted
        print("%s:%d:not-utf8" % (os.path.basename(f), badline))
        rc = 1
        continue
    for n, rule in sorted(set(lint(f, text.split("\n")))):
        print("%s:%d:%s" % (os.path.basename(f), n, rule))
        rc = 1
sys.exit(rc)
PY
