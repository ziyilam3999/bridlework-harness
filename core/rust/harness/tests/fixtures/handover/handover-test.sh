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
ho() { o=$(perl -e 'alarm 30; exec @ARGV' python3 "$P" "$@" 2>&1 </dev/null); rc=$?; }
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
ho note fact "mail $M"; want the-refusal-names-the-class 2 "text:email"
ho note answer "$K" x; [ "$rc" = 2 ] && [[ "$o" != *"$K"* ]]; ok a-key-as-the-number-is-not-shown $?
# hidden <arm> <words the output holds> <words of a call>: the call is refused, and a key typed in it is not shown.
hidden() { local a=$1 w=$2; shift 2; ho "$@"; [ "$rc" = 2 ] && [[ "$o" == "Stopped: "*"$w"* && "$o" != *"$K"* ]]; ok "$a" $?; }
H="--help lists them."; hidden a-key-as-the-verb "$H" "$K"; hidden a-key-as-the-kind "$H" note "the key is $K"; hidden a-key-as-an-option "one text, in quotes" note fact x "--key=$K"; hidden no-words "$H"; hidden no-text "$H" note fact; hidden a-wrong-verb "$H" "$K" fact x; hidden a-wrong-kind "$H" note "$K" x; hidden a-dash-text-alone "$H" "-host is down"; hidden a-word-behind-write "$H" write "$K"; hidden late-twice "$H" write --late --late; hidden help-as-the-text "$H" note fact --help; hidden h-as-the-text "$H" note fact -h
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
ln -s "$T/nowhere" "$N/log.md"; ho note fact more; want a-log-that-is-a-broken-link 2 "is a link"; [ ! -e "$T/nowhere" ]; ok nothing-is-made-behind-the-link $?; rm "$N/log.md"
mkdir "$N/log.md"; ho note fact more; want a-log-that-is-a-folder 2 "no file"; rmdir "$N/log.md"; mv "$T/real" "$N/log.md"
mv "$N" "$T/notes"; ln -s "$T/nowhere" "$N"; ho note fact more; want notes-that-are-a-broken-link 2 "Stopped:"; rm "$N"
echo x >"$N"; ho note fact more; want notes-that-are-a-file 2 "Stopped:"; rm "$N"; mv "$T/notes" "$N"
# A stand-in for another call holds the folder and adds f3 after two seconds: this one waits for it.
python3 -c 'import fcntl, os, sys, time
d = os.open(sys.argv[1], os.O_RDONLY); fcntl.flock(d, fcntl.LOCK_SH); open(sys.argv[2], "w").close(); time.sleep(2)
with open(sys.argv[1] + "/log.md", "a") as f: f.write(sys.argv[3] + " fact f3 theirs\n")' "$N" "$T/held" $S &
until [ -e "$T/held" ] || ! kill -0 $! 2>/dev/null; do sleep 0.1; done
ho note fact mine; want two-calls-at-once 0 "Noted fact f4."; wait
[ "$(tail -n 2 "$N/log.md" | cut -d' ' -f3-)" = $'f3 theirs\nf4 mine' ]; ok both-lines-are-kept $?; cp "$N/log.md" "$T/log4"
rm "$N/notes.md"; mkfifo "$N/notes.md"; o=$(perl -e 'alarm 30; exec @ARGV' python3 "$P" note fact more 2>&1 </dev/null); rc=$?; want a-pipe-as-notes-md-is-not-opened 0 "Noted fact f5."
i=5; for s in "-host is down" -hidden -x -- - --a=b; do ho note fact "$s"; i=$((i + 1)); want "dash-text-[$s]" 0 "Noted fact f$i."; done; [ "$(tail -n 1 "$N/log.md" | cut -d' ' -f3-)" = "f11 --a=b" ]; ok a-dash-text-is-kept-whole $?
for k in -h --help "note -h" "note --help" "write -h" "write --help"; do ho $k; want "help-by-[$k]" 0 "note open <fact>"; done
# Real calls at once: each one holds the folder until its line is in.
for i in 1 2 3 4 5 6 7 8; do python3 "$P" note ask "ask $i" >/dev/null 2>&1 </dev/null & done; wait; ho note ask last; want eight-calls-at-once 0 "Noted ask a11."
# log.md is made before the repo: with a git that does nothing it is there.
mv "$N" "$T/notes"; mkdir "$T/bin"; printf '#!/bin/sh\nexit 1\n' >"$T/bin/git"; chmod +x "$T/bin/git"
PATH="$T/bin:$PATH" ho note fact x; want no-git 2 "git could not make the notes repo"; [ -f "$N/log.md" ]; ok the-log-comes-first $?; mv "$N" "$T/n1"; mv "$T/notes" "$N"

