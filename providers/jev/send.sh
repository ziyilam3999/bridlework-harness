#!/bin/sh
# providers/jev/send.sh -- the bridlework-owned send program of the Jev arm of `harness friction suggest`.
# It makes the one model call of a run: spend cap, ledger probe, privacy scan of the final body, key, request.
# Outside tools, found on PATH: curl, jq, date, od, wc.
#
# Usage, one line per flag:
#   --payload <file>           the request body: a regular file of 1 to 200000 bytes
#   --surface <prose|file>     the surface name the engine sends; the scan reads the body as text
#   --spend-ledger <file>      the jsonl ledger of the booked calls: a regular file, made when missing, one JSON
#                              object per line with a cost of 0 or more (else exit 8)
#   --out <file>               where the answer body is written; its folder must exist
#   --endpoint <url>           loopback only: http://127.0.0.1:<port>[/...] or http://localhost:<port>[/...]
#   --privacy-harness <file>   absolute path of the engine binary that runs `privacy scan --text`
#   --privacy-list <file>      absolute path of the privacy list that scan reads
#   --cap-usd <number>         the USD cap of one ledger file, at most 0.50 (default 0.10)
#   --cap-calls <n>            the call cap of one ledger file (default 200)
# Without --endpoint the default endpoint of the Jev trial is used.
# The key comes from the file named by OPENROUTER_KEY_FILE (a line `OPENROUTER_API_KEY=<value>`, `export` and
# quotes allowed), read as text. It goes to the request in its Authorization header alone: on no command line,
# in no stderr line, in no ledger row.
# Exit codes: 0 answer written | 5 key problem | 6 bad arguments or payload | 7 scan refused or could not run
#             | 8 spend cap reached, or ledger unreadable | 9 transport | 10 non-200 HTTP
#             | 11 ledger row did not land | 12 ledger not writable (before any request)
set -u
# Character ranges below are byte ranges whatever LANG the engine passes.
LC_ALL=C
export LC_ALL

DEFAULT_ENDPOINT="https://openrouter.ai/api/alpha/decisions"
CAP_USD="0.10"
CAP_CALLS="200"
HARD_CEILING_USD="0.50"
WORST_CASE_COST="0.0014"
MAX_PAYLOAD_BYTES=200000
REQUEST_SECONDS=10
START_SECONDS="$(date +%s 2>/dev/null)" || START_SECONDS=0

PAYLOAD=""; SURFACE=""; LEDGER=""; OUT=""; ENDPOINT=""; PRIVACY_HARNESS=""; PRIVACY_LIST=""

# die <exit code> <cause>: one stderr line.
die() { printf 'send.sh: %s\n' "$2" >&2; exit "$1"; }

# ---------------------------------------------------------------- arguments (6)

while [ "$#" -gt 0 ]; do
  case "$1" in
    --payload|--surface|--spend-ledger|--out|--endpoint|--privacy-harness|--privacy-list|--cap-usd|--cap-calls)
      [ "$#" -ge 2 ] && [ -n "$2" ] || die 6 "$1 needs a value"
      case "$1" in
        --payload) PAYLOAD="$2" ;;
        --surface) SURFACE="$2" ;;
        --spend-ledger) LEDGER="$2" ;;
        --out) OUT="$2" ;;
        --endpoint) ENDPOINT="$2" ;;
        --privacy-harness) PRIVACY_HARNESS="$2" ;;
        --privacy-list) PRIVACY_LIST="$2" ;;
        --cap-usd) CAP_USD="$2" ;;
        --cap-calls) CAP_CALLS="$2" ;;
      esac
      shift 2 ;;
    *) die 6 "unknown argument" ;;
  esac
done

for tool in curl jq date od wc; do
  command -v "$tool" >/dev/null 2>&1 || die 6 "tool $tool is missing on PATH"
done
# The cap overrides are checked before the ledger is read: a USD cap above the hard ceiling is refused.
jq -e -n --arg usd "$CAP_USD" --arg calls "$CAP_CALLS" --argjson ceiling "$HARD_CEILING_USD" \
  '($usd | test("^[0-9]+(\\.[0-9]+)?$")) and ($calls | test("^[0-9]+$")) and (($calls | tonumber) >= 1) and (($usd | tonumber) <= $ceiling)' \
  >/dev/null 2>&1 || die 6 "--cap-usd must be a number up to $HARD_CEILING_USD and --cap-calls a positive whole number"

[ -n "$PAYLOAD" ] && [ -n "$LEDGER" ] && [ -n "$OUT" ] || die 6 "--payload, --spend-ledger and --out are required"
case "$SURFACE" in prose|file) ;; *) die 6 "--surface must be prose or file" ;; esac
[ -d "${OUT%/*}" ] || die 6 "--out must name a file in a folder that exists"

if [ -z "$ENDPOINT" ]; then
  ENDPOINT="$DEFAULT_ENDPOINT"
