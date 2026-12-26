#!/bin/bash
# setup-check-test.sh (ticket setup-check): plugins/claude/setup-check.py against stub commands.
# Usage: bash core/rust/harness/tests/fixtures/setup_check/setup-check-test.sh
# Stubs of getconf, sysctl, ps and lsof come first on PATH, so the test runs on macOS and Linux; HOME and TMPDIR
# lie under one mktemp folder. The last four arms run the example list: one with the stubs, three with the real
# PATH, judged on counts of the summary line, not on OVER (no example line calls ps). The
# numbers are made up. One PASS: or FAIL: <arm>
# (rc=<n>) line per arm; the last line is setup-check-test: PASS=<n> FAIL=<n>; exit 0 only with FAIL=0.
set -u
R=$(cd "$(dirname "$0")/../../../../../../" && pwd) || exit 2
P=$R/plugins/claude/setup-check.py
T=$(mktemp -d) || exit 2
trap 'rm -rf "$T"' EXIT
export HOME=$T/home TMPDIR=$T/tmp SC_FIX=$T/fix
mkdir -p "$HOME/.bridlework" "$TMPDIR" "$T/bin" "$T/fix" "$T/dir" "$T/jobs" "$T/jobs-u" "$HOME/hdir" || exit 2
REAL_PATH=$PATH
export PATH=$T/bin:$PATH
PY=python3 pass=0 fail=0 rc=0 o= e= N=$'\n'

# stub <name> <body>: a program first on PATH; each notes a start without LC_ALL=C.
stub() {
  printf '%s\n' '#!/bin/sh' '[ "$LC_ALL" = C ] || echo "$0" >>"$SC_FIX/bad-lc"' "$2" >"$T/bin/$1"
  chmod 755 "$T/bin/$1"
}
stub getconf '[ "$#" = 1 ] || exit 3
[ "$1" = two ] && exit 2
[ "$1" = sig ] && kill -TERM "$$"
exit 0'
stub sysctl 'case "$*" in
"-n int") echo 4096 ;; "-n neg") echo -1 ;;
"-n swap") echo "total = 8192.00M  used = 4096.50M  free = 4095.50M" ;;
"-n frac") echo 4096.5 ;;
"-n nothing") exit 0 ;; "-n sig") kill -TERM "$$" ;;
"-n three") printf "2400\t-1\t9\n" ;; "-n neg3") echo "-1 0 5" ;; "-n lines") printf "1\n2\n" ;; "-n mixed") printf "1 x\n" ;; "-n used2") echo "used = 5 used = 6" ;;
*) exit 1 ;;
esac'
stub ps '[ "$*" = "-axwwo pid=,rss=,comm=" ] || exit 3
eval "${PSX-}"; printf "\377 1\n\n9 - dashy\n8 77\n7 - othery\n"; printf "%s\n" " 101 3000 /usr/bin/python3" " 303 4000 /opt/py thon/python3" " 202 3072 python3.9" " 404 1024 xpython3" " 505 1536 python3x" " 999 1 hangy" " 707 1 nofdy" " 777 1 sigy" " 708 1 fdnoy" " 555 1 errp" " 444 1 emptyp" " 666 2048 /o/my prog"'
stub lsof '[ "$1$2" = -nP-p ] || exit 3
case "$3" in
101) printf "COMMAND PID FD\na\nb\nc\n" ;;
303) printf "COMMAND PID FD\na\nb\n" ;;
999) exec sleep 30 ;;
707) printf "COMMAND PID FD\na NOFD x\nb c d mem NOFD\n" ;;
708) printf "COMMAND PID FD\na b c NOFD\n" ;;
777) kill -TERM "$$" ;;
555) exit 1 ;;
*) exit 0 ;;
esac'
ln -s "$(command -v sed)" "$(command -v cat)" "$T/bin/"

