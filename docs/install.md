# Install and upgrade

An AI that does this for somebody follows [AI-SETUP.md](../plugins/claude/AI-SETUP.md) and not this guide. By hand too, its
command `job.py new` is the short way to a job of your own.

This guide installs bridlework-harness on **Linux x86_64** and on an **Apple silicon Mac (arm64)**, then runs the example
ticket to prove the install works. Run the blocks in order, in one terminal window, and stop at the first block that shows
something else than its `Expected:` line. In the download block, error 404 means the release has no file for this machine,
or does not exist: then go to "Build from source" at the end. Every step is one shell block with a line under it that starts
with `Expected:` and says what you should see. The two blocks without such a line are not steps: run them only when the text
beside them applies. `ci/install-guide-smoke.sh` runs the step blocks against a locally built fake release and a scratch clone.

On Linux the downloaded engine needs glibc 2.34 or newer, for example Ubuntu 22.04 or Debian 12 (`ldd --version` shows yours).
On an older system it does not start.

Conventions in the `Expected:` lines: `exit N` is the exit code of the block (0 when absent), a `code` token must appear in
the output, a digits-only token must be a whole output line, and `×N` after a token means exactly N lines contain it.
To see the exit code, run `echo $?` right after the block, before any other command.

A block that makes a folder stops with an error such as `File exists` when something of that name is there, also from an
earlier try of yours, and changes nothing in it. Give the old folder another name and run the block again. To leave it where
it is, change the name in the guide instead (`DL=` in the download or upgrade-download block, `PREFIX=` in the vars or
source-build block, `W=` in the plugin block, `M=` in the own-files block), run that block, then the block that stopped if it is
another one. This does not work for `$PREFIX.new` and `$PREFIX.old`: give those another name. A new terminal window needs the
same names. To start again from the first block, open a new terminal window.

A release has exactly four assets: the plugin tarball, one engine tarball for Linux x86_64, one for Apple silicon Macs, and
`SHA256SUMS`. You download three of them: the engine for your machine and the other two. The example config and the
example project are not in those assets; the guide takes them from the tag's source archive.

## Install

Use these curl steps and not a web browser: macOS can block an engine that a browser downloaded, because it has no Apple
signature. Check that the tools the guide uses are present, and that `git` and `python3` run.

<!-- step: prereqs -->
```sh
case "$(uname -s)" in Darwin) SUM=shasum ;; *) SUM=sha256sum ;; esac
MISSING=""
for t in curl tar bash "$SUM"; do command -v "$t" >/dev/null || MISSING="$MISSING $t"; done
for t in git python3; do "$t" --version >/dev/null 2>&1 || MISSING="$MISSING $t"; done
[ -z "$MISSING" ] || ( printf 'Not found or not runnable:%s\nOn a Mac, run: xcode-select --install\nOn Ubuntu or Debian, run: sudo apt-get update && sudo apt-get install curl git python3 ca-certificates\n' "$MISSING"; exit 1 ) &&
git --version && python3 --version
```
Expected: exit 0; `git version` and `Python 3`

Set the variables. Change `VERSION` to the release you want. The block picks `TRIPLE`, the engine build for this machine,
and defines `sha256`, which runs `shasum -a 256` on a Mac and `sha256sum` on Linux. On any other machine the block
refuses: go to "Build from source".

<!-- step: vars -->
```sh
VERSION=0.1.2
REPO=ziyilam3999/bridlework-harness
case "$(uname -s):$(uname -m)" in Linux:x86_64) TRIPLE=x86_64-unknown-linux-gnu ;; Darwin:arm64) TRIPLE=aarch64-apple-darwin ;; *) TRIPLE="" ;; esac
[ -n "$TRIPLE" ] || ( echo "The download steps know only Linux x86_64 and Mac arm64, not $(uname -s) $(uname -m)." >&2; exit 1 )
BASE=https://github.com/$REPO/releases/download/v$VERSION
SRC_URL=https://github.com/$REPO/archive/refs/tags/v$VERSION.tar.gz
PREFIX=$HOME/bridlework
sha256() { case "$(uname -s)" in Darwin) shasum -a 256 "$@" ;; *) sha256sum "$@" ;; esac; }
[ -n "$TRIPLE" ] && echo "$VERSION $TRIPLE"
```
Expected: exit 0; the last output line is `0.1.2 x86_64-unknown-linux-gnu` on Linux and `0.1.2 aarch64-apple-darwin` on a Mac

