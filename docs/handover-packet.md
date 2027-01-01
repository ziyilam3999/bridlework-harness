# Handover packet

What a session leaves for the one that takes over: one JSON file with `v` 1 and the 16 text fields of
`schemas/handover-packet.schema.json`. `harness session packet-check --packet <abs file>` judges one.
`harness session packet-write --draft <abs file> --out-dir <abs dir> <the flags of rotation-check>` first asks `rotation-check`
(`docs/session-rotation-check.md`; `--config` brings the context mark). Not due: the draft is not read. Due: it judges the draft as
`packet-check` does, then the out folder, and puts the same bytes down as `<out-dir>/<session-id>.json`.
A field is blank when it holds only white space as the schema pattern `\S` sees it (U+FEFF is white, U+0085 is not);
`packet-check`, `packet-write` and `packet-resume` all judge so.

| Exit | `packet-check` | `packet-write` |
|------|----------------|----------------|
| 0 | all 16 fields filled | not due, nothing written |
| 10 | some not filled | due and written: the rotation line, then `packet written=<session-id>.json bytes=<n>` |
| 2 | a bad call | a bad call |
| 3 | not a packet, or not readable | refused, no packet written by this run; stdout is empty |

On exit 3 a line `harness: rotation-check refused: ...` means not judged; `harness: packet-write refused: ...` means due.
The out folder must be there and must not be a link. A name that is taken is not overwritten. A run that is killed can
leave `.<session-id>.json.<pid>.tmp` in the folder; a file without the packet's name is not a packet.

## Resume

`packet-resume` does not take the packet of `plugins/claude/handover.py`: its `git_state` is `none`, and the verb needs the
`head=` and `tree=` words.

`harness session packet-resume --packet <abs file> --repo <abs dir> [--gate <id>]...` tests the repo against a whole packet, then gives the next
action. The packet names the repo in single words: `git_state` holds `head=<40 hex>` and `tree=clean`; `verification` holds
`at=<40 hex>` (the commit the checks ran at) and `result=pass` or `result=fail`. The repo is the top of a work tree (a linked tree
is fine). The verb starts git calls and asks the config keys first.

| Exit | Answer |
|------|--------|
| 0 | no reason found, at least one gate named, each named gate green and HEAD and the tree unchanged after them: `resume ok=yes next_action=<the field>` |
| 10 | one reason or more: `resume ok=no reason=<head,tree,verification>`; no next action; no gate is started |
| 11 | a named gate is red: `resume ok=no repair=<ids of the red gates, in the order given>`; no next action |
| 2 | a bad call |
| 3 | refused, stdout empty (no `--gate` is one such refusal): `harness: packet-resume refused: <part>: <text>` |

`head`: HEAD is not the named commit. `tree`: `git status` lists a change, staged, unstaged or untracked (an ignored file is not listed).
`verification`: the result is not pass, or HEAD is not the commit the checks ran at. A submodule, or a file marked assume-unchanged or
skip-worktree, is refused.

`--gate <id>` names a gate of the repo's `gates/` folder (`gates/README.md`), one time or more, after `--repo`. Order: the call, the
packet, the repo comparisons (exit 10 answers here), then the gate names as a whole, then the gates. A name that is empty, given twice or
not a gate of the repo, a gate with `both_ends` true, a gate that cannot be turned into its check, or a `gates/` folder that is missing or
does not load, is exit 3 with `gate: <text>` and no gate started. The gates then run once each, one after the other in the order given; a
red gate (fail, timed out, killed or not started) does not stop the next. Any red gives exit 11. All green: HEAD and the tree are asked
again, and a change gives exit 3, `gate: HEAD or the tree changed while the gates ran`; no change gives exit 0.
Without `--gate` the verb refuses after the repo comparisons: exit 3, `gate: no test is named; name one with --gate`, and the `gates/`
folder is not read. The packet's own `result=pass` word is not enough for exit 0. The verb prints the answer and repairs nothing.

The output of a gate is not shown. The verb sets none of the `HARNESS_GATE_*` values of `harness ticket gate`, so a gate that needs them
(`test-ratchet`) is red here unless the environment of the caller already holds them.
