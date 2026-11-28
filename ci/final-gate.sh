#!/bin/sh
# Remote final gate entry. Usage: ci/final-gate.sh [repo-dir] | ci/final-gate.sh --print-ticket
# Builds the engine from locked inputs, writes a synthetic ticket into a fresh temp folder outside the repo, runs `harness ticket gate` on repo-dir (default: this repo) with
# --base = the first parent of its HEAD (the merge commit's base), and exits with the runner's exit code, unchanged.
# The ticket is fixed except removed_tests: the non-empty lines HEAD adds to core/rust/removed-tests.txt (no key when none). A lost non-empty line, a non-regular or non-text list, or a git read error exits 2.
# After a PASS it prints the written result's message line (gate ids only), read from its own fresh result folder.
# After a non-zero engine exit it prints the last 40 lines of the failing result's message (a failing check's kept output, or the engine's own reason when no check ran) from that result file, or one line saying why none is shown.
# Fails closed when the base cannot be resolved (a shallow checkout): it never falls back to an empty diff.
# --print-ticket prints the ticket written when HEAD adds no list line (the fixed part, no removed_tests key) and exits 0 (used by ci/final-gate-smoke.sh).
# Exit: the runner's code (0 PASS only, 1 FAIL, 2 error); 2 on a missing base or any setup error.
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 2

# emit_ticket [ITEMS] : ITEMS is the inside of the removed_tests array (JSON strings joined by commas); empty means no key.
emit_ticket() {
  if [ -n "${1:-}" ]; then extra=",\"removed_tests\":[$1]"; else extra=""; fi
  printf '%s%s}\n' '{"id":"ci-pr","repo_id":"core","title":"Remote final gate","group":"ci","size":"M","objective":"Re-check the pull request on a clean machine with the same gate runner.","acceptance_criteria":["Every selected gate passes."],"dependencies":[],"risk":"normal","owner_role":"execution_verification","evidence_links":[]' "$extra"
}

list=core/rust/removed-tests.txt
# read_list REV OUT : OUT gets the list's bytes at REV (empty when REV has no such path). Exits 2 on a git read error,
# on a path that is not a regular file (a symlink, folder or submodule) and on bytes that are not plain UTF-8 text.
read_list() {
  : > "$2" || exit 2
  ent=$(git -C "$repo" ls-tree "$1" -- "$list") || { echo "final-gate: cannot read $list (git failed)" >&2; exit 2; }
  [ -n "$ent" ] || return 0
  case ${ent%% *} in
    100644 | 100755) ;;
    *) echo "final-gate: $list is not a regular file" >&2; exit 2 ;;
  esac
  oid=${ent#* * }
  oid=${oid%%[!0-9a-f]*}
  git -C "$repo" cat-file blob "$oid" > "$2" || { echo "final-gate: cannot read $list (git failed)" >&2; exit 2; }
  # git shows a file with a NUL byte or bad UTF-8 as binary, so a reviewer would not see its lines.
  if ! LC_ALL=C tr -d '\000' < "$2" | cmp -s - "$2" || ! iconv -f UTF-8 -t UTF-8 < "$2" > /dev/null 2>&1; then
    echo "final-gate: $list is not plain text" >&2
    exit 2
  fi
}

if [ "${1:-}" = "--print-ticket" ]; then
  emit_ticket
  exit 0
fi

# No private input: the same privacy env names ci/rust-test.sh scrubs.
unset HARNESS_PRIVACY_LIST HARNESS_PRIVACY_OLD_LIST HARNESS_PRIVACY_LIST_SECRET

repo=${1:-"$here/.."}
repo=$(CDPATH= cd -- "$repo" && pwd -P) || { echo "final-gate: repo folder not found" >&2; exit 2; }