Download the three release assets for this machine, plus the tag's source archive, into a new empty folder. The block stops
at the first file it cannot fetch whole.

<!-- step: download -->
```sh
DL="$HOME/downloads/$VERSION"
[ -n "$TRIPLE" ] || ( echo "The vars block set no engine build for this machine: use Build from source." >&2; exit 1 ) &&
mkdir -p "$HOME/downloads" && mkdir "$DL" && cd "$DL" &&
curl -fLO "$BASE/bridlework-harness-claude-plugin-$VERSION.tar.gz" &&
curl -fLO "$BASE/bridlework-harness-engine-$VERSION-$TRIPLE.tar.gz" &&
curl -fLO "$BASE/SHA256SUMS" &&
curl -fL "$SRC_URL" -o src.tar.gz &&
ls | wc -l | tr -d ' '
```
Expected: `4`

Verify the downloads. `SHA256SUMS` also lists the engine of the other machine type, and `release-notes.md`, which is the
release's description and not a download, so use `--ignore-missing`. If any line says `FAILED` the command exits non-zero:
stop, give the folder another name and run the download block again.
`src.tar.gz` is **not** covered by `SHA256SUMS`: it is GitHub's own archive of the tag.

<!-- step: verify -->
```sh
cd "$DL" && sha256 -c --ignore-missing SHA256SUMS
```
Expected: exit 0; `: OK` ×2

Install the engine to `$PREFIX/bin/harness`, the plugin to `$PREFIX/plugins/claude`, and the source archive to `$PREFIX/src`.

<!-- step: install -->
```sh
cd "$DL" &&
mkdir "$PREFIX" && mkdir "$PREFIX/bin" "$PREFIX/plugins" "$PREFIX/src" &&
tar -xzf "bridlework-harness-engine-$VERSION-$TRIPLE.tar.gz" --strip-components=1 -C "$PREFIX/bin" "bridlework-harness-engine-$VERSION-$TRIPLE/harness" &&
tar -xzf "bridlework-harness-claude-plugin-$VERSION.tar.gz" --strip-components=2 -C "$PREFIX/plugins" &&
tar -xzf src.tar.gz --strip-components=1 -C "$PREFIX/src" &&
"$PREFIX/bin/harness" --version &&
python3 -c 'import json,sys; print("plugin " + json.load(open(sys.argv[1]))["version"])' "$PREFIX/plugins/claude/.claude-plugin/plugin.json"
```
Expected: exit 0; `harness 0.1.2` and `plugin 0.1.2`

Check that no private settings are present. No `HARNESS_` variable may be set, and the example config must report no repos.

<!-- step: overlay -->
```sh
env | grep '^HARNESS_' || echo none
"$PREFIX/bin/harness" config check --config "$PREFIX/src/config/harness.example.yaml"
```
Expected: exit 0; the first output line is `none`, and the output contains `repos=0`

## Use the plugin

This step sets six of the variables the hooks read: `HARNESS_BIN`, `HARNESS_TICKET_FILE`, `HARNESS_SCOPE_FILE`,
`HARNESS_REPO_MAP`, `HARNESS_RESULT_DIR` and `HARNESS_CAPS_DIR`. The full list is in the section "Load the guard hooks for
one session". Here, the engine, ticket file, scope file, result folder and caps folder must be absolute paths outside the
repository the hooks guard. The setup block below writes the scope file; until then the path hook refuses each edit.
The other three variables are not needed for the example: without them the `gh` text hook refuses a `gh` command that
would send text, and the session-start hook reports a refusal.
`HARNESS_REPO_MAP` is one `id=folder` entry.

