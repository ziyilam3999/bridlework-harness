# Recover (the state line after a crash)

`harness recover <ticket>` reads back the run state of one ticket after a crash and prints one line. A crash can leave three engine records behind and no step that reads them back together: the per-ticket resource manifest (`docs/resource-manifest.md`), the lanes dir (`docs/lanes.md`) and the event log (`docs/event-log.md`). `recover` reads all three, probes the pid of every live `process` entry on a clean manifest, and answers one state: `active`, `held`, `parked`, `inactive` or `unknown`.

The verb writes nothing. It creates, cuts, appends and removes no file, it takes no supervisor lock (that lock would create its lock file), and it signals no process. The only locks are the shared lock of the manifest read and the lanes dir lock, both taken on handles opened for reading and held only while reading. 

Repair is not part of it: a torn tail is reported and left as it is (the cut is a separate step), and a corrupt file is reported (`state=unknown`, exit 2) and left as it is. The orphan reaper (not built) is to call the state rule.

## Usage

```
harness recover <ticket> --manifest-dir <absolute-dir> --lanes-dir <absolute-dir> --config <file> --log <absolute-file>
```

## Options

- `--manifest-dir <absolute-dir>`: the folder holding `<ticket>.jsonl`, the ticket's resource manifest. The manifest must be there: a missing one is exit 2 with no stdout line.
- `--lanes-dir <absolute-dir>`: the lanes dir `harness lane` reads and writes. The records are read under the lanes dir lock, as `lane list` reads them. A missing dir holds no lane (`lane=none`); a dir that `lane list` refuses is exit 2.
- `--config <file>`: the config source, read the way the lane verbs read it. Its `lanes.count` bounds the legal record names `lane-<n>`, so the same config must be passed that the lane verbs of this workspace run with.
- `--log <absolute-file>`: the event log of the ticket. A missing log prints `log=missing` and does not change the state.

Each option is given once, with a value. The three path values are absolute, not empty, and not spelled with a trailing `/` or a `.` or `..` part (the rule `harness lane` applies to `--lanes-dir`: such a spelling can resolve through a symbolic link at the end of the path). `<ticket>` is the ticket id: 1 to 128 plain characters (letters, digits, `.`, `_`, `-`), not starting with `.`.

`harness recover` with no argument prints this usage line and exits 2. The verb is not named in the usage line the bare `harness` prints.

## The line

One stdout line, ended by one newline, nothing else on stdout:

```
recover ticket=<id> lane=<n|parked|none> manifest=<clean|torn|corrupt> frag=<none|raw|parsable> log=<clean|torn|corrupt|missing> logfrag=<none|raw|parsable> live=<k> dead=<k> unknown=<k> state=<active|held|parked|inactive|unknown>
```

For example, a ticket whose `sleep` was killed with `kill -9` while it held lane 1:

```
recover ticket=t1 lane=1 manifest=clean frag=none log=clean logfrag=none live=0 dead=1 unknown=0 state=held
```

| field | holds |
| --- | --- |
| `ticket` | the ticket id as given |
| `lane` | the lane number of the ticket's live lane record; `parked` when the ticket has a parked record and no live one; `none` when it has neither |
| `manifest` | `clean`: every complete line is valid, the file holds a root line and ends with a newline; `torn`: a final fragment with no newline; `corrupt`: a complete line that is not valid, a line that breaks a state rule of the manifest, a file over 1 MiB, or a file with no torn tail that holds no root line (an init that did not land) |
| `frag` | the kind of the manifest's torn fragment: `parsable` when it decodes as a whole valid line of this ticket (the write landed, its newline did not), `raw` otherwise; `none` when the manifest is not torn |
| `log` | `clean`, `torn` or `corrupt` for the event log by the same line rules; an empty log is `clean`; `missing` when the file is not there |
| `logfrag` | the kind of the log's torn fragment, `parsable` or `raw`; `none` when the log is not torn |
| `live` | live `process` entries whose pid answers the probe and whose start time equals the recorded `pid_start_ms` |
| `dead` | live `process` entries whose pid provably does not exist, or whose start time differs from the recorded one |
| `unknown` | live `process` entries the probes could not classify |
| `state` | the state, by the rule below |

Corruption wins over a torn tail (the manifest's and the log's own reader rule), so a file that has both prints `corrupt` and `frag=none` / `logfrag=none`. A damaged read carries no entries: `live`, `dead` and `unknown` are `0` when the manifest is not `clean`.

## Liveness

On a clean manifest, every live `process` entry is counted once, through the supervisor's own probes (`/bin/kill -0 <pid>` by absolute path, then the start time read of `manifest.rs`):

