# Recover (the state line after a crash)

`harness recover <ticket>` reads back the run state of one ticket after a crash and prints one line. A crash can leave three engine records behind and no step that reads them back together: the per-ticket resource manifest (`docs/resource-manifest.md`), the lanes dir (`docs/lanes.md`) and the event log (`docs/event-log.md`). `recover` reads all three, probes the pid of every live `process` entry on a clean manifest, and answers one state: `active`, `held`, `parked`, `inactive` or `unknown`.

Without `--apply` the verb writes nothing. It creates, cuts, appends and removes no file, it takes no supervisor lock (that lock would create its lock file), and it signals no process. The locks it takes are the shared lock of the manifest read and the lanes dir lock, both taken on handles opened for reading and held while reading. With `--apply` one write exists, the cut of a raw torn tail (the section `--apply` below).

A corrupt file is reported (`state=unknown`, exit 2) and left as it is, with or without `--apply`. A torn tail is reported; `--apply` cuts it when it does not decode as a whole line of its file. The orphan reaper (not built) is to call the state rule.

## Usage

```
harness recover <ticket> --manifest-dir <absolute-dir> --lanes-dir <absolute-dir> --config <file> --log <absolute-file> [--quarantine-dir <absolute-dir> --apply [--ts-ms <n>]]
```

## Options

- `--manifest-dir <absolute-dir>`: the folder holding `<ticket>.jsonl`, the ticket's resource manifest. The manifest must be there: a missing one is exit 2 with no stdout line.
- `--lanes-dir <absolute-dir>`: the lanes dir `harness lane` reads and writes. The records are read under the lanes dir lock, as `lane list` reads them. A missing dir holds no lane (`lane=none`); a dir that `lane list` refuses is exit 2.
- `--config <file>`: the config source, read the way the lane verbs read it. Its `lanes.count` bounds the legal record names `lane-<n>`, so the same config must be passed that the lane verbs of this workspace run with.
- `--log <absolute-file>`: the event log of the ticket. A missing log prints `log=missing` and does not change the state.
- `--quarantine-dir <absolute-dir>`: with `--apply`, the quarantine dir the cut tails are parked in, an existing real folder. It is required with `--apply`; without `--apply` it is accepted and nothing is written there.
- `--apply`: a flag with no value. It cuts a raw torn tail of the manifest, then of the log (the section below).
- `--ts-ms <n>`: a non-negative integer that names the two park files, `manifest-<n>.frag` and `log-<n>.frag`. The wall clock in ms when not given.

An option is given once. `--apply` is a flag and takes no value; the six other options take a value. The four path values are absolute, not empty, and not spelled with a trailing `/` or a `.` or `..` part (the rule `harness lane` applies to `--lanes-dir`: such a spelling can resolve through a symbolic link at the end of the path). `<ticket>` is the ticket id: 1 to 128 plain characters (letters, digits, `.`, `_`, `-`), not starting with `.`.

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

## `--apply`: the cut of a raw torn tail

A torn tail blocks the writer of its file: `harness manifest add` and `harness events append` refuse an append onto it. `--apply` is the repair step, and it is a move: the torn bytes are read under the writer lock, copied to the quarantine `@recover` folder, read back and compared, and then cut, so the bytes are kept. No complete line is changed. A step that fails cuts nothing.

What is cut: a torn tail that does not decode as a whole line of its file (`frag=raw`, `logfrag=raw`).

What is not cut:

- A whole-record tail (`frag=parsable`, `logfrag=parsable`): its write landed and its newline did not. Exit 3, the line is printed, and the stderr line is `recover: a whole-record tail is not cut; see docs/recover.md`. Hand fix, with the writer of the file stopped: decide whether that line is wanted. Wanted: append one newline byte to the file and run `harness manifest verify` (or `harness events verify`): exit 0 means the file is whole again. Not wanted: copy the tail to a file of your own, then shorten the file to its length ahead of the tail.
- A corrupt file: exit 2 with the line and its stderr line, as without `--apply`.
- A manifest that holds nothing but a fragment (no complete line ahead of the tail, so a cut would leave no root line): exit 2, no stdout line, and the stderr line is `recover: the manifest holds nothing but a fragment; not cut`. Hand fix, with the writer stopped: move the file aside, put an empty file in its place, run `harness manifest init` with the ticket's roots, then one `manifest add` per entry the root folder's content and the event log still show.

