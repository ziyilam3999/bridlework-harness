# Handover packet

What a session leaves for the one that takes over: one JSON file with `v` 1 and the 16 text fields of
`schemas/handover-packet.schema.json`. `harness session packet-check --packet <abs file>` judges one.
`harness session packet-write --draft <abs file> --out-dir <abs dir> <the flags of rotation-check>` first asks `rotation-check`
(`docs/session-rotation-check.md`; `--config` brings the context mark). Not due: the draft is not read. Due: it judges the draft as
`packet-check` does, then the out folder, and puts the same bytes down as `<out-dir>/<session-id>.json`.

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

`harness session packet-resume --packet <abs file> --repo <abs dir>` tests the repo against a whole packet, then gives the next
action. The packet names the repo in single words: `git_state` holds `head=<40 hex>` and `tree=clean`; `verification` holds
`at=<40 hex>` (the commit the checks ran at) and `result=pass` or `result=fail`. The repo is the top of a work tree (a linked tree
is fine). The verb starts git calls and asks the config keys first.

| Exit | Answer |
|------|--------|
| 0 | no reason found: `resume ok=yes next_action=<the field>` |
| 10 | one reason or more: `resume ok=no reason=<head,tree,verification>`; no next action |
| 2 | a bad call |
| 3 | refused, stdout empty: `harness: packet-resume refused: <part>: <text>` |

`head`: HEAD is not the named commit. `tree`: `git status` lists a change, staged, unstaged or untracked (an ignored file is not listed).
`verification`: the result is not pass, or HEAD is not the commit the checks ran at. A submodule, or a file marked assume-unchanged or
skip-worktree, is refused. Running the checks again, and the repair path, are P6 part (b).