# ago <file> <seconds>: the change time of the file, this many seconds back (a negative count is ahead)
ago() { python3 -c 'import os, sys, time; os.utime(sys.argv[1], (time.time() - float(sys.argv[2]),) * 2)' "$1" "$2"; }
# plist <folder> <name> <inside of the dict>: a job file
plist() { printf '<plist version="1.0"><dict>%s</dict></plist>' "$3" >"$T/$1/$2.plist"; }
: >"$T/dir/b"; : >"$T/dir/c"; : >"$T/dir/.hidden"; : >"$HOME/hdir/one"; : >"$HOME/hdir/two"
: >"$T/f"; ago "$T/f" 300; : >"$T/ahead"
plist jobs a '<key>Label</key><string>listed2</string>'; plist jobs c '<key>Label</key><string>listed</string>'
plist jobs e "<key>Label</key><string>lab${N}listed</string>"
plist jobs h '<key>X</key><string>1</string>'
plist jobs i '<key>Label</key><integer>5</integer>'
# A blank at the edge of a listed id, or another letter case, keeps the job unlisted.
plist jobs j "<key>Label</key><string> listed</string>"; plist jobs k '<key>Label</key><string>LISTED</string>'
E=$'\xc3\xa9'; plist jobs-u u "<key>Label</key><string>lab-$E</string>"; mkfifo "$T/jobs-u/p.plist"; plist jobs-u v '<key>Label</key><string> </string>'
printf 'not a plist' >"$T/jobs/b.plist"; printf 'x' >"$T/jobs/d.txt"
ln -s "$T/nothing" "$T/jobs/g.plist"

# S <ok> <rows> <over> <unknown> <unmeasured>: the last line of a run, its list hash and its time masked
S() { echo "SETUP-CHECK ok=$1 rows=$2 over=$3 unknown=$4 unmeasured=$5 list=H at=T"; }
mask() { sed -E 's/ list=[0-9a-f]{8} at=[0-9]{4}(-[0-9]{2}){2}T[0-9]{2}(:[0-9]{2}){2}Z$/ list=H at=T/'; }
# judge <arm> <rc> <stdout> <stderr>: the last run against what was wanted
judge() {
  if [ "$rc" = "$2" ] && [ "$o" = "$3" ] && [ "$e" = "$4" ]; then pass=$((pass + 1)); echo "PASS: $1 (rc=$rc)"
  else fail=$((fail + 1)); echo "FAIL: $1 (rc=$rc): want rc=$2 stdout=[$3] stderr=[$4]: got stdout=[$o] stderr=[$e]"; fi
}
# go <arm> <rc> <stdout> <stderr> <args>: the program started with these arguments
go() { $PY "$P" "${@:5}" >"$T/out" 2>"$T/err"; rc=$?; o=$(mask <"$T/out"); e=$(cat "$T/err"); judge "$1" "$2" "$3" "$4"; }
# ok <arm> <list> <rc> <stdout> <stderr>: the list, written with printf escapes to a file
ok() { printf '%b' "$2" >"$T/list.tsv"; go "$1" "$3" "$4" "$5" "$T/list.tsv"; }
# no <arm> <list> <reason>: the list is refused; unk <id> <probe> <arg> <error>: its one row is UNKNOWN
no() { ok "$1" "$2" 2 "" "setup-check: refused: $3"; }
unk() { ok "$1" "$1\t$2\t$3\tmax\t1\tnow\tw\n" 1 "UNKNOWN $1: $4; tell=now${N}$(S 0 1 0 1 0)" ""; }
# four <id> <probe> <arg> <value> [<names>]: the row at its limit and one step past it, on both sides
four() {
  ok "$1-at-max" "$1\t$2\t$3\tmax\t$4\tnow\tw\n" 0 "$(S 1 1 0 0 0)" ""
  ok "$1-over-max" "$1\t$2\t$3\tmax\t$(($4 - 1))\tnow\tw\n" 1 "OVER $1: $4${5-}, limit max $(($4 - 1)); tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""
  ok "$1-at-min" "$1\t$2\t$3\tmin\t$4\tnow\tw\n" 0 "$(S 1 1 0 0 0)" ""
  ok "$1-under-min" "$1\t$2\t$3\tmin\t$(($4 + 1))\tnow\tw\n" 1 "OVER $1: $4${5-}, limit min $(($4 + 1)); tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""
}

