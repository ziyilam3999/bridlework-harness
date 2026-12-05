# The goal store (WAITING-228)

A goal is the parent of tickets with its own finish line, one per focus group (WAITING-232 A). A goal that
spans tickets had no record and no finish line: the ticket schema and the plan index had no goal or parent
field, so work under "video 1" kept going into new tools. The goal store is the small ledger that fixes that:
an add row when the operator says yes to a goal, a reword row when its finish line moves, a close row when
it is met (with proof pointers) or dropped (with a reason), a mark row while a goal waits (a block, for at
most 4 hours) or is set aside (a pause), and an unmark row when that ends. A ticket names its goal in its
`goal` key, judged by `ticket intake --goal-store` (see the ticket side below).

**The store file is not in this repo.** It lives in the private overlay, like the owed store and the friction
inbox. It is named by `--store <absolute-file>` on each verb (a relative value is exit 2); there is no config
key. The file is created once by hand as an empty file: no verb creates it, so a wrong `--store` path cannot
start a second store. The file is append-only JSON lines. No clock runs in these verbs: times arrive by `--at`.

## The rows

Five row shapes, each one JSON object of string values, keys written in this order (a reader accepts any key
order but exactly the key set of its op; any other key set is store damage):

```
{"op":"add","id":"gs-video-1","at":"2026-11-26T23:49:00Z","by":"orch-a","title":"video 1 ships","done_when":"the first video is published","source":"pr:owner/repo#7"}
{"op":"reword","id":"gs-video-1","at":"2026-11-27T00:40:00Z","by":"orch-a","done_when":"the first video is published and linked from the menu","reason":"WAITING-229: the operator asked for a link"}
{"op":"close","id":"gs-harness","at":"2026-11-27T01:16:00Z","by":"orch-a","status":"met","ref":"pr:owner/repo#9","reason":""}
{"op":"mark","id":"gs-video-1","at":"2026-11-27T02:00:00Z","by":"orch-a","kind":"block","waiting":"WAITING-343","until":"2026-11-27T06:00:00Z"}
{"op":"mark","id":"gs-video-1","at":"2026-11-27T02:00:00Z","by":"orch-a","kind":"pause","ref":"pr:owner/repo#9"}
{"op":"unmark","id":"gs-video-1","at":"2026-11-27T03:00:00Z","by":"orch-a","kind":"pause"}
```

The last three rows are three shapes of one kind: a block mark, a pause mark and an unmark (they are three
examples, not one history). A block mark is written with `kind` `block` and holds `waiting` and `until`; a
pause mark is written with `kind` `pause` and holds `ref`; neither holds the keys of the other. An unmark
holds `kind` only.

Both keys `ref` and `reason` are present on a close row; the one that does not apply is empty. The state of
an id is `open` after its add row, and `met` or `dropped` after its close row; a reword row does not change
it, and neither does a mark or an unmark row.

| field | rule |
|---|---|
| `id`, `by` | a plain token: lowercase letters, digits, dash, underscore or dot, at most 64 bytes, not `.` or `..` |
| `at` | `YYYY-MM-DDTHH:MM:SSZ`, a real UTC instant (so `2026-02-30T00:00:00Z` is refused) |
| `title` | one non-blank line of at most 500 bytes (no control character, no U+2028, no U+2029) |
| `done_when` | the line rule of `title`, and not only `-`, `tbd` or `?` (any case, after trimming): a goal needs a finish line |
| `source` | `; `-separated proof pointers, the proof grammar of `docs/friction-inbox.md` (never empty) |
| `status` | `met` or `dropped` |
| `ref` | `; `-separated proof pointers, the proof grammar of `docs/friction-inbox.md` (never empty on a pause mark) |
| `reason` | the line rule of `title` |
| `kind` | `block` or `pause` (a mark row and an unmark row) |
| `waiting` | `WAITING-` then 1 to 9 digits with no leading zero, so `WAITING-0` and `WAITING-007` are refused (a block mark) |
| `until` | a UTC instant in the `at` form, later than `at` and at most 4 hours after it (a block mark; exactly 4 hours is accepted) |

Pairing: `met` needs `--ref` and takes no `--reason`; `dropped` needs `--reason` and takes no `--ref`.
Pairing is judged on values: an empty `--ref` or `--reason` counts as not given. A close row is checked in the
order id, at, by, status, pairing, then ref (met) or reason (dropped); an add row in the order id, at, by,
title, done_when, source; a reword row in the order id, at, by, done_when, reason; a block mark row in the
order id, at, by, waiting, until; a pause mark row in the order id, at, by, ref; an unmark row in the order
id, at, by, kind. No refusal message echoes a field value, with two exceptions: the id in the stdout
`goal refused id=<id> reason=<reason>` line of `check` and `show` (the id is scanned against the privacy list
first), and the ids in the cap refusal of `goal add` and `goal unmark --kind pause` on stderr,
`harness: goal refused: <n> goals are active: <id>, <id>, ...`: stored ids, which the store lint scanned on
this read before the cap step.

