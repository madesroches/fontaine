# CI Workflow Dedup and Manifest Consistency Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/946

## Overview
The GitHub workflows copy whole pipeline stages, setup steps and tool pins between files, and the
copies have started to drift (the APK signing block, the disk cleanup, the Cargo env, the
cargo-ndk install). This plan moves each repeated piece into one place: a script under
`.github/scripts/` for shell logic (the repository's existing convention) and a local composite
action under `.github/actions/` for repeated setup steps. It reads the dist version from
`rust/Cargo.toml` instead of repeating it, brings AGENTS.md's "Essential Commands" (and the same list
in CONTRIBUTING.md and the master plan) in line with what `ci.yml` actually runs, and fixes the three
manifest inconsistencies the issue lists.

## Current State

### dev.yml / release.yml fork
- `.github/workflows/dev.yml` (`plan` :38-98, `build-local-artifacts` :100-161,
  `build-global-artifacts` :163-206, `build-android` :210-238, `sign` :243-331) follows
  `.github/workflows/release.yml` (`plan` :61-142, `build-local-artifacts` :145-222,
  `build-global-artifacts` :225-269, `build-android` :271-294, `sign` :299-376) step for step.
- The dist install retry loop is identical: `dev.yml:56-67`, `release.yml:93-106`, both with a
  hard-coded `v0.32.0` URL (`dev.yml:60`, `release.yml:99`).
- `build-android` is identical in both apart from the version env and the artifact name:
  toolchain install, `cargo install cargo-ndk --version 4.1.2 --locked` (from source, uncached),
  "Locate the NDK", `fontaine-android/build-apk.sh`.
- "Sign the APK for Android" (`dev.yml:291-309`, `release.yml:330-348`) is the same script
  operating on a different directory (`dev-installer/` vs `artifacts/`), and the comments around it
  already differ.
- The remaining stages differ for real reasons: dev builds the `workflow_run` head SHA and rewrites
  installers for a `dev-<n>` tag; release runs dist's `host` with a `--tag`, gates on a changelog
  section and on the tag being on `main`, and is dist-generated (adapted by hand,
  `allow-dirty = ["ci"]` in `rust/Cargo.toml`). Each workflow's `sign` job names a different
  environment (`dev-signing` / `release-signing`), and `contents: write` is granted per job.

### Tool pins
- cargo-ndk 4.1.2: `android.yml:41-44` (taiki-e/install-action, prebuilt), `dev.yml:226-227` and
  `release.yml:282-283` (`cargo install` from source).
- dist 0.32.0: `rust/Cargo.toml` `[workspace.metadata.dist] cargo-dist-version`, `dev.yml:60`,
  `release.yml:99`, `update-e2e.yml:84` (the receipt it writes by hand), the "Release signing" step
  fixtures in `ci.yml` (the `make_ps1_installer` and `make_installer` heredocs and the two
  `grep -q '"provider":{"source":"cargo-dist","version":"0.32.0"}'` checks) and CONTRIBUTING.md
  `## Releasing` step 4 (a copy of the install command).
- `rust/fontaine/src/update/receipt.rs:212` and `rust/fontaine/tests/update_cmd.rs:79` also contain
  `0.32.0`, as test receipt data; the reader never checks the provider version (only
  `provider.source`, `receipt.rs:341`), so these are not pins.

### Setup steps
- "Free disk space": parallel (`rm &` + `wait`) in `ci.yml` `check` (:68-75), serial in `ci.yml`
  `sdk-compat` (:820-823) and `pg2.yml` (:26-28).
- `CARGO_INCREMENTAL: 0` and `CARGO_PROFILE_DEV_DEBUG: 0`: workflow `env` in `ci.yml` and `pg2.yml`;
  `android.yml` sets only `CARGO_INCREMENTAL`.
- `rustup toolchain install` is a step in every Rust job.
- `Swatinem/rust-cache` runs in `ci.yml` `check` (Linux only, saved from `main`) and `android.yml`,
  not in `ci.yml` `sdk-compat` or `pg2.yml`.
