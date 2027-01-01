# Cutting a release

A release is cut by CI when a version tag is pushed. Nothing is built or published from a laptop.

Installing a release: see `docs/install.md`.

## What is published

The `plugins/claude` bundle at the tag, as one tarball (`bridlework-harness-claude-plugin-X.Y.Z.tar.gz`), the engine as two
more (`bridlework-harness-engine-X.Y.Z-<triple>.tar.gz`, for Linux x86_64 and for Apple chip Macs), plus `SHA256SUMS`.
The release notes are a fixed template. The tarballs are reproducible: the same tag and the same engine bytes give the same bytes.

## Steps

1. In one PR, bump `version` in `core/rust/harness/Cargo.toml` and regenerate both plugin.json files with
   `harness plugin plugin-json` and `harness plugin plugin-json --profile orchestrator` (they print the text of
   `plugins/claude/.claude-plugin/plugin.json` and `plugins/claude/orchestrator/.claude-plugin/plugin.json`). The version also
   stands in `core/rust/Cargo.lock`, in `V=` of `plugins/claude/AI-SETUP.md`, in `docs/install.md` and in the two smokes
   `ci/release-smoke.sh` and `ci/install-guide-smoke.sh`. Merge it, then tag soon: the front page leads
   to `AI-SETUP.md` on `master`, which names the new download.
2. From a worktree at `origin/master` (never the primary clone), tag and push:

       git tag -a vX.Y.Z -m vX.Y.Z
       git push origin vX.Y.Z

Only strict `vX.Y.Z` tags publish (no pre-release suffix).

## Rehearsal

Before tagging, run the `release` workflow by hand on `master` (Actions, `release`, Run workflow). It runs `mac` and `scan` with
the real list, takes the version from `plugin.json`, and skips `publish`: no tag, no release, no draft. The packed files stay on
the run page after a clean scan, as in a release run, and a signed-in GitHub user can download them there.

## What the job checks

The `mac` job runs on `macos-15` with no secret. It builds the engine and refuses it when `codesign --verify` fails or
`--version` differs from the tag. It hands the file on with a checksum; the `scan` job checks that and packs the file with
the Linux engine. The handed-on file stays on the run page for one day.

The `scan` job refuses (and nothing is published) when any of these holds:

- the tag is not strict semver, or differs from the Cargo package version or the `plugin.json` version;
- `harness plugin check` fails;
- `SECURITY.md` is missing, has a line in a form that this check cannot read (the first lines of `ci/release-build.sh` name the
  forms it reads) or does not name a guard that the bundle switches on (a hook's script, a `permissions.deny` entry; no other
  setting is looked at); the check looks only that the name stands there, not that the sentence about it is true. It also
  refuses when `hooks/hooks.json` or `managed-settings.template.json` of `plugins/claude` switches on no guard, a hook command
  is not one script of the bundle, or a `.json` file of the bundle cannot be read;
- the Mac engine does not match its checksum, or its file header names the same target as the Linux engine or an unknown one;
- a Linux engine needs a newer glibc than the one `docs/install.md` names (a weak version need is not counted), its needs are
  missing, unreadable or over 1000, or the guide does not name one such number;
- the privacy scan (`ci/privacy-release-artifacts.sh`) finds anything in a file name or in the content of any dist file or
  tarball member, or the list secret is missing or blank.

Only after `scan` passes does the `publish` job start, in the environment `release`. When that environment has a required
reviewer (repository settings, Environments), the job waits for an approval; with no rule set there it does not wait.
`publish` is the only job with write access. It runs no code from the tagged tree: it checks `SHA256SUMS`, the file set and
that there is one Linux x86_64 and one Apple chip engine, then calls `gh release create`. Publishing a tag that already has a
release fails; it never overwrites.

A refused run shows `surface:class-id` lines on stdout. Stderr holds the item index and one location line per hit, never the
matched content.

Rules for a built program: an item or member whose first 4 bytes are an ELF or a 64-bit Mach-O header is scanned without the
loose assigned-secret rule (`=` or `:` then a 24+ character mixed-case run with a digit); the strict key shapes (vendor
prefixes, PEM private key, JWT) and the other classes still apply. Every other item gets all rules. A typed-in password with
no known shape is therefore not caught in a built program; the source scans still check it. The engine takes this as
`harness privacy scan --text --no-loose-secret`, and `--locate` adds location lines on stderr; both are refused with another mode.

A location line reads `privacy-release-artifacts: item #<k> member=<path> rule=<rule-id> line=<n> offset=<b>`. `line` counts
from 1 in the text the scan read (the name is line 1, a non-text item is decoded with control bytes turned into newlines);
`offset` is the byte offset of that line's start in that text. When the hit is on the name lines, `member` reads `(name line)`.

## Engine binary

The `harness` engine ships as `bridlework-harness-engine-<version>-<triple>.tar.gz`, for `x86_64-unknown-linux-gnu` (the
same binary that ran the scan) and `aarch64-apple-darwin` (built by the `mac` job; it has no Apple developer signature). Each
holds `harness` and `LICENSE`, and the scan reads the tarball members like every other file. The fixture generators
(`harness fixtures ...`) are compiled only into debug builds, and the detector's search strings are stored encoded, so a release build holds no test marker. Point
`HARNESS_BIN` at the unpacked `harness`, or build it from source (`cargo build --release --locked` in `core/rust`).

## Tests

`sh ci/release-smoke.sh all` runs the workflow's own steps in scratch repos with a dummy deny list (also run by `rust-test`).
