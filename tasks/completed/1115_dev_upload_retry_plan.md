# Dev Upload Retry Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1115

## Overview
In `.github/workflows/dev.yml`'s `stable-installer` job, the two `gh release upload dev ... --clobber` steps have no retry, so one transient GitHub API 500 (dev run 52838683297, job 163580598449) turned the Dev channel run red and left the `dev` release missing an installer asset — and its stable download URL 404ing — until the next dev build replaced everything. Both uploads are retried three times with a short pause between attempts, the way `install-dist.sh` already retries its download; the byte-compare step stays the gate.

## Current State
`.github/workflows/dev.yml`, job `stable-installer` (lines 395-476):

- "Replace the installers and the APK" (line 456-458): a single `gh release upload dev` of the six installer/APK files and their `.minisig`s with `--clobber`. The comment above it records that `--clobber` deletes the old asset before uploading, so the URL can 404 briefly and a failed upload leaves none.
- "Replace the latest-dev.json pointer" (line 462-468): generates `latest-dev.json` from the published `dev-<n>` release, then a single `gh release upload dev artifacts/latest-dev.json --clobber`.
- "Check what users download" (lines 469-476): downloads all seven assets from the stable `releases/download/dev/` URLs (`curl --retry 3`) and byte-compares them with `artifacts/`; this is what fails a bad upload.

The retry pattern already in the repo is `.github/scripts/install-dist.sh`: `for attempt in 1 2 3`, run the step, `sleep 5` between attempts, exit 1 after the last failure. Shell scripts are exercised by fixtures inside ci.yml's "Release signing" step (Linux only, gated on `needs.changes.outputs.code == 'true'`, which is true for any change outside `tasks/` and `AGENTS.md`), with stubbed `curl`/`gh` on `PATH` and a zero-delay env switch (`DEP_WATCH_DELAY_SECONDS=0`).

## Design
A small shared helper `.github/scripts/retry.sh` runs an arbitrary command up to three times, sleeping 5 seconds between attempts, and exits non-zero if the third attempt fails:

```sh
#!/usr/bin/env bash
# Runs a command up to three times, 5 seconds apart. The dev stable-installer uploads use it: one
# transient GitHub API error would otherwise leave a stable installer URL 404ing until the next
# dev build.
set -euo pipefail

delay="${RETRY_DELAY_SECONDS:-5}"
for attempt in 1 2 3; do
  if "$@"; then
    exit 0
  fi
  if [ "$attempt" -lt 3 ]; then
    sleep "$delay"
  fi
done
exit 1
```

- `RETRY_DELAY_SECONDS` defaults to 5 and is set to `0` only by the ci.yml fixture, matching `DEP_WATCH_DELAY_SECONDS`.
- The command's own stdout/stderr pass through unchanged, so the `gh` output stays in the job log.
- Both `dev.yml` steps call it as `.github/scripts/retry.sh gh release upload dev <files> --clobber --repo "$GITHUB_REPOSITORY"`; the pointer step keeps its `gh release view` generation line as is. `--clobber` makes a retry idempotent: after a partial upload, re-uploading the whole file set replaces everything.
- The other `gh` calls in the job (`release list`, `release view`, `release create`) are not wrapped: the issue scopes the change to the two upload steps, and those calls fail before anything is replaced, which the next dev run repairs.

## Implementation Steps
1. Add `.github/scripts/retry.sh` as above, executable (`chmod +x`), LF line endings.
2. `.github/workflows/dev.yml`: wrap both `gh release upload dev` invocations in `.github/scripts/retry.sh` (lines 458 and 468). Update the comment above "Replace the installers and the APK" (lines 454-455) to say the upload is retried and the byte-compare stays the gate; the pointer step's comment (lines 459-461) needs no change beyond what the wrapper implies.
3. `.github/workflows/ci.yml`: add a `retry.sh` fixture to the "Release signing" step, after the dependency-watch fixtures: a stub script in `$work` that fails the first N calls (N read from a counter file) and then succeeds, and a stub `sleep` in `$work` ahead of `PATH` that logs its argument; assert that `RETRY_DELAY_SECONDS=0 retry.sh <stub>` succeeds when the stub fails twice (third attempt wins), that it exits non-zero after three failed attempts with the counter showing exactly three calls, and that the wrapped command's arguments and output reach the log. Also run cases without `RETRY_DELAY_SECONDS`: a second-attempt success logs `5` once, and three failed attempts log `5` exactly twice (no sleep after the last attempt). Also assert that every `gh release upload` line in `dev.yml` goes through `retry.sh`.
4. `tasks/design/platforms.md` (~lines 88-89): note that the `stable-installer` uploads are retried.
5. `CONTRIBUTING.md` (lines 33-34): widen the "Release signing" parenthetical to also name the retry-script fixtures.
6. `tasks/fontaine_harness_plan.md`: add `retry.sh` to the `.github/scripts/` list in `### Workspace layout` (line 212), and widen the "Release signing" parenthetical in the `ci.yml` entry (line 214) to also name the retry-script fixtures.
7. `CHANGELOG.md`: add a `### Fixed` entry under `## [Unreleased]` in `#### Build and release` (in the section's alphabetical place, creating it if absent) for the dev stable-installer upload retry (#1115).

## Files to Modify
- `.github/scripts/retry.sh` (new)
- `.github/workflows/dev.yml`
- `.github/workflows/ci.yml`
- `tasks/design/platforms.md`
- `CONTRIBUTING.md`
- `tasks/fontaine_harness_plan.md`
- `CHANGELOG.md`

## Trade-offs
- **Shared helper vs inline loops.** Two copies of the same six-line loop in `dev.yml` would drift; a helper script is one place to fix for single-command retries and is testable with a stub command in the existing shell-fixture step.
- **Fixed 5-second pause, three attempts.** What the issue asks for. An API brownout longer than ~10 seconds can still fail the job and leave an asset missing until the next dev run, as before; a longer backoff would cost the runner time on every run that legitimately fails (bad credentials, wrong repo), which retrying cannot fix.
- **Retry on any failure, not only 500s.** `gh` exits 1 whatever the cause, and distinguishing the cause would need scraping its output; a permission failure only costs two extra attempts.

## Decisions
- `install-dist.sh` keeps its inline retry loop: it retries a `curl … | sh` pipeline that relies on `set -o pipefail` and interpolates `$version` into the URL, so `retry.sh` is the single place for single-command retries only.

## Documentation
`tasks/design/platforms.md` describes what the `stable-installer` job does and is updated; `CONTRIBUTING.md` and `tasks/fontaine_harness_plan.md` gain the new script and fixture in their CI descriptions; no user-facing page in `docs/` describes CI mechanics, so none changes.

## Testing Strategy
Shell-script fixture in `.github/workflows/ci.yml`'s "Release signing" step (Linux, runs on any PR that touches `.github/`). Without it, a regression in `retry.sh` would only show up on the next transient API error in a dev run. The workflow wiring itself (both `dev.yml` uploads call `retry.sh`) is checked by the same fixture's grep over `dev.yml`; a full end-to-end exercise of the retry against a real 500 needs the GitHub API and cannot be automated.

## Manual Verification
None. The fixture covers `retry.sh`'s behavior, and the next dev run after merge exercises the wrapped uploads against the real API; a failure there is visible in the job log, so it is not silent.

## Open Questions
None.
