# Bump Main to the Next Version After a Release Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1116

## Overview

Once a release ships, `main` should carry the *next* version, so a checkout of `main` and every dev
build of it read as what they are going to become. Today `main` keeps the released version until the
next release PR: 0.3.0 shipped on 2026-12-30 and `main` still said `0.3.0` until #1117 bumped it by
hand. This adds `.github/scripts/release-bump.sh` and `.github/workflows/release-bump.yml`: when the
`Release` workflow finishes successfully for a published `vX.Y.Z`, a job bumps `main` to `X.(Y+1).0`
and lands it as a pull request that auto-merges once the required checks pass.

## Current State

- `.github/scripts/release-prepare.sh` is the only code that writes `[workspace.package] version`: it
  sets X.Y.Z, runs `(cd rust && cargo update --workspace)` only when the value changes (lines 50-53),
  renames `## [Unreleased]` to `## [X.Y.Z] - date`, and rewrites the `fontaine-sdk = "X.Y"` requirement
  in `docs/embedding.md`.
- `.github/scripts/release-version.sh` is the release rule: a checkout is a release when `CHANGELOG.md`
  has `## [X.Y.Z] - YYYY-MM-DD` for the workspace version X.Y.Z; `--base-root` also requires the base
  not to be a release of the same version.
- `.github/workflows/release-tag.yml` runs on every push to `main`: `detect` calls `release-version.sh
  --base-root <before>` and only a push that introduces a release gets tagged; the `tag` job creates
  `vX.Y.Z` with the release App's token from the `release-tagging` environment (deployment rule: branch
  `main`).
- `.github/workflows/release.yml` (dist-generated, hand-adapted) runs `plan`, the builds, `sign`,
  `host`, `verify-draft`, `publish`, `publish-crate` and `announce` on a tag push, and `plan` (release-PR
  detection) plus `package-crate` on a pull request.
- `main`'s protection (queried on the repository on 2026-12-30): required checks `ubuntu-latest`,
  `windows-latest`, `apk`, `plan`, `package-crate`; a pull request is required (0 approving reviews);
  signed commits are required; `enforce_admins` is false; auto-merge and squash merges are enabled.
  `required_status_checks.strict` is false live, while the one-time setup payload in
  `CONTRIBUTING.md`'s `**Release automation setup**` sets `"strict": true` for the same check list
  (`tasks/completed/913_single_pr_release_plan.md` records the same setting). A bot cannot push to
  `main` directly, and a squash merge into `main` is signed by GitHub.
- A pull request opened with `GITHUB_TOKEN` starts no `pull_request` workflows, so its required checks
  would never report; a GitHub App installation token does start them.
- A `workflow_run`-triggered workflow runs on the default branch with `github.ref` =
  `refs/heads/main` — `dev.yml`'s `sign` job reaches the `dev-signing` environment (branch `main` only)
  that way, and `release-tagging` has the same rule. For a tag push, `workflow_run.head_branch` is the
  tag name (`v0.3.0` on run 52838733480) and `workflow_run.event` is `push`; pull-request runs of the
  same workflow also conclude `success`, so the event filter is what separates the two.
- `dev.yml`'s `plan` reads `fontaine`'s package version for `<base>-dev.<run>+<sha>`, and the Android
  dev name follows the same base. `fontaine update` compares `dev.<n>` build numbers only
  (`rust/fontaine/src/update/release_index.rs`, `Build::Dev`), never the version base.
- `docs/terminal.md:237` quotes the crate version in the welcome-screen example
  (`` | `Fontaine 0.4.0. ...` ``); no test pins it.

## Design

### Bump rule

`next(X.Y.Z) = X.(Y+1).0` — the minor bump with the patch zeroed, matching what #1117 did by hand
(0.3.0 → 0.4.0). The bump applies only when `main`'s `[workspace.package] version` is exactly the
released version, so a re-run of the release workflow, or a maintainer who already moved `main` ahead,
leaves the tree alone.

### `.github/scripts/release-bump.sh X.Y.Z` (new)

Run from the repo root. It reads with `sed` like `release-version.sh` and dispatches through exit
codes the same way: `0` bumped (prints the new version), `1` nothing to do, `2` usage or manifest
error.