**Block and pause marks (WAITING-343 A, WAITING-337 A).** A mark names one goal and its kind. A block mark
carries the WAITING number the goal waits on and an end time, `until`, at most 4 hours after its `at`; the
limit is checked when the row is written, and the store lint refuses a stored row past it, so a reader takes
`until` as the end. A pause mark carries proof pointers and has no end time. A pause mark is open from its
row until an unmark of kind `pause` or the close of the id. A block mark is open from its row until an unmark
of kind `block`, the close of the id, or its `until`; a block past its `until` may be renewed by a new mark,
and an unmark of it is refused once it has ended. A goal holds one open block mark and one open pause mark at
the most: a second mark of a kind already open is refused. A paused or blocked goal stays `open`: `list`,
`check` and `ticket intake --goal-store` judge it as before, so a ticket for a paused goal is accepted.

**The cap on active goals (WAITING-335 A: "keep 3, your rule. A 4th goal is refused until you pause or close
one").** A goal is active when it is open and not paused; a block-marked goal is active. When 3 or more goals
are active, `goal add` of a new goal exits 1 and names the active ones, and `goal unmark --kind pause` is
refused the same way while 3 or more other goals are active, since the unmarked goal would leave more than 3
active. The cap is not a lint rule: a store that holds 4 active goals, written by hand or before this rule,
lints, and its next add is refused.

**The finish line and its changes (WAITING-229 Q4 A: reword, keep history).** The current finish line of a
goal is the `done_when` of its last reword row, else of its add row. Each reword row carries the new line and
the reason it moved; the line it replaced stays where it was, in the add row or in the reword row before,
with its own time. `goal show` counts the changes and prints each old line (see `harness goal show`).

**The id convention.** One id per focus group, named for the group: `gs-video-1`, `bw-harness-running`. The
id is the one goal id rule, and the `goal` key of a ticket uses it too (see the ticket side below). A new goal
needs the operator's yes in `--source`: the pointer names where the yes was given.

**There is no `--ask` and no `--group` flag.** The goal is the focus group, and ask rows name it in the
ledger (WAITING-232 A); there is no friction-group goal (WAITING-233 A). Either one is an unknown option,
exit 2.

## The verbs

Exit codes for the whole family: **0** ok; **1** a refused input (for `status`: one or more open goals are
IDLE); **2** usage, setup or a damaged store.

```
harness goal add --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --title <text> --done-when <line> --source <pointers>
harness goal list --store <absolute-file> [--open]
harness goal show --store <absolute-file> --id <id>
harness goal close --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --status <met|dropped> (--ref <pointers> | --reason <text>)
harness goal reword --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --done-when <line> --reason <line>
harness goal check --store <absolute-file> --id <id>
harness goal mark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind block --waiting <WAITING-n> --until <YYYY-MM-DDTHH:MM:SSZ>
harness goal mark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind pause --ref <pointers>
harness goal unmark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind <block|pause>
harness goal status --store <absolute-file> --lanes-dir <absolute-dir> --config <file> --tickets-dir <absolute-dir> --done-dir <absolute-dir> --groups <absolute-file> --at <YYYY-MM-DDTHH:MM:SSZ>
```

| code | meaning | line |
|---|---|---|
| 0 | ok | the verb's output lines on stdout |
| 1 | a refused input | `harness: goal refused: <reason>` on stderr; the `goal refused id=<id> reason=<reason>` line of `check` and `show` is on stdout |
| 1 | `status` only: one or more open goals are IDLE | every line on stdout, as on exit 0; stderr is empty (see `harness goal status`) |
| 2 | usage, setup or a damaged store | `harness: error: <reason>` on stderr |

A non-zero exit prints nothing on stdout, except the `goal refused` line of `check` and `show`, and the
whole output of `status` on exit 1 (exit 1 prints all lines; it is a verdict, not a refused input).

### `harness goal add`

Checks, in this order: (1) flags: an unknown option, an unexpected argument, a flag given twice or missing
its value is exit 2; a missing required flag is exit 2 in usage order (store, id, at, by, title, done-when,
source); (2) `--store` absolute, else exit 2; (3) the field rules, exit 1; (4) the privacy list loads, else
exit 2: an unscanned row is never stored; (5) the privacy scan of each field of the new row (id, at, by,
title, done_when, source), a hit is exit 1 naming the field and the classes; (6) the store path stat:
missing (or under a file) is exit 2 `the goal store does not exist`; anything but a regular file (a symbolic
link, a folder, a fifo) is exit 2 `the goal store is not a regular file`; (7) the open, read and append, no
create, with `O_NOFOLLOW` and `O_NONBLOCK`: the open itself refuses a link, so a link swapped in between the
stat and the open is exit 2 `the goal store cannot be opened` and nothing is written through it; the handle
is re-checked to be a regular file; (8) a blocking exclusive lock on that handle, held from the read to the
write, no time limit; (9) the store lint, exit 2; (10) the id is already in the store (open or closed), exit
1; (11) the cap: 3 or more goals are active, exit 1 `3 goals are active: <id>, <id>, <id>` with every active
id in add-row order (the number is the count, so a hand-written store of four names four); (12) one line is
written and synced. Success: exit 0, stdout `goal added id=<id> state=open`. A refusal in steps 1 to 11
leaves the store byte for byte unchanged and creates no file. Parent folders of the store
path are followed, so a linked parent folder is accepted; only the last part must not be a link: the stat
refuses it in step 6, and the open of step 7 is the backstop for a link swapped in after the stat. No test
can drive a verb to the open with a link in place, because the stat refuses it first, so that backstop
(`O_NOFOLLOW`: `0x100` on macOS) is pinned by a unit test of the open alone (`goal.rs`,
`the_open_itself_refuses_a_link`), for a read as for a write.

### `harness goal list`

Checks: flags, store path, the privacy list, the stat, a read-only open, a shared lock, the store lint: any
failure is exit 2 as in add. Output, one line per goal in the order of its add row, then one count line:

```
goal id=<id> state=<open|met|dropped>
goal open=<o> met=<m> dropped=<d>
```

With `--open`, only the open goals' lines, then `goal open=<o>`. Ids, state words and numbers only, as
`owed list`: no title, done_when, source, ref or reason text is printed. `list` writes nothing.

### `harness goal show`

Checks: flags, store path, the id rule (exit 1, on stderr), the privacy list, the scan of the id, the stat,
the read-only open, the shared lock, the store lint. Output for an open goal, exactly:

```
goal id=<id> state=open
title: <title>
done_when: <done_when>
added <at> by <by> source: <source>
```

For a closed goal the first line has `state=<met|dropped>` and one last line follows:
`closed <at> by <by> ref: <ref>` (met) or `closed <at> by <by> reason: <reason>` (dropped).

**A goal with no reword row shows exactly as above**: the output of `show` is unchanged by `reword` when
there is no reword row, and by `mark` and `unmark` when there is no mark row, with no count line. With n
reword rows (n >= 1), `done_when:` prints the current line (the line of the last reword row), the next line
is `done_when_changes: <n>`, and after the `added`
line comes one line per reword in store order, `reworded <at> by <by> was: <the line before it> reason:
<reason>`, then the closed line if any. For two rewords of the goal above:

```
goal id=gs-video-1 state=open
title: video 1 ships
done_when: the first video is published, linked and reviewed
done_when_changes: 2
added 2026-11-26T23:49:00Z by orch-a source: pr:owner/repo#7
reworded 2026-11-27T00:40:00Z by orch-a was: the first video is published reason: WAITING-229: the operator asked for a link
reworded 2026-11-27T02:00:00Z by orch-a was: the first video is published and linked from the menu reason: the review step was added
```

The first `was:` line is the `done_when` of the add row; each next one is the line of the reword row before.

With mark rows, the reword, mark and unmark lines come after the `added` line in store order, then the closed
line if any. Each mark row prints one line, `marked <at> by <by> block waiting=<WAITING-n> until=<UTC>` or
`marked <at> by <by> pause ref: <ref>`, and each unmark row one line, `unmarked <at> by <by> <block|pause>`.
A mark that has ended still prints: `show` prints the history. For a goal that was blocked, then unblocked,
then paused:

```
goal id=gs-video-1 state=open
title: video 1 ships
done_when: the first video is published
added 2026-11-26T23:49:00Z by orch-a source: pr:owner/repo#7
marked 2026-11-27T02:00:00Z by orch-a block waiting=WAITING-343 until=2026-11-27T06:00:00Z
unmarked 2026-11-27T05:00:00Z by orch-a block
marked 2026-11-27T06:00:00Z by orch-a pause ref: pr:owner/repo#9
```

The pause mark's line prints its stored `ref`, as the `met` close line does.

**A chosen difference from the owed store:** `show` prints stored text (title, done_when, source, ref,
reason), which `owed list` never does. The rows were scanned on write, and every read scans every stored row
again (see Privacy), so nothing reaches stdout that has not passed the scan under the list of this run.

### `harness goal close`

Checks, in this order: flags (required order store, id, at, by, status); `--store` absolute; the close-row
field rules (a `--status` other than `met` or `dropped`, a bad `--ref` pointer, a broken pairing, a
`--reason` that is blank, holds a control character or is over 500 bytes: exit 1 naming the field); the
privacy list; the privacy scan of id, at, by, status, ref, reason; steps (6) to (9) of add; then, exit 1
with the store unchanged: `id is not in the store`, `id is already closed`, `at is before the last row of
the id` (both times have one fixed format, so a string compare is a time compare; the time compared is
the one of the last row of the id: its add row, its last reword row once the finish line moved, or its
last mark or unmark row); then
one close row is written and synced. Success: exit 0, stdout `goal closed id=<id> state=<met|dropped>`.

A close of `met` needs a valid `--ref` (plan 5.14: "a close row is `met` with proof pointers (the inbox proof
grammar)"; the WAITING-229 pass field): the gs-video-1 goal closes only with a proof pointer. `met` with no
`--ref`, an empty `--ref`, or a `--ref` that is not a pointer list is exit 1.

### `harness goal reword`

A finish line that moves is changed with `reword`, never by a second add row of the id (that is exit 1,
repeated id) and never by editing the store: the old line stays, with its time and reason (WAITING-229 Q4
A: "Reword, keep history"). `list` and `check` do not change with a reword row: `list` prints ids, states
and counts, and `check` judges open or closed only.

Checks, in this order: flags (an unknown option, an unexpected argument, a flag given twice or missing its
value is exit 2; a missing required flag is exit 2 in usage order: store, id, at, by, done-when, reason);
`--store` absolute; the reword-row field rules, exit 1 naming the field:

- `id` and `by`: the token rule (a malformed id such as `A63` is exit 1 before the privacy list is looked for)
- `at`: a real UTC time (so `2026-02-30T00:00:00Z` is refused)
- `done_when`: the add rule: one non-blank line of at most 500 bytes, no control character (a tab is one),
  and not only `-`, `tbd` or `?`
- `reason`: one non-blank line of at most 500 bytes (never empty: a moved line has a reason)

then the privacy list (exit 2 without it: an unscanned row is never stored); the privacy scan of id, at,
by, done_when, reason (exit 1 naming the field and the classes); steps (6) to (9) of add; then, exit 1 with
the store unchanged: `id is not in the store`, `id is already closed` (a `met` or `dropped` goal is history),
`at is before the last row of the id` (earlier than the add row, than the last reword row or than the last
mark or unmark row; the same time is accepted), `done_when is the current finish line of the id` (a reword
must move the line; the line of an
earlier reword is a line the goal may move back to); then one reword row is written and synced. Success:
exit 0, stdout `goal reworded id=<id> changes=<n>`, where n is the number of reword rows of the id after this
one. A refusal in any step before the write leaves the store byte for byte unchanged.

### `harness goal mark`

`harness goal mark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind block
--waiting <WAITING-n> --until <YYYY-MM-DDTHH:MM:SSZ>` writes a block mark; the same call with `--kind pause
--ref <pointers>` writes a pause mark. `--kind` decides which flags the verb takes, so it is judged before
the flags of the kind.

Checks, in this order:

- flag form, exit 2: an unknown option, an unexpected argument, a flag given twice or missing its value;
- the common required flags, exit 2 in usage order (store, id, at, by, kind: `--<flag> is required`);
- `--store` absolute, else exit 2;
- the `--kind` value, exit 2: one other than `block` or `pause` is `kind must be block or pause`;
- a flag of the other kind, exit 2: `--ref` with `block` (`--ref is taken only with --kind pause`), or
  `--waiting`, then `--until`, with `pause` (`--<flag> is taken only with --kind block`);
- the required flags of the kind, exit 2: for `block`, `waiting` then `until`; for `pause`, `ref`
  (`--<flag> is required`);
- the mark-row rules, exit 1 naming the field: the token rule for `id` and `by`; `at` a real UTC time;
  `waiting` is `WAITING-` then 1 to 9 digits with no leading zero; `until` a real UTC time, later than `at`
  and at most 4 hours after it; `ref` a pointer list, never empty;
- the privacy list (exit 2 without it: an unscanned row is never stored);
- the privacy scan of id, at, by, kind, waiting, until, ref (exit 1 naming the field and the classes);
- steps (6) to (9) of add;
- then, exit 1 with the store unchanged: `id is not in the store`, `id is already closed`, `at is before the
  last row of the id`, `a block mark of the id is open`, `the id is paused`;
- then one mark row is written and synced.

Success: exit 0, stdout `goal marked id=<id> kind=<block|pause>`. The cap is not checked here: a mark adds
no goal.

### `harness goal unmark`

`harness goal unmark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind
<block|pause>` ends the open mark of that kind.

Checks, in this order: flags (a missing required flag is exit 2 in usage order: store, id, at, by, kind);
`--store` absolute; the unmark-row rules, exit 1 naming the field (the token rule for `id` and `by`, a real
UTC `at`, `kind must be block or pause`); the privacy list; the privacy scan of id, at, by, kind; steps (6)
to (9) of add; then, exit 1 with the store unchanged: `id is not in the store`, `id is already closed`, `at
is before the last row of the id`, `no block mark of the id is open` or `no pause mark of the id is open`
(never written, already ended, or a block past its `until`); for a pause, the cap: with 3 or more other goals
active the refusal is `3 goals are active: <id>, <id>, <id>` with every other active id in add-row order (the
number is the count of other active goals, so 4 others print `4 goals are active: ...`), since unmarking would
leave more than 3 active; then
one unmark row is written and synced. Success: exit 0, stdout `goal unmarked id=<id> kind=<block|pause>`.

A close or a reword of a goal is dated at or after its last row, marks and unmarks included: one dated before
a mark or an unmark row of the id is exit 1 `at is before the last row of the id`.

### `harness goal check`

Checks, in this order: flags; `--store` absolute; the id rule (a malformed id such as an upper-case token is
exit 1 `harness: goal refused: id must be a plain token ...` on stderr, the value not echoed, and this comes
before the store is read); the privacy list; the scan of the id; the stat, the read-only open, the shared
lock, the store lint. Then:

```
goal ok id=<id> state=open            (exit 0, an open goal)
goal refused id=<id> reason=unknown   (exit 1, no such id)
goal refused id=<id> reason=closed    (exit 1, a met or dropped goal)
```

The two refusal lines are on stdout with nothing on stderr. A damaged store is exit 2 with nothing on stdout:
`check` never prints `goal ok` for a store it could not read whole.

### `harness goal status`

```
harness goal status --store <absolute-file> --lanes-dir <absolute-dir> --config <file> --tickets-dir <absolute-dir> --done-dir <absolute-dir> --groups <absolute-file> --at <YYYY-MM-DDTHH:MM:SSZ>
```

The engine verb of plan row A72 (ticket `a72-goal-status`, the second half of plan ticket 3): the state of
each open goal at `--at`, read from proof, never from a typed note. It retires the host script
`a72-group-check`. "Running" is read from proof (a bench in use, a bench job just finished, the group's files
changing, or a start file), and a line in an "owed" list, a filed ticket that has not started, a WAITING item
one step needs while others could go on, or a wiki or tracker PR about the group is none. An unknown or stale
proof never makes a goal RUNNING. A goal is RUNNING only on a fresh proof: with none it reads IDLE, PAUSED or
BLOCKED.

Flags, each exactly once and each required, else exit 2 (`--<flag> is required` in usage order; an unknown
option is `unknown option`, a flag given twice is `a flag was given twice`):

- `--store`: the goal store, absolute (`--store must be an absolute path`).
- `--lanes-dir`, `--tickets-dir`, `--done-dir`, `--groups`: absolute (`--<flag> must be an absolute path`), and
  as the lane verbs spell their folders, not ending with `/` and holding no `.` or `..` part
  (`--<flag> must not end with a slash or hold a . or .. part`).
- `--config`: the lanes config, read as every lane verb reads it; its `lanes.count` bounds the lane record
  names. It is the one input that may be a link.
- `--at`: the time judged, `YYYY-MM-DDTHH:MM:SSZ`. No clock runs: the same inputs at the same `--at` give the
  same answer. Any real instant of the form is judged, a far one included, and by the same rules as any
  other: a file time or a `finalized_at` more than 30 minutes before it is stale and gives no proof, while a
  live lane, or a done record finished 0 to 30 minutes before it, still proves RUNNING. Times are held wide
  enough for that: no `--at` and no `finalized_at` of 12 digits can wrap.

**The groups file** (`--groups`) is overlay data; no path of it is in this repo. A regular file, not a link
and not a folder, at most 64 KiB, utf-8, not empty. Blank lines and lines starting `#` are skipped. One block
per goal id:

```
goal bw-harness-running
evidence=/absolute/evidence/folder
prep=/absolute/prep/folder
```

A `goal <id>` line (the goal id rule above) opens a block; `evidence=<path>` and `prep=<path>` lines follow,
each repeatable, each path absolute with no `..` part. A key line before any `goal` line, an unknown key, a
relative path, a bad id, a second `goal` line for an id that already has a block, or a path whose text an
earlier line of any block already names is exit 2 `the groups file has a bad line at line <n>`. The names are
compared byte for byte, as written: a path text that is already named is refused, and two spellings of one
folder are not detected. `<R>/ev-a` in one block and `<R>/ev-a/` or `<R>/ev-a/.` in another are both taken,
and so are a folder and one nested in it; then one file can prove both goals. Every line is checked, the
blocks of closed goals included. A block for an id not in the store is exit 2 `the groups file names a goal
not in the store at line <n>`; a block for a closed goal is then ignored (its paths are not looked at).

**The launch record home.** The `launch` folder in a goal's first evidence path holds one record per launch,
`launch/<helper-name>.start`, holding one UTC time line. The verb does not read that line: the modification
time of the record is its time. Only the first evidence path is read for launch records: the `launch` folder
of a later evidence path of the same goal is not looked at.

**What is read, and when.** Every run checks every input, whatever the state of a goal: a paused, blocked or
already RUNNING goal whose evidence, prep or launch path is broken is exit 2 at once, so a bad path is never
hidden until the goal needs it.

- The store: the privacy list, then the stat, the read-only open, the shared lock and the store lint, as
  `check` reads it. The two locks (store, lanes dir) are taken one after the other, never together.
- The lanes dir: read under the lanes lock, as `lane list` reads it, so a claim in flight is never half seen.
  A missing lanes dir holds no lane. Live records only: a parked record is no proof of work.
- A ticket file (`<tickets-dir>/<ticket>.json`) is read for a live lane and for a done record finished 0 to
  30 minutes before `--at`, since only then does its `goal` key decide anything; a regular file, not a link,
  its `id` equal to its file name. The missing ticket file of an older record is not read and is not exit 2.
- Every `.done` in `--done-dir`, at any age (its age is the `finalized_at=` line inside it, so it must be read
  to be judged). Only names ending `.done` are read; the stem follows the id rule, else exit 2
  `a done record file name is outside the id rule`, a name that is not utf-8 included (it is refused as `plan
  check` refuses it, never skipped); each is a regular file, not a link, read whole up to 64 KiB; its first
  line must be `ticket=<stem>`, else exit 2. A record that is not utf-8 is exit 2 too.
- Evidence and prep paths: stat'ed without following a link. A path that is not there gives no proof. A path
  that is there must be a real folder (a link or a regular file at the top path is exit 2); a folder that
  cannot be read is exit 2. Each folder is walked: regular files only, a link is skipped and never followed.
  The evidence walk skips the top `launch` folder of each evidence path, and only that one (a folder named
  `launch` further down is walked); the prep walk skips nothing. A file of the top `launch` folder that is
  not a `*.start` record is no proof at all: the launch reader counts `*.start` records alone.

**The state of one goal.** The first that holds:

1. **PAUSED**: a pause mark in effect at `--at` (written at or before `--at`, not ended by a pause unmark at
   or before `--at`).
2. **BLOCKED**: a block mark in effect and `--at` before its `until`; exactly at `until` is not BLOCKED. A
   renewed block shows its newer mark.
3. **RUNNING**, by the first proof in this order:
   - a live lane whose ticket's `goal` key names the goal (`proof=lane-<n>`);
   - a done record of a ticket of the goal whose `finalized_at` is 0 to 30 minutes before `--at`
     (`proof=done`);
   - the newest `*.start` record 0 to 30 minutes before `--at` (`proof=launch`);
   - the newest file of the evidence walk 0 to 30 minutes before `--at` (`proof=evidence`);
   - a run of prep (`proof=prep`): the prep times at or before `--at` split into runs at every gap over
     30 minutes; the newest time must be 0 to 30 minutes old and the run must have started at most 2 hours
     before `--at`. Getting a ticket ready counts as work for at most 2 hours in a row (WAITING-336 A,
     WAITING-342 A).
4. else **IDLE**.

Mark and unmark rows are judged by their own times: one dated after `--at` is not yet in effect. The add and
close rows are taken as written: a goal whose add row is dated after `--at` is printed, and a goal whose close
row is dated after `--at` is closed and not printed.

**Boundaries.** An age of exactly 30 minutes counts and 30 minutes 1 second does not. A file time after
`--at` gives no proof. A gap of exactly 30 minutes joins the run. Exactly 2 hours of prep counts. A block mark
is open while `--at` is before its `until`; the mark's own limit of 4 hours is the store lint's rule.

**Done records.** Exactly one `finalized_at=` line whose value is 1 to 12 ASCII digits gives the time. A time
after `--at` gives no proof, however many digits it has. No such line, two or more, or another value gives no
proof too: the record counts for no goal, and the state of the goal is left to its other proofs, which can
still make it RUNNING. The file's own modification time is never used. Another value is anything but the
digits: `finalized_at=12x`, and `finalized_at=<digits>` with a carriage return at its end.

**The goal match.** A lane or a done record counts only for the open goal its ticket's `goal` key names.
Launch, evidence and prep count only for the goal whose block names the path. A goal with no block can still
be RUNNING by a lane or a done record.

**Output.** One line per open goal in add-row order, then the lanes that count for no goal, then the last line:

```
goal id=<id> state=RUNNING proof=<lane-<n>|done|launch|evidence|prep> age_min=<m>
goal id=<id> state=BLOCKED proof=block waits_on=WAITING-<n> until=<UTC>
goal id=<id> state=PAUSED proof=pause
goal id=<id> state=IDLE proof=none
lane=<n> goal=none
lane=<n> goal=<id> counted=no reason=closed
lane=<n> counted=no reason=not-in-store
GROUPS: <id>=<STATE> <id>=<STATE> ...
```

The four states are PAUSED, BLOCKED, RUNNING, IDLE. `age_min` is whole minutes from the proof's time to
`--at`, 0 for a lane. A live lane whose ticket has no `goal` key prints `lane=<n> goal=none`; one whose
ticket names a closed goal prints `lane=<n> goal=<id> counted=no reason=closed`; one whose ticket names a
goal not in the store prints `lane=<n> counted=no reason=not-in-store` and never the ticket's value, which no
store lint scanned. A done ticket with no key, or with a closed or unknown one, counts for none and prints
nothing. No stdout line holds a path or a ticket id.

The `GROUPS:` keys are goal ids (`bw-harness-running`), not group names, in the same order as the goal lines.
The cap on active goals is not checked here: a store that holds 4 active goals prints all of them. A store
with no open goal prints no `goal` line: the `lane=` lines of the lanes in use, then `GROUPS:`, and it exits 0,
since no goal is IDLE. The `GROUPS:` line stands alone only when no lane is in use.

**Exit codes.** Exit 0 when no open goal is IDLE. Exit 1 when one or more is: on exit 1 prints all lines on
stdout and stderr is empty, the one stated exception to the family rule above, so the `GROUPS:` line of a
turn-end bullet is the engine's own output. Exit 2 when an input cannot be trusted: stdout is empty and
stderr is one line `harness: error: <reason>`, the wording of the reader that owns the input (the store lint,
the lane verbs, the config loader, `plan check` for ticket files and done records); on exit 2 there is no
`GROUPS:` line at all, unlike the host script's `GROUPS: ERROR`, so a turn-end bullet with no `GROUPS:` line
is counted as a miss and fails closed: on exit 2 the output has no GROUPS: line. The new reasons:

- `--<flag> must be an absolute path`, `--<flag> must not end with a slash or hold a . or .. part`
- `the tickets folder is missing or cannot be read`, `the done folder is missing or cannot be read`
- `the tickets folder must be a real directory, not a link`, `the done folder must be a real directory, not a link`
- `ticket <id>: the ticket file is missing`, `done record <id>: is over 64 KiB`
- `the groups file is missing or cannot be read`, `the groups file must be a regular file, not a link`,
  `the groups file is not utf-8`, `the groups file is empty`, `the groups file is over 64 KiB`,
  `the groups file has a bad line at line <n>`, `the groups file names a goal not in the store at line <n>`
- `an evidence path cannot be inspected`, `a prep path cannot be inspected`, `an evidence path is not a
  real folder`, `a prep path is not a real folder`, `an evidence folder cannot be read`,
  `a prep folder cannot be read`, `a launch folder is not a real folder`, `a launch folder cannot be read`

A missing evidence, prep or launch path gives no proof and is not exit 2.

## Privacy

Every verb, reads included, needs the privacy list (`overlay::load`: `HARNESS_PRIVACY_LIST_SECRET` wins when
set, else `HARNESS_PRIVACY_LIST`; `HARNESS_PRIVACY_OLD_LIST` adds the drift check). Without a list every verb
exits 2 for a call with valid flags and fields. As in `owed add`, the field rules come first: a call with a
bad field or a malformed id exits 1 before the privacy list is looked for.

- add, close, reword, mark and unmark scan every field of the new row before the store is opened: a hit is
  exit 1 naming the field and the classes, and nothing is written.
- Every verb scans every stored row on every read, as the owed store lint does. A stored row that holds a
  token of the list (for example a token added to the list after the row was written) makes every verb exit
  2 with `the goal store has a privacy hit at line <n> in field <name> (<classes>)`, naming the line and the
  field, never the value. A newly listed token stops every verb until the row is fixed by hand. This holds
  for a call with valid flags and fields, as above: the field rules (exit 1) and the scan of the new row or
  of the id (exit 1) come before the store is read.
- `show` and `check` print the id, so the id is scanned too: an id holding a deny token is exit 1 on stderr
  and is never printed.
- `ticket intake --goal-store` scans the `goal` value of the ticket before it asks the store: a hit is exit 1
  `harness: ticket refused: goal: privacy hit (<classes>)`, and the value is never printed. The store rows
  are scanned on that read as on every other.

## The store lint

One criterion for every verb: at most 4194305 bytes are read through the locked handle, and a store over
4194304 bytes is refused. Each failure is exit 2, one stderr line, no row byte echoed, checked in this order:

- `harness: error: the goal store is over 4194304 bytes`
- `harness: error: the goal store is not utf-8`
- `harness: error: the goal store has a torn last line at line <n>` (a last line with no newline)
- `harness: error: the goal store has a bad row at line <n>: <reason>` for the first bad line, where
  `<reason>` is one of: `not one JSON object of strings` (a CR LF line end is such a row), `op must be add, close, reword, mark or unmark`,
  `the keys are not the key set of its op`, a field rule reason (a blank `done_when`, or
  one that is only `-`, `tbd` or `?`, is one on an add row or on a reword row: neither writes such a row; a
  blank or multi-line `reason` on a stored close row or reword row is one too; so are the field rule reasons
  of `kind`, `waiting`, `until` and `ref` on a stored mark row), `id is added twice`, `close
  names no earlier added id`, `id is closed twice`, `close is before the last row of its id`, `reword
  names no earlier added id` (a reword row before the add row of its id), `reword follows the close of its
  id`, `reword is before the last row of its id` (earlier than the add row or than the reword row before),
  `mark names no earlier added id` (a mark row before the add row of its id), `mark follows the close of its
  id`, `mark is before the last row of its id` (earlier than the add row or than the last reword, mark or
  unmark row of its id), `a block mark while another block mark of its id is open`, `a pause mark while its id
  is paused`, `unmark names no open mark of its kind` (an unmark before the add row of its id, after the close
  of its id, dated before the last row of its id, or with no mark of its kind open: never written, already
  ended, or a block past its `until`). A close or a reword dated before a mark or an unmark row of its id is
  one too: `close is before the last row of its id` or `reword is before the last row of its id`.
  The cap is not a lint rule: a store with 4 active goals lints.
- `harness: error: the goal store has a privacy hit at line <n> in field <name> (<classes>)` for the first
  hit over the stored fields in line order

An empty file is a store with no row. A torn last line after a crash blocks each verb until the line is
trimmed by hand.

## The ticket side

`harness ticket intake --goal-store <absolute-file> [--goal-before <absolute-file>]` reads the goal store
(`core/rust/harness/src/intake.rs`, `goal_step`; Unix only, as the store: on another build `--goal-store` is
exit 2). A ticket names its goal in its `goal` key (`docs/ticket-contract.md`). Without `--goal-store` intake
reads neither the store nor the before-list, and the `goal` key is checked for its shape only. With it:

- Flags, exit 2 before anything is read: each of the two at most once, each path absolute with no `..` part,
  `--goal-before` only beside `--goal-store`, and the two must not name the same file.
- The privacy list, the store and the before-list, in that order, are read before the ticket file. The store is
  read as `goal check` reads it: the stat, the read-only open, the shared lock, the store lint. A missing privacy
  list, or a store or a before-list that is missing, unreadable or damaged, is exit 2 whatever the ticket holds,
  one that fails the parse included: one stderr line `harness: error: <reason>`, nothing on stdout.
- The goal step comes after the plan link and before the repo map and the head check. Its refusals are exit 1,
  on stderr, with nothing on stdout:

```
harness: ticket refused: goal: privacy hit (<classes>)         (the goal value has a hit on the privacy list; the value is not printed)
harness: ticket refused: goal: unknown                         (the id is not in the store)
harness: ticket refused: goal: closed                          (the goal is met or dropped)
harness: ticket refused: goal: none given                      (no goal key and no --goal-before)
harness: ticket refused: goal: not on the before-list          (no goal key, and its id is not on the list)
harness: ticket refused: goal: changed since the before-list   (no goal key, its id is listed with another sha256)
```

A ticket with a `goal` key is judged by the store even when its id is on the before-list.

### The before-list

The file passed as `--goal-before` is plain utf-8 text, one line per old ticket:

```
<ticket id> <sha256>
```

- `<ticket id>` is the `id` inside the ticket JSON: 1 to 300 bytes with no blank and no control character. The
  list is matched by that id, not by the file name of the ticket.
- `<sha256>` is the sha256 of the ticket file's bytes, as 64 lower-case hex digits.
- One space between the two, a newline at the end of each line, an id on the list once.
- An empty file is a list of zero ids; a file of one newline reads the same.
- A list over 1048576 bytes is damage. As for the store, a linked parent folder is accepted, and the last part
  must be a regular file.

A damaged before-list is exit 2 whatever the ticket holds: one stderr line `harness: error: <reason>` and
nothing on stdout. `<reason>` is one of:

- `the goal before-list does not exist` (the path names no file, or runs through a file)
- `the goal before-list is not a regular file` (the last part is a link, a folder or a fifo)
- `the goal before-list cannot be opened` (a mode that bars the caller)
- `the goal before-list cannot be read`
- `the goal before-list is over 1048576 bytes`
- `the goal before-list is not utf-8`
- `the goal before-list has a torn last line at line <n>` (the file is not empty and its last line has no newline)
- `the goal before-list has a bad line at line <n>` (a line of another shape: one field, a sha of 63 digits or
  in upper-case, two spaces, a trailing space, a tab for the space, a blank id, a CR LF line end, a blank line)
- `the goal before-list lists an id twice at line <n>`

### The hand step

The before-list is written once, by hand, when a caller first passes `--goal-store` (the switch-on). Intake
reads it and writes nothing. The tickets filed before the switch-on hold no `goal` key, and without the list a
goal-less ticket is `goal: none given`.

The list is made from the ticket files as they stand at the switch-on:

1. Take the files that hold no `goal` key.
2. For each, write one line in the shape above: the `id` inside its JSON, one space, the sha256 of the whole
   file.
3. With no such file, leave the list empty.
4. Pass the list as `--goal-before <absolute-file>` beside `--goal-store`.

From then on the goal step judges an old ticket by the list:

- A listed ticket passes the goal step while the bytes of its file stay as they were. One byte changed is
  `goal: changed since the before-list`.
- A goal-less ticket that is not on the list is refused, so a ticket filed after the switch-on carries a `goal`
  key.
- A listed id whose file now holds a `goal` key is judged by the store; the list does not excuse it.

## Differs from the owed store

- The row shapes: an add row carries `title`, `done_when` and `source` (no `home`); a close row carries
  `status` `met` or `dropped` (not `done` or `dropped`).
- `done_when` has its own rule: a finish line that is blank or a placeholder is refused.
- `source` is required and is a pointer list: a new goal needs the operator's yes.
- Two more verbs: `show` prints the stored text; `check` gives the open or not-open verdict of one goal on
  stdout.
- One more verb and a third row: `reword` moves the finish line of a goal and keeps each old line with its
  time and reason; the owed store has no such row.
- Two more verbs and two more rows: `mark` and `unmark` record a block (at most 4 hours, with its WAITING
  number) or a pause; the owed store has no such rows.
- A cap on active goals: at most 3 are open and not paused.
- No `--ask` and no `--group` flag.

A value that starts with `--` is taken as the value. The one exception is the global flag: `harness` takes
the first `--testmode` of the command line, and the word after it when there is one, before the verb parses
its flags (the verb runs in test mode when that word is `synthetic-test`). A second `--testmode` is not
taken by the global flag: it reaches the verb like any other word, where it is an unknown option (exit 2)
or the value of the flag before it.

## Not in scope here

bw (T3); the live store and the first goal records (T4).
Tracking is in the plan (plan 5.14: "Tracked in the Job log rows of the goal tickets").
