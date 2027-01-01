# harness plan size

Gives a diff between two commits of one repo a size: `S`, `M` or `L`. The size is computed from the
changed paths of the diff, so the same inputs give the same size and the same bytes. The ticket's declared
`size` and an override may raise it; an override that lowers it is refused. The verb decides no review and
marks no finding: a caller uses the last line as one input. The code is `core/rust/harness/src/plan.rs`,
and nothing calls the verb yet (see Not covered).

## Synopsis

```
usage: harness plan size <ticket-file> --repo-dir <absolute-dir> --from <full-sha> --to <full-sha> [--override <S|M|L> --by <jev|model|human> --reason <text> --log <absolute-file>]
```

- `<ticket-file>`: the ticket file, read with the strict ticket reader (`docs/ticket-contract.md`). Only its
  `id` and `size` are used. The id must be a plain token, because it is printed. A symlink to a valid ticket
  file is read as its target.
- `--repo-dir`: a git repo or a linked work tree. Absolute, with no `..` component, and the top of the repo
  or work tree: a folder inside the work tree is refused (exit 2), because the changed paths are named from
  the top.
- `--from`: 40 lowercase hex characters, the base commit. `--to`: the head commit. The two trees are
  compared; `--to` need not descend from `--from`.
- `--override`, `--by`, `--reason`, `--log`: the override, all four or none (see Overrides).

Each flag is given at most once. A flag-shape error prints the usage line above on stderr and exits 2 with
stdout empty: an unknown flag (also `--from=x`), a flag with no value, a flag given twice, no ticket file or
more than one, a relative `--repo-dir` or `--log`, a `--from` or `--to` that is not a full lowercase sha, a
partial override, an `--override` that is not `S`, `M` or `L`, a `--by` that is not `jev`, `model` or
`human`, and a `--reason` that is empty or blank, holds a control character (so no second line) or is over
200 bytes.

## The rule

Over the changed paths of the diff (`--from` to `--to`):

- `files`: the number of changed paths, each status counted (added, modified, deleted, type change, a
  mode-only change, a submodule entry) and docs paths too.
- A **code file**: a path whose name does not end in `.md` and that has no folder part named `docs`.
- A **new test file**: an added path that does not end in `.md` and has a folder part `tests` or
  `__tests__`, or a file name ending `.test.<ext>`, `.spec.<ext>`, `_test.<ext>` or `-test.<ext>` (one
  extension, no second dot), or a `.sh` file name holding `smoke`. `new_tests` counts them.
- A **new Rust module**: an added `.rs` path with a `src` folder part. `new_modules` counts them.

The computed size:

| Computed | When |
|---|---|
| `S` | `files` is 1, the path is a code file, `new_tests` is 0 and `new_modules` is 0 |
| `L` | `files` is over 5 |
| `M` | everything else (2 to 5 files, one new test file, one new Rust module, a docs-only path) |

The final size is the largest of the computed size, the ticket's `size` and an accepted override.

## Where the rule comes from

The split rule of the plan (p1b-ticket-split.md, line 32; keep item 20):

> S = one code file, no new smoke (inline tests do not count). M = code plus one smoke, or 2-5 files; a new
> Rust module is always M (it adds a `mod` line). When in doubt, M. A ticket that grows past 5 files is
> restamped as two tickets before it is built, never built as L.

The P5 phase row adds that overrides only raise: a Jev, model or human override may raise size or risk, and
one that lowers is refused; a Jev override needs a logged reason. This verb is the size half of that rule.
A "new smoke" is read as the new test file patterns above; "when in doubt, M" is the `M` row.

## Output

Exit 0 with stderr empty and stdout in this shape, one line per changed path in git's order, then the
summary line last:

```
path=<path> status=<A|M|D|T> test=<yes|no> module=<yes|no>
size=<S|M|L> computed=<S|M|L> declared=<S|M|L> ticket=<id> from=<sha> to=<sha> files=<n> new_tests=<n> new_modules=<n> why=<computed|declared|override>
```

- `test=yes` and `module=yes` are printed for added paths only (status `A`).
- `why` names the first of computed, declared, override (in that order) whose size equals the final size.
  So a computed `S` with an `--override S` prints `why=computed`, and a computed `S` with a ticket of size
  `M` and `--override M` prints `why=declared`.
- When the computed size is `L`, ` split=owed` is added at the end of the summary line: the split rule asks
  that such a ticket be restamped as two tickets, and this verb runs after the build.

A diff that changes no path (two commits with equal trees) is refused: `the diff changes no path` (exit 2).

## The ticket's size and overrides

Both raise only.

- The ticket's `size` is compared with the computed size, and the larger one is the answer. A ticket of
  size `S` on a six-path diff prints `size=L computed=L declared=S why=computed`; a ticket of size `M` on a
  one-file diff prints `size=M computed=S declared=M why=declared`.