1. Validate `X.Y.Z`; exit 2 otherwise.
2. Read `[workspace.package] version` from `rust/Cargo.toml` with `release-version.sh`'s sed; exit 2
   when it is missing, duplicated or not of the form `M.m.p`.
3. If it differs from the released `X.Y.Z`, exit 1 with nothing on stdout (a note on stderr).
4. Before any edit, require exactly one `| \`Fontaine [0-9]*\.[0-9]*\.[0-9]*\.` row in
   `docs/terminal.md`; exit 2 otherwise, so a failure leaves the tree untouched (the
   `release-prepare.sh` pattern).
5. Compute `next = X.(Y+1).0`; rewrite the manifest version line; run `(cd rust && cargo update
   --workspace)`; rewrite the version in the `docs/terminal.md` row.
6. Self-check: `release-version.sh --repo-root .` must exit 1 on the edited tree (no dated section for
   `next`), so the bump can never read as a release; exit 2 if it does not.
7. Print `next` and exit 0.

`CHANGELOG.md` and `docs/embedding.md` are not touched (see Decisions).

### `.github/workflows/release-bump.yml` (new)

```yaml
name: Release bump
on:
  workflow_run:
    workflows: [Release]
    types: [completed]
jobs:
  bump:
    if: >-
      github.event.workflow_run.event == 'push' &&
      github.event.workflow_run.conclusion == 'success' &&
      startsWith(github.event.workflow_run.head_branch, 'v')
    runs-on: ubuntu-22.04
    environment: release-tagging      # branch main only; a workflow_run ref is main
    permissions:
      contents: read
```

Steps:

1. `actions/create-github-app-token` with `RELEASE_APP_ID` / `RELEASE_APP_PRIVATE_KEY` from
   `release-tagging` (the pinned action `release-tag.yml` already uses). Every `gh` step below and
   the commit/push step set `env: GH_TOKEN: ${{ steps.app.outputs.token }}`, as `release-tag.yml`
   does; `GITHUB_TOKEN` is never used.
2. `actions/checkout` of `main` with that token.
3. Set `released="${head_branch#v}"`; when `head_branch` does not match
   `^v[0-9]+\.[0-9]+\.[0-9]+$`, exit 0 (skip) with a notice. Then require a published, final release:
   `gh release view "v$released" --json isDraft,isPrerelease`; exit 0 (skip) when either is true.
4. `rc=0; next=$(.github/scripts/release-bump.sh "$released") || rc=$?` — `0` continues, `1` exits 0
   (nothing to do), anything else fails the job.
5. Skip when a PR for the branch already exists: a non-empty `gh pr list --head
   "bump-$released-to-$next"` exits 0. It runs before the push, so a re-run while the bump PR is open
   never pushes to the existing branch.
6. `git checkout -b "bump-$released-to-$next"`, commit `Bump the main workspace version to $next after
   the $released release` (body names the release run; no AI attribution) with the identity set inline
   — `git -c user.name=fontaine-release-bot -c
   user.email=fontaine-release-bot@users.noreply.github.com commit`, as `ci.yml`'s `gitci` does, since
   `actions/checkout` configures no `user.name`/`user.email` — then push the branch with the App token.
   The branch commits are unsigned, which is fine: the branch is unprotected and the squash merge into
   `main` is signed by GitHub.
7. `gh pr create --base main` with that subject as the title.
8. `gh pr merge --auto --squash <branch>` — the required checks run on the PR because the App token
   opened it, and the merge happens when they pass and the PR is up to date: with `strict` protection,
   a push to `main` during the checks leaves the bump PR out of date and the auto-merge idle, and step
   5's guard makes a re-run exit 0, so recovery is `gh pr update-branch <branch>` (documented in
   `CONTRIBUTING.md`'s `### Failure recovery`). If the App is refused auto-merge, the job fails
   visibly with the PR open.

`release-prepare.sh` needs no change: on the normal path the manifest already reads the released
version, so its existing `if [ "$current" != "$version" ]` skips the manifest edit and the lockfile
update.

