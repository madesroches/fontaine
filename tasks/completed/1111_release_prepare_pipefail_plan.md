# Release Prepare Pipefail Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1111

## Overview

`release-prepare.sh` fails on a real-sized changelog: under `set -o pipefail`, the
`printf … | grep -q '[^[:space:]]'` emptiness check lets `grep` exit at the first match, `printf`
takes SIGPIPE (141), and the script reports `## [Unreleased]` as empty. Cutting 0.3.0 hit it on a
42 KB section. The same pattern one line up (`git tag … | head -n 1`) is latent.

## Design

- **Emptiness check** (`.github/scripts/release-prepare.sh`): test the body directly with bash
  parameter expansion, `[ -z "${unreleased_body//[[:space:]]/}" ]`, so nothing pipes into an
  early-exiting reader and no SIGPIPE is possible.
- **Latest tag** (same script): read it with `sed -n '1p'`, which drains its input, instead of
  `head -n 1`. Same output; nothing can SIGPIPE once the tag list outgrows the pipe buffer.
- **Regression case** (`.github/workflows/ci.yml`, `ok: release prepare`): a `## [Unreleased]`
  body of 2000 padded entries (well over a 64 KiB pipe buffer) must prepare 0.3.0 with every
  entry kept. The existing cases stay as they are, including the empty-section rejection, which
  is rechecked against the new form.

No user-facing change, so no `CHANGELOG.md` entry; the script has not shipped in a release yet.

## Tests

- `tasks`: the `release-prepare.sh` block in `ci.yml` runs on every PR; the new case fails 5/5
  against the pre-fix script on a fixture and passes against the fixed one, and the fixed script
  still rejects an empty `## [Unreleased]` section.
- The 0.3.0 release run of `release-prepare.sh 0.3.0` (#1044) is the end-to-end check on the real
  changelog.