(cd "$here/../core/rust" && cargo build --locked) || { echo "final-gate: engine build failed" >&2; exit 2; }
# cargo puts the binary under CARGO_TARGET_DIR when it is set (a relative value is relative to core/rust, where cargo runs).
tdir=${CARGO_TARGET_DIR:-}
case $tdir in
  "") tdir="$here/../core/rust/target" ;;
  /*) ;;
  *) tdir="$here/../core/rust/$tdir" ;;
esac
bin="$tdir/debug/harness"

base=$(git -C "$repo" rev-parse --verify --quiet 'HEAD^1^{commit}' 2>/dev/null) || base=""
case "$base" in
  *[!0-9a-f]*) base="" ;;
esac
if [ "${#base}" -ne 40 ] && [ "${#base}" -ne 64 ]; then
  echo "final-gate: base commit missing (no first parent of HEAD; shallow checkout?)" >&2
  exit 2
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/final-gate.XXXXXX") || { echo "final-gate: no temp folder" >&2; exit 2; }
trap 'rm -rf "$work"' EXIT HUP INT TERM
mkdir "$work/result" || exit 2
mkdir "$work/caps" || exit 2

read_list "$base" "$work/list.base"
read_list HEAD "$work/list.head"
# Every non-empty base line must still be a line at HEAD (a dropped duplicate copy or an empty line is not refused).
LC_ALL=C awk 'FILENAME == ARGV[1] { kept[$0] = 1; next } $0 != "" && !($0 in kept)' "$work/list.head" "$work/list.base" > "$work/list.lost" || exit 2
if [ -s "$work/list.lost" ]; then
  echo "final-gate: $list lost a line" >&2
  exit 2
fi
# The removed tests of this change are the non-empty lines HEAD adds; the engine's ticket reader checks their shape.
LC_ALL=C awk 'FILENAME == ARGV[1] { old[$0] = 1; next } $0 != "" && !($0 in old)' "$work/list.base" "$work/list.head" > "$work/list.added" || exit 2
# Each added line becomes one JSON string: backslash first, then quote.
LC_ALL=C sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/^/"/' -e 's/$/"/' "$work/list.added" > "$work/list.json" || exit 2
items=$(LC_ALL=C paste -s -d , "$work/list.json") || exit 2
emit_ticket "$items" > "$work/ticket.json" || exit 2

out=$("$bin" ticket gate "$work/ticket.json" --repo-map "core=$repo" --base "$base" --result-dir "$work/result" --caps-dir "$work/caps")
rc=$?
printf '%s\n' "$out"
if [ "$rc" -eq 0 ]; then
  msg=$(sed -n 's/.*"message":"\(checks passed: [^"]*\)".*/\1/p' "$work/result/ci-pr.json")
  # printf adds the final newline the result file lacks, so a following line never joins this one.
  [ -z "$msg" ] || printf '%s\n' "$msg"
fi
# A FAIL's message (the failing check's kept output, or the engine's own reason when no check ran) lives only in the result
# file. Its last 40 lines are printed to stderr, each line prefixed "| "; a line longer than 300 bytes is cut to at most
# 299 bytes ending in [cut]; ASCII control characters other than tab, and DEL, become "?" (C1 controls pass through), so no printed line begins with "::".
# Anything else (no file, unexpected shape, python3 missing) prints one reason line instead; the exit code stays the engine's.
if [ "$rc" -ne 0 ]; then
  res="$work/result/ci-pr.json"
  if [ -f "$res" ]; then
    if python3 -I - "$res" >&2 2>/dev/null <<'PY'
import json, sys
try:
    with open(sys.argv[1], "rb") as f:
        r = json.loads(f.read().decode("utf-8"))
except Exception:
    sys.exit(1)
if not isinstance(r, dict) or r.get("status") != "fail" or not isinstance(r.get("message"), str):
    sys.exit(1)
w = sys.stdout.buffer
w.write(b"final-gate: check output (last 40 lines; the engine keeps only the first max_output_bytes of a longer output, so its end can be missing)\n")
for ln in r["message"].rstrip("\n").split("\n")[-40:]:
    ln = "".join(c if c == "\t" or 32 <= ord(c) != 127 else "?" for c in ln)
    b = ln.encode("utf-8", "replace")
    if len(b) > 300:
        b = b[:294]
        while True:
            try:
                b.decode("utf-8")
                break
            except UnicodeDecodeError:
                b = b[:-1]
        b += b"[cut]"
    w.write(b"| " + b + b"\n")
sys.exit(0)
PY
    then
      :
    else
      echo "final-gate: no check output shown: the result file holds no failing-check message, or python3 failed" >&2
    fi
  else
    echo "final-gate: no check output shown: no result file was written" >&2
  fi
fi
exit "$rc"
