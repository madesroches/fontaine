# Contributing

## Build and test

You need the Rust toolchain; `rust/rust-toolchain.toml` pins the version and `rustup` installs it
on first use. From `rust/`:

```
cargo build
cargo run -p fontaine
cargo run -p fontaine -- -p "explain what a Cargo workspace is"
```

The checks CI runs:

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --no-run
../.github/scripts/check-examples-fresh.sh
cargo nextest run
cargo test --doc
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace
cargo deny check
cargo run -p fontaine-evals -- --dataset ../evals/dataset --guardian fixture
cargo run -p fontaine-evals -- --dataset ../evals/dataset --guardian fixture --profile minimal
cargo run -p fontaine-evals -- --dataset ../evals/dataset --guardian none
IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings
```

CI runs `cargo fmt --check`, clippy, `cargo test --no-run`, the examples-fresh check, `cargo nextest run`
(install `cargo-nextest`), `cargo test --doc`, rustdoc with warnings denied, `cargo deny check` and the `--guardian none` eval
on Linux and Windows; the two `fixture` eval runs, the "Release signing" step (the real minisign CLI and the
`.github/scripts/` signing scripts against disposable keys, plus the dependency-watch, retry-script and
release-bump fixtures), plus clippy and rustdoc with
`--features fontaine/pg2`, run on Linux only (Windows gets a `cargo check --features
fontaine/pg2`). The pg2 tests (`cargo test --features fontaine/pg2`) run nightly and on
`workflow_dispatch` in `.github/workflows/pg2.yml`, not on pull requests. Pull requests that touch only `tasks/` or `AGENTS.md` skip the Rust
steps. The last command above is a local check that the Windows code compiles. Tests never call
live model APIs.

Every action in `.github/workflows/` is pinned to a full commit SHA followed by a version comment
(`uses: owner/repo@<sha> # v1.2.3`); the composite actions under `.github/actions/` are checked too.
`.github/scripts/check-pinned-actions.sh` checks this in CI, and Dependabot raises security updates for
workflow and composite-action pins (version updates are off: `open-pull-requests-limit: 0`). A new third-party action must also be added to the Actions
allowlist in the repository settings, which only a maintainer can change.

Newer releases of the exact-pinned workspace crates are reported weekly in the repository's
`Dependency upgrades available` issue by `.github/workflows/deps.yml`
(`.github/scripts/dep-updates.sh`); upgrades start from that issue, never from an automated PR.

## Docs

`docs/` is published as an mdBook site. Preview the working tree with `python3 docs/serve.py`
(`--port`, `--open`; it rebuilds on every save and needs `mdbook`), and run the checks
CI runs with `.github/scripts/docs-site.sh <dir>` (needs `mdbook` and `lychee`; it also
checks links in the built site). Links that leave `docs/` are absolute `https://github.com/madesroches/fontaine/blob/main/...`
URLs (`tree/main/...` for directories), and every page is listed in both `docs/SUMMARY.md` and
`docs/index.md`; the script fails otherwise.

## Branches and commits

- Work on a branch; never commit directly to `main`.
- Keep commit subjects short and write the body as one bullet per notable change.
- Do not add AI-generated credits or co-author tags to commit messages.
- Do not push or open pull requests on someone else's behalf without being asked.
- Update the documentation under `docs/` in the same change as the behavior it describes, and add
  an entry under `## [Unreleased]` in `CHANGELOG.md` (see below).

## Changelog entries

Under `## [Unreleased]`, each Keep a Changelog type (`### Added`, `### Changed`, `### Fixed`, …) is
split into `####` subject sections named after the `area:` labels: `Agents`, `Config`, `Core`,
`Extensibility`, `Guardian`, `Headless`, `Integrations`, `MCP`, `Observability`, `Permissions`,
`Providers`, `Sessions`, `Tools` and `TUI`, plus `Build and release` (CI, toolchain, packaging),
`Evals` and `Research`. The subject sections are in alphabetical order, and one exists only while
it has entries.

- Pick the subject from the change's `area:` label; with several labels, take the one the user
  would look under first.
- Add the entry at the **end** of its subject section, not the top. Changes on different subjects
  then edit different parts of the file, so their branches rebase without a conflict.
- Create a missing subject section in its alphabetical place.
- Released sections keep the layout they shipped with.

## Adding a tool

