#!/bin/sh
# providers/jev/send.sh -- the bridlework-owned send program of the Jev arm of `harness friction suggest`.
# One start runs one curl on one url (the endpoint may hold none of [ ] { }, so curl expands no glob), after these
# checks in this order: arguments, spend cap, ledger probe, payload, privacy scan of the body, key.
# Outside tools, found on PATH: curl, jq, date, od, wc.
# The scan also runs the program named by --privacy-harness. The request needs a curl that reads headers from
# stdin (7.55 or later).
#
# Usage, one line per flag:
#   --payload <file>           the request body: a regular file (or a link to one) of 1 to 200000 bytes; the file
#                              scanned is the file sent, also when its relative name is -
#   --surface <prose|file>     the surface name the engine sends: prose or file, else exit 6; it changes nothing else
#   --spend-ledger <file>      the jsonl ledger of the booked calls: a regular file or a link to one, made when
#                              missing; exit 8 when it cannot be made or read, is a dangling link or another kind
#                              of file, or holds a line that is not one JSON object with a cost of 0 or more
#   --out <file>               where the answer body is written when the server answers, whatever the HTTP status;
#                              a path <folder>/<name>: the folder exists and does not resolve to /, the name is not
#                              empty and is not a folder; not the program itself and not the file (or a link to it)
#                              of --spend-ledger, --payload, the key file, --privacy-list or --privacy-harness
#                              (else exit 6)
#   --endpoint <url>           loopback only: http://127.0.0.1:<port>[/<path>] or http://localhost:<port>[/<path>]
#                              with a port of 1 to 5 digits, not all zeros, and no [ ] { } in the url (else exit 6)
#   --privacy-harness <file>   absolute path of the program that runs `privacy scan --text` (the engine binary)
#   --privacy-list <file>      absolute path of the privacy list that scan reads
#   --cap-usd <number>         a ledger whose costs add to more than this refuses; at most 0.50 (default 0.10);
#                              costs and cap are rounded to 1e-12 USD and added as whole numbers
#   --cap-calls <n>            a ledger with n rows or more refuses; n is 1 or more (default 200)
# Without --endpoint the built-in default endpoint (DEFAULT_ENDPOINT below) is used.
# The key comes from the file named by OPENROUTER_KEY_FILE: the last line `OPENROUTER_API_KEY=<value>` (a leading
# `export ` and one pair of quotes around the value are allowed), read as text. It goes to the request in the
# Authorization header, through stdin of curl, and is written to no command line, no stderr line and no ledger row.
# Exit codes: 0 answer written (HTTP 200, row booked) | 5 key problem | 6 bad arguments, payload or tool
#             | 7 scan refused or could not run | 8 spend cap reached, or ledger unusable for counting
#             | 9 transport (curl failed, no HTTP code 100-599, cost over 9007.199254740991 USD) | 10 non-200 HTTP
#             | 11 ledger row did not land | 12 ledger not writable (before any request)
set -u
# The sign ranges of the case patterns below are byte ranges whatever LANG the engine passes.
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

# self_file <name>: the regular file of that name in the current folder that can be read, else the first regular file
# of that name in the folders of PATH (an empty entry is the current folder) that can be read, else nothing. It runs
# in a command substitution: it changes IFS and the glob switch of its shell.
self_file() {
  IFS=:
  set -f
  for DIR in . ${PATH:-}; do
    [ -f "${DIR:-.}/$1" ] && [ -r "${DIR:-.}/$1" ] || continue
    printf '%s\n' "${DIR:-.}/$1"
    return 0
  done
  return 1
}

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
# The cap flags are checked before the ledger is read: a number form, calls of 1 or more, USD up to the ceiling.
jq -e -n --arg usd "$CAP_USD" --arg calls "$CAP_CALLS" --argjson ceiling "$HARD_CEILING_USD" \
  '($usd | test("^[0-9]+(\\.[0-9]+)?$")) and ($calls | test("^[0-9]+$")) and (($calls | tonumber) >= 1) and (($usd | tonumber) <= $ceiling)' \
  >/dev/null 2>&1 || die 6 "--cap-usd must be a number up to $HARD_CEILING_USD and --cap-calls a positive whole number"