else
  # A loopback address with a port of 1 to 5 digits: nothing that another host could answer.
  BAD_ENDPOINT="--endpoint must be a loopback http url with a port"
  case "$ENDPOINT" in
    http://127.0.0.1:*) REST="${ENDPOINT#http://127.0.0.1:}" ;;
    http://localhost:*) REST="${ENDPOINT#http://localhost:}" ;;
    *) die 6 "$BAD_ENDPOINT" ;;
  esac
  PORT="${REST%%/*}"
  case "$PORT" in ''|*[!0-9]*) die 6 "$BAD_ENDPOINT" ;; esac
  case "$REST" in "$PORT"|"$PORT"/*) ;; *) die 6 "$BAD_ENDPOINT" ;; esac
  { [ "${#PORT}" -le 5 ] && [ "$PORT" -gt 0 ]; } || die 6 "$BAD_ENDPOINT"
fi

# ---------------------------------------------------------------- spend cap (8), ledger probe (12)

# No special builtin (`:`, `exec`, `.` ...) carries a redirection below: a failed one ends a dash shell.
# A ledger that exists must be a regular file (a link to the null device would read empty for good).
if [ -e "$LEDGER" ]; then
  [ -f "$LEDGER" ] || die 8 "spend ledger is not a regular file (fail closed)"
else
  { printf '' >"$LEDGER"; } 2>/dev/null || die 8 "spend ledger cannot be made or written (fail closed)"
fi
# Each line of the ledger is one JSON object with a cost that is a number of 0 or more, a missing cost too: a row
# that cannot be counted is a refusal, not a 0 (the old program counted a missing cost as 0 and stopped on a string).
CAP="$(jq -R -r -s --argjson calls "$CAP_CALLS" --argjson usd "$CAP_USD" '
  def spent: map(.cost) | add // 0;
  (if . == "" then [] else split("\n") | if .[-1] == "" then .[:-1] else . end | map(try fromjson catch null) end) as $rows
  | if any($rows[]; type != "object" or (.cost | type) != "number" or .cost < 0) then "bad-line"
    elif ($rows | length) >= $calls then "reached calls=\($rows | length) total_usd=\($rows | spent)"
    elif ($rows | spent) > $usd then "reached calls=\($rows | length) total_usd=\($rows | spent)"
    else "ok" end' "$LEDGER" 2>/dev/null)" || CAP=""
[ -n "$CAP" ] || die 8 "spend ledger unreadable (fail closed)"
case "$CAP" in
  ok) ;;
  bad-line) die 8 "spend ledger holds a line that is not one JSON object with a cost of 0 or more (fail closed)" ;;
  reached\ *) die 8 "SPEND-CAP $CAP -- refusing before scan and network" ;;
  *) die 8 "spend ledger unreadable (fail closed)" ;;
esac
# A zero-byte append proves the ledger can take a row, with no byte change.
{ printf '' >>"$LEDGER"; } 2>/dev/null || die 12 "ledger booking failed -- the spend ledger is not writable (probed before any request, fail closed)"

# ---------------------------------------------------------------- payload (6)

[ -f "$PAYLOAD" ] || die 6 "--payload must name a regular file"
SIZE="$(wc -c 2>/dev/null <"$PAYLOAD")" || SIZE=""
SIZE="${SIZE##* }"
case "$SIZE" in ''|*[!0-9]*) SIZE=0 ;; esac
if [ "$SIZE" -le 0 ] || [ "$SIZE" -gt "$MAX_PAYLOAD_BYTES" ]; then
  die 6 "payload empty or over $MAX_PAYLOAD_BYTES bytes (fail closed)"
fi

# ---------------------------------------------------------------- privacy scan of the final body (7)

[ -n "$PRIVACY_LIST" ] || die 7 "privacy scan cannot run: --privacy-list was not given"
[ -n "$PRIVACY_HARNESS" ] || die 7 "privacy scan cannot run: --privacy-harness was not given"
case "$PRIVACY_LIST" in /*) ;; *) die 7 "privacy scan cannot run: --privacy-list must be an absolute path" ;; esac
case "$PRIVACY_HARNESS" in /*) ;; *) die 7 "privacy scan cannot run: --privacy-harness must be an absolute path" ;; esac
[ -f "$PRIVACY_LIST" ] && [ -r "$PRIVACY_LIST" ] || die 7 "privacy scan cannot run: --privacy-list names no readable file"
[ -f "$PRIVACY_HARNESS" ] && [ -x "$PRIVACY_HARNESS" ] || die 7 "privacy scan cannot run: --privacy-harness names no program"
# The flag is the one list source: the list variables of this environment do not reach the scan.
SCAN_RC=0
(
  unset HARNESS_PRIVACY_LIST_SECRET HARNESS_PRIVACY_OLD_LIST
  HARNESS_PRIVACY_LIST="$PRIVACY_LIST" "$PRIVACY_HARNESS" privacy scan --text <"$PAYLOAD" >/dev/null 2>/dev/null
) || SCAN_RC=$?
case "$SCAN_RC" in
  0) ;;
  1) die 7 "PRIVACY-BLOCK refusing before network" ;;
  *) die 7 "privacy scan cannot run: the engine ended $SCAN_RC" ;;
esac

# ---------------------------------------------------------------- key (5), read as text and not run

KEY_FILE="${OPENROUTER_KEY_FILE:-}"
[ -n "$KEY_FILE" ] && [ -f "$KEY_FILE" ] || die 5 "key file missing"
CR="$(printf '\r')"
SP=' '
TAB="$(printf '\t')"
DQ='"'
SQ="'"
KEY=""
LINE=""
{
  while IFS= read -r LINE || [ -n "$LINE" ]; do
    LINE="${LINE%"$CR"}"
    while :; do case "$LINE" in "$SP"*|"$TAB"*) LINE="${LINE#?}" ;; *) break ;; esac; done
    case "$LINE" in
      'export 'OPENROUTER_API_KEY=*) LINE="${LINE#export }" ;;
      OPENROUTER_API_KEY=*) ;;
      *) continue ;;
    esac
    KEY="${LINE#OPENROUTER_API_KEY=}"
  done <"$KEY_FILE"
} 2>/dev/null
# Blanks at the end of the line are not part of the key; a quoted value loses its quotes.
while :; do case "$KEY" in "$SP"|"$TAB"|*"$SP"|*"$TAB") KEY="${KEY%?}" ;; *) break ;; esac; done
case "$KEY" in
  "$DQ"*"$DQ") KEY="${KEY#"$DQ"}"; KEY="${KEY%"$DQ"}" ;;
  "$SQ"*"$SQ") KEY="${KEY#"$SQ"}"; KEY="${KEY%"$SQ"}" ;;
esac
# A key is a run of printable ASCII signs without a blank (the range from ! to ~); a leftover quote is refused.
case "$KEY" in ''|"$DQ"*|*"$DQ"|"$SQ"*|*"$SQ"|*[!!!-~]*) die 5 "key file holds no usable key value" ;; esac

# ---------------------------------------------------------------- the one request: 10 s limit

# book <http> <cost> <latency_ms>: appends one row and fails closed unless its own id landed.
book() {
  HEX="$(od -An -N8 -tx1 /dev/urandom 2>/dev/null)" || HEX=""
  RID=""
  for B in $HEX; do RID="$RID$B"; done
  [ "${#RID}" = 16 ] || RID="$(date +%s)-$$"
  printf '%s\n' "{\"ts\":\"$TS\",\"http\":$1,\"cost\":$2,\"latency_ms\":$3,\"id\":\"$RID\"}" >>"$LEDGER" 2>/dev/null \
    || die 11 "ledger booking failed -- the spend-ledger row did not land (fail closed)"
  jq -e -s --arg id "$RID" 'map(select(type == "object" and .id == $id)) | length == 1' "$LEDGER" >/dev/null 2>&1 \
    || die 11 "ledger booking failed -- the spend-ledger row did not land (fail closed)"
}

TS="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
CRC=0
# The 10 s count from the start of the program: the time its earlier steps took is taken off the request limit (2 s at least).
NOW_SECONDS="$(date +%s 2>/dev/null)" || NOW_SECONDS="$START_SECONDS"
LIMIT=$((REQUEST_SECONDS - (NOW_SECONDS - START_SECONDS)))
[ "$LIMIT" -ge 2 ] || LIMIT=2
[ "$LIMIT" -le "$REQUEST_SECONDS" ] || LIMIT="$REQUEST_SECONDS"
# -q first: no curlrc. The key goes to curl on stdin (-H @-), so it is on no command line.
META="$(printf 'Authorization: Bearer %s\n' "$KEY" | curl -q -sS -m "$LIMIT" --noproxy '*' -o "$OUT" \
  -w '%{http_code} %{time_total}' -X POST -H @- -H 'Content-Type: application/json' \
  --data-binary "@$PAYLOAD" "$ENDPOINT" 2>/dev/null)" || CRC=$?
if [ "$CRC" -ne 0 ]; then
  # No byte left the machine on a resolve or connect failure (6, 7); a later failure is charged the worst case.
  case "$CRC" in
    6|7) ;;
    *) book 0 "$WORST_CASE_COST" 0 ;;
  esac
  die 9 "curl failure rc=$CRC"
fi

# ---------------------------------------------------------------- booking (11), then the answer (10, 0)

HTTP="${META%% *}"
SECS="${META#* }"
# curl can end 0 with a code that is not 100 to 599 (000): the request may have left, so it is booked as a transport failure.
case "$HTTP" in
  [1-9][0-9][0-9]) ;;
  *) book 0 "$WORST_CASE_COST" 0; die 9 "curl gave no HTTP code" ;;
esac
# Only a JSON number of 0 or more is booked as this call's cost; anything else books the worst case.
COST="$(jq -r '.usage.cost | if (type == "number") and (. >= 0) then tostring else empty end' "$OUT" 2>/dev/null)" || COST=""
[ -n "$COST" ] || COST="$WORST_CASE_COST"
LAT="$(jq -n -r --arg s "$SECS" '(($s | tonumber? // 0) * 1000 | floor)' 2>/dev/null)" || LAT=""
case "$LAT" in ''|*[!0-9]*) LAT=0 ;; esac
book "$HTTP" "$COST" "$LAT"
[ "$HTTP" = "200" ] || die 10 "HTTP $HTTP"
exit 0