four ge getconf_exit two 2
four sy sysctl int 4096
four sw swap_used_mb swap 4096
four pr proc_rss_mb python3 6
four pf proc_open_files python3 5
four de dir_entries "$T/dir" 3
four fa file_age_min "$T/f" 5
mkdir "$T/py" && export PYTHONPATH=$T/py free=7  # statvfs: the path must be there, the free space is made up
printf '%s\n' 'import os, types' 'real = os.statvfs' 'os.statvfs = lambda p: real(p) and types.SimpleNamespace(f_bavail=2097151, f_frsize=4096)' >"$T/py/sitecustomize.py"
four df disk_free_gb "$T" "$free"
Q="listed\tnone\t-\t-\t-\t-\twatched by hand\nb.plist\tnone\t-\t-\t-\t-\twatched by hand\ng.plist\tnone\t-\t-\t-\t-\twatched by hand\n"
M="(listed2, lab?listed, h.plist, i.plist,  listed, LISTED)"  # two blanks before listed: the join, then the one of its Label
ok lu-at-max "lu\tlaunchd_unlisted\t$T/jobs\tmax\t6\tnow\tw\n$Q" 0 "$(S 1 4 0 0 3)" ""
ok lu-over-max "lu\tlaunchd_unlisted\t$T/jobs\tmax\t5\tnow\tw\n$Q" 1 "OVER lu: 6 $M, limit max 5; tell=now; why this limit: w${N}$(S 0 4 1 0 3)" ""
ok lu-at-min "lu\tlaunchd_unlisted\t$T/jobs\tmin\t6\tnow\tw\n$Q" 0 "$(S 1 4 0 0 3)" ""
ok lu-under-min "lu\tlaunchd_unlisted\t$T/jobs\tmin\t7\tnow\tw\n$Q" 1 "OVER lu: 6 $M, limit min 7; tell=now; why this limit: w${N}$(S 0 4 1 0 3)" ""
ok order-none-log "# c\n\n \t\nzeta_9\tsysctl\tint\tmax\t1\tlog\twhy one\nAlpha\tnone\t-\t-\t-\t-\twatched\nbeta\tgetconf_exit\ttwo\tmin\t3\tnow\twhy two\n" 1 "OVER zeta_9: 4096, limit max 1; tell=log; why this limit: why one${N}OVER beta: 2, limit min 3; tell=now; why this limit: why two${N}$(S 0 3 2 0 1)" ""
ok tilde "td\tdir_entries\t~/hdir\tmax\t1\tnow\tw\n" 1 "OVER td: 2, limit max 1; tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""
ok variable "vp\tdir_entries\t\$HOME/hdir\tmax\t1\tnow\tw\n" 1 "OVER vp: 2, limit max 1; tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""; ok below-zero "ng\tsysctl\tneg\tmin\t0\tnow\tw\n" 1 "OVER ng: -1, limit min 0; tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""
PY="env PYTHONIOENCODING=ascii python3"
ok letter-the-stream-cannot-hold "ul\tlaunchd_unlisted\t$T/jobs-u\tmax\t0\tnow\tw\n" 1 "OVER ul: 3 (p.plist, lab-&#233;, v.plist), limit max 0; tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""
PY=python3
ago "$T/ahead" -45; ok ahead-45s "ft\tfile_age_min\t$T/ahead\tmin\t1\tnow\tw\n" 1 "OVER ft: 0, limit min 1; tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""
printf 'a\tgetconf_exit\tx\tmax\t123456789\tnow\tw\n' >"$T/list.tsv"
H8=$(python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest()[:8])' "$T/list.tsv")
go list-hash-is-8-hex 0 "SETUP-CHECK ok=1 rows=1 over=0 unknown=0 unmeasured=0 list=H at=T" "" "$T/list.tsv"
o="list=$H8 is not in the last line"; rc=0; e=; grep -q "list=$H8 at=" "$T/out" && o=
judge list-hash-is-the-first-8-hex-of-the-sha256 0 "" ""
o="the last line has no line end"; rc=0; e=; [ "$(tail -c 1 "$T/out" | wc -l)" -ge 1 ] && o=
judge final-line-end 0 "" ""
go default-list-missing 2 "" "setup-check: refused: list file is missing or cannot be reached"
cp "$T/list.tsv" "$HOME/.bridlework/setups.tsv"
go default-list 0 "$(S 1 1 0 0 0)" ""

