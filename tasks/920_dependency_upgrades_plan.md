# Upgrade Outdated Workspace Dependencies Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/920

## Overview
Bring `rust/Cargo.toml`'s `[workspace.dependencies]` up to date with crates.io. This plan ships
the issue's **semver-compatible** table (20 exact-pinned crates) plus a lockfile refresh in one
PR. The issue's **breaking** table (rig family, micromegas, jiff 1.x, gix, windows-sys,
jsonschema, htmd 0.7, brush-parser, minisign 0.11, serde_jcs, lsp-types, qrcode, dear-imgui-sys)
is out of scope here: the issue itself asks for separate PRs, and several need human steps
(rig 0.47 cassette re-recording) or device/cross-target checks. The PR links the issue as
"Part of #920", not "Closes", so it stays open for those.

## Current State
- `rust/Cargo.toml` `[workspace.dependencies]` pins pre-1.0 and selected crates exactly (`=x.y.z`);
  1.x crates use caret (master plan, Decisions > Build and release, 2026-10-21 dependency policy).
- `cargo update --dry-run --verbose` (from `rust/`, 2026-12-14) shows each pinned crate below as
  `Unchanged ... (available: ...)`, and about 226 lockfile entries that a plain `cargo update`
  would move within their existing requirements.
- Coupled pins, verified against crates.io dependency metadata:
  - `agent-client-protocol` 5.9.0 requires `agent-client-protocol-schema = "=1.25.0"` (5.6.1
    required `=1.22.0`); the comment at `rust/Cargo.toml:63-64` says the two move together.
  - `rig-rmcp` 0.46.0 requires `rmcp ^3.5`, so `rmcp =3.14.0` stays compatible with the current
    rig family.
