# Dependency Watch Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1074

## Overview

A weekly scheduled workflow runs one repo-owned script that asks crates.io for the newest stable
release of every exact-pinned workspace crate and files or updates a single tracking issue listing
the ones with something newer. It is an alert that starts a deliberate upgrade, never a PR.

## Current State

- `rust/Cargo.toml` `[workspace.dependencies]` (lines 25-145): 75 exact `=x.y.z` pins, 13 caret
  ranges (`clap`, `dirs`, `http`, `insta`, `postcard`, `schemars`, `serde`, `serde_json`,
  `tempfile`, `tokio`, `toml`, `url`, `uuid`) and five path-only `fontaine-*` entries. Entries come
  in three shapes — `name = "=1.2.3"`, `name = { version = "=1.2.3", features = [...] }`, and
  multi-line entries whose closing `] }` sits at column 0 (`windows-sys`, `opentelemetry-otlp`).
- `.github/dependabot.yml` sets `open-pull-requests-limit: 0` for both ecosystems and ignores
  `rig-*`: security updates arrive, version bumps never do. Nothing reports that a newer release of
  an exact pin exists.
- Script fixtures live in `ci.yml`'s Linux-only "Release signing" step (line 116, run on
  `runner.os == 'Linux'` when `code == 'true'`): `$scripts` is `$GITHUB_WORKSPACE/.github/scripts`,
  `$work` a mktemp dir, and `release-version.sh`, `release-prepare.sh`, `release-notes.sh`,
  `windows-installer.sh`, `dev-installer.sh` and `dist-version.sh` are each exercised against
  fixture trees there, with `cargo` stubbed on `PATH`.
