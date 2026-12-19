# Breaking Workspace Dependency Upgrades Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/920

## Overview
Second half of #920. The semver-compatible table shipped in #924 (plan:
`tasks/completed/920_dependency_upgrades_plan.md`) and the caret-crate lockfile refresh in #962.
This plan takes the issue's **breaking** table: each crate is bumped to its latest release,
the code it breaks is adapted, and any crate whose bump cannot be finished cleanly in this PR is
reverted to its current pin and left for a follow-up. It also picks up the semver-compatible
releases that appeared since #924 (rmcp 3.16, zip 9.10, toml_edit 0.25.22, jni 0.22.5,
android-activity 0.6.2). The PR says "Part of #920" unless every row of the breaking table lands.

## Current State
`rust/Cargo.toml` `[workspace.dependencies]` exact-pins every pre-1.0 crate (master plan
Decisions, 2026-10-21 policy, enforcement amended 2026-12-18 #946). `cargo update --dry-run
--verbose` (from `rust/`, 2026-12-18) reports these pins behind crates.io:

| Crate | Pin | Latest | Users |
|---|---|---|---|
| rig-core / -agent / -reqwest / -memory / -tools / -rmcp / -cassette | =0.46.0 | 0.47.2 | ~190 files across `fontaine-sdk`, `fontaine`, `fontaine-tui` |
| micromegas-tracing / -telemetry-sink / -transit | =0.33.0 | 0.34.0 | `fontaine/src/telemetry/{micromegas,mod}.rs`, `fontaine/tests/telemetry_micromegas.rs` |
| jiff | =0.2.46 | 1.1.1 | ~11 files in `fontaine-sdk`, `fontaine-tui/src/statusbar.rs` |
| gix | =0.90.0 | 0.91.0 | `fontaine-sdk/src/core/{trust,git,git_fast_path,git_head,ledger}.rs`, `fontaine-sdk/src/core/project_env/{sample,tests}.rs` |
| windows-sys | =0.61.2 | 0.101.0 | `fontaine-sdk` `cfg(windows)` code (job objects, ACLs) |
| jsonschema | =0.59.0 | 0.66.1 | `fontaine` tests only (`*_headless.rs`, `headless_contract.rs`, `afk.rs`) |
| htmd | =0.6.1 | 0.8.0 | `fontaine-sdk/src/tools/webfetch.rs:195` |
| brush-parser | =0.4.0 | 0.5.0 | `fontaine-sdk/src/tools/{preclassify,shell_edit}.rs` |
| minisign | =0.10.1 | 0.11.0 | `fontaine` tests only (`release_signature.rs` test module, `tests/update_{auto,cmd}.rs`) |
| serde_jcs | =0.2.0 | 1.0.0 | `fontaine-sdk/src/core/digest.rs:21` (`jcs`, frozen output) |
| lsp-types | =0.95.1 | 0.97.0 | `fontaine-sdk/src/tools/lsp/*` |
| qrcode | =0.14.1 | 0.15.0 | `fontaine-tui/src/qr.rs`, `fontaine-android/src/scan.rs` (tests) |
| dear-imgui-sys | =0.22.0 | 0.24.0 | `fontaine-android` (Android + host-tested ImGui layer) |

Coupling, checked against crates.io dependency metadata (2026-12-18):
- `rig-rmcp 0.47.2` requires `rig-core ^0.47.2` and `rmcp ^3.9`; `rig-cassette 0.47.2` requires
  `rig-core ^0.47.2`. The seven rig crates move as one.
- `micromegas-telemetry-sink 0.34.0` requires `micromegas-{tracing,transit} ^0.34.0`; the three
  move as one.
- `async-lsp 0.2.4` (latest) requires `lsp-types ^0.95.0`, and Fontaine passes `lsp_types` values
  through `async-lsp`'s typed requests. **lsp-types cannot move until async-lsp does.**
- `agent-client-protocol 5.9.0` (latest) pins `agent-client-protocol-schema =1.25.0`, so the
  schema's 1.26.0 is not reachable either.
- `cache_wire::AUTOMATIC_UPSTREAMS` (`fontaine-sdk/src/core/providers/cache_wire.rs:18`) copies a
  private rig list; `rig_refuses_a_long_retention_on_exactly_the_copied_upstreams` fails when rig's
  list drifts (issue comment, #943).
- `digest::jcs` output is stored (audit `args_digest`, MCP server approval digests) and is frozen:
  a changed byte invalidates records on disk.
- brush-parser backs the shell pre-classifier, whose soundness property is pinned by the golden
  adversarial set in `rust/fontaine-sdk/tests/preclassify.rs` (`tasks/design/testing.md`).

## Design
One crate group per commit, in the order of the Implementation Steps, so a group that has to be
reverted drops out as one commit and the rest of the PR stands. Every pin stays exact; feature
lists stay unchanged unless the new release renamed a feature (then map it 1:1 and say so in the
commit).

**Accept/revert rule.** A group lands if, after adapting call sites, the full CI gate set
passes with no test assertion loosened and no snapshot changed beyond a reviewed cosmetic
difference. A group is reverted (and recorded in `## Decisions` with the reason) when any of:
- it needs a human step this run cannot take (live cassette re-recording, an Android device);
- it changes behavior a test pins and the change is not cosmetic;
- the adaptation would redesign a Fontaine module rather than follow a renamed or reshaped API.

**Per-group constraints.**
- **rig family.** Bump all seven together. Replay cassettes must still pass without re-recording;
  if the 0.47 wire format breaks replay, revert the group (re-recording is a human step). Re-check
  `AUTOMATIC_UPSTREAMS` against rig 0.47's list and update the copy if the drift test says so.
  Plan Decisions lines that cite rig-agent 0.46 / rig-rmcp 0.46 API limits (e.g. #34, #613) stay
  as dated history; if 0.47 lifts one of those limits, note it in the PR body, do not act on it.
- **serde_jcs 1.0.** Lands only if `jcs` output is byte-identical: the `digest.rs` tests
  `floats_and_large_integers_separate_the_rules`, `astral_and_high_bmp_keys_sort_differently` and
  `the_rules_agree_on_ordinary_values` are the byte pin and must pass unchanged. Add the missing
  cases to `the_rules_agree_on_ordinary_values` (fractional floats such as 0.1, exponent-form
  numbers 1e21 and 1e-7, escapes of `"`, `\`, tab, `\u001f` and U+2028), committed on serde_jcs
  0.2 **before** the bump.
- **brush-parser 0.5.** The golden adversarial set and both parser users' tests must pass
  unchanged; any input that used to fall through to the guardian must still fall through.
- **jiff 1.x.** Preserve the `tzdb-*` feature set's meaning (system tz with bundled fallback;
  `tzdb-bundle-always` in the SDK's dev-dependency line). Timestamp formats written to disk or
  shown in snapshots must not change.
- **htmd 0.8.** `html_becomes_markdown` in `fontaine-sdk/tests/webfetch.rs` must pass unchanged
  (assertions not loosened).
- **windows-sys 0.101.** Verified by the Windows cross-clippy locally and by the `check` job's `windows-latest` run in CI; same behavior, new paths.
- **dear-imgui-sys 0.24.** Lands if the host-tested ImGui layer and the Android build in CI
  pass; no on-device check in this run.
- **lsp-types, agent-client-protocol-schema 1.26.** Not bumped: blocked by `async-lsp` and
  `agent-client-protocol` pins (see Current State).

Out of scope: `tokenizers` 1.0 (pg2 scanner; not in the issue — open a follow-up issue only if the
maintainer wants it), caret floors.

## Implementation Steps
1. **Semver drift.** `rmcp =3.16.0`, `zip =9.10.0`, `toml_edit =0.25.22`, `jni =0.22.5`,
   `android-activity =0.6.2`; `cargo update -p` each (`cargo update -p jni@0.22.4` for jni: Cargo.lock also holds jni 0.21.1).
2. **Extended jcs pin.** Add the cases above to `digest.rs` and commit them on serde_jcs 0.2 with
   the suite green; the `serde_jcs =1.0.0` bump is a separate commit with those tests unchanged.
3. **Small leaf bumps**, one commit each, adapting call sites: `serde_jcs =1.0.0`,
   `minisign =0.11.0` (test call sites), `jsonschema =0.66.1` (test validators), `qrcode =0.15.0`,
   `htmd =0.8.0`, `gix =0.91.0` (`trust.rs`, `git.rs`, `git_fast_path.rs`, `git_head.rs`, `ledger.rs`,
   `project_env/{sample,tests}.rs`), `windows-sys =0.101.0` (plus
   `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`),
   `dear-imgui-sys =0.24.0`.
4. **brush-parser =0.5.0**: adapt `preclassify.rs` and `shell_edit.rs`; run
   `cargo nextest run -p fontaine-sdk --test preclassify` and the shell-edit tests.
5. **jiff =1.1.1**: adapt the 11 users.
6. **micromegas =0.34.0** (three crates): adapt `telemetry/micromegas.rs`, `telemetry/mod.rs`,
   `tests/telemetry_micromegas.rs`.
7. **rig family =0.47.2** (seven crates): adapt the SDK, `fontaine`, `fontaine-tui`; run
   `cargo test -p fontaine --test cassettes` in replay mode; re-check `AUTOMATIC_UPSTREAMS`.
8. Full gate set from `rust/` (AGENTS.md "Essential Commands"): fmt, clippy, `cargo test
   --no-run`, `../.github/scripts/check-examples-fresh.sh`, `cargo nextest run`, `cargo test
   --doc`, rustdoc with `-D warnings`, `cargo deny check`, the three evals (two `--guardian fixture`, one `--guardian none`), the pg2
   clippy/rustdoc, and the Windows cross-clippy. The local set cannot compile the Android-only
   layer, run the SDK compat suite or run the tests on Windows: the PR's `Android`
   (`.github/workflows/android.yml`, cargo ndk clippy + APK) and `sdk-compat` CI jobs gate the
   jni/android-activity/dear-imgui-sys and rig/rmcp commits respectively, and the `check` job's
   `windows-latest` run gates every group; a red run there means reverting that group's commit.
9. Apply the accept/revert rule to each group; record every revert in `## Decisions`. Attribute a
   full-gate failure by bisecting the per-group commits (`git bisect` or checking out each group
   commit in order) and apply the rule to the first group commit that turns it red — never fix
   forward by accepting a changed snapshot or loosening an assertion. A Windows-only failure is
   attributed by checking that CI job's results on the group commits in order (e.g. pushing the
   group commits stepwise).
10. `CHANGELOG.md` `[Unreleased]` > `Changed`: one line naming the landed runtime bumps "(#920)".
   If the rig group lands, also add a `**Breaking for SDK embedders:**` line: `fontaine_sdk::ToolExecutionError`
   now comes from rig-core 0.47, so embedders depending on rig-core directly must move to 0.47 or
   use the re-export.

## Files to Modify
- `rust/Cargo.toml`, `rust/Cargo.lock`, `CHANGELOG.md`
- `rust/fontaine-sdk/src/core/digest.rs` (extended pin cases; serde_jcs call site if its API changed)
- Call sites per group listed in Current State's table
- `rust/fontaine-sdk/src/core/providers/cache_wire.rs` (only if rig's list moved)
- `tasks/design/research-findings.md` (~lines 251 and 258: micromegas pin, if that group lands)
- `rust/deny.toml` only to remove now-unused entries; never to loosen license or advisory policy

## Trade-offs
- **One PR with per-group commits vs. one PR per group.** The issue suggests separate PRs. One PR
  with one commit per group keeps review in one place and lets a failing group drop out as one
  revert; the cost is a larger diff. Groups that need human steps are deferred either way.

## Decisions
- 2026-12-18 AFK: The semver-compatible half of #920 already shipped (#924, #962); this plan
  covers only the breaking table plus the semver releases published since.
- 2026-12-18 AFK: `lsp-types` and `agent-client-protocol-schema` 1.26 are not bumped; their latest
  dependents (`async-lsp 0.2.4`, `agent-client-protocol 5.9.0`) pin the current versions.
- 2026-12-18 Implementation: the Windows cross-clippy cannot run locally (no mingw gcc for
  `aws-lc-sys`), so the windows-sys 0.101 code (`owner_only.rs`, `procgroup.rs`, the `core_common`
  test helper) was type-checked in a scratch crate on `x86_64-pc-windows-gnu`; the `windows-latest`
  CI job remains the gate.
- 2026-12-18 Implementation: jiff 1.x also makes `Timestamp` to `SystemTime` fallible, so the kimi
  reset time and the Retry-After date drop an out-of-range value instead of panicking.
- 2026-12-18 Reverted: the rig family stays at =0.46.0. rig 0.47.2 reshapes `HttpClientExt` (no
  generic body types; `transport.rs`), replaces `CompactionPolicy`/`Summarizer`/`CompactReason`
  with a new compaction API (`session.rs`, `context.rs`, `export.rs`) and removes `rig_tools::clip`
  and the `workspace` field and `fs::{place, resolve}` (`tools/*`), about 120 compile errors that
  amount to redesigning those modules rather than following renames. Not committed.
- 2026-12-18 Reverted: `rmcp` stays at =3.14.0 (the other four semver releases land). rmcp 3.16.0 turns
  `fontaine-sdk/tests/mcp_oauth.rs` `a_stored_token_is_sent_on_the_protocol_requests` and
  `an_expired_token_is_refreshed_before_it_is_sent` red (the protocol requests no longer carry the
  bearer token); both pass on 3.14.0, and a changed MCP auth path is not a cosmetic difference.

## Documentation
No `docs/` page names these versions. `CHANGELOG.md`, plus `tasks/design/research-findings.md` (~lines 251 and 258) updated to
micromegas 0.34.0 if that group lands.

## Testing Strategy
The existing suite is the verification for each group: rig (cassette replay, provider wiremock
tests, agent loop tests), micromegas (`telemetry_micromegas.rs`), jiff (schedule, usage-limit,
statusbar tests and snapshots), gix (unit tests in `trust.rs`, `git.rs`, `git_fast_path.rs`, `git_head.rs`, `ledger.rs`, `project_env/`, plus `fontaine-sdk/tests/{permissions_fast_edits,permissions_shell_edits,permissions,ledger,project_environment}.rs`), brush-parser (golden adversarial set in
`fontaine-sdk/tests/preclassify.rs`, shell-edit tests), htmd (`html_becomes_markdown`, unchanged), jsonschema
(headless contract tests), minisign (update tests), qrcode (TUI QR and Android scan tests),
windows-sys (Windows cross-clippy), dear-imgui-sys (host-tested ImGui layer, Android CI build).
serde_jcs: the three existing `digest.rs` pin tests pass unchanged, with the extended cases in
`the_rules_agree_on_ordinary_values`, because a serde_jcs change would silently
invalidate stored audit and MCP approval digests — the kind of failure no other test sees.
`cargo deny check` covers the licenses and advisories of the new graph.

## Manual Verification
None in this run. A landed dear-imgui-sys bump is worth a later on-device smoke of the Android
app (open, scan a ticket, attach), since the CI build cannot draw on a real GL surface.
