#!/bin/bash
# ai-setup-test.sh <engine>: the four sh blocks of plugins/claude/AI-SETUP.md and its open, check and show lines, each in a new shell with a made-up HOME: blocks 1 and 2 and the three lines on a made-up release, blocks 3 and 4 on made-up folders with stand-in engines; `claude` is a stand-in. Some sentences of the page are looked for by their words.
# Changed in them: the R= line, the path of the repo, the O= line and, in one case, a word behind the block. The last line is ai-setup-test: PASS=<n> FAIL=<n>; exit 0 only with FAIL=0.
set -u
R=$(cd "$(dirname "$0")/../../../../../../" && pwd) || exit 2
T=$(cd "$(mktemp -d)" && pwd -P) || exit 2
trap 'rm -rf "$T"' EXIT
PAGE=$R/plugins/claude/AI-SETUP.md pass=0 fail=0 rc=0 o=
# The caller's own git settings are neither read nor written.
unset $(git rev-parse --local-env-vars) GIT_CONFIG_GLOBAL XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
ok() { if [ "$2" = 0 ]; then pass=$((pass + 1)); echo "PASS: $1"; else fail=$((fail + 1)); printf 'FAIL: %s (rc=%s)\n%s\n' "$1" "$rc" "$o"; fi; }
# block <n>: the n-th sh block of the page
block() { awk -v n="$1" '/^```sh$/ { k++; on = (k == n); next } /^```$/ { on = 0 } on' "$PAGE"; }
V=$(block 1 | sed -n 's/^V=//p')
case "$(uname -s)" in Darwin) TR=aarch64-apple-darwin SUM="shasum -a 256" ;; *) TR=x86_64-unknown-linux-gnu SUM=sha256sum ;; esac
G=bridlework-harness-claude-plugin-$V.tar.gz E=bridlework-harness-engine-$V-$TR
mkdir -p "$T/rel" "$T/p/bridlework-harness/plugins" "$T/p/$E" || exit 2
cp -R "$R/plugins/claude" "$T/p/bridlework-harness/plugins/claude" && cp "$1" "$T/p/$E/harness" || exit 2
release() {
  tar -czf "$T/rel/$G" -C "$T/p" bridlework-harness && tar -czf "$T/rel/$E.tar.gz" -C "$T/p" "$E" || exit 2
  (cd "$T/rel" && $SUM "$G" "$E.tar.gz" >SHA256SUMS && echo "0000  release-notes.md" >>SHA256SUMS)
}
release
block 1 | sed "s|^R=.*|R=file://$T/rel|" >"$T/install.sh"
# install <shell> <home>
install() { mkdir -p "$2"; o=$(HOME="$2" "$1" "$T/install.sh" 2>&1 </dev/null); rc=$?; }

for s in sh bash zsh; do
  command -v "$s" >/dev/null || continue
  install "$s" "$T/$s home"
  [ "$rc" = 0 ] && [ "${o##*$'\n'}" = "bridlework $V is installed in $T/$s home/bridlework" ]; ok "install-in-$s" $?
done
H="$T/bash home"
[ -f "$H/bridlework/plugins/claude/AI-SETUP.md" ]; ok page-is-in-the-download $?
echo mine >"$H/bridlework/mark"; install bash "$H"
[ "$rc" = 0 ] && [ -f "$(echo "$H"/bridlework.old-*/mark)" ] && [ ! -e "$H/bridlework/mark" ]; ok upgrade-keeps-the-old-one-beside $?
mkdir -p "$T/h2/bridlework"; install bash "$T/h2"; [ "$rc" != 0 ] && [[ "$o" == *"is something else. Nothing was changed." ]] && [ -z "$(ls "$T/h2/bridlework")" ]; ok a-folder-of-the-user-stays $?
mkdir "$T/other"; printf '#!/bin/sh\necho Other\n' >"$T/other/uname"; chmod +x "$T/other/uname"; PATH="$T/other:$PATH" install bash "$T/h5"
[ "$rc" != 0 ] && [ "$o" = "There is no download for this computer." ] && [ ! -e "$T/h5/bridlework" ]; ok another-kind-of-computer-is-refused $?

