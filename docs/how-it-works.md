# How bridlework works

Bridlework helps hold Claude Code, the AI tool that writes code, to a job you wrote. It is not an AI and not a skill (a
page the AI reads). It is a program, plus a plugin: an add-on that Claude Code loads.

## Where it runs

On your own computer: a Mac with Apple silicon (M1 or later), or Linux x86_64 (a usual PC with Linux). One is enough: a
Mac does not need Linux.

## From a job to "done"

```mermaid
flowchart TD
  A["You write the job:<br/>goal, files, check"] --> B["Claude Code<br/>does the work"]
  B --> C{"You or Claude<br/>run the check.<br/>Passed?"}
  C -- "no: fix it" --> B
  C -- yes --> D["The task can be<br/>marked done"]
```

With the plugin loaded, Claude Code's edit tools are refused outside the files you listed. So is the "done" mark of its
`TaskUpdate` tool before the check has passed. A shell command can still change other files; the limits are in
[Security](../SECURITY.md).

Some of the checks here grew from ideas in public posts.

## How to get it

Copy the steps of the [install guide](install.md), up to its Upgrade part, into a terminal, the window where you type
commands. They install bridlework, run a sample job and a small job of your own, without the AI.
Error 404 at the download step means no ready-made file: use the guide's part "Build from source".

The guide's part "Your first job of your own" does one by hand. To have Claude Code do a job, also read its part
"Load the guard hooks for one session". The guide calls a job a "ticket" and its check a "gate".
