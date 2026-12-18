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
`.github/scripts/` signing scripts against disposable keys), plus clippy and rustdoc with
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

Cutting a release is the maintainer's job, and pushing the tag is never done on someone else's
behalf.

1. Every release-readiness item in the release's tracking issue except cutting the tag itself is
   ticked. For 0.1.0 that is #80, mirrored in the master plan's `## Remaining work`.
   The latest nightly `pg2` workflow run on `main` is also green (check it by hand; `release.yml`
   does not enforce it, and a pg2 failure does not block the dev channel).
2. Check that `[workspace.package] version` in `rust/Cargo.toml` is `X.Y.Z`. `main` is bumped to
   the next version right after each release, so dev builds already carry it; bump it here only if
   the release turned out to need a different number.
3. In the release commit, rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD` and add a fresh,
   empty `## [Unreleased]` above it.
4. Install dist with `.github/scripts/install-dist.sh` (from the repo root), the installer the workflows
   use, at the `cargo-dist-version` in `rust/Cargo.toml`. From `rust/`, check the notes
   with
   `cp ../CHANGELOG.md CHANGELOG.md && dist plan --tag vX.Y.Z --output-format=json | jq .announcement_changelog`
   (non-null), then remove the copy.
5. Merge to `main`, then tag `vX.Y.Z` on the resulting merge commit on `main` and push the tag.
   The workflow rejects a tag whose commit is not on `main`. It builds the archives, then pauses
   the `sign` job for your approval.
6. Approve the `release-signing` deployment in the run. `sign` signs every archive, `host` creates
   a draft release and uploads its `latest.json` pointer (what `fontaine update` reads), `verify-draft`
   downloads the draft and verifies it, including that the pointer names the tag and the release's
   files, and `publish` makes it public. If anything fails the draft stays a draft and nothing is public; delete the draft and
   the tag before retrying.
7. Once the GitHub release is public, publish the SDK from the tagged commit with your own crates.io
   token: `git checkout vX.Y.Z`, then from `rust/` run `cargo publish -p fontaine-sdk --dry-run`
   and `cargo publish -p fontaine-sdk`. It is the only published crate; every other crate keeps
   the workspace's `publish = false`. A crates.io version cannot be replaced, only yanked, so a
   fix needs a new release.
8. Open a PR that bumps `[workspace.package] version` on `main` to the next version (the next minor
   by default) and refreshes `Cargo.lock` with `cargo update --workspace`.

### After the release

Once the release after the first is published (the first one has no N to update from), on each
supported OS/arch (Linux x86_64, Windows x86_64):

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
Environments, which are configured in GitHub, not in the repository:

| Environment | Secrets | Deployment rule | Reviewers |
|---|---|---|---|
| `release-signing` | `MINISIGN_SECRET_KEY`, `MINISIGN_PASSWORD` (release key); `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` (release Android keystore) | tags matching `v*` only | maintainer, required |
| `dev-signing` | same names (dev key); the same three `ANDROID_*` names (dev Android keystore, a separate key from the release one) | branch `main` only | none |

Only the `sign` jobs name an environment, and the deployment rules refuse runs from any other ref,
pull requests included.

**Tag ruleset.** `.github/rulesets/release-tags.json` is a GitHub ruleset that blocks creating,
moving and deleting `v*` tags for everyone except repository admins, so the maintainer can still
tag and delete a failed release's tag. It is a repository setting, inert until the maintainer
applies it once:

```sh
gh api repos/madesroches/fontaine/rulesets --input .github/rulesets/release-tags.json
```

Until the keys are bootstrapped, the four files under `rust/fontaine/keys/` hold a placeholder
comment, every verification fails with "no key for this channel", and the signing jobs fail their
post-sign check, so nothing can be published.

**Bootstrap.** For each channel, with the stock minisign CLI, run
`minisign -G -p <channel>.pub -s <channel>.key`. Commit the `.pub` file over both
`rust/fontaine/keys/<channel>.pub` and `rust/fontaine/keys/<channel>.signing.pub`, put the key
file's content and its password into that channel's environment secrets, then move the secret key
to an encrypted offline backup and delete the working copy. The two channels must use different
keys. Never generate production keys in CI or with an agent.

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