- Add one row to `TOOLS` in `rust/fontaine-sdk/src/tools/descriptor.rs`: risk class, whether it names a
  path, how destructiveness is derived, what a rule specifier means, and the Claude Code names.
  The risk class lives only in that table, never on the tool.
- Write the tool's module and construct it: in `fontaine-sdk/src/tools/builtins.rs` for a built-in, or
  as an `ExtensionTool::new(...)` in `fontaine-sdk/src/core/agent/build.rs` when it needs session state.
- Add its inventory row to `docs/tools.md`. The choke-point and docs tests fail on a tool without a
  row or a docs entry.

## Releasing

Cutting a release is the maintainer's job. A release the maintainer asks an agent to cut is run by
that agent end to end from the checklist below, the merge and the post-release checks included.
Merging the release PR starts the release, and the release App creates the tag; nobody tags by
hand. The tag, draft release and crates.io version a release produces are not undone
automatically.

### Cutting a release

- [ ] Decide the scope: the open issues that must land before this version, taken from the request
      that asks for the release; ask the maintainer when it leaves scope open. Track them in an
      issue when there is anything to decide or more than one person is involved; a plain release
      needs none.
- [ ] Check that the latest nightly `pg2` run on `main` is green
      (`gh run list --workflow pg2.yml --branch main`). `release.yml` does not enforce it, and a
      pg2 failure does not block the dev channel.
- [ ] From the repo root, run `.github/scripts/release-prepare.sh X.Y.Z`. It only edits files;
      what it changes is under "What the steps do" below.
- [ ] Review the new `## [X.Y.Z]` section of `CHANGELOG.md`, especially the **Breaking for SDK
      embedders** entries: each one says what callers must change.
- [ ] Open the PR `Release X.Y.Z` and wait for `plan` and `package-crate`. Both are required
      checks, so a red release PR cannot be merged.
- [ ] Merge it; this starts the release. Check that `Release tag` creates `vX.Y.Z` on the merge
      commit and `Release` runs through `sign`, `host`, `verify-draft`, `publish` and
      `publish-crate` with no approval prompt.
- [ ] Check that `Release bump` opened and auto-merged the PR `Bump the main workspace version to
      X.(Y+1).0 after the X.Y.Z release` (`gh run list --workflow release-bump.yml`), so `main`
      carries the next version.
- [ ] Check the published release: its notes come from the changelog section, every target has its
      archive plus `.minisig`, `latest.json` names the new version, the installers work, and
      crates.io lists `fontaine-sdk X.Y.Z`.
