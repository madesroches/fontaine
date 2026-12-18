# cargo-ndk glibc Fix Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1000

## Overview

Since #998, the Dev channel `build-android` job fails before building anything. The cargo-ndk
binary that `setup-android` installs needs glibc 2.39, but the job's `ubuntu-22.04` runner has glibc
2.35. This plan makes `setup-android` build cargo-ndk from source, which is how the dev and release
jobs installed it before #998. It also moves `android.yml` onto the runner image the dev and release
jobs use, so a pull request catches this kind of break before it reaches `main`.

## Current State

- `.github/actions/setup-android/action.yml` installs cargo-ndk with
  `taiki-e/install-action@fe3acb53… (v2.90.8)` and `tool: cargo-ndk@4.1.2`. That install-action
  version has no manifest entry for `cargo-ndk@4.1.2`, so it falls back to `cargo-binstall`. binstall
  downloads the upstream prebuilt `x86_64-unknown-linux-gnu` binary, which is linked against glibc
  2.39.
- `build-android` in `.github/workflows/dev.yml:201` and `.github/workflows/release.yml:260` runs on
  `ubuntu-22.04` (glibc 2.35). The step `fontaine-android/build-apk.sh` then fails with
  `` version `GLIBC_2.39' not found `` (run 50384500989).
- `.github/workflows/android.yml:19` runs on `ubuntu-latest` (24.04), where the prebuilt binary
  works. That is why #998's PR checks passed.
- Before #998, both `build-android` jobs ran `cargo install cargo-ndk --version 4.1.2 --locked`
  from `rust/`, building from source with the pinned toolchain.

## Design

`setup-android`'s "Install cargo-ndk" step becomes a bash step:

```yaml
- name: Install cargo-ndk
  shell: bash
  working-directory: rust
  run: cargo install cargo-ndk --version 4.1.2 --locked
```

- It keeps a single pin (the action's description still says so), and it runs in `rust/` so the
  `rust-toolchain.toml` toolchain installed by `setup-rust` builds it.
- The source build costs about a minute on every job using `setup-android`; the dev and release
  jobs run with `cache: "false"` and built from source every time before #998 too.
- `android.yml` `apk` moves to `runs-on: ubuntu-22.04`, the image `build-android` uses, and calls
  `setup-rust` with `cache: "false"`, as `build-android` does. A host-binary mismatch like this one
  then fails on the PR that introduces it. The cache must go: `rust-cache` keys on OS and arch, not
  runner image, so the `apk` entry saved from `ubuntu-latest` runs on `main` would restore
  24.04-built binaries onto 22.04. These include the glibc-2.39 cargo-ndk in `~/.cargo/bin` and the
  host build-script binaries in `rust/target`. An exact key hit never re-saves, so the stale entry
  would persist until the lockfile or toolchain changes. With no cache, `cargo install` always
  builds on the current runner and needs no `--force`.

## Implementation Steps

1. `.github/actions/setup-android/action.yml`: replace the `taiki-e/install-action` step with the
   `cargo install` step above.
2. `.github/workflows/android.yml`: `runs-on: ubuntu-22.04` and `setup-rust` `with: cache: "false"`,
   with a short comment saying both match the release and dev `build-android` job.
3. Add a `## Decisions` line to `tasks/fontaine_harness_plan.md` (append at the end of the `### Build and release` subsection of `## Decisions`): cargo-ndk
   is built from source, because install-action's binstall fallback fetches a binary needing a newer
   glibc than the `ubuntu-22.04` release runners have; `android.yml` runs on that same image.
4. `CHANGELOG.md`: a Fixed entry.

## Files to Modify

- `.github/actions/setup-android/action.yml`
- `.github/workflows/android.yml`
- `tasks/fontaine_harness_plan.md`
- `CHANGELOG.md`

## Trade-offs

- **Move `build-android` to `ubuntu-24.04`** instead: a smaller diff, but `dev.yml` and
  `release.yml` follow dist's `ubuntu-22.04` choice for every job. Leaving the image alone avoids
  splitting the release pipeline across images to suit one tool's download.
- **Keep install-action with `fallback: none`**: it would fail on every runner, because the
  pinned action version has no manifest entry for 4.1.2.
- **Bump install-action** to a version that knows cargo-ndk 4.1.2: install-action has no cargo-ndk
  manifest at all, so it would still fall back to cargo-binstall, which picks the
  `x86_64-unknown-linux-gnu` asset, and the glibc 2.39 requirement would remain.
- **Source build**: it costs about a minute on every job using `setup-android`, including
  `android.yml` on each PR. In exchange it works on any image.
- **Add the runner image to the `rust-cache` key in `setup-rust`** instead of dropping the `apk`
  cache: it keeps `android.yml` cached, but it changes the key for every `setup-rust` caller
  (`ci.yml`, `pg2.yml`) and invalidates all of their caches. Dropping the cache in `android.yml`
  touches only that job, whose cache entry no other job shares, because the key includes the job
  id. The cost is a slower `apk` job on each PR.

## Documentation

None; no `docs/` page describes the CI install method.

## Testing Strategy

The defect only shows in GitHub Actions, so there is no unit-test tier. The regression pin is
`android.yml` running on `ubuntu-22.04` with no dependency cache. Every PR now runs
`setup-android` and `build-apk.sh` on the image and cache setting the dev and release jobs use, so this exact failure
(a cargo-ndk binary that cannot load on the release runner) fails PR CI.
`.github/scripts/check-pinned-actions.sh` must stay green.

## Decisions

- AFK: `android.yml` `apk` runs `setup-rust` with `cache: "false"` (and cargo-ndk installs without `--force`) rather than adding the runner image to `setup-rust`'s rust-cache key, because the image-agnostic key would restore 24.04-built `~/.cargo/bin` and `rust/target` host binaries onto 22.04, and dropping the cache confines the change to the one job instead of invalidating every `setup-rust` caller's cache.

## Manual Verification

After merge, the next Dev channel run's `build-android` job passes its "Build the APK" step. The PR
cannot exercise `dev.yml` itself, since that workflow is triggered by `workflow_run` on `main`.
