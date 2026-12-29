# Release Checklist Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1072

## Overview

`CONTRIBUTING.md` `## Releasing` is eight numbered steps a maintainer reads while cutting a
release, with the one-time repository setup (the release App, the tag ruleset, the crates.io
trusted publisher, the minisign bootstraps) in the same flow. Turn the procedure into a checklist
that an agent asked to cut a release can run end to end, from scope through the merge and the
post-release checks, and keep the one-time setup apart from it.

Documentation only: no workflow, script or binary changes.

## Current State

- `CONTRIBUTING.md` `## Releasing`: the intro says cutting a release is the maintainer's job and
  that the maintainer starts one by merging the release PR (the 2026-12-20 (#913) decision that
  the merge is the gate). Steps 1-5 are preparation, the PR, the merge, the release chain and
  failure recovery; the signing keys, the ruleset, the release automation setup and the per-channel
  bootstrap and rotation follow under their own prose.
- `CONTRIBUTING.md` `### After the release` is a numbered update check (install the previous
  release, `fontaine update`, confirm the receipt `version`), written as if the reader were
  doing it; it is what a release's last check needs.
- `.github/workflows/release.yml` has no approval prompt on `sign`, `host`, `verify-draft` or
  `publish`; `release-signing` has no reviewers; `publish-crate` publishes `fontaine-sdk` to
  crates.io. Merging the release PR is the last human action before an immutable publish.
- `AGENTS.md`: a push of the work branch and the PR are the gate; the maintainer's review of the
  PR is what a branch waits on, and `tasks/fontaine_harness_plan.md` `### Build and release`
  records "maintainer cuts releases" and the merge-as-gate reason.

## Design

- `## Releasing` opens with a short statement of who cuts a release and what a requested release
  runs: the maintainer asks, and the agent given the request runs the checklist below end to end,
  the merge and the post-release checks included. Merging the release PR still starts the release
  and the release App still creates the tag; nothing tags by hand, and nothing a release produces
  is undone automatically.
- `### Cutting a release`: a `- [ ]` checklist, one action per item, in the order it runs —
  scope, the nightly `pg2` run, `release-prepare.sh`, the changelog review, the release PR and its
  required checks, the merge and the `Release` jobs, the published release's assets and crates.io
  entry, the next `main` push, the update check, and the failure path. Scope is taken from the
  request that asks for the release, asking the maintainer when it leaves scope open, so no item
  needs a decision the agent cannot make.
- `### What the steps do` keeps the explanation `release-prepare.sh`, the `plan` and
  `package-crate` checks, and the merge-and-publish chain used to carry inline, so the checklist
  itself stays one line per action.
- `### Failure recovery` keeps its four cases unchanged (transient failure, a fix before
  `publish`, a missing tag, and after `publish`).
- `### After the release` stays the manual update check and is written from its first line, since
  the first release is behind us.
- The one-time sections (signing environments, tag ruleset, release automation setup, bootstrap,
  rotation, revocation, the dev channel) stay in `CONTRIBUTING.md`, marked one-time where they
  were marked "by the maintainer", so the agent-run checklist never reads as an invitation to
  regenerate keys or re-apply a repository setting.
- The master plan `### Build and release` records the decision that supersedes the merge-as-gate
  reason: the gate is the maintainer's request that the release be cut.
- `CHANGELOG.md` `#### Build and release` gets one entry describing the checklist and that the
  agent runs it end to end.

## Files to Modify

- `CONTRIBUTING.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (`## Decisions`, `### Build and release`)

## Trade-offs

Adding a reviewer to `release-signing`, or an approval gate on `sign`/`publish`, was not done:
`release-signing` lost its reviewer in the 2026-12-20 (#913) decision precisely because the merge
was the gate, and the maintainer asked for an agent to be able to run a full release, so the
recorded gate moves to the request rather than to a new workflow step. Deleting the one-time
sections from `CONTRIBUTING.md` was not done either: they are the only record of how the
environments and the App are configured.

## Documentation

No page under `docs/` changes; the procedure is contributor-facing and lives in
`CONTRIBUTING.md`. No `docs/` page links to `## Releasing`, so no anchors move.

## Testing Strategy

Documentation only.

- Read the checklist against `.github/workflows/release.yml`, `.github/workflows/release-tag.yml`
  and `.github/scripts/release-prepare.sh` to confirm every command, job name and required check
  it names exists.
- `.github/scripts/docs-site.sh <dir>` checks the docs site (needs `mdbook` and `lychee`); no page
  it builds is touched by this plan.

## Manual Verification

A request to an agent that names a version is the end-to-end exercise of the checklist; it cannot
be run from a PR because it publishes for real. Until then, the checklist is checked by reading it
against the workflows above.
