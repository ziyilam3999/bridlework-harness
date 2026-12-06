# Scratch clean (disk clean-up, part 1)

`harness scratch clean` deletes a scratch clone of one job tmp only when nothing in it is unsaved or unpushed, and keeps and lists everything else. It is dry run unless `--apply` is given. It builds the operator decision WAITING-385 A (a delete tool under the ticket kind, run after each helper finishes) on WAITING-130: a clone is deleted when it has no unpushed commit and no stash.

Code: `core/rust/harness/src/scratch.rs` (Unix only), the verb dispatch in `core/rust/harness/src/cli.rs`, the `cleanup` section in `core/rust/harness/src/config.rs` (`docs/config-contract.md`). The delete goes through the engine's no-follow delete path, `quarantine::walk_and_delete`, the one `quarantine` uses for listed entries (`docs/quarantine.md`); the live tickets are the lane records (`docs/lanes.md`). The config keys `quarantine_age_days`, `alarm_free_gb` and `alarm_job_tmp_gb` belong to the parts that follow this one (the quarantine sweep and the disk alarm) and are read by neither yet.

## The call

```
harness scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --job-tmp <abs>
    [--only <name> ...] [--apply --record <abs file>] [--ts-ms <n>]
```

- **`--config`** is a full engine config, read by `config.rs`. The verb refuses (exit 2) when `cleanup.jobs_root` or `cleanup.busy_minutes` is missing. The other `cleanup` keys are optional for this verb.
- **`--lanes-config`** is the engine config bw runs lanes with (bw.conf `HARNESS_CONFIG`, today `config/harness.example.yaml`), not the private config: only its `lanes.count` is read, as the bound of the lane record names `lane-<n>`. A missing or invalid file refuses `lanes config unreadable`.
- **`--lanes-dir`** is the lanes dir the lane verbs use (`docs/lanes.md`). It must be an existing real directory: a missing one is the refusal `lanes dir missing`, never read as "no live lane".
- **`--job-tmp`** is the tmp folder of ONE job. It must resolve, component by component with no-follow stats, to exactly `<jobs_root>/<one name>/tmp`, a real directory. The roots are canonicalised once at start (realpath, so `/var` and `/private/var` are one folder on macOS); after that no component below the canonical jobs root may be a symbolic link. Any other shape (a sibling, a deeper or shallower path, the jobs root itself, a link below the root, `..`, a relative path) is the one refusal `job tmp is not <jobs root>/<id>/tmp`.
- **The jobs root** is not a flag: it is the config key `cleanup.jobs_root`, an existing real directory, never the filesystem root, never inside a git work tree.
- **`--only <name>`** (repeatable) limits the run to the depth-1 entries of those names (a name with `/`, `.` or `..` refuses). A clone named by `--only` skips the busy check: the caller says it is done.
- **`--apply`** deletes; without it nothing is deleted. `--apply` needs **`--record <abs file>`**, and `--record` goes with `--apply` only. The record is opened for append at run start, after the other refusal checks and before any delete: no-follow and non-blocking, created as a regular file when missing; the open handle must then be a regular file or a character device (`/dev/null`, `/dev/full`). A link at the path, a fifo, a socket, a directory, a block device or any other open failure is the refusal `record cannot be opened` (exit 2, nothing deleted). The record's folder must lie outside the jobs root, the lanes dir and the quarantine dir (when set). Every line of the run (item lines and the total line) is appended to the record right after its verdict or delete. The run collects its lines and writes them to stdout when it ends (or stops): a line is printed only after its append was tried, and the line whose append failed is printed but is not in the record.
- **`--ts-ms <n>`** is "now" for the busy check (the wall clock when absent).

## The config keys

| key | range | read by this verb |
| --- | --- | --- |
| `cleanup.jobs_root` | absolute path | yes (required by the verb) |
| `cleanup.busy_minutes` | 1 to 1440 | yes (required by the verb) |
| `cleanup.quarantine_dir` | absolute path | yes, when set: a local-path remote inside it keeps the clone |
| `cleanup.quarantine_age_days` | 1 to 365 | no (the quarantine part) |
| `cleanup.alarm_free_gb` | 1 to 10000 | no (the alarm) |
| `cleanup.alarm_job_tmp_gb` | 1 to 10000 | no (the alarm) |