[ -n "$PAYLOAD" ] && [ -n "$LEDGER" ] && [ -n "$OUT" ] || die 6 "--payload, --spend-ledger and --out are required"
case "$SURFACE" in prose|file) ;; *) die 6 "--surface must be prose or file" ;; esac
# The folder is the text before the last /, or the whole value when it holds no /; a folder of / signs only, an empty
# name (the value ends in /) and a name that is a folder are refused.
BAD_OUT="--out must name a file in a folder that exists"
[ -d "${OUT%/*}" ] || die 6 "$BAD_OUT"
case "${OUT%/*}" in *[!/]*) ;; *) die 6 "$BAD_OUT" ;; esac
case "$OUT" in */) die 6 "$BAD_OUT" ;; esac
[ ! -d "$OUT" ] || die 6 "$BAD_OUT"
# The folder must not resolve to / (a link to / or a path such as /./name).
OUT_DIR="$(cd -- "${OUT%/*}" 2>/dev/null && pwd -P)" || OUT_DIR=""
[ -n "$OUT_DIR" ] && [ "$OUT_DIR" != "/" ] || die 6 "$BAD_OUT"
# curl writes --out with a truncating open: the same file (or a link or hard link to it) as this program, the program
# of --privacy-harness, the ledger, the payload, the key file or the privacy list would lose its content.
# This program as the shell runs it: a $0 without a / stands for the regular file of that name in the current folder
# that can be read, else the first one on PATH that can be read (the start `sh send.sh` from another folder under the
# sh and the bash of macOS, which run the first file of that name on PATH that they can read, with or without the
# program bits).
SELF="$0"
case "$SELF" in
  */*) ;;
  *) SELF="$(self_file "$SELF")" || SELF="$0" ;;
esac
for INPUT in "$SELF" "$PRIVACY_HARNESS" "$LEDGER" "$PAYLOAD" "${OPENROUTER_KEY_FILE:-}" "$PRIVACY_LIST"; do
  [ -n "$INPUT" ] || continue
  [ ! "$OUT" -ef "$INPUT" ] || die 6 "--out names the same file as this program, the privacy harness, the ledger, the payload, the key file or the privacy list"
done

if [ -z "$ENDPOINT" ]; then
  ENDPOINT="$DEFAULT_ENDPOINT"
else
  # A loopback address with a port of 1 to 5 digits, no user part or other host name after it, and no glob sign.
  BAD_ENDPOINT="--endpoint must be a loopback http url with a port"
  case "$ENDPOINT" in *"["*|*"]"*|*"{"*|*"}"*) die 6 "$BAD_ENDPOINT" ;; esac
  case "$ENDPOINT" in
    http://127.0.0.1:*) REST="${ENDPOINT#http://127.0.0.1:}" ;;
    http://localhost:*) REST="${ENDPOINT#http://localhost:}" ;;
    *) die 6 "$BAD_ENDPOINT" ;;
  esac
  PORT="${REST%%/*}"
  case "$PORT" in ''|*[!0-9]*) die 6 "$BAD_ENDPOINT" ;; esac
  { [ "${#PORT}" -le 5 ] && [ "$PORT" -gt 0 ]; } || die 6 "$BAD_ENDPOINT"
fi

# ---------------------------------------------------------------- spend cap (8), ledger probe (12)

# No special builtin (`:`, `exec`, `.` ...) carries a redirection in this file: a failed one ends a POSIX shell such
# as dash. A ledger that exists must be a regular file: a link to one counts, a link to the null device is refused
# (it would read empty for good). A dangling link is refused, so that the link's target is not made.
if [ -e "$LEDGER" ]; then
  [ -f "$LEDGER" ] || die 8 "spend ledger is not a regular file (fail closed)"
elif [ -L "$LEDGER" ]; then
  die 8 "spend ledger is a link to nothing (fail closed)"
else
  { printf '' >"$LEDGER"; } 2>/dev/null || die 8 "spend ledger cannot be made or written (fail closed)"