```
release PR merged ─► Release tag: vX.Y.Z on the merge commit (manifest X.Y.Z)
                  ─► Release: build, sign, publish, publish-crate (conclusion success)
                  ─► Release bump: release-bump.sh X.Y.Z ─► PR bump-X.Y.Z-to-X.(Y+1).0
                  ─► required checks green ─► auto-merge (squash) ─► main reads X.(Y+1).0
                  ─► Release tag's detect on that push: no dated X.(Y+1).0 section ─► no tag
```

## Implementation Steps

1. Add `.github/scripts/release-bump.sh` per Design: executable, `set -euo pipefail`, a header comment
   stating the contract and the exit codes in the style of `release-prepare.sh`.
2. Add `.github/workflows/release-bump.yml` per Design, reusing the pinned action SHAs from
   `release-tag.yml` so `.github/scripts/check-pinned-actions.sh` stays green, and a header comment in
   the style of the other hand-written workflows. The commit sets its identity inline.
3. Add `release-bump.sh` cases to the `Release signing` step of `.github/workflows/ci.yml` (Linux only,
   in the `check` job), beside the `release-prepare.sh` cases and reusing `mk_tree`, the stubbed `cargo`
   and `rv`/`rv_code`. In the same step, assert that the real `docs/terminal.md` holds exactly one row
   matching `^\| \`Fontaine [0-9]+\.[0-9]+\.[0-9]+\.` (not tied to the manifest version). Build each
   fixture with a `mk_tree` plus a `docs/terminal.md` carrying the
   `| \`Fontaine X.Y.Z. ...\`` row and a `docs/embedding.md`:
   - 0.3.0 released on a 0.3.0 tree: prints `0.4.0`; the manifest's workspace version becomes `0.4.0`
     and the dependency `version = "7.7.7"` line is untouched; `cargo.log` is `update --workspace`; the
     `docs/terminal.md` row reads `Fontaine 0.4.0.`; `rv_code --repo-root <dir>` is 1;
     `docs/embedding.md` and `CHANGELOG.md` are unchanged.
   - Rollover: 1.9.9 → 1.10.0 and 0.0.0 → 0.1.0.
   - A tree already at 0.4.0 with 0.3.0 released: exit 1, empty stdout, no cargo call, no edits.
   - `0.3` and `v0.3.0` as the argument: exit 2, no edits.
   - A missing `docs/terminal.md` row, and two of them: exit 2, no cargo call, no edits.
   - A manifest with no `[workspace.package]` version and with two: exit 2.
4. Update `CONTRIBUTING.md`: `### What the steps do` (the bump after the release), `### Cutting a
   release` (one checklist item: the bump PR merged), `**Release automation setup**` (the App gains
   `Pull requests: read/write`), the environments table (`release-tagging` is also named by
   `release-bump.yml`), the sentence under that table (`release-tag.yml`'s `tag` job and
   `release-bump.yml`'s `bump` job name `release-tagging`), the `## Build and test` parenthetical
   (lines 33-34) widened to also name the release-bump fixtures, and a `### Failure recovery` bullet:
   when `main` moves during the bump PR's checks with `strict` protection enabled (the one-time setup
   payload), the PR goes out of date and auto-merge goes idle, so run `gh pr update-branch <branch>` (or
   "Update branch" on the PR) and auto-merge re-fires; re-running the bump workflow does not help, it
   exits 0 while the PR is open.
