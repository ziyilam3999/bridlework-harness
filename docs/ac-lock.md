# harness ticket ac-lock

The engine judge of the acceptance-criteria (AC) edit lock (plan row P5-rest part (b): editing the AC
after work starts is refused unless a Plan Change Proposal is approved). `--write` records the hash of a
ticket's AC when work starts. `--check` says whether the AC is unchanged, and refuses a change unless a
Plan Change Proposal record (`--pcp`) names the ticket, a typed approval, the locked hash and the hash now.

Nothing calls the verb yet (see Not covered): the `bw` calls are a follow-up ticket, so the plan row is
not met by this verb alone. A caller must treat every non-zero exit as a refusal.

## Synopsis

```
usage: harness ticket ac-lock <ticket-file> (--write <absolute-file> | --check <absolute-file> [--pcp <absolute-file>])
```

- `<ticket-file>`: the ticket file, read with the strict ticket reader (`docs/ticket-contract.md`). Only
  its `id` and its decoded `acceptance_criteria` list are used. `harness plan size`
  (`docs/plan-size.md`) is part (d) of the same plan row P5-rest: it reads the ticket with the same reader
  and uses only its `id` and `size`.
- `--write <absolute-file>`: the lock file to make. `<state>/logs/<id>.ac-lock` is the name `bw` will pass.
- `--check <absolute-file>`: the lock file to judge the ticket against.
- `--pcp <absolute-file>`: the Plan Change Proposal record, read only when the AC changed.
  `<state>/logs/<id>.pcp` is the name `bw` will pass.

Each flag is given at most once. Exactly one of `--write` and `--check` is given, and `--pcp` only beside
`--check`. Every flag path is absolute with no `..` part. The lock is not the ticket file and the pcp is
neither the lock nor the ticket file (also behind a symbolic link). A flag-shape error prints the usage
line above on stderr and exits 2 with stdout empty: no mode, both modes, `--pcp` beside `--write`, a
relative path, a path with a `..` part, a flag given twice, an unknown flag (also `--check=<path>`), a
flag with no value, no ticket file or two.

## The ticket id

The id is written into the lock and printed, so it must be a plain token (`events.rs` `token_ok`:
lower-case letters, digits, `-`, `_`, `.`; not `.`, not `..`) of at most 4013 bytes, so that its lock
fits the record cap below. Any other id is refused with `ticket-id` in both modes, before the lock or the
pcp file is read or made.

## Hash rule

`ac_sha256` is the SHA-256 of, for each criterion in list order: its UTF-8 byte length in decimal, `:`,
its bytes as the strict reader decoded them (so a JSON escape and the raw character are the same bytes),
then one LF. No Unicode normalisation, no trimming: NFC and NFD of the same look, a trailing blank, a
carriage return against a line feed, the order of the list and a repeated criterion each give another
hash. Nothing of any other key is hashed, so a re-indented ticket, reordered keys, CRLF line endings
between tokens, `\u` escapes and a changed title or objective change nothing.

The list `["one","two"]` hashes to `fb7b3c8d6325dfd77140909eb2ef32c2448ea7f6dfe7cee12fafba1f7a3f5e30`.

## The lock file

Exactly two LF-terminated lines, in this order, and nothing else (no CR):

```
ticket=<id>
ac_sha256=<hex>
```

`<hex>` is 64 lower-case hex characters. `--write` makes it; `--check` reads it.

## The Plan Change Proposal record (pcp file)

Exactly four LF-terminated lines, in any order, each key once and no other key:

```
ticket=<id>
approved_by=WAITING-<n>
old_ac_sha256=<hex>
new_ac_sha256=<hex>
```

- `ticket`: the ticket of the lock.
- `approved_by`: `WAITING-` then 1 to 9 digits, the first of them 1 to 9. It is typed and is not checked
  against the ask ledger (WAITING-464 Q2 A): a typed `WAITING-<n>` counts as approved for now and is a
  recorded self-asserted deviation. Checking it against the ask ledger is a later step.