<!-- step: plugin -->
```sh
W="$HOME/bridlework-example"
export HARNESS_BIN="$PREFIX/bin/harness"
export HARNESS_TICKET_FILE="$W/tickets/ex-1.json"
export HARNESS_SCOPE_FILE="$W/scope.txt"
export HARNESS_REPO_MAP="example=$W/project"
export HARNESS_RESULT_DIR="$W/res"
export HARNESS_CAPS_DIR="$W/caps"
test -f "$PREFIX/plugins/claude/hooks/hooks.json" && env | grep -c '^HARNESS_'
```
Expected: exit 0; `6`

To load the plugin in Claude Code, start it with `claude --plugin-dir "$PREFIX/plugins/claude"` (there is no marketplace
manifest yet). That line is **not run by the guide test**, because Claude Code is interactive. The
next steps run the path hook and the completion hook the way `hooks.json` registers them, so you see what Claude Code would see.

## Load the guard hooks for one session

This is optional: the step blocks of this guide run without Claude Code.
Load the hooks for one session only. Start Claude Code from the shell where the `HARNESS_` variables are set:

```
claude --plugin-dir "$PREFIX/plugins/claude"
```

`PREFIX` is `$HOME/bridlework` for a release install and for a source install alike, unless you changed it in the guide.

Do **not** register these hooks in the global settings (`~/.claude/settings.json`). The hooks refuse a tool call with exit 2
when the `HARNESS_` ticket variables are not set or are not valid. With a global registration, every Claude Code session on
the machine would hit that refusal, ticket or not.

The hooks read these variables. Each is an absolute path, except `HARNESS_REPO_MAP` and `HARNESS_PUBLIC_REPO`.

- `HARNESS_BIN`: the engine. Every hook reads it.
- `HARNESS_TICKET_FILE`: the ticket file. The path hook and the completion hook read it.
- `HARNESS_REPO_MAP`: one `id=folder` entry. The path hook and the completion hook read it.
- `HARNESS_SCOPE_FILE`: the list of paths the ticket may edit. The path hook reads it. The file lies outside the repository.
  Its first line is `ticket=` and the ticket's id. After it, a blank line or a line that starts with `#` is skipped; each other
  line is one path from the top of the repository, and a path that ends in `/` is a whole folder. A wildcard such as `*` in a
  path does not work: with one in the list, each edit is refused.
- `HARNESS_RESULT_DIR`: the result folder. The completion hook reads it.
- `HARNESS_CAPS_DIR`: the caps folder. The completion hook reads it.
- `HARNESS_PRIVACY_LIST`: the deny list for text sent to GitHub. The `gh` text hook reads it.
- `HARNESS_PUBLIC_REPO`: the public repository as `owner/name`. The `gh` text hook reads it.
- `HARNESS_EVENT_LOG`: the event log. The session-start hook reads it.

## The Orchestrator plugin

A second generated plugin lives in `plugins/claude/orchestrator`. It holds no hook yet: its `hooks/hooks.json` names an empty
`hooks` object. Only an Orchestrator session loads it, started with `claude --plugin-dir <clone>/plugins/claude/orchestrator`
(`<clone>` is your clone of the repository) — not a seat session and not the global settings.

Each hook entry the generator writes there carries a host timeout of 120 s. A hook the host stops for its timeout **lets the
tool call through**, so an Orchestrator hook must bound its own run time and exit 2 by itself before the 120 s are up. A
refusing Orchestrator hook also refuses the matching tool calls of that session's subagents; the way back is a relaunch without that
`--plugin-dir`.

## First run on the example ticket

Copy the example project and ticket, write the scope file (the example ticket may edit one file), and make the project a git
repository with one commit.

<!-- step: setup -->
```sh
R="$W/project"
T="$W/ws/ex-1/tree"
mkdir "$W" && cp -R "$PREFIX/src/examples/project-template/." "$W/" &&
mkdir -p "$W/ws" "$W/man" "$W/res" "$W/caps" &&
printf 'ticket=ex-1\nsrc/greeting.txt\n' > "$HARNESS_SCOPE_FILE" &&
git -C "$R" init -q -b main &&
git -C "$R" add -A &&
git -C "$R" config user.name guide &&
git -C "$R" config user.email guide &&
git -C "$R" commit -q -m base &&
BASE_REV=$(git -C "$R" rev-parse HEAD) &&
git -C "$R" log --oneline | wc -l | tr -d ' '
```
Expected: `1`

