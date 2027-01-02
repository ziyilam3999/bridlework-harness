#!/bin/bash
# job-test.sh <engine>: plugins/claude/job.py in a made-up install, a new HOME and made-up repos.
# A PASS: or FAIL: line per arm; a whole run ends with job-test: PASS=<n> FAIL=<n>; exit 0 only with FAIL=0.
set -u
R=$(cd "$(dirname "$0")/../../../../../../" && pwd) || exit 2
T=$(cd "$(mktemp -d)" && pwd -P) || exit 2
trap 'chmod -R u+w "$T" 2>/dev/null; rm -rf "$T"' EXIT
mkdir -p "$T/a home/bridlework/bin" "$T/a home/bridlework/plugins" "$T/bin" "$T/plain" || exit 2
cp "$1" "$T/a home/bridlework/bin/harness" && cp -R "$R/plugins/claude" "$T/a home/bridlework/plugins/claude" || exit 2
export HOME="$T/a home" GIT_CONFIG_NOSYSTEM=1 PYTHONDONTWRITEBYTECODE=1  # the python of macOS keeps its bytecode in HOME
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
# remove: a job is kept while neither the commit checked out in its repo nor a result merged there holds its work
M="$T/m"; repo "$M"; echo '*.out' >"$M/.gitignore"; echo 1 >"$M/held.out"; git -C "$M" add -A; git -C "$M" add -f held.out; git -C "$M" commit -q -m more; git -C "$M" tag v "$(git -C "$M" commit-tree "HEAD^{tree}" -m v)"
job new rm-1 --repo "$M" --job j --files src --check "$C"; want new-says-branch-and-commit 0 "It starts from branch main, commit $(git -C "$M" rev-parse HEAD | cut -c1-12)."
K="$W/rm-1/work"
# kept <arm> <words>
kept() { job remove rm-1; want "$1" 2 "$2"; [ -f "$W/rm-1/job.json" ] && [ -d "$K/src" ]; ok "$1-job-is-there" $?; }
echo two >"$K/src/one.txt"; kept remove-with-an-edit "src/one.txt is not as in the commit checked out"; git -C "$K" diff --cached --quiet; ok remove-leaves-the-index $?
git -C "$K" commit -q -a -m w; kept remove-with-a-commit "src/one.txt is not as in"
git -C "$K" checkout -q HEAD~1 src/one.txt; kept remove-with-a-commit-undone-in-the-files "src/one.txt is not as in"
git -C "$K" reset -q --mixed HEAD~1; echo n >"$K/src/new"; kept remove-with-a-new-file "src/new is not as in"; mv "$K/src/new" "$T/n1f"
echo n >"$K/stray"; kept remove-with-a-file-outside-the-list "stray is not as in"; mv "$K/stray" "$T/n2f"
mkdir "$K/:"; echo n >"$K/:/src"; kept remove-with-an-odd-name ":/src is not as in"; mv "$K/:" "$T/n4f"
echo n >"$K/src/a.out"; kept remove-with-an-ignored-file "a listed file that git ignores"
echo x >"$T/deny"; chmod 0 "$T/deny"; git config --global core.excludesFile "$T/deny"; kept remove-with-an-ignored-file-and-a-warning-of-git "a listed file that git ignores"; git config --global --unset core.excludesFile; git -C "$K" add -N -f src/a.out; kept remove-with-an-ignored-file-named-to-git "a listed file that git ignores"; git -C "$K" reset -q; mv "$K/src/a.out" "$T/n3f"
echo n >"$K/n.out"; git -C "$K" add -N -f n.out; kept remove-with-an-unlisted-ignored-file-named-to-git "that it ignores or that is gone: n.out"; git -C "$K" update-index --skip-worktree n.out; kept remove-with-such-a-file-and-a-flag "that it ignores or that is gone: n.out"; rm "$K/n.out"; kept remove-with-such-a-file-gone "that it ignores or that is gone: n.out"; git -C "$K" reset -q
echo n >"$K/plan"; git -C "$K" add -N plan; echo plan >"$K/.git/info/exclude"; kept remove-with-a-file-named-to-git-and-ignored-later "that it ignores or that is gone: plan"; git -C "$K" reset -q; mv "$K/plan" "$T/n8f"
git -C "$M" rm -q --cached held.out; git -C "$M" commit -q -m h; git -C "$K" rm -q --cached held.out; echo 2 >"$K/held.out"; kept remove-with-an-edit-in-a-file-taken-from-git "that it ignores or that is gone: held.out"; git -C "$M" reset -q HEAD~1; echo 1 >"$K/held.out"; git -C "$K" reset -q
for f in "$M" "$K"; do echo 1 >"$f/src/b.out"; git -C "$f" add -f src/b.out; done; git -C "$M" commit -q -m b; echo 2 >"$K/src/b.out"; kept remove-with-an-ignored-file-staged-and-edited "src/b.out is not as in"; git -C "$K" reset -q; mv "$K/src/b.out" "$T/n7f"
git clone -q "$M" "$K/src/nest"; kept remove-with-a-repo-inside "src/nest is not as in the commit checked out"; mv "$K/src/nest" "$T/n9f"
S=$(git -C "$M" rev-parse HEAD); for f in "$M" "$K"; do git -C "$f" update-index --add --cacheinfo "160000,$S,src/sub"; git -C "$f" commit -q -m sub; done; mkdir "$K/src/sub"; kept remove-with-a-submodule "src/sub is a git submodule"; echo s >"$K/src/one.txt"; kept remove-with-a-submodule-and-an-edit "src/one.txt, src/sub is not as in"; echo one >"$K/src/one.txt"; for f in "$M" "$K"; do git -C "$f" reset -q HEAD~1; done
echo s >"$K/src/one.txt"; git -C "$K" stash -q; kept remove-with-a-stash "a stash or another branch"; git -C "$K" stash drop -q
echo s >"$K/src/one.txt"; GIT_SEQUENCE_EDITOR='echo break >' git -C "$K" rebase -q -i --autostash HEAD >/dev/null 2>&1; kept remove-with-a-rebase-under-way ".git/rebase-merge is there"; git -C "$K" rebase --abort >/dev/null 2>&1
git -C "$K" merge -q --autostash --no-ff --no-commit "$(git -C "$K" commit-tree "HEAD^{tree}" -p HEAD -m m)" >/dev/null 2>&1; kept remove-with-a-merge-under-way ".git/MERGE_AUTOSTASH is there"; git -C "$K" merge --abort; echo one >"$K/src/one.txt"; git -C "$K" merge -q --no-ff --no-commit "$(git -C "$K" commit-tree "HEAD^{tree}" -p HEAD -m m)" >/dev/null 2>&1; kept remove-with-a-merge-and-nothing-put-away ".git/MERGE_HEAD is there"; git -C "$K" merge --abort
printf 'From x Mon Sep 17 00:00:00 2001\nFrom: t <t>\nSubject: s\n\nx\n' | git -C "$K" am >/dev/null 2>&1; kept remove-with-an-am-under-way ".git/rebase-apply is there"; git -C "$K" am --abort >/dev/null 2>&1
git -C "$K" checkout -q -b side; echo s >"$K/src/one.txt"; git -C "$K" commit -q -a -m s; git -C "$K" checkout -q main; kept remove-with-another-branch "a stash or another branch"; git -C "$K" branch -q -D side
chmod +x "$K/src/one.txt"; kept remove-with-a-mode-change "src/one.txt is not as in"; git -C "$K" config core.fileMode false; kept remove-with-a-mode-change-git-was-told-to-skip "src/one.txt is not as in"; git -C "$K" config core.fileMode true; mv "$K/src/one.txt" "$T/n5f"; kept remove-with-a-deleted-file "src/one.txt is not as in"; chmod -x "$T/n5f"; mv "$T/n5f" "$K/src/one.txt"
git -C "$K" update-index --assume-unchanged src/one.txt; echo s >"$K/src/one.txt"; kept remove-with-an-edit-git-was-told-to-skip "src/one.txt is not as in"; git -C "$K" update-index --no-assume-unchanged src/one.txt
git -C "$K" sparse-checkout set a-gates gates; mkdir -p "$K/src"; echo s >"$K/src/one.txt"; kept remove-with-an-edit-outside-a-sparse-set "src/one.txt is not as in"; echo one >"$K/src/one.txt"; git -C "$K" sparse-checkout disable
cp -R "$K" "$T/else"; git -C "$K" config core.worktree "$T/else"; echo s >"$K/src/one.txt"; kept remove-with-the-work-tree-set-elsewhere "src/one.txt is not as in"; git -C "$K" config --unset core.worktree
echo s >"$K/src/one.txt"; git -C "$K" add -A; echo one >"$K/src/one.txt"; kept remove-with-a-staged-edit "src/one.txt is not as in"; git -C "$K" reset -q
git -C "$K" checkout -q --detach; echo s >"$K/src/one.txt"; git -C "$K" commit -q -a -m s; git -C "$K" tag t1; git -C "$K" checkout -q main; kept remove-with-a-tag "a stash or another branch, tag or work tree"; git -C "$K" tag -d t1 >/dev/null
git -C "$K" worktree add -q --detach "$T/wt"; echo s >"$T/wt/src/one.txt"; kept remove-with-an-edit-in-a-linked-work-tree ".git/worktrees is there"; git -C "$T/wt" checkout -q src/one.txt; git -C "$T/wt" commit -q --allow-empty -m s; kept remove-with-another-work-tree "a stash or another branch, tag or work tree"; git -C "$K" worktree remove "$T/wt"
[ "$(id -u)" = 0 ] || for m in 0 333 555 666; do mkdir -m "$m" "$K/shut"; kept "remove-with-a-folder-of-mode-$m" "a folder in it cannot be read or changed: $K/shut"; rmdir "$K/shut"; done
echo two >"$K/src/one.txt"; job check rm-1; want remove-job-passes 0 "PASSED"; kept remove-passed-and-not-merged "src/one.txt is not as in"
P=$(git -C "$K" rev-parse HEAD); git -C "$K" reset -q --hard HEAD~1; kept remove-passed-and-reset-away "src/one.txt is not as in"; git -C "$K" reset -q --hard "$P"
git -C "$M" merge -q --squash bridlework-rm-1 && git -C "$M" commit -q -m squashed
job remove rm-1; want remove-after-a-squash-merge 0 "Removed job rm-1."; [ ! -e "$W/rm-1" ] && git -C "$M" rev-parse -q --verify bridlework-rm-1 >/dev/null; ok the-job-is-gone-and-the-branch-stays $?
job new rm-3 --repo "$M" --job j --files src --check "test -e src/three"; echo 3 >"$W/rm-3/work/src/three"; job check rm-3; git -C "$M" merge -q bridlework-rm-3; echo 4 >"$M/src/three"; echo 5 >"$M/src/five"; git -C "$M" add -A; git -C "$M" commit -q -m later
cp "$M/src/five" "$W/rm-3/work/src/five"; job remove rm-3; want remove-with-files-of-two-commits 2 "taken together, src/five, src/three is not as in"; echo 5 >"$W/rm-3/work/src/three"; job remove rm-3; want remove-merged-and-edited-again 2 "src/five, src/three is not as in"; mv "$W/rm-3/work/src/five" "$T/n6f"; echo 3 >"$W/rm-3/work/src/three"; echo 1 >"$W/rm-3/work/unlisted.out"; ln -s /usr "$W/rm-3/work/way.out"
job remove rm-3; want remove-merged-and-the-repo-went-on 0 "Removed job rm-3."
job new rm-4 --repo "$M" --job j --files src --check "sleep 1; test -e src/four"; for f in "$M" "$W/rm-4/work"; do echo 4 >"$f/src/four"; done; git -C "$M" add -A; git -C "$M" commit -q -m four
python3 "$J" check rm-4 >"$T/o4" 2>&1 & p=$!; for i in $(seq 100); do [ -e "$W/rm-4/lock" ] && break; sleep 0.1; done; sleep 0.3; job remove rm-4; want remove-beside-a-check 0 "Removed job rm-4."; wait $p; grep -q "^PASSED: job rm-4" "$T/o4"; ok remove-waits-for-the-check $?
job new rm-5 --repo "$M" --job j --files src --check true --stays-green; for f in "$M" "$W/rm-5/work"; do git -C "$f" rm -q held.out; echo 6 >"$f/src/six"; git -C "$f" add -A; done; git -C "$M" commit -q -m six; rm "$W/rm-5/work/src/six"
git config --global core.excludesFile "$T/deny"; job remove rm-5; want remove-with-files-deleted-after-git-add-and-a-warning-of-git 0 "Removed job rm-5."; git config --global --unset core.excludesFile
git -C "$M" checkout -q --detach; git -C "$M" tag -d v >/dev/null
job new rm-2 --repo "$M" --job j --files src --check true --stays-green; want new-on-a-detached-head 0 "It starts from no branch (detached HEAD), commit "
git -C "$M" checkout -q main; mv "$W/rm-2" "$T/rm-2"; ln -s "$T/rm-2" "$W/rm-2"; job remove rm-2; want remove-a-link 2 "is a link"; [ -f "$T/rm-2/job.json" ]; ok the-linked-job-is-there $?; rm "$W/rm-2"; mv "$T/rm-2" "$W/rm-2"
mv "$M" "$M.away"; job remove rm-2; want remove-an-unused-job-with-its-repo-gone 0 "Removed job rm-2."; [ ! -e "$W/rm-2" ]; ok the-unused-job-is-gone $?
job remove rm-2; want remove-no-such-job 2 "there is no job named rm-2"
job remove ../x; want remove-bad-name 2 "a job name is"
# remove-old: old makes a home folder with the new version, jobs, work of the user and one old folder; some arms change it
OLD=bridlework.old-20270101000000 TWO=bridlework.old-20280913145600
# eng <folder> <version>: a stand-in engine
eng() { mkdir -p "$1/bin" && printf '#!/bin/sh\necho harness %s\n' "$2" >"$1/bin/harness" && chmod 755 "$1/bin/harness"; }
old() {
  H="$T/old $1"; mkdir -p "$H/bridlework-jobs/j" "$H/bridlework-mine"; echo x >"$H/bridlework-jobs/j/f"; echo y >"$H/bridlework-mine/f"
  eng "$H/bridlework" 9.9.9; eng "$H/$OLD" 0.0.1
}
remove_old() { o=$(cd "$H" && HOME="${HOME_IS-$H}" python3 "$J" remove-old "$@" 2>&1 </dev/null); rc=$?; }
snap() { (cd "$H" && find . | LC_ALL=C sort && find . -type f -exec cksum {} + | LC_ALL=C sort) 2>/dev/null; }
# gone <arm> <folder>: that folder is removed and nothing else
gone() {
  before=$(snap | grep -v -e "\./$2\$" -e "\./$2/"); remove_old "$H/$2"
  [ "$rc" = 0 ] && [ "$o" = "Removed $H/$2"$'\n'"harness 9.9.9" ] && [ ! -e "$H/$2" ] && [ "$(snap)" = "$before" ]; ok "old-$1" $?
}
# stays <arm> <path> <sentence>: refused with that sentence, all as before
stays() { before=$(snap); remove_old "$2"; [ "$rc" = 2 ] && [[ "$o" == *"$3 Nothing was removed." ]] && [ "$(snap)" = "$before" ]; ok "old-$1" $?; }
old plain; gone plain "$OLD"
old two; eng "$H/$TWO" 0.0.2; eng "$H/bridlework.old" 0.0.3; ln -s "$H/bridlework-mine" "$H/bridlework.old-3"; before=$(snap); remove_old
[ "$rc" = 0 ] && [[ "$o" == "$H/bridlework.old: harness 0.0.3, "[0-9]*$'\n'"$H/$OLD: harness 0.0.1, "[0-9]*$'\n'"$H/$TWO: harness 0.0.2, "[0-9]*$'\n'"$H/bridlework.old-3: a link or a file. Leave it."$'\n'"harness 9.9.9" ]] && [ "$(snap)" = "$before" ]; ok old-list $?
gone one-of-three "$TWO"; gone by-hand bridlework.old
N="is not the path of an old bridlework folder: ~/bridlework.old or ~/bridlework.old-<14 digits>, written out in full, with no slash at its end."
for n in bridlework bridlework-jobs "$OLD/../bridlework-jobs" "$OLD/" "/$OLD" "${OLD%0}" "${OLD}0" "${OLD%0}x" bridlework-old bridlework.older "$OLD-mine" "$OLD mine" 'bridlework.old*' "bridlework-mine/$OLD"; do eng "$H/$n" 0.0.4; stays "[$n]" "$H/$n" "$N"; done
stays empty-path "" "$N"; stays path-from-here "$OLD" "$N"
before=$(snap); remove_old "$H/$OLD" "$H/$TWO"; [ "$rc" = 2 ] && [ "$(snap)" = "$before" ]; ok old-two-paths $?
HOME_IS=; remove_old; [ "$rc" = 2 ] && [[ "$o" == *"HOME names no home folder."* ]]; ok old-empty-HOME $?; HOME_IS=.; stays HOME-from-here "./$OLD" "HOME names no home folder."; unset HOME_IS
old other; stays home-of-another "$T/old two/$OLD" "$N"
old link; mv "$H/$OLD" "$H/real"; ln -s "$H/real" "$H/$OLD"; stays link "$H/$OLD" "is a link or holds no engine."; stays link-with-a-slash "$H/$OLD/" "$N"
old noengine; mv "$H/$OLD/bin/harness" "$H/$OLD/bin/other"; mkdir "$H/$OLD/bin/harness"; stays no-engine "$H/$OLD" "is a link or holds no engine."
old owner; before=$(snap); o=$(HOME="$H" python3 -c 'import os, runpy, sys; os.geteuid = lambda: 4242; sys.argv = sys.argv[1:]; runpy.run_path(sys.argv[0], run_name="__main__")' "$J" remove-old "$H/$OLD" 2>&1); rc=$?
[ "$rc" = 2 ] && [[ "$o" == *"belongs to another user. Nothing was removed." ]] && [ "$(snap)" = "$before" ]; ok old-of-another-user $?
# The new version, its bin folder or its engine leads into the old folder.
for n in "" /bin /bin/harness; do old "inuse$n"; mv "$H/bridlework$n" "$H/away"; ln -s "$H/$OLD$n" "$H/bridlework$n"; stays "in-use[$n]" "$H/$OLD" "is a link or holds one, so it may need $H/$OLD."; done
old broken; echo "exit 1" >>"$H/bridlework/bin/harness"; stays new-version-does-not-start "$H/$OLD" "There is no working $H/bridlework to keep."
old none; mv "$H/bridlework" "$H/away"; stays no-new-version "$H/$OLD" "There is no working $H/bridlework to keep."
old whole; mv "$H/bridlework-mine" "$H/away"; ln -s "$OLD" "$H/bridlework-mine"; stays a-link-to-the-folder-itself "$H/$OLD" "$H/bridlework-mine leads into $H/$OLD."
old file; mv "$H/bridlework" "$H/away"; echo x >"$H/bridlework"; stays a-file-in-place-of-the-new-version "$H/$OLD" "There is no working $H/bridlework to keep."
old git; mkdir -p "$H/$OLD/src/.git"; stays git-repo-inside "$H/$OLD" "holds a git repo or cannot be read whole."
old gitfile; mkdir "$H/$OLD/src"; echo "gitdir: x" >"$H/$OLD/src/.git"; stays git-file-inside "$H/$OLD" "holds a git repo or cannot be read whole."
for n in .GIT kept.git; do old "repo$n"; mkdir -p "$H/$OLD/src/$n"; stays "git-repo-named-[$n]" "$H/$OLD" "holds a git repo or cannot be read whole."; done
for n in bridlework-jobs bridlework-mine; do old "lead $n"; mv "$H/$n" "$H/$OLD/$n"; ln -s "$OLD/$n" "$H/$n"; ln -s "$H" "$H way"; H="$H way"; stays "[$n]-leads-into-it" "$H/$OLD" "$H/$n leads into $H/$OLD."; done
# A link inside goes, what it leads to stays; a link that takes the folder's place after the look at it is not followed.
old inner; ln -s "$H/bridlework-mine" "$H/$OLD/way"; gone link-inside "$OLD"
old swap; printf 'mv "%s" "%s"; ln -s "%s" "%s"\n' "$H/$OLD" "$H/real" "$H/real" "$H/$OLD" >>"$H/bridlework/bin/harness"; remove_old "$H/$OLD"
[ "$rc" = 2 ] && [[ "$o" == *"did not finish"* ]] && [ -L "$H/$OLD" ] && [ -f "$H/real/bin/harness" ]; ok old-a-link-put-there-meanwhile $?
# root reads and removes all
[ "$(id -u)" = 0 ] || {
  old closed; mkdir -m 0 "$H/$OLD/x"; stays closed-folder-inside "$H/$OLD" "holds a git repo or cannot be read whole."
  old shut; mkdir -m 0 "$H/bridlework/x"; stays new-version-that-cannot-be-read "$H/$OLD" "Permission denied: '$H/bridlework/x'."
  old stuck; mkdir "$H/$OLD/x"; : >"$H/$OLD/x/f"; chmod 555 "$H/$OLD/x"; remove_old "$H/$OLD"; [ "$rc" = 2 ] && [[ "$o" == *"did not finish, part of it may still be there"* ]] && [ -e "$H/$OLD/x/f" ]; ok old-a-removal-that-fails-says-so $?
}
echo "job-test: PASS=$pass FAIL=$fail"
[ "$fail" = 0 ]
