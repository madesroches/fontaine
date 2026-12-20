# Release From a Single PR Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/913

## Overview

Cutting 0.2.0 took two PRs and four hand steps (tag the merge commit, approve signing, publish the
SDK, bump `main`). This plan makes a release one PR: the PR carries the version and the changelog
heading, CI validates it before merge, and merging it tags the merge commit, which runs the
existing `release.yml` chain end to end, now including `cargo publish -p fontaine-sdk` through
crates.io trusted publishing. Nobody approves a deployment and nobody bumps `main` afterwards.

## Current State

- `rust/Cargo.toml:10`: `[workspace.package] version = "0.3.0"`. `main` was bumped right after
  `v0.2.0` (CONTRIBUTING `## Releasing` step 8). Tags `v0.1.0` and `v0.2.0` exist; crates.io has
  `fontaine-sdk` 0.1.0 and 0.2.0, so the crate exists and a trusted publisher can be configured on it.
- `CONTRIBUTING.md:91-124` (`## Releasing`): eight steps, of which 5 (tag on `main`), 6 (approve
  `release-signing`), 7 (`cargo publish` by hand) and 8 (bump PR) are manual.
- `.github/workflows/release.yml`:
  - Triggers on `pull_request` and on `v*` tag pushes. On a PR, `plan` runs `dist plan` with no
    tag, so the PR run checks neither the changelog section nor the archive contents.
  - On a tag, `plan` checks the tagged commit is on `origin/main` (lines 80-88) and that
    `announcement_changelog` is non-null (lines 112-117); dist itself rejects a tag that does not
    match the workspace version.
  - `sign` names `environment: release-signing`, which today has a **required reviewer** (checked
    with `gh api repos/madesroches/fontaine/environments`) and a `v*`-tag deployment rule.
  - `host` → `verify-draft` → `publish` → `announce` (empty). No crates.io step.
- `.github/rulesets/release-tags.json`: blocks creating/updating/deleting `v*` tags for everyone but
  the repository admin role (`actor_id: 5`, `RepositoryRole`). Applied (`gh api .../rulesets` lists
  `release-tags`).
- `.github/workflows/dev.yml`: dev builds are versioned `<workspace version>-dev.<run>+<sha7>`
  (line 82); the updater orders dev builds by `<run>` only
  (`rust/fontaine/src/update/release_index.rs:67-81`), and the APK code on dev is the run number
  (`dev.yml:208`).
- `.github/workflows/ci.yml` `Release signing` step (Linux, line 116 onward) is where the release
  shell scripts are exercised against fixtures (`release-sign.sh`, `release-verify.sh`,
  `dev-installer.sh`, `release-notes.sh`, `dist-version.sh`, `version-code.sh`).
- Master plan `### Build and release` Decisions: 2026-10-21 "maintainer cuts releases" and the
  2026-11-05 signing line ("`release-signing` (tags, required reviewer)").
  `tasks/design/platforms.md:36-39,51` repeat "tagging and pushing the tag are human steps" and
  "required reviewer".
- Precedent: `tasks/completed/902_release_0_2_0_plan.md` (the two-PR flow this replaces).

## Design

### The release-PR rule

One predicate, shared by the PR check and the tagger, defines a release:

> The workspace version `X.Y.Z` (from `rust/Cargo.toml` `[workspace.package]`) has a
> `## [X.Y.Z] - YYYY-MM-DD` section in `CHANGELOG.md`.

