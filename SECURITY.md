# Security

This page says what bridlework guards, against whom, and where it stops. The install guide calls a job a "ticket" and its
check a "gate".

## What it guards

With the plugin loaded in Claude Code and the settings of [docs/install.md](docs/install.md) made:

- The edit tools (`Edit`, `Write`, `MultiEdit`, `NotebookEdit`) are refused outside the files listed for the job, by
  the hook `path-restriction-hook`. They are refused in the repository's `.git` and `.claude` folders too. A symbolic link
  is followed first, so an edit through a link that leads out of the repository is refused.
- The `TaskUpdate` tool cannot mark a task completed until the job's last check result is a pass for the current commit
  and `git status` is clean. This is the hook `pre-completion-hook`.
- Text typed into a `gh` command of the `Bash` tool, to publish a title, a body, a comment or release notes to the public
  repository you name, is scanned first, against your list of private words and some known shapes of private values. A hit
  is refused. This is the hook `gh-text-hook`.
- When one of these three hooks runs and cannot decide, it refuses.

A fourth hook, `session-start-hook`, records the session's id in the event log you name and guards nothing.

The plugin folder also holds `managed-settings.template.json`, which you may install yourself as Claude Code's managed
settings. Once installed, it denies the tools of four MCP servers, by name: `mcp__github`, `mcp__playwright`,
`mcp__puppeteer` and `mcp__computer`.

The engine's `ticket gate` command runs the job's checks. It gives no pass when the repository has uncommitted or
untracked files, when the commit is another one at the end of the run, or when a check runs out of time.

In a clone of this repository with its git hooks turned on, a `git commit` or a push is refused when the scan finds a
private value, or cannot run. A commit that git makes in a merge, a rebase or a cherry-pick may be scanned only at the push.

## Against whom

An AI worker that makes a mistake or takes a shortcut: it edits a file outside the job, gets a job counted as done before
the check passed, or publishes a private value. The guards are a help, not a wall: do not count on them against a worker
that tries to get round them.

It does not try to stop a person who has full rights on the machine, or other software there that the worker did not
start. What the worker does through a shell command is the worker's doing, not other software.

## What it does not guard

- It is not a sandbox. The file list limits the four edit tools only. A shell command, or another tool, can write wherever
  your account can. For a hard wall, add one of your own, such as a separate account or a container.
- It does not limit what the worker reads, or what it sends over the network. The `gh` scan above is the only check the
  plugin makes on outgoing text. It reads the typed command, not what `git push` or another program sends, and it does
  not scan text for a repository other than the one you name.
- The scan knows certain shapes and the words on your list. A private value of another kind can pass.
- It relies on Claude Code to run the hooks and to obey their answer. A hook that is not loaded, or is stopped before it
  answers, refuses nothing.
- "Done" means the mark that `TaskUpdate` sets. The worker can still say in words that it is done.
- A passed check says that the check passed. It does not say the change is right or safe, and it is no proof against a
  worker that sets out to deceive you. Files that git ignores are not looked at.
- The checks are files in the repository. A job whose list holds them may change them: read such a change yourself.
- Checks are not isolated. They run with your rights and see your environment. Run them only on code you would run
  yourself.
- The git hooks are a local setting. Whoever runs git can turn them off or skip them.

## Report a problem

Report it privately: use "Report a vulnerability" on the Security tab of the repository. Put no details in a public issue.
Say what you did, what you expected and what happened.

The limits above say what not to rely on. They do not close a report. A way for the worker to get a job counted as done
without a passed check counts, whatever tool it used. So does a way to make a guard above let through what this page says
it refuses, and a problem this page does not name. If you are not sure, report it.
