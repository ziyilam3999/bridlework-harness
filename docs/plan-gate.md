# harness ticket plan-gate

Says whether a ticket may start. A size-L ticket may start only with a plan record and a plan-review
record that names the plan's SHA-256. A size S or M ticket needs no plan and passes at once.

The verb decides one thing and writes nothing. A caller (the start call, wired by a follow-up ticket)
refuses on a non-zero exit. The same inputs give the same bytes.

## Synopsis

```
usage: harness ticket plan-gate <ticket-file> --plan-records <absolute-dir>
```

- `<ticket-file>`: the ticket file, read with the strict ticket reader (`docs/ticket-contract.md`). Only
  its `id` and `size` are used. The id must be a plain file name (1 to 200 bytes of `A-Z a-z 0-9 . _ -`,
  and neither `.` nor `..`), because it names the two records.
- `--plan-records`: the folder that holds the records. Absolute, with no `..` part.

Each flag is given at most once. A flag-shape error prints the usage line above on stderr and exits 2
with stdout empty: no `--plan-records`, `--plan-records` twice, a flag with no value, an unknown flag
(also `--plan-records=x`), a relative `--plan-records`, no ticket file or more than one.

## Records

For a size-L ticket of id `<id>`, two files under `--plan-records`:

- `<id>.plan.md`: the plan record. A regular file of 1 to 1048576 bytes.
- `<id>.plan-review.md`: the plan-review record. A regular file of at most 1048576 bytes whose first
  line is exactly:

  ```
  verdict=PASS plan_sha256=<64 lowercase hex>
  ```

  The hex is the SHA-256 of the plan file bytes. So a plan edited after its review is refused.

Regular means `symlink_metadata` on the record's own name says a regular file. A symbolic link of that
name is not regular, also when it points at a regular file. The check is on that name only: a
symbolic link in the `--plan-records` path is followed (see Not covered). A file named by a hard link
is a regular file and is accepted. A review may hold more lines after the first. A first line that
ends in a carriage return (a CRLF file) is not the line above.

The review line is hand-written and names no reviewer. The gate proves that the two files exist and
agree, not who reviewed (see Not covered).

## Size S or M

Nothing under `--plan-records` is read, and the folder may be missing.

## Output

Exit 0 with stderr empty and stdout exactly one of:

```
plan-gate not-needed size=<S|M>
plan-gate pass size=L plan_sha256=<hex>
```

`<hex>` is the SHA-256 of the plan record: 64 lowercase hex characters.

## Refusal

A size-L ticket without a passing plan record is refused: exit 1, stdout empty, and one stderr line,
exactly:

```
harness: plan-gate refused: <token>
```

`<token>` is one of:

- `no-plan-record`: `<id>.plan.md` is missing.
- `plan-record-not-regular`: three cases give this token. The plan record is not a regular file (a
  symbolic link, a folder). Or the lookup fails with an error other than not-found (for example
  `--plan-records` names a plain file). Or the plan record is a regular file that cannot be opened or
  read (for example a file with no read permission for the user).
- `plan-record-empty`: the plan record is 0 bytes.
- `plan-record-too-big`: the plan record is over 1048576 bytes.
- `no-plan-review-record`: `<id>.plan-review.md` is missing.
- `plan-review-record-not-regular`: the same three cases for the review record.
- `plan-review-record-too-big`: the review record is over 1048576 bytes.
- `review-not-pass`: the review's first line is not the pass form above: another verdict, a lower-case
  `verdict`, a hex in capitals, a hex that is not 64 characters, or an empty review.
- `review-is-for-another-plan`: the first line is the pass form, but its hex is not the SHA-256 of the
  plan record.

The refusal line holds no path. The first failing check answers, in the order of the list above.

## Order of steps

The first failing step stops the verb and prints on stderr.

1. Flag shape (exit 2, the usage line).
2. The ticket file: missing, not a plain file, over 1 MiB, not a valid ticket, or an id that is not a
   plain file name (exit 2, `harness: error: <what>`). The gate's own `<what>` is one line with no
   path. A ticket the strict reader refuses gives `<what>` of `the ticket file is refused: ` and then
   the reader's error text, unchanged. That text can hold ticket content, so also a line break or a
   path.
3. Size S or M: stdout `plan-gate not-needed size=<S|M>`, exit 0.
4. Size L: the plan record, then the review record (exit 1 on a refusal).
5. Done: stdout `plan-gate pass size=L plan_sha256=<hex>`, exit 0.

## Exit codes

- `0`: not needed (size S or M) or pass (size L). One stdout line.
- `1`: refused. One stderr line, stdout empty.
- `2`: a usage error (the usage line) or a setup error (`harness: error: <what>`), with stdout empty.
  The usage line and the gate's own `<what>` are one stderr line with no path. For a ticket the strict
  reader refuses, `<what>` holds the reader's error text, which can hold a line break or a path
  (step 2 above).

## Not covered

- Who wrote the review record: the gate reads a hand-written first line and checks no reviewer identity.
- The call from the start command: a follow-up ticket wires it; this verb is not called there yet.
- Who writes the two records, and the content rules of the plan.
- Intake, the lane claim and the ticket contract: none of them change.
- The plan record is not UTF-8 checked and its text is not parsed: only its bytes are hashed.
- A symbolic link in the `--plan-records` path: the check is on the record's own name, and the path to
  it is followed. A records folder that is a symbolic link passes with a good pair under it.
- A swap of the record between the lookup and the open: the file is opened by name after the
  `symlink_metadata` check, so the swap is not caught.