- **On a PR**, the PR is a *release PR* when the head satisfies the predicate and the base does
  not (the base's changelog lacks `## [X.Y.Z]`). Comparing with the base rather than "the version
  changed" keeps the transition simple: `main` already says 0.3.0, so the 0.3.0 release PR changes
  only the changelog.
- **On `main`**, a push releases when it introduced the release: the predicate holds on the head and
  the push's previous head (`github.event.before`) does not print the same version, and tag `vX.Y.Z`
  does not exist. After a release, the predicate keeps holding on both sides, so later pushes are
  no-ops until the next release PR. A manual `workflow_dispatch` tags `$GITHUB_SHA` when the
  predicate holds and the tag is absent.

`main` keeps the last released version between releases (`0.3.0` until 0.4.0 is cut). The
`## [Unreleased]` heading stays at the top; a plain PR never adds a versioned section, so it is
never a release PR.

### `.github/scripts/release-version.sh` (new)

The predicate, in one script, read with `sed` like `dist-version.sh` (no toolchain needed):

```
release-version.sh [--repo-root DIR] [--base-root DIR]
  without --base-root: prints X.Y.Z when CHANGELOG.md has "## [X.Y.Z] - YYYY-MM-DD" for the
    workspace version; exit 0
  with --base-root: also requires the base not to print the same version; exit 0 and prints X.Y.Z
    only when the head is a release and the base is not (any non-zero exit on the base counts as
    "does not")
  exits 1 (prints nothing) when the head is not a release (no section) or the base prints the same version
  exits 2 on a malformed head manifest (no or several workspace version lines, not X.Y.Z)
  --repo-root defaults to $(dirname "$0")/../.. (the repo root of the script's own checkout)
```

The base side is evaluated by the same (head's) script, run on the base worktree, because the base may
predate it.

It reads the `version = "..."` line inside `[workspace.package]` only (not a crate's or a
dependency's), and matches the heading exactly, date included, so a placeholder date
(`## [0.3.0] - TBD`) is not a release. Exit codes are distinct because the callers dispatch on
"not a release" versus "broken".

### `.github/scripts/release-prepare.sh` (new)

```
release-prepare.sh X.Y.Z [YYYY-MM-DD]     (run from the repo root; date defaults to today, UTC)
```

1. Refuses unless `X.Y.Z` is semver `\d+.\d+.\d+` and is greater than the latest `v*` tag
   (`git tag --list 'v*' --sort=-v:refname`), and `CHANGELOG.md` has a non-empty
   `## [Unreleased]` section and no `## [X.Y.Z]` section.
2. Sets `[workspace.package] version = "X.Y.Z"` in `rust/Cargo.toml` (no-op when equal) and, when it
   changed, runs `cargo update --workspace` from `rust/` to refresh `Cargo.lock`.
3. Renames `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD` and inserts a fresh empty
   `## [Unreleased]` above it.
4. Rewrites the `fontaine-sdk = "X.Y"` requirement in `docs/embedding.md` (line 31) to the new
   major.minor (`"0.Y"` for 0.x), failing unless the line is found exactly once.
5. Runs `release-version.sh` and checks it prints `X.Y.Z` (the edit satisfies the predicate).

It does not commit, push or open the PR: those stay the agent's or the maintainer's normal PR
flow, and CONTRIBUTING lists them.

### Pre-merge validation: `release.yml` `plan` job on a PR

New PR-only steps in `plan`, after `Stage the changelog for dist`:

1. `Detect a release PR`: `release-version.sh --base-root <base worktree>` (`git worktree add` of
   `"origin/$BASE_REF"` into `$RUNNER_TEMP`, with `env: BASE_REF: ${{ github.base_ref }}`, since the
   checkout has `fetch-depth: 0` and no persisted credentials). Exit 0 = release PR; exit 1 = not;
   exit 2 fails the job. Outputs `release-version`.
2. When it is a release PR, the `id: plan` step runs `dist plan --tag=vX.Y.Z` instead of plain
   `dist plan`, and three checks fail the job:
   - `git ls-remote --tags origin refs/tags/vX.Y.Z` (anonymous, public repo) finds the tag
     → "tag vX.Y.Z already exists".
   - `announcement_changelog` is null → the existing message.
   - Any `executable-zip` artifact's `assets` lacks `LICENSE`, `README.md` or `CHANGELOG.md`:
     `jq -e '[.artifacts[] | select(.kind=="executable-zip") | (.assets | map(.name)) as $n | (["LICENSE","README.md","CHANGELOG.md"] - $n | length == 0)] | (length > 0 and all)'` must succeed.

   The existing tag-mode `Require a changelog section for the tag` step is reused for the
   null-changelog check, with its `if` widened to "tag push or release PR"; its message names
   the tag, passed through `env` as `github.ref_name` on a tag push and `v<release-version>` on a release PR (`release-version` is empty on a tag push; `github.ref_name` is `<n>/merge` on a PR)
   and says to add `## [X.Y.Z] - YYYY-MM-DD` to `CHANGELOG.md`, which fits both a PR and a tag push. The archive-contents
   check runs on both (it is cheap and also guards a real release).

`publishing` stays false on a PR, so nothing is built, signed or published.

`release-version` is an output of the `plan` job. A separate PR-only job `package-crate`
(no `needs`, `if: ${{ github.event.pull_request }}` so it runs on every PR and is skipped only on a
tag push, toolchain via `./.github/actions/setup-rust` with cache "false") runs
`cargo package -p fontaine-sdk --locked`: the verify build of the crate (it compiles it, build
scripts included, with no secrets in scope), so a packaging break surfaces before merge and
`publish-crate` can publish with `--no-verify`. It runs on every PR, not only release PRs, so every
commit that reaches `main` through a PR was verified, a failure-recovery fix PR (not a release PR)
included.

### Required checks on `main`

`main`'s existing branch protection already requires `ubuntu-latest`, `windows-latest` (CI's
`${{ matrix.os }}` jobs), `apk` (Android) and `plan` (this workflow; `dev.yml`'s `plan` never runs
on a PR), with `strict` (branch up to date). The one-time setup adds the `package-crate` check run
(GitHub Actions, app id 15368) to that list, so a release PR whose `plan` or `package-crate` is red
cannot be merged and therefore is never tagged. No workflow logic changes for this. A required check
skipped by `if:` counts as passing, which is why `package-crate` has no release-only condition on a
PR and `plan` none at all. `enforce_admins` stays off as today: only the maintainer can override a
red check, and the maintainer is the release gate.

### Tagging on merge: `.github/workflows/release-tag.yml` (new)

```
name: Release tag
on: push: branches: [main]     (+ workflow_dispatch, for a retry; see Failure recovery)
permissions: contents: read
job detect (ubuntu-22.04, no environment; outputs version and whether to tag):
  checkout main at github.sha, fetch-depth 0, persist-credentials false
  capture with `rc=0; version=$(release-version.sh …) || rc=$?`: exit 1 (not a release) → exit 0 of the job
    (no tag); exit 2 fails the job; a failed `git worktree add` of $BEFORE fails the job
  on push (BEFORE=github.event.before, via env): version=$(release-version.sh --base-root <worktree of $BEFORE>)
    so it tags only when this push introduced the release; on workflow_dispatch, no --base-root
  if git ls-remote --tags origin refs/tags/v$version → already released, exit 0
job tag (needs: detect, if: detect says tag; environment: release-tagging):
  token: actions/create-github-app-token (SHA-pinned), app-id/private-key from the environment
    (the key lives only in `release-tagging`, whose rule admits branch `main` only; the App is a
    ruleset bypass actor that can create, update and delete `v*` tags, and this job only creates)
  create the tag with the API, not git push:
     gh api repos/$REPO/git/refs -f ref=refs/tags/v$version -f sha=$GITHUB_SHA   (GH_TOKEN = app token)
```

- **Lightweight tag on `github.sha`**: the pushed commit is on `main` by construction, so
  `release.yml`'s on-`main` check holds unchanged. dist still rejects a version mismatch.
- A push to `main` that is not a release costs one short `detect` job that exits 0; the
  environment-bound `tag` job does not run and no token is minted.

### No manual signing approval

`release-signing` drops its required reviewer (a repository setting, done once by the maintainer;
the issue's `## Decided`). It keeps the `v*`-tag deployment rule. Nothing in `release.yml` changes
for this; the docs stop describing an approval.

### Publishing the SDK: `release.yml` `publish-crate` job (new)

```
publish-crate:
  needs: [plan, publish]
  runs-on: ubuntu-22.04
  environment: release-signing
  permissions: contents: read, id-token: write
  steps:
    checkout at the tag (persist-credentials false)
    ./.github/actions/setup-rust  (cache "false")
    skip if crates.io already has fontaine-sdk at the version
       (curl -A <identifying UA> https://crates.io/api/v1/crates/fontaine-sdk/<version>:
       200 = present, 404 = absent, any other status fails the job;
       <version> = needs.plan.outputs.sign-version, passed through env)
    rust-lang/crates-io-auth-action (SHA-pinned, v1.0.6) id: auth
    cargo publish -p fontaine-sdk --locked --no-verify
       (CARGO_REGISTRY_TOKEN = steps.auth.outputs.token; the version check above uses the same env value)
```

- `--no-verify` so nothing is compiled (no third-party build scripts) in the signing environment or
  with the minted token in scope; the verify build is the secret-less PR `package-crate` job.
- After `publish`, because a crates.io version can never be replaced: the GitHub release must be
  verified and public first, as in the manual flow today.
- The crates.io trusted publisher is configured once on `fontaine-sdk` (repo
  `madesroches/fontaine`, workflow `release.yml`, environment `release-signing`), so only this job,
  on a `v*` tag, can mint the token. No stored crates.io token.
- The skip-if-present check makes a re-run of a failed `publish-crate` (or of the whole run)
  idempotent.
- `announce` keeps `needs: publish` only; it is empty and dist-generated.

### Failure recovery

The workflow does not delete anything itself (conservative: no automated tag or release
deletion).

- **Transient failure** (network, runner): re-run the failed jobs of the `Release` run. Signing,
  hosting and publishing are already re-runnable today; `publish-crate` is made so by its skip.
- **Needs a code or changelog fix before anything is public** (failure before `publish`): the
  maintainer, in this order: merges the fix PR (its required `plan` and `package-crate` checks
  verify it like any PR); then deletes the draft release and the `vX.Y.Z` tag
  (admin bypass); then runs `workflow_dispatch` on `release-tag.yml`, which tags the current `main`.
- **No tag after a release merge** (the tag run failed): run `workflow_dispatch` on
  `release-tag.yml`.
- **After `publish`**: the release is public; as today, a fix needs a new version.

## Implementation Steps

1. **`release-version.sh`** — write `.github/scripts/release-version.sh` per Design.
2. **`release-prepare.sh`** — write `.github/scripts/release-prepare.sh` per Design.
3. **Fixture tests** in `ci.yml`'s `Release signing` step (the step keeps its name): a temp repo with a `rust/Cargo.toml` and `CHANGELOG.md`:
   - `release-version.sh`: prints the version for a dated section; exit 1 for no section, for an
     `[Unreleased]`-only changelog, for a `TBD` date, and when only a *crate*'s `version` matches;
     exit 2 for a missing or duplicated workspace version. With `--base-root`: head released + base
     `[Unreleased]`-only → prints the version; same section on both → exit 1; head not released →
     exit 1; malformed base → prints the version; malformed head → exit 2.
   - `release-prepare.sh` (with `cargo` stubbed on `PATH` to record its call): renames the heading
     and inserts the new `## [Unreleased]`; sets the version; calls `cargo update --workspace` only
     when the version changed; refuses a version not above the latest `v*` tag (fixture repo with a
     tag), an existing section, an empty `## [Unreleased]`, and a non-semver argument; rewrites
     the `fontaine-sdk` requirement in a fixture `docs/embedding.md` and fails when that line is
     missing or appears twice.
4. **`release.yml`** — the PR detection step, the `dist plan --tag` switch, the tag-exists and
   archive-contents checks, the widened changelog check; the `publish-crate` job; update the header
   comment (the hand-adapted list) for both. Also rewrite the `sign` job comment (lines ~285-287,
   "The only job in the workflow that names an environment, so the signing secrets are in scope
   here and nowhere else"), the header line ~23 ("the only job that sees the signing key") and
   the header lines 27-28 ("a keystore only `sign` can read") to
   name the jobs and environments that exist after the change (`sign`; `publish-crate` per the
   Design section). Add the `release-version` output on `plan` and the PR-only `package-crate` job (`cargo package -p fontaine-sdk --locked`, the verify step; every PR, no `needs`, no release condition). Pin
   `rust-lang/crates-io-auth-action` v1.0.6 to `3268eb413133e2960fa4ae0e963ca76380c54cd9` and run
   `.github/scripts/check-pinned-actions.sh`. Rewrite the `rust/Cargo.toml` comment at lines
   140-141 ("pushing a `vX.Y.Z` tag runs release.yml ... Not published to crates.io") to say the
   tag is created by merging a release PR and that `fontaine-sdk` is published to crates.io.
5. **`release-tag.yml`** — new workflow per Design, every action SHA-pinned
   (`actions/checkout` at the SHA the other workflows use, `actions/create-github-app-token` v3.5.0
   `acaece7d8da19e4b5d04e168913c70a76932682e`); a header comment saying what it does and why the App.
   Run `.github/scripts/check-pinned-actions.sh`.
6. **`release-tags.json`** — unchanged in the file (the App is created by the maintainer during
   setup, so its ID is not known in the repo); CONTRIBUTING gives the `jq` that adds the App as an `Integration` bypass actor
   when applying it, and the `gh api -X PUT .../rulesets/<id>` to update the applied one.
7. **`CONTRIBUTING.md` `## Releasing`** — rewrite as the single-PR flow (also rewrite lines
   ~139-144 "The private keys live only in two GitHub Environments" and ~151-152 "Only the `sign`
   jobs name an environment" to name the jobs/environments that exist after the change, per the
   Design section; and rewrite the `**Tag ruleset.**` paragraph (~154-160): it names the App as a
   bypass actor able to create, update and delete `v*` tags, not "everyone except repository
   admins", and its plain apply command becomes the jq-augmented one / the PUT update from step 6):
   1. Readiness (tracking issue ticked, latest nightly `pg2` green) — unchanged.
   2. From the repo root, `.github/scripts/release-prepare.sh X.Y.Z`.
   3. Open the PR (title `Release X.Y.Z`). The Release workflow's `plan` job checks the notes, the
      archives and that the tag is new, and `package-crate` verifies the crate; both are required
      checks, so a red release PR cannot be merged.
   4. Merge it. `Release tag` tags the merge commit; `Release` builds, signs, hosts, verifies,
      publishes the GitHub release and publishes `fontaine-sdk` to crates.io.
   5. Failure recovery, per Design.
   Then `### After the release` (unchanged), and in `### Signing keys and environments`: the table
   loses "maintainer, required" for `release-signing` (Reviewers: none), gains a `release-tagging`
   row (secrets `RELEASE_APP_ID`, `RELEASE_APP_PRIVATE_KEY`; branch `main` only; none) and the
   crates.io trusted-publisher setup; a one-time **Release automation setup** paragraph: create the
   App (permission: Contents read/write, installed on this repo only), put its id and key in
   `release-tagging`, add it to the ruleset, remove the `release-signing` reviewer, configure the
   trusted publisher on crates.io, and add `package-crate` to `main`'s required checks with
   `gh api -X PATCH repos/madesroches/fontaine/branches/main/protection/required_status_checks --input -`
   fed `{"strict":true,"checks":[…]}` listing `ubuntu-latest`, `windows-latest`, `apk`, `plan` and
   `package-crate`, each with `"app_id":15368`. Drop the "bump `main` right after each release" sentence. Rewrite the `## Releasing` intro at
   lines 93-94 ("pushing the tag is never done on someone else's behalf") to say the maintainer
   starts a release by merging the release PR and the release App creates the tag, and step 1's
   "except cutting the tag itself" (line 96) becomes "except merging the release PR".
8. **Design docs and Decisions**
   - `tasks/design/platforms.md` `## Releases`: "tagging and pushing the tag are human steps" →
     the maintainer starts a release by merging a release PR, which tags it; "required reviewer"
     removed; line ~51-52 "which only the `sign` jobs name" rewritten to name the jobs that exist
     after the change; line 38 "v1 does not publish to crates.io" replaced by a sentence on the
     automated `fontaine-sdk` publish.
   - Master plan: the trusted-publishing Decisions line supersedes the 2026-11-30 line (~529,
     maintainer running `cargo publish -p fontaine-sdk` from the tagged commit) and the 2026-11-14
     (#15) `### Embedding` line (~601, "Publication is out of scope").
   - Master plan `### Build and release` (end of the subsection): dated lines for the single-PR
     flow (supersedes the 2026-10-21 "maintainer cuts releases" tagging part; it also replaces
     CONTRIBUTING's rule to bump `main` after the release, which is not a Decisions line), the dropped reviewer (narrows the 2026-11-05 line), trusted publishing, the dev-version
     decision, and the no-automatic-deletion recovery; the trusted-publishing line also
     narrows the 2026-11-18 (#710) line (~507), since `publish-crate` shares `release-signing`
     (compiling nothing there). The workspace-layout list of workflows gains `release-tag.yml` and the two scripts,
     and its `release.yml` entry (~line 209) mentions the `publish-crate` crates.io publish.
9. **`CHANGELOG.md`** `## [Unreleased]`: a `Build and release` entry (#913).

## Files to Modify

- `.github/scripts/release-version.sh` (new)
- `.github/scripts/release-prepare.sh` (new)
- `.github/workflows/release-tag.yml` (new)
- `.github/workflows/release.yml`
- `.github/workflows/ci.yml` (fixture tests)
- `rust/Cargo.toml` (release comment only)
- `CONTRIBUTING.md`
- `tasks/design/platforms.md`
- `tasks/fontaine_harness_plan.md`
- `CHANGELOG.md`

## Decisions

- 2026-12-20: Dev builds keep reporting the last released version between releases (`0.3.0-dev.<n>+<sha>`); reason: the updater, receipt channel and APK code key on `-dev.<n>` only.
- 2026-12-20: Release preparation is a script plus CONTRIBUTING steps, not a skill; reason: the repo ships no project skills and a script is testable in CI.
- 2026-12-20: The tagger on `push` tags only when the push introduced the release (the predicate holds on the head and `github.event.before` does not print the same version) and the tag is absent; `workflow_dispatch` tags `$GITHUB_SHA` when the predicate holds and the tag is absent; no concurrency group (`POST git/refs` is create-only); reason: a bare "predicate holds and tag absent" trigger can tag a later commit than the release merge, and the dispatch covers a re-tag after a deleted tag.
- 2026-12-20: `publish-crate` keeps `release-signing` and publishes with `--no-verify`; the verify build moves to the secret-less PR `package-crate` job, so the signing environment runs no third-party code; accepted residual risk: the PR head is verified, not the merge commit.
- 2026-12-20: Tag with a GitHub App token, not `GITHUB_TOKEN` + `workflow_dispatch` of `release.yml`; reason: a `GITHUB_TOKEN`-created tag does not trigger `release.yml`, `GITHUB_TOKEN` would need ruleset bypass for every workflow, and the release would depend on a second trigger path.
- 2026-12-20: `release-prepare.sh` only edits files; the `dist plan` check runs in the PR's `plan` job, and committing, pushing and opening the PR stay in the normal PR flow; reason: issue #913 has the script run the check and open the PR, but CI already runs the check on every release PR.
- 2026-12-20: The release-transition check lives in `release-version.sh --base-root DIR` (base evaluated by the head's script), called by both `release.yml` `plan` and `release-tag.yml` `detect`; reason: one tested implementation instead of inline prose in two workflows.
- 2026-12-20: `release-prepare.sh` also rewrites the `fontaine-sdk` version requirement in `docs/embedding.md`; reason: the doc pins `"0.2"` and nothing else would update it per release.
- 2026-12-20: AFK: A red release PR cannot be merged because the one-time setup adds `package-crate` to `main`'s existing branch-protection required checks (which already require `plan`, strict), not because `detect` inspects the merged PR's checks; reason: a GitHub setting enforces it with no new workflow code.
- 2026-12-20: AFK: `package-crate` runs on every PR (not only release PRs), so a failure-recovery fix PR is verified before the dispatch re-tag and `--no-verify` publish; reason: a required, never-skipped CI check closes the gap without a hand `cargo package` step or a tag-absent condition.

## Documentation

- `CONTRIBUTING.md` `## Releasing` and `### Signing keys and environments` (rewritten as above).
- `tasks/design/platforms.md` `## Releases`.
- `docs/` has no release-procedure page; `docs/verifying-releases.md` describes signatures and is
  unaffected (the signing chain is unchanged). `docs/embedding.md` pins `fontaine-sdk = "0.2"`;
  `release-prepare.sh` rewrites it at release time.

## Testing Strategy

- **Unit-level (CI fixture tests, step 3)**: every branch of `release-version.sh` (including the
  `--base-root` transition cases both workflows call) and `release-prepare.sh` above. These are the logic the workflows dispatch on.
- **`check-pinned-actions.sh`** covers the new `uses:` lines.
- **`cargo package -p fontaine-sdk --locked`** on every PR is the verify build; it catches a packaging break before merge. This PR's own run of it is the first proof it passes on a non-release PR.
- **`actionlint`**, if installed locally, on the two workflows (not a CI gate today).
- **This PR's own `Release` run** exercises the new detection step on a non-release PR (base and
  head both have `## [Unreleased]` only for 0.3.0 → not a release PR → plain `dist plan`).
- **Local dry run of the release-PR path**: in a scratch worktree, run `release-prepare.sh 0.3.0`,
  then from `rust/` the same `dist plan --tag v0.3.0` + `jq` checks the workflow runs; expect a
  non-null changelog and all three files per archive. Discard the worktree.

## Manual Verification

Needs repository settings, an App and crates.io configuration that only the maintainer controls,
and a real tag push, none of which CI or an agent may do:

1. Do the one-time setup from CONTRIBUTING (App, `release-tagging` environment, ruleset bypass,
   remove the `release-signing` reviewer, crates.io trusted publisher, `package-crate` required on
   `main`; `gh api repos/madesroches/fontaine/branches/main/protection` lists it).
2. Cut 0.3.0 with the new flow: `release-prepare.sh 0.3.0`, open the PR; its `Release` run's `plan`
   job runs `dist plan --tag=v0.3.0` and passes.
3. Merge. `Release tag` creates `v0.3.0` on the merge commit; `Release` runs through
   `publish-crate` with no approval prompt; crates.io lists `fontaine-sdk` 0.3.0; the next push to
   `main` runs `Release tag` and exits without tagging (not a release push).