5. Update `tasks/design/platforms.md` `## Releases` with one sentence on the bump, and in
   `tasks/fontaine_harness_plan.md`: add `.github/workflows/release-bump.yml` beside the other
   workflows and `release-bump.sh` to the `.github/scripts/` list in `### Workspace layout`, widen the
   "Release signing" parenthetical in the `ci.yml` entry (line 214) to also name the release-bump
   fixtures, and append one dated line at the end of `### Build and release` (after the 2026-12-30
   (#1117) line) recording the automated bump and superseding that line's hand bump.
6. Add one bullet to `CHANGELOG.md` under `## [Unreleased]` → `### Fixed` → `#### Build and release`.

## Files to Modify

- `.github/scripts/release-bump.sh` (new)
- `.github/workflows/release-bump.yml` (new)
- `.github/workflows/ci.yml`
- `CONTRIBUTING.md`
- `tasks/design/platforms.md`
- `tasks/fontaine_harness_plan.md`
- `CHANGELOG.md`

## Trade-offs

- **A pull request after the release, not a second commit in the release PR.** dist requires the tag to
  match the workspace version (#911) and the tag lands on the release PR's merge commit, so that commit
  must say X.Y.Z; bumping inside the release PR would either put the next version on the tagged commit
  or require the release rule to key on the newest dated section instead of the manifest. Leaving the
  rule and dist's check alone costs one auto-merged PR per release.
- **A separate `workflow_run` workflow, not a job in `release.yml`.** `release.yml` runs on the tag
  ref, which the `release-tagging` environment (branch `main` only) refuses; `release-bump.yml` runs on
  `main`, so it reaches the same App key without adding a repository-level secret.
- **Auto-merge, not a direct push.** `main` requires a pull request and a bot is not an admin bypass;
  auto-merge over the required checks is the only hands-off route that also gets the bump PR checked.
- **Minor bump, not patch.** The next release is the maintainer's call and a mechanical rule cannot
  know it; the minor bump matches #1117 and never understates. A later patch release
  (`release-prepare.sh 0.4.1`) lowers the manifest below the bump, which is allowed (above the latest
  tag) and harmless for dev builds, because they compare `dev.<n>`, not the version base; that
  released tree's `docs/terminal.md` row still quotes the next minor until the following bump
  re-aligns it (see Decisions).

## Decisions

- The bump touches `rust/Cargo.toml`, `rust/Cargo.lock` and the quoted version in `docs/terminal.md`;
  `docs/embedding.md` stays on the published minor until `release-prepare.sh` moves it at the next
  release, because it states what an embedder depends on and the bumped version is not on crates.io.
- The bump adds no `CHANGELOG.md` entry: a version bump is not a user-facing change (#1117, #912
  precedent).
- A patch release cut after a bump (`release-prepare.sh 0.4.1` on a tree at `0.5.0`) leaves the
  released tree's `docs/terminal.md` welcome-screen row quoting the next minor, since
  `release-prepare.sh` rewrites only the manifest, `CHANGELOG.md` and `docs/embedding.md`; the drift
  is confined to that release commit and the following bump re-aligns the two, so
  `release-prepare.sh` is left alone.

## Documentation

- `CONTRIBUTING.md` — the release steps and the one-time release-automation setup gain the bump job
  and the App's `Pull requests: read/write` permission; `## Build and test` names the release-bump
  fixtures; `### Failure recovery` gains the out-of-date bump PR recovery.
- `tasks/design/platforms.md` — one sentence in `## Releases`.
- `tasks/fontaine_harness_plan.md` — the `.github/` map in `### Workspace layout` gains the workflow
  and the script, its `ci.yml` entry's "Release signing" parenthetical names the release-bump
  fixtures, and one dated `## Decisions` line in `### Build and release`.
- `CHANGELOG.md` — one bullet under `## [Unreleased]`.

## Testing Strategy

- **Fixture tests in CI** (`.github/workflows/ci.yml`, the `Release signing` step, Linux): every branch
  of `release-bump.sh` listed in Implementation Step 3 — the bump itself, the rollover arithmetic, the
  idempotent no-op, the argument and manifest errors, and the untouched-files invariants. These are the
  logic the workflow dispatches on, and the script is callable with constructed trees. The same step
  asserts the real `docs/terminal.md` row matches the script's pattern, which no fixture reaches.
- **The workflow wiring** (the `workflow_run` filter, the App token, PR creation and auto-merge) has no
  unit seam: it needs a real published release and GitHub's branch-protection and auto-merge
  machinery. Its failure modes are loud (a red run or an open PR), and the release checklist carries
  the check.

## Manual Verification

1. On the next real release: after the `Release` run goes green, `gh run list --workflow
   release-bump.yml` shows a green run, a PR `Bump the main workspace version to X.(Y+1).0 after the
   X.Y.Z release` merged by auto-merge, and `git show origin/main:rust/Cargo.toml` shows the next
   version. Not automated because it needs a published release.

## Open Questions

None.
