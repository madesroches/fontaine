# Cut the 0.2.0 Release Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/902

## Overview

Cut 0.2.0 by following `CONTRIBUTING.md` `## Releasing`. An agent can do the repository work: the
release-commit PR, the checks before tagging, and the follow-up PR that bumps `main` to 0.3.0. It
stops before tagging. Tagging, approving the signing deployment, and publishing to crates.io
are left to the maintainer.

## Current State

- `rust/Cargo.toml:10`: `[workspace.package] version = "0.2.0"` (bumped by #806 after `v0.1.0`).
  `cargo-dist-version = "0.32.0"`. The targets are `x86_64-unknown-linux-gnu` and
  `x86_64-pc-windows-msvc` (macOS dropped in #821).
- `CHANGELOG.md:7`: `## [Unreleased]` holds everything since 0.1.0. The next released section is
  `## [0.1.0] - 2026-11-30` at line 268. The Unreleased section has two sets of `### Changed`,
  `### Added`, `### Removed` and `### Fixed` blocks, because a 0.1.0-era layout was merged in. For
  now `dist plan --tag v0.2.0` reports `announcement_changelog: null`, so `release.yml`'s plan job
  would reject the tag (`.github/workflows/release.yml:125-129`).
- `v0.1.0` has no GitHub release: all three `release.yml` runs for that tag failed before `sign`
  (`sign`, `host`, `verify-draft` and `publish` were skipped). So 0.2.0 is the first published
  GitHub release, with no installer or `latest.json` to update from. Per `CONTRIBUTING.md`
  §After the release, the first `fontaine update` check moves to 0.3.0, and the release PR body
  tells the maintainer so.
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
     empty `## [Unreleased]` above it. The release commit adds no changelog entry, so the `pr`
     skill's changelog phase is skipped and the new `## [Unreleased]` stays empty.
   - Review the Breaking entries the issue names (#844, #850, #851, #894) and the other
     Breaking entries in the section (#903, #863, #832, #846, the remote-control renames). Each
     one must say what a caller has to change. Rewrite an entry only where it leaves that unsaid.
   - `docs/embedding.md`: change `fontaine-sdk = "0.1"` to `fontaine-sdk = "0.2"`.
   - Verify with `dist plan` (see Testing) that the notes are non-null and that the archives still
     carry LICENSE, README and CHANGELOG.
   - The PR body includes the maintainer's remaining steps (tag, approve, publish, SDK publish),
     notes that the first `fontaine update` check moves to 0.3.0, and says the date in the heading should be corrected if the tag is cut on
     another day.
   - The PR body says `Refs #902`, not `Closes`: the maintainer closes #902 once the release is
     published and the bump PR is merged.
2. **Version-bump PR** (a second branch, `902-bump-version-0-3-0`, cut from `origin/main`, because squash merges
   would otherwise make it carry the release commits and conflict later):
   - `rust/Cargo.toml` `[workspace.package] version = "0.3.0"`, then run
     `cargo update --workspace` from `rust/`. As in #806, this adds no changelog entry.
   - Open it as a **draft** PR whose body names the release PR and the `v0.2.0` tag as merge
     prerequisites (not as a base dependency): merge it only after the release PR is merged and
     `v0.2.0` is tagged and released. dist requires the tag to match the workspace version, so merging it before the tag
     would block the release. Its body also says `Refs #902`, not `Closes`.

## Implementation Steps

1. Edit `CHANGELOG.md` (rename the section and add the new Unreleased heading).
2. Review the Breaking entries and add the missing "callers must..." wording, if any.
3. Edit `docs/embedding.md:31`.
4. Run the `dist plan` check from `rust/` and remove the temporary `rust/CHANGELOG.md` copy with a separate `rm -f` even if the check fails (the plan JSON lives outside the repo).
5. Commit, and open the release-commit PR (through the `pr` skill, skipping its changelog phase: the release commit adds no entry and the new `## [Unreleased]` stays empty), with `Refs #902` in the body, not `Closes`. Before invoking `pr`, commit the move of
   `tasks/902_release_0_2_0_plan.md` to `tasks/completed/` on the release branch (`pr` moves it only when every step is done, and step 6 is on a separate branch).
6. Create `902-bump-version-0-3-0` from `origin/main`. Bump the version, run
   `cargo update --workspace`, run `cargo check --workspace` there, commit and push, then open a draft PR that
   names the release PR and the `v0.2.0` tag as merge prerequisites and says `Refs #902`, not `Closes`.

Step 6 and the maintainer steps are tracked on #902, not by this plan.

## Files to Modify

- `CHANGELOG.md`
- `docs/embedding.md`
- `tasks/902_release_0_2_0_plan.md` (moved to `tasks/completed/` by an explicit commit on the release branch)
- `rust/Cargo.toml`, `rust/Cargo.lock` (bump PR only)

## Decisions

- 2026-12-08: The bump PR is opened as a draft, not deferred, so it exists even after the agent session ends and cannot merge before the tag.
- 2026-12-08: The release date in the heading is today, not a placeholder, because dist parses the heading and a placeholder would fail `announcement_changelog`.
- 2026-12-08: The duplicated Changed/Added/Removed/Fixed blocks inside Unreleased stay as they are, because `CONTRIBUTING.md` says released sections keep the layout they shipped with.

## Documentation

`docs/embedding.md` (SDK version requirement). The `CONTRIBUTING.md` procedure is unchanged.

## Testing Strategy

- From `rust/`: `plan_json=$(mktemp)`, then `cp ../CHANGELOG.md CHANGELOG.md && dist plan --tag v0.2.0 --output-format=json > "$plan_json"`,
  then `jq .announcement_changelog "$plan_json"` returns non-null text that starts with the 0.2.0
  section, and `jq '[.artifacts[]|select(.kind=="executable-zip")|.assets|map(.name)]' "$plan_json"`
  lists `LICENSE`, `README.md` and `CHANGELOG.md` for each archive. Then run `rm -f CHANGELOG.md` as a separate step, even if the check failed. This checks dist's own parsing of the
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
5. Mark the version-bump draft PR ready and merge it.
