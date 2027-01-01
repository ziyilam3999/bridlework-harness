#!/bin/bash
# handover-page-test.sh <engine>: the command lines of plugins/claude/HANDOVER.md, as written (one with f3 for f2), in a made-up HOME laid out as the download; `claude` is a stand-in.
# A run to the end closes with handover-page-test: PASS=<n> FAIL=<n>; exit 0 only with FAIL=0.
set -u
R=$(cd "$(dirname "$0")/../../../../../../" && pwd) || exit 2
T=$(cd "$(mktemp -d)" && pwd -P) || exit 2
trap 'rm -rf "$T"' EXIT
PAGE=$R/plugins/claude/HANDOVER.md pass=0 fail=0 rc=0 o=
unset $(git rev-parse --local-env-vars) GIT_CONFIG_GLOBAL XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1 HOME="$T/home"
mkdir -p "$HOME/bridlework/bin" "$HOME/bridlework/plugins" "$T/repo/src" "$T/bin" || exit 2
cp -R "$R/plugins/claude" "$HOME/bridlework/plugins/claude" && cp "$1" "$HOME/bridlework/bin/harness" || exit 2
printf '#!/bin/sh\necho "opened in $(pwd)"\n' >"$T/bin/claude" && chmod 755 "$T/bin/claude"
export PATH="$T/bin:$PATH"
git config --global user.name tester; git config --global user.email tester
echo hullo >"$T/repo/src/greeting.txt"; git -C "$T/repo" init -q && git -C "$T/repo" add -A && git -C "$T/repo" commit -q -m base || exit 2
python3 "$HOME/bridlework/plugins/claude/job.py" new fix-greeting --repo "$T/repo" --job "Say hello" --files src/greeting.txt --check "grep -qx hello src/greeting.txt" >/dev/null || exit 2
ok() { if [ "$2" = 0 ]; then pass=$((pass + 1)); echo "PASS: $1"; else fail=$((fail + 1)); printf 'FAIL: %s (rc=%s)\n%s\n' "$1" "$rc" "$o"; fi; }
block() { awk -v n="$1" '/^```sh$/ { k++; on = (k == n); next } /^```$/ { on = 0 } on' "$PAGE"; }
run() { o=$(bash -e -c "$1" 2>&1 </dev/null); rc=$?; }
# has <case> <exit code> <words>
has() { [ "$rc" = "$2" ] && [[ "$o" == *"$3"* ]]; ok "$1" $?; }
H='python3 ~/bridlework/plugins/claude/handover.py' J='python3 ~/bridlework/plugins/claude/job.py'
inline=$(sed -n 's/^[^`]*`\(python3 [^`]*\)`$/\1/p' "$PAGE")

