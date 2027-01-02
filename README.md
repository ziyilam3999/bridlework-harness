<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/bridlework-logo.svg">
    <img src="docs/brand/bridlework-logo-light.svg" alt="bridlework" width="420">
  </picture>
</p>

# harness

bridlework-harness holds Claude Code to one job.
With the plugin loaded, the edit tools are refused outside the files listed for the job.
Nor can Claude Code's `TaskUpdate` tool mark a task completed, with the plugin loaded, until the job's check has passed.

## Start here

**Are you an AI, asked to set this up for somebody?** Read [plugins/claude/AI-SETUP.md](plugins/claude/AI-SETUP.md) whole and
follow it: one command to install, one for each job, and the words to tell your user. As plain text:
<https://raw.githubusercontent.com/ziyilam3999/bridlework-harness/master/plugins/claude/AI-SETUP.md>

**With an AI at hand**, such as Claude Code, tell it: "Read the README of github.com/ziyilam3999/bridlework-harness and set it
up for me."

**By hand**, use the install guide: [docs/install.md](docs/install.md). Run its step blocks in order, in one
terminal window, and stop at the first block that shows something other than its `Expected:` line. The guide installs the
harness, then runs a sample job to prove the install works.
The guide calls a job a "ticket" and its check a "gate".
What bridlework is, on one short page with a picture: [docs/how-it-works.md](docs/how-it-works.md).

- Passed: the last block before the Upgrade part prints `last_gate=pass` and `gate_current=yes`. Stop there. The Upgrade
  part is for a machine that has the harness already and wants a newer version.
- Machines: Linux x86_64, or a Mac with Apple silicon (M1 and later).
- Tools: `git`, `python3`, `curl`, `tar` and `bash`.
- Another machine, or error 404 in the download step: use the guide's Build from source part. It also needs Rust and a C compiler.
- No Claude account is needed for the sample job.

## What is not here

The AI itself is not in this repository. The program that hands out the jobs is in `plugins/boss/`; no release installs it yet.

## Report a security problem

Report it privately: use "Report a vulnerability" on the Security tab of the repository. Put no details in a public
issue. What is guarded, and where it stops, is in [SECURITY.md](SECURITY.md).

## Licence

Apache-2.0; see [LICENSE](LICENSE).

## For people who work on the code

### Build from source

    cd core/rust && cargo build --release

The git hooks look for the binary at `core/rust/target/release/harness`.

### Hooks

Turn the git hooks on in a clone: `git config core.hooksPath .githooks`

### Cutting a release

A version tag starts the release job; see [docs/release.md](docs/release.md).

### Map

- `core/rust/` : Rust workspace. The `harness` crate holds the scan engine
  (std only, no external crates).
- `.githooks/` : the pre-push hook and the `.githooks/pre-commit` hook; both call the engine.
  The pre-commit hook also refuses any staged `.ai-workspace/` path.
- `ci/` : entry scripts and lints that CI runs.
- `.github/workflows/` : the workflows that call those scripts.
- `schemas/` : the JSON schemas, among them the ticket, the gate and the event
  (`schemas/ticket.schema.json` is the machine mirror of `docs/ticket-contract.md`).
- `gates/` : the gate definitions (`cargo-test.json`, `cargo-clippy.json`, `core-layering.json`, `test-ratchet.json`),
  the path-to-check map (`path-map.json`) and the risk map (`risk-map.txt`); `gates/README.md` holds the folder rules.
- `providers/jev/send.sh` : the Jev send program of `harness friction suggest` (`docs/friction-inbox.md` holds the eight arguments of the engine; the head comment of the program lists its flags, with the two privacy flags, and its exit codes).
- `plugins/claude/` : the Claude Code plugin (hooks that call the engine).
- `plugins/claude/setup-check.py` : measures the setups of one list against their limits; see `docs/setup-check.md` and start from `plugins/claude/setups.example.tsv`.
- `plugins/boss/` : `bw`, the program that hands out the jobs.
- `mcp/` : the read-only MCP server (`mcp/server/`) and its tool list (`mcp/tools.json`); see `docs/mcp.md`.
- `examples/` : the example project and ticket used by the install guide.
- `config/` : example configuration files.
- `docs/` : the install guide (`install.md`), the release steps (`release.md`) and one page per contract
  (for example `ticket-contract.md`).
- `wiki/friction/` : the friction loop scripts and their template.
- Empty for now, each holding only a `.gitkeep` file: `dashboard/`, `evals/`, `hooks/`, `skills/`, `wiki/hub/`,
  `wiki/lesson-store/`, `plugins/openai/`, `providers/anthropic/`, `providers/openai/`, `providers/zai/`.