mkdir -p "$T/path/to/the repo/src"; cd "$T/path/to/the repo" || exit 2
export HOME="$H"
git config --global user.name tester; git config --global user.email tester
echo hullo >src/greeting.txt; git init -q -b main . && git add -A && git commit -q -m base; cd /
block 2 | sed "s|/path/to/the repo|$T/path/to/the repo|" >"$T/new.sh"
o=$(bash "$T/new.sh" 2>&1); rc=$?
[ "$rc" = 0 ] && [[ "$o" == *"Job fix-greeting is ready."* ]]; ok new-line-of-the-page $?
echo "$o" >"$T/new.out"
# The two lines the user is told, taken out of the page.
sed -n 's/^> `\(python3 .*\)`$/\1/p' "$PAGE" >"$T/said"
[ "$(wc -l <"$T/said" | tr -d ' ')" = 2 ]; ok page-tells-two-lines $?
mkdir "$T/bin" && printf '#!/bin/sh\necho "opened in $(pwd)"\n' >"$T/bin/claude" && chmod 755 "$T/bin/claude"
o=$(PATH="$T/bin:$PATH" bash -c "$(sed -n 1p "$T/said")" 2>&1); rc=$?
[ "$rc" = 0 ] && [ "$o" = "opened in $H/bridlework-jobs/fix-greeting/work" ]; ok open-line-of-the-page $?
echo hello >"$H/bridlework-jobs/fix-greeting/work/src/greeting.txt"
o=$(bash -c "$(sed -n 2p "$T/said")" 2>&1); rc=$?
[ "$rc" = 0 ] && [[ "$o" == PASSED* ]]; ok check-line-of-the-page $?

# The line of the page that shows the change of a passed job.
c=$(sed -n 's/.*show your user the change: `\([^`]*\)`.*/\1/p' "$PAGE" | sed "s|/path/to/the repo|$T/path/to/the repo|")
o=$(bash -c "$c" 2>&1); rc=$?
[ "$rc" = 0 ] && [[ "$o" == *$'\n+hello'* ]]; ok show-line-of-the-page $?
# `new` prints the open and check lines with the full path of job.py.
o=$(cat "$T/new.out"); [[ "$o" == *"$H/bridlework/plugins/claude/job.py' open fix-greeting"* && "$o" == *"$H/bridlework/plugins/claude/job.py' check fix-greeting"* ]]; ok new-prints-full-paths $?
# says <case> <section> <words>: the section holds the words
says() { o=$(sed -n "/^## $2\./,/^## $(($2 + 1))\./p" "$PAGE" | tr '\n' ' ' | tr -s ' '); [[ "$o" == *"$3"* ]]; ok "$1" $?; }
says git-name-is-asked-for 2 'config user.name` or the same with `user.email` prints nothing, ask your user for the missing one; never make one up. Ask too where to set it: for all their repos (`git config --global`) or for this one (`git -C "<folder>" config`).'
says one-closing-text 4 'After a first install, in these words (after an upgrade, use those of section 7 instead):'
says full-path-lines 4 '`new` prints both lines with the full path of the tool: use those where `~` does not work.'
says limits-are-told-with-the-open-line 6 'With the `open` line, tell your user this too:'
says refused-removal-goes-to-the-user 7 'If your rules refuse the removal, give your user that block, path filled in, to run. Try no other way, and say that the old folder still stands until that block has said `Removed`.'
says an-earlier-yes-does-not-count 7 'A wish or a yes from before the list does not count.'
says own-files-go-with-the-folder 7 'say that files of their own in that folder go with it, and ask for each folder by itself'
says report-leaves-out 7 'no names, e-mail, folder paths, repo names, keys, code or job text, also not inside an error you quote.'
says report-shows-the-account 7 'where it shows their GitHub account name; do not send it yourself.'