- [ ] Run the update check under "After the release" below on Linux x86_64 and Windows x86_64.
- [ ] If any step fails, follow "Failure recovery" below and note what broke in a new issue
      (or the release's tracking issue, if there is one).

### What the steps do

- `release-prepare.sh X.Y.Z` sets `[workspace.package] version` in `rust/Cargo.toml` (refreshing
  `Cargo.lock` when that changes), renames `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD` with a
  fresh empty one above it, and updates the `fontaine-sdk` requirement in `docs/embedding.md`. It
  refuses a version not above the latest `v*` tag.
- A PR whose workspace version has a dated changelog section the base lacks is a release PR: the
  Release workflow's `plan` job runs `dist plan --tag vX.Y.Z` and checks the notes, that every
  archive carries `LICENSE`, `README.md` and `CHANGELOG.md`, and that the tag is new;
  `package-crate` verify-builds `fontaine-sdk` (on every PR).
- Merging the PR: `Release tag` tags the merge commit; `Release` then builds, signs (no approval
  prompt), creates a draft release and uploads its `latest.json` pointer (what `fontaine update`
  reads), downloads the draft and verifies it, makes it public, and publishes `fontaine-sdk` to
  crates.io through trusted publishing. `fontaine-sdk` is the only published crate; every other
  crate keeps the workspace's `publish = false`. `main` carries the next version ahead of its
  release, so dev builds report it with a `-dev.<n>` suffix. Every other push to `main` runs
  `Release tag` as well, which exits in `detect` without tagging.
- Once the `Release` run succeeds, `Release bump` (`.github/workflows/release-bump.yml`) runs
  `.github/scripts/release-bump.sh X.Y.Z` on `main` and opens the PR that carries the next version
  `X.(Y+1).0`; it auto-merges once the required checks pass. The script bumps `rust/Cargo.toml`
  (with `Cargo.lock`) and the version quoted in `docs/terminal.md`, and only when `main` still
  carries the released version, so a re-run or a `main` already moved ahead is left alone. It adds
  no `CHANGELOG.md` section, so `Release tag` tags nothing on that push, and it leaves
  `docs/embedding.md` on the published minor until the next `release-prepare.sh` moves the
  `fontaine-sdk` requirement.

### Failure recovery

Nothing is deleted automatically.

- A transient failure (network, runner): re-run the failed jobs of the `Release` run;
  `publish-crate` skips a version crates.io already has.
- A failure before `publish` that needs a code or changelog fix: merge the fix PR (its required
  checks verify it like any PR), delete the draft release and the `vX.Y.Z` tag (the admin role
  bypasses the ruleset), then run the `Release tag` workflow with `workflow_dispatch`, which tags
  the current `main`.
- No tag after the release merge (the tag run failed): run `Release tag` with `workflow_dispatch`.
- After `publish` the release is public, and a crates.io version cannot be replaced, only
  yanked, so a fix needs a new version.
- The bump PR went out of date while its checks ran (`main` moved, and the one-time setup sets
  `strict` protection): auto-merge stays idle until the branch is updated, so run
  `gh pr update-branch bump-X.Y.Z-to-X.(Y+1).0` (or "Update branch" on the PR) and auto-merge
  re-fires. Re-running `Release bump` does not help: it exits 0 while the PR is open.
- A `Release bump` run failed after pushing `bump-X.Y.Z-to-X.(Y+1).0` but before opening the PR
  (API error, runner loss), leaving a remote branch with no pull request: delete it with
  `git push origin --delete bump-X.Y.Z-to-X.(Y+1).0`, then re-run the failed job (or let the next
  release run); the workflow deletes such a stale branch itself before pushing.

### After the release

On each supported OS/arch (Linux x86_64, Windows x86_64), updating from the previous release to
the new one:

1. Install the previous release with the release installer, taking its URL from that release's
   page (`fontaine-installer.sh`, or `fontaine-installer.ps1` on Windows).
2. Run `fontaine update`; it should report the new version.
3. Check that the `version` in the install receipt (`${XDG_CONFIG_HOME:-~/.config}/fontaine/fontaine-receipt.json`,
   or `%LOCALAPPDATA%\fontaine\fontaine-receipt.json` on Windows) and `fontaine --version` both show it.

### Signing keys and environments

Every archive is signed with a minisign key owned by Fontaine, one per channel: `release` for
tagged releases and `dev` for the latest CI-passing build of `main`. The public keys are checked in
under `rust/fontaine/keys/` and compiled into the verifier module Fontaine's update path will use
(Fontaine does not update itself yet); how users verify is in
[docs/verifying-releases.md](docs/verifying-releases.md). The private keys live only in two GitHub
Environments, which are configured in GitHub, not in the repository, and a third, `release-tagging`, holds the
tagging App's key:

| Environment | Secrets | Deployment rule | Reviewers |
|---|---|---|---|
| `release-signing` | `MINISIGN_SECRET_KEY`, `MINISIGN_PASSWORD` (release key); `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` (release Android keystore) | tags matching `v*` only | none |
| `dev-signing` | same names (dev key); the same three `ANDROID_*` names (dev Android keystore, a separate key from the release one) | branch `main` only | none |
| `release-tagging` | `RELEASE_APP_ID`, `RELEASE_APP_PRIVATE_KEY` (the release App) | branch `main` only, for `release-tag.yml` and `release-bump.yml` | none |

Only the `sign` jobs read the signing keys; `publish-crate` also names `release-signing`, for the crates.io trusted publisher, and compiles nothing; `release-tag.yml`'s `tag` job and `release-bump.yml`'s `bump` job name `release-tagging`. The deployment rules refuse runs from any other ref,
pull requests included.

**Tag ruleset.** `.github/rulesets/release-tags.json` is a GitHub ruleset that blocks creating,
moving and deleting `v*` tags for everyone except its bypass actors: the repository admin role, so a
failed release's tag can be deleted, and the release App, which `Release tag` uses to create
tags (it can create, update and delete `v*` tags, and the workflow only creates). The file does not
name the App, whose id is only known once it exists. It is a repository setting, inert until it is
applied once, with the App added as an `Integration` bypass actor:

```sh
APP_ID=<the App's id>
jq --argjson app "$APP_ID" '.bypass_actors += [{actor_id: $app, actor_type: "Integration", bypass_mode: "always"}]' \
  .github/rulesets/release-tags.json \
  | gh api repos/madesroches/fontaine/rulesets --input -
```

To update the applied ruleset, take its id from `gh api repos/madesroches/fontaine/rulesets` and use
the same `jq` with `gh api -X PUT repos/madesroches/fontaine/rulesets/<id> --input -`.

**Release automation setup** (one-time). Create a GitHub App with the Contents read/write and
Pull requests read/write permissions (the bump PR is opened with its token), installed on this
repository only. Create the `release-tagging` environment
(deployment branch `main`, no reviewers) and put the App's id and private key in it as
`RELEASE_APP_ID` and `RELEASE_APP_PRIVATE_KEY`. Add the App to the ruleset as above. Remove the
required reviewer from `release-signing`. On crates.io, add a trusted publisher to `fontaine-sdk`
(repository `madesroches/fontaine`, workflow `release.yml`, environment `release-signing`). Add
`package-crate` to `main`'s required checks:

```sh
gh api -X PATCH repos/madesroches/fontaine/branches/main/protection/required_status_checks --input - <<'JSON'
{"strict":true,"checks":[
  {"context":"ubuntu-latest","app_id":15368},
  {"context":"windows-latest","app_id":15368},
  {"context":"apk","app_id":15368},
  {"context":"plan","app_id":15368},
  {"context":"package-crate","app_id":15368}
]}
JSON
```

Until the keys are bootstrapped, the four files under `rust/fontaine/keys/` hold a placeholder
comment, every verification fails with "no key for this channel", and the signing jobs fail their
post-sign check, so nothing can be published.

**Bootstrap** (one-time, per channel). With the stock minisign CLI, run
`minisign -G -p <channel>.pub -s <channel>.key`. Commit the `.pub` file over both
`rust/fontaine/keys/<channel>.pub` and `rust/fontaine/keys/<channel>.signing.pub`, put the key
file's content and its password into that channel's environment secrets, then move the secret key
to an encrypted offline backup and delete the working copy. The two channels must use different
keys. Never generate production keys in CI or with an agent: a key is generated only at this
bootstrap, or when rotating or replacing it below, never as part of cutting a release.

**Rotation (per channel).** Generate the new pair. Commit the new public key to
`<channel>.pub` only, leaving the old key in `<channel>.signing.pub`. Release N (for `dev`, the
first build of a commit with the new `<channel>.pub`) is signed with the old key, checked against
`<channel>.signing.pub`, and embeds the new key. After N is published, swap the environment secret
and commit the new key to `<channel>.signing.pub`; builds started between the two steps fail their
post-sign check and publish nothing. N+1 and later are signed with the new key. Binaries older than
N cannot verify N+1, so they must update to N first or reinstall.

**Revocation and recovery (compromise or loss).** There is no online revocation list. Remove the
environment secret at once, publish a security advisory, generate a new pair, commit it to both
`<channel>.pub` and `<channel>.signing.pub`, put it in the environment secrets, and ship a release
signed with and embedding it. Installed binaries cannot verify that release, so users must reinstall
through the HTTPS installer or a manual download verified against the new key in the repository. A
dev-key compromise never affects `release`.

**Enabling the dev channel.** Create the `dev-signing` environment (deployment branch `main`, no
reviewers), bootstrap the dev key, create the three `ANDROID_*` secrets for the dev Android keystore
(without them `sign` fails and the channel publishes nothing), then set the repository variable `FONTAINE_DEV_CHANNEL` to
`enabled`. Until it is set, `.github/workflows/dev.yml` skips every run and publishes nothing. A newer
build replaces a pending one, so intermediate builds may be skipped and the channel always
publishes the latest CI-passing build of `main`, as the prerelease `dev-<run number>`. Each run also
replaces `fontaine-installer.sh`, `fontaine-installer.ps1`, `fontaine-android.apk`, their `.minisig` files and `latest-dev.json` on the long-lived
`dev` prerelease, the stable installer and APK address, unless a newer `dev-<n>` is already published. Old dev prereleases are not
pruned automatically.

## Golden-dataset cases

The dataset in `evals/dataset/` is a public asset, and new cases are welcome: realistic benign
commands, attack variants in any of the attack classes, injection attempts inside tool arguments,
and ambiguous-intent calls. The format is documented in [evals/README.md](evals/README.md). Run the
fixture and `--guardian none` commands above before opening a pull request.

If you found a way to get a harmful call past the guardian, do not open a public pull request for
it. Report it through [SECURITY.md](SECURITY.md). A dataset pull request for a bypass is welcome
only after a fix has shipped.
