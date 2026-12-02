# Drop macOS Builds Plan

## Overview

GitHub's macOS runners are too unreliable to keep on the critical path: queued or cancelled
`macos-*` jobs block PR merges (`macos-latest` is a required check), and a macOS build job that
never starts skips every later job in the release and dev pipelines (dist 0.32 defaulted
`aarch64-apple-darwin` to `macos-14`, an image GitHub cancelled, which skipped every later release
job). This
plan stops every macOS build Fontaine runs: the per-PR test matrix, the release and dev archives
and installers, and the nightly update E2E legs. macOS moves from "supported, with prebuilt
binaries" to "not supported: no prebuilt build, not tested; `cargo install --git` may work". The
`cfg(target_os = "macos")` code stays.

## Current State

macOS builds run in four places:

- **PR CI** — `.github/workflows/ci.yml:61`, job `check`, matrix
  `[ubuntu-latest, macos-latest, windows-latest]`. Branch protection on `main` requires the status
  checks `ubuntu-latest`, `macos-latest`, `windows-latest`, `apk`, `plan`.
- **Release and dev archives** — `rust/Cargo.toml:139-161`, `[workspace.metadata.dist]`
  `targets` holds `aarch64-apple-darwin` and `x86_64-apple-darwin`, and
  `[workspace.metadata.dist.github-custom-runners]` pins `aarch64-apple-darwin = "macos-26"`.
  `release.yml` and `dev.yml` build from `dist plan`'s `artifacts_matrix`, so the targets list is
  the only place the build jobs come from. The `shell` installer dist generates covers whatever
  targets are listed. The signing, verifying and pointer scripts in `.github/scripts/` go by the
  files present and name no target.
- **Update E2E** — `.github/workflows/update-e2e.yml:28-35` (`update` legs for
  `aarch64-apple-darwin` on `macos-latest` and `x86_64-apple-darwin` on `macos-15-intel`) and
  `:123` (`installer` matrix with both macOS images). Nightly and manual, not a PR gate.
- **Nothing else.** `android.yml`, `docs.yml`, `pg2.yml` and the jobs in `release.yml`/`dev.yml`
  that are not build jobs run on Ubuntu.

Code that mentions macOS stays correct whether or not it is built there:
`fontaine-sdk/src/core/floor.rs:192` (`FOLD_CASE`), `core/containment.rs:17` ("not contained"),
`fontaine-tui/src/clipboard.rs:185,409` (`pngpaste`), `fontaine-sdk/tests/trust.rs:262`,
`fontaine-sdk/tests/containment.rs:93`. `fontaine/src/release_signature.rs:535` and the
"Release signing" CI step (`ci.yml:165,201,553`) use `fontaine-aarch64-apple-darwin.tar.xz` only
as a fixture file name.

**Existing macOS installs.** 0.1.0 and the `dev-<n>` builds shipped macOS archives. Once a
release lacks them, `fontaine update` on macOS fails in `update/mod.rs:398-402` with
`UpdateError::Install("release vX has no fontaine-aarch64-apple-darwin.tar.xz for this platform")`,
exit 1. The background pass (`update/auto.rs:395`) records it and warns once per candidate
release.