- `old_ac_sha256`: the `ac_sha256` of the lock.
- `new_ac_sha256`: the hash of the AC as it is now.

One pcp path serves a ticket. A second change names the original lock hash as `old_ac_sha256` (the lock
is never rewritten, so it still holds the hash work started with) and replaces the first record.

## Reading the two files

Both are read with the same rules. A regular file of at most 4096 bytes, UTF-8, no carriage return
anywhere, no space and no tab anywhere, ended by a line feed, no blank line, every line `key=value`
with a plain-token key and one `=`.

Regular means `symlink_metadata` on the file's own name says a regular file, and the file can then be
opened and read. A symbolic link of that name is not regular, also when it points at a valid file; a
folder and a fifo are not regular. So are two more cases: the lookup fails with an error other than
not-found (a parent folder this user cannot search, a parent that is a plain file), or the regular file
cannot be opened or read (a file without read permission for this user). A lookup that finds nothing is
the `no-lock` or `no-pcp` of the Refusal list. A symbolic link in the path to the file is followed. The
file is opened with `O_NOFOLLOW` and `O_NONBLOCK`. A symbolic link swapped in after the lookup fails
the open. A fifo swapped in after the lookup does not fail the open and is not waited on: the open
returns at once. With no writer the read gives no bytes, which the shape check refuses (`lock-shape` or
`pcp-shape`). With a writer that has written nothing the read fails with EAGAIN (`lock-not-regular`
or `pcp-not-regular`). Bytes that a writer puts in the fifo are read and judged like those of a file
(Not covered). A file named by a hard link is regular and is accepted.

## `--write`

`--write` is create-only and leaves no partial lock. It writes `<lock>.part` with `create_new`
(`O_CREAT|O_EXCL`), so a `.part` of any kind (a file, a folder, a symbolic link, a dangling link, a fifo)
is refused and left as it was. The part is written and synced, then hard-linked to `<lock>`, which fails
when anything has that name (no replace). The part is then removed once, on every path, and never a
second time. Four paths:

- Link made, part removed: exit 0, stdout `ac-lock: written ...`.
- Link made, part not removed: the lock is made and the part stays. The verb exits 2 with stdout empty
  and one stderr line, `harness: error: the lock file is written but its part file cannot be removed`.
  That lock is whole (the two names are hard links to one synced file): `--check` reads it, and a second
  `--write` on that name is refused with `lock-exists`.
- Link failed because something took the lock name after the lookup: refused with `lock-exists` (exit 1).
  This run made no lock.
- Write, sync or link failed otherwise: exit 2 with `harness: error: the lock file cannot be written`.
  This run made no lock.

On the last two paths the removal is not reported: when it fails too, the part stays and the verb does
not say so. The folder of `<lock>` must exist, and this user must be able to write in it: the verb makes
no folder. No AC text is printed or written.

## Output

Exit 0 with stderr empty and stdout exactly one of:

```
ac-lock: written ticket=<id> ac_sha256=<hex>
ac-lock: unchanged ticket=<id>
ac-lock: changed-approved ticket=<id> pcp=<approved_by> now=<hex>
```

`--check` never writes: the lock and the pcp file are byte-identical after the run. An unchanged AC
never reads the pcp file: `--pcp` may hold a valid record, a record for another hash, a damaged record,
a folder or nothing at all, and the answer is still the unchanged line.

With stdout closed the exit code is unchanged, and a pass (exit 0) prints no line. A refusal or an
error still prints its stderr line (Standard streams).

## Standard streams

A stream that is closed before the verb starts (`>&-` for stdout, `2>&-` for stderr) is no error: the
standard library takes a write to it as done.

- stdout closed: the exit code is unchanged, and a pass (exit 0) prints no line. A refusal still
  exits 1 with its stderr line, and a usage error or a setup error still exits 2 with its line.
  After exit 0 nothing tells unchanged from changed-approved. At `--write` the lock is made whole:
  the stdout line lands in no file.