- `live`: the pid answers the probe and its start time equals the recorded `pid_start_ms` (exact on Linux, within 2000 ms elsewhere, where `ps` knows whole seconds).
- `dead`: the probe ran and proved that no such pid exists, or the pid exists and its start time differs (the number was re-used by another process). A dead entry is counted, never removed.
- `unknown`: every other answer. The helper could not run, or ran and failed without naming `no such process` or a permission error; the pid exists but is not this user's to signal (the probe answered not permitted), which proves neither that it is the recorded process nor that it is gone; or the pid answers but its start time cannot be read.

An unknown answer is never turned into a live or a dead one.

## The state rule

In order:

1. A corrupt manifest or a corrupt log gives `unknown` and exit 2.
2. A torn manifest or a torn log gives `unknown` and exit 3.
3. `unknown` above 0 gives `unknown` and exit 3.
4. `live` above 0 gives `active`.
5. A live lane record of the ticket gives `held`.
6. A parked record of the ticket gives `parked`.
7. Otherwise `inactive`.

The last four exit 0. A missing log changes none of this: it is reported in `log=` only.

`held` means the lane record is still there, which after a crash is the usual case: a lane is freed by `harness lane release`, by `park` or by `stale --apply`, never by a dead process. Whether a session of the host is still alive is `harness lane stale`'s question, not this verb's.

## Exit codes

| code | meaning |
| --- | --- |
| 0 | the state is `active`, `held`, `parked` or `inactive` |
| 2 | a refusal: nothing on stdout and one `harness: error: ` line on stderr (led by the verb's usage line when the ticket is missing or given twice, or an option is unknown, repeated or has no value), or the state is `unknown` because the manifest or the log is corrupt (the line is printed) |
| 3 | the state is `unknown` because a file is torn or an entry could not be classified (the line is printed and the stderr line names the torn tail or the entry count) |

## Refused with no stdout line

Each of these is exit 2 before a line is printed:

- a bad command line: a missing or repeated option, an option without its value, an unknown option, a missing `--config`, an empty value, a relative path, a path ending with `/` or holding a `.` or `..` part, no ticket, two tickets, a ticket id that is not 1 to 128 plain characters or starts with `.`;
- a ticket with no manifest file under `--manifest-dir`;
- a manifest or a log that is a symbolic link (a dangling one too), a folder, or anything but a regular file;
- a manifest that cannot be read, or one a writer holds locked for more than 10 seconds (the reader's own busy refusal); a log that cannot be read or is over its 64 MiB read cap;
- a config that is missing or does not load;
- a lanes dir that fails to read: a link, a file, or any record `lane list` refuses (a name that starts with `lane-` but is not `lane-<n>` with `n` from 1 to the config `lanes.count`, a damaged record, a repeated ticket).


## Library door

`recover::recover_at(ticket, manifest_dir, lanes_dir, config, log, helper)` in `core/rust/harness/src/recover.rs` is the verb without its command line: it returns the line, the exit code and the stderr line. Its last parameter is the ABSOLUTE path of the kill helper the probes run; the command passes `/bin/kill`. A path where nothing exists makes every live `process` entry of a clean manifest `unknown`, which is how the unknown rule is tested without a flag or an environment variable. `recover::count_pid(helper, pid, recorded)` is the probe of one entry.

## What this version does not do

- It does not cut a torn tail, move a manifest entry or clean anything. The reaper (ticket `p2c-orphan-reaper`, not built) is to call the state rule; the cut (ticket `p2c-recover-cut`, not built) is its own step.
- A pid of 1 can never be a `process` entry: the manifest reader refuses it on a line, so a line planted with it reads as corruption.
- The start time is exact on Linux; elsewhere it is read from `ps` in whole seconds and compared within 2000 ms, so outside Linux a re-used pid whose start time reads within 2000 ms of the recorded one is not told apart.
- A lanes claim, release or park is not guaranteed to survive a crash (the lanes dir is not fsynced), so after a crash `lane=` can print what the lanes dir held before a step the crash lost (`none` or `parked` after a lost claim, the lane number after a lost release or park), or the result of a step only part of which landed.
- The manifest or log is read, then its torn fragment is read a second time for `frag=` / `logfrag=`. The manifest is read under its shared lock and a manifest writer refuses to append onto a torn tail, so its tail does not move between the two reads unless something other than a manifest writer changes the file. The log is read with no lock: an append still being written can read as a torn tail (`log=torn`, exit 3) that is whole by the second read (`logfrag=raw`). A file changed in that window can report a `frag=` or `logfrag=` that no longer matches.
- The symlink check and the open are two calls. The read is refused when the file changed between them (the manifest: its identity is compared before and after the read; the log: the event log reader's own check); a swap and a swap back inside the window is not detected and a fifo swapped in before the open blocks the open (friction f-20261212-14).
- A process of the ticket that is not on its manifest (started by hand, or listed on a manifest under another `--manifest-dir`) is not seen.
- The lane records are checked against `lanes.count` of the `--config` given. A record above that count refuses the whole run, as it refuses `lane list`.