# With only the stub folder on PATH: its getconf moved away is missing, a copy without the x bit cannot be started.
PY=$(command -v python3); mv "$T/bin/getconf" "$T/gotconf"; PATH=$T/bin
unk gf getconf_exit two "getconf is not on PATH"; /bin/cp "$T/gotconf" "$T/bin/getconf"; /bin/chmod 644 "$T/bin/getconf"; unk gx getconf_exit two "getconf cannot be started"; /bin/chmod 755 "$T/bin/getconf"
PATH=$T/bin:$REAL_PATH PY=python3; mv "$T/gotconf" "$T/bin/getconf"
unk sy sysctl nope "sysctl ended 1"
unk sn sysctl nothing "sysctl printed no whole number"
unk sf sysctl frac "sysctl printed no whole number"
unk sw swap_used_mb int "sysctl printed no used number"
unk gs getconf_exit sig "getconf ended by signal 15"; unk ss sysctl sig "sysctl ended by signal 15"
export PSX="exit 1"; unk px proc_rss_mb python3 "ps ended 1"; PSX="exit 0"; unk pz proc_rss_mb python3 "no process named python3"
PSX='kill -TERM "$$"'; unk pk proc_rss_mb python3 "ps ended by signal 15"; PSX='printf " 606 - python3\n"'; unk rss-bad-cell-beside-good proc_rss_mb python3 "ps printed no whole memory in the line that starts with 606"; unset PSX
unk pr proc_rss_mb nobody "no process named nobody"; unk pf proc_open_files nobody "no process named nobody"
unk rss-bad-cell proc_rss_mb dashy "ps printed no whole memory in the line that starts with 9"; unk open-bad-cell proc_open_files dashy "ps printed no whole memory in the line that starts with 9"; unk rss-no-cell proc_rss_mb 77 "ps printed no whole memory in the line that starts with 8"; unk open-no-cell proc_open_files 77 "ps printed no whole memory in the line that starts with 8"
unk pe proc_open_files errp "lsof ended 1"; ok spaced-name "sn\tproc_rss_mb\tmy prog\tmax\t1\tnow\tw\n" 1 "OVER sn: 2, limit max 1; tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""
unk pn proc_open_files emptyp "lsof printed nothing"
unk psig proc_open_files sigy "lsof ended by signal 15"
unk de dir_entries "$T/nope" "$T/nope is missing"
unk dd dir_entries "$T/f" "$T/f has a part that is no folder"
unk fa file_age_min "$T/nope" "$T/nope is missing"
unk ff file_age_min "$T" "$T is no file"; mkfifo "$T/pipe"; unk fp file_age_min "$T/pipe" "$T/pipe is no file"
ok lu-unread-named "lu\tlaunchd_unlisted\t$T/jobs\tmax\t0\tnow\tw\nlisted\tnone\t-\t-\t-\t-\tw\n" 1 "OVER lu: 8 (listed2, b.plist, lab?listed, g.plist, h.plist, i.plist,  listed, LISTED), limit max 0; tell=now; why this limit: w${N}$(S 0 2 1 0 1)" ""
ago "$T/ahead" -120; unk ft file_age_min "$T/ahead" "$T/ahead was changed over a minute ahead"
unk df disk_free_gb "$T/nope" "$T/nope is missing"
unk lu launchd_unlisted "$T/nope" "$T/nope is missing"
unk rp dir_entries rel/dir "rel/dir is not a full path"; mkdir "$T/d:x"; ok colon-path "cp\tdir_entries\t$T/d:x\tmax\t0\tnow\tw\n" 0 "$(S 1 1 0 0 0)" ""