A file without the section loads exactly as before. Every verb that loads the config checks the section's keys (a bad `cleanup` key refuses the load); only `scratch clean` uses their values. An engine older than this verb refuses the unknown section, so the section is added to a private file only after the engine named by bw.conf `ENGINE` is rebuilt from a master that holds this ticket.

## Candidates

The walk of the job tmp is no-follow, same device, depth 1 and 2, capped at 100000 entries visited (over the cap: exit 3, nothing deleted; it is the only walk cap that stops the run). A candidate is a real directory at depth 1 or 2 holding a `.git` entry of any type; the walk does not descend into a candidate. Files, links, folders on another device and folders that are not git repos are never touched and never listed. Candidates are judged and printed in byte order of their path below the job tmp.

## The keep reasons, in order

Each candidate gets one verdict. The checks run in this order and the first that fails names the reason:

1. `.git` is a file or a link: `keep linked-worktree`.
2. `.git/worktrees` holds any entry: `keep has-worktrees`.
3. `.git/modules` holds any entry: `keep has-submodules`.
4. A repo anywhere inside the clone: `keep nested-repo`. Two walks, both no-follow and on the device of the clone. The work tree walk looks for an entry named `.git` below the top (the clone's own top-level `.git` is not entered; the name is matched in any case and the entry may be a folder, a file or a link, since a case-insensitive file system finds a `.GIT` folder or gitfile), and for a folder below the top that holds an entry named `HEAD` and one named `objects` (any case, any type): a bare repo with no `.git` entry, kept in build output, is one. The second walk goes through the clone's own `.git` folder and looks for the same two things inside it (a bare repo kept in its `.git` folder is one). A folder on another device inside the clone: `keep other-device`.
5. The candidate holds an alternates file that names at least one store, or is named by the `objects/info/alternates` of any repo under the job tmp at any depth: `keep alternates-source`. Before the first verdict the run scans the whole job tmp (no-follow, same device; every folder is entered, a `.git` folder and a bare repo included) for every folder named `.git` (any case) and every bare repo folder (an entry named `HEAD` and one named `objects`, each of any type: git accepts a bare repo whose `HEAD` is a link to a ref or whose `objects` is a link), reads its `objects/info/alternates`, and follows the object stores those name through their own alternates (chained). A store is matched with a candidate by the device and inode of the folders on the store's path (a stat that follows links), not by the spelling of the path, so an alternates line that names a clone through another path of the same folder (a macOS firmlink such as `/System/Volumes/Data/...`, a bind mount, a link in the path) is the same clone. So a `--shared` or `--reference` clone below depth 2, a bare one, one nested inside a clone that is itself kept, one kept inside a bare repo or inside a `.git` folder, and one that borrows through a store outside the job tmp each keep their source. The scan is complete or it keeps everything: reaching its cap (the job tmp walk cap, 100000, counted in folders read), a folder it cannot read, a folder on another device, an alternates file it cannot read, more than 1000 stores, or a store path that cannot be examined keeps every clone of the run that checks 1 to 4 did not already keep, each as `keep unreadable`.
6. A live ticket names it (next section): `keep live-lane`.
7. `.git/index`, `.git/HEAD` or `.git/logs/HEAD` changed less than `busy_minutes` before now: `keep busy`. Not checked for a clone named by `--only`.
8. The repo config, read as git reads it with includes followed (`git config --includes --get-regexp` over the `filter.` keys), defines any `filter.*` key: `keep has-filter`.
9. `core.worktree` is set in the repo config, or `git rev-parse --show-toplevel` is not the clone folder: `keep moved-worktree` (every later check would read another folder while the files of this one go with the delete). The two are separate checks that one reason names, and neither covers the other: `core.worktree` naming the clone folder itself leaves the top level right (only the config check keeps it: `sc-moved-worktree`, second arm); a clone whose `.git` folder is empty, inside a job tmp that is a git repo, has git find that repo, so the top level is the job tmp with no `core.worktree` set (the top level check is the first check that keeps it, as `moved-worktree`: third arm; the dirty check would keep it too, as `dirty`, so the arm goes red through the reason text when the top level check is removed).
10. `git status --porcelain --untracked-files=all` is non-empty: `keep dirty`.
11. A tracked file carries an index flag that hides its edits from `status`: `git ls-files -v` shows a lower-case tag (assume-unchanged) or `S` (skip-worktree): `keep hidden-edits`. A sparse checkout that hides at least one file (a skip-worktree entry) is kept by the same check.
12. Ignored files outside build output: `keep ignored-files`. Build output is a `target` folder holding a regular file `CACHEDIR.TAG` with the cargo signature, or a folder named `node_modules`. An untagged `target` is not build output.
13. A stash is present, found by a ref lookup through git (`git rev-parse --verify --quiet refs/stash`), never by a file stat: `keep stash`.
14. The clone has no remote: `keep no-remote`.
15. A remote URL is a local path that does not exist, or whose canonical path lies inside the canonical jobs root, the quarantine dir (when set), the temp folder, `/tmp` or `/private/tmp`: `keep local-remote`. A local path that exists outside them (a primary clone) does not keep the clone. A URL is a local path when it starts with `file:`, or holds no `://` and no `:` before its first `/` (git's rule, so a bare relative name such as `origin.git` counts). Every URL of every remote is judged, its fetch URLs and its push URLs alike (a separate `pushurl` included: a push updates the tracking refs that the pushed check reads, so a commit pushed to a local push target only is pushed for that check); any one that fails keeps the clone.
16. `git rev-list --all --not --remotes=<name> ...` (one `--remotes` per configured remote) is non-empty: `keep unpushed`. `--all` takes in HEAD (a detached HEAD included), branches, tags, notes, a custom ref such as `refs/bw/save`, and a leftover tracking ref of a remote that is no longer configured: any commit only they reach is unpushed. Pushed means reachable from the tracking refs of a configured remote (`refs/remotes/<name>/*`); nothing is fetched. A remote name with a pattern character (`*`, `?`, `[`, `\`) is `keep git-failed`.
17. Any git call that fails, exits non-zero where zero is the answer, or runs past 60 seconds: `keep git-failed`.

`keep unreadable` takes the place of the check it fails in: a file-system read, stat, read_dir, open or canonicalisation that fails keeps the clone, and a not-found is a failure too (check 1 included: a `.git` that is gone since the walk), with these exceptions: a not-found stat of an entry inside the two nested-repo walks (check 4) is skipped; a `.git/worktrees` or `.git/modules` that is not found is empty (checks 2 and 3); a `.git/index`, `.git/HEAD` or `.git/logs/HEAD` that is not found is not busy (check 7); a remote path that is not found is `local-remote` (check 15); the repo scan (check 5) skips a folder or an alternates file that is gone. A canonicalisation that fails in check 9 keeps `moved-worktree`, not `unreadable`. Also `unreadable`: a candidate's work tree walk that reaches its cap of 100000 entries, or its `.git` walk that reaches 2000000 (the run goes on with the next candidate), and an alternates file that exists but cannot be read, or an incomplete repo scan (check 5): those keep every candidate of the run that checks 1 to 4 did not already keep, since any of them could be the source.

## Live tickets

Live tickets are the lane records plus the parked records, read under the lanes dir lock (`state_locked` of `docs/lanes.md`). An item is kept `live-lane` when its own path below the job tmp, or the name of any entry (a file, a link or a folder) inside it down to depth 4 below its top, is equal to a live ticket id or starts with `<ticket id>.` (the rule of the by-hand `clean-build-output.sh`).

The set is read at start and read again just before each delete. The lock is held only while reading, never through the delete: a lane claimed between the re-read and the delete is the accepted window. A lane or parked read error at start is exit 3 `scratch: lanes unreadable` with nothing deleted; at a re-read it stops the run before that delete (exit 3, earlier deletes stand, later items are not handled). A lanes dir that is gone or is no longer a real directory at a re-read counts as a read error.

## Live lanes, the run lock, threads

- **Run lock.** A run takes a non-blocking exclusive `flock` on the canonical jobs root (no lock file). A second run on the same jobs root is `scratch: busy` (exit 3) and deletes nothing; so is a jobs root that cannot be opened or locked.
- **Threads.** The run starts no thread. Git runs as child processes in the caller's environment with every `GIT_*` variable removed; their output goes to a temp file outside the jobs root (no pipe, so no reader thread), polled with `try_wait` and killed at 60 seconds. The single-thread guard of `quarantine.rs` is called right before each delete and nowhere else: the delete changes the process working directory. A run that tries no delete never calls it.
- **Git environment.** Every git child runs with every `GIT_*` variable removed, then `GIT_CONFIG_NOSYSTEM=1` and `GIT_CONFIG_GLOBAL=/dev/null` set, as `git --no-optional-locks -C <clone> -c core.fsmonitor=false -c core.hooksPath=/dev/null ...`. The caller's `GIT_DIR` or `GIT_WORK_TREE` cannot point a check at another repo, and no fsmonitor and no hook runs.

## Output

One stdout line per candidate, in byte order of the rel path:

```
item scratch clone <rel> bytes=<n> <would-delete|deleted|failed|keep <reason>>
total mode=<dry-run|apply> delete=<n> kept=<n> failed=<n> bytes=<n> free_bytes=<n>
```

- `<rel>` is the path below the job tmp when every byte of it is printable ASCII 0x21-0x7e, else `hex:` followed by the lowercase hex of the bytes.
- `bytes` is the allocated size (blocks times 512, no-follow, same device) of the entries walked, the clone folder itself and its `.git` folder entry not counted: a lower bound for a clone whose walks stop early (nested-repo, other-device, unreadable or the cap: only the part walked is counted; an early keep counts the same walks, and a `.git` walk that stops at an unreadable folder or at its 2000000 cap counts the part walked); an upper bound when files are hard-linked. The total line's `bytes` is the sum over the deleted (or would-be deleted) clones.
- `free_bytes` is the free space of the file system of the job tmp after the run (`0` when it cannot be read).
- No absolute path, home folder or user name appears on stdout or stderr.

## The delete

A clone is removed only through the engine's no-follow delete path (`quarantine::walk_and_delete`, the one `quarantine` uses for listed entries): the canonical job tmp is entered by one chdir of its whole path, each folder below it by a chdir checked against its no-follow stat; never a shell, never an rm program. The clone itself is removed with the standard library's recursive delete, which unlinks a link inside it as the link and never enters it. The walks of the verb do not follow a link either. The steps that canonicalise do follow links, by design: the jobs root, the lanes dir, the quarantine dir, the temp folder, `/tmp` and `/private/tmp`, the folder of the record, the path of a local-path remote, the entries of an alternates file, the resolve of `--job-tmp`, the compare in check 9 (git's `--show-toplevel` and the clone folder are both canonicalised before they are compared, so two spellings of one folder match), and the stat of the folders on the path of an alternates entry (check 5). The gaps are short ones that every path-based delete has: (1) a folder above the job tmp swapped for a link after the dev/ino check: the job tmp is entered by one chdir of its whole path, which follows links in the folders above it, and the stat and the check after that chdir both see the target (the job tmp folder itself swapped for a link is refused: the delete's step stats the last component of that path without following it); (2) the clone folder, or the parent folder of a depth-2 clone, swapped for another real directory after the dev/ino check: the delete compares each folder only against its own fresh stat, not against the dev/ino the walk recorded (a clone folder swapped for a link is unlinked as the link, and a depth-2 clone's parent folder swapped for a link is refused by the delete's own step). Before each delete the live set, the verdict and the dev/ino chain of the candidate's ancestors are checked again; a change prints `keep live-lane` or `keep changed` and nothing is deleted for that clone.

## Refusals (exit 2) and stops (exit 3)

A refusal is exit 2, one stderr line `scratch: <phrase>`, nothing on stdout, nothing deleted; `harness scratch` alone and `harness scratch <another word>` are exit 2 with the usage text (a line with no `scratch:` prefix) instead.

| phrase | when |
| --- | --- |
| `--<flag> is required`, `an option is missing its value`, `an option was given twice`, `--apply was given twice`, `unknown option`, `unexpected argument` | the option shape (a stray word is not echoed: it may be a path) |
| `--apply needs --record (the run appends its lines to that file)`, `--record goes with --apply only` | one without the other |
| `--only is missing its value`, `--only must name a depth-1 entry of the job tmp (a folder name: no slash, not `.` or `..`)` | `--only` |
| `--ts-ms must be a non-negative integer`, `--ts-ms is out of range`, `the clock is before the epoch` | the time |
| `--lanes-dir must be an absolute path with no `.` or `..` component`, `--record must be an absolute path with no `.` or `..` component` | the path shape of a flag |
| `config unreadable (<the loader's line>)` | `--config` does not load |
| `cleanup.jobs_root is missing from the config`, `cleanup.busy_minutes is missing from the config` | a key the verb needs |
| `jobs root cannot be resolved`, `jobs root is not a directory`, `jobs root may not be the filesystem root`, `jobs root is inside a git work tree` | the jobs root |
| `lanes dir missing`, `lanes config unreadable` | the lanes |
| `job tmp is not <jobs root>/<id>/tmp` | any other shape of `--job-tmp` |
| `quarantine dir cannot be resolved`, `quarantine dir is not a directory`, `the temp folder cannot be resolved`, `the temp folder is not a directory`, `the temp folder lies inside the jobs root` | the other roots |
| `record must lie outside the roots, in an existing folder`, `record cannot be opened` | the record |

A stop is exit 3 with one stderr line: `scratch: busy` (another run holds the lock, or the jobs root cannot be opened or locked), `scratch: lanes unreadable`, `scratch: over the job tmp walk cap; nothing was deleted`, `scratch: the job tmp cannot be read; nothing was deleted`, `scratch: record append failed`, and the one-thread line of a delete. `scratch: record append failed` stops the run at once: earlier deletes stand and later items are not handled.

## Exit codes

- `0`: the run finished and no delete failed (kept clones are not failures).
- `2`: a refusal, a record that cannot be opened, or the usage text (a missing or unknown sub-verb); nothing deleted, nothing on stdout.
- `3`: at least one delete failed (later items are still handled and the total line is printed), the run lock is busy, a lane read failed, the job tmp walk cap was hit, the job tmp itself cannot be read, the single-thread guard refused a delete, or a record append failed.

## Known limits

- **No fetch.** Pushed means reachable from the clone's own remote-tracking refs. A remote branch deleted or force-pushed after the last fetch still counts as pushed.
- **Reflog and dropped stashes.** Commits that live only in the reflog, and stashes that were dropped, are lost with the clone.
- **Filters.** A clone that defines any `filter.*` key is kept: the verb never runs a clean or smudge filter and never judges one.
- **Hard links.** `bytes` counts every name, so it is an upper bound when files are hard-linked; unlinking one name of a hard-linked file never changes the other.
- **Local-path remotes.** A remote that is a local path inside the jobs root, the quarantine dir, the temp folder, `/tmp` or `/private/tmp` keeps its clone, because that remote may be a copy of the only other copy of the work; a local path that exists outside them (a primary clone) does not.
- **`--only` skips the busy check.** The caller says the clone is done; `--only` must not name a clone a helper is still writing in.
- **The claim window.** A lane claimed between the live re-read and the delete is not seen.
- **Alternates.** The scan sees every repo under the job tmp, at any depth (a repo kept inside a bare repo or a `.git` folder included, since the scan enters every folder; where it cannot, the run keeps every clone). A repo is a folder named `.git` (any case) or a folder holding an entry named `HEAD` and one named `objects` of any type. It does not see a clone outside the job tmp that uses `--reference` to a job tmp clone, so that source can be deleted; and a borrower made between the scan at the start of the run and the delete of its source is not seen (the claim window's twin).
- **The scan never enters a link.** A folder is entered only when the directory read says it is a folder and a no-follow stat confirms a folder on the device of the job tmp (a `.git/modules` folder like any other); a link, or a folder swapped for a link before its stat, is not entered. A folder swapped for a link after its stat and before it is read is read through the link: a read only, nothing is deleted or written through it.
- **The scan cap counts build output and every `.git` folder.** The 100000 cap counts every folder read: a `target` or `node_modules` tree inside a clone, and each clone's own `.git/objects/xx` folders (about 260 per clone). A job tmp with about 300 clones, or a smaller one with a large build tree, reaches the cap and keeps every clone that checks 1 to 4 did not already keep (`keep unreadable`) until folders are removed by hand: the safe direction, at the price of no clean-up for that job tmp.
- **One unreadable folder keeps every clone.** Any folder the scan cannot read, anywhere under the job tmp (a `.git` folder inside a clone included), may hold a borrower, so the run keeps every clone that checks 1 to 4 did not already keep. Decided: keep on doubt.
- **Repos below depth 2.** A repo at depth 3 or deeper is not a candidate and is never judged or deleted on its own; it stays where it is. A repo nested inside a clone that is kept (a `nested-repo`) stays with its clone.
- **Keeps, not losses.** Two kinds of clone are kept for good until someone pushes or removes them by hand, and the verb says `keep` for them: a clone with a local-only ref (a note such as `refs/notes/*`, a custom ref) that reaches a commit no tracking ref reaches is `keep unpushed`, because no configured remote tracks that ref (a ref on an already pushed commit keeps nothing); and a clone with a sparse checkout that hides a file, or any other skip-worktree entry, is `keep hidden-edits`, because a hidden edit cannot be told from a sparse entry. Neither loses work. The verb keeps on doubt.
- **`other-device`** (the `keep other-device` check of the two nested-repo walks and the scan's other-device stop: two checks without an arm) is not exercised by a test arm: it needs a second file system. Every other check that keeps a clone has an arm, except the bind-mount spelling of an alternates entry (check 5), which needs a mount and is exercised only through the macOS firmlink arm.
- **A failed delete.** A clone whose delete fails part way may already have lost its `.git` (the order of the recursive delete is not fixed) and is then a plain folder that later runs never touch: it stays until removed by hand, and the `failed` line names it.
- **A long `--quarantine` run** (the part to come, not in this verb yet) is planned to take the same run lock for its whole walk, so an `--only` call made meanwhile would be `scratch: busy` and its clone would wait for the next run.
- **A record that is a character device** such as `/dev/null` is accepted, and then nothing is kept on disk.
- **Unreadable entries of the job tmp itself** (not of a candidate): an entry whose stat fails is skipped by the candidate walk without a line (an error reading the job tmp listing itself stops the run, exit 3). A folder anywhere under the job tmp that cannot be read does stop the repo scan, so every clone of the run that checks 1 to 4 did not already keep is `keep unreadable` until it is made readable or removed by hand.

## Tests

`core/rust/harness/tests/scratch_clean_cli.rs`: every positive delete is a binary arm. Each check that keeps a clone has an arm that asserts its reason (`sc-hidden-edits`, `sc-moved-worktree` with one arm per check, `sc-remote-glob`, `sc-borrowers` with the arms for a borrower kept inside a bare repo or a `.git` folder (the clone holding it is `nested-repo`), a bare borrower whose `HEAD` or `objects` is a link, an alternates line spelled through `/System/Volumes/Data` (skipped where that folder does not exist) and a submodule repo that borrows, `sc-nested` with an arm for a `.GIT` folder, a `.GIT` gitfile and a bare repo in build output, `sc-scan-cap`, `sc-store-cap` (1001 stores named by one alternates file), `sc-scan-unreadable` (a plain folder of mode 000), `sc-refs`, `sc-depth2`, `sc-empty-url`, `sc-unreadable` with a `.git/worktrees` that is a file and one that is a folder of mode 000, `sc-roots` with a quarantine dir outside every temp root), with one exception: `keep other-device` (and the scan's other-device stop) needs a second file system and has no arm. The seam arms (`sc-claim-midrun`, `sc-changed`, `sc-swapped`, `sc-lane-gone`) run in-process through `scratch::clean_with_step_before_each_delete` and assert only what an in-process run can reach: exit 0 or 3, the keep line, and the clone still on disk. The library exposes `scratch::clean(args, limits)` as the one run-level function the CLI calls; an in-process arm passes smaller walk caps. The privacy helper looks for the arm's own scratch root name and for a temp root only where it opens a path, so the fixed words of a refusal (`job tmp is not <jobs root>/<id>/tmp`) are not a leak on a runner whose temp folder is `/tmp`.
