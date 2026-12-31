#!/bin/bash
# handover-test.sh <engine>: plugins/claude/handover.py in a made-up install and a new HOME.
# A PASS: or FAIL: line per arm; a whole run ends with handover-test: PASS=<n> FAIL=<n>; exit 0 only with FAIL=0.
set -u
R=$(cd "$(dirname "$0")/../../../../../../" && pwd) || exit 2
T=$(cd "$(mktemp -d)" && pwd -P) || exit 2
trap 'rm -rf "$T"' EXIT
export HOME="$T/f hé" GIT_CONFIG_NOSYSTEM=1
mkdir -p "$HOME/bridlework/bin" "$HOME/bridlework/plugins" || exit 2
cp "$1" "$HOME/bridlework/bin/harness" && cp -R "$R/plugins/claude" "$HOME/bridlework/plugins/claude" || exit 2
P="$HOME/bridlework/plugins/claude/handover.py" N="$HOME/bridlework-notes" pass=0 fail=0 rc=0 o=
git config --global maintenance.auto false; git config --global gc.auto 0; git config --global gc.autoDetach false

ok() { if [ "$2" = 0 ]; then pass=$((pass + 1)); echo "PASS: $1"; else fail=$((fail + 1)); printf 'FAIL: %s (rc=%s)\n%s\n' "$1" "$rc" "$o"; fi; }
ho() { o=$(python3 "$P" "$@" 2>&1 </dev/null); rc=$?; }
# want <arm> <exit code> <words the output holds>
want() { [ "$rc" = "$2" ] && [[ "$o" == *"$3"* ]]; ok "$1" $?; }

# No git name is set, commits want a signature and git ignores the pages: note needs none of that.
git config --global commit.gpgsign true; echo '*.md' >"$T/ignore"; git config --global core.excludesFile "$T/ignore"
K="AKIA""ABCDEFGHIJKLMNOP" M="someone""@""example.invalid"
ho note fact "the key is $K"; want a-key-is-refused 2 "privacy scan did not let this text through"; [ ! -e "$N" ]; ok a-refused-text-makes-nothing $?
t0=$(date -u +%Y-%m-%dT%H:%M:%SZ); GIT_DIR="$T/x" HARNESS_PRIVACY_OLD_LIST="$T/x" ho note ask "Make the greeting right"; t1=$(date -u +%Y-%m-%dT%H:%M:%SZ); want first-ask 0 "Noted ask a1."
git -C "$N" rev-parse --git-dir >/dev/null && [ -f "$N/notes.md" ]; ok the-notes-repo-is-made $?
read -r stamp _ <"$N/log.md"; [[ ! "$stamp" < "$t0" && ! "$stamp" > "$t1" ]]; ok the-time-is-from-the-clock $?
echo "my page" >"$N/notes.md"
ho note question "Which greeting, Grüße?"; want first-question 0 "Noted question q1."
ho note fact "The greeting file is a.txt"; want a-plain-fact-passes 0 "Noted fact f1."
ho note fact "The tests take a minute"; want numbers-run-on 0 "Noted fact f2."
ho note ask "Keep the text"; want each-kind-has-its-numbers 0 "Noted ask a2."
[ "$(cat "$N/notes.md")" = "my page" ]; ok what-is-there-stays $?
[ -z "$(git -C "$N" rev-list --all)" ]; ok nothing-is-committed $?
ho note answer q1 "hello"; want an-answer 0 "Noted answer q1."
ho note answer q1 "hullo"; want an-answer-closes-its-question 2 "an open question, such as q1"
ho note answer q9 "x"; want an-answer-to-no-question 2 "an open question, such as q1"
ho note question "And the file?"; want a-closed-number-is-not-used-again 0 "Noted question q2."
ho note answer f2 "x"; want an-answer-to-a-fact 2 "an open question, such as q1"
ho note open f2 "not sure yet"; want a-fact-is-left-open 0 "Noted open f2."; ho note open f2 "still not sure"; want a-second-reason-is-kept 0 "Noted open f2."
ho note open f3 "x"; want open-of-no-fact 2 "a fact, such as f1"; ho note open q2 "x"; want open-of-a-question 2 "a fact, such as f1"
ho note fact two words; want two-texts-are-refused 2 "one text"; ho note open f1; want open-with-no-reason 2 "one text"
cp "$N/log.md" "$T/log"
i=0; for s in "" "   " $'a\nb' $'a\n' $'a\rb' $'a\tb' $'a\x01' $'a\x1f' $'a\x7f' $'a\xc2\x80' $'a\xc2\x9f' $'a\xe2\x80\xa8b' $'a\xe2\x80\xa9b'; do ho note fact "$s"; i=$((i + 1)); want "text-refused-$i" 2 "one line, not blank"; done
for s in "$K" "$M"; do for k in ask question fact "answer q2" "open f1"; do
  ho note $k "it is $s"; [ "$rc" = 2 ] && [[ "$o" == *"privacy scan"* && "$o" != *"$s"* ]]; ok "scan-of-${k% *}-${s:0:4}" $?; done; done