H="$N/handover.json" B="$HOME/bridlework-jobs" A="$T/repo" J="$HOME/bridlework/plugins/claude/job.py"; cp "$T/log4" "$N/log.md"; rm "$N/notes.md"
# field <name>: that field of the handover
field() { python3 -c 'import json,sys; sys.stdout.buffer.write(json.load(open(sys.argv[1], encoding="utf-8"))[sys.argv[2]].encode())' "$H" "$1"; }
# is <arm> <field> <text>
is() { o=$(field "$2"); [ "$o" = "$3" ]; ok "$1" $?; }
ngit() { git -C "$N" "$@" >/dev/null; }
ho write; want a-fact-on-no-page-is-refused 2 "commit: f1, f3, f4."; [ ! -e "$H" ]; ok a-refused-write-writes-nothing $?
git config --global user.name tester; git config --global user.email tester; git config --global --unset commit.gpgsign; git config --global --unset core.excludesFile
echo plain >"$N/notes.md"; ngit add notes.md; ngit commit -m plain
printf '[f1] greeting\nf3 bare, [f31] and [f42] longer\n' >"$N/notes.md"; mkdir "$N/more"; echo "[f4] more" >"$N/more/log.md"; echo "[f3]" >"$N/more/page.txt"; echo "[f" >"$N/more/[f3].md"; git config --global color.ui always
ho write; want an-uncommitted-page-does-not-count 2 "commit: f1, f3, f4."
ho note question "Ship it, as [f3] says?"; ngit add log.md notes.md more/page.txt "more/[f3].md"; ngit commit -m pages
ho write; want only-a-page-of-the-commit-counts 2 "commit: f3, f4."
echo "[f3]" >>"$N/notes.md"; ngit add notes.md; ho write; want a-staged-change-does-not-count 2 "commit: f3, f4."; ngit checkout -q HEAD -- notes.md
ngit checkout -q -b side; ngit add more; ngit commit -m side; ngit checkout -q -; ho write; want a-page-of-another-branch-does-not-count 2 "commit: f3, f4."; ngit merge -q side
# two jobs of job.py; one passes and its branch in the repo is then removed
git init -q -b main "$A" && echo one >"$A/a.txt" && git -C "$A" add -A && git -C "$A" commit -q -m base
for n in say-hello passed-one; do python3 "$J" new $n --repo "$A" --job "Do $n, höflich" --files a.txt --check 'grep -qx two a.txt' >/dev/null 2>&1; done
echo two >"$B/passed-one/work/a.txt"; python3 "$J" check passed-one >/dev/null 2>&1 && git -C "$A" branch -q -D bridlework-passed-one; ok the-made-up-job-passed $?
mkdir "$B/.new-x"; ho write --late; want late-writes-and-says-so 0 "Handover written LATE"
is the-open-job-alone-is-named active_tickets "say-hello: Do say-hello, höflich"
is the-open-questions-alone-are-named blockers "q2: And the file?; q3: Ship it, as [f3] says?"
is the-facts-are-counted wiki_pages "facts=4 placed=2 open=1 nowhere=1; f2: The tests take a minute (left open: still not sure); f3: theirs (not seen on a page of the last commit)"
is the-asks-are-counted objective "asks noted in log.md: 2"; is late-is-said-in-the-handover review_status "late: written with --late"; is nothing-was-damaged verification none
o=$("$HOME/bridlework/bin/harness" session packet-check --packet "$H" 2>&1); rc=$?; want the-handover-passes-packet-check 0 "of=16"
ho note open f3 "too early"; ho note open f3 "not mine to say"; ho write; want placed-and-left-open-writes 0 "facts=4 placed=2 open=2"
is not-late review_status none; [[ "$(field wiki_pages)" == "facts=4 placed=2 open=2; "*"left open: not mine to say)" ]]; ok the-last-reason-counts $?
printf '[f3] \xff\0\n' >>"$N/notes.md"; ngit add notes.md; ngit commit -m f3; ho write; want a-placed-fact-is-not-open 0 "facts=4 placed=3 open=1"
# A field of 3000 characters is whole, one more is cut.
size=$((3000 - $(field blockers | wc -c) - 6)); cp "$N/log.md" "$T/log"
ho note question "$(printf "%0${size}d" 0)"; ho write; [ "$(field blockers | wc -c | tr -d ' ')" = 3000 ] && [[ "$(field blockers)" != *cut* ]]; ok a-field-of-3000-is-whole $?
cp "$T/log" "$N/log.md"; ho note question "$(printf "%0$((size + 1))d" 0)"; ho write; want a-long-field-is-no-refusal 0 "Handover written"
[[ "$(field blockers)" == *"0 ... cut here, 3001 characters in all" && "$(field blockers | wc -c)" -eq 3037 ]]; ok a-field-of-3001-is-cut $?; cp "$T/log" "$N/log.md"
w=$(printf '\360\237\230\200%.0s' {1..3000}); ho note question "$w"; ho note fact "$w"; ho write --late; want two-long-fields-of-wide-characters 0 "Handover written"; cp "$T/log" "$N/log.md"
# From Python 3.10 on, a file opened with no encoding named is an error here.
o=$(PYTHONIOENCODING=ascii python3 -X warn_default_encoding -W error::EncodingWarning "$P" write 2>&1); rc=$?; want write-with-another-text-encoding 0 "f hé"
rm "$H"; o=$(python3 "$P" write 2>&1 >&-); rc=$?; want write-with-a-closed-output 0 ""; [ -f "$H" ]; ok the-handover-is-there $?; mv "$H" "$T/swap"; ln -s "$T/swap" "$H"; ho write; [ ! -L "$H" ]; ok the-handover-is-swapped-whole $?
cp "$H" "$T/good"; mv "$HOME/bridlework/bin/harness" "$T/off"; ln -s "$T/good" "$H.new"; ho write; want a-handover-that-is-not-judged 2 "did not pass packet-check"
cmp -s "$T/good" "$H"; ok the-old-handover-stays $?; mv "$T/off" "$HOME/bridlework/bin/harness"
# bad <arm> <words>: write refuses and names it, --late writes and says it in the handover, without the home folder's path.
bad() { cp "$H" "$T/h"; ho write; want "$1" 2 "$2"; cmp -s "$T/h" "$H"; ok "$1-leaves-the-old-one" $?; ho write --late; o="$o $(field verification)"; [ "$rc" = 0 ] && [[ "$o" == *"could not be read: "*"$2"*"$2"* && "$(field verification)" != *"$HOME"* ]]; ok "$1-late" $?; }
m="$B/passed-one/work/.git/refs/heads/bridlework-result"; cp "$m" "$T/m"; : >"$m"; bad an-empty-mark-of-a-passed-job "the work copy of"; cp "$T/m" "$m"
mkdir "$B/torn"; bad a-job-folder-with-no-job "bridlework-jobs/torn' is no job"
for s in '' '{' '[]' '{}' '{"job":7}' '{"job":" "}' '{"job":"\ud800"}'; do echo "$s" >"$B/torn/job.json"; bad "a-damaged-job-[$s]" "bridlework-jobs/torn' is no job"; done
printf '%01000000d' 0 | tr 0 '[' >"$B/torn/job.json"; bad a-job-json-of-many-brackets "bridlework-jobs/torn' is no job"
echo '{"job":"x"}' >"$B/torn/job.json"; bad a-job-with-no-work-copy "the work copy of"
rm "$B/torn/job.json"; mkfifo "$B/torn/job.json"; bad a-pipe-as-job-json "bridlework-jobs/torn' is no job"
is the-other-job-is-still-named active_tickets "say-hello: Do say-hello, höflich"; rm -r "$B/torn"
cp -R "$B/say-hello" "$B/b-job"; ho write; is open-jobs-stand-by-name active_tickets "b-job: Do say-hello, höflich; say-hello: Do say-hello, höflich"; mv "$B/b-job" "$B/b"$'\t'"job"; bad a-tab-in-a-job-name "tjob' is no job"; mv "$B/b"$'\t'"job" "$B/-b"
echo '{"job":"-a\u2028b\u0085c"}' >"$B/-b/job.json"; ho write; is a-job-line-is-one-line active_tickets "-b: -a b c; say-hello: Do say-hello, höflich"; rm -rf "$B/-b"
echo x >"$B/file"; bad a-file-among-the-jobs "file' is no job"; rm "$B/file"
mv "$B" "$T/jobs"; ln -s "$T/nowhere" "$B"; bad a-job-folder-that-is-a-broken-link "bridlework-jobs"; rm "$B"; mv "$T/jobs" "$B"
echo x >>"$N/log.md"; bad a-damaged-log "line 15 of"; [[ "$(field blockers)" == "q2: "* ]]; ok what-stands-before-the-bad-line-is-kept $?; cp "$T/log" "$N/log.md"
mv "$N/.git" "$T/git"; mkdir "$N/.git"; git init -q "$HOME"; bad a-damaged-repo "git cannot read"; rm -r "$N/.git" "$HOME/.git"; bad a-repo-that-is-gone "git cannot read"; echo "$S question q1 why" >"$N/log.md"; bad a-repo-that-is-gone-with-a-question-alone "git cannot read"; cp "$T/log" "$N/log.md"; mv "$T/git" "$N/.git"
b=$(git -C "$N" rev-parse "HEAD:more/[f3].md"); b="$N/.git/objects/${b:0:2}/${b:2}"; mv "$b" "$T/b"; bad a-page-git-has-lost "git cannot read"; mv "$T/b" "$b"
printf '#!/bin/sh\necho no git\nexit 127\n' >"$T/bin/git"; PATH="$T/bin:$PATH" ho write; want a-write-with-a-failing-git 2 "git cannot read"
b="$N/.git/$(git -C "$N" symbolic-ref HEAD)"; cp "$b" "$T/b"; : >"$b"; bad an-empty-branch-file "git cannot read"; cp "$T/b" "$b"
sed "s/Do say-hello/Mail $M/" "$B/say-hello/job.json" >"$T/j"; cp "$B/say-hello/job.json" "$T/j0"; cp "$T/j" "$B/say-hello/job.json"; ho write; is a-job-line-with-a-mail-address active_tickets "say-hello: (the privacy scan did not pass its line, or could not run)"; cp "$T/j0" "$B/say-hello/job.json"
# A stand-in for a note holds the folder and adds q4 after two seconds; then eight writes at once.
rm "$T/held"; python3 -c 'import fcntl, os, sys, time
d = os.open(sys.argv[1], os.O_RDONLY); fcntl.flock(d, fcntl.LOCK_SH); open(sys.argv[2], "w").close(); time.sleep(2)
with open(sys.argv[1] + "/log.md", "a") as f: f.write(sys.argv[3] + " question q4 theirs\n")' "$N" "$T/held" $S &
until [ -e "$T/held" ] || ! kill -0 $! 2>/dev/null; do sleep 0.1; done
ho write; want a-write-waits-for-a-note 0 "open questions: 3"; wait; cp "$T/log" "$N/log.md"
for i in 1 2 3 4 5 6 7 8; do python3 "$P" write >"$T/w$i" 2>&1 </dev/null & done; wait; o=$(cat "$T"/w[1-8]); [ "$(command grep -c "^Handover written: " <<<"$o")" = 8 ]; ok eight-writes-at-once $?
mv "$N" "$T/notes"; mv "$B" "$T/jobs"; ho write; want nothing-noted-yet 0 "open jobs: 0, open questions: 0, facts=0 placed=0 open=0"; mv "$N" "$T/empty"; mv "$T/notes" "$N"; mv "$T/jobs" "$B"
# A branch bridlework-result that the repo stood on when a job began is no mark of a passed job; a mark that may not be looked at is damage.
git -C "$A" checkout -q -b bridlework-result; python3 "$J" new second --repo "$A" --job "Do second" --files a.txt --check true --stays-green >/dev/null 2>&1; git -C "$A" checkout -q main
ho write; is a-job-begun-on-a-branch-named-result active_tickets "say-hello: Do say-hello, höflich; second: Do second"; rm -rf "$B/second"
m="$B/passed-one/work/.git/refs/heads"; chmod 000 "$m"; bad a-mark-that-may-not-be-looked-at "Permission denied"; chmod 755 "$m"
b=$(git -C "$B/passed-one/work" rev-parse "bridlework-result^{tree}"); b="$B/passed-one/work/.git/objects/${b:0:2}/${b:2}"; mv "$b" "$T/b"; bad a-mark-whose-files-git-has-lost "the work copy of"; mv "$T/b" "$b"
b="$B/passed-one/work/.git/objects/info/alternates"; echo "$T/nowhere" >"$b"; ho write; want a-passed-job-where-git-complains 0 "open jobs: 1,"; rm "$b"
m="$N/.git/refs/heads"; chmod 000 "$m"; bad branches-of-the-notes-that-may-not-be-looked-at "git cannot read"; chmod 755 "$m"
ngit branch -q -D side; ngit branch -m deep/er; chmod 000 "$m/deep"; bad a-branch-in-a-folder-that-may-not-be-looked-at "git cannot read"; chmod 755 "$m/deep"; ngit branch -m main
mv "$N/log.md" "$T/log"; mv "$N/.git" "$T/git"; bad a-log-and-a-repo-that-are-gone "log.md is gone"; [[ "$o" == *"git cannot read"* ]]; ok both-are-named $?
echo x >"$N/log.md"; bad a-bad-first-line-and-no-repo "line 1 of"; [[ "$o" == *"git cannot read"* ]]; ok both-are-named-too $?; : >"$N/log.md"; echo x >"$N/.git"; bad an-empty-log-and-a-damaged-repo "git cannot read"; rm "$N/.git"; cp "$T/log" "$N/log.md"; mv "$T/git" "$N/.git"
mv "$N" "$T/notes"; mkdir "$N"; echo page >"$N/notes.md"; ho read; want read-with-a-page-and-no-log-yet 0 "Asks: 0"; ho write; ho write; want a-second-write-with-nothing-noted 0 "facts=0"; ho note ask x; want a-note-after-a-write-with-nothing-noted 0 "Noted ask a1."
rm -rf "$N/.git" "$H"; cp "$N/log.md" "$T/l"; ho write --late; cmp -s "$T/l" "$N/log.md"; ok a-log-alone-is-kept $?; git init -q "$N"; rm "$N/log.md" "$H"; ho write; want a-write-with-a-repo-and-no-log 2 "log.md is gone"
rm -rf "$N"; echo x >"$N"; ho read; want notes-that-are-a-file-read 2 "There is no handover.json"; rm "$N"; mv "$T/notes" "$N"