cp "$T/rel/$G" "$T/good"; printf x >>"$T/rel/$G"; install bash "$T/h3"; mv "$T/good" "$T/rel/$G"
[ "$rc" != 0 ] && [ ! -e "$T/h3/bridlework" ]; ok changed-plugin-is-not-installed $?
cp "$T/rel/$E.tar.gz" "$T/good"; printf x >>"$T/rel/$E.tar.gz"; install bash "$T/h3"
[ "$rc" != 0 ] && [ ! -e "$T/h3/bridlework" ]; ok changed-engine-is-not-installed $?
# The same with a word behind the block, where set -e would not stop it.
cp "$T/install.sh" "$T/i"; sed '$s/$/ || true/' "$T/i" >"$T/install.sh"; install bash "$T/h3"; mv "$T/i" "$T/install.sh"; [ ! -e "$T/h3/bridlework" ]; ok nor-with-a-word-behind-the-block $?
grep -v "$G" "$T/rel/SHA256SUMS" >"$T/s"; cp "$T/s" "$T/rel/SHA256SUMS"; cp "$T/good" "$T/rel/$E.tar.gz"; install bash "$T/h4"
[ "$rc" != 0 ] && [ ! -e "$T/h4/bridlework" ]; ok download-with-no-checksum-is-not-installed $?
for f in job.py AI-SETUP.md; do
  mv "$T/p/bridlework-harness/plugins/claude/$f" "$T/f"; release; install bash "$T/h6"; mv "$T/f" "$T/p/bridlework-harness/plugins/claude/$f"
  [ "$rc" != 0 ] && [ "${o##*$'\n'}" = "Release $V does not hold this setup." ] && [ ! -e "$T/h6/bridlework" ]; ok "release-without-$f-is-refused" $?
done
printf '#!/bin/sh\nexit 1\n' >"$T/p/$E/harness"; release; install bash "$H"
[ "$rc" != 0 ] && "$H/bridlework/bin/harness" --version >/dev/null && [ "$(ls -d "$H"/bridlework.old-* | wc -l | tr -d ' ')" = 1 ]; ok engine-that-does-not-start-leaves-the-older-install $?

