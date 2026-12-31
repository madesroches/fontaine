# Platforms and Releases Design

Part of the Fontaine design; the master plan `tasks/fontaine_harness_plan.md` holds the Phase Tracker, workspace layout and `## Decisions`.

## Platforms and directories

v1 supports **Linux and Windows**; platform-specific compile, lint and test coverage runs on both
OSes (`ubuntu-latest`, `windows-latest`); macOS has no prebuilt build and is not tested; only pg2 clippy/rustdoc and the
fixture-eval steps are Linux-only (the pg2 tests run nightly in `pg2.yml`). Off Windows there is one command shell for every command Fontaine runs — the `shell` tool,
`monitor`, hook commands, the status line, `!` lines and `shell`-backed skill lines — and startup
discovers it once: `FONTAINE_SHELL_PATH` when set (it must name a file whose lowercased file stem is
`bash` or `sh`, else a startup error, exit 2, as for `FONTAINE_GIT_BASH_PATH`), otherwise the first
`bash` that is a file in the startup `PATH` as an absolute path (entries without a root are skipped,
and `[env]` is never consulted), otherwise `sh`. A call sees the shell's name, `bash` or `sh`, as
`$0`, and the model-facing text names the shell in use. Running bash matches the shell analysis,
which has always parsed in bash mode: a fresh non-interactive `bash -c` with no rc files and no
`pipefail` (Claude Code's published reference sources the user's rc files; deviation recorded in
the master plan's Decisions). The `shell` tool's `run` (the `!` line path) is built on the same
`launch` as its own calls rather than on rig's hardcoded `sh`, and the `/memory` editor wrapper
keeps `sh -c` because it is the user's own launcher, not a model-run command.
Windows follows Claude Code: the `shell` tool (and hook
commands) run through **Git Bash** when Git for Windows is found (preferred, not a prerequisite: see the fallback table below), so the POSIX shell parser, Tier 0.5, rule matching and the `critical_deletions` walk apply unchanged. Discovery: locate `git.exe` on PATH (a scoop shim is followed once through its sibling `git.shim`; then the
standard Git for Windows install locations, then scoop's `apps\git\current` under `%SCOOP%` and `%SCOOP_GLOBAL%`), derive `<Git>\usr\bin` and `<Git>\bin`, and prepend both to the shell launcher's PATH
(rig-tools `Launcher::with_env`) so rig's `sh` resolves; `FONTAINE_GIT_BASH_PATH` overrides discovery
(Claude Code's `CLAUDE_CODE_GIT_BASH_PATH`); one that is not a Git Bash `bash.exe` is a startup error (exit 2). Hook commands use the same discovery.
Startup picks the Windows command shell from what it found:

| Git Bash | PowerShell | Result |
|---|---|---|
| found | any | `shell`, `monitor`, hooks, status line and `!` lines use Git Bash |
| not found | found | starts; PowerShell is the command shell (Claude Code: "If Git for Windows is not installed, Claude Code uses PowerShell as the shell tool instead") |
| not found | not found | exit 2: `no shell found: install Git for Windows, or set FONTAINE_GIT_BASH_PATH or FONTAINE_POWERSHELL_PATH` (a `FONTAINE_POWERSHELL_PATH` that is not a file is named instead of advised) |

 The command text reaches Git Bash's `sh` in the `FONTAINE_SH_COMMAND` environment variable, which `sh -c` evaluates, rather than on the Windows command line, where the MSYS runtime re-parses it and halves every `\\`; the command that was judged is then the one that runs. A separate Windows-only `powershell` tool (Claude name `PowerShell`) runs
commands in `pwsh.exe` (else `powershell.exe`, else System32's Windows PowerShell; `FONTAINE_POWERSHELL_PATH` overrides), started with
`-NoProfile -NonInteractive -OutputFormat Text -EncodedCommand`, so PowerShell parses exactly the judged text. It is registered only when an
interpreter is found (absence is not a startup error while Git Bash is found; with neither, startup fails), never pre-classifies (`Specifier::None`, outside the shell class), and
`critical::powershell` extends the `critical_deletions` fact to `Remove-Item` and its aliases with a token-level scan whose unreadable
cases add nothing and are judged by the guardian from the raw command. In the fallback `shell` and `monitor` are not registered (Claude Code: Monitor needs Git Bash on Windows), hook commands, the status line and `!` lines run in PowerShell through the same encoded invocation, the model-facing text names `powershell` where it would name `shell`, a subagent type that lists bare `shell` gets `powershell`, and skill `!` lines are reported as not run. Path handling (scope validator, protected paths, critical deletions) accepts drive
letters, UNC paths, MSYS-style `/c/...` argv paths (translated to drive paths before validation; an
untranslatable one is out of scope), compares case-insensitively, and resolves junctions and
symlinks. Critical deletions on Windows include drive roots and `%USERPROFILE%`. The containment probe
(Phase 4 step 6; Linux only, signals defined there) reports "not contained" on macOS and Windows; `--in-container` stays a manual assertion
that is never sufficient alone.

## Releases

semver 0.x, git tags `vX.Y.Z`. GitHub Releases carry prebuilt binaries for Linux and Windows
built by cargo-dist (exact-pinned version; workflow `.github/workflows/release.yml`, set up in Phase 4,
the first phase that produces a release); on Linux (Linux x86_64) dist's `shell` installer, `fontaine-installer.sh`, is attached to tagged releases (signed with the release key, sha256-verified, receipt for the updater), and on Windows x86_64 dist's `powershell` installer, `fontaine-installer.ps1`, is attached too (patched in CI with a sha256 check of the archive, which dist's script lacks, then signed with the release key); the dev channel has rewritten, signed copies of both at the stable `dev` release (see below); `cargo install --git https://github.com/madesroches/fontaine fontaine` also works. `fontaine-sdk` alone is published to crates.io, automatically, by the `publish-crate` job of `release.yml` through trusted publishing once the GitHub release is public. The
maintainer, or an agent the maintainer asks to cut the release, starts it by merging the release PR (version and dated changelog heading, prepared by `.github/scripts/release-prepare.sh`); `.github/workflows/release-tag.yml` then tags the merge commit with a GitHub App token, which runs `release.yml`. The release PR's `plan` and `package-crate` checks validate the notes, the archives and the crate before merge. Once the `Release` run succeeds, `.github/workflows/release-bump.yml` runs `.github/scripts/release-bump.sh X.Y.Z` on `main` and opens the pull request that carries the next minor version `X.(Y+1).0` in `rust/Cargo.toml`, `Cargo.lock` and the version quoted in `docs/terminal.md`, which auto-merges once the required checks pass.
`CHANGELOG.md` follows Keep a Changelog: entries accumulate under `## [Unreleased]`, which moves under
the version heading at release. The README install section lists the installers (the dev installers until the first tagged release), the manual archive and `cargo install --git`.

Archives carry the root `LICENSE`, `README.md` and `CHANGELOG.md` through `include`. The release
workflow stages the changelog into `rust/` so dist builds the release notes from the version's
section. A tag without that section fails in the `plan` job.

Every archive is signed. Fontaine owns one minisign key per channel: `release` (tagged releases)
and `dev` (the latest CI-passing build of `main`, published by `.github/workflows/dev.yml` as the
prerelease `dev-<run_number>` once the repository variable `FONTAINE_DEV_CHANNEL` is `enabled`; the long-lived prerelease `dev` holds the installers, the Android APK and their signatures, plus the unsigned `latest-dev.json` pointer, see below).
The public keys are in `rust/fontaine/keys/` and compiled into the verifier module Fontaine's update path will use (no self-update yet); the private keys exist
only as secrets of the `release-signing` (tags, no reviewer) and `dev-signing` (`main`)
GitHub Environments, which only the `sign` jobs name (`release-signing` is also named by `publish-crate`, which compiles nothing, and `release-tagging` holds the tagging App's key); each also holds that channel's Android keystore, a separate one per channel. The signed trusted comment binds channel,
asset name, version and commit. Publication is draft, verify, publish: `sign` signs after the
build jobs, `host` creates a draft release and uploads the unsigned `latest.json` pointer (tag and the
file names it just uploaded; the release channel of `fontaine update` reads it through
`releases/latest/download`), `verify-draft` downloads it and checks it, pointer required, with
`.github/scripts/release-verify.sh`, and only then does `publish` make it public, so a failure
leaves nothing public. The `fontaine` crate's `release_signature` module is the one Rust verifier
(for the updater and `fontaine update`); CI checks the archives with the upstream minisign CLI,
pinned and checksum-verified, and an ignored test proves the two agree on the CLI's output.
Key bootstrap, rotation and recovery are in `CONTRIBUTING.md`.

The dev channel has one stable address per installer and for the APK, `releases/download/dev/fontaine-installer.sh`,
`.../fontaine-installer.ps1` and `.../fontaine-android.apk`, assets of the long-lived prerelease `dev` (tag created once, never
moved). `dev-<n>` is immutable and has no installer. In `sign`, `.github/scripts/dev-installer.sh`
rewrites each of dist's installers (the mode follows the extension) to fetch the archives of its own
`dev-<n>` and to carry the dev version (`<base>-dev.<n>+<sha7>`) in `APP_VERSION` / `$app_version`, the
receipt and the usage text, failing on any text it does not recognise. The PowerShell installer then
goes through `.github/scripts/windows-installer.sh`, which inserts `Assert-ArchiveSha256`
(`.github/scripts/windows-installer-sha256.ps1`) and a call to it after the archive download, with
the digest from the archive's `.sha256` file; the anchors are matched with exact counts. The
results are signed with the dev key (`release-sign.sh dev-installer`, which requires both installers and the APK) and uploaded as the
`dev-installer` artifact, which `host` and `verify-draft` never see. The APK is built unsigned by
`build-android` (`android-unsigned-apk`, versionCode the dev run number) and given its Android
signature in `sign` from the dev keystore, which is not the release one. After `publish`, the
`stable-installer` job verifies them, parses the `.ps1`, skips unless its `dev-<n>` is the highest
published, replaces the six assets, uploads the `latest-dev.json` pointer (the `dev-<n>` tag and asset names, which `fontaine update` reads on the dev channel instead of the rate-limited API), both uploads retried by `.github/scripts/retry.sh` so one transient GitHub API error does not leave an installer missing, and byte-compares what users would download. On the release
channel `sign` runs the same patch before signing and uploads the patched `.ps1` as the
`windows-installer` artifact, which `host` copies over dist's stock one before creating the draft.

Directories come from the `dirs` crate: config dir = `dirs::config_dir()/fontaine` (Linux
`~/.config/fontaine`; macOS and Windows platform defaults, Windows under `%APPDATA%`), data dir =
`dirs::data_dir()/fontaine` (Linux `~/.local/share/fontaine`). `FONTAINE_CONFIG_DIR` and
`FONTAINE_DATA_DIR` override them and are what every test uses (temp dirs). Stored credentials live
at `<data dir>/credentials.toml`. **Owner-only** files — credentials, trust store, audit log,
session ledger, debug file — are mode 0600 on Unix and carry a current-user-only ACL on Windows.