# Three numbers of sysctl: the first counts. NOFD in another column than the fourth: the line still counts.
four sy3 sysctl three 2400; unk sw-used-twice swap_used_mb used2 "sysctl printed no used number"
unk sy-lines sysctl lines "sysctl printed no whole number"; unk sy-mixed sysctl mixed "sysctl printed no whole number"
ok first-below-zero "nz\tsysctl\tneg3\tmin\t0\tnow\tw\n" 1 "OVER nz: -1, limit min 0; tell=now; why this limit: w${N}$(S 0 1 1 0 0)" ""
four nf proc_open_files nofdy 2; unk nf-nofd proc_open_files fdnoy "lsof may not read process 708"
# mi <name> <body>: a file in the form of /proc/meminfo
mi() { printf '%b' "$2" >"$T/$1"; }
mi meminfo 'MemTotal: 8192000 kB\nSwapTotal:    8192000 kB\nSwapFree:  4096000 kB\nHello: there\n'; mi m0 'SwapTotal: 0 kB\nSwapFree: 0 kB\n'
mi mt 'SwapTotal: 1 kB\nSwapTotal: 2 kB\nSwapFree: 0 kB\n'; mi mf 'SwapTotal: 8 kB\nSwapFree: 1 kB\nSwapFree: 1 kB\n'
mi mm 'MemTotal: 9 kB\nSwapFree: 1 kB\n'; mi me ''; mi mu 'SwapTotal: 8192 MB\nSwapFree: 1 kB\n'; mi mc 'SwapTotal: 8192 kB\r\nSwapFree: 1 kB\n'
mi mfm 'SwapTotal: 1 kB\n'; unk sm-free-missing swap_used_mb "$T/mfm" "$T/mfm holds 0 SwapFree lines in kB where 1 is needed"
mi mg 'SwapTotal:8 kB\nSwapFree: 1 kB\n'; mi md 'SwapTotal: 1.5 kB\nSwapFree: 1 kB\n'
mi ms 'MySwapTotal: 8192 kB\nSwapFree: 1 kB\n'; mi mmore 'SwapTotal: 100 kB\nSwapFree: 200 kB\n'
four sm swap_used_mb "$T/meminfo" 4000
ok swap-none "sa\tswap_used_mb\t$T/m0\tmax\t0\tnow\tw\n" 0 "$(S 1 1 0 0 0)" ""
unk sm-total-twice swap_used_mb "$T/mt" "$T/mt holds 2 SwapTotal lines in kB where 1 is needed"
unk sm-free-twice swap_used_mb "$T/mf" "$T/mf holds 2 SwapFree lines in kB where 1 is needed"
unk sm-total-missing swap_used_mb "$T/mm" "$T/mm holds 0 SwapTotal lines in kB where 1 is needed"
unk sm-empty swap_used_mb "$T/me" "$T/me holds 0 SwapTotal lines in kB where 1 is needed"
unk sm-unit swap_used_mb "$T/mu" "$T/mu holds 0 SwapTotal lines in kB where 1 is needed"
unk sm-no-blank swap_used_mb "$T/mg" "$T/mg holds 0 SwapTotal lines in kB where 1 is needed"
unk sm-dot swap_used_mb "$T/md" "$T/md holds 0 SwapTotal lines in kB where 1 is needed"
unk sm-cr swap_used_mb "$T/mc" "$T/mc holds 0 SwapTotal lines in kB where 1 is needed"
unk sm-ends-like swap_used_mb "$T/ms" "$T/ms holds 0 SwapTotal lines in kB where 1 is needed"
unk sm-free-over-total swap_used_mb "$T/mmore" "$T/mmore holds more SwapFree than SwapTotal"
unk sm-missing swap_used_mb "$T/nope" "$T/nope is missing"
ln -s "$T/nope" "$T/mdead"; unk sm-dead-link swap_used_mb "$T/mdead" "$T/mdead is missing"
unk sm-folder swap_used_mb "$T" "$T is a folder"; unk sm-pipe swap_used_mb "$T/pipe" "$T/pipe is no file"
printf 'SwapTotal: 1 kB\nSwapFree: 0 kB\n' >"$T/mlocked"; chmod 000 "$T/mlocked"
[ "$(id -u)" = 0 ] || unk sm-unreadable swap_used_mb "$T/mlocked" "$T/mlocked cannot be read"
# The unit files: z.service and t@.service are listed, c.service is a dead link.
mkdir "$HOME/units" "$T/units"; for n in a.service b.timer d.conf "t@.service" z.service; do : >"$HOME/units/$n"; done
: >"$T/units/x.service"; ln -s "$T/nothing" "$HOME/units/c.service"
U="z.service\tnone\t-\t-\t-\t-\twatched by hand\nt@.service\tnone\t-\t-\t-\t-\twatched by hand\n"; SU="su\tsystemd_unlisted\t~/units"
M=" (a.service, b.timer, c.service)"
ok su-at-max "$SU\tmax\t3\tnow\tw\n$U" 0 "$(S 1 3 0 0 2)" ""
ok su-over-max "$SU\tmax\t2\tnow\tw\n$U" 1 "OVER su: 3$M, limit max 2; tell=now; why this limit: w${N}$(S 0 3 1 0 2)" ""
ok su-at-min "$SU\tmin\t3\tnow\tw\n$U" 0 "$(S 1 3 0 0 2)" ""
ok su-under-min "$SU\tmin\t4\tnow\tw\n$U" 1 "OVER su: 3$M, limit min 4; tell=now; why this limit: w${N}$(S 0 3 1 0 2)" ""
four sx systemd_unlisted "$T/units" 1 " (x.service)"; unk su-missing systemd_unlisted "$T/nope" "$T/nope is missing"

