#!/usr/bin/env bash
# Test for the PATH step at the top of bw: made-up folders and a stub engine that prints the PATH it got.
set -uo pipefail; HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd); BW=$HERE/bw
T=$(mktemp -d "${TMPDIR:-/tmp}/path-once-test.XXXXXX") && [ -d "$T" ] || { echo "mktemp failed"; exit 2; }
T=$(cd "$T" && pwd -P); trap 'chmod -R u+w "$T" 2>/dev/null; rm -rf "$T"' EXIT
PASS=0; FAIL=0; MISS=; ARM=
arm() { ARM=$1; MISS=; }
want() { local d=$1; shift; "$@" > /dev/null 2>&1 || MISS="$MISS [$d]"; }
end() { if [ -z "$MISS" ]; then PASS=$((PASS+1)); echo "PASS $ARM"; else FAIL=$((FAIL+1)); echo "FAIL $ARM$MISS"; fi; }
export HOME=$T/home BW_CONF=$T/bw.conf
mkdir -p "$HOME"; printf 'ENGINE=%s/engine.sh\nPLUGIN_DIR=%s/plug\nHOST=%s/host\nHARNESS_CONFIG=%s/h.yaml\nSTATE_ROOT=%s/state\n' "$T" "$T" "$T" "$T" "$T" > "$BW_CONF"
printf '#!/bin/sh\nprintf "%%s\\n" "$PATH"\ncommand -v rm\ncommand -v ptool\nexit 0\n' > "$T/engine.sh"; chmod +x "$T/engine.sh"
SYS=/usr/bin:/bin  # dirname, sed and the like; bw starts dirname and basename before it reads its config
# run <PATH>: bw lanes under /bin/bash; RC its exit, GOT the PATH the engine got, RM and PT the rm and ptool it found
run() { RC=; GOT=; RM=; PT=; PATH="$1" /bin/bash "$BW" lanes > "$T/o" 2>&1; RC=$?; GOT=$(sed -n 1p "$T/o"); RM=$(sed -n 2p "$T/o"); PT=$(sed -n 3p "$T/o"); }
# same <PATH without SYS> <PATH bw must hand on, without SYS>: each PATH ends in a colon, so SYS starts a new entry after it
same() { run "$1$SYS"; want "engine got <${GOT:-nothing}>, exit $RC" test "$RC:$GOT" = "0:$2$SYS"; }

arm repeats
same /a:/b:/a:/c:/b: /a:/b:/c:; same /a:/a:/a: /a:; same /a:/b:/c:/c: /a:/b:/c:; same /x:/X:/x: /x:/X:
end; arm space-star-slash
same "/a b/c d:/x y:/a b/c d:" "/a b/c d:/x y:"; same /x/yQz/w:/x/y*z/w:/x:/x/:/x:/x/y*z/w: /x/yQz/w:/x/y*z/w:/x:/x/:; same /x/:/x: /x/:/x:
end; arm empty-entry
run "$SYS:/a:"; want "trailing colon: engine got <$GOT>, exit $RC" test "$RC:$GOT" = "0:$SYS:/a:"; same :/a:/b: :/a:/b:; same /a::/b:/a:: /a::/b:; same :/a::/b: :/a:/b:; C=:; same "$C$C/a$C$C$C" "$C/a$C"; same /a:/b:/a: /a:/b:
end; arm guard-rm-first
mkdir "$T/g" "$T/z" "$T/t"; printf '#!/bin/sh\necho guard\n' > "$T/g/rm"; printf '#!/bin/sh\necho other\n' > "$T/z/rm"
printf '#!/bin/sh\necho tool\n' > "$T/t/ptool"; chmod +x "$T/g/rm" "$T/z/rm" "$T/t/ptool"
run "$T/g:$T/f1:$T/f2:$T/z:$T/f3:$T/g:$T/f1:$T/t:$T/z:$T/g:$SYS"
want "rm is the guard rm, the first on PATH" test "$RC:$RM" = "0:$T/g/rm"; want "ptool found" test "$PT" = "$T/t/ptool"
IFS=: read -r -a E <<< "${GOT%%"$T/t:"*}"; want "folders tried before ptool fall from 7 to 5, got ${#E[@]}" test "${#E[@]}" = 5
end; arm left-alone
FN=$(sed -n '/^path_once() {/,/^}/p' "$BW"); want "path_once is read out of bw" test -n "$FN"
eval "$FN"; want "path_once is a function" test "$(type -t path_once)" = function
# the function alone: set -u holds here, so a bare $PATH of an unset PATH stops this test with an error and no last line
SAVE=$PATH; unset PATH; path_once; want "unset PATH: still unset" test -z "${PATH+set}"
PATH=; path_once; want "empty PATH stays empty" test -z "$PATH"; PATH=:::; path_once; want "colons only stay" test "$PATH" = :::
PATH=$'/a\n/b:/b:/c'; path_once; want "a line end in a folder name loses no later folder" test "$PATH" = $'/a\n/b:/b:/c'; PATH=$SAVE
want "nothing but set runs before path_once" test "$(sed -n '/^path_once$/q; /^path_once() {/,/^}/d; /^#/d; p' "$BW")" = "set -euo pipefail"
end
echo "path-once-test: PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