ho write; is the-next-action-names-read next_action "run handover.py read; look at the open jobs, questions and facts, and at what could not be read"
L="Facts not seen on a page: 1
  f2: The tests take a minute (left open: still not sure)
Open jobs: 1
  say-hello: Do say-hello, höflich
Open questions: 2
  q2: And the file?
  q3: Ship it, as [f3] says?
Asks: 2
  a1: Make the greeting right
  a2: Keep the text
Facts on a page: 3
  f1: The greeting file is a.txt (on notes.md)
  f3: theirs (on notes.md)
  f4: mine (on more/log.md)"
all() { find "$HOME" -exec ls -dlTi {} + 2>/dev/null || find "$HOME" -exec ls -dli --time-style=full-iso {} +; }
a=$(all); ho read; [ "$rc" = 0 ] && [ "$o" = "$L" ]; ok read-of-a-handover-that-still-holds $?; [ "$a" = "$(all)" ]; ok read-changes-no-file $?
o=$(PYTHONIOENCODING=ascii python3 -X warn_default_encoding -W error::EncodingWarning "$P" read 2>&1); rc=$?; [ "$rc" = 0 ] && [[ "$o" == *"$L" ]]; ok read-with-another-text-encoding $?
hidden a-word-behind-read "--help lists them." read "$K"; hidden read-takes-no-late "--help lists them." read --late; for k in "read -h" "read --help"; do ho $k; want "help-by-[$k]" 0 "handover.py read "; done
python3 -c 'import os, subprocess, sys; r, w = os.pipe(); os.close(r); sys.exit(subprocess.call(["python3", sys.argv[1], "read"], stdout=w, stderr=w))' "$P"; rc=$?; [ "$rc" = 2 ]; ok read-with-no-one-to-print-to $?
o=$( (ulimit -f 0; exec python3 "$P" read 2>&1 >"$T/out") ); rc=$?; want read-with-a-full-disk 2 "Stopped: "; o=$(python3 "$P" read 2>&1 >&-); rc=$?; want read-with-a-closed-output 2 "the output is closed"
cp "$N/log.md" "$T/l"; ho note question "$w"; ho write; ho read; [ "$rc" = 0 ] && [[ "$o" == *"$w"* && "$o" != *DIFFERS* ]]; ok a-field-that-was-cut-is-no-difference $?; cp "$T/l" "$N/log.md"; ho write
ho note fact "A later fact"; ho note answer q3 "-yes"; ho read; want read-gives-a-fact-on-no-page 0 "  f5: A later fact (not seen on a page of the last commit)"
want read-says-what-the-handover-held 0 "DIFFERS wiki_pages: the handover says 'facts=4 placed=3 open=1; f2"; want read-says-what-it-reads-now 0 "this call reads 'facts=5 placed=3 open=1 nowhere=1; f2"
want read-names-a-question-that-changed 0 "DIFFERS blockers:"; [[ "$o" != *"DIFFERS objective"* && "$o" != *"DIFFERS active"* ]]; ok read-names-no-other-part $?
ho note ask "One more"; mv "$B" "$T/jobs"; ho read; want read-names-an-ask-that-is-new 0 "DIFFERS objective:"; want read-names-jobs-that-are-gone 0 "DIFFERS active_tickets: the handover says 'say-hello"; mv "$T/jobs" "$B"
[[ "$o" != *"written late"* ]]; ok read-says-late-of-a-late-one-only $?; ho write --late; ho read; want read-says-late 0 "The handover was written late."; [[ "$o" != *DIFFERS* ]]; ok late-alone-is-no-difference $?; cp "$H" "$T/good"
# torn <arm>: read names the handover first, exits 2, still gives a fact of the lists and leaves it; then the good one is put back.
torn() { ho read; [ "$rc" = 2 ] && [[ "$o" == "COULD NOT BE READ: ~/bridlework-notes/handover.json did not pass"*"Where a list rests on that, it can lack something"*"  f5: A later fact"* && "$o" != *"There is no"* && "$o" != *"written late"* ]] && [ -e "$H" -o -L "$H" ]; ok "$1" $?; rm -rf "$H"; cp "$T/good" "$H"; }
for s in '' '{' '[]' '{"v":1}'; do echo "$s" >"$H"; torn "a-damaged-handover-[$s]"; done
sed 's/"v": 1/"v": 2/' "$T/good" >"$H"; torn a-handover-of-another-version; chmod 000 "$H"; torn a-handover-that-may-not-be-read
rm "$H"; ln -s "$T/nowhere" "$H"; torn a-handover-that-is-a-broken-link; rm "$H"; mkdir "$H"; torn a-handover-that-is-a-folder; rm "$H"; mkfifo "$H"; torn a-handover-that-is-a-pipe
mkdir "$B/torn"; echo x >>"$N/log.md"; echo '{' >"$H"; ho read; [ "$rc" = 2 ] && [[ "$o" == "COULD NOT BE READ: line "*"COULD NOT BE READ: "*"/torn' is no job"*"COULD NOT BE READ: ~/bridlework-notes/handover.json did"*"  f5: A later fact"*"  say-hello: "* ]]; ok read-names-each-damaged-part $?; rmdir "$B/torn"; sed -i.bak '$d' "$N/log.md"
mv "$N/log.md" "$T/log"; cp "$T/good" "$H"; ho read; want read-with-a-log-that-is-gone 2 "log.md is gone"; cp "$T/log" "$N/log.md"
rm "$H"; ho read; want read-with-no-handover 0 "  f5: A later fact"; want read-says-there-is-none 0 "There is no handover.json"; [ ! -e "$H" ] && cmp -s "$T/log" "$N/log.md" && [[ "$o" != *"written late"* ]]; ok read-writes-none $?
chmod 000 "$N"; ho read; want read-with-notes-that-may-not-be-looked-at 2 "denied: '~/bridlework-notes/handover.json'"; chmod 755 "$N"
mv "$N" "$T/notes"; ho read; want read-with-no-notes 0 "Facts not seen on a page: 0"; [ ! -e "$N" ]; ok read-makes-no-notes $?
ln -s "$T/nowhere" "$N"; ho read; want read-with-notes-that-are-a-broken-link 2 "COULD NOT BE READ"; rm "$N"; mv "$T/notes" "$N"

