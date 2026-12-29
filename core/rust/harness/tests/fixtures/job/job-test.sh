#!/bin/bash
# job-test.sh <engine>: plugins/claude/job.py in a made-up install, a new HOME and made-up repos.
# A PASS: or FAIL: line per arm; a whole run ends with job-test: PASS=<n> FAIL=<n>; exit 0 only with FAIL=0.
set -u
R=$(cd "$(dirname "$0")/../../../../../../" && pwd) || exit 2
T=$(cd "$(mktemp -d)" && pwd -P) || exit 2
trap 'chmod -R u+w "$T" 2>/dev/null; rm -rf "$T"' EXIT
mkdir -p "$T/a home/bridlework/bin" "$T/a home/bridlework/plugins" "$T/bin" "$T/plain" || exit 2
cp "$1" "$T/a home/bridlework/bin/harness" && cp -R "$R/plugins/claude" "$T/a home/bridlework/plugins/claude" || exit 2
export HOME="$T/a home" GIT_CONFIG_NOSYSTEM=1
J="$HOME/bridlework/plugins/claude/job.py" W="$HOME/bridlework-jobs" HOOK="$HOME/bridlework/plugins/claude/path-restriction-hook.sh" pass=0 fail=0 rc=0 o=
git config --global user.name tester; git config --global user.email tester
git config --global maintenance.auto false; git config --global gc.auto 0; git config --global gc.autoDetach false; git config --global clone.defaultRemoteName up

ok() { if [ "$2" = 0 ]; then pass=$((pass + 1)); echo "PASS: $1"; else fail=$((fail + 1)); printf 'FAIL: %s (rc=%s)\n%s\n' "$1" "$rc" "$o"; fi; }
job() { o=$(python3 "$J" "$@" 2>&1 </dev/null); rc=$?; }
# want <arm> <exit code> <words the output holds>
want() { [ "$rc" = "$2" ] && [[ "$o" == *"$3"* ]]; ok "$1" $?; }
# repo <folder>: a repo with src/one.txt, other.txt, a-gates/x and one commit
repo() {
  mkdir -p "$1/src" "$1/a-gates" && echo 1 >"$1/a-gates/x" && echo one >"$1/src/one.txt" && echo x >"$1/other.txt" && git -C "$1" init -q -b main &&
    git -C "$1" add -A && git -C "$1" commit -q -m base
}
# edit <job> <file under ~/bridlework-jobs>: the answer of the hook hooks.json names, with the settings `open` gives
edit() {
  o=$(cd / && printf '{"tool_name":"Edit","tool_input":{"file_path":"%s"}}' "$W/$2" |
    PATH="$T/bin:$PATH" ASK_HOOK=1 python3 "$J" open "$1" 2>&1); rc=$?
}
# A stand-in for claude: with ASK_HOOK set it asks the path hook, else it prints what it was given.
cat >"$T/bin/claude" <<'EOF'
#!/bin/sh
[ -n "$ASK_HOOK" ] && exec bash "$3/path-restriction-hook.sh"
echo "in $(pwd)"; env | grep -e '^HARNESS_' -e '^CLAUDE_CODE_SIMPLE=' -e '^CLAUDE_CODE_SAFE_MODE=' | sort; printf '%s\n' "$@"
EOF
chmod 755 "$T/bin/claude"
A="$T/repo a" B="$T/b"
repo "$A"; repo "$B"
C='grep -qx two src/one.txt'

