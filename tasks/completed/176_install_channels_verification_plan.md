# Install Channels: Update Verification on Every Platform Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/176

## Overview

#176 is the tracking issue for how Fontaine is installed and updated. Both release-blocking
installers (#477, #478), signing, the receipt and `fontaine update` (#175, #509) have shipped. What
blocks #109 is the issue's own done-condition: "install N then update to N+1 must pass on every
supported OS/architecture" with the result recorded per OS/arch, plus a handful of docs and
decision loose ends. This plan closes those gaps and nothing else.

The clause "#175's automatic path is covered by the same check" is met in two parts. On Unix the
background pass shares `prepare`/`install` with `fontaine update` (`rust/fontaine/src/update/auto.rs`),
so the N → N+1 legs cover it transitively. On Windows the native mode is a staged helper swap that
`update-e2e` never exercises, and the TUI entry of the background pass is not driven in CI (the
workspace trust prompt); per the #175 decision of 2026-11-15 both stay hand checks, run once per
OS and recorded in `## Results`.

## Current State

- `.github/workflows/update-e2e.yml` runs nightly and on dispatch. Matrix `ubuntu-latest`,
  `macos-latest`, `windows-latest`; it unpacks the previous `dev-<n>` archive by hand (the installers
  embed the newest build, and `dev-<n>` releases carry no installer), writes a receipt that points at the
  same binary with a non-flat layout, runs `fontaine update`, and asserts the receipt version moved to the newest
  build. Recent scheduled runs on `main` pass.
- Supported targets (`rust/Cargo.toml` `[workspace.metadata.dist] targets`): x86_64 Linux,
  aarch64 and x86_64 macOS, x86_64 Windows. `macos-latest` is Apple silicon, so **macOS x86_64 is
  never exercised**; the target is hard-coded per `RUNNER_OS` in the workflow's install step.
- The installers themselves are never run by that workflow, so nothing proves that the receipt a
  real installer writes is one `fontaine update` accepts.
- `docs/installing.md` covers both installers, proxies, SmartScreen and verification;
  `docs/verifying-releases.md` covers manual minisign verification and says `gh attestation verify`
  applies only once attestations are enabled (they are not, and are a post-release item in #176).
  `README.md` `## Install` already points at `docs/installing.md` for archives, source builds,
  signature verification, proxies and updating, and that page links `docs/verifying-releases.md`.
- Linux arm64 is already recorded as unsupported (Decisions, 2026-11-07 #477) and stated in
  `docs/installing.md`. Installer signature verification is already recorded (2026-11-07 #477,
  #487). `pg2` in release builds is recorded only in the Phase 6 progress line; the glibc floor
  and musl are not recorded and `docs/installing.md` does not state a glibc minimum.

## Design

1. **Matrix the update E2E by target.** Replace the `RUNNER_OS` case in `update-e2e.yml` with
   matrix entries carrying `os`, `target`, `ext` and `bin`: `ubuntu-latest` / x86_64-unknown-linux-gnu,
   `macos-latest` / aarch64-apple-darwin, `macos-15-intel` / x86_64-apple-darwin,
   `windows-latest` / x86_64-pc-windows-msvc. The other `RUNNER_OS` branches (Windows path handling,
   receipt location) keep working off `runner.os`; only the target/ext/bin selection moves into the
   matrix. Every supported target then has one N → N+1 leg.
2. **Real-installer receipt leg.** Add a second job, `installer`, on the same matrix. It runs the
   real dev installer for the platform (`fontaine-installer.sh` / `.ps1` from the `dev` release)
   into a throwaway home (`HOME`/`XDG_CONFIG_HOME` on Unix, `USERPROFILE`/`LOCALAPPDATA` on
   Windows, `FONTAINE_NO_MODIFY_PATH=1`). On Windows the bash step runs the downloaded installer
   with `pwsh -NoProfile -ExecutionPolicy Bypass -File <fontaine-installer.ps1>`, overriding
   `USERPROFILE` and `LOCALAPPDATA` and not setting `XDG_CONFIG_HOME` (the receipt then lands in
   `$env:LOCALAPPDATA\fontaine`, matching `rust/fontaine/src/update/receipt.rs`; the install dir is
   `$HOME\.fontaine\bin`, with `$HOME` derived from `USERPROFILE` in pwsh 7). The real installers
   write `install_layout: flat` with `install_prefix` the `.fontaine/bin` directory itself (the archive
   leg writes a hierarchical prefix), so the binary is `install_prefix/<binaries[0]>`. On Windows,
   `USERPROFILE` is converted with `cygpath -w` before the installer runs and `install_prefix` with
   `cygpath -u` before bash uses it. It then asserts: the receipt exists with a `-dev.<n>+` version
   and `install_prefix`/`binaries`; `fontaine --version` runs and the commit in it (`<v>-dev+<sha>`)
   starts with the receipt version's `+<sha7>`; `fontaine update` exits 0 (the
   installer installs the newest build, so this is the "already up to date" path, and a build
   published meanwhile is also exit 0), and its stdout contains `already up to date` or `updated`. This is the only check that
   `fontaine update` accepts a real installer's receipt; the archive-based leg stays because it is the only way to have an N older than the
   feed's newest.
3. **Docs.** `docs/installing.md` gains the Linux glibc floor (measured in Implementation Step 2) under
   the shell installer's platform paragraph (with a one-clause cross-reference from `## The release
   archive`), noting the floor was measured on dist 0.32's default
   Linux runner (`ubuntu-22.04`) and must be re-measured when the dist version or Linux runner changes.
4. **Decisions**: recorded in `## Decisions` below and added to the master plan's `### Build and release`.
5. **Release-channel coverage.** The first release is covered by the unit tests of the `latest.json`
   path and by `verify-draft`'s pointer check. `CONTRIBUTING.md` `## Releasing` gains an "After the
   release" subsection with runnable steps: once the release after the first is published, install
   the previous release with the release installer on each supported OS/arch, run `fontaine update`,
   and check the receipt version and `fontaine --version`.

## Implementation Steps

1. `.github/workflows/update-e2e.yml`: matrix with `target`/`ext`/`bin`; add `macos-15-intel`; drop
   the `case "$RUNNER_OS"` target selection; add the `installer` job; update the header comment.
2. Measure the glibc floor: unpack the newest `dev-<n>` Linux archive and read the highest
   `GLIBC_` symbol version with `objdump -T fontaine | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1`.
   Use that number in `docs/installing.md`.
3. `docs/installing.md`: the doc edit above, including the cross-reference in `## The release archive`.
4. `tasks/fontaine_harness_plan.md`: add the pg2, glibc/musl, README-note and
   release-channel-coverage Decisions at the end of `### Build and release`, each prefixed
   `2026-11-30 (#176, AFK):` for AFK choices and `2026-11-30 (#176):` for the README maintainer
   instruction.
5. `CONTRIBUTING.md` `## Releasing`: add the "After the release" subsection from Design 5.
6. `CHANGELOG.md`: an entry under `## [Unreleased]` → `### Added` → `#### Build and release`
   (create it, alphabetically before `#### Guardian`; per `CONTRIBUTING.md` `## Changelog entries`).
7. Push the branch, run `gh workflow run update-e2e.yml --ref <branch>` (the workflow already exists
   on `main`, so it can be dispatched on a branch), and record the per-OS/arch outcome and run URL
   in `## Results` below.

## Files to Modify

- `.github/workflows/update-e2e.yml`
- `docs/installing.md`
- `CONTRIBUTING.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md`

## Trade-offs

- Running the installers inside the existing job instead of a new job: rejected, it would make a
  failure of either check hide the other, and the two use different Ns.
- Adding an API/base-URL override so the real installer could install N then update to N+1 against
  a fixture feed: rejected, the existing decision (#175) keeps the trust root's feed fixed.

## Decisions

- AFK: `pg2` stays enabled in every release channel build, the current behavior; turning it off would
  silently remove the scanner from users of the installers.
- AFK: no musl build for 0.1.0; the glibc floor is documented instead. Reversible after release.
- AFK: the "#175's automatic path is covered" clause is met by Unix transitive coverage through the
  shared `prepare`/`install`, plus hand checks, recorded per OS/arch in `## Results`, for the Windows
  staged-helper swap and the Unix TUI background pass, per the #175 decision of 2026-11-15; no
  background-pass driver is added to `update-e2e`.
- The README gets no corporate-network install note (maintainer instruction, 2026-11-30);
  `docs/installing.md` keeps its proxies sections.
- AFK: the release channel's N → N+1 check is a manual "After the release" checklist in
  `CONTRIBUTING.md` `## Releasing`, run once the release after the first is published.

## Documentation

`docs/installing.md` (glibc floor), `CONTRIBUTING.md` `## Releasing`, `CHANGELOG.md`.

## Testing Strategy

The change is workflow and docs only; there is no Rust code. The workflow is the test: it runs the
real installers and the real `fontaine update` against the real feed, which no unit test against a
fake could do (it catches installer/receipt drift, per-OS path handling and runner availability). Run
`actionlint` if installed, otherwise a YAML parse/load of the workflow, locally.
`.github/scripts/docs-site.sh` is run for the docs edits if `mdbook` and `lychee` are installed.

## Manual Verification

Steps 2 and 3 repeat the checks of `tasks/completed/auto_update_plan.md` (Manual Verification).

1. Push the branch and run `gh workflow run update-e2e.yml --ref <branch>`, then
   `gh run watch`. Expected: all four `update` legs and all four `installer` legs pass. Not
   automated in CI because it needs two published dev builds and the network.
2. Windows (x86_64): install the previous dev build, start `fontaine`, leave it running, wait for
   the background pass (or delete `update.stamp`), confirm `fontaine.exe` is unchanged and
   `update-staged\` exists, exit Fontaine, and within ~5 s `fontaine --version` shows the new
   build with no UAC prompt and no window. Not automated: it needs an interactive session holding
   the lock.
3. Linux x86_64, macOS aarch64 and macOS x86_64: install the previous dev build, trust the
   workspace, start `fontaine`, wait for the background pass (or delete `update.stamp`), exit, and
   confirm `fontaine --version` shows the new build. Not automated: CI would have to bypass the
   workspace trust prompt.

## Results

Update E2E on `main`, dispatched 2026-12-01 UTC: success, all four `update` legs (ubuntu-latest
x86_64-unknown-linux-gnu, macos-latest aarch64-apple-darwin, macos-15-intel x86_64-apple-darwin,
windows-latest x86_64-pc-windows-msvc) and all four `installer` legs passed.
https://github.com/madesroches/fontaine/actions/runs/46554154788

Hand checks (Manual Verification 2 and 3), per OS/arch:

- Linux x86_64 (WSL2), 2026-11-30: PASS. dev-197 (+438fed8) was installed from its archive with a
  matching receipt into a throwaway home, the TUI started and the workspace was trusted, and the
  background pass logged `updated`. After exit `fontaine --version` was `0.1.0-dev+4d6850d74f16`
  (dev-198) and the receipt version had moved to dev.198.
- Windows x86_64 (Windows host via WSL interop), 2026-11-30: PASS (partial). dev-197 was installed the same
  way; while running, the background pass logged `staged`, the `fontaine.exe` hash was unchanged and
  `update-staged` existed. 2 s after exit `fontaine --version` was `0.1.0-dev+4d6850d74f16` and the
  receipt had moved to dev.198. The absence of a UAC prompt and a window was not observed (headless
  session); pending a look from an interactive desktop session before tagging.
- macOS aarch64 and x86_64: waived (the maintainer has no Mac); the evidence is the E2E's macOS
  `update` and `installer` legs.

pg2: the latest nightly on `main` is green (run 46432682936, 2026-11-30).
