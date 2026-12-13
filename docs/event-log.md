# Event log (v2)

The event log is where a cap says "I stopped this ticket, and here is why" in a place that survives a crash. It is one append-only file of JSON Lines. `schemas/event.schema.json` is the machine mirror of the shape below; a test pins the two together.

Code: `core/rust/harness/src/events.rs` (the format, reader and writer) and the `harness events` command in `core/rust/harness/src/cli.rs`.

## Shape

One event per line, compact, fixed key order, every key present. Each line carries `v`, the schema version (an integer, `2` today; this is schema version 2). A line is at most 4096 bytes including its newline.

```
{"v":2,"kind":"escalation","ts_ms":1730000000000,"run_id":"run-1730000000000-1234-1","ticket":"t-1","repo":"my-repo","reason":"cap.hit","role":"executor","model":"m-1"}
```

| Key | Shape |
|---|---|
| `v` | the integer `2`; any other value is refused (a `v:1` line names `v` and is never upgraded) |
| `kind` | one of the seventeen kinds below |
| `ts_ms` | non-negative integer, milliseconds since the epoch, supplied by the caller |
| `run_id`, `role`, `model` | the run identity: which run wrote the line, in which role, with which model |
| `ticket`, `repo`, `reason` | a plain token: lowercase letters, digits, `-`, `_`, `.`; not empty, not `.` or `..` |

`run_id`, `role` and `model` are plain tokens too (the same rule as `ticket`, `repo` and `reason`). No other key is allowed, and no key may appear twice. Strings carry no escape sequences: a token never needs one. An event missing `run_id`, `role` or `model` is refused with `EVENT NOT RECORDED`; the fields are never guessed, defaulted or upgraded from a v1 line.

## Kinds

Seventeen kinds today, in two families. Each kind's key set is declared once, in the kind table in `core/rust/harness/src/events.rs`; this doc and `schemas/event.schema.json` mirror that table (a test pins all three together, so a drifted key fails the build).

### The four base kinds (the run-identity envelope)

| Kind | Meaning |
|---|---|
| `escalation` | a cap was reached and the ticket was escalated, for example `fix-round-cap` (the gate runs) or `review-round-cap` (review FAILs, see `docs/review-round-cap.md`) |
| `replan_required` | the ticket must be re-planned before more work is done on it |
| `budget_exceeded` | the ticket went over its budget and was stopped |
| `run_issued` | a run identity was self-issued; the first line such an invocation appends |

All four have the same key set: `v, kind, ts_ms, run_id, ticket, repo, reason, role, model`. Every key is a plain token except `v`, `kind` and `ts_ms`.

### The thirteen P1b kinds (payload kinds)

These carry no run-identity fields yet: the identity (`run_id`, `role`, `model`) joins them by editing the ONE shared envelope declaration in the loader when a run issuer exists (the PRE-B follow-up). Most have no writer yet; the writers that exist go through the library record writer — the `events append` CLI flags cannot express a payload and refuse these kinds outright. `session_started` with `source=hook` is written by `harness session record-start --session-id <uuid> --log <absolute-path> [--root <dir>] [--ts-ms <n>]` (prints nothing on success; exit 2 and nothing written on any refusal), called by the Claude plugin's SessionStart hook `plugins/claude/session-start-hook.sh` with the id from the hook payload.