job new fix-a --repo "$A" --job "Add a line" --files src/one.txt --check "$C"
want new-is-ready 0 "Job fix-a is ready."
want new-prints-the-line-to-type 0 "python3 '$J' open fix-a"; want new-prints-the-check-line 0 "python3 '$J' check fix-a"
[ -z "$(git -C "$A" status --porcelain)" ] && [ "$(git -C "$A" branch | wc -l | tr -d ' ')" = 1 ]; ok new-leaves-the-repo-as-it-was $?
grep -q '"both_ends": true' "$W/fix-a/work/gates/fix-a.json"; ok new-asks-the-check-at-both-ends $?
M=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["program"], json.load(open(sys.argv[2])))' "$W/fix-a/work/gates/fix-a.json" "$W/fix-a/work/gates/path-map.json"); [ "$M" = "gates/fix-a.sh {'src/one.txt': ['fix-a']}" ]; ok gate-file-names-the-program-and-the-map-holds-the-file $?
job new fix-b --repo "$B" --job 'Say "two"' --files src --check "$C"; want second-repo-beside-the-first 0 "Job fix-b is ready."
grep -qx src/ "$W/fix-b/scope.txt"; ok a-folder-is-listed-as-a-folder $?
edit fix-a fix-a/work/src/one.txt; want edit-of-a-listed-file 0 ""
edit fix-a fix-a/work/other.txt; want edit-of-another-file-refused 2 "outside the declared scope"
edit fix-b fix-b/work/src/new.txt; want edit-in-a-listed-folder 0 ""
edit fix-a fix-b/work/src/one.txt; want edit-in-the-other-job-refused 2 "the edit is outside the repo"
edit fix-a fix-a/scope.txt; want edit-of-the-jobs-own-papers-refused 2 "the edit is outside the repo"
o=$(PATH="$T/bin:$PATH" HARNESS_PUBLIC_REPO=x/y CLAUDE_CODE_SIMPLE=1 CLAUDE_CODE_SAFE_MODE=1 python3 "$J" open fix-a --model m --permission-mode=plan --output-format text -p --print --verbose -c --continue 2>&1); rc=$?
want open-starts-in-the-work-copy 0 "in $W/fix-a/work"
want open-loads-the-plugin 0 "--plugin-dir
$HOME/bridlework/plugins/claude"
want open-hands-on-options 0 "$HOME/bridlework/plugins/claude
$(printf '%s\n' --model m --permission-mode=plan --output-format text -p --print --verbose -c --continue)"
[[ "$o" != *CLAUDE_CODE_S* ]]; ok open-drops-two-variables-of-claude $?
[ "$(echo "$o" | grep -c '^HARNESS_')" = 7 ]; ok open-sets-seven-values-and-drops-the-callers $?
o=$(PATH=/usr/bin:/bin python3 "$J" open fix-a 2>&1); rc=$?; want open-without-claude 2 "no command named claude"
for s in --bare --safe-mode "--settings x" --worktree word "--model -x" --model=-x --model --verbose=1 "--model m --bare"; do
  o=$(PATH="$T/bin:$PATH" python3 "$J" open fix-a $s 2>&1); rc=$?; want "open-refuses-[$s]" 2 "Stopped: open cannot hand on "
done

job check fix-a; want check-before-an-edit 1 "NOT PASSED: no change of a listed file was seen"
echo three >>"$W/fix-a/work/src/one.txt"; job check fix-a; want check-red 1 "The job is closed when runs keep failing"
echo two >>"$W/fix-a/work/src/one.txt"; echo y >"$W/fix-a/work/other.txt"
job check fix-a; want check-names-a-file-outside-the-job 1 "changed in the work copy: other.txt"
echo x >"$W/fix-a/work/other.txt"; echo 1 >"$W/fix-a/work/src/one.txt.bak"
job check fix-a; want check-names-a-file-with-a-like-name 1 "work copy: src/one.txt.bak"; rm "$W/fix-a/work/src/one.txt.bak"
job check fix-a --quick; want check-takes-no-option 2 "not known: --quick"
ENG="$HOME/bridlework/bin/harness"; mv "$ENG" "$T/eng"
for s in 'exit 0' 'echo "ticket=fix-a head=HEAD result=pass done=allowed"; exit 3' 'echo "x: ticket=fix-a head=HEAD result=pass done=allowed"' 'echo "ticket=fix-a head=HEAD result=pass done=allowed-not"' 'echo "ticket=fix-a head=HEAD result=none"; exit 1' 'echo "ticket=fix-a head=HEAD result=fail done=refused"; exit 3' 'echo "ticket=fix-a head=HEAD result=refused done=refused reason=wall-time-budget"; exit 1'; do
  printf '#!/bin/sh\n%s\n' "$s" >"$ENG"; chmod 755 "$ENG"; job check fix-a; want "check-with-an-engine-that-says-[$s]" 2 "could not be judged"