- stderr closed: the refusal line, the usage line and an error line are lost, and each exit code stays.

A stream that exists but cannot be written to (a pipe whose reader is gone, a full disk) is another
matter.

- The stdout line cannot be written or flushed: exit 2 with `harness: error: stdout cannot be written`.
  The verdict was made before its line: at `--write` the lock is made and the part removed, at `--check`
  nothing was written. A refusal prints nothing on stdout, so its exit 1 does not depend on stdout.
- A stderr line cannot be written: the process ends with exit 101, the exit of a Rust panic. It is
  non-zero, so a caller treats it as a refusal. Whether the lock was made is that of the path (Exit
  codes).

## Refusal

Exit 1, stdout empty, and one stderr line, exactly:

```
harness: ac-lock refused: <token>
```

For `ac-changed` alone the line adds three fields:
`ac-changed ticket=<id> locked=<hex> now=<hex>`.

`<token>` is one of:

- `ticket-id`: the ticket id is not a plain token.
- `lock-exists`: something already has the lock name (a file, a folder, a symbolic link, a dangling
  link). Left as it was.
- `lock-part-exists`: a `<lock>.part` is left over. Left as it was, and no lock is made.
- `no-lock`: the lookup of the lock name finds nothing.
- `lock-not-regular`: three cases (Reading the two files): the lock name is not a regular file, the
  lookup fails with another error, or the regular file cannot be opened or read.
- `lock-shape`: the lock is over 4096 bytes, not UTF-8, holds a carriage return, has no final line feed,
  a blank line, a missing, duplicated, reordered or third line, a space around `=`, a `ticket` that is
  not a plain token, or an `ac_sha256` that is not exactly 64 lower-case hex.
- `lock-ticket`: the lock names another ticket.
- `ac-changed`: the AC changed and no `--pcp` was given.
- `no-pcp`: the lookup of the pcp path finds nothing.
- `pcp-not-regular`: the same three cases for the pcp path.
- `pcp-shape`: the pcp breaks a rule of the lock shape, or has a missing key, a key given twice, an
  unknown key, a fifth line, or a hash value that is not exactly 64 lower-case hex.
- `pcp-ticket`: the pcp names another ticket.
- `pcp-approval`: `approved_by` is not `WAITING-` then 1 to 9 digits with no leading zero.
- `pcp-old`: `old_ac_sha256` is not the hash in the lock.
- `pcp-new`: `new_ac_sha256` is not the hash of the AC now.

The refusal line holds no path. The first failing check answers, in the order of the steps below. The
line needs a stderr that can be written to: with stderr closed the line is lost and the exit 1 stays;
with a stderr that cannot be written to the process ends with exit 101 (Standard streams).

## Order of steps

The first failing step stops the verb and prints on stderr.

1. Flag shape (exit 2, the usage line).
2. The ticket file, in both modes: missing or not a plain file, cannot be read, over 1 MiB, or refused
   by the strict reader (exit 2, `harness: error: <what>`); then the id (`ticket-id`, exit 1).
3. `--write`: the lookup of the lock name (`lock-exists` when something has it; exit 2 when the lookup
   fails otherwise), then `<lock>.part` (`lock-part-exists` when the name is taken; exit 2 when it
   cannot be made), then the write, the sync, the link and the one removal (the four paths of `--write`).
4. `--check`: the lock (`no-lock`, `lock-not-regular`, `lock-shape`, `lock-ticket`), then the compare.
   Unchanged: stdout `ac-lock: unchanged ...`, and the pcp file is not read.
5. Changed with no `--pcp`: `ac-changed`. With `--pcp`: the pcp file (`no-pcp`, `pcp-not-regular`,
   `pcp-shape`), then `pcp-ticket`, `pcp-approval`, `pcp-old`, `pcp-new`. Done: stdout
   `ac-lock: changed-approved ...`.

## Exit codes

- `0`: written, unchanged or changed-approved. One stdout line, unless stdout is closed (Standard
  streams).
