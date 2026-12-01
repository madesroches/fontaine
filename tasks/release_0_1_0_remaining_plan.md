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
   - Not a CI gate: it needs two published dev builds and the network.

2. **Hand checks, per OS/arch** (maintainer; needs interactive sessions). Record pass/fail in the
   same `## Results` section.
   - Windows x86_64: install the previous dev build, start `fontaine`, leave it running, wait for the
     background pass (or delete `update.stamp`). Confirm `fontaine.exe` is unchanged and
     `update-staged\` exists. Exit Fontaine; within ~5 s `fontaine --version` shows the new build,
     with no UAC prompt and no window.
   - Linux x86_64, macOS aarch64, macOS x86_64: install the previous dev build, trust the workspace,
     start `fontaine`, wait for the background pass (or delete `update.stamp`), exit, and confirm
     `fontaine --version` shows the new build.

3. **Close #176.** Once steps 1 and 2 are recorded, close it with a comment linking the run and the
   results.

4. **Cut 0.1.0 (#109).**
   - Add the `CHANGELOG.md` 0.1.0 section.
   - Follow `CONTRIBUTING.md` `## Releasing`: tag `v0.1.0` on `main` (maintainer only; the agent
     never pushes tags).
   - Confirm `verify-draft` passes (signatures, `latest.json` pointer) before publishing the draft.

5. **After the release.** Run the release-channel install N → update N+1 checklist from
   `CONTRIBUTING.md` `## Releasing` once the release after the first is published. Add `aarch64`
   Linux, musl, Homebrew tap and attestations only on demand.

## Decisions already recorded

`pg2` on in every channel, no musl for 0.1.0 (glibc floor 2.34 documented), Linux arm64 unsupported,
no README corporate-network note, and the release-channel N → N+1 check deferred until a second
release exists. All are dated lines in `tasks/fontaine_harness_plan.md` `## Decisions`.

## Open Questions

- If one OS's hand check fails or cannot be run tonight: cut anyway and document that OS as
  "installer verified, self-update unverified", or hold the release? Maintainer's call.
