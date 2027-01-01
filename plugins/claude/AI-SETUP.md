# Setup, for an AI that does it for its user

You are an AI and your user asked you to set up bridlework. Read this page whole, then do the steps in order. Each command
works in a new shell: nothing is kept from one to the next. After the install a copy is also on the machine, at
`~/bridlework/plugins/claude/AI-SETUP.md`; the copy of 0.1.1 has no section 7.
To hand a running session over to a new one, read `~/bridlework/plugins/claude/HANDOVER.md` (not in the download of 0.1.1).

What it does: a job is one change in one git repo, with a list of files that may be edited and a check, a command that says
whether the job is done. Claude Code opened on a job cannot use its edit tools on another file.

## 1. Install, once per computer

For a Mac with Apple silicon, or Linux x86_64 with glibc 2.34 or newer. It needs `git`, `python3`, `curl` and `tar`, and
Claude Code for the jobs. Run this as one command. It checks both downloads against the release's checksums before it puts
anything in place. On a computer with an older version it is the upgrade too: the old one stays beside it as
`~/bridlework.old-<time>`, and jobs stay as they are. Section 7 says what to do after an upgrade.

```sh
(
V=0.1.1
R=https://github.com/ziyilam3999/bridlework-harness/releases/download/v$V
P="$HOME/bridlework"
case "$(uname -s) $(uname -m)" in
"Darwin arm64") T=aarch64-apple-darwin ;;
"Linux x86_64") T=x86_64-unknown-linux-gnu ;;
*) echo "There is no download for this computer."; exit 1 ;;
esac
if [ -e "$P" ] && [ ! -x "$P/bin/harness" ]; then echo "$P is something else. Nothing was changed."; exit 1; fi
G=bridlework-harness-claude-plugin-$V.tar.gz
E=bridlework-harness-engine-$V-$T
git --version &&
python3 --version &&
D=$(mktemp -d) &&
cd "$D" &&
curl -fsSLO "$R/$G" &&
curl -fsSLO "$R/$E.tar.gz" &&
curl -fsSLO "$R/SHA256SUMS" &&
grep -e "  $G\$" -e "  $E.tar.gz\$" SHA256SUMS > two &&
[ "$(grep -c . two)" = 2 ] &&
if [ "$(uname -s)" = Darwin ]; then shasum -a 256 -c two; else sha256sum -c two; fi &&
mkdir new new/bin new/plugins &&
tar -xzf "$E.tar.gz" --strip-components=1 -C new/bin "$E/harness" &&
tar -xzf "$G" --strip-components=2 -C new/plugins &&
if [ ! -f new/plugins/claude/job.py ] || [ ! -f new/plugins/claude/AI-SETUP.md ]; then echo "Release $V does not hold this setup."; false; fi &&
new/bin/harness --version &&
if [ -e "$P" ]; then mv "$P" "$P.old-$(date +%Y%m%d%H%M%S)"; fi &&
mv new "$P" &&
echo "bridlework $V is installed in $P"
)
```

It worked when the last line starts with `bridlework` and says `is installed in`. Otherwise it is not installed: tell your
user the error. When `~/bridlework` is gone and a new `~/bridlework.old-<time>` is there, move that one back.
"There is no download for this computer", or an engine that does not start: the way is "Build from source" in
<https://github.com/ziyilam3999/bridlework-harness/blob/master/docs/install.md>.

## 2. What to ask your user, for each job

- Which repo folder? It must be a git repo with all changes committed. When `git -C "<folder>" config user.name` or
  the same with `user.email` prints nothing, ask your user for the missing one; never make one up. Ask too where to set it: for
  all their repos (`git config --global`) or for this one (`git -C "<folder>" config`).
- Which branch should the job start from? It starts from the commit checked out, so check that branch out and bring it up to
  date first.
- What should change, in one line? The line becomes the commit message: keep it under about 70 characters, and give the
  details in the chat of the job.

Then look in the repo, choose these two yourself, and show them for a yes:

- The files or folders the job may edit. Keep the list short.
- The check: one shell command that fails now and passes when the job is done. When there is none, use the repo's test suite
  with `--stays-green`. The check runs in fresh copies of the repo, so what git does not hold is not there: put it in the
  command, for example `npm ci && npm test`. It may take 10 minutes at most.
  A check cannot see all of a job: a test suite can pass with "add tests" done badly. Read the change after the work.

Say it with these words: "The check is a command that runs on your computer with your rights, now and after the work."

Do not ask for a password, a key, a GitHub login or `sudo`: no step needs one. Do not edit `~/.claude/settings.json` or other
Claude settings, and do not register the guard there: it would refuse edits in each session, job or not. When the repo has
uncommitted changes, ask your user what to do with them; do not commit, move or delete them yourself.

## 3. Make the job, once per job

Choose a short name of small letters, digits and hyphens. A new repo needs no other step than a job of its own.

```sh
python3 ~/bridlework/plugins/claude/job.py new fix-greeting --repo "/path/to/the repo" --job "Say hello, not hullo" --files src/greeting.txt --check "grep -qx hello src/greeting.txt"
```

It makes a folder of its own in `~/bridlework-jobs` with a copy of the repo, runs the check once, tries the guard, and prints
the line your user types. It takes as long as the check: give the command time. The repo is not changed. When it says
`Stopped:`, no job was made; the sentence says what to mend. Read the check's lines in the output: without `--stays-green` it
has to fail because the job is not done, not because of a typing mistake.

## 4. What to tell your user

After a first install, in these words (after an upgrade, use those of section 7 instead):

