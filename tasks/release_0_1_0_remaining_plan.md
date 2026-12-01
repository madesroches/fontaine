# 0.1.0 Release: Remaining Work Plan

**GitHub Issues**: https://github.com/madesroches/fontaine/issues/176, https://github.com/madesroches/fontaine/issues/109

## Overview

Both release blockers are open: #176 (install channels, tracking) and #109 (cut 0.1.0). The code
and docs for #176 shipped in #801; what remains is recording verification evidence, closing #176,
and cutting the release. This plan lists only that.

## Steps

1. **Run the update E2E on current `main`.**
   - `gh workflow run update-e2e.yml --ref main`, then `gh run watch`.
   - Expected: all four `update` legs (Linux x86_64, macOS aarch64, macOS x86_64, Windows x86_64)
     and all four `installer` legs pass.
   - Record the run URL in `tasks/176_install_channels_verification_plan.md` `## Results`.

2. **Hand checks, per OS/arch** (maintainer; needs interactive sessions). Record pass/fail in the
   same `## Results` section.
   - To get the previous dev build N: either install with the dev installer, then wait for the next
     `dev-<n>` to publish (the installer always installs the newest build and `dev-<n>` releases carry
     no installer; a new `dev-<n>` publishes only after a merge to `main` whose CI passes), or, when
     no new build is coming, unpack the previous `dev-<n>` archive into the install dir and write the
     receipt as the "Install the previous build from its archive" step of `update-e2e.yml` does.
   - Windows x86_64: with N installed, start `fontaine`, leave it running, wait for the
     background pass (or delete `update.stamp`). Confirm `fontaine.exe` is unchanged and
     `update-staged\` exists. Exit Fontaine; within ~5 s `fontaine --version` shows the new build,
     with no UAC prompt and no window.
     - Still to do: the maintainer observes the no-UAC/no-window part from the Windows desktop before
       tagging; the recorded result is PASS (partial) until then.
   - Linux x86_64: with N installed, trust the workspace,
     start `fontaine`, wait for the background pass (or delete `update.stamp`), exit, and confirm
     `fontaine --version` shows the new build.
   - Hold the release until the Linux x86_64 and Windows x86_64 hand checks pass; macOS is waived
     (see `## Decisions`).

3. **Close #176.** Once steps 1 and 2 are recorded, open and merge a branch + PR that records the
   results and moves `tasks/176_install_channels_verification_plan.md` to `tasks/completed/`. File a
   backlog issue carrying #176's "After the release" demand-led list (Homebrew tap, attestations, musl,
   Scoop, deb/rpm, AUR, Nix flake, container image, `cargo binstall`/crates.io; out of scope: MSI,
   winget, npm), then close #176 with a comment linking that PR, the E2E run and that issue.

4. **Cut 0.1.0 (#109).**
   - In `CHANGELOG.md`, rename `## [Unreleased]` to `## [0.1.0] - YYYY-MM-DD` and add a fresh empty
     `## [Unreleased]` above it (`CONTRIBUTING.md` Releasing steps 2–4).
   - Before tagging, confirm the newest `pg2` run on `main` is green (`gh run list --workflow pg2.yml`),
     as `CONTRIBUTING.md` Releasing step 1 requires.
   - Before tagging, tick the master plan's `## Remaining work` lines for #105 and #108 (closed
     not-planned) and #425 (closed), as `CONTRIBUTING.md` Releasing step 1 requires.
   - Follow `CONTRIBUTING.md` `## Releasing`: tag `v0.1.0` on `main` (maintainer only; the agent
     never pushes tags).
   - Approve the `release-signing` deployment, confirm `verify-draft` and `publish` succeed, then
     check the published release per #109's post-publish check (notes from the changelog, each
     target's archive + `.minisig`, installers work).
   - Close #109 once the post-publish check passes.
   - Tick the #109 tag line in the master plan, and move this plan to `tasks/completed/`.

## Decisions

2026-11-30: macOS (aarch64, x86_64) hand checks are waived for 0.1.0 — the maintainer has no Mac; the update E2E's macOS `update` and `installer` legs are the evidence, and the background pass on macOS is recorded as unverified by hand.

## Decisions already recorded

`pg2` on in every channel, no musl for 0.1.0 (glibc floor 2.34 documented), Linux arm64 unsupported,
no README corporate-network note, and the release-channel N → N+1 check deferred until a second
release exists. All are dated lines in `tasks/fontaine_harness_plan.md` `## Decisions`.