fi
# A ledger row is one JSON object whose cost is a number of 0 or more. Any other line, a missing cost too, is a
# refusal: a row that cannot be counted is not counted as 0.
CAP="$(jq -R -r -s --argjson calls "$CAP_CALLS" --argjson usd "$CAP_USD" '
  def units: . * 1000000000000 | round;
  def spent: map(.cost | units) | add // 0;
  def shown: spent / 1000000000000;
  (if . == "" then [] else split("\n") | if .[-1] == "" then .[:-1] else . end | map(try fromjson catch null) end) as $rows
  | if any($rows[]; type != "object" or (.cost | type) != "number" or .cost < 0) then "bad-line"
    elif ($rows | length) >= $calls then "reached calls=\($rows | length) total_usd=\($rows | shown)"
    elif ($rows | spent) > ($usd | units) then "reached calls=\($rows | length) total_usd=\($rows | shown)"
    else "ok" end' "$LEDGER" 2>/dev/null)" || CAP=""
[ -n "$CAP" ] || die 8 "spend ledger unreadable (fail closed)"
case "$CAP" in
  ok) ;;
  bad-line) die 8 "spend ledger holds a line that is not one JSON object with a cost of 0 or more (fail closed)" ;;
  reached\ *) die 8 "SPEND-CAP $CAP -- refusing before scan and network" ;;
  *) die 8 "spend ledger unreadable (fail closed)" ;;
esac
# A zero-byte append opens the ledger for append with no byte change: a ledger that refuses it ends the run here.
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
# The scan runs without HARNESS_PRIVACY_LIST_SECRET and HARNESS_PRIVACY_OLD_LIST, and with HARNESS_PRIVACY_LIST
# set to the flag: the flag is the one list source of this scan.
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
# Blanks at the end of the value are cut; a value inside a pair of the same quote loses the pair.
while :; do case "$KEY" in "$SP"|"$TAB"|*"$SP"|*"$TAB") KEY="${KEY%?}" ;; *) break ;; esac; done
case "$KEY" in
  "$DQ"*"$DQ") KEY="${KEY#"$DQ"}"; KEY="${KEY%"$DQ"}" ;;
  "$SQ"*"$SQ") KEY="${KEY#"$SQ"}"; KEY="${KEY%"$SQ"}" ;;
esac
# A key is a run of printable ASCII signs without a blank (the range from ! to ~) and without a quote sign; a
# value that is empty, or holds a blank or a quote sign after the cuts above, is refused.
case "$KEY" in ''|*"$DQ"*|*"$SQ"*|*[!!!-~]*) die 5 "key file holds no usable key value" ;; esac

# ---------------------------------------------------------------- the one request

