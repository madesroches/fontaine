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
  run: cargo install cargo-ndk --version 4.1.2 --locked --force
```

- It keeps a single pin (the action's description still says so), and it runs in `rust/` so the
  `rust-toolchain.toml` toolchain installed by `setup-rust` builds it.
- `--force` makes the step always rebuild on the current runner. In `android.yml`, `setup-rust`
  restores `rust-cache`, which caches `~/.cargo/bin` and `.crates.toml`/`.crates2.json`, keyed on
  OS and arch, not runner image. The restored cache can hold the glibc-2.39 binstall binary saved
  from `ubuntu-latest` runs on `main`, and without `--force` cargo would report it "already
  installed". The cost is about a minute on every job using `setup-android`; the dev and release
  jobs run with `cache: "false"` and built from source every time before #998 too.
- `android.yml` `apk` moves to `runs-on: ubuntu-22.04`, the image `build-android` uses. A
  host-binary mismatch like this one then fails on the PR that introduces it.

## Implementation Steps

1. `.github/actions/setup-android/action.yml`: replace the `taiki-e/install-action` step with the
   `cargo install` step above. Update the `description` if it describes the install method.
2. `.github/workflows/android.yml`: `runs-on: ubuntu-22.04`, with a short comment saying it matches
   the release and dev `build-android` runner.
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
- **Source build**: it costs about a minute on the uncached dev and release jobs. In exchange it
  works on any image, and those jobs ran it this way until #998.

## Documentation

None; no `docs/` page describes the CI install method.

## Testing Strategy

The defect only shows in GitHub Actions, so there is no unit-test tier. The regression pin is
`android.yml` running on `ubuntu-22.04`. Every PR that touches the Android build now runs
`setup-android` and `build-apk.sh` on the image the dev and release jobs use, so this exact failure
(a cargo-ndk binary that cannot load on the release runner) fails PR CI. `--force` is what keeps a
cached `~/.cargo/bin` binary from masking a host mismatch.
`.github/scripts/check-pinned-actions.sh` must stay green. The new step uses no action, so that is
trivially true.

## Manual Verification

After merge, the next Dev channel run's `build-android` job passes its "Build the APK" step. The PR
cannot exercise `dev.yml` itself, since that workflow is triggered by `workflow_run` on `main`.