Take the ticket in.

<!-- step: intake -->
```sh
"$PREFIX/bin/harness" ticket intake "$HARNESS_TICKET_FILE" --repo-map "$HARNESS_REPO_MAP"
```
Expected: exit 0

Ask the path hook about an edit of the listed file, then of another file. This is the command `hooks.json` registers for the
edit tools, with the plugin root filled in. It allows the first and refuses the second.

<!-- step: hook-edit-listed -->
```sh
printf '{"tool_name":"Edit","tool_input":{"file_path":"%s"}}' "$R/src/greeting.txt" |
  CLAUDE_PLUGIN_ROOT="$PREFIX/plugins/claude" bash "$PREFIX/plugins/claude/path-restriction-hook.sh"
```
Expected: exit 0

<!-- step: hook-edit-other -->
```sh
printf '{"tool_name":"Edit","tool_input":{"file_path":"%s"}}' "$R/README.md" |
  CLAUDE_PLUGIN_ROOT="$PREFIX/plugins/claude" bash "$PREFIX/plugins/claude/path-restriction-hook.sh"
```
Expected: exit 2; `outside the declared scope`

Create the ticket's workspace, a separate working tree on branch `ws/ex-1`.

<!-- step: workspace-create -->
```sh
"$PREFIX/bin/harness" workspace create "$HARNESS_TICKET_FILE" --repo-map "$HARNESS_REPO_MAP" --base "$BASE_REV" --workspace-root "$W/ws" --manifest-dir "$W/man"
```
Expected: exit 0; `branch=ws/ex-1`

Ask the completion hook before any gate has run. This is the command `hooks.json` registers for `TaskUpdate`, with the plugin
root filled in. While you work in the workspace tree, the hook is pointed at that tree with a one-shot repo map.

<!-- step: hook-before -->
```sh
printf '%s' '{"tool_name":"TaskUpdate","tool_input":{"status":"completed"}}' |
  CLAUDE_PLUGIN_ROOT="$PREFIX/plugins/claude" HARNESS_REPO_MAP="example=$T" bash "$PREFIX/plugins/claude/pre-completion-hook.sh"
```
Expected: exit 2; `the gate has not run`

Make a wrong change, commit it in the workspace tree, fast-forward the project to it, and run the gate. The gate fails.

<!-- step: gate-wrong -->
```sh
printf 'hullo\n' > "$T/src/greeting.txt" &&
git -C "$T" commit -q -am "wrong greeting" &&
git -C "$R" merge -q --ff-only ws/ex-1
"$PREFIX/bin/harness" ticket gate "$HARNESS_TICKET_FILE" --repo-map "$HARNESS_REPO_MAP" --base "$BASE_REV" --result-dir "$HARNESS_RESULT_DIR" --caps-dir "$HARNESS_CAPS_DIR"
```
Expected: exit 1; `result=fail`

The hook now refuses because the last gate result is a failure.

<!-- step: hook-wrong -->
```sh
printf '%s' '{"tool_name":"TaskUpdate","tool_input":{"status":"completed"}}' |
  CLAUDE_PLUGIN_ROOT="$PREFIX/plugins/claude" bash "$PREFIX/plugins/claude/pre-completion-hook.sh"
```
Expected: exit 2; `last gate result is fail`

Make the right change and run the gate again. It passes.

<!-- step: gate-right -->
```sh
printf 'hello\n' > "$T/src/greeting.txt" &&
git -C "$T" commit -q -am "right greeting" &&
git -C "$R" merge -q --ff-only ws/ex-1
"$PREFIX/bin/harness" ticket gate "$HARNESS_TICKET_FILE" --repo-map "$HARNESS_REPO_MAP" --base "$BASE_REV" --result-dir "$HARNESS_RESULT_DIR" --caps-dir "$HARNESS_CAPS_DIR"
```
Expected: exit 0; `done=allowed`

