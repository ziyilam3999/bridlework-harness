# setup-check

`plugins/claude/setup-check.py` measures each setup of one list against the limit the list names, and prints what
went past its limit or could not be measured. It is for a machine that runs jobs and shows signs of a setup that
grew to a limit of the machine (open files, swap, job files nobody listed) before a job fails. It only reads and starts
nothing from the list. Nothing starts the program by itself: no hook, no job and no gate calls it.

## Start with the example

The list is `~/.bridlework/setups.tsv` unless a path is named. The example `plugins/claude/setups.example.tsv`
holds made-up setups and numbers: copy it there (`cp plugins/claude/setups.example.tsv ~/.bridlework/setups.tsv`)
and run `python3 plugins/claude/setup-check.py`. Copied as it is, its three lines are quiet on macOS and Linux.
Eight lines are switched off by a leading `#`: two for both systems, three under a line `# macOS` and three under
a line `# Linux`. To switch one on, remove the `# ` before its id; the three of the other system stay off, since
they are UNKNOWN there. With the two shared lines and the three of your system on, the list has 11 lines. Change
the ids, limits and paths to your machine, and keep your own list out of a public repo.

## The seven cells

A line holds 7 cells split by one tab; no cell is empty or has a blank at its edge. The file is UTF-8, ends with
a line end and holds no CR or NUL. Lines of blanks only and lines that start with `#` are skipped.

1. id: `A-Z a-z 0-9 . _ @ -`, once in the list. A job Label or a unit file name that equals an id is listed.
2. probe: one of the ten probes below, or `none`, which lists a setup without measuring it: cells 3 to 6 are `-`.
3. arg: a name, a program name or a path. A path may start with `~` or a variable and must then be a full path.
4. side: `max` is over at one above the limit and quiet at the limit; `min` is over at one below and quiet at it.
5. limit: 1 to 9 digits.
6. tell: `now` or `log`; it is printed with the finding. The program sends nothing anywhere.
7. why: a note that is printed with an OVER line.

## The probes

| probe | arg on macOS | arg on Linux | the value |
|---|---|---|---|
| `getconf_exit` | a getconf name, as `OPEN_MAX` | the same | the exit code of getconf; 0 is quiet at `max 0` |
| `sysctl` | a sysctl name, as `kern.maxfiles` | a sysctl name, as `fs.file-nr` | the first whole number of the one line that `sysctl -n` prints; `fs.file-nr` prints three |
| `swap_used_mb` | a sysctl name that prints `used`, as `vm.swapusage` | `/proc/meminfo` | swap in use, in MB cut |
| `proc_rss_mb` | a program name | the same | the memory of the processes of that name, added, in MB cut |
| `proc_open_files` | a program name | the same | the open files of those processes |
| `dir_entries` | a folder | the same | its number of entries, hidden ones too |
| `file_age_min` | a file | the same | whole minutes since the last change of the file |
| `disk_free_gb` | a folder | the same | the free space there, in GB cut |
| `launchd_unlisted` | a folder of `.plist` files, as `~/Library/LaunchAgents` | the same | the files whose Label is no id; the OVER line names them |
| `systemd_unlisted` | a folder of unit files | the same, as `/etc/systemd/system` | the entries that end in `.service` or `.timer` and are no id; the OVER line names them |

- `sysctl`: the one line may hold whole numbers split by blanks or tabs; the first counts. More than one line (a
  group such as `fs.inotify` prints a line per member) or other text is UNKNOWN.
- `swap_used_mb` with an arg that starts with `/` reads a file in the form of `/proc/meminfo`: SwapTotal less
  SwapFree, in units of 1024 kB, cut; its other lines are not judged. UNKNOWN: other than exactly one SwapTotal
  and one SwapFree line of a whole number in kB, SwapFree above SwapTotal, or a path that is missing, a dead
  link, a folder, a pipe or a file that cannot be read.
- A unit name with a character outside the id letters cannot be listed, so its file counts as unlisted.
- `ps` cuts a long program name at 15 characters on Linux: the arg of `proc_rss_mb` and `proc_open_files` is
  that start of the name there, as `my-long-running-` for `my-long-running-daemon`. `proc_open_files` of a
  process of another user needs root on Linux: `lsof` then prints `NOFD` in the fourth column of a line and
  still ends 0, and the row is UNKNOWN. Run the program as root and name the list.
- A missing or unreadable path, a command that is not on PATH (`getconf`, `sysctl`, `ps`, `lsof`), one that ends
  by a signal or still runs after 30 seconds: the row is UNKNOWN.

## What it prints

```
OVER launch-agents: 2 (job.one.plist, job.two.plist), limit max 0; tell=now; why this limit: a job file there is not on the list
UNKNOWN swap-used-linux: /proc/meminfo holds 0 SwapTotal lines in kB where 1 is needed; tell=now
SETUP-CHECK ok=0 rows=11 over=1 unknown=1 unmeasured=2 list=9f1c2a7b at=2026-01-05T09:30:00Z
```

`rows` counts the lines that are not skipped, `unmeasured` the `none` lines among them, and `ok` is 1 only when no
line is OVER or UNKNOWN. Exit 0: no finding. Exit 1: an OVER or an UNKNOWN line. Exit 2: a refused list or call:
the reason is on stderr after `setup-check: refused:`, and nothing is measured.

A list is refused when a line has other than 7 cells, an empty cell, a bad or doubled id, an unknown probe, a
side, limit or tell of another form, an arg that starts with `-` or holds `=` or `:` for `sysctl` and
`swap_used_mb`, when it measures nothing, or when its file is missing, a dead link, a folder, a pipe, unreadable,
empty, not UTF-8, without a final line end, or with a CR or a NUL.