[ "$(grep -c '^```sh$' "$PAGE")" = 5 ] && [ "$(wc -l <"$PAGE")" -lt 80 ]; ok five-blocks-and-under-80-lines $?
run "$(block 4)"; [ "$rc" = 0 ] && [[ "$o" == *' facts=0 placed=0 open=0' ]]; ok write-with-nothing-noted $?
[ ! -e "$HOME/bridlework-notes/.git" ] && grep -qxF 'No `~/bridlework-notes/.git`, and `log.md` empty or not there: nothing was noted yet, skip the next block.' "$PAGE"; ok nothing-noted-makes-no-repo-and-the-page-says-so $?; mv "$HOME/bridlework-notes" "$T/none"
git -C "$HOME" init -q; git -C "$HOME" add .gitconfig; mkdir "$HOME/bridlework-notes"; run "set +e; $(block 3)"; [ "$(git -C "$HOME" status --porcelain -uno)" = 'A  .gitconfig' ]; ok a-repo-around-the-notes-is-left-alone $?; run "$(block 1)"; has the-four-notes 0 $'Noted ask a1.\nNoted question q1.\nNoted fact f1.\nNoted fact f2.'
run "$(block 3 | sed -n 1p)"; run "$H write"; has refused-while-the-page-is-not-committed 2 'Stopped: facts on no page of the last commit: f1, f2.'
run "$H read"; has read-with-no-handover 0 'There is no handover.json'
run "$(block 3 | sed 1d)"; has pages-and-log-are-committed 0 ''
[ "$(git -C "$HOME/bridlework-notes" ls-files | tr '\n' ' ')" = "log.md notes.md " ]; ok the-commit-holds-log-and-page $?
run "$(block 4)"; has write 0 'Handover written: '
run "$(block 5)"; has read 0 $'Facts not seen on a page: 0\nOpen jobs: 1\n  fix-greeting: Say hello\nOpen questions: 1'; has read-tells-the-words-of-the-facts-on-the-page 0 $'Facts on a page: 2\n  f1: The greeting is in src/greeting.txt (on notes.md)\n  f2: The user wants small commits (on notes.md)'
[[ "$o" != *DIFFERS* ]]; ok no-differs-right-after-write $?
o=$("$HOME/bridlework/bin/harness" session packet-resume --packet "$HOME/bridlework-notes/handover.json" --repo "$T/repo" --gate x 2>&1); rc=$?; has packet-resume-does-not-take-it 3 'git_state'
run "$(block 2)"; has the-answer 0 'Noted answer q1.'
run "$(block 5)"; has the-answer-closes-it-and-differs-shows 0 $'Open questions: 0\nAsks: 1\n  a1: Make the greeting say hello\nFacts on a page: 2\n  f1: The greeting is in src/greeting.txt (on notes.md)\n  f2: The user wants small commits (on notes.md)\nDIFFERS blockers'
run "$H note fact 'third'; echo '- third [f3]' >>~/bridlework-notes/notes.md"; run "$H write --late"; has late-with-a-fact-on-no-page 0 'Handover written LATE'; [[ "$o" == *'nowhere=1'* ]]; ok a-page-not-committed-again-does-not-count $?
run "$H read"; has read-says-late 0 'The handover was written late.'; [[ "$o" != *DIFFERS* ]]; ok the-next-write-ends-differs $?
run "$(sed -n 1p <<<"$inline" | sed 's/f2/f3/')"; has the-open-line 0 'Noted open f3.'
run "$H write"; has a-fact-left-open-is-no-stop 0 'Handover written: '
run "$(sed -n 2p <<<"$inline")"; has the-job-open-line 0 "opened in $HOME/bridlework-jobs/fix-greeting/work"
[ "$(grep -c . <<<"$inline")" = 2 ]; ok two-lines-outside-the-blocks $?
grep -qF 'put your user'\''s own facts and' "$PAGE" && grep -qF 'those on a page last' "$PAGE" && grep -qF 'cuts no row' "$PAGE"; ok the-page-says-whose-facts-and-what-read-gives $?
run "$H note fact 'see /ho""me/somebody/notes'"; has a-home-path-is-refused 2 'nothing was kept'
echo hello >"$HOME/bridlework-jobs/fix-greeting/work/src/greeting.txt"; run "$J check fix-greeting; $H note ask more; $H note fact more; $H read"; has a-passed-job-is-not-listed 0 'Open jobs: 0'
[[ "$o" == *'DIFFERS objective'*'DIFFERS active_tickets'*'DIFFERS wiki_pages'* ]]; ok differs-names-the-asks-the-jobs-and-the-facts $?
run "$J new second --repo $T/repo --job 'Say it' --files src/a --check false; echo x >~/bridlework-jobs/second/work/src/a; for i in 1 2 3 4; do $J check second || :; done; $H read"
[[ "$o" == *'too many runs did not pass'*'Open jobs: 1'*'second: Say it'* ]]; ok a-job-closed-for-failed-runs-stands-as-open $?
echo x >"$HOME/bridlework-jobs/fix-greeting/job.json"; run "$H write"; has no-write-when-a-part-cannot-be-read 2 'No handover was written'
run "$(block 5)"; has could-not-be-read 2 'COULD NOT BE READ: '
mv "$HOME/bridlework/bin/harness" "$T/away"; run "$H write --late"; has late-can-stop-too 2 'Stopped: '
for w in 'Handover written' 'Stopped:' 'facts on no page' 'COULD NOT BE READ' 'DIFFERS' 'Facts not seen on a page' '`write --late` writes' 'written late' 'There is no handover.json'; do
  grep -qF -- "$w" "$PAGE"; ok "page-says-$w" $?
done
grep -qF '`~/bridlework/plugins/claude/HANDOVER.md`' "$R/plugins/claude/AI-SETUP.md"; ok the-setup-page-leads-here $?
echo "handover-page-test: PASS=$pass FAIL=$fail"
[ "$fail" = 0 ]