<!-- step: hook-right -->
```sh
printf '%s' '{"tool_name":"TaskUpdate","tool_input":{"status":"completed"}}' |
  CLAUDE_PLUGIN_ROOT="$PREFIX/plugins/claude" bash "$PREFIX/plugins/claude/pre-completion-hook.sh"
```
Expected: exit 0

<!-- step: status -->
```sh
"$PREFIX/bin/harness" status "$HARNESS_TICKET_FILE" --repo-map "$HARNESS_REPO_MAP" --result-dir "$HARNESS_RESULT_DIR" --caps-dir "$HARNESS_CAPS_DIR"
```
Expected: exit 0; `last_gate=pass` and `gate_current=yes`

## Your first job of your own

The same walk on a file of your own, in the same terminal window. The gate needs three kinds of files, committed in the
project: a check program, a `.json` file for each check (the rules are in `$PREFIX/src/gates/README.md`), and
`gates/path-map.json`, which names the checks for each file or folder a job changes. This block makes a small project with
one of each.

<!-- step: own-files -->
```sh
M="$HOME/bridlework-mine"
P="$M/project"
F=app.txt
mkdir "$M" && mkdir "$P" "$P/gates" "$P/checks" "$M/ws" "$M/man" "$M/res" "$M/caps" &&
printf 'one\n' > "$P/$F" &&
printf '#!/bin/sh\ngrep -qx two app.txt\n' > "$P/checks/two.sh" && chmod +x "$P/checks/two.sh" &&
printf '{"id":"two","program":"checks/two.sh","args":[],"timeout_ms":60000,"max_output_bytes":65536,"both_ends":true}\n' > "$P/gates/two.json" &&
printf '{"app.txt":["two"]}\n' > "$P/gates/path-map.json" &&
git -C "$P" init -q -b main && git -C "$P" config user.name guide && git -C "$P" config user.email guide &&
git -C "$P" add -A && git -C "$P" commit -q -m base
```
Expected: exit 0

To use a project of yours, run that block too: it makes the job's folders. Then commit files like the three in your project,
and set `P=` to its top folder and `F=` to the file the job changes, as a path from there. In `gates/path-map.json` a folder
stands without a `/` at the end, such as `"src"`, and its line covers the files in it. With `"both_ends":true` the check has
to fail before the change and pass after it; write `false` for one that passes already, such as your test suite. Look before
the next block: without `gates/path-map.json` the gate stops later with `path map missing`, and it also stops when the
project holds an uncommitted or untracked file, such as one your test suite writes there: name it in a committed `.gitignore`.

The next block writes the ticket and the scope file, makes the work copy on branch `ws/mine-1`, and asks the path hook about
an edit there. The path hook guards one folder in a session, the one `HARNESS_REPO_MAP` names, so the block points it at the
work copy. Left on the project, it refuses an edit in the work copy with `outside the repo`.

<!-- step: own-workspace -->
```sh
printf '{"id":"mine-1","repo_id":"mine","title":"My first job","group":"mine","size":"S","objective":"Change one file.","acceptance_criteria":["the check passes"],"dependencies":[],"risk":"normal","owner_role":"execution_verification","evidence_links":[]}\n' > "$M/ticket.json" &&
printf 'ticket=mine-1\n%s\n' "$F" > "$M/scope.txt" &&
export HARNESS_BIN="$PREFIX/bin/harness" HARNESS_TICKET_FILE="$M/ticket.json" HARNESS_SCOPE_FILE="$M/scope.txt" HARNESS_RESULT_DIR="$M/res" HARNESS_CAPS_DIR="$M/caps" &&
BASE_REV=$(git -C "$P" rev-parse HEAD) && MT="$M/ws/mine-1/tree" &&
"$HARNESS_BIN" workspace create "$HARNESS_TICKET_FILE" --repo-map "mine=$P" --base "$BASE_REV" --workspace-root "$M/ws" --manifest-dir "$M/man" &&
export HARNESS_REPO_MAP="mine=$MT" &&
printf '{"tool_name":"Edit","tool_input":{"file_path":"%s"}}' "$MT/$F" |
  CLAUDE_PLUGIN_ROOT="$PREFIX/plugins/claude" bash "$PREFIX/plugins/claude/path-restriction-hook.sh"
```
Expected: exit 0; `branch=ws/mine-1`

