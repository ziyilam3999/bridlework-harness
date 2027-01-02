#!/usr/bin/env bash
# Test for exports() of bw/bw. EXPORTS_TEST_BW=<file> names another copy of bw.
# exports() is cut from the script text; ex-1 to ex-7 run it under /bin/bash with set -euo pipefail, ex-6 and ex-7 with the real seat_env.
# ex-1 goes red on the old loop under bash 3.2 (the macOS /bin/bash): there a write to a pipe can fail when a child ends during it.
# Last line: PASS=<n> FAIL=<n>; exit 0 when FAIL=0 (a failed mktemp exits 2 with no such line).
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
BWF=${EXPORTS_TEST_BW:-$HERE/bw}
PASS=0; FAIL=0
ok()  { PASS=$((PASS+1)); echo "PASS $1"; }
bad() { FAIL=$((FAIL+1)); echo "FAIL $1"; }
TMP=$(mktemp -d "${TMPDIR:-/tmp}/exports-test.XXXXXX") && [ -d "$TMP" ] || { echo "mktemp failed"; exit 2; }
trap 'rm -rf "$TMP"' EXIT

EXPORTS=$(sed -n '/^exports() {/,/^}/p' "$BWF")
REAL=$(sed -n '/^seat_env() {/,/^}/p' "$BWF")
[ -n "$EXPORTS" ] && [ -n "$REAL" ] || { echo "exports() or seat_env() not found in $BWF"; echo "PASS=0 FAIL=1"; exit 1; }
VARS='PBIN=/p/bin T=/t REPO=r TREE=/tr SCOPEF=/s S=/st EVLOG=/e PUBREPO=o/r CONF=/c'

# run <seat_env text> <program> <seconds the reader waits>: sets RC, ERR, OUT, NB (bytes on stdout)
run() {
  { /bin/bash -c "set -euo pipefail; $1
$EXPORTS
$2" 2> "$TMP/err"; echo $? > "$TMP/rc"; } | { sleep "$3"; cat > "$TMP/out"; }
  RC=$(cat "$TMP/rc"); ERR=$(cat "$TMP/err"); OUT=$(cat "$TMP/out"); NB=$(wc -c < "$TMP/out" | tr -d ' ')
}
got() { printf 'exit %s, %s bytes, stderr: %s, stdout: %s' "$RC" "$NB" "$ERR" "${OUT:0:300}"; }

# 100000 bytes do not fit in a pipe, so the write blocks until the reader wakes; with the old loop seat_env ends in that time
BIG=$(head -c 100000 /dev/zero | tr '\0' x); export BIG
run "seat_env() { printf 'A=%s\n' \"\$BIG\"; sleep 0.3; }" exports 1
[ "$RC" = 0 ] && [ -z "$ERR" ] && [ "$OUT" = "export A=$BIG" ] && ok "ex-1: a slow pipe gets the whole line, exit 0, no stderr" || bad "ex-1: slow pipe: $(got)"

printf '%s\n' 'HARNESS_BIN=/a b/c' 'X=it'\''s $HOME "q" \n ' E= Y=a=b > "$TMP/lines"   # the X line ends in a space
want=$(printf 'export %s=%q\n' HARNESS_BIN '/a b/c' X 'it'\''s $HOME "q" \n ' E '' Y 'a=b')
run "seat_env() { cat '$TMP/lines'; }" exports 0
[ "$RC" = 0 ] && [ -z "$ERR" ] && [ "$OUT" = "$want" ] && ok "ex-2: one %q-quoted export line per seat_env line" || bad "ex-2: quoting: $(got)"

run "seat_env() { :; }" exports 0
[ "$RC" = 0 ] && [ -z "$ERR" ] && [ "$NB" = 0 ] && ok "ex-3: no seat_env lines, no output, exit 0" || bad "ex-3: no lines: $(got)"

FAILS='seat_env() { echo A=1; return 3; }'
run "$FAILS" 'exports; echo went on' 0
[ "$RC" = 1 ] && [ "$NB" = 0 ] && ok "ex-4: seat_env returns 3: exit 1, no output" || bad "ex-4: failing seat_env: $(got)"
run "$FAILS" '( exports ) || echo refused' 0
[ "$OUT" = refused ] && ok "ex-5: before || (set -e is off there): the output is refused" || bad "ex-5: failing seat_env before ||: $(got)"
run "$VARS; $REAL" 'exports; echo went on' 0   # PDENY is taken as not set in the caller's environment
case "$ERR" in *PDENY*) [ "$RC" != 0 ] && [ "$NB" = 0 ] ;; *) false ;; esac \
  && ok "ex-6: the real seat_env with PDENY unset: exit $RC, no output, PDENY named on stderr" || bad "ex-6: PDENY unset: $(got)"

want=$(printf 'export %s\n' HARNESS_BIN=/p/bin HARNESS_TICKET_FILE=/t HARNESS_REPO_MAP=r=/tr HARNESS_SCOPE_FILE=/s HARNESS_RESULT_DIR=/st/results \
  HARNESS_CAPS_DIR=/st/caps HARNESS_EVENT_LOG=/e HARNESS_PUBLIC_REPO=o/r BW_CONF=/c HARNESS_PRIVACY_LIST=/d)
run "$VARS PDENY=/d; $REAL" exports 0
[ "$RC" = 0 ] && [ -z "$ERR" ] && [ "$OUT" = "$want" ] && ok "ex-7: the 10 lines of the real seat_env" || bad "ex-7: real seat_env: $(got)"

case "$EXPORTS" in *'done < <('*) bad "ex-8: the loop of exports() is fed by < <(" ;; *) ok "ex-8: the loop of exports() is not fed by < <(" ;; esac

echo "PASS=$PASS FAIL=$FAIL"
[ "$FAIL" = 0 ]
