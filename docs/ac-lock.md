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

Regular means `symlink_metadata` on the file's own name says a regular file. A symbolic link of that name
is not regular, also when it points at a valid file; a folder and a fifo are not regular. A symbolic link
in the path to the file is followed. The file is opened with `O_NOFOLLOW` and `O_NONBLOCK`, so a link or
a fifo swapped in after the lookup fails the open. A file named by a hard link is regular and is accepted.

## `--write`

`--write` is create-only and leaves no partial lock. It writes `<lock>.part` with `create_new`
(`O_CREAT|O_EXCL`), so a `.part` of any kind (a file, a folder, a symbolic link, a dangling link, a fifo)
is refused and left as it was; the part is written and synced, then hard-linked to `<lock>`, which fails
when anything has that name (no replace), and the part is removed. When the write, the sync or the link
fails, this run makes no lock, and the part is removed on a call whose result is not checked. One
exception, where the lock is made and the part stays: the link is made and the part cannot then be
removed. The verb then exits 2 with stdout empty and one stderr line,
`harness: error: the lock file is written but its part file cannot be removed`. That lock is whole (the
two names are hard links to one synced file): `--check` reads it, and a second `--write` on that name is
refused with `lock-exists`. The folder of `<lock>` must exist: the verb makes no folder. No AC text is
printed or written.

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
- `no-lock`: the lock file is missing.
- `lock-not-regular`: the lock name is not a regular file.
- `lock-shape`: the lock is over 4096 bytes, not UTF-8, holds a carriage return, has no final line feed,
  a blank line, a missing, duplicated, reordered or third line, a space around `=`, a `ticket` that is
  not a plain token, or an `ac_sha256` that is not exactly 64 lower-case hex.
- `lock-ticket`: the lock names another ticket.
- `ac-changed`: the AC changed and no `--pcp` was given.
- `no-pcp`: the AC changed and the pcp path holds nothing.
- `pcp-not-regular`: the pcp name is not a regular file.
- `pcp-shape`: the pcp breaks a rule of the lock shape, or has a missing key, a key given twice, an
  unknown key, a fifth line, or a hash value that is not exactly 64 lower-case hex.
- `pcp-ticket`: the pcp names another ticket.
- `pcp-approval`: `approved_by` is not `WAITING-` then 1 to 9 digits with no leading zero.
- `pcp-old`: `old_ac_sha256` is not the hash in the lock.
- `pcp-new`: `new_ac_sha256` is not the hash of the AC now.

The refusal line holds no path. The first failing check answers, in the order of the steps below.

## Order of steps

The first failing step stops the verb and prints on stderr.

1. Flag shape (exit 2, the usage line).
2. The ticket file: missing, not a plain file, over 1 MiB, not a valid ticket (exit 2, `harness: error:
   <what>`), then the id (`ticket-id`, exit 1).
3. `--write`: the lock name (`lock-exists`), then `<lock>.part` (`lock-part-exists`); a missing parent
   folder is exit 2. Done: stdout `ac-lock: written ...`.
4. `--check`: the lock (`no-lock`, `lock-not-regular`, `lock-shape`, `lock-ticket`), then the compare.
   Unchanged: stdout `ac-lock: unchanged ...`, and the pcp file is not read.
5. Changed with no `--pcp`: `ac-changed`. With `--pcp`: the pcp file (`no-pcp`, `pcp-not-regular`,
   `pcp-shape`), then `pcp-ticket`, `pcp-approval`, `pcp-old`, `pcp-new`. Done: stdout
   `ac-lock: changed-approved ...`.

## Exit codes

- `0`: written, unchanged or changed-approved. One stdout line.
- `1`: refused. One stderr line, stdout empty.
- `2`: a usage error (the usage line) or a setup error (`harness: error: <what>`), with stdout empty: a
  ticket the strict reader refuses (its text after the prefix; this verb prints every control character,
  U+2028 and U+2029 in it as a space, so it is one line), the lock file cannot be checked or written
  because its folder is missing or is not a folder, or the lock file is written but its part file cannot
  be removed (see `--write`: the lock is made and the part stays). Each is one stderr line.

A caller must treat every non-zero exit as a refusal, exit 2 included.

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
- A swap of the lock or pcp file for a regular file between the lookup and the open: not caught; the
  bytes read are judged.
- `--check` does not rewrite the lock after an approved change, so an approved ticket stays approved as
  long as the pcp file stays beside the lock.
- Intake, the gate, the lane claim and the ticket contract: none of them change. `harness ticket gate`
  does not call this verb yet.