no six-cells "a\tgetconf_exit\tx\tmax\tnow\tw\n" "line 1: 6 cells where 7 are needed"
no empty-cell "a\tgetconf_exit\t\tmax\t1\tnow\tw\n" "line 1: an empty cell or a blank at its edge"
no blank-edge "a\tgetconf_exit\tx \tmax\t1\tnow\tw\n" "line 1: an empty cell or a blank at its edge"
no blank-front "a\tgetconf_exit\t x\tmax\t1\tnow\tw\n" "line 1: an empty cell or a blank at its edge"
no id-twice "# c\na\tgetconf_exit\tx\tmax\t1\tnow\tw\na\tsysctl\tint\tmax\t1\tnow\tw\n" "line 3: id a twice"
no id-char "a/b\tgetconf_exit\tx\tmax\t1\tnow\tw\n" "line 1: the id has a character outside A-Z a-z 0-9 . _ @ -"; no id-letter "a\303\251\tgetconf_exit\tx\tmax\t1\tnow\tw\n" "line 1: the id has a character outside A-Z a-z 0-9 . _ @ -"
no probe "a\tprobe\tx\tmax\t1\tnow\tw\n" "line 1: unknown probe"
no arg-dash "a\tgetconf_exit\t-x\tmax\t1\tnow\tw\n" "line 1: the arg starts with -"
no sysctl-set "a\tsysctl\tx=1\tmax\t1\tnow\tw\n" "line 1: the arg of sysctl or swap_used_mb holds = or :"; no sysctl-colon "a\tsysctl\tx:1\tmax\t1\tnow\tw\n" "line 1: the arg of sysctl or swap_used_mb holds = or :"
no swap-set "a\tswap_used_mb\tx=1\tmax\t1\tnow\tw\n" "line 1: the arg of sysctl or swap_used_mb holds = or :"; no swap-colon "a\tswap_used_mb\tx:1\tmax\t1\tnow\tw\n" "line 1: the arg of sysctl or swap_used_mb holds = or :"
no side-word "a\tgetconf_exit\tx\tlimit\t1\tnow\tw\n" "line 1: the limit word is not max or min"
no limit-text "a\tgetconf_exit\tx\tmax\tx\tnow\tw\n" "line 1: the limit is not 1 to 9 digits"; no limit-other-digit "a\tgetconf_exit\tx\tmax\t\331\241\tnow\tw\n" "line 1: the limit is not 1 to 9 digits"; no limit-minus "a\tgetconf_exit\tx\tmax\t-1\tnow\tw\n" "line 1: the limit is not 1 to 9 digits"
no limit-10-digits "a\tgetconf_exit\tx\tmax\t1234567890\tnow\tw\n" "line 1: the limit is not 1 to 9 digits"
no tell-word "a\tgetconf_exit\tx\tmax\t1\tlater\tw\n" "line 1: tell is not now or log"
no none-cells "a\tnone\tx\t-\t-\t-\tw\n" "line 1: a none line needs - in cells 3 to 6"; no none-cell-4 "a\tnone\t-\tmax\t-\t-\tw\n" "line 1: a none line needs - in cells 3 to 6"; no none-cell-5 "a\tnone\t-\t-\t1\t-\tw\n" "line 1: a none line needs - in cells 3 to 6"
no none-cell-6 "a\tnone\t-\t-\t-\tnow\tw\n" "line 1: a none line needs - in cells 3 to 6"; no eight-cells "a\tgetconf_exit\tx\tmax\t1\tnow\tw\tz\n" "line 1: 8 cells where 7 are needed"
no nothing-but-none "a\tnone\t-\t-\t-\t-\twatched\n" "the list measures nothing"; no comments-only "# c\n\n" "the list measures nothing"
no empty "" "list file is empty"
no no-final-line-end "a\tgetconf_exit\tx\tmax\t1\tnow\tw" "list file has no final line end"
no nul "a\tgetconf_exit\tx\tmax\t1\tnow\tw\000\n" "list file holds a NUL"
no cr "a\tgetconf_exit\tx\tmax\t1\tnow\tw\r\n" "list file holds a CR"
no not-utf8 "a\tgetconf_exit\tx\tmax\377\t1\tnow\tw\n" "list file is not UTF-8"
ln -s "$T/nope" "$T/dead.tsv"
go dead-link 2 "" "setup-check: refused: list file is a dead link" "$T/dead.tsv"
go folder 2 "" "setup-check: refused: list file is a folder" "$T"; mkfifo "$T/fifo.tsv"; go fifo 2 "" "setup-check: refused: list file is no file" "$T/fifo.tsv"
printf 'a\tgetconf_exit\tx\tmax\t1\tnow\tw\n' >"$T/locked.tsv"; chmod 000 "$T/locked.tsv"
mkdir "$T/nr"; chmod 000 "$T/nr"; [ "$(id -u)" = 0 ] || unk nr dir_entries "$T/nr" "$T/nr cannot be read"; chmod 700 "$T/nr"
[ "$(id -u)" = 0 ] || go unreadable 2 "" "setup-check: refused: list file cannot be read" "$T/locked.tsv"
go two-args 2 "" "setup-check: refused: one list path or none" "$T/list.tsv" "$T/list.tsv"
go empty-arg 2 "" "setup-check: refused: one list path or none" ""

