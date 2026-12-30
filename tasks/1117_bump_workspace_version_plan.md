# Bump the Main Workspace Version to 0.4.0 Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1117

## Overview

After the 0.3.0 release, `main` still declares `version = "0.3.0"`, so dev builds report
`0.3.0-dev.<n>+<sha>` while 0.3.0 is already the published release. This bumps the workspace
manifest to `0.4.0` and refreshes the lockfile, so `main` reads as the next release. The follow-up
that makes every release do this automatically is #1116; this is the one-off bump.

## Current State

- `rust/Cargo.toml:10` — `[workspace.package] version = "0.3.0"`. Every crate under `rust/` inherits
  it via `version.workspace = true` (`fontaine`, `fontaine-sdk`, `fontaine-tui`, `fontaine-remote`,
  `fontaine-android`, `fontaine-evals`, `fontaine-testkit`), so the member `[[package]]` entries in
  `rust/Cargo.lock` (lines 2236-2407) each carry `version = "0.3.0"`.
- `.github/scripts/release-prepare.sh:49-53` is the only code that bumps this field: it rewrites the
  `[workspace.package]` line and runs `(cd rust && cargo update --workspace)`. That is exactly the
  pair of edits this plan makes, minus the changelog heading and the `docs/embedding.md`
  requirement the release PR also touches.
- `.github/scripts/release-version.sh` reads only the `[workspace.package]` version and calls the
  tree a release only when `CHANGELOG.md` has a dated `## [X.Y.Z] - YYYY-MM-DD` heading for it.
  `CHANGELOG.md:7-9` has `## [Unreleased]` then `## [0.3.0] - 2026-12-30`, so a bumped tree prints
  nothing and exits 1 — `release-tag.yml`'s `detect` job treats the push to `main` as not a release.
- `.github/workflows/dev.yml:77` reads the `fontaine` package version via `cargo metadata` and
  composes `<base>-dev.<run>+<sha>`; `rust/fontaine-android/version-code.sh` derives the Android
  `versionCode`/name from the same manifest version. Both follow the bump for free.
- No source file or test hardcodes the workspace version: everything reads
  `env!("CARGO_PKG_VERSION")` (`rust/fontaine/build.rs:49`, `rust/fontaine-tui/src/lib.rs:149`,
  `rust/fontaine-tui/src/ui/mod.rs:360`, `rust/fontaine-sdk/src/tools.rs:45`, …). The release-script
  cases in `.github/workflows/ci.yml:738-850` build throwaway trees under `$work` with their own
  manifests, so they are unaffected.

## Design

Two edits, mirroring what `release-prepare.sh` does when the manifest version changes:

1. `rust/Cargo.toml:10` — `[workspace.package] version = "0.4.0"`.
2. From `rust/`: `cargo update --workspace` — rewrites the seven workspace `[[package]]` entries in
   `rust/Cargo.lock` to `0.4.0`. `--workspace` limits the update to workspace members, so no
   dependency version moves.

Deliberately unchanged, per the issue:

- `CHANGELOG.md` keeps `## [Unreleased]` ahead of `## [0.3.0] - 2026-12-30`. A dated `## [0.4.0]`
  heading is what the release PR adds, and adding one here would make the push a release.
- `docs/embedding.md:31` keeps `fontaine-sdk = "0.3"` — the published SDK until 0.4.0 ships.
- `rust/Cargo.toml:110` `lzma-rs = "=0.3.0"` and the release-script fixtures in `ci.yml` are
  unrelated to the workspace version and stay as they are.

## Implementation Steps

1. Edit `rust/Cargo.toml`: set the `[workspace.package] version` line to `"0.4.0"`. Leave every
   other line alone (notably the `lzma-rs` pin).
2. Run `cargo update --workspace` from `rust/`, then check `git diff --stat` shows only
   `rust/Cargo.toml` and `rust/Cargo.lock`, and that the lockfile diff touches only the seven
   workspace package versions.
3. Verify `.github/scripts/release-version.sh --repo-root .` prints nothing and exits 1, and that
   `CHANGELOG.md` and `docs/embedding.md` are untouched.

## Files to Modify

- `rust/Cargo.toml`
- `rust/Cargo.lock`

## Trade-offs

Using `release-prepare.sh 0.4.0` to perform the bump was the alternative: it is the sanctioned path
and would produce the same two edits. It also renames the changelog heading, adds the
`docs/embedding.md` requirement bump and checks the version against the latest tag — all of which
this issue explicitly wants deferred to the 0.4.0 release PR. Doing the two manifest/lockfile edits
directly keeps the diff to what the issue asks for and lets the eventual `release-prepare.sh 0.4.0`
find the manifest already at 0.4.0 and only rename the heading.

## Decisions

## Documentation

No documentation change: `docs/embedding.md` keeps the published `fontaine-sdk = "0.3"`, and no
other page states the workspace version.

## Testing Strategy

No unit test can cover a manifest value that every crate reads through `env!("CARGO_PKG_VERSION")`;
the checks are the repository's existing CI gates, which already assert the relevant properties:

- `.github/scripts/release-version.sh --repo-root .` exits 1 on the bumped tree (the `detect` job's
  rule: no changelog heading for 0.4.0, so no release tag on the push to `main`).
- The PR's required checks, including `package-crate` (`cargo package -p fontaine-sdk --locked`),
  which fails if the lockfile and manifest disagree.
- `cargo test --no-run` / the workspace test suite, which compile against the new package version.

## Manual Verification

1. `cd rust && cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name == "fontaine") | .version'`
   — expect `0.4.0` (this is the value `dev.yml` `plan` uses as the dev-build base). Not automated
   because it only reads what `cargo package --locked` and the release-version check already
   exercise; checked by hand to confirm the dev-build path picks the bump up.
2. `.github/scripts/release-version.sh --repo-root .; echo $?` from the repo root — expect no output
   and status 1. Not automated here because `ci.yml`'s release-script section already covers the
   exit-1 "not a release" case on fixture trees; this confirms it on the real tree.
3. `git diff --stat` — expect exactly `rust/Cargo.toml` and `rust/Cargo.lock`.

## Open Questions

None.