- An override below the computed size is refused: exit 1, stdout empty, nothing written to `--log`, and
  one stderr line, exactly:

  ```
  harness: size refused: override-lowers computed=L override=M
  ```

- An override equal to or above the computed size is accepted, and one line is appended to `--log`:

  ```
  size-override ticket=<id> from=<sha> to=<sha> computed=<c> override=<o> by=<who> effect=<raised|same> reason=<text>
  ```

The override is compared with the computed size only. So `--override M` on a computed `S` with a ticket of
size `L` is accepted (exit 0, the summary prints `size=L ... why=declared`) and the log says `effect=raised`.
`effect` is `raised` or `same`. A Jev override without a reason is refused by the flag shape: `--reason` is
required with `--override`, whoever `--by` names, and the verb checks only that `--by` is one of the three.

The log is the record: there is no event-log kind for an override. The append is the only write of the verb.
`--log` is absolute with no `..` component and must be a plain file (it is created when missing). A symlink
is refused, also one that points at a plain file; a folder is refused. A file that does not end with a
newline gets one first, so each record is a whole line. The lower check runs before the append, so a refused
override leaves the log byte-equal to what it was.

The append runs before stdout is written, so the record of an accepted override is there before its answer is
printed. When stdout then cannot be written, the verb exits 2 (`harness: error: stdout cannot be written`) and
the log line stays: the override was accepted.

## Order of steps

The first failing step gives one stderr line and stops.

1. Flag shape (exit 2, the usage line).
2. The ticket file: missing, not a plain file, over 1 MiB, not a valid ticket, or an id that is not a plain
   token (exit 2).
3. Setup (exit 2, `harness: error: <what>`, no path printed): the repo dir is missing or not a folder, git
   could not read the repo dir (it is not a git repo, or its config does not parse), it is a folder inside the
   work tree, git cannot run or a call fails, `--from` or `--to` is not a commit of the repo.
4. `--from` equal to --to: `--from equals --to`.
5. The tree compare: a changed path that is not UTF-8 or holds a control character (it could not be printed
   as one line), or no changed path at all.
6. An override that lowers (exit 1).
7. The log append of an accepted override: `--log` is a symlink, is not a plain file or cannot be written
   (exit 2, nothing on stdout).
8. Stdout, exit 0. A stdout that cannot be written is exit 2, `stdout cannot be written`; a log line of
   step 7 stays. In the test, stdout is a socket shut down for writing before the verb starts.

## How git is read

The changed paths come from a raw tree compare of the two commits with renames off, read from the object
store, the way `harness ticket risk` reads its diff: no inherited `GIT_` name, no stdin, no replace refs, no
lazy fetch. A dirty work tree, an untracked file or a changed index changes nothing: the tests run each rule
case on such a repo and get the same bytes. The compare passes `--ignore-submodules=none`, so a
`submodule.<name>.ignore = all` line of `.gitmodules` does not hide a changed submodule entry (tested). Git
reads the config of the repo: a `diff.renames=true` setting, a `diff.ignoreSubmodules=all` setting and a
replace ref change nothing (tested), and a config that does not parse makes git fail, so the verb exits 2 with
`git could not read the repo dir`. The repo and the ticket file are not written.

## Exit codes

- `0`: the size is printed.
- `1`: an override that lowers is refused (one stderr line, stdout empty, no log line).
- `2`: a usage error (the usage line) or a setup error (`harness: error: <what>`): one stderr line, stdout
  empty, no log line, with one exception: an accepted override is logged before stdout is written, so a
  stdout that cannot be written exits 2 and leaves its log line.

## Not covered

- Each changed path counts toward the 2-5 and over-5 arms, docs paths too: a six-path docs diff is `L`.
- A rename counts as 2 files (the old path and the new path).
- Over 5 files prints `L` with `split=owed`. The split rule asks for a restamp before the build; this verb
  runs after it and reports the debt.
- Nothing calls the verb yet: there is no `bw` wiring, the gate and the spot-check do not read it, and the
  top usage line of `harness` does not list `plan size`.
- The ticket's `repo_id` is not compared with the repo at `--repo-dir`; the caller passes the matching pair.
- A rule for a diff over two repos (a bw ticket holds one repo).
- The risk half of the same plan row is `harness ticket risk` (`docs/risk.md`); the acceptance-criteria
  edit lock of the row is not built here.
- `.md` paths are not test files, also under a `tests` folder. A test file under `docs` is counted as a new
  test file (an added `docs/tests/x.rs` prints `test=yes`, and a diff of that one path is `M`); it is not a
  code file.
- A test file or a Rust module is counted when its path is added. A modified test file adds nothing, and an
  inline test inside a code file is not seen.
- The path patterns are read by name and folder only: the content of a file is not read.
- Whether `--to` descends from `--from`: two commits are compared, the caller picks the pair.