# Section 7: block 3 lists the old folders, block 4 removes the one folder that its O= line names.
# eng <folder> <version>
eng() { mkdir -p "$1/bin" && printf '#!/bin/sh\necho harness %s\n' "$2" >"$1/bin/harness" && chmod 755 "$1/bin/harness"; }
snap() { (cd "$H" && find . | LC_ALL=C sort && find . -type f -exec cksum {} + | LC_ALL=C sort) 2>/dev/null; }
OLD=bridlework.old-20270101000000 TWO=bridlework.old-20270102000000
# old <name of the case>: a made-up HOME with the new version, jobs, work of the user and one old folder
old() {
  H="$T/$s $1"; export HOME="$H"; mkdir -p "$H/bridlework-jobs/j" "$H/bridlework-mine"; echo x >"$H/bridlework-jobs/j/f"; echo y >"$H/bridlework-mine/f"
  eng "$H/bridlework" 9.9.9; eng "$H/$OLD" 0.0.1
}
# remove <path for the O= line>
remove() { o=$(cd "$H" && block 4 | sed "s|^O=.*|O=\"$1\"|" | "$s" 2>&1); rc=$?; }
# gone <case> <folder>: that folder is removed and nothing else
gone() {
  before=$(snap | grep -v -e "\./$2\$" -e "\./$2/"); remove "\$HOME/$2"
  [ "$rc" = 0 ] && [[ "$o" == "Removed $H/$2"$'\n'"harness 9.9.9" ]] && [ ! -e "$H/$2" ] && [ "$(snap)" = "$before" ]; ok "$s-$1" $?
}
# stays <case> <path> <sentence>: refused with that sentence, all as before
stays() {
  before=$(snap); remove "$2"
  [ "$rc" != 0 ] && [[ "$o" == *"$3 Nothing was removed." ]] && [ "$(snap)" = "$before" ]; ok "$s-$1" $?
}
# The page names the two conditions before the block that removes, and tells the AI not to send the report.
o=$(sed -n '/^## 7/,$p' "$PAGE" | grep -o -e 'only after both of these' -e 'made after the upgrade has `PASSED`' -e 'said yes to that one folder' -e '^rm -rf "$O"' -e 'a public page' -e 'do not send it yourself' | tr '\n' ';')
[ "$o" = 'only after both of these;made after the upgrade has `PASSED`;said yes to that one folder;rm -rf "$O";a public page;do not send it yourself;' ]; ok page-asks-before-it-removes $?
for s in sh bash zsh; do
  command -v "$s" >/dev/null || continue
  old plain; gone plain "$OLD"
  old hand; eng "$H/bridlework.old" 0.0.2; gone by-hand bridlework.old
  old two; eng "$H/$TWO" 0.0.2; eng "$H/bridlework.old" 0.0.3; ln -s "$H/bridlework-mine" "$H/bridlework.old-3"
  ln -s "$H" "$H-link"; before=$(snap); o=$(block 3 | HOME="$H-link" "$s" 2>&1); rc=$?; o=${o//"$H-link"/$H}
  [[ "$o" == *"$H/bridlework.old: harness 0.0.3, "* && "$o" == *"$H/$OLD: harness 0.0.1, "* && "$o" == *"$H/$TWO: harness 0.0.2, "* && "$o" == *"$H/bridlework.old-3: a link or a file. Leave it."* && "$o" == *$'\n'"harness 9.9.9" ]] && [ "$(snap)" = "$before" ]; ok "$s-list" $?
  gone one-of-two "$TWO"
  for n in bridlework bridlework-jobs "$OLD/../bridlework-jobs" "$OLD/" "/$OLD" "${OLD%0}" "${OLD}0" "$OLD-mine" bridlework.older "bridlework-mine/$OLD"; do
    eng "$H/$n" 0.0.4; stays "$n" "\$HOME/$n" "is not an old bridlework folder in your home folder."
  done
  old link; mv "$H/$OLD" "$H/real"; ln -s "$H/real" "$H/$OLD"; stays link "\$HOME/$OLD" "$H/$OLD is a link or holds no engine."
  old noengine; mv "$H/$OLD/bin/harness" "$H/$OLD/bin/other"; stays no-engine "\$HOME/$OLD" "$H/$OLD is a link or holds no engine."
  # The new version, its bin folder or its engine leads into the old folder.
  for n in "" /bin /bin/harness; do
    old "inuse$n"; mv "$H/bridlework$n" "$H/away"; ln -s "$H/$OLD$n" "$H/bridlework$n"; stays "in-use$n" "\$HOME/$OLD" "is a link or holds one, so it may need $H/$OLD."
  done
  old broken; echo "exit 1" >>"$H/bridlework/bin/harness"; stays new-version-does-not-start "\$HOME/$OLD" "There is no working $H/bridlework to keep."
  old git; mkdir -p "$H/$OLD/src/.git"; stays git-repo-inside "\$HOME/$OLD" "holds a git repo or cannot be read whole."
  old gitfile; mkdir "$H/$OLD/src"; echo "gitdir: x" >"$H/$OLD/src/.git"; stays git-file-inside "\$HOME/$OLD" "holds a git repo or cannot be read whole."
  # root reads each folder
  [ "$(id -u)" = 0 ] || { old closed; mkdir -m 0 "$H/$OLD/x"; stays closed-folder-inside "\$HOME/$OLD" "holds a git repo or cannot be read whole."; }
done
echo "ai-setup-test: PASS=$pass FAIL=$fail"
[ "$fail" = 0 ]