`gate_fail` is written by `harness ticket gate ... --log <absolute-path>` (the optional last flag of that command; without it nothing is logged). A FAIL verdict appends exactly ONE `gate_fail` line through the library record writer, to the log's own parent folder as root: `ticket`, `repo`, `gate_id` (the id of the check that decided the FAIL: the path map's own id when a changed path is unmapped, `ticket-gate` itself for a `no-checks` FAIL, otherwise the id of the first failing check, in sorted order) and `failure_class` (the result file's), `head_sha` the head judged, `result` `fail`, `ts_ms` the wall clock. A PASS, a refusal and every error before the verdict append nothing. The stdout line and exit code 1 of a FAIL are the same with or without `--log`. The path check is the events writer's own: the log's parent folder is its root, so a log inside the repo being gated is accepted (an untracked log there makes the next run's tree dirty unless git ignores it), a symlinked parent folder is followed, and an existing final component that is a symlink resolving outside the parent folder is refused. Refused with exit 2 before any check runs or any round is paid: a relative `--log` (or one with a `..` component), a ticket id that is not a lowercase token (the gate's file-name rule allows capitals, the event token does not), and a log path the writer's own path check refuses (for example a parent folder that does not exist).

`spot_check_draw` is written by `harness review spot-check <ticket-file> --risk <low|high> --log <absolute-path> [--ts-ms <n>]` (`docs/spot-check.md`): one line per draw of the 1-in-5 review spot-check, appended through `append_record_once` with the log's parent folder as root. The look-up of an earlier draw for the ticket, the read of the seed and the append run under the writer's exclusive lock, so a ticket gets one line per log; when one is there the first is printed, nothing is appended and no seed is read. The line carries the seed of the draw, and `harness review spot-check-replay` derives the draw again from it.

**Order, and what a failed append does.** The gate writes the round and streak records first, then appends the event, then writes the result file. If the append fails (a torn tail, a line over the cap, the log over the read cap, an I/O error) the command exits 2 with `EVENT NOT RECORDED` on stderr, prints no stdout line and writes no result file; the FAIL's round stays counted, so the failure is never uncounted and never a quiet pass. This run therefore writes its result file only after its event line was appended; an earlier result file (from a PASS, or from a FAIL run without `--log`) is left as it was. If the append succeeds and the result write then fails, the command also exits 2 and the log keeps its line. Nothing can turn a FAIL into `done=allowed`.

| Kind | Keys (canonical order) | Field shapes after `v`, `kind`, `ts_ms` | Meaning |
|---|---|---|---|
| `session_started` | `v, kind, ts_ms, session_id, source` | `session_id` uuid; `source` `launch` or `hook` | a worker session was launched, or the interactive session started at host hook time. Written with `source` `launch` by `harness process start --worker` (#3706); the `hook` writer is P1B-21 |
| `unmanaged_session` | `v, kind, ts_ms, session_id, ticket, reason` | `session_id` uuid; `ticket` token (the ticket or phase id the claimant reported); `reason` `not_supervisor_launched` or `no_launch_record` | a process reported a worker id but was not launched by the supervisor, or a hand-started session had no launch-record row; the one record that must never be lost, so it names no repo. Written with `not_supervisor_launched` by `harness process claim` (#3706); the `no_launch_record` row is written by `harness session sign-off-check` (#3704) |
| `launch_refused` | `v, kind, ts_ms, launch_role, brief_sha256, matched_entry` | `launch_role` token (the refused session's role — the envelope `role` is the writer's); `brief_sha256` hex64; `matched_entry` token, the NAME of the config entry that matched, never the matched text (which can be a private path) | a builder-state entry matched, the launch was refused, nothing was started |
| `timed_out` | `v, kind, ts_ms, ticket, repo, cause, checkpoint, recipe, handover, session_id` | `ticket`, `repo` token; `cause` `timeout` or `died`; `checkpoint` sha (the last pushed checkpoint, or the workspace base sha when none was pushed); `recipe` `commit_push_then_resume`; `handover` relpath; `session_id` uuid (the worker) | a ticket process ended without being asked to and the supervisor left a continuation recipe. Written by `harness process check`/`stop`/`step` in record mode (#210, through the library writer); `died` means "ended without a supervisor signal" (already-gone or pid-reused — whether it exited cleanly is P1B-08's record); `handover` is the recipe file's path RELATIVE TO THE MANIFEST DIR (`<ticket>.deaths/<id>.<pid>.<pid_start_ms>.json`) |
| `check_in` | `v, kind, ts_ms, ticket, repo, steps, soft_limit` | `ticket`, `repo` token; `steps`, `soft_limit` u64 | past the soft step limit a check-in was written and the job continued. Written by `harness process step` (#207), one per call at or past the soft line |
| `step_limit_stop` | `v, kind, ts_ms, ticket, repo, steps, hard_limit` | `ticket`, `repo` token; `steps`, `hard_limit` u64 | the hard step limit stopped the job. Written by `harness process step` (#207) BEFORE any process is signalled, so a hard stop is never silent |
| `cleanup_result` | `v, kind, ts_ms, ticket, repo, result, manifest_left` | `ticket`, `repo` token; `result` `pass` or `fail`; `manifest_left` u64 (0 = the manifest's empty state) | the finalize step's cleanup outcome; `result=pass` with `manifest_left` above 0 is refused (a pass that left entries behind is a lie) |
| `quarantined` | `v, kind, ts_ms, ticket, repo, from, to, reason` | `ticket`, `repo` token; `from`, `to` relpath; `reason` `unmanifested`, `retention` or `orphan` | an item was moved to the quarantine folder, not deleted (the "under the harness root" bound is the writer's rule; the loader checks the relpath shape) |
| `human_origin_refused` | `v, kind, ts_ms, target, path` | `target` `config`, `permission` or `control_registry`; `path` relpath of the target file, never its content | a config, permission or control-registry write was refused because no human origin was proven; no `ticket`/`repo` (an agent run may be off-ticket) |
| `human_origin_accepted` | `v, kind, ts_ms, target, path` | `target` `config`, `permission` or `control_registry`; `path` relpath of the target file, never its content | a config, permission or control-registry write carried a valid human-origin approval and was accepted; appended before the file is renamed into place (see `docs/human-origin.md`); written by the `config`, `controls` and `permission` write verbs through `handback::guarded_write` (#3708); no `ticket`/`repo` |
| `question_class` | `v, kind, ts_ms, size, risk, rule_hit` | `size` `S`, `M`, `L` or `unclassified`; `risk` `low`, `high` or `unclassified`; `rule_hit` `status`, `advisor`, `t2_only` or `fail_closed` | one operator question, classified: its size and risk class and the rule that decided it. Only `size=L` AND `risk=high` consults the T3 advisor (trigger `operator-question`); a status request is `rule_hit=status`, a missing or unknown fact is `rule_hit=fail_closed`, both `unclassified` with no advisor. `docs/question-class.md` is the contract |
| `gate_fail` | `v, kind, ts_ms, ticket, repo, gate_id, failure_class, head_sha, result` | `ticket`, `repo`, `gate_id`, `failure_class` token; `head_sha` sha (the head the gate judged); `result` `fail` | a ticket gate check FAILED; the cause is `gate_id` + `failure_class` (the halves of the caps' signature — never the message, a line or a head); written by `harness ticket gate <ticket-file> ... --log <absolute-path>` (see below) |
| `spot_check_draw` | `v, kind, ts_ms, ticket, repo, size, risk, seed, draw, sampled` | `ticket`, `repo` token; `size` `S` or `M`; `risk` `low`; `seed` hex64 (the 32 seed bytes of the draw); `draw` u64 (the writer writes 0 to 4; spot-check-replay checks it); `sampled` `yes` or `no` | one draw of the 1-in-5 review spot-check for a ticket, written after the draw is made; `sampled` is `yes` when `draw` is 0, and the replay verb checks the three against the seed (`docs/spot-check.md`); written by `harness review spot-check ... --log <absolute-path>` |

### Value shapes

| Shape | Rule |
|---|---|
| token | lowercase letters, digits, `-`, `_`, `.`; not empty, not `.` or `..` |
| uuid | full lowercase uuid, `8-4-4-4-12` hex; a short id is refused |
| hex64 | exactly 64 lowercase hex digits |
| sha | 40 or 64 lowercase hex digits (either length a repository may use) |
| relpath | token segments joined by `/`: no leading `/`, no empty, `.` or `..` segment, no `~` — so neither an absolute nor a home path can be written |
| u64 | an unsigned integer |
| enum | exactly one of the listed tokens |

### The version rule

The loader keeps a table of each kind's exact key set and the only `v` it exists at; the four base kinds are at `v` 2 with the PRE-B run-identity envelope (bytes exactly as when that envelope landed), the thirteen P1b kinds are at `v` 2 with the plain envelope and no identity fields (v 2 was introduced by PRE-B; the nine joined before any writer existed, and `question_class` and `gate_fail` join on the same precedent — declared before any writer exists; `human_origin_accepted` (#3708) joins at `v` 2 together with its writer, an amendment named here and not a general licence: no log held a line of that kind, and every `v` 2 reader refuses an unknown kind by name (`unknown kind`), so no reader can misread one; a bump would only have changed which refusal an older reader prints. `spot_check_draw` is a second named amendment on that precedent: it joins at `v` 2 together with its writer `harness review spot-check`, for the same reason — an older `v` 2 reader refuses the kind by name). Any other `(v, kind)` pair — a kind at a `v` it never had, a `v` this reader does not know at all — is refused naming `v`, and a `v:1` line is never upgraded. A new kind, or a new key, is an additive change that bumps `v`. A reader that sees a `v` it does not know refuses the line and names the line and `v`; it never guesses.

## Run identity (`run_id`)

Every event belongs to exactly one run, named by its `run_id`.

- **Self-issue.** An invocation that writes an event and has no `HARNESS_RUN_ID` in its environment issues its own id (`run-<ms>-<pid>-<seq>`, unique per issue — the timestamp is never the id alone) and appends a `run_issued` line first, carrying the same `ts_ms`, `ticket`, `repo`, `role` and `model` as the event. Read-only commands (`events list`, `events verify`, `status`) issue nothing and write nothing.
- **Inheritance.** An invocation with `HARNESS_RUN_ID` set writes under that id only when the same log already holds a `run_issued` line for exactly that id. An id that was never issued in this log — or is malformed — is refused with `EVENT NOT RECORDED` and nothing is written. Passing the variable down to children is each spawner's job, not the log's.
- **Role and model.** `role` and `model` come from the caller (`--role`/`--model` flags on `events append`, or `HARNESS_ROLE`/`HARNESS_MODEL` in the environment for the refusals of `ticket gate`, and `--role`/`--model` flags for `ticket fix-round-check`); missing or not a plain token refuses the event. They are not defaulted.
- A cap's refusal stays a refusal when its event is not recorded: a failed write never turns a refusal into a pass.

## Reading: torn tail versus corruption

- A final fragment with **no trailing newline** is a **torn tail**: a crash cut a write short. The reader returns every earlier event, reports the tail, and never parses it as an event, even when the fragment happens to be valid JSON.
- A **complete line (ends in a newline) that is not a valid event** is **corruption**. The reader stops at that line. `harness events list` prints the intact events before it and nothing after, and exits non-zero. A refused line is never skipped. `events list` prints the stored lines; it is not a summary format.
- Corruption wins: if a log has a corrupt line and a torn tail after it, only the corrupt line is reported.

## Writing

- The writer opens the file in append mode (creating it if absent), takes an exclusive lock on it, checks the last byte, writes the whole line with ONE write, then calls `sync_all`. Success means the line is on disk.
- If the log ends in a torn tail, the writer **refuses** and changes nothing. It does not repair the tail and does not self-heal: appending onto a fragment would fuse a new event into garbage. The repair of a torn tail is a separate, explicit step: `harness recover <ticket> --apply` (docs/recover.md) copies the tail to the quarantine `@recover` folder, reads the copy back, and cuts the tail under the writer lock.
- The writer's check is tail-only. It does not validate the rest of the log, so a corrupt middle is caught by `verify` and `list`, not by `append`.
- A line over 4096 bytes, a bad token, or a bad log path (a directory, or a path that resolves outside the root) is refused and writes nothing.
- A failed write never turns a cap's refusal into a pass. The command exits non-zero and prints `EVENT NOT RECORDED` on stderr.

## The command

```
harness events append [--log <path>] [--root <dir>] --kind <kind> --ticket <t> --repo <r> --reason <x> --role <r> --model <m> [--ts-ms <n>]
harness events list   [--log <path>]
harness events verify [--log <path>]
```

`--role` and `--model` may also come from `HARNESS_ROLE` and `HARNESS_MODEL`; the run id comes from `HARNESS_RUN_ID` or is self-issued. The default log is `.harness/events.jsonl` in the working folder, which is git-ignored. Without `--root`, the root is the working folder when the default log is used, and the log's parent folder when `--log` is given. Without `--ts-ms`, the wall clock is written (on both the `run_issued` line and the event). Exit codes: `0` ok; `1` the log has a torn tail or corruption (`list` still prints the intact events first); `2` a usage error or a refusal.

## What v2 does not promise

- Order among concurrent writers is undefined: any interleaving of complete lines is valid. "Append order" is a single-writer idea.
- Local disk only. No network or remote filesystem is supported or tested.
- No tamper evidence: a hand edit that stays schema-valid is not detected. A hash chain is deferred.
- The lock is advisory: it binds writers that use this module, not a foreign process.
- No rotation, size bound or retention.
- `HARNESS_RUN_ID` acceptance is checked against the log as it is read: an id issued in a different log is not inherited here.

## Replay into a database later

The file is append-only and never rewritten, so (file, line number) is a stable, ordered key. Each line is self-describing (`v`, `kind`, exact keys, run identity), so a later reader can map each kind to a table by reading top to bottom, and an idempotent re-import is "skip rows already loaded". Nothing here depends on a database.
