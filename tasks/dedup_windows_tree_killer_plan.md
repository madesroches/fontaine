# Deduplicate the Windows Process-Tree Killer Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/855

## Overview

`guardian/scanner.rs` carries a near copy of `tools/procgroup.rs`'s `Job` and `TreeGuard` (as
`mod job` and `TreeKill`), kept because the guardian used to be its own crate. It is now a module
of `fontaine-sdk`, constrained only by the import-boundary test. Move the process-group helper to
a crate-root module both `tools` and `guardian` may import, delete the copy, and keep one
failure-path behaviour for `Job::new`.

## Current State

- `rust/fontaine-sdk/src/tools/procgroup.rs` (declared at `tools.rs:26`) holds `terminate`,
  `kill_group`, `force_kill`, `stop`, `settle`, `detached_settle`, `collect_output`, `TreeGuard` and
  the Windows-only `Job` and `kill_tree`. It depends only on `std`, `tokio` and `windows_sys`.
- `guardian/scanner.rs:313-458` has `TreeKill` (child + pid + `armed` flag + Job) with its own
  `mod job` copy and a `Drop` that runs `kill -s KILL -- -pid` / `taskkill /T /F`.
- Drift: on the failure path of `Job::new` `procgroup.rs` calls `CloseHandle` then `mem::forget`;
  `scanner.rs` returns `None` and lets `Drop` close the handle. Both close the handle exactly once,
  so they are equivalent; the `forget` form is only a more roundabout spelling of the `Drop` one.
- Callers of `crate::tools::procgroup`: `core/agent/mcp_supervisor.rs`,
  `core/providers/claude_subscription/cli.rs`, `core/statusline/mod.rs`, `core/user_hooks.rs`,
  `tools/lsp/client.rs`, `tools/websearch.rs`, `tools/mcp/servers.rs` (doc link).
- `lib.rs:42-123` (`mod boundary`) forbids `crate::{core,tools,agents}` in `src/guardian`, and
  `crate::core` in `src/tools` and `src/agents`.
- `docs/architecture.md:46` and `AGENTS.md` describe the boundary.

## Design

1. Move `tools/procgroup.rs` to `src/procgroup.rs` (`pub(crate) mod procgroup;` in `lib.rs`; the
   module's items stay `pub` inside it). The whole file moves, not just `Job` and `TreeGuard`: it is
   one cohesive, dependency-free unit, and splitting it would leave `TreeGuard` depending back on
   `tools`.
2. Keep every existing caller path working: `tools.rs` replaces `pub mod procgroup;` with
   `pub(crate) use crate::procgroup;`, unless `tools::procgroup` is part of the semver-stable public
   surface; check the crate-root docs and `README.md` first, and keep `pub` visibility if it is.
   Callers are not rewritten.
3. `Job::new` failure path: keep the `Drop`-based form (return `None` after the `Job` value goes out
   of scope); delete the `CloseHandle` + `mem::forget` pair. `Job::release` keeps its `forget`,
   which is deliberate (closing would kill the daemons).
4. `scanner.rs`: replace `TreeKill` and `mod job` with `procgroup::TreeGuard`.
   - `child.stdin.take()` / `stdout.take()` / `child.wait()` go through `guard.child()`.
   - Disarm only on a finished scan: `guard.disarm()` (its returned `Child` is dropped; it has been
     reaped, and `kill_on_drop(true)` on a reaped child is a no-op).
   - A timed-out or cancelled scan drops the armed guard: `force_kill` plus a detached reap, which
     replaces `TreeKill::drop`'s bare group kill and also reaps the leader.
5. `lib.rs` boundary test: `uses` matches on the `crate::{module}` text, so `crate::procgroup` is
   already allowed; add a comment-free assertion that a guardian file importing `crate::procgroup`
   does not trip the check (see Testing) so the allowance is explicit, and update the failure
   message of the guardian test to say the guardian may use only `crate::procgroup` and
   dependency-free crate-root modules.

## Implementation Steps

1. `git mv rust/fontaine-sdk/src/tools/procgroup.rs rust/fontaine-sdk/src/procgroup.rs`; declare it
   in `lib.rs`; adjust `tools.rs` per Design 2; fix the module doc and `super::` paths if any.
2. Simplify `Job::new`'s failure path (Design 3).
3. Port `scanner.rs` to `TreeGuard`; delete `TreeKill`, `mod job`, and the `Deref` impls.
4. Update `lib.rs`'s boundary tests (Design 5).
5. Update `docs/architecture.md:46` and the `AGENTS.md` guardian line to name the allowed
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

- Failure-path behaviour of `Job::new`: `Drop` closes the handle; the explicit close plus
  `mem::forget` is removed. The two are behaviourally identical; this keeps the shorter one.
- Scanner timeout kills now also reap the leader (via `TreeGuard`); previously only the group was
  signalled. Accepted: it is the helper's existing, tested behaviour.

## Documentation

`docs/architecture.md` (module boundary sentence), `AGENTS.md` (guardian dependency rule),
`CHANGELOG.md`.

## Testing Strategy

- The existing `procgroup` unit tests move with the file and keep covering `force_kill`, the
  Job-backed drop after a leader exit and disarm.
- Existing `scanner.rs` tests for a timed-out scanner command keep passing; add one (Unix and
  Windows, `sh` skipped if absent) that a scanner whose backgrounded descendant holds the stdout
  pipe is killed on timeout, which pins the leak `TreeKill` was written for, now through
  `TreeGuard`.
- Boundary test: a unit test that `uses("guardian", "core")` stays false while a source using
  `crate::procgroup` is accepted (via the `group_names` helper on `use crate::{procgroup, x};`).
- Run `cargo fmt --check`, `clippy --all-targets -D warnings`, `cargo test`, and the Windows
  cross-check clippy from `AGENTS.md`.

## Open Questions

- Is `tools::procgroup` reachable from the documented public surface? If so keep `pub` re-export
  (Design 2); otherwise `pub(crate)`.