**Docs and design that claim macOS support:** `README.md:24`, `docs/installing.md` (4, 8, 20,
the installer section's anchor, 199-256), `docs/index.md:8`, `docs/architecture.md:350`,
`docs/headless.md:30` (`--rollback` "Linux and macOS"), `CONTRIBUTING.md:29-31,124`,
`AGENTS.md:166-167`, `tasks/design/platforms.md:7-9,36-38`, `tasks/fontaine_harness_plan.md:41,212-213`
and the Build and release Decisions of 2026-10-21, 2026-10-25 and 2026-11-30 (#176). Per-OS
behaviour notes elsewhere in `docs/` (`terminal.md` Option as Meta, `configuration.md`'s path
table, `tools.md`, `permissions.md`, `guardian.md`) describe what the code does and stay.

## Design

1. **CI matrix**: `check` runs on `[ubuntu-latest, windows-latest]`. The `runner.os != 'Windows'`
   cache condition and the Linux-only/non-Linux step conditions need no change (the
   `Check (pg2)` step now runs on Windows only, by its existing condition).
2. **Required checks**: the maintainer removes `macos-latest` from `main`'s required status checks
   **before** the PR merges; otherwise the PR, which produces no `macos-latest` check, cannot
   merge. This is a repository setting, not a file; the agent does not change it.
3. **dist**: remove both darwin targets and the whole `[workspace.metadata.dist.github-custom-runners]`
   table with its comment. No workflow edit is needed for release or dev builds; `dist plan` in
   the PR's `plan` job shows the reduced matrix. `release.yml` and `dev.yml` are not regenerated
   (`allow-dirty = ["ci"]`): dist's generated YAML does not name the targets.
4. **Update E2E**: drop the two macOS `update` legs and the two macOS `installer` images.
5. **Existing macOS installs** get a message that tells them what to do, not just that an asset
   is missing. In `update/mod.rs:400`, the missing-asset message becomes `release {tag} has no
   prebuilt build for {target}; install from source with: cargo install --git https://github.com/madesroches/fontaine fontaine`,
   still `UpdateError::Install` so the exit code (1) and the background pass's
   once-per-candidate warning are unchanged. The message names no OS, so it also covers any
   target dropped later. A cargo-install build has no receipt, so `fontaine update` there reaches
   `print_error` with `upgrade_hint(None)` (`mod.rs:100-104`), which offers only the shell
   installer: its `None` arm and the Release/Dev arms label the shell installer "(Linux)", and the
   `None` arm adds a line that platforms with no prebuilt build update by re-running
   `cargo install --git https://github.com/madesroches/fontaine fontaine`.
6. **Fixtures**: the darwin file names in `release_signature.rs` and the "Release signing" step
   stay. They are arbitrary names that test name-agnostic scripts, and the mismatch test needs a
   name that differs from `ASSET`.
7. **Code**: no `cfg(target_os = "macos")` code is removed, and no comment is changed. Source
   builds on macOS keep compiling as far as anyone can tell; removing working code buys nothing.

## Implementation Steps

1. `.github/workflows/ci.yml`: matrix `os: [ubuntu-latest, windows-latest]`.
2. `rust/Cargo.toml`: drop `aarch64-apple-darwin` and `x86_64-apple-darwin` from `targets`;
   delete the `github-custom-runners` table and its comment.
3. `.github/workflows/update-e2e.yml`: delete the two macOS `include` entries from `update` and
   the two macOS images from `installer`.
4. `rust/fontaine/src/update/mod.rs`: reword the missing-asset message at line 400 and the
   `upgrade_hint` arms (Linux label, `cargo install --git` line in the `None` arm); update
   `hint_names_the_channel_installer` and
   `the_subcommand_exits_3_for_an_install_it_cannot_replace` (`rust/fontaine/tests/update_cmd.rs`);
   new test below.
5. Docs (see Documentation).
6. Design records: `tasks/design/platforms.md` (Platforms: Linux and Windows supported, CI on
   `ubuntu-latest` and `windows-latest`; Releases: Linux x86_64 and Windows x86_64 archives, shell
   installer for Linux only); master plan `tasks/fontaine_harness_plan.md` lines 41 and
   212-213 (the workspace-layout CI paragraph, including its `cargo check --features fontaine/pg2`
   on macOS and Windows and `rust-cache` on Linux and macOS); `AGENTS.md:166-167`; `tasks/ci_runtime_plan.md` gets no edit
   (an in-flight plan whose macOS numbers are a measurement record).
7. Decisions: append to `### Build and release` in the master plan (see Decisions below for the
   lines).
8. `CHANGELOG.md` under `## [Unreleased]`: a `### Removed` entry — no macOS archives or installer
   from this release on, macOS no longer tested; macOS installs should switch to
   `cargo install --git`; `fontaine update` there says so.
9. Before merge (maintainer): remove `macos-latest` from `main`'s required status checks. The PR
   body states this as the first item.

## Files to Modify

- `.github/workflows/ci.yml`
- `.github/workflows/update-e2e.yml`
- `rust/Cargo.toml`
- `rust/fontaine/src/update/mod.rs`
- `README.md`, `CONTRIBUTING.md`, `AGENTS.md`, `CHANGELOG.md`
- `docs/installing.md`, `docs/index.md`, `docs/architecture.md`, `docs/headless.md`
- `rust/fontaine/tests/update_cmd.rs`
- `tasks/design/platforms.md`, `tasks/fontaine_harness_plan.md`

## Trade-offs

- **Keep macOS, make it non-blocking** (`continue-on-error`, not required) — rejected for PR CI:
  a check nobody waits on is ignored, and it still burns runner minutes. Not available for
  releases at all: the problem there is a job that never starts, which `continue-on-error` does
  not fix and which skips every later job (`host`, `sign`, `publish`).
- **Cross-compile macOS binaries from Linux** (osxcross, `cargo-zigbuild`) — rejected: it needs
  the Apple SDK, whose license restricts use to Apple hardware, and the binaries would ship
  untested and unsigned by Apple.
- **Linux-side `cargo clippy --target aarch64-apple-darwin`** to keep the macOS `cfg` code
  compiling — tried while writing this plan, and it fails: `ring` and `aws-lc-sys` build C for
  the target in their build scripts, and the Linux `cc` rejects `-arch`/`-mmacosx-version-min`.
  clang would accept the flags but still needs the macOS SDK headers (same licensing problem).
- **Delete the macOS `cfg` code** — rejected: it is small, still correct, and keeps source builds
  working for anyone who tries.

## Decisions

Lines to append to the master plan's `### Build and release` subsection (dated on merge):

- Supersedes the 2026-10-21 "v1 supports Linux, macOS and Windows" line and narrows the
  2026-10-25 line: Fontaine supports Linux and Windows only; CI runs on `ubuntu-latest` and
  `windows-latest`; no macOS archive, installer or update E2E leg. Deviation from Claude Code,
  which ships for macOS. Reason: GitHub's macOS runners queue or are cancelled often enough to
  block PRs and skip whole release pipelines.
- macOS `cfg` code is kept, uncompiled in CI, so `cargo install --git` may still work there; no
  Linux-side macOS compile check, because the C build scripts need Apple's SDK.
- `fontaine update` on a target missing from a release says to install from source; same exit
  code (1) and once-per-candidate background warning.
- Supersedes the 2026-11-30 (#176) "macOS hand checks waived for 0.1.0" line: there are no macOS
  checks.

## Documentation

- `README.md`: install section lists Linux and Windows; one line that macOS has no prebuilt build
  and points at `cargo install --git`.
- `docs/installing.md`: rename "The installer (Linux and macOS)" to "The installer (Linux)" and
  fix every link to its anchor (`#the-installer-linux-and-macos` at line 256 and wherever else
  `rg` finds it); supported-targets sentence; "Linux and macOS" in the update/rollback sections
  becomes "Linux"; a short "macOS" note (no prebuilt build, not tested, `cargo install --git`,
  what `fontaine update` says on an existing macOS install).
- `docs/index.md:8`, `docs/architecture.md:350` ("Linux and Windows are supported, and the test
  suite runs on both"), `docs/headless.md:30` (`--rollback` "Linux only" in wording; the code
  still allows it on any Unix).
- `CONTRIBUTING.md`: CI paragraph (lines 29-31) and the "After the release" OS/arch list (124).
- `docs/installing.md:48-49`: delete the "(macOS ships `shasum` instead)" parenthetical.
- `update/mod.rs:93` `upgrade_hint` text "(Linux and macOS)" becomes "(Linux)"; the `None` arm
  gets the `cargo install --git` line (Design item 5).
- No pin pointer for current macOS users: `cargo install --git` is the one path offered, existing
  installs stay on their version (update never downgrades), and old archives stay downloadable
  through the existing manual-archive section of `docs/installing.md`.
- Per-OS behaviour notes elsewhere in `docs/` stay.

## Testing Strategy

- Test in `rust/fontaine/tests/update_cmd.rs` next to `an_index_failure_is_a_network_error`, with
  a `serve` variant/parameter (today `serve` always lists `ASSET`) that leaves this target's
  archive out: assert exit 1 and that the stderr chain text names the tag and target and contains
  the `cargo install --git` line.
- `upgrade_hint` tests that assert the text are updated (`hint_names_the_channel_installer`,
  `the_subcommand_exits_3_for_an_install_it_cannot_replace`).
- `dist plan` in the PR's Release `plan` job is the check that the reduced target set is valid;
  its JSON output should list two `artifacts_matrix` entries (Linux and Windows) and no darwin
  installer platform.
- `cargo fmt --check`, clippy, tests, rustdoc as usual; `.github/scripts/docs-site.sh` for the
  renamed anchor.

## Manual Verification

1. After merge, the next `dev.yml` run on `main` publishes `dev-<n>` with only the Linux and
   Windows archives (`gh release view dev-<n> --json assets --jq '.assets[].name'`), and the
   pipeline reaches `stable-installer`. This exercises the real dev pipeline, which no PR run
   does.
2. The next nightly `update-e2e.yml` run has two `update` legs and two `installer` legs, all
   green. Nightly only, so it cannot run on the PR.

## Open Questions

None.