rm -rf "$N" "$B"; ho read; want read-with-no-fact 0 "Facts on a page: 0"
for i in 1 2 3 4 5 6 7 8 9 10 11; do ho note fact "words $i"; done; ho note question "f11?"; ho note answer q1 "[f11] words 11"
echo '[f11]' >>"$N/log.md.bak"; printf '[f1] [f1]\n[f1] f11]\n' >"$N/notes.md"; printf '[f1] [f10]\0\n' >"$N/Grüße \"a b\".md"; echo '[f2]' >"$N/gone.md"; echo '[f10]' >"$N/t:en.md"; echo '[f3]' >"$N/"$'line\nend.md'
ngit add -- '*.md' log.md.bak; ngit update-index --add --cacheinfo "100644,$(git -C "$N" rev-parse :gone.md),"$'\xff.md'; ngit commit -m facts; rm "$N/gone.md"; git config --global grep.lineNumber true; git config --global grep.column true
ho read; [ "$rc" = 0 ] && [[ "$o" == *'Facts on a page: 4
  f1: words 1 (on Grüße "a b".md, notes.md)
  f2: words 2 (on gone.md, �.md)
  f3: words 3 (on line end.md)
  f10: words 10 (on Grüße "a b".md, t:en.md)
There is no'* ]]; ok read-names-each-fact-on-a-page-and-its-pages $?
want a-number-on-no-page-of-the-commit-is-not-placed 0 "  f11: words 11 (not seen on a page"
ngit rm -q --cached gone.md $'\xff.md'; ngit commit -m gone; ho read; want a-page-deleted-and-committed-holds-no-fact 0 "  f2: words 2 (not seen"
long=$(printf '%04000d' 7); for i in 12 13; do ho note fact "$long"; echo "[f$i]" >>"$N/notes.md"; done; for ((i = 14; i <= 200; i++)); do echo "$S fact f$i x" >>"$N/log.md"; echo "[f$i]" >>"$N/notes.md"; done; ngit add notes.md; ngit commit -m long
ho read; [[ "$o" == *"  f12: $long (on notes.md)"*"  f13: $long (on notes.md)"* && "$o" != *"cut here"* && "$o" == *"Facts on a page: 192"* && "$(grep -c '^  f[0-9]*: .* (on ' <<<"$o")" = 192 ]]; ok read-cuts-no-fact $?
# What 0.1.2 wrote into handover.json, here on one line, for two facts, one placed and one left open.
rm -rf "$N"; mkdir "$N"; git init -q "$N"; printf '%s %s\n' $S 'fact f1 kept on a page' $S 'fact f2 kept off' $S 'open f2 not mine' >"$N/log.md"; echo '[f1] kept' >"$N/notes.md"; ngit add log.md notes.md; ngit commit -m old
echo '{"objective": "asks noted in log.md: 0", "focus_groups": "none", "active_tickets": "none", "acceptance_criteria": "none", "completed_work": "none", "decisions": "none", "constraints": "none", "blockers": "none", "do_not_repeat": "none", "wiki_pages": "facts=2 placed=1 open=1; f2: kept off (left open: not mine)", "controls": "none", "git_state": "none", "verification": "none", "review_status": "none", "main_plan": "none", "next_action": "run handover.py read; look at the open jobs, questions and facts, and at what could not be read", "v": 1}' >"$H"
ho read; [ "$rc" = 0 ] && [[ "$o" == *"  f1: kept on a page (on notes.md)"* && "$o" != *DIFFERS* && "$o" != *COULD* ]]; ok a-handover-of-0.1.2-is-read $?

# A lost log begun again: an old page still holds the number the new fact would get.
rm -rf "$N"; ho note fact "old one"; echo '[f1] old one' >"$N/notes.md"; echo '[f1] too' >"$N/b.md"; ngit add -- '*.md'; ngit commit -m old; mv "$N/log.md" "$T/lost"; : >"$N/log.md"
ho note fact "new one"; want a-number-an-old-page-holds-is-refused 2 "[f1] already stands on b.md, notes.md of the last commit, but no fact in log.md has that number yet, so this one was not kept. If log.md lost lines, put them back from git if you can."; [ ! -s "$N/log.md" ]; ok the-refused-fact-is-not-kept $?
ho read; want read-places-no-new-fact-on-the-old-page 0 "Facts on a page: 0"
ho note question "Which one?"; want a-question-is-not-held-up-by-a-page 0 "Noted question q1."; ho note ask "Go on"; want an-ask-is-not-held-up-by-a-page 0 "Noted ask a1."
echo '(old f1) old one' >"$N/notes.md"; echo '(old f1) too' >"$N/b.md"; ngit add -- '*.md'; ngit commit -m renamed; echo '[f1] draft' >"$N/draft.md"
ho note fact "new one"; want a-renamed-mark-frees-the-number 0 "Noted fact f1."; ho read; want the-new-fact-is-on-no-page 0 "  f1: new one (not seen on a page"
# As after a log put back from an older commit: a page holds the number that comes next.
echo '[f2] later one' >>"$N/notes.md"; ngit add notes.md; ngit commit -m later
ho note fact "another"; want a-number-further-on-is-refused-too 2 "[f2] already stands on notes.md of"; want the-refusal-says-which-marks-to-change 2 "write that mark, and each with a higher number, as (old f2) and so on, leave the lower ones, commit, and note the fact again."
b=$(git -C "$N" rev-parse HEAD:notes.md); b="$N/.git/objects/${b:0:2}/${b:2}"; mv "$b" "$T/b"; cp "$N/log.md" "$T/l"; ho note fact "another"; want no-fact-when-the-pages-cannot-be-read 2 "git cannot read"; cmp -s "$T/l" "$N/log.md"; ok the-log-is-then-left $?; ho note question "Still there?"; want a-question-is-kept-when-the-pages-cannot-be-read 0 "Noted question q2."; ho note ask "Keep on"; want an-ask-is-kept-when-the-pages-cannot-be-read 0 "Noted ask a2."; ho note open f1 "not yet"; want a-fact-is-left-open-when-the-pages-cannot-be-read 0 "Noted open f1."; mv "$T/b" "$b"

echo "handover-test: PASS=$pass FAIL=$fail"
[ "$fail" = 0 ]