The order of a run with `--apply`:

1. `--quarantine-dir` must be an existing real folder. One that is missing or unreadable, a file or a link is exit 2 with no stdout line (`harness: error: --quarantine-dir ...`), and nothing is read.
2. Both files are read as without `--apply`. A corrupt one, or one with a whole-record tail, answers as above with nothing cut. When nothing is torn the line is printed with its code and no folder is made.
3. The manifest tail is cut, then the log tail. A file that is not torn is not opened for a cut.
4. The state is read again and that line is printed with its code (`manifest=clean frag=none`, `log=clean logfrag=none` when both were cut).

The cut of one file:

1. The file is opened with no link follow and the handle is checked to be the regular file a no-follow stat named. A link where the file is expected was refused by the read of step 2.
2. The exclusive lock a writer of the module takes is taken, with a wait of 10 seconds. A writer holding it longer is exit 3, nothing written, no stdout line, and the stderr line is `recover: the manifest is busy; nothing cut` or `recover: the log is busy; nothing cut`.
3. Under the lock the file is read and classified again, because the log is read with no lock in step 2 and a line still being written can read as torn there and be whole by now. Clean: no cut, the run goes on. Corrupt: exit 2 with the line and stderr line of a read made then. A whole-record tail: exit 3 as above. The cut uses the tail read here, not the one step 2 saw.
4. The tail is copied to `<quarantine-dir>/@recover/<ticket>/manifest-<ts_ms>.frag` or `log-<ts_ms>.frag`. The file is made with an exclusive create at mode 0600: a file of that name that is there is not overwritten (exit 2, `recover: manifest not cut: a park file of that name is there and is not overwritten`, or the same line naming the log).
5. The copy is synced with its folder, read back and compared with the tail. A compare that is not equal cuts nothing.
6. The handle's length is read again and must equal the length read under the lock. A changed length cuts nothing.
7. The tail is cut: the file is shortened in place, then synced. A compare that wrongly passed could lose a half line, so steps 5 and 6 come ahead of it.

When the manifest cut worked and the log step failed, the manifest stays cut with its park file, the log is unchanged, the exit is 2, nothing is on stdout and the stderr line starts `recover: log not cut:`. When the manifest step failed the log is not touched, the exit is 2 (3 when busy), nothing is on stdout and the stderr line starts `recover: manifest not cut:`.

The park folder: `@recover` and `@recover/<ticket>` are made with mode 0700 when missing and opened with no link follow. A link or a non-folder at one of them is exit 2 (`recover: manifest not cut: @recover is a link`, `... @recover/<ticket> is a link`, `... is not a folder`). A folder that cannot be made (a quarantine dir the user may not write) is exit 2 the same way. The park files stay: no step reads, moves or removes them.

A second run right after a cut reads both files clean and adds no park file. A park file name that is taken can come from a run that stopped between its copy and its cut: the tail is then still on the file and its copy is on the shelf; a run with another `--ts-ms` cuts it.

## Exit codes

