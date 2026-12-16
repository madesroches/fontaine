# Workspace Dependency Lockfile Refresh Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/920

## Overview
Finish the semver-compatible part of #920: confirm the issue's "Semver-compatible bumps" table is
fully applied, and refresh `rust/Cargo.lock` with `cargo update` for the non-pinned crates. The
issue's breaking bumps (rig 0.47 family, micromegas 0.34, jiff 1.x, gix, windows-sys, jsonschema,
htmd 0.7+, brush-parser, minisign 0.11, serde_jcs, lsp-types, qrcode, dear-imgui-sys) stay out of
scope, and the PR says "Part of #920", so the issue stays open for them.

## Current State
- PR #924 (merged, plan `tasks/completed/920_dependency_upgrades_plan.md`) already raised all 20
  exact pins of the issue's semver-compatible table. `rust/Cargo.toml` on `main` holds every one at
  its target (e.g. `rmcp = "=3.14.0"`, `iroh = "=1.7.0"`, `agent-client-protocol = "=5.9.0"`,
  `agent-client-protocol-schema = "=1.25.0"`, `rustls = "=0.23.49"`, `zip = "=9.9.0"`).
- #924 also ran a full `cargo update` and held `psm` at 0.1.24. `psm` 0.1.32 pulls in
  `ar_archive_writer` (licensed `Apache-2.0 WITH LLVM-exception`, not in `rust/deny.toml`'s allow
  list) and `object` 0.39.1. `psm` reaches the build only through `pest_stack_guard` → `pest` →
  `insta` → `brush-parser`.
- `cargo update --dry-run --verbose` from `rust/` (2026-12-16) now moves:
  backon 1.7.0→1.7.1, generator 0.8.14→0.8.15, hyper-rustls 0.27.10→0.27.11, indoc 2.0.8→2.0.9,
  jobserver 0.1.35→0.1.36, keccak 0.2.3→0.2.4, psm 0.1.24→0.1.32 (+ `ar_archive_writer`, `object`),
  rmcp-macros 3.14.0→3.15.0, rustc-hash 2.1.4→2.1.5, zlib-rs 0.6.9→0.6.10.
- `rmcp` 3.14.0 requires `rmcp-macros ^3.14.0`, while `rmcp` 3.15.0 pins `rmcp-macros =3.15.0`.
  A plain refresh would therefore pair the `rmcp =3.14.0` pin with `rmcp-macros` 3.15.0, a
  combination rmcp's own releases never ship.
- The non-pinned crates the issue names (clap, serde, serde_json, postcard, url, http, prost,
  tokio, uuid) are already at their latest compatible versions in `Cargo.lock`; none appears in the
  dry run.
- `CHANGELOG.md` `[Unreleased]` > `Changed` already has the #920 entry ("…plus a lockfile update
  (#920)").

## Design
Lockfile-only change, with no edits to `Cargo.toml`:
1. `cargo update` (full refresh).
2. `cargo update -p psm --precise 0.1.24` to keep the license allow list unchanged.
3. `cargo update -p rmcp-macros --precise 3.14.0` so the macros crate matches the exact `rmcp` pin.

Net effect: backon, generator, hyper-rustls, indoc, jobserver, keccak, rustc-hash and zlib-rs move
forward; `ar_archive_writer` and `object` 0.39.1 stay out of `Cargo.lock`.

Caret floors in `Cargo.toml` are not raised (same reason as #924: raising them would only narrow
what `fontaine-sdk` embedders may resolve).

If a moved crate breaks a CI gate and the fix is not trivial, hold that crate at its old version
with `cargo update -p <crate> --precise <old>` and record it in `## Decisions`.

## Implementation Steps
1. From `rust/`: `cargo update`, then `cargo update -p psm --precise 0.1.24`, then
   `cargo update -p rmcp-macros --precise 3.14.0`.
2. Confirm `ar_archive_writer` is absent from `Cargo.lock`, `rmcp-macros` is 3.14.0, and
   `git diff --stat Cargo.lock` touches only the crates listed in the Design.
3. Run the CI gates from `rust/` (see Testing Strategy).

## Files to Modify
- `rust/Cargo.lock`

## Trade-offs
- **Hold `rmcp-macros` vs. bump the `rmcp` pin to 3.15.0.** 3.15.0 is newer than the issue's
  table target and outside this PR's scope; holding the macros crate keeps the pair consistent.

## Decisions
- 2026-12-16 (AFK, caller instruction): This PR ships only the issue's semver-compatible table plus the `cargo update` of non-pinned crates; the table was already applied by #924, so the remaining change is the lockfile refresh. The breaking bumps are left out, and the PR says "Part of #920" so the issue stays open.
- 2026-12-16 (AFK): `psm` stays held at 0.1.24, as in #924, rather than allowing `Apache-2.0 WITH LLVM-exception` in `rust/deny.toml`; loosening the license policy is the maintainer's call.
- 2026-12-16 (AFK): `rmcp-macros` is held at 3.14.0 to match the exact `rmcp =3.14.0` pin, rather than pairing it with 3.15.0.
- 2026-12-16 (AFK): No new CHANGELOG line; the existing #920 entry under `Changed` already covers a lockfile update.

## Documentation
None. No `docs/` page names these versions.

## Testing Strategy
No new tests: this is a lockfile refresh with no product code change. The existing CI gates verify
it, run from `rust/`:
- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`, and the same with `--features fontaine/pg2`
- `cargo test`
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`, and the same with `--features fontaine/pg2`
- `cargo deny check` (licenses and advisories of the refreshed graph)
- `cargo run -p fontaine-evals -- --dataset ../evals/dataset --guardian fixture --sequences ../evals/sequences/afk.jsonl`
  and `cargo run -p fontaine-evals -- --dataset ../evals/dataset --guardian fixture --profile minimal`

hyper-rustls (HTTP client TLS) and zlib-rs (zip deflate) are on runtime paths that the wiremock
provider tests and archive-extraction tests already exercise. CI's Windows job covers the Windows build.