- Workflow conventions: every `uses:` pinned to a 40-hex SHA with a version comment (enforced by
  `check-pinned-actions.sh` from `ci.yml`'s `changes` job), `GH_TOKEN: ${{ github.token }}` in
  `env`, and `update-e2e.yml` as the precedent for a sparse checkout of just what a job needs.
- Measured against crates.io today (2026-12-29, `GET /api/v1/crates/<name>` for all 75 pins): the
  response carries the whole `versions` array (`num`, `yanked`, `created_at`) and
  `crate.max_stable_version`. For all 75, the maximum non-yanked non-prerelease `num` equals
  `max_stable_version` once build metadata is dropped. 153 versions across the 75 are yanked.
  `toml_edit` publishes `0.25.22+spec-1.1.0` — build metadata that itself contains a hyphen — and
  `ndk-sys` `0.6.0+11769913`; `rig-*` publish `0.48.0-rc.3` and `rustls` `0.24.0-dev.4`
  prereleases. Exactly one exact pin has a newer stable release right now: `tokenizers`
  0.23.2 → 1.0.1, already open as #1038.
- No `docs/` page covers the dependency policy or CI. `CONTRIBUTING.md` `## Build and test` carries
  the Dependabot sentence, and its changelog rules put a new subject section such as
  `#### Build and release` in its alphabetical place; `CHANGELOG.md` `## [Unreleased]` `### Added`
  has no `#### Build and release` yet (the one in Unreleased sits under `### Changed`);
  `tasks/fontaine_harness_plan.md` `### Workspace layout` is the map of `.github/`.

## Design

### `.github/scripts/dep-updates.sh`

Bash in the style of `release-version.sh` (`set -euo pipefail`, a header comment stating the
contract, no Rust toolchain), using only `awk`, `sed`, `jq`, `curl` and `gh`.

`dep-updates.sh [--manifest PATH]` — default `$(dirname "$0")/../../rust/Cargo.toml`. Exit 0 on
success, 1 on a hard failure, 2 on a bad invocation.

1. **Read the pins.** `awk` over the `[workspace.dependencies]` table, stopping at the next `^[`:
   an entry is a column-0 line matching `^[A-Za-z0-9_-]+[[:space:]]*=`. Indented continuation
   lines and the column-0 `] }` closing a feature list are not entries. A
   `[workspace.dependencies.<name>]` sub-table is a hard failure. Per entry the version is either
   the bare `"=X.Y.Z"` or `{ ... version = "=X.Y.Z" ... }` on that line: an exact pin is kept, a
   path-only or non-`=` spec is skipped. A trailing CR is stripped from each line, so a CRLF
   checkout (`rust/Cargo.toml` can carry CRLF on Windows; `release-version.sh` does the same).
   These are hard failures so no pin can vanish silently:
   an exact pin that is not `=X.Y.Z`, a duplicate crate name, zero exact pins found, or a
   watch-list crate that is no longer an exact pin. Output: `crate version` pairs.

2. **Classify.** One array in the script is the watch list: `crate group` pairs for the 31 core
   crates, in six groups (`agent`, `shell`, `scanner`, `tls`, `integrity`, `tui`):

   | group | crates |
   |---|---|
   | `agent` | `rig-core`, `rig-agent`, `rig-tools`, `rig-memory`, `rig-rmcp`, `rig-reqwest`, `rig-cassette`, `rmcp`, `agent-client-protocol-schema`, `agent-client-protocol` |
   | `shell` | `rune`, `gix`, `brush-parser` |
   | `scanner` | `candle-core`, `candle-nn`, `candle-transformers`, `tokenizers` |
   | `tls` | `iroh`, `reqwest`, `rustls`, `tokio-rustls`, `webpki-root-certs`, `rcgen` |
   | `integrity` | `sha2`, `serde_jcs`, `minisign-verify`, `tar`, `zip`, `lzma-rs` |
   | `tui` | `ratatui`, `crossterm` |

   Every other exact pin is "other". Widening or narrowing the list is a one-line edit.

3. **Ask crates.io.** One request per exact pin, in manifest order, spaced by
   `DEP_WATCH_DELAY_SECONDS` (default 1; the tests set 0 so fixtures stay fast):
   `curl --proto '=https' --tlsv1.2 --retry 3 --retry-all-errors -fsSL -H "User-Agent: fontaine-dependency-watch (https://github.com/madesroches/fontaine)" "https://crates.io/api/v1/crates/$crate" | jq ...`.
   A curl failure, a jq error, no non-yanked stable version, or the newest computed version
   disagreeing with `crate.max_stable_version` (both compared without build metadata) is a hard
   failure — the last is the tripwire for a crates.io list truncation that would otherwise show up
   as silence.
   - The newest release is computed from `versions`: drop the `+...` build metadata **first**, then
     reject a remaining `-` (a prerelease), reject `yanked == true`, order the rest by numeric
     `(major, minor, patch)`, take the max. The published `num` is kept for display, `created_at`
     cut to its date.
   - A crate is newer when the latest comparable version exceeds the pin's; `bump` is the first
     differing component (`major`, `minor` or `patch`).

4. **Render the body** (markdown, to a temp file):
   - first line, a hidden marker: `<!-- dep-watch core=<comma-separated core crates with a newer release> -->`;
   - `_Checked <YYYY-MM-DD> by the Dependency watch workflow (`.github/workflows/deps.yml`, `.github/scripts/dep-updates.sh`)._`;
   - `## Core crates`: a table of the core pins with a newer release, `crate | group | pinned |
     latest | bump | latest released`, ordered by the script's group order then crate name, or one
     line saying none has a newer release;
   - `## Coupling notes`: the four fixed bullets — the seven `rig-*` crates move as one version and
     a rig bump touching the agent loop needs the cassettes re-recorded with live provider keys
     (`RIG_PROVIDER_TEST_MODE=record cargo test -p fontaine --test cassettes`, a human step);
     `agent-client-protocol` and `agent-client-protocol-schema` move together; `candle-*` and
     `tokenizers` move together for the pg2 scanner; `rustls`, `tokio-rustls`, `rcgen` and
     `webpki-root-certs` are one TLS set;
   - `## Other exact pins`: the same table for non-core exact pins with a newer release, without the
     group column, or one line saying none.

   For a core-set change, render the comment body to its own temp file `<comment-tmp>`: the added
   and dropped crate names plus the current core rows.

5. **Deliver.** `gh issue list --state open --search 'in:title "Dependency upgrades available"' --json number,title,body --limit 50`
   (plus `--repo "$GITHUB_REPOSITORY"` when that is set, so a local run can rely on gh's own repo
   inference); take the open issue whose title is exactly `Dependency upgrades available`.
   - Nothing newer in either class and no issue: print the report, create nothing, exit 0.
   - No issue: `gh issue create --title "Dependency upgrades available" --label dependencies --body-file <tmp>`, no comment.
   - Issue found: compare the marker's core set with the new one. `gh issue edit <n> --body-file <tmp>`
     always (its date line is the liveness signal and an edit notifies nobody); when the core set
     differs — a crate added or no longer newer — one `gh issue comment <n> --body-file <comment-tmp>`.
     A missing marker reads as an empty previous set.
   - The body always goes through `--body-file`, never `--body`.

6. The rendered body is printed to stdout before delivery, so the run log shows the report.

### `.github/workflows/deps.yml`

- `name: Dependency watch`; top-level `permissions: contents: read`; `on: schedule: cron: "41 4 * * 1"`
  (weekly, UTC) and `workflow_dispatch`; `concurrency: group: deps-watch, cancel-in-progress: false`
  so an overlapping dispatch cannot race the issue writes.
- One job `watch` on `ubuntu-latest`, `permissions: contents: read, issues: write`, `env: GH_TOKEN: ${{ github.token }}`.
- Steps: pinned `actions/checkout` with `persist-credentials: false` and a sparse checkout of
  `rust/Cargo.toml` and `.github/scripts` (as `update-e2e.yml` does), then
  `.github/scripts/dep-updates.sh`. No other `uses:`.

## Implementation Steps

1. `.github/scripts/dep-updates.sh` (new, executable): manifest parser, watch list, crates.io
   lookup, version comparison, report rendering, `gh` delivery.
2. `.github/workflows/deps.yml` (new) as designed.
3. `.github/workflows/ci.yml`: append the Dependency watch fixture section to the "Release signing"
   step (see Testing Strategy).
4. `tasks/fontaine_harness_plan.md`: add the dated line at the end of `## Decisions` >
   `### Build and release` — newer releases of exact pins are reported weekly in a repo-filed
   tracking issue, never an automatic PR, reason: exact pins are deliberate and the alert exists to
   start the upgrade plan (narrows the Dependabot `open-pull-requests-limit: 0` stance) — and add
   `deps.yml` and `dep-updates.sh` to the `### Workspace layout` list.
5. `CONTRIBUTING.md`: one paragraph in `## Build and test` beside the Dependabot sentence pointing
   at the tracking issue as the place upgrades start.
6. `CHANGELOG.md`: create `#### Build and release` under `## [Unreleased]` `### Added` in its
   alphabetical place, and add one entry there.
7. Run the fixture section locally, then a live pass of the script with `gh` stubbed on `PATH` so no
   issue is touched.

## Files to Modify

- `.github/scripts/dep-updates.sh` (new)
- `.github/workflows/deps.yml` (new)
- `.github/workflows/ci.yml`
- `CONTRIBUTING.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md`

## Trade-offs

- **crates.io API per crate, not the sparse index**: the index gives versions but no
  `max_stable_version` or release date, and needs a path-mangled URL per crate anyway. One API
  request per crate returns `versions` with `yanked` and `created_at`; 75 at 1/s is under two
  minutes.
- **One tracking issue plus comments, not a new issue per week or a PR**: no issue churn, and the
  comment is what re-notifies when the core set changes.
- **Computing the newest stable from `versions` rather than trusting `max_stable_version`**: the
  yanked and prerelease rules stay ours and testable; the field is kept as a cross-check.
- **Bash + jq, not a Rust binary**: the CI scripts are bash and their fixtures already run in the
  "Release signing" step; a binary would need the Rust toolchain in the watch job.

## Decisions

- The tracking issue is created only when a crate has a newer release; a first run with nothing
  to report files nothing.
- The report is grouped by the six watch groups (the issue's core-crate grouping table); the four
  coupling notes sit below the core table as fixed prose.

## Documentation

`CONTRIBUTING.md`, `CHANGELOG.md` and the master plan (Decisions + workspace layout). No `docs/`
page describes CI or the dependency policy, so none changes.

## Testing Strategy

Fixture cases appended to `ci.yml`'s "Release signing" step after the `release-notes.sh` block,
written like the `release-version.sh` cases: a `dep` subshell with a fixture `rust/Cargo.toml`
that pins all 31 watch-list crates exactly, plus a caret pin, a path dep, a multi-line entry and
any non-core exact pins, with an API JSON fixture for every exact pin it holds, a stub
`curl` (records the URL, prints `$work/depwatch/api/<crate>.json`, exits 22 when the fixture is
missing) and a stub `gh` (records `"$@"` and copies each `--body-file` into `$work/depwatch/bodies/`;
its `issue list` prints a fixture) ahead of the real commands on `PATH`, `DEP_WATCH_DELAY_SECONDS=0`,
and `GITHUB_REPOSITORY=o/r`. Each case asserts on stdout, the recorded `gh` calls and the captured
bodies:

1. build metadata ignored: pinned `=0.25.22` against `0.25.22+spec-1.1.0` (a hyphen inside the
   metadata) is not newer; `1.0.1+meta` compares as `1.0.1`.
2. yanked skipped: a newer yanked release is not picked; the newest non-yanked one is.
3. pre-release ignored: a newer `-rc` release is not picked.
4. core vs. other split: a core and a non-core crate with newer releases land in their own tables,
   the core row carrying its group.
5. no change ⇒ no comment: the `issue list` fixture carries the same marker ⇒ `issue edit`, no
   `issue comment`.
6. core set grows ⇒ exactly one comment naming the added crate.
7. first run: no issue ⇒ `issue create` with title, `--label dependencies`, the body, no comment;
   nothing newer and no issue ⇒ no `issue create`.
8. coupling notes present in the body.
9. hard failures exit 1 and make no `gh` write: curl failure, no stable version in the response,
   `max_stable_version` disagreeing with `versions`, malformed exact pin, watch-list crate missing
   from the manifest. Each bad manifest is a mutation of the baseline above.
10. CRLF line endings in the manifest: the same pins parse with identical output and exit 0.

Every case is unit-level against fixtures; nothing reaches crates.io or GitHub. `deps.yml` has no
automated coverage — `check-pinned-actions.sh` covers its one `uses:` and the rest is the GitHub
scheduler's.

## Manual Verification

After the merge, once (needs the repository's `issues: write` token and the scheduler, which no
test can reach):

1. `gh workflow run deps.yml`, then `gh run watch` — expect a green run and a new issue titled
   `Dependency upgrades available`, labelled `dependencies`, whose core table lists the crates
   newer than their pins (today: `tokenizers` 0.23.2 → 1.0.1, bump `major`), with the four coupling
   notes and the other-pins section.
2. `gh workflow run deps.yml` again — expect a green run, the same issue rewritten, and no new
   comment.