- `1`: refused. One stderr line, stdout empty, unless stderr is closed or cannot be written (Standard
  streams).
- `2`: a usage error or a setup error, with stdout empty and one stderr line, unless stderr is closed or
  cannot be written (Standard streams).

A caller must treat every non-zero exit as a refusal: exit 2, and the exit 101 of Standard streams,
included.

A usage error prints the usage line of the Synopsis and makes nothing. A setup error prints
`harness: error: <what>`. The verb has these nine `<what>`, and no other. Each leaves stdout empty, and
each is one stderr line:

1. `the ticket file is missing or not a plain file` (both modes): the lookup of the ticket path fails
   (nothing has it, or its folder cannot be searched), or it is a folder, a fifo, or a link to one of
   those. A link to a plain file is followed and read.
2. `the ticket file cannot be read` (both modes): a plain file that cannot be opened or read, for
   example one without read permission for this user.
3. `the ticket file is over 1 MiB` (both modes): the file has more than 1048576 bytes. The verb reads no
   further than one byte over that; a file of exactly 1 MiB reaches the strict reader.
4. `the ticket file is refused: <text>` (both modes): the strict reader refuses the file. `<text>` is its
   message, with every control character, U+2028 and U+2029 as a space, so also this line is one line.
   That text can hold ticket content, so also a path.
5. `the lock file cannot be checked` (`--write`): the lookup of the lock name fails, and not because
   nothing has the name: a parent folder this user cannot search, or a parent that is not a folder.
6. `the folder of the lock file is missing` (`--write`): nothing has the lock name, and the folder of
   `<lock>.part` is missing.
7. `the lock file cannot be written` (`--write`): `<lock>.part` cannot be made for another reason (a
   folder this user cannot write), or the write, the sync or the link fails. A link that fails because
   the lock name was taken is not this line: it is `lock-exists`.
8. `the lock file is written but its part file cannot be removed` (`--write`): the link is made and the
   one removal of the part fails.
9. `stdout cannot be written` (both modes): the stdout line cannot be written or flushed.

The lock is made on two of the nine, both at `--write`: on 8, and the part stays; on 9, and the part is
removed. On 1 to 4 no lock is made, and the lock and the pcp file are not read. On 5 to 7 no lock is
made.

Two exit 2 lines of this verb are not the verb's own. Before the verb runs, the binary refuses an
argument that is not valid UTF-8: `harness: error: argument <n> is not valid UTF-8`, with stdout empty
and `<n>` the 1-based position of the argument, counted from the first one after the program name. And
on a build for a platform that is not Unix the verb is not built: `harness ticket ac-lock` then answers
exit 2 with `harness: error: ticket ac-lock is not available on this platform`.

## Not covered

- The `bw` calls, which are not built here: the write at bw start; the refusal on a non-zero `--check`
  exit at bw seat, bw seat --continue, bw helper, bw gate, bw update-base and bw finish, with the pcp
  file when it exists; pinning the lock and pcp files in the pin list; and the restart hint for a ticket
  started before the lock. A follow-up `bw` ticket builds them under the O1 exception of the operator
  menu WAITING-464 Q1.
- Who approves: `approved_by` is typed and is not checked against the ask ledger.
- The content of a Plan Change Proposal beyond its shape and the two hashes: the reason is not recorded
  here.
- A folder is never made: the folder of the lock must exist.
- A swap of the lock or pcp file between the lookup and the open: for a regular file, or for a fifo
  that a writer feeds with a whole record (Reading the two files). Not caught; the bytes read are
  judged.
- A standard stream that is closed or cannot be written is not reported to the caller as such: a pass
  with stdout closed prints no line and keeps its exit 0, and a stderr line that cannot be written
  ends the process with the exit 101 of a panic (Standard streams). Only the exit code is left then.
- `--check` does not rewrite the lock after an approved change, so an approved ticket stays approved as
  long as the pcp file stays beside the lock.
- Intake, the gate, the lane claim and the ticket contract: none of them change. `harness ticket gate`
  does not call this verb yet.
