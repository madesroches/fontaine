# Deduplicate the Windows Process-Tree Killer Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/855

## Overview

`guardian/scanner.rs` carries a near copy of `tools/procgroup.rs`'s `Job` and `TreeGuard` (as
`mod job` and `TreeKill`), kept because the guardian used to be its own crate. It is now a module
of `fontaine-sdk`, constrained only by the import-boundary test. Move the process-group helper to
a crate-root module both `tools` and `guardian` may import, delete the copy. The
two `Job::new` failure paths are equivalent, so the surviving one is kept as is.

## Current State

- `rust/fontaine-sdk/src/tools/procgroup.rs` (declared at `tools.rs:26`) holds `terminate`,
  `kill_group`, `force_kill`, `stop`, `settle`, `detached_settle`, `collect_output`, `TreeGuard` and
  the Windows-only `Job` and `kill_tree`. It depends only on `std`, `tokio` and `windows_sys`.
- `guardian/scanner.rs:313-458` has `TreeKill` (child + pid + `armed` flag + Job) with its own
  `mod job` copy and a `Drop` that runs `kill -s KILL -- -pid` / `taskkill /T /F`.
- Drift: on the failure path of `Job::new` `procgroup.rs` calls `CloseHandle` then `mem::forget`;
  `scanner.rs` returns `None` and lets `Drop` close the handle. Both close the handle exactly once.
- Callers of `crate::tools::procgroup`: `core/agent/mcp_supervisor.rs`,
  `core/providers/claude_subscription/cli.rs`, `core/statusline/mod.rs`, `core/user_hooks.rs`,
  `tools/lsp/client.rs`, `tools/websearch.rs`, `tools/mcp/servers.rs` (doc link).
- `lib.rs:42-123` (`mod boundary`) forbids `crate::{core,tools,agents}` in `src/guardian`, and
  `crate::core` in `src/tools` and `src/agents`.
- `docs/architecture.md:46` and `AGENTS.md` describe the boundary.

## Design

1. Move `tools/procgroup.rs` to `src/procgroup.rs` (`pub mod procgroup;` in `lib.rs`; the
   module's items stay `pub`). The whole file moves, not just `Job` and `TreeGuard`: it is
   one cohesive, dependency-free unit, and splitting it would leave `TreeGuard` depending back on
   `tools`.
2. Keep every existing caller path working, including `tests/mcp_registration.rs:433`, which calls
   `fontaine_sdk::tools::procgroup::terminate`: `tools.rs` replaces its
   `pub mod procgroup;` with `pub use crate::procgroup;`. (`tools` is public with no
   stability promise per the SDK README.) Callers are not rewritten.
3. `Job::new` failure path: deleting the scanner's copy leaves `procgroup.rs`'s form (explicit
   `CloseHandle` + `mem::forget`) as the only one. It is unchanged; the two forms were
   behaviourally identical.
4. `scanner.rs`: replace `TreeKill` and `mod job` with `procgroup::TreeGuard`.
   - `child.stdin.take()` / `stdout.take()` / `child.wait()` go through `guard.child()`.
   - Disarm only on a finished scan: `guard.disarm()` (its returned `Child` is dropped; it has been
     reaped, and `kill_on_drop(true)` on a reaped child is a no-op).
   - A timed-out or cancelled scan drops the armed guard: `force_kill` plus a detached reap, which
     replaces `TreeKill::drop`'s bare group kill and also reaps the leader.
5. `lib.rs` boundary test: `uses` is a denylist of `crate::{core,tools,agents}`, so `crate::procgroup`
   is already allowed. Reword the guardian test's failure message to say shared helpers belong in
   dependency-free crate-root modules.

## Implementation Steps

1. `git mv rust/fontaine-sdk/src/tools/procgroup.rs rust/fontaine-sdk/src/procgroup.rs`; declare it
   in `lib.rs`; adjust `tools.rs` per Design 2; fix the module doc and `super::` paths if any.
2. Port `scanner.rs` to `TreeGuard`; delete `TreeKill`, `mod job`, and the `Deref` impls.
3. Reword the guardian boundary test's failure message (Design 5).
4. Update `docs/architecture.md:46` and the `AGENTS.md` guardian line to name the allowed
   crate-root `procgroup`; add a `CHANGELOG.md` entry; add a dated line to the master plan's
   Decisions (below) superseding the 2026-11-10 "local copy" sentence at
   `tasks/fontaine_harness_plan.md:1297`.

## Files to Modify

- `rust/fontaine-sdk/src/procgroup.rs` (moved), `src/lib.rs`, `src/tools.rs`
- `rust/fontaine-sdk/src/guardian/scanner.rs`
- `docs/architecture.md`, `AGENTS.md`, `CHANGELOG.md`, `tasks/fontaine_harness_plan.md`

## Trade-offs

- Moving only `Job`/`TreeGuard` into a new module was considered; rejected because `TreeGuard`
  calls `force_kill` and `detached_settle`, so a split would need a back-edge or more moves.
- Making the guardian module depend on `tools` was rejected: it would drop the lift-out boundary
  the test protects. A crate-root module that depends on nothing else in the crate keeps it.

## Decisions

- Scanner timeout kills now also reap the leader (via `TreeGuard`); previously only the group was
  signalled. Accepted: it is the helper's existing, tested behaviour.

## Documentation

`docs/architecture.md` (module boundary sentence), `AGENTS.md` (guardian dependency rule),
`CHANGELOG.md`.

## Testing Strategy

- The existing `procgroup` unit tests move with the file and keep covering `force_kill`, the
  Job-backed drop after a leader exit and disarm.
- Existing `scanner.rs` tests for a timed-out scanner command keep passing;
  `tests/guardian_scanner.rs::a_timed_out_scanner_leaves_no_descendant` is the regression for the
  pipe-holding-descendant leak `TreeKill` was written for, and now runs through `TreeGuard`.
- Run `cargo fmt --check`, `clippy --all-targets -D warnings`, `cargo test`, and the Windows
  cross-check clippy from `AGENTS.md`.
