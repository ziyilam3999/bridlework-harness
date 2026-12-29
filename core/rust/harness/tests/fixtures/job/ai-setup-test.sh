#!/bin/bash
# ai-setup-test.sh <engine>: the two sh blocks of plugins/claude/AI-SETUP.md and its open and check lines, each in a new shell with a made-up HOME, on a made-up release; `claude` is a stand-in.
# Changed in them: the R= line, the path of the repo and, in one case, a word behind the block. The last line is ai-setup-test: PASS=<n> FAIL=<n>; exit 0 only with FAIL=0.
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
# The two lines the user is told, taken out of the page.
sed -n 's/^> `\(python3 .*\)`$/\1/p' "$PAGE" >"$T/said"
[ "$(wc -l <"$T/said" | tr -d ' ')" = 2 ]; ok page-tells-two-lines $?
mkdir "$T/bin" && printf '#!/bin/sh\necho "opened in $(pwd)"\n' >"$T/bin/claude" && chmod 755 "$T/bin/claude"
o=$(PATH="$T/bin:$PATH" bash -c "$(sed -n 1p "$T/said")" 2>&1); rc=$?
[ "$rc" = 0 ] && [ "$o" = "opened in $H/bridlework-jobs/fix-greeting/work" ]; ok open-line-of-the-page $?
echo hello >"$H/bridlework-jobs/fix-greeting/work/src/greeting.txt"
o=$(bash -c "$(sed -n 2p "$T/said")" 2>&1); rc=$?
[ "$rc" = 0 ] && [[ "$o" == PASSED* ]]; ok check-line-of-the-page $?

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
echo "ai-setup-test: PASS=$pass FAIL=$fail"
[ "$fail" = 0 ]