# The hanging lsof sits between two findings; the copy has the cut at 3 s (red when the 30 is another number).
printf '%b' "ge\tgetconf_exit\ttwo\tmax\t1\tnow\tw\nhg\tproc_open_files\thangy\tmax\t1\tnow\tw\nsy\tsysctl\tint\tmax\t1\tnow\tw\n" >"$T/slow.tsv"
sed 's/^CUT = 30 /CUT = 3 /' "$P" >"$T/slow.py"
if cmp -s "$P" "$T/slow.py"; then o="the copy is the program: its 30 is another number"; rc=1; e=
  judge hanging-lsof-between-findings 0 "" ""; judge a-finding-is-out-before-the-next-measure 0 "" ""
else
  set -o pipefail
  $PY "$T/slow.py" "$T/slow.tsv" 2>"$T/err" | tee "$T/raw" | while IFS= read -r line; do date +%s; done >"$T/stamps"; rc=$?
  set +o pipefail
  o=$(mask <"$T/raw"); e=$(cat "$T/err")
  judge hanging-lsof-between-findings 1 "OVER ge: 2, limit max 1; tell=now; why this limit: w${N}UNKNOWN hg: lsof still ran after 3 s and was stopped; tell=now${N}OVER sy: 4096, limit max 1; tell=now; why this limit: w${N}$(S 0 3 2 1 0)" ""
  a=$(sed -n 1p "$T/stamps"); b=$(sed -n 2p "$T/stamps"); o="lines 1 and 2 came at ${a:-x} and ${b:-x}"; rc=0; e=
  [ -n "$b" ] && [ "$((b - a))" -ge 2 ] && o=
  judge a-finding-is-out-before-the-next-measure 0 "" ""