- `rust/deny.toml` gates licenses, advisories and sources; `cargo deny check` runs in CI.
- Master plan Decisions mention specific versions only as dated history (e.g. the (#627) iroh
  1.4.1 line, the (#541) rmcp 3.9.0 line); those dated lines stay as written.

## Design
Edit the version strings in `rust/Cargo.toml`, keeping every pin exact and every feature list
unchanged:

| Crate | From | To |
|---|---|---|
| agent-client-protocol | =5.6.1 | =5.9.0 |
| agent-client-protocol-schema | =1.22.0 | =1.25.0 |
| rmcp | =3.9.0 | =3.14.0 |
| iroh | =1.4.1 | =1.7.0 |
| zip | =9.6.0 | =9.9.0 |
| rustls | =0.23.46 | =0.23.49 |
| rcgen | =0.14.10 | =0.14.12 |
| webpki-root-certs | =1.0.10 | =1.0.12 |
| tracing | =0.1.44 | =0.1.45 |
| tracing-subscriber | =0.3.23 | =0.3.24 |
| regex | =1.13.1 | =1.13.2 |
| globset | =0.4.20 | =0.4.22 |
| ignore | =0.4.33 | =0.4.35 |
| htmd | =0.6.0 | =0.6.1 |
| minisign | =0.10.0 | =0.10.1 |
| minisign-verify | =0.3.0 | =0.3.2 |
| sha2 | =0.11.1 | =0.11.3 |
| tar | =0.4.46 | =0.4.47 |
| toml_edit | =0.25.17 | =0.25.21 |
| yaml-rust2 | =0.13.0 | =0.13.2 |

The `minisign` bump is API-breaking for tests: in 0.10.1 `KeyPair::generate_unencrypted_keypair`
takes a `minisign::KeyAlgorithm` argument whose default is post-quantum SlhDsa. Pass
`minisign::KeyAlgorithm::Ed25519` (matching the shipped signing keys) at the three test-only call
sites: `rust/fontaine/src/release_signature.rs` (test module), `rust/fontaine/tests/update_auto.rs`
and `rust/fontaine/tests/update_cmd.rs`. minisign is a dev-dependency of `fontaine` only.

Then run `cargo update` from `rust/` to refresh `Cargo.lock` for the caret crates (clap, serde,
serde_json, postcard, url, http, prost, tokio, uuid and the transitive graph). Caret floors in
`Cargo.toml` are not raised: the lockfile already pins what builds, and raising floors would
only narrow what downstream embedders of `fontaine-sdk` may resolve. `psm` is held at 0.1.24
after the refresh so the `deny.toml` license allow list stays unchanged.

If any bump produces a compile error, a new clippy lint, a changed snapshot or a `cargo deny`
failure that is not a trivial fix, revert that one crate to its old pin, note it in the PR body,
and leave it for the follow-up. A bump that changes behavior covered by a test (e.g. `htmd`
output in webfetch snapshots, `ignore`/`globset` matching) is accepted only if the change is
cosmetic and the snapshot update is reviewed, never by loosening an assertion.

## Implementation Steps
1. Edit the 20 version strings in `rust/Cargo.toml` per the table, and pass
   `minisign::KeyAlgorithm::Ed25519` to `generate_unencrypted_keypair` at the three test call sites.
2. From `rust/`, `cargo update` (full refresh), then `cargo update -p psm --precise 0.1.24`;
   confirm `ar_archive_writer` is absent from `Cargo.lock`; inspect `git diff --stat Cargo.lock` for
   unexpected new crates (a new crate must still pass `cargo deny check`).
3. Run the CI gates from `rust/`: `cargo fmt --check`,
   `cargo clippy --all-targets -- -D warnings`, `cargo test`,
   `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`, `cargo deny check`, and the two
   fixture evals (`--sequences ../evals/sequences/afk.jsonl`, and `--profile minimal`), plus the
   Linux pg2 steps `cargo clippy --all-targets --features fontaine/pg2 -- -D warnings` and
   `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --features fontaine/pg2`.
4. Windows cross-check: `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
   (rustls/iroh/zip touch platform code).
5. Fix or revert per the Design's rule; record any reverted crate in the plan's Decisions.
6. `CHANGELOG.md` `[Unreleased]` > `Changed`: one line listing the notable runtime bumps
   (rmcp 3.14, iroh 1.7, agent-client-protocol 5.9 / schema 1.25, rustls 0.23.49) "(#920)".

## Files to Modify
- `rust/Cargo.toml`
- `rust/Cargo.lock`
- `CHANGELOG.md`
- `rust/fontaine/src/release_signature.rs` (test module only)
- `rust/fontaine/tests/update_auto.rs`
- `rust/fontaine/tests/update_cmd.rs`
- Other source or snapshot files only if a bump requires a trivial fix.

## Trade-offs
- **Full `cargo update` vs. only the edited pins.** A targeted `cargo update -p` keeps the lockfile
  diff small, but the issue explicitly asks for the caret crates to move too, and CI's full gate
  set (plus `cargo deny`) covers the wider refresh.

## Decisions
- 2026-12-14 (AFK): Breaking bumps are out of scope for this PR; the PR says "Part of #920" so
  the issue stays open for them.
- 2026-12-14 AFK: psm is held at 0.1.24 after the full refresh instead of allowing `Apache-2.0 WITH LLVM-exception` in deny.toml (psm 0.1.32's build dependency ar_archive_writer); loosening the license policy is the user's call.

## Documentation
No `docs/` page names these versions. `CHANGELOG.md` only.

## Testing Strategy
No new tests: only test code changes (the minisign key-generation calls), no product behavior change. The existing suite is the verification — it
exercises MCP (rmcp), ACP (agent-client-protocol test client), remote/iroh (in-process relay),
archive extraction (zip/tar), signature checks (minisign/minisign-verify, sha2), webfetch
markdown (htmd snapshots), and file search (ignore/globset/regex). `cargo deny check` covers
licenses and advisories of the refreshed graph; the Windows clippy run covers `cfg(windows)`
code. The shell pre-classifier's parser (brush-parser) is not bumped, so the golden adversarial
set is unaffected.