Now do the job in the work copy. The first line of the next block does it by hand; for a job of yours, put your edit there.
To let Claude Code do it, run `cd "$MT" && claude --plugin-dir "$PREFIX/plugins/claude"`, leave Claude Code when the edit is
made, and run the block without its first line. The block commits the change, fast-forwards the project's current branch to
it, runs the gate on the project (a check with `"both_ends":true` refuses a work copy) and asks the completion hook.

<!-- step: own-done -->
```sh
printf 'two\n' >> "$MT/$F" &&
git -C "$MT" add "$F" && git -C "$MT" commit -q -m "my first job" &&
git -C "$P" merge -q --ff-only ws/mine-1 &&
"$HARNESS_BIN" ticket gate "$HARNESS_TICKET_FILE" --repo-map "mine=$P" --base "$BASE_REV" --result-dir "$HARNESS_RESULT_DIR" --caps-dir "$HARNESS_CAPS_DIR" &&
"$HARNESS_BIN" status "$HARNESS_TICKET_FILE" --repo-map "mine=$P" --result-dir "$HARNESS_RESULT_DIR" --caps-dir "$HARNESS_CAPS_DIR" &&
printf '%s' '{"tool_name":"TaskUpdate","tool_input":{"status":"completed"}}' |
  CLAUDE_PLUGIN_ROOT="$PREFIX/plugins/claude" bash "$PREFIX/plugins/claude/pre-completion-hook.sh"
```
Expected: exit 0; `done=allowed`, `last_gate=pass` and `gate_current=yes`

When the gate stops with `the repo folder is not clean`, the change is committed already: put a changed file back with
`git -C "$P" restore <file>` (its uncommitted edit is lost) or move an untracked one out of the project, then run the block
again from its line `"$HARNESS_BIN" ticket gate` on. After `result=fail` with `class=check-failed`, change the file again in
the work copy and run the block without its first line. With `unmapped-path` or `passes-at-base`, or after `the next run is
refused`, a new edit does not help: go on with a next job. For that, first commit its check and any change in `gates/` in the
project, then run the last two blocks with `mine-2` in place of `mine-1` and an edit of its own. The check has to fail before
that edit or have `"both_ends":false`; `two` passes already after a first job that passed.

## Upgrade

Use this section only when a newer version than the installed one exists. A new terminal window needs two earlier blocks
first: the vars block (it starts with `VERSION=0.1.2`) and the plugin block (it starts with `W=`).

Install the new version next to the old one, then switch. Your work folder is untouched. Set `VERSION` to the newer tag. To
come from 0.1.0 or 0.1.1 to 0.1.2, write `VERSION=0.1.2` in the next block and read 0.1.2 where an `Expected:` line says 0.1.3; the one
command of [AI-SETUP.md](../plugins/claude/AI-SETUP.md) upgrades too, but it does not make the `$PREFIX/src` that blocks of
this guide use, and it keeps the old version as `~/bridlework.old-<time>`; section 7 of that page says when and how to remove it.

<!-- step: upgrade-download -->
```sh
VERSION=0.1.3
BASE=https://github.com/$REPO/releases/download/v$VERSION
SRC_URL=https://github.com/$REPO/archive/refs/tags/v$VERSION.tar.gz
DL="$HOME/downloads/$VERSION"
mkdir -p "$HOME/downloads" && mkdir "$DL" && cd "$DL" &&
curl -fLO "$BASE/bridlework-harness-claude-plugin-$VERSION.tar.gz" &&
curl -fLO "$BASE/bridlework-harness-engine-$VERSION-$TRIPLE.tar.gz" &&
curl -fLO "$BASE/SHA256SUMS" &&
curl -fL "$SRC_URL" -o src.tar.gz &&
ls | wc -l | tr -d ' '
```
Expected: `4`