fi
o=$(cat "$SC_FIX/bad-lc" 2>/dev/null); rc=0; e=
judge the-four-commands-run-with-LC_ALL=C 0 "" ""

# The example list: copied as the default list (stubs), then without the stubs as it is, with the three
# lines of this system switched on, and with each of the eight on. Live numbers of a machine may go over a limit,
# so those three arms judge rows, unknown and unmeasured, or rows alone.
EX=$R/plugins/claude/setups.example.tsv
cp "$EX" "$HOME/.bridlework/setups.tsv"; go example-copied-as-default 0 "$(S 1 3 0 0 1)" ""
case $(uname) in Darwin) SYS=macOS ;; *) SYS=Linux ;; esac; mkdir -p "$HOME/Library/LaunchAgents"
awk -v h="# $SYS" '/^# (Both systems|macOS|Linux)$/ {on = ($0 == h); print; next} on {print substr($0, 3); next} {print}' "$EX" >"$T/ex-on.tsv"
PATH=$REAL_PATH PY=$(command -v python3)
# real <arm> <list> <counts> [<sed pick>]: the counts of the summary line, whatever is over
real() { $PY "$P" "$2" >"$T/out" 2>"$T/err"; rc=0; e=$(cat "$T/err"); o=$(sed -nE "s/^SETUP-CHECK ok=[01] ${4:-(rows=[0-9]+) over=[0-9]+ (unknown=[0-9]+) (unmeasured=[0-9]+) .*/\\1 \\2 \\3}/p" "$T/out"); judge "$1" 0 "$3" ""; }
real example-as-it-is "$EX" "rows=3 unknown=0 unmeasured=1"; real example-three-lines-on "$T/ex-on.tsv" "rows=6 unknown=0 unmeasured=1"
sed -E $'s/^# ([a-z-]+\t)/\\1/' "$EX" >"$T/ex-all.tsv"; real example-with-each-line-on "$T/ex-all.tsv" rows=11 '(rows=[0-9]+) .*/\1'
echo "setup-check-test: PASS=$pass FAIL=$fail"
[ "$fail" = 0 ]
