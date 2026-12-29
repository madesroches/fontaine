# Upgrade Outdated Workspace Dependencies Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1075

## Overview
Refresh `rust/Cargo.toml`'s `[workspace.dependencies]` against crates.io and the lockfile as the
2026-12-29 survey found: bump eight exact pins (two of them coupled pairs, a third with a coupled
macro crate) and run a full `cargo update` so the lockfile-only movers come along. Nothing in the
list is a breaking API change, and `tokenizers` 0.23.2 → 1.0.1 stays out (issue #1038).

## Current State
- `cargo update --dry-run --verbose` from `rust/` (re-confirmed 2026-12-29) lists exactly:
  `agent-client-protocol` 5.9.0 → 5.10.0, `agent-client-protocol-derive` 5.9.0 → 5.10.0,
  `agent-client-protocol-schema` 1.25.0 → 1.26.1, `async-trait` 0.1.92 → 0.1.95,
  `data-encoding` 2.11.1 → 2.12.0, `data-encoding-macro` 0.1.21 → 0.1.22,
  `data-encoding-macro-internal` 0.1.19 → 0.1.20, `generic-array` 0.14.7 → 0.14.9,
  `jsonschema` 0.67.0 → 0.68.0, `matchit` 0.8.4 → 0.8.6, `reqwest` 0.13.5 → 0.13.6,
  `rmcp` 3.16.0 → 3.17.1, `rmcp-macros` 3.16.0 → 3.17.1, `zip` 9.10.0 → 9.10.1,
  `tokenizers` 0.23.2 → 1.0.1.
- The workspace pins every one of those except the six pure-transitive crates
  (`agent-client-protocol-derive`, `data-encoding-macro`, `data-encoding-macro-internal`,
  `generic-array`, `matchit`, `rmcp-macros`) exactly in `rust/Cargo.toml`
  `[workspace.dependencies]` (lines 32–130).
- `agent-client-protocol` 5.10.0 depends on `agent-client-protocol-schema =1.26.1` exactly, so the
  pair moves together (the comment at `rust/Cargo.toml:69-71` says so).
- `rmcp` 3.17.1 is inside `rig-rmcp` 0.47.2's `rmcp ^3.9` requirement; `rmcp-macros` 3.17.1 is
  `rmcp`'s own dependency and moves in the lockfile.
- `generic-array` and `matchit` are blocked at their current versions: `crypto-common` 0.1.7
  requires `generic-array =0.14.7` and `axum` 0.8.9 requires `matchit =0.8.4`, and neither parent
  moves in this refresh, so `cargo update` cannot land 0.14.9 or 0.8.6.
- `data-encoding-macro` (and the `data-encoding-macro-internal` it depends on) are reached through
  `iroh-base` → `data-encoding-macro`; the full `cargo update` refreshes them independently of the
  `data-encoding` bump.
- `jsonschema` is a dev-dependency of `fontaine` only, used by
  `rust/fontaine/tests/{account_usage_headless,afk,goal_headless,headless_contract,usage_limit_headless}.rs`
  via `jsonschema::validator_for`.
- `async-trait` is a workspace dependency of `fontaine-sdk` and `fontaine-tui`;
  `reqwest` of `fontaine`, `fontaine-sdk`, `fontaine-evals`; `zip`, `rmcp`,
  `agent-client-protocol`/`-schema` of `fontaine`; `data-encoding` of `fontaine-remote`.
- `rust/deny.toml` gates licenses, advisories and sources; `cargo deny check` runs in CI.
  `psm` is at 0.1.24 and `ar_archive_writer` is absent from `rust/Cargo.lock` today, and must
  stay that way (its license is not on the allow list).

## Design
Edit the version strings in `rust/Cargo.toml`, keeping every pin exact and every feature list
unchanged:

| Crate | From | To |
|---|---|---|
| agent-client-protocol | =5.9.0 | =5.10.0 |
| agent-client-protocol-schema | =1.25.0 | =1.26.1 |
| rmcp | =3.16.0 | =3.17.1 |
| reqwest | =0.13.5 | =0.13.6 |
| zip | =9.10.0 | =9.10.1 |
| async-trait | =0.1.92 | =0.1.95 |
| data-encoding | =2.11.1 | =2.12.0 |
| jsonschema | =0.67.0 | =0.68.0 |

Then run a plain `cargo update` from `rust/` so the lockfile-only movers
(`agent-client-protocol-derive`, `rmcp-macros`, `data-encoding-macro`, `data-encoding-macro-internal`)
land too, and any other caret-ranged entry the index has moved within its existing requirement.
`cargo update --dry-run --verbose` afterwards is expected to list only `generic-array` 0.14.7 →
0.14.9 and `matchit` 0.8.4 → 0.8.6, blocked by their parents' exact requirements, plus the
`tokenizers` 0.23.2 → 1.0.1 availability row of the intentional out-of-scope pin; any other eligible
package update means the refresh is incomplete.
Caret floors in `Cargo.toml` are not raised and no new feature flags are added.

`tokenizers` stays at `=0.23.2` and `rig-*` stays at `=0.47.2` (nothing newer exists); the issue's
"left out on purpose" list is taken as given.

Failure rule (same as the previous dependency PR): if a bump produces a compile error, a new
clippy lint, a changed snapshot or a `cargo deny` failure that is not a trivial fix, revert that
one crate to its old pin, record it in the plan's Decisions, and leave it for a follow-up issue.
A bump that changes behavior covered by a test (e.g. `jsonschema` validator messages, `reqwest`
or `rmcp` wire behavior) is accepted only if the change is cosmetic and the snapshot update is
reviewed, never by loosening an assertion.

## Implementation Steps
1. Edit the eight version strings in `rust/Cargo.toml` per the table. Keep the comment above the
   `agent-client-protocol-schema` pair (it still describes the coupling).
2. From `rust/`: `cargo update` (full refresh). Inspect `git diff --stat Cargo.lock` and the new
   entries for unexpected crates: confirm `psm` stays 0.1.24, `ar_archive_writer` stays absent,
   `tokenizers` stays 0.23.2, the rig family stays 0.47.2, and `generic-array` stays 0.14.7 with
   `matchit` staying 0.8.4 (both blocked by their parents). If `cargo update` moved
   `psm`, `cargo update -p psm --precise 0.1.24`.
3. Run the issue's check list from `rust/`: `cargo fmt --check`,
   `cargo clippy --all-targets -- -D warnings`, `cargo test --no-run`,
   `../.github/scripts/check-examples-fresh.sh`, `cargo nextest run`, `cargo test --doc`,
   `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`, `cargo deny check`, and
   `cargo check --features fontaine/pg2`.
4. Fix or revert per the Design's failure rule; record any reverted crate in the plan's Decisions.
5. `CHANGELOG.md` `[Unreleased]` > `Changed`: one line listing the notable runtime bumps
   (rmcp 3.17.1, agent-client-protocol 5.10 / schema 1.26.1, reqwest 0.13.6, zip 9.10.1,
   jsonschema 0.68) "(#1075)".

## Files to Modify
- `rust/Cargo.toml`
- `rust/Cargo.lock`
- `CHANGELOG.md`
- Source or snapshot files only if a bump requires a trivial fix (e.g. a `jsonschema` dev-test
  API adjustment).

## Trade-offs
- **Bump `tokenizers` here too vs. leave it.** Left alone: the issue puts the 1.0 breaking change
  in #1038 and the pg2 scanner is not built in the default feature set, so pulling it in would
  broaden the PR into an untestable-by-default area.

## Decisions
- Implementation: The current crates.io index now offers `psm` 0.1.32 (which adds `ar_archive_writer`) and `email_address` 0.3.1 (which adds Diesel); retained `psm` 0.1.24 with the plan's precise rollback to preserve the license invariant, while keeping the remaining full-update transitive refresh after all checks passed.

## Documentation
No `docs/` page names these versions. `CHANGELOG.md` only.

## Testing Strategy
No new tests: this is a dependency refresh with no product behavior change (no new API surface is
called by Fontaine's own code — `jsonschema` is used only through `jsonschema::validator_for` in
dev tests, `data-encoding` only through its `BASE32_NOPAD`/`BASE64`/`HEX` constants, and the
`rmcp`/`agent-client-protocol`/`reqwest`/`zip` bumps are patch/minor within the pinned
requirements). The existing suite is the verification: it covers MCP (`rmcp`),
ACP (`agent-client-protocol` client/server, test-only), provider HTTP (`reqwest` via wiremock and
rig's test transports), archive extraction (`zip`), remote transport (`data-encoding` in
`fontaine-remote`), and the headless JSON-schema contract tests (`jsonschema`). `cargo deny check`
covers licenses and advisories of the refreshed graph, `cargo check --features fontaine/pg2` covers
the nightly-feature build, and the doc build with `-D warnings` covers the new crate versions'
rustdoc output.

## Open Questions
None that the code can settle; any compile or check failure is handled by the failure rule above.