- Windows Defender real-time scanning is turned off in `ci.yml` `check` only (the only Windows Rust
  job).

### AGENTS.md "Essential Commands"
- Lists `cargo test`; CI runs `cargo test --no-run`, `check-examples-fresh.sh`, `cargo nextest run`,
  `cargo test --doc` (`ci.yml:114-129`).
- Says "Later phases add steps (`--guardian none` eval run)", but `ci.yml:802-804` already runs it,
  on both OSes.
- Does not mention the `sdk-compat` job or `.github/scripts/check-pinned-actions.sh` (run by the
  `changes` job, `ci.yml:30-31`).
- CONTRIBUTING.md `## Build and test` (:14-30) and the master plan's workspace-layout `ci.yml` line
  (`tasks/fontaine_harness_plan.md:212-213`) carry the same `cargo test` drift.

### `check-pinned-actions.sh`
Scans only `.github/workflows/*.yml`; skips `./` (local) references. A composite action under
`.github/actions/` can itself `uses:` a third-party action, which the script would not see.

### Manifest
- The comment `# Pre-1.0 families are pinned exactly and upgraded deliberately.` (`rust/Cargo.toml`
  above `rig-core`) and the 2026-10-21 Decisions line ("exact pins for rig and every pre-1.0
  crate") disagree with six caret-ranged pre-1.0 workspace dependencies: `jiff = "0.2"`,
  `tokio-util = "0.7.20"`, `futures = "0.3.34"`, `base64 = "0.23"`, `prost = "0.14.4"`,
  `libc = "0.2.191"`. Five of them (all but `prost`) are dependencies of `fontaine-sdk`, which is
  published to crates.io; `prost` is only a dependency of the `fontaine` bin crate
  (`rust/fontaine/Cargo.toml:72`).
- `repository.workspace = true` is set only in `rust/fontaine/Cargo.toml` and
  `rust/fontaine-sdk/Cargo.toml`.
- No `[workspace.lints]`; `rust/fontaine-android/Cargo.toml` alone has
  `[lints.clippy] undocumented_unsafe_blocks = "deny"`. Other crates have `unsafe` blocks without a
  `// SAFETY:` comment (e.g. `fontaine-sdk/src/core/owner_only.rs` Windows module,
  `fontaine-sdk/tests/core_common/mod.rs:321,335`).

## Design

### New shared pieces

```
.github/
  actions/
    setup-rust/action.yml     composite: disk cleanup, Defender off, Cargo env, toolchain, cache
    setup-android/action.yml  composite: cargo-ndk (taiki-e, the one pin), ANDROID_NDK_HOME
  scripts/
    dist-version.sh           prints cargo-dist-version from rust/Cargo.toml
    install-dist.sh           installs that dist version, with the 3-attempt retry
    android-sign.sh           apksigner sign + verify of one APK in place, from env secrets
```

**Scripts vs composite actions.** Shell logic goes in `.github/scripts/` like `install-minisign.sh`
and `release-sign.sh`, so it can also be run locally (CONTRIBUTING's release step) and keeps
secrets in the calling step's `env`, where they are visible in review. Composite actions are used
only where the shared unit is a sequence of steps including other actions (`rust-cache`,
`taiki-e/install-action`).

**`dist-version.sh [Cargo.toml]`** — `sed -n 's/^cargo-dist-version = "\([^"]*\)"$/\1/p'` over the
optional manifest path, defaulting to `$(dirname "$0")/../../rust/Cargo.toml` (as
`rust/fontaine-android/version-code.sh` takes a path); fails (non-zero, message on stderr) unless exactly one
line matches and it looks like `X.Y.Z`. No `cargo metadata`: that would make every caller install
the pinned toolchain first (the release `plan` job has none).

**`install-dist.sh`** — `version="$("$(dirname "$0")/dist-version.sh")"`, then the existing loop
(3 attempts, `curl --proto '=https' --tlsv1.2 --retry 3 --retry-all-errors -LsSf
https://github.com/axodotdev/cargo-dist/releases/download/v$version/cargo-dist-installer.sh | sh`,
5 s sleep), `set -euo pipefail` so a curl failure is a failed attempt. Replaces the "Install dist"
step body in both `plan` jobs; the job's `rust` working directory is kept, so the call is
`../.github/scripts/install-dist.sh`.

**`android-sign.sh <apk>`** — the current "Sign the APK for Android" body, parameterised by path:
reads `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` from the
environment (error if the keystore or alias is empty), decodes the keystore to a `umask 077` temp
file removed by `trap`, picks the newest build-tools, signs to `<apk-stem>.signed.apk` beside it
with `--v4-signing-enabled false`, verifies, and moves it over `<apk>`. Each workflow's `sign` job
calls it with its own path and keeps the secret `env` mapping on the step, so the environment
boundary is unchanged.

**`setup-rust`** inputs (strings, as composite inputs are):
- `free-disk` (default `"false"`): on Linux, the parallel `sudo rm -rf … &` / `wait` over
  `/usr/share/dotnet /usr/local/lib/android /opt/ghc /opt/hostedtoolcache/CodeQL`.
- `cache` (default `"true"`): `Swatinem/rust-cache` (same SHA as today) with `workspaces: rust` and
  `save-if: ${{ github.ref == 'refs/heads/main' }}`.

Steps, in order: disk cleanup (if asked, Linux); Defender off (`runner.os == 'Windows'`, `pwsh`,
`Set-MpPreference -DisableRealtimeMonitoring $true`); append `CARGO_TERM_COLOR=always`,
`CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0` to `$GITHUB_ENV` (before the cache step, since
rust-cache keys on `CARGO_*` variables); `rustup toolchain install` with `working-directory: rust`;
rust-cache (if asked). Every `run` step names `shell: bash` (or `pwsh`), as composite steps
require, and the comment explaining the two Cargo env values moves here from `ci.yml`.

The `/usr/local/lib/android` removal is never asked for in an Android job (`free-disk` stays
`"false"` there), since it holds the SDK and NDK.

**`setup-android`** — `taiki-e/install-action` (same SHA as today) with `tool: cargo-ndk@4.1.2`,
then "Locate the NDK" writing `ANDROID_NDK_HOME` to `$GITHUB_ENV`. Expects `setup-rust` to have run.

### Workflow changes
- `.github/dependabot.yml`: the `github-actions` entry becomes `directories: ["/",
  "/.github/actions/*"]`, so pins inside composite actions stay in Dependabot's scan.
- `ci.yml` `check`: drop workflow-level `CARGO_INCREMENTAL` / `CARGO_PROFILE_DEV_DEBUG` (keep
  `CARGO_TERM_COLOR` only if other jobs need it; `setup-rust` sets it, so drop it too) and replace
  "Free disk space", "Disable Defender…", "Install the pinned toolchain" and "Cache dependencies"
  with one `uses: ./.github/actions/setup-rust` step (`if: needs.changes.outputs.code == 'true'`,
  `free-disk: "true"`, `cache: ${{ runner.os != 'Windows' }}`); the "Off on Windows" comment moves
  onto that input.
- `ci.yml` `sdk-compat`: same step with `free-disk: "true"` (gains the cache).
- `pg2.yml`: drop the `env` block; `setup-rust` with `free-disk: "true"` (gains the cache; scheduled
  runs are on `main`, so they save).
- `android.yml`: drop the `env` block; `setup-rust` (cache on) then `setup-android`, replacing the
  four setup steps. Add, after "Build the APK", a step "Sign a copy with the release signing script"
  that creates a disposable keystore with `keytool -genkeypair` (RSA 2048, random password in a
  shell variable, never echoed) and runs `android-sign.sh` on a copy of the debug APK, so the script
  the release and dev `sign` jobs depend on runs on every PR (apksigner replaces the debug
  signature).
- `dev.yml` / `release.yml`:
  - `plan`: "Install dist" → `run: ../.github/scripts/install-dist.sh` (keeps `shell: bash`).
  - `build-android`: toolchain + cargo-ndk + NDK steps → `setup-rust` (`cache: "false"`: no cache
    feeds a signed build) + `setup-android`.
  - `sign`: the "Sign the APK for Android" body → `.github/scripts/android-sign.sh
    dev-installer/fontaine-android.apk` / `.github/scripts/android-sign.sh
    artifacts/fontaine-android.apk`, `env` unchanged. Reconcile the two comments into the same
    wording, keeping dev's clause about the dev key letting builds update in place.
  - The header comments that describe the jobs are updated where they name the moved steps.
- `update-e2e.yml` `update`: add, as the job's first step, a sparse `actions/checkout` (same SHA, `persist-credentials:
  false`, `sparse-checkout: | rust/Cargo.toml .github/scripts`, `sparse-checkout-cone-mode: false`)
  and build the receipt with `--arg dist "$(.github/scripts/dist-version.sh)"` in place of the
  literal.
- `ci.yml` "Release signing": `dist_version="$("$scripts/dist-version.sh")"` near the top; the two
  heredoc fixtures write `@DIST_VERSION@` in place of `0.32.0` and are filtered through
  `sed "s/@DIST_VERSION@/$dist_version/"` (`make_installer` already pipes through `sed`; add the
  expression there and pipe `make_ps1_installer`'s heredoc the same way); the two provider-version
  `grep`s use `$dist_version`. The comments "The stock … text dist 0.32.0 writes" keep naming the dist version the text
  was captured from, as "captured from dist 0.32.0; re-capture on a dist upgrade" (the anchors in
  `windows-installer.sh` depend on the captured text). The step also gains three `dist-version.sh`
  fixture cases next to the existing `version-code.sh` fixture check: key present once prints it,
  key missing fails, key duplicated fails.
- `check-pinned-actions.sh`: with no argument it scans `.github/workflows/*.y{a,}ml` and
  `.github/actions/*/action.y{a,}ml`; with arguments, each is a directory scanned the same way as
  today (keeps the one-directory form for ad-hoc use). Header comment updated.

### Manifest
- **Caret ranges: narrow the comment, don't pin.** `prost` is pinned exactly as `"=0.14.6"` (the
  `Cargo.lock` version; it is not a `fontaine-sdk` dependency). Move `jiff`, `tokio-util`,
  `futures`, `base64` and `libc` into one block in `[workspace.dependencies]` under a comment saying
  these pre-1.0 crates stay caret-ranged because `fontaine-sdk` is published and an exact pin there
  forces one patch on every embedder (`Cargo.lock` still fixes the version Fontaine builds with),
  and that jiff moves to 1.x separately. Reword the rig-block comment to say which crates are pinned
  exactly (rig, `prost` and the remaining pre-1.0 crates). Record a Decisions line amending the 2026-10-21
  dependency-policy line. No `Cargo.lock` change.
- **`repository.workspace = true`** in `fontaine-tui`, `fontaine-remote`, `fontaine-android`,
  `fontaine-evals`, `fontaine-testkit`.
- **`[workspace.lints.clippy] undocumented_unsafe_blocks = "deny"`** in `rust/Cargo.toml`; every crate
  gets `[lints] workspace = true`, and `fontaine-android`'s own `[lints.clippy]` table is replaced by
  it (Cargo rejects both in one crate). Every `unsafe` block the lint then flags gets a
  `// SAFETY:` comment stating the invariant that makes it sound; Windows-only blocks are found with
  the AGENTS.md Windows clippy command. No other lints are added (each would be its own sweep).

### Documentation of commands
- AGENTS.md "Essential Commands": replace `cargo test` with `cargo test --no-run` /
  `../.github/scripts/check-examples-fresh.sh` / `cargo nextest run` / `cargo test --doc`; list the
  `--guardian none` eval as a current step on both OSes and drop "Later phases add steps"; add the
  Linux `sdk-compat` job (`FONTAINE_SDK_COMPAT=required cargo test -p fontaine --test
  claude_sdk_compat`, after `npm ci` in `fontaine/tests/sdk_compat/ts` and the hashed `pip install`
  in `fontaine/tests/sdk_compat/py`); add `.github/scripts/check-pinned-actions.sh` (from the repo
  root). Note that the shared CI setup lives in `.github/actions/`.
- CONTRIBUTING.md `## Build and test`: same command list fix; mention `cargo-nextest`. `## Releasing`
  step 4: install dist with `.github/scripts/install-dist.sh` (from the repo root) instead of the
  copied URL. The "Every action … is pinned" paragraph says composite actions under
  `.github/actions/` are checked too, and that Dependabot raises security updates for workflow and
  composite-action pins (version updates are off: `open-pull-requests-limit: 0`).
- Master plan workspace layout: the `ci.yml` line says `cargo nextest run` where it says
  `cargo test`; the `.github/scripts/` list gains `dist-version.sh`, `install-dist.sh`,
  `android-sign.sh`; add `.github/actions/` (`setup-rust`, `setup-android`); the `dependabot.yml` layout line
  (`tasks/fontaine_harness_plan.md:211`, "weekly grouped `github-actions` and `cargo` updates") is
  updated to say the `github-actions` entry also scans `.github/actions/*`.
- `tasks/design/testing.md:117-118` says "under CI's workspace `cargo test`": same command-list fix
  (CI runs `cargo test --no-run`, `cargo nextest run`, `cargo test --doc`).

## Implementation Steps
1. Scripts: add `.github/scripts/dist-version.sh`, `install-dist.sh`, `android-sign.sh`
   (executable, `#!/usr/bin/env bash`, `set -euo pipefail`, LF). Extend
   `check-pinned-actions.sh`.
2. Composite actions: add `.github/actions/setup-rust/action.yml` and
   `.github/actions/setup-android/action.yml`.
3. Rewire `ci.yml`, `pg2.yml`, `android.yml` (including the new signing-script step),
   `dev.yml`, `release.yml`, `update-e2e.yml` as in Design; change `.github/dependabot.yml`'s
   `github-actions` entry to `directories: ["/", "/.github/actions/*"]`.
4. `rust/Cargo.toml`: dependency block and comments, `[workspace.lints]`; each crate's
   `Cargo.toml`: `repository.workspace = true`, `[lints] workspace = true`.
5. Add `// SAFETY:` comments until `cargo clippy --all-targets -- -D warnings` and the Windows
   cross clippy are clean.
6. AGENTS.md, CONTRIBUTING.md, master plan workspace layout; Decisions lines at the end of
   `### Build and release` in the master plan (see `## Decisions` below for what they record).
7. `CHANGELOG.md` `[Unreleased]` `### Changed`: one entry ending `(#946)`.

## Files to Modify
- New: `.github/actions/setup-rust/action.yml`, `.github/actions/setup-android/action.yml`,
  `.github/scripts/dist-version.sh`, `.github/scripts/install-dist.sh`,
  `.github/scripts/android-sign.sh`
- `.github/scripts/check-pinned-actions.sh`, `.github/dependabot.yml`
- `.github/workflows/ci.yml`, `pg2.yml`, `android.yml`, `dev.yml`, `release.yml`, `update-e2e.yml`
- `rust/Cargo.toml`, `rust/*/Cargo.toml` (all seven crates)
- Rust sources with unflagged `unsafe` blocks (e.g. `rust/fontaine-sdk/src/core/owner_only.rs`,
  `rust/fontaine-sdk/tests/core_common/mod.rs`; the exact set is whatever clippy reports)
- `AGENTS.md`, `CONTRIBUTING.md`, `tasks/fontaine_harness_plan.md`, `tasks/design/testing.md`, `CHANGELOG.md`

## Trade-offs
- **Reusable `workflow_call` pipeline with a channel input** (the issue's other option, sized L):
  rejected. The two pipelines differ in trigger, checked-out ref, tag/version derivation, the
  installer handling, the hosting steps and the signing environment; a shared workflow would need
  a branch on the channel in most jobs, and `release.yml` must stay recognisably dist's generated
  file to be re-adaptable on a dist upgrade. Sharing the identical leaves (dist install, Android
  build setup, APK signing) removes the duplication that has drifted without that coupling.
- **Exact-pinning the five caret crates**: rejected for now; it would force exact versions of
  `libc`, `futures`, `base64`, `tokio-util` and `jiff` on every `fontaine-sdk` embedder.
- **An empty or broad `[workspace.lints]`**: an empty table adds nothing; a broader set (e.g.
  `unsafe_op_in_unsafe_fn`, pedantic groups) is a separate sweep. Lifting Android's one lint to the
  workspace is the smallest change that makes the lint config uniform.

## Decisions
- Cache in `sdk-compat` and `pg2.yml` is accepted at the cost of more Actions cache space (two more
  `main`-saved entries, each in the GB range, within the repository's 10 GB LRU budget); the
  `android.yml` cache key changes once because `CARGO_PROFILE_DEV_DEBUG=0` is now set there.
- No cache in the release and dev `build-android` jobs: a signed artifact is never built from a
  restored cache.
- The Rust test receipts (`receipt.rs`, `update_cmd.rs`) stay literal: the issue does not list them
  and the reader never checks the provider version.

## Documentation
- AGENTS.md, CONTRIBUTING.md and the master plan as above. No `docs/` page describes CI.
- `CHANGELOG.md` entry.

## Testing Strategy
No Rust behavior changes apart from comments, so the checks are CI's own:
- Locally: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, the Windows cross
  clippy (`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D
  warnings`), `cargo check --locked` (proves `Cargo.lock` is untouched), `cargo deny check`;
  every edited workflow and action parses as YAML (a `python3 -c 'import yaml…'` load, plus
  `actionlint` if installed); `bash -n` on the new scripts; `.github/scripts/check-pinned-actions.sh`
  passes, and fails on a temporary copy of an action with an unpinned `uses:` (run against a scratch
  directory, then removed); `.github/scripts/dist-version.sh` prints `0.32.0`.
- On the PR: `ci.yml` (`check` on both OSes, `sdk-compat`) exercises `setup-rust` with and without
  the cache, the fixture substitution in "Release signing" and its `dist-version.sh` cases (key
  present once prints it; key missing and key duplicated fail); `release.yml`'s `plan` job (runs on
  every PR) exercises `install-dist.sh` and `dist-version.sh` end to end; `android.yml` exercises
  `setup-rust`, `setup-android` and `android-sign.sh` with a disposable keystore.

## Manual Verification
These workflows do not run on a PR, so they are checked by hand after the PR is open or merged:
1. `gh workflow run pg2.yml --ref <branch>` and `gh workflow run update-e2e.yml --ref <branch>`
   (both have `workflow_dispatch`): green, and the `pg2` log shows the cache step and disk cleanup.
   Not automated because both need the scheduled-run environment (pg2 model download, published
   dev builds).
2. After merge, the next "Dev channel" run (`workflow_run` on `main` only): `build-android` uses
   the composites and `sign` signs the APK through `android-sign.sh`; `stable-installer` passes its
   APK verification. Only reachable from `main`.
3. The next release tag exercises `release.yml`'s `build-android` and `sign`, which share every new
   piece with the dev run above.

## Open Questions
- Should `fontaine-sdk`'s pre-1.0 dependencies `jiff`, `tokio-util`, `futures`, `base64` and `libc` be exact-pinned per the 2026-10-21 policy, or the policy narrowed so they stay caret, and on what basis? The code cannot settle it: the issue allows either, and the manifest already exact-pins ~20 other sdk pre-1.0 deps, so the "sdk is published" rationale is contradicted by the same manifest. Until answered, the Manifest section keeps them caret.