ho note answer "$K" x; [ "$rc" = 2 ] && [[ "$o" != *"$K"* ]]; ok a-key-as-the-number-is-not-shown $?
# hidden <arm> <words the output holds> <words of a call>: the call is refused, and a key typed in it is not shown.
hidden() { local a=$1 w=$2; shift 2; ho "$@"; [ "$rc" = 2 ] && [[ "$o" == "Stopped: "*"$w"* && "$o" != *"$K"* ]]; ok "$a" $?; }
H="--help lists them."; hidden a-key-as-the-verb "$H" "$K"; hidden a-key-as-the-kind "$H" note "the key is $K"; hidden a-key-as-an-option "$H" note fact x "--key=$K"; hidden no-words "$H"; hidden help-as-the-text "$H" note fact --help
for k in ask question fact "answer q2" "open f1"; do
  hidden "blank-${k% *}" "one line, not blank" note $k " "; hidden "tab-${k% *}" "one line, not blank" note $k "$K"$'\tb'; hidden "two-texts-${k% *}" "one text, in quotes" note $k "$K" "$K"; done
ho note fact "it is in /home/""someone/x"; want a-home-path-is-refused 2 "privacy scan did not"; ho note fact $'a\xffb'; want a-text-not-utf-8 2 "Stopped:"
mv "$HOME/bridlework/bin" "$T/off"; ho note fact more; want no-engine 2 "privacy scan did not"; mv "$T/off" "$HOME/bridlework/bin"
(ulimit -f 4; python3 "$P" note fact "$(printf '%09000d' 0)" >"$T/o" 2>&1 </dev/null); rc=$? o=$(cat "$T/o"); want a-full-disk 2 "Stopped:"
mv "$N/.git" "$T/git"; echo x >"$N/.git"; ho note fact more; want git-cannot-make-the-repo 2 "git could not make the notes repo"; rm "$N/.git"; mv "$T/git" "$N/.git"
cmp -s "$T/log" "$N/log.md"; ok refused-texts-add-nothing $?
# damaged <arm> <words>: with the log as it is now, note refuses and leaves it; then the good log is put back.
damaged() { cp "$N/log.md" "$T/bad"; ho note fact "more"; want "$1" 2 "$2"; cmp -s "$T/bad" "$N/log.md"; ok "$1-is-left" $?; cp "$T/log" "$N/log.md"; }
S=2026-01-01T00:00:00Z
echo "by hand" >>"$N/log.md"; damaged a-line-by-hand "line 10 of"
echo >>"$N/log.md"; damaged an-empty-line "line 10 of"
echo "$S  fact f3 x" >>"$N/log.md"; damaged an-empty-kind "line 10 of"
printf 'x' >>"$N/log.md"; damaged no-line-end "does not end with a line end"
sed -n 3p "$T/log" >>"$N/log.md"; damaged a-number-twice "line 10 of"
echo "$S fact f4 x" >>"$N/log.md"; damaged a-number-left-out "line 10 of"
echo "$S fact q3 x" >>"$N/log.md"; damaged a-wrong-letter "line 10 of"
echo "0${S} fact f3 x" >>"$N/log.md"; damaged a-wrong-time "line 10 of"
echo "2026-1-01T00:00:00Z fact f3 x" >>"$N/log.md"; damaged a-short-time "line 10 of"
echo "$S note f3 x" >>"$N/log.md"; damaged a-wrong-kind "line 10 of"
echo "$S fact f3  " >>"$N/log.md"; damaged a-blank-text "line 10 of"
printf '%s fact f3 x\r\n' $S >>"$N/log.md"; damaged windows-line-ends "line 10 of"
printf '%s fact f3 a\tb\n' $S >>"$N/log.md"; damaged a-tab-in-the-log "line 10 of"
echo "$S answer q1 x" >>"$N/log.md"; damaged a-second-answer-in-the-log "line 10 of"
echo "$S open f9 x" >>"$N/log.md"; damaged an-open-of-no-fact-in-the-log "line 10 of"
printf '%s fact f3 x\0\n' $S >>"$N/log.md"; damaged a-zero-byte "line 10 of"
printf '%s fact f3 \xff\n' $S >>"$N/log.md"; damaged not-utf-8 "log.md is not utf-8"
mv "$N/log.md" "$T/real"; ho note fact more; want a-log-that-is-gone 2 "is gone"; [ ! -e "$N/log.md" ]; ok a-lost-log-is-not-begun-again $?
ln -s "$T/real" "$N/log.md"; ho note fact more; want a-log-that-is-a-link 2 "is a link"; rm "$N/log.md"
mkdir "$N/log.md"; ho note fact more; want a-log-that-is-a-folder 2 "no file"; rmdir "$N/log.md"; mv "$T/real" "$N/log.md"
mv "$N" "$T/notes"; ln -s "$T/nowhere" "$N"; ho note fact more; want notes-that-are-a-broken-link 2 "Stopped:"; rm "$N"
echo x >"$N"; ho note fact more; want notes-that-are-a-file 2 "Stopped:"; rm "$N"; mv "$T/notes" "$N"
# A stand-in for another call holds the folder and adds f3 after two seconds: this one waits for it.
python3 -c 'import fcntl, os, sys, time
d = os.open(sys.argv[1], os.O_RDONLY); fcntl.flock(d, fcntl.LOCK_SH); open(sys.argv[2], "w").close(); time.sleep(2)
with open(sys.argv[1] + "/log.md", "a") as f: f.write(sys.argv[3] + " fact f3 theirs\n")' "$N" "$T/held" $S &
until [ -e "$T/held" ] || ! kill -0 $! 2>/dev/null; do sleep 0.1; done
ho note fact mine; want two-calls-at-once 0 "Noted fact f4."; wait
[ "$(tail -n 2 "$N/log.md" | cut -d' ' -f3-)" = $'f3 theirs\nf4 mine' ]; ok both-lines-are-kept $?
rm "$N/notes.md"; mkfifo "$N/notes.md"; o=$(perl -e 'alarm 30; exec @ARGV' python3 "$P" note fact more 2>&1 </dev/null); rc=$?; want a-pipe-as-notes-md-is-not-opened 0 "Noted fact f5."
ho note fact "-host is down"; want a-text-with-a-dash-is-kept 0 "Noted fact f6."; ho note --help; want note-help 0 "note open <fact>"
# Real calls at once: each one holds the folder until its line is in.
for i in 1 2 3 4 5 6 7 8; do python3 "$P" note ask "ask $i" >/dev/null 2>&1 </dev/null & done; wait; ho note ask last; want eight-calls-at-once 0 "Noted ask a11."

echo "handover-test: PASS=$pass FAIL=$fail"
[ "$fail" = 0 ]
