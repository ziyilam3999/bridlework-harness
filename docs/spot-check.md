# harness review spot-check

Draws the 1-in-5 review spot-check for one ticket. The pool is the tickets of size `S` or `M` whose risk class
is `low` (`harness ticket risk` prints the class, `docs/risk.md`). A call for an eligible ticket looks for the
ticket's draw on the log first. When the log holds none, it takes a fresh seed from the OS random source, computes
the draw from the seed and the ticket id, and appends one `spot_check_draw` event to the log (`docs/event-log.md`).
The event carries the seed itself, so the draw can be derived again.

The builder cannot see or set the seed before the draw: no flag, file or environment name feeds it. The seed is
logged after the draw is made, so anyone with the log can replay the draw and get the same result. A ticket gets
one draw per log.

## Synopsis

```
usage: harness review spot-check <ticket-file> --risk <low|high> --log <absolute-file> [--ts-ms <n>]
usage: harness review spot-check-replay --log <absolute-file> --ticket <id>
```

The top usage line of the binary names both verbs as `review spot-check|spot-check-replay ...`.

- `<ticket-file>`: the ticket file, read with the strict ticket reader (`docs/ticket-contract.md`). Its `id`,
  `repo_id` and `size` are used.
- `--risk`: the risk class the caller computed, `low` or `high`. The verb does not compute it.
- `--log`: the event log, absolute with no `..` part.
- `--ts-ms`: the stamp of the event; the wall clock when left out.

Each flag is given at most once. A flag-shape error prints the usage line on stderr and exits 2 with stdout
empty: an unknown flag (a `--seed` flag does not exist), a flag with no value, a flag given twice, no ticket file
or two, a relative `--log` or one with a `..` part, a `--risk` other than `low` or `high`, and a `--ts-ms` that is
not a whole number.

## The draw rule

1. The seed is 32 bytes read from `/dev/urandom` with `read_exact`. A short read or a read error is a refusal
   (exit 2): no seed, no draw, no event.
2. `d` is the first 16 hex characters of `sha256(seed bytes, one LF byte, the ticket id bytes)`, read as a whole
   number.
3. `draw = d mod 5`, so `draw` is 0 to 4.
4. `sampled` is `yes` when `draw` is 0, and `no` for 1 to 4.

A replay vector, for the seed bytes `0x00` to `0x1f` (`000102...1f` in hex):

| ticket | `draw` | `sampled` |
|---|---|---|
| `sc-14` | 0 | yes |
| `sc-1` | 2 | no |

## Eligibility

The ticket's `id` and `repo_id` must be event tokens (lowercase letters, digits, `-`, `_`, `.`; not empty, not `.`
or `..`), because both are written to the event. Any other value is exit 2, before the log is touched.

A ticket is eligible when its size is `S` or `M` and `--risk` is `low`. A size `L` ticket, or any ticket with
`--risk high`, prints `spot-check not-eligible size=<s> risk=<r>` and exits 0: the log is not read and not created,
and no event is written for it.

## One draw per ticket per log

The event log is the record of which tickets were drawn. The settled log is read for a `spot_check_draw` event of
the same ticket id under the same exclusive lock as the append, before a seed is read:

- the log holds none: the seed is read and the new draw is appended;
- the log holds one: nothing is appended, and that first event's `draw`, `sampled` and `seed` are printed.

The key is the ticket id alone, so ticket ids are global on one log. Processes that draw at the same time for one
ticket on one log get one event between them, and each prints it. A missing log counts as empty and is created by
the first eligible call.

## Order of steps

1. The flags are checked against the usage line, then the ticket file is read and its `id` and `repo_id` checked
   as event tokens.
2. A ticket that is not eligible prints its line and exits 0. The log is not read and not created.
3. A link on the log's name is refused before the open. The log is then opened for appending, created when missing,
   and locked; a torn tail is a refusal. A linked parent folder is followed.
4. The settled log is read under the lock. A corrupt line is a refusal. The read looks for a `spot_check_draw`
   event of the ticket id. The log holds one: its `draw`, `sampled` and `seed` are printed, nothing is appended,
   and no seed is read.