# book <http> <cost> <latency_ms>: appends one row, and ends the run with 11 unless a row with its own id is
# then found once in the ledger.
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
# The request limit is 10 s less the change in the clock's whole-second count since the start, but not under 2 s
# and not over 10 s.
NOW_SECONDS="$(date +%s 2>/dev/null)" || NOW_SECONDS="$START_SECONDS"
LIMIT=$((REQUEST_SECONDS - (NOW_SECONDS - START_SECONDS)))
[ "$LIMIT" -ge 2 ] || LIMIT=2
[ "$LIMIT" -le "$REQUEST_SECONDS" ] || LIMIT="$REQUEST_SECONDS"
# -q first: curl reads no curlrc. -g: no url glob. --noproxy '*': no proxy of the environment is used. The key goes
# to curl on stdin (-H @-), so it is on no command line.
# A relative payload path gets ./ in front: a file named - is read as that file, not as stdin.
case "$PAYLOAD" in /*) BODY_FILE="$PAYLOAD" ;; *) BODY_FILE="./$PAYLOAD" ;; esac
META="$(printf 'Authorization: Bearer %s\n' "$KEY" | curl -q -g -sS -m "$LIMIT" --noproxy '*' -o "$OUT" \
  -w '%{http_code} %{time_total}' -X POST -H @- -H 'Content-Type: application/json' \
  --data-binary "@$BODY_FILE" "$ENDPOINT" 2>/dev/null)" || CRC=$?
if [ "$CRC" -ne 0 ]; then
  # A curl that ended 6 (resolve) or 7 (connect) sent no request: nothing is booked. Another failure books the worst case.
  case "$CRC" in
    6|7) ;;
    *) book 0 "$WORST_CASE_COST" 0 ;;
  esac
  die 9 "curl failure rc=$CRC"
fi

# ---------------------------------------------------------------- booking (11), then the answer (10, 0)

HTTP="${META%% *}"
SECS="${META#* }"
# curl can end 0 with a code that is not 100 to 599 (000): the request may have left, so a worst case row is booked
# with http 0 and the run ends 9.
case "$HTTP" in
  [1-5][0-9][0-9]) ;;
  *) book 0 "$WORST_CASE_COST" 0; die 9 "curl gave no HTTP code" ;;
esac
# The booked cost is the usage.cost of an answer that is exactly one JSON value, when that cost is a number of 0 or
# more, whatever its written form (an exponent too): the digits jq prints for it, in whole 1e-12 USD and rounded up
# from them; a print of 0 with a negative exponent and no minus sign (how jq prints a cost below its smallest
# exponent) is a cost below one unit. So a cost below one unit books one unit, 9007.19 books 9007.19 and -0 books 0.
# Any other answer books the worst case. A cost over 9007.199254740991 USD (2^53-1 units, the most the program
# holds) is booked as 9007.199254740991, and the run then ends 9.
COST="$(jq -r -s '
  def top: 9007199254740991;
  def digits: tostring | ("000000000000" + .)[-12:] | sub("0+$"; "");
  def text: (. / 1000000000000 | floor) as $i | (. % 1000000000000 | digits) as $d
    | if $d == "" then ($i | tostring) else "\($i).\($d)" end;
  # The units of the number text .: its digits as one number, times 10 to the power of the exponent less the
  # fraction digits plus 12, rounded up. A zero with a minus sign or without a negative exponent is 0, another zero
  # is one unit; a minus sign with a digit is "negative"; over top is "big".
  def units:
    tostring | capture("^(?<sign>-?)(?<whole>[0-9]+)(\\.(?<frac>[0-9]+))?(?:[eE](?<exp>[+-]?[0-9]+))?$") as $m
    | ($m.whole + ($m.frac // "")) as $a
    | ($a | sub("^0+"; "")) as $d
    | (($m.exp // "0") | sub("^\\+"; "") | tonumber) as $e
    | ($e - (($m.frac // "") | length) + 12) as $q
    | if $d == "" then (if $m.sign == "-" or $e >= 0 then 0 else 1 end)
      elif $m.sign == "-" then "negative"
      elif $q >= 0 then
        if ($d | length) + $q > 16 then "big"
        else ($d + ("0" * $q)) | tonumber | if . > top then "big" else . end end
      else
        (-$q) as $k | ($d | length) as $n
        | if $n > $k then
            ($d[:$n - $k] | tonumber) as $h
            | ($h + (if $d[$n - $k:] | test("[1-9]") then 1 else 0 end)) as $u
            | if ($d[:$n - $k] | length) > 16 or $u > top then "big" else $u end
          else 1 end
      end;
  if length == 1 then
    (.[0].usage.cost | if type == "number" then
       units | if . == "negative" then empty elif type == "number" then text else . end
     else empty end)
  else empty end' "$OUT" 2>/dev/null)" || COST=""
BIG=0
[ "$COST" != big ] || { COST="9007.199254740991"; BIG=1; }
[ -n "$COST" ] || COST="$WORST_CASE_COST"
LAT="$(jq -n -r --arg s "$SECS" '(($s | tonumber? // 0) * 1000 | floor)' 2>/dev/null)" || LAT=""
case "$LAT" in ''|*[!0-9]*) LAT=0 ;; esac
book "$HTTP" "$COST" "$LAT"
[ "$BIG" = 0 ] || die 9 "the answer's cost is over 9007.199254740991 USD; booked 9007.199254740991"
[ "$HTTP" = "200" ] || die 10 "HTTP $HTTP"
exit 0