done; printf '#!/bin/sh\necho ticket=fix-a head=HEAD result=refused done=refused reason=fix-round-cap; exit 1\n' >"$ENG"; job check fix-a; want check-at-the-round-cap 1 "job fix-a is closed"
printf '#!/bin/sh\necho $$ >"%s/pid"; kill -9 $PPID; exec sleep 25 >/dev/null 2>&1\n' "$T" >"$ENG"; job check fix-a; want check-is-killed 137 ""; mv "$T/eng" "$ENG"
git -C "$A" branch bridlework-fix-a; job check fix-a; want check-with-a-branch-of-another 2 "does not hold this job's result"; git -C "$A" branch -q -D bridlework-fix-a
kill "$(cat "$T/pid")"; ok a-killed-call-and-its-child-do-not-hold-the-next $?
job check fix-a; S=$(git -C "$A" rev-parse bridlework-fix-a); git -C "$A" branch -q -D bridlework-fix-a; sleep 1; job check fix-a; [ "$(git -C "$A" rev-parse bridlework-fix-a)" = "$S" ]; ok a-second-try-makes-the-same-commit $?
want check-green 0 "PASSED: job fix-a. Changed: src/one.txt"
want check-prints-the-line-to-take-it-over 0 "git -C '$A' merge refs/heads/bridlework-fix-a"
[ "$(git -C "$A" diff --name-only main bridlework-fix-a)$(git -C "$A" rev-list --count main..bridlework-fix-a)$(git -C "$A" log -1 --format=%s bridlework-fix-a)" = "src/one.txt1Add a line" ]; ok branch-holds-the-change-alone $?
git -C "$A" merge -q bridlework-fix-a && grep -qx two "$A/src/one.txt"; ok branch-merges $?
job check fix-a; want check-after-the-pass 0 "has passed already"; git -C "$A" branch -q -f bridlework-fix-a main~1; job check fix-a; want check-with-a-branch-of-another-after-the-pass 2 "does not hold this job's result"
for n in 3 4; do echo "$n" >>"$W/fix-b/work/src/one.txt"; job check fix-b; done
want second-same-failure-closes 1 "This job is closed now"
echo two >>"$W/fix-b/work/src/one.txt"; job check fix-b; want closed-job-stays-closed 1 "job fix-b is closed"
[ "$(git -C "$B" branch | wc -l | tr -d ' ')" = 1 ]; ok no-branch-without-a-pass $?
H="$T/h"; repo "$H"; echo 1 >"$H/HEAD"; echo '*.out' >"$H/.gitignore"; git -C "$H" add -A; git -C "$H" commit -q -m more; git -C "$H" tag bridlework-h1
job new h1 --repo "$H" --job j --files src a.out --check "sleep 1; test -e src/new.txt"; echo 1 >"$W/h1/work/a.out"
job check h1; want check-says-that-an-ignored-file-is-not-seen 1 "A file that git ignores (.gitignore) is not seen"
mkdir "$W/h1/work/src2"; echo 1 >"$W/h1/work/src2/x"; echo 1 >"$W/h1/work/src/new.txt"
job check h1; want check-names-a-file-in-a-folder-with-a-like-name 1 "work copy: src2/x"; rm -r "$W/h1/work/src2"
python3 "$J" check h1 >"$T/o1" 2>&1 & p=$!; job check h1; r=$rc; wait $p; rc=$?; o="$o $(cat "$T/o1")"
[ "$r$rc" = 00 ] && [[ "$o" == *"PASSED: job h1. Changed: src/new.txt"* && "$o" == *"has passed already"* ]]; ok two-calls-at-once $?
job check h1; want a-third-call 0 "has passed already"
eval "$(echo "$o" | tail -1)" >/dev/null && [ -e "$H/src/new.txt" ]; ok merge-line-beside-a-tag-of-that-name $?
O="$T/an \"odd\" répo's"; repo "$O"; echo 1 >"$O/é.txt"; ln -s src "$O/way"; printf 'ign\nigd\n' >"$O/.gitignore"; git -C "$O" add -A; git -C "$O" commit -q -m more
echo 1 >"$O/ign"; mkdir "$O/igd"; echo 1 >"$O/igd/x"; git -C "$O" checkout -q --detach
job new odd-1 --repo "$O" --job "é" --files é.txt to-come.txt --check "test -s to-come.txt"; want odd-letters-and-a-detached-head 0 "Job odd-1 is ready."; [[ "$o" == *"Files that may be edited: é.txt, to-come.txt (new)"* ]]; ok a-path-that-is-not-in-the-repo-yet-is-marked $?
# no <arm> <words> <arguments that differ>: `new` refuses and leaves no job folder
no() { local a=$1 w=$2; shift 2; job new n1 --job j --files src/one.txt --repo "$B" --check "$C" "$@"; want "$a" 2 "$w"; [ ! -e "$W/n1" ]; ok "$a-leaves-nothing" $?; }
no plain-folder "is not a git repo" --repo "$T/plain"
no folder-in-a-repo "Give the top folder: $B" --repo "$B/src"
no green-before "passes before any change" --check true
no red-suite "fails before any change" --check false --stays-green
for c in no-such-program 'exit 126' 'kill -9 $$'; do no "check-cannot-run-[$c]" "the check could not run" --check "$c"; done
no check-writes-a-file "writes files that git sees (left)" --check 'echo 1 >left; false'
no blank-job "--job must be one line" --job " "; no two-line-check "--check must be one line" --check $'a\nb'; no DEL-in-the-check "--check must be one line" --check $'a\177'
for f in 'src/*.txt' 'a?' 'a[' 'a]' 'a\b' 'a"' '#a' ' a' $'a\tb' $'a\177' ../b ./b /etc/x .git/config .Claude/x ''; do no "files-refused-[$f]" "cannot be in --files" --files "$f"; done
no link-in-files "is a link or lies behind one" --repo "$O" --files src/one.txt way/one.txt
no file-with-a-slash "is a file: leave out the /" --files src/one.txt/
no ignored-file "git does not hold it" --repo "$O" --files ign
no ignored-folder "git does not hold it" --repo "$O" --files igd
no the-jobs-own-folder "keeps its check" --files Gates/x
no letters-that-are-no-text "Stopped: 'utf-8'" --job $'\xff'
mkdir "$T/new"; git -C "$T/new" init -q; no no-commit-yet "has no commit yet" --repo "$T/new"; repo "$T/sub"; git -C "$T/sub" update-index --add --cacheinfo "160000,$(git -C "$B" rev-parse HEAD),m"; git -C "$T/sub" commit -q -m m; mkdir "$T/sub/m"
no submodule "holds a git submodule" --repo "$T/sub"
git config --global --unset user.email; no no-git-email "git does not know your name" --repo "$B"; git config --global user.email tester; git config --global --unset user.name; no no-git-name "git does not know your name" --repo "$B"; git config --global user.name tester
no list-too-long "the scope file is too large" --files $(seq -f 'file-%04g' 600)
cp "$B/.git/index" "$T/index"; touch "$B/src/one.txt"; no touched-file "passes before any change" --check true; cmp -s "$T/index" "$B/.git/index"; ok the-index-of-the-repo-keeps-its-bytes $?
# Two calls at the same moment: one job, one refusal in words.
for i in 1 2; do python3 "$J" new twin --repo "$B" --job j --files src --check "sleep 1; $C" >"$T/twin$i" 2>&1 </dev/null & done; wait
[ "$(cat "$T"/twin? | grep -c 'Job twin is ready')" = 1 ] && [ "$(cat "$T"/twin? | grep -c '^Stopped: the job name twin is in use')" = 1 ]; ok two-at-once $?
# late.py: job.py that gets TERM right after its rename and right before its clean-up.
echo 'import os, runpy, shutil, sys; r, c, t = os.rename, shutil.rmtree, lambda: os.kill(os.getpid(), 15); os.rename = lambda *a: (r(*a), t()); shutil.rmtree = lambda *a, **k: (t(), c(*a, **k)); sys.argv = sys.argv[1:]; runpy.run_path(sys.argv[0], run_name="__main__")' >"$T/late.py"
# hit <signal> <check>: `new n1` gets the signal while its check runs, and TERM before its clean-up; the check makes $T/runs.
hit() {
  rm -f "$T/runs"; python3 "$T/late.py" "$J" new n1 --repo "$B" --job j --files src --check "$2" >/dev/null 2>&1 </dev/null & p=$!; for i in $(seq 100); do [ -e "$T/runs" ] && break; kill -0 $p 2>/dev/null || break; sleep 0.1; done
  [ -e "$T/runs" ] && [ ! -e "$W/n1" ]; ok "no-job-before-the-check-ended-$1" $?; for s in $1; do kill "-$s" $p; done; wait $p 2>/dev/null
}
for s in INT TERM HUP QUIT; do hit "$s" "touch '$T/runs'; sleep 3; false"; [ -z "$(ls -A "$W" | grep -e '^n1$' -e '^\.new-')" ]; ok "stopped-by-[$s]-leaves-nothing" $?; done
# What a stopped call leaves does not take the name: a child in a group of its own that writes on, and a call that is killed.
hit TERM "bash -c 'set -m; (for i in \$(seq 40); do mkdir -p \$PWD/z; sleep 0.05; done) & touch \"$T/runs\"; wait'; false"; sleep 1; [ ! -e "$W/n1" ]; ok a-child-that-writes-on-does-not-take-the-name $?
hit KILL "touch '$T/runs'; sleep 3; false"; [ ! -e "$W/n1" ]; ok a-killed-call-does-not-take-the-name $?
hit TERM "touch '$T/runs'; (sleep 3; echo 1 >'$T/late') & sleep 5; false"; sleep 4; [ ! -e "$T/late" ]; ok a-stop-ends-what-the-check-started $?
job new n1 --repo "$B" --job j --files src --check "echo 1 >src/try; $C"; want a-check-that-writes 2 "writes files that git sees (src/try)"; job new n1 --repo "$B" --job j --files src --check "mkdir .git/z; $C"; want the-name-is-free 0 "Job n1 is ready"; [ ! -e "$W/n1/work/.git/z" ] && [ ! -e "$W/n1-try" ]; ok the-check-was-tried-in-another-copy $?; rm -rf "$W/n1"
o=$(python3 "$T/late.py" "$J" new n1 --repo "$B" --job j --files src --check "$C" 2>&1 </dev/null); rc=$?; want a-stop-after-the-job-is-made-changes-nothing 0 "Path hook tried"; rm -rf "$W/n1"
no check-leaves-a-555-folder "writes files that git sees (ro/x)" --check 'mkdir ro; echo 1 >ro/x; chmod 555 ro; false'; no a-rename-that-fails-says-why "Permission denied" --check "chmod 555 '$W'; false"; chmod 755 "$W"
echo z >"$B/stray"; no stray-file "changes that are not committed (stray)"; rm "$B/stray"; echo z >>"$B/other.txt"; no changed-file "changes that are not committed (other.txt)"; git -C "$B" checkout -q other.txt
job new fix-b --repo "$B" --job j --files src --check "$C"; want name-in-use 2 "name fix-b is in use"; mkdir "$W/void"; job new void --repo "$B" --job j --files src --check "$C"; want an-empty-folder-has-the-name-too 2 "name void is in use"
git -C "$B" branch bridlework-n1; no branch-in-use "name n1 is in use"; git -C "$B" branch -q -D bridlework-n1
for n in ../x Fix f_x; do job new "$n" --repo "$B" --job j --files src --check "$C"; want "bad-name-[$n]" 2 "a job name is"; done
job new fix-c --repo "$B" --job j --files src/ to-come/ src --check "$C"; [ "$(tr "\n" " " <"$W/fix-c/scope.txt")" = "ticket=fix-c src/ to-come/ " ]; ok folders-with-a-slash $?
job new --repo "$B" --job j --files src --check "$C" -- -x; want bad-name-with-a-hyphen-first 2 "a job name is"
N=abcdefghijabcdefghijabcdefghijabcdefghij; job new "$N" --repo "$T/plain" --job j --files src --check "$C"; want name-of-40 2 "is not a git repo"; job new "${N}k" --repo "$T/plain" --job j --files src --check "$C"; want name-of-41 2 "a job name is"
export GIT_DIR=/nowhere; no the-callers-GIT_DIR-does-not-count "passes before any change" --check true; unset GIT_DIR
export HARNESS_X=1; job new env-1 --repo "$B" --job j --files src --check 'test -n "$HARNESS_X"'; want the-callers-HARNESS-names-do-not-count 0 "Job env-1 is ready."; unset HARNESS_X; git -C "$B" config user.name "in repo"; git -C "$B" config user.email repo; job new like-1 --repo "$B" --job j --files src --stays-green --check '[ "$(echo $(git remote; git config user.name; git config user.email))" = "in repo repo" ]'; want the-check-is-tried-in-a-copy-like-the-work-copy 0 "Job like-1 is ready."; [ "$(git -C "$W/like-1/work" remote; git -C "$W/like-1/work" config user.name)" = "in repo" ]; ok and-the-work-copy-is-like-that $?; git -C "$B" config --unset user.name; git -C "$B" config --unset user.email
mv "$HOOK" "$T/hook"; echo 'exit 0' >"$HOOK"; no guard-that-lets-all-through "the guard did not answer as it should"
echo 'echo "refused: the edit is outside the declared scope" >&2; exit 2' >"$HOOK"; no guard-that-refuses-all "the guard did not answer as it should"
echo 'case "$(cat)" in *path-map*) echo "no jq" >&2; exit 2;; esac' >"$HOOK"; no guard-that-refuses-for-another-reason "the guard did not answer as it should"; mv "$T/hook" "$HOOK"
mv "$HOME/bridlework/bin" "$T/off"; no no-engine "the engine is not at"; mv "$T/off" "$HOME/bridlework/bin"
mkdir "$B/Gates" && echo 1 >"$B/Gates/x" && git -C "$B" add -A && git -C "$B" commit -q -m gates
no own-gates 'has a folder "gates" of its own'
job check nope; want no-such-job 2 "there is no job named nope"
mkdir "$W/torn"; for s in x "{}" null; do echo "$s" >"$W/torn/job.json"; job check torn; want "torn-job-file-[$s]" 2 "its job.json cannot be read"; done
git config --global commit.cleanup strip; job new s1 --repo "$A" --job "#1 j" --files other.txt src/one.txt --check true --stays-green; want suite-that-is-green 0 "The check passes before the change"
grep -q '"both_ends": false' "$W/s1/work/gates/s1.json"; ok suite-runs-at-one-end $?
for f in other.txt src/one.txt; do echo 2 >>"$W/s1/work/$f"; done; git -C "$W/s1/work" commit -q -a -m x; git -C "$W/s1/work" checkout -q HEAD~1 other.txt; job check s1; want suite-stays-green-and-a-file-put-back-is-not-named 0 "PASSED: job s1. Changed: src/one.txt"
echo "job-test: PASS=$pass FAIL=$fail"
[ "$fail" = 0 ]