5. The log holds none: the seed is read, the draw is computed and the event is appended, under the same lock.

The seed is read only at step 5, so a call for a ticket already drawn prints the first line even when the seed
source cannot be read. Step 3 comes before step 5: on a log that did not exist, a refused step 5 leaves an empty log
behind, with no line in it.

## Output

Exit 0, stderr empty, one stdout line:

```
spot-check sampled=<yes|no> draw=<n> seed=<64 hex>
spot-check not-eligible size=<s> risk=<r>
```

`<64 hex>` is the seed, the 32 bytes as 64 lowercase hex characters.

## The event

One line per draw, written through `append_record_once` (`core/rust/harness/src/events.rs`) with the log's parent
folder as root:

```
{"v":2,"kind":"spot_check_draw","ts_ms":1731000000123,"ticket":"sc-14","repo":"my-repo","size":"S","risk":"low","seed":"000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f","draw":0,"sampled":"yes"}
```

| key | shape | value |
|---|---|---|
| `ticket`, `repo` | token | the ticket id and its repo id |
| `size` | `S` or `M` | the ticket's size at the draw |
| `risk` | `low` | the class the caller passed |
| `seed` | hex64 | the 32 seed bytes |
| `draw` | u64 | the draw, 0 to 4 |
| `sampled` | `yes` or `no` | `yes` when `draw` is 0 |

The loader checks each key's shape only. That `draw` follows from `seed` and `ticket`, and `sampled` from `draw`,
is checked by `spot-check-replay`. The kind files no friction-inbox row (`docs/friction-inbox.md`).

## harness review spot-check-replay

Reads the log, takes the first `spot_check_draw` event of the ticket, and derives the draw again from the event's
seed and the ticket id by the rule above. It decides no review and marks nothing Done: a caller uses the printed
line. It writes nothing.

```
spot-check-replay ok ticket=<id> draw=<n> sampled=<yes|no>
spot-check-replay mismatch ticket=<id> logged=<n>/<yes|no> replayed=<m>/<yes|no>
spot-check-replay none ticket=<id>
```

- `ok` (exit 0): the logged `draw` and `sampled` equal the derived ones.
- `mismatch` (exit 1): at least one differs. `logged` is what the event holds; `replayed` is what its seed gives.
- `none` (exit 1): the log holds no `spot_check_draw` event for the ticket.

The event of the example above replays to `spot-check-replay ok ticket=sc-14 draw=0 sampled=yes`.

`--ticket` must be an event token and `--log` absolute with no `..` part. A log that is missing, torn (a last line
with no newline), corrupt (a line that is not a valid event: an unknown kind, a `seed` that is not 64 lowercase hex
characters, a key missing or extra) is exit 2. A log whose own name is a symbolic link is refused too (a linked
parent folder is followed).

## Exit codes

- `0`: a line is printed: the draw, `not-eligible`, or a replay `ok`.
- `1`: a replay `mismatch` or `none` (the replay verb only).
- `2`: a usage error (the usage line) or a refusal (`harness: error: <what>`, one stderr line, no path): a bad
  ticket file, an id or repo id that is not an event token, a `--log` whose own name is a symbolic link, an unreadable
  seed source, or a bad log for the draw verb too (torn, corrupt, a malformed `spot_check_draw` line). Stdout is empty
  and nothing is appended.

## Not covered

- The one draw per ticket lives in the caller-chosen `--log`. A caller with a fresh `--log` can draw the same
  ticket again until one draw comes out unsampled. Only the caller can close this, by pinning one log per ticket;
  the verb cannot.
- The call that runs the draw after green gates, the spot-check's own `review_verdict` row and the gate that
  refuses Done for a sampled ticket without it.
- The review of a sampled ticket.
- Computing the risk class: `--risk` is an input, and a wrong `low` makes a high-risk ticket eligible.
- Whether the tickets of a log are the tickets that should be there.

A draw is one input to a review decision, not the decision.