<!-- step: upgrade-verify -->
```sh
cd "$DL" && sha256 -c --ignore-missing SHA256SUMS
```
Expected: exit 0; `: OK` ×2

<!-- step: upgrade-install -->
```sh
NEW="$PREFIX.new"
cd "$DL" &&
mkdir "$NEW" && mkdir "$NEW/bin" "$NEW/plugins" "$NEW/src" &&
tar -xzf "bridlework-harness-claude-plugin-$VERSION.tar.gz" --strip-components=2 -C "$NEW/plugins" &&
tar -xzf src.tar.gz --strip-components=1 -C "$NEW/src" &&
tar -xzf "bridlework-harness-engine-$VERSION-$TRIPLE.tar.gz" --strip-components=1 -C "$NEW/bin" "bridlework-harness-engine-$VERSION-$TRIPLE/harness" &&
"$NEW/bin/harness" --version
```
Expected: exit 0; `harness 0.1.3`

Switch. `HARNESS_BIN` still points at `$PREFIX/bin/harness`, which is now the new engine. The block moves nothing when
`$PREFIX.new/bin/harness` is missing or `$PREFIX.old` is there, for example from an earlier
upgrade; the upgrade-install block unpacks the engine last, after the plugin and the source.
To roll back, run the two `mv` commands in reverse
(`mv "$PREFIX" "$PREFIX.new" && mv "$PREFIX.old" "$PREFIX"`).

<!-- step: upgrade-switch -->
```sh
test -x "$PREFIX.new/bin/harness" && mkdir "$PREFIX.old" && rmdir "$PREFIX.old" &&
mv "$PREFIX" "$PREFIX.old" && mv "$PREFIX.new" "$PREFIX" &&
"$HARNESS_BIN" --version
```
Expected: exit 0; `harness 0.1.3`

Check the last job of this window with the new engine; in a new window that is the example.

<!-- step: upgrade-status -->
```sh
"$PREFIX/bin/harness" status "$HARNESS_TICKET_FILE" --repo-map "$HARNESS_REPO_MAP" --result-dir "$HARNESS_RESULT_DIR" --caps-dir "$HARNESS_CAPS_DIR"
```
Expected: exit 0; `last_gate=pass`

## Build from source

Use this when the vars block refuses your machine, or when the download block ends with error 404. You need `git`, `python3`,
a C compiler and Rust from `rustup`. For the C compiler, on a Mac run `xcode-select --install`; on Ubuntu or Debian run
`sudo apt-get update && sudo apt-get install build-essential`. The repo pins its Rust version in
`core/rust/rust-toolchain.toml`, and `rustup` fetches that version on the first build. Install Rust with this one line,
so that the installer's question cannot swallow a second one:

```
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh && . "$HOME/.cargo/env"
```

The block clones the default branch into `$PREFIX/src`, builds the engine, and puts the engine and the plugin where the
download steps put them. `--locked` uses the committed `Cargo.lock`.

<!-- step: source-build -->
```sh
SRC_GIT=https://github.com/ziyilam3999/bridlework-harness.git
PREFIX=$HOME/bridlework
mkdir "$PREFIX" && git clone "$SRC_GIT" "$PREFIX/src" &&
cd "$PREFIX/src/core/rust" &&
cargo build --release --locked &&
mkdir -p "$PREFIX/bin" "$PREFIX/plugins" &&
cp target/release/harness "$PREFIX/bin/harness" &&
cp -R "$PREFIX/src/plugins/claude" "$PREFIX/plugins/claude" &&
"$PREFIX/bin/harness" --version
```
Expected: exit 0; the last output line starts with `harness `

The `Expected:` line names no version number, because the default branch moves on. Then go back to "Check that no private
settings are present" and run the blocks from there up to the Upgrade section; the download, verify and install blocks do not
apply to a source build.
