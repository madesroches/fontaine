# Cut the 0.2.0 Release Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/902

## Overview

Cut 0.2.0 by following `CONTRIBUTING.md` `## Releasing`. An agent can do the repository work: the
release-commit PR, the checks before tagging, and the follow-up PR that bumps `main` to 0.3.0. It
stops before tagging. Tagging, approving the signing deployment, publishing to crates.io and the
first `fontaine update` check from 0.1.0 are left to the maintainer.

## Current State

- `rust/Cargo.toml:10`: `[workspace.package] version = "0.2.0"` (bumped by #806 after `v0.1.0`).
  `cargo-dist-version = "0.32.0"`. The targets are `x86_64-unknown-linux-gnu` and
  `x86_64-pc-windows-msvc` (macOS dropped in #821).
- `CHANGELOG.md:7`: `## [Unreleased]` holds everything since 0.1.0. The next released section is
  `## [0.1.0] - 2026-11-30` at line 268. The Unreleased section has two sets of `### Changed`,
  `### Added`, `### Removed` and `### Fixed` blocks, because a 0.1.0-era layout was merged in. For
  now `dist plan --tag v0.2.0` reports `announcement_changelog: null`, so `release.yml`'s plan job
  would reject the tag (`.github/workflows/release.yml:125-129`).
- The archives (from `dist plan`) carry `CHANGELOG.md`, `LICENSE`, `README.md` and the binary on
  both targets.
- `gh run list --workflow pg2.yml --branch main`: the latest three nightly runs are green (the most
  recent is 2026-12-08).
- `docs/embedding.md:31` tells embedders to use `fontaine-sdk = "0.1"`. After 0.2.0 is published,
  that requirement no longer gets the current SDK, because cargo treats a 0.x minor change as
  breaking.
- Precedent: #805 (release commit for 0.1.0: the changelog rename and the plan bookkeeping) and
  #806 (version bump to the next minor plus `Cargo.lock` refresh, with no changelog entry).
- No `release-blocker` issues are open, and the master plan has no 0.2.0-specific
  `## Remaining work` line.

## Design

Two branches and two PRs, matching the two PRs the issue names. Their merge order matters.

1. **Release-commit PR** (this branch, `902-cut-the-0-2-0-release`):
   - `CHANGELOG.md`: rename `## [Unreleased]` to `## [0.2.0] - 2026-12-08`, and insert a fresh,
     empty `## [Unreleased]` above it.
   - Review the Breaking entries the issue names (#844, #850, #851, #894) and the other
     Breaking entries in the section (#903, #863, #832, #846, the remote-control renames). Each
     one must say what a caller has to change. Rewrite an entry only where it leaves that unsaid.
   - `docs/embedding.md`: change `fontaine-sdk = "0.1"` to `fontaine-sdk = "0.2"`.
   - Verify with `dist plan` (see Testing) that the notes are non-null and that the archives still
     carry LICENSE, README and CHANGELOG.
   - The PR body includes the maintainer's remaining steps (tag, approve, publish, SDK publish,
     update check) and says the date in the heading should be corrected if the tag is cut on
     another day.
2. **Version-bump PR** (a second branch, `902-bump-version-0-3-0`, cut from this branch's tip):
   - `rust/Cargo.toml` `[workspace.package] version = "0.3.0"`, then run
     `cargo update --workspace` from `rust/`. As in #806, this adds no changelog entry.
   - Open it as a **draft** PR whose body says to merge it only after `v0.2.0` is tagged and
     released. dist requires the tag to match the workspace version, so merging it before the tag
     would block the release.

## Implementation Steps

1. Edit `CHANGELOG.md` (rename the section and add the new Unreleased heading).
2. Review the Breaking entries and add the missing "callers must..." wording, if any.
3. Edit `docs/embedding.md:31`.
4. Run the `dist plan` check from `rust/` and remove the temporary `rust/CHANGELOG.md` copy.
5. Commit, and open the release-commit PR (through the `pr` skill).
6. Create `902-bump-version-0-3-0` from the release branch. Bump the version, run
   `cargo update --workspace`, run `cargo check` there, commit and push, then open a draft PR that
   names the release PR as its base dependency.

## Files to Modify

- `CHANGELOG.md`
- `docs/embedding.md`
- `rust/Cargo.toml`, `rust/Cargo.lock` (bump PR only)

## Trade-offs

- **Bump PR as a draft, not deferred.** The issue asks for the bump. If it waited until after the
  tag, an agent session that has already ended could never open it. A draft PR keeps it ready
  without risking a merge before the tag.
- **The release date is today**, not a placeholder. dist parses the heading, and a placeholder
  would fail `announcement_changelog`. If the tag lands on another day, fixing the date is a
  one-line change.
- **The duplicated Changed/Added/Removed/Fixed blocks inside Unreleased stay as they are.**
  `CONTRIBUTING.md` says released sections keep the layout they shipped with. Merging the blocks
  would be a large rewrite of reviewed text, out of scope for the release commit.

## Decisions

## Documentation

`docs/embedding.md` (SDK version requirement). The `CONTRIBUTING.md` procedure is unchanged.

## Testing Strategy

- From `rust/`: `cp ../CHANGELOG.md CHANGELOG.md && dist plan --tag v0.2.0 --output-format=json | jq .announcement_changelog`
  returns non-null text that starts with the 0.2.0 section. The archive assets list `LICENSE`,
  `README.md` and `CHANGELOG.md`. Then `rm CHANGELOG.md`. This checks dist's own parsing of the
  heading, which no unit test reaches.
- The `docs/embedding.md` change is covered by the docs-site check (`.github/scripts/docs-site.sh`)
  in CI.
- Bump PR: `cargo check --workspace` builds at 0.3.0. CI's `release.yml` `plan` job runs `dist plan`
  on the PR.

## Manual Verification

These are maintainer-only steps (from the issue). They need signing credentials, a tag push and
live installs, none of which an agent or CI may do:

1. Merge the release-commit PR, tag `v0.2.0` on the merge commit on `main`, and push the tag.
2. Approve the `release-signing` deployment. `sign`, `host`, `verify-draft` and `publish` should
   succeed. On any failure, delete the draft and the tag before retrying.
3. Check the published release: the notes come from the changelog section, every target has an
   archive plus its `.minisig`, and `latest.json` names `v0.2.0`. The installers work.
4. `git checkout v0.2.0`, then from `rust/` run `cargo publish -p fontaine-sdk --dry-run` followed
   by `cargo publish -p fontaine-sdk`.
5. On Linux x86_64 and Windows x86_64: install 0.1.0 with its installer, run `fontaine update`, and
   confirm that the receipt's `version` and `fontaine --version` both show `0.2.0`.
6. Mark the version-bump draft PR ready and merge it.