| code | meaning |
| --- | --- |
| 0 | the state is `active`, `held`, `parked` or `inactive` |
| 2 | a refusal: nothing on stdout and one `harness: error: ` line on stderr (led by the verb's usage line when the ticket is missing or given twice, or an option is unknown, repeated or has no value; with `--apply` a bad `--quarantine-dir` is one too); the state is `unknown` because the manifest or the log is corrupt (the line is printed); or, with `--apply`, a cut step that failed (nothing on stdout, the stderr line starts `recover: manifest not cut:` or `recover: log not cut:`, and a manifest that holds nothing but a fragment has its own line) |
| 3 | the state is `unknown` because a file is torn or an entry could not be classified (the line is printed and the stderr line names the torn tail or the entry count); with `--apply`, a whole-record tail (the line is printed, the stderr line is the fixed one above) or a writer holding the lock past 10 seconds (nothing on stdout) |

## Refused with no stdout line

Each of these is exit 2 before a line is printed:

- a bad command line: a missing or repeated option, an option without its value, an unknown option, a missing `--config`, an empty value, a relative path, a path ending with `/` or holding a `.` or `..` part, a `--ts-ms` that is not a non-negative integer, `--apply` with no `--quarantine-dir`, no ticket, two tickets, a ticket id that is not 1 to 128 plain characters or starts with `.`;
- a ticket with no manifest file under `--manifest-dir`;
- a manifest or a log that is a symbolic link (a dangling one too), a folder, or anything but a regular file;
- a manifest that cannot be read, or one a writer holds locked for more than 10 seconds (the reader's own busy refusal); a log that cannot be read or is over its 64 MiB read cap;
- a config that is missing or does not load;
- a lanes dir that fails to read: a link, a file, or any record `lane list` refuses (a name that starts with `lane-` but is not `lane-<n>` with `n` from 1 to the config `lanes.count`, a damaged record, a repeated ticket).
- with `--apply`, a `--quarantine-dir` that is missing or unreadable, a file or a link.

## Library door

`recover::recover_at(ticket, manifest_dir, lanes_dir, config, log, helper)` in `core/rust/harness/src/recover.rs` is the verb without its command line: it returns the line, the exit code and the stderr line. Its last parameter is the ABSOLUTE path of the kill helper the probes run; the command passes `/bin/kill`. A path where nothing exists makes every live `process` entry of a clean manifest `unknown`, which is how the unknown rule is tested without a flag or an environment variable. `recover::count_pid(helper, pid, recorded)` is the probe of one entry.

`recover_at` takes no `--apply` and writes nothing. `recover::recover_apply_at(ticket, manifest_dir, lanes_dir, config, log, helper, options)` is the `--apply` run (`options` is a `recover::ApplyOptions`: the quarantine dir and the `ts_ms` of the park file names): it returns the stdout line (absent when the run stops with none), the exit code and the stderr line. `manifest::cut_manifest_tail(dir, ticket, park, ts_ms)` and `events::cut_log_tail(root, log, park, ts_ms)` cut one raw torn tail of one file under the writer lock; they take no tail and no length from their caller. `events::TailPark` is the park folder. The orphan reaper is to call `recover_at`.

## What this version does not do

- It does not move a manifest entry or clean anything. The reaper (ticket `p2c-orphan-reaper`, not built) is to call the state rule.
- `--apply` cuts a torn tail and does nothing else. A corrupt file, a whole-record tail and a manifest that holds nothing but a fragment are left for the hand fixes above, and no step removes a park file.
- A pid of 1 can never be a `process` entry: the manifest reader refuses it on a line, so a line planted with it reads as corruption.
- The start time is exact on Linux; elsewhere it is read from `ps` in whole seconds and compared within 2000 ms, so outside Linux a re-used pid whose start time reads within 2000 ms of the recorded one is not told apart.
- A lanes claim, release or park is not guaranteed to survive a crash (the lanes dir is not fsynced), so after a crash `lane=` can print what the lanes dir held before a step the crash lost (`none` or `parked` after a lost claim, the lane number after a lost release or park), or the result of a step only part of which landed.
- The manifest or log is read, then its torn fragment is read a second time for `frag=` / `logfrag=`. The manifest is read under its shared lock and a manifest writer refuses to append onto a torn tail, so its tail does not move between the two reads unless something other than a manifest writer changes the file. The log is read with no lock: an append still being written can read as a torn tail (`log=torn`, exit 3) that is whole by the second read (`logfrag=raw`). A file changed in that window can report a `frag=` or `logfrag=` that no longer matches. With `--apply` the cut reads its file again under the writer lock, so what it cuts is the tail that file holds then.
- The symlink check and the open are two calls. The read is refused when the file changed between them (the manifest: its identity is compared before and after the read; the log: the event log reader's own check); a swap and a swap back inside the window is not detected and a fifo swapped in before the open blocks the open (friction f-20261212-14).
- The cut's own open follows no link and blocks on no fifo: the handle is checked to be the regular file a no-follow stat named.
- The cut's lock is advisory: it binds writers that use the module. A writer outside the module that appends while the copy is made changes the length, and step 6 then cuts nothing.
- A process of the ticket that is not on its manifest (started by hand, or listed on a manifest under another `--manifest-dir`) is not seen.
- The lane records are checked against `lanes.count` of the `--config` given. A record above that count refuses the whole run, as it refuses `lane list`.