> bridlework is installed. Your repos and your Claude settings were not changed. For each new job, in this repo or another one,
> ask an AI: "Read ~/bridlework/plugins/claude/AI-SETUP.md and set up a job in (folder): (what should change)." You then get
> one line to type in a terminal. Claude Code opened in the usual way has no guard; that line turns it on.

After each `new`, with the name of the job in place of `fix-greeting`:

> The job is ready. Type this in a terminal:
>
> `python3 ~/bridlework/plugins/claude/job.py open fix-greeting`
>
> Claude Code opens on a copy of your repo. If it asks whether you trust the folder: it is as safe as your repo, whose own
> Claude settings load there too. Its edit tools work only on the files we listed. When it is done, this line says passed or not.
> Claude Code is asked to run it too: after a pass there, the line says that the job has passed already.
>
> `python3 ~/bridlework/plugins/claude/job.py check fix-greeting`

Your user types the `open` line: it starts a program that needs a terminal. You may run the `check` line yourself.
`new` prints both lines with the full path of the tool: use those where `~` does not work.

## 5. After the work

- `PASSED`: the change is on a new branch of the repo, and the output holds the `git merge` line that takes it over. Before
  they type it, show your user the change: `git -C "/path/to/the repo" show bridlework-fix-greeting`.
  Changes in the repo that are not committed stay: git stops when the merge would touch them. The merge goes into the branch
  checked out then. For a pull request, do not merge: push the branch `bridlework-<name>`.
- `NOT PASSED`: the output says why. Try the check in the work copy, `~/bridlework-jobs/<name>/work`, mend it there and run
  `check` again. The second time the check fails the job can be closed, also when the error is another one: find the cause,
  then make a new job with a new name.

## 6. What the guard does not cover

With the `open` line, tell your user this too: the list of files binds the edit tools only. A shell command that Claude Code
runs can still change any file your user can change. `check` finds such a change in the work copy, but not in a file that git
ignores, and not one elsewhere. A passed check says that the check passed, not that the change is right. In a job, a `gh`
command that publishes text, such as `gh pr create`, is refused. The full list is in
<https://github.com/ziyilam3999/bridlework-harness/blob/master/SECURITY.md>.

## 7. After an upgrade

Do the upgrade from Claude Code opened the usual way in a new terminal, not from a session that an `open` line started.
After it, say: "bridlework is now (new version). The old one is kept in (full path) so you can go back. Your jobs, repos and
Claude settings were not changed. When a new job has passed and you want the old one gone, ask an AI: Read
https://raw.githubusercontent.com/ziyilam3999/bridlework-harness/master/plugins/claude/AI-SETUP.md whole and show me my old
bridlework folders." An older version that is not in `~/bridlework`: leave it, and tell your user where it is.

Going back: move `~/bridlework` away, move the old folder to `~/bridlework`. 0.1.0 has no `job.py`: the job lines of this page do
not work with it. Remove an old folder only after both of these:

1. A job made after the upgrade has `PASSED`: you saw it, or its `check` line now says `has passed already`. If there is none, tell
   your user that the old folder stays until then, and stop here, also when they ask for the removal.
2. Your user saw the list that the next block prints, and then said yes to that one folder. A wish or a yes from before the
   list does not count. Without an answer, stop.

```sh
find -H "$HOME" -maxdepth 1 -name 'bridlework.old*' | while read -r O; do
if [ -L "$O" ] || [ ! -d "$O" ]; then echo "$O: a link or a file. Leave it."; continue; fi
echo "$O: $("$O/bin/harness" --version 2>&1 | head -1), $(du -sh "$O" | cut -f1)"
done
"$HOME/bridlework/bin/harness" --version
```

Show your user each full path with its version, say that files of their own in that folder go with it, and ask for each folder by
itself: `~/bridlework.old` is from an upgrade by hand, each `~/bridlework.old-<time>` from section 1. After the
yes, with that one path in `O=`:

```sh
(
O="$HOME/bridlework.old-20270101120000"
N="$HOME/bridlework"
no() { echo "$1 Nothing was removed."; exit 1; }
case "$O" in
"$HOME"/bridlework.old|"$HOME"/bridlework.old-[0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9]) ;;
*) no "$O is not an old bridlework folder in your home folder." ;;
esac
if [ -L "$O" ] || [ ! -f "$O/bin/harness" ]; then no "$O is a link or holds no engine."; fi
[ -z "$(find "$N" -maxdepth 2 -type l)" ] || no "$N is a link or holds one, so it may need $O."
"$N/bin/harness" --version >/dev/null 2>&1 || no "There is no working $N to keep."
G=$(find "$O" -name .git) && [ -z "$G" ] || no "$O holds a git repo or cannot be read whole."
rm -rf "$O" && echo "Removed $O" && "$N/bin/harness" --version
)
```

It worked when it says `Removed` and then the new version. When it says anything else, tell your user the words and stop. Use no
other command to remove, and never remove `~/bridlework`, `~/bridlework-jobs`, `~/bridlework-mine`, a repo or anything in them.
If your rules refuse the removal, give your user that block, path filled in, to run. Try no other way, and say that the old
folder still stands until that block has said `Removed`.

A report, only if your user wants to help: kind of computer and system; versions from and to; did the install work the first
time; did the job pass; each place you were stuck or had to guess. It goes to a public page: no names, e-mail, folder paths,
repo names, keys, code or job text, also not inside an error you quote. Show your user the whole text. They send it themselves
at <https://github.com/ziyilam3999/bridlework-harness/issues>, where it shows their GitHub account name; do not send it yourself.
