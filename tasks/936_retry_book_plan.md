# Extract RetryBook from SessionState Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/936

## Overview

Issue #936 splits `SessionState` (`rust/fontaine-sdk/src/core/gate.rs`) into cohesive
sub-structs, **one sub-struct per PR**. `UsageAccounting` (#986), `SkillGrants` (#1024) and
`AfkControl` (#1040) have shipped. This plan is the fourth: it moves the guardian denials the
human can review and the one-shot retry approvals into a `RetryBook` struct that `SessionState`
holds as a public `retries` field. It is a pure refactor with no behaviour change. The issue
stays open for `HookContextQueue` and the rest.

## Current State

In `gate.rs` (line numbers as of `main` at a68fd170):

- Value types: `DeniedCall` (:251) and `RetrySource` (:267), both public, and the private
  `RetryApproval` (:276).
- Fields (:401-402): `denied: Mutex<Vec<DeniedCall>>` and `retries: Mutex<Vec<RetryApproval>>`,
  initialised with `Mutex::default()` in `new` (:460-461).
- Methods, the whole concern:
  - `record_denied(call)` (:1109) pushes onto `denied`;
  - `denied_calls()` (:1114) clones `denied`;
  - `approve_retry(index)` (:1122) marks `denied[index].retried`, then pushes a
    `RetrySource::Human` approval onto `retries` (the two locks are never held at once);
  - `grant_retry(source, agent, tool, args_digest)` (:1143) pushes an approval;
  - `take_retry(agent, tool, args_digest)` (:1153) removes and returns the matching source.
  No `SessionState` method touches either field beyond these five.
- Callers: `core/permissions/prompt.rs` (`grant_retry` :294, `record_denied` :325),
  `core/permissions/screen.rs` (`take_retry` :116), `fontaine-tui/src/ui/mod.rs` (:1587) and
  `ui/turn.rs` (:334) read `denied_calls`, `ui/commands/model.rs` (:369) calls `approve_retry`,
  and `tests/permissions_auto.rs`, `tests/permissions_screen.rs` call the same methods.
  `fontaine-tui/src/denials.rs` and `prompt.rs` / `screen.rs` import `DeniedCall` / `RetrySource`
  from `core::gate`.
- Locks: both use `lock`, which panics on poison. A queued approval lets a guardian denial past
  on the next matching call, so that policy must stay.

## Design

### Module layout

Add `rust/fontaine-sdk/src/core/gate/retry.rs`, declared between `mod afk;` and `mod skills;` as `mod retry;`
with `pub use retry::{DeniedCall, RetryBook, RetrySource};`, so `core::gate::DeniedCall` and
`core::gate::RetrySource` keep their paths. `RetryApproval` stays private to the module.
`crate::core::retry` (the retry policy) is a different module, reached by full path in `gate.rs`.

### `RetryBook`

```rust
/// The guardian denials the human can review with `/denied`, and the one-shot approvals that
/// let a denied call through once.
#[derive(Default)]
pub struct RetryBook {
    denied: Mutex<Vec<DeniedCall>>,
    retries: Mutex<Vec<RetryApproval>>,
}
```

`SessionState` replaces the two fields with `pub retries: RetryBook`, initialised with
`RetryBook::default()`.

Public methods:

| New (`state.retries.…`) | Replaces (`state.…`) |
|---|---|
| `record(call: DeniedCall)` | `record_denied` |
| `denied() -> Vec<DeniedCall>` | `denied_calls` |
| `approve(index: usize) -> Option<DeniedCall>` | `approve_retry` |
| `grant(source: RetrySource, agent: &str, tool: &str, args_digest: &str)` | `grant_retry` |
| `take(agent: &str, tool: &str, args_digest: &str) -> Option<RetrySource>` | `take_retry` |

Each body moves verbatim apart from `&self` being the book. All five methods leave
`SessionState` with no delegate: none of them needs another concern, unlike the AFK and skills
extractions.

### Locks

No lock changes kind or label: `"denied"` and `"retries"` keep `lock` (panic on poison), as
AGENTS.md requires for decision-feeding state. `approve` still holds the `denied` lock only for
its own read and write and takes `retries` after dropping it, so the two never interleave.

## Implementation Steps

1. Create `gate/retry.rs` with a module doc comment; move `DeniedCall`, `RetrySource` and
   `RetryApproval` into it and add `RetryBook` with the methods above.
2. In `gate.rs`: add `mod retry;` and the `pub use`; replace the two fields and their
   initialisers with `pub retries: RetryBook`; delete the five moved methods and the moved types.
   `lock` stays imported for the other fields.
3. Update callers: `state.record_denied(..)` → `state.retries.record(..)`,
   `state.denied_calls()` → `state.retries.denied()`, `state.approve_retry(i)` →
   `state.retries.approve(i)`, `state.grant_retry(..)` → `state.retries.grant(..)`,
   `state.take_retry(..)` → `state.retries.take(..)`, in the files listed under Current State.
   The `DeniedCall` and `RetrySource` paths are unchanged.
4. Add the unit tests below in a `#[cfg(test)] mod tests` in `retry.rs`.
5. From `rust/`: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, the Windows clippy,
   `cargo nextest run`, `cargo test --doc`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
   --workspace`, `../.github/scripts/check-examples-fresh.sh`.

## Files to Modify

- `rust/fontaine-sdk/src/core/gate.rs`, `rust/fontaine-sdk/src/core/gate/retry.rs` (new)
- `rust/fontaine-sdk/src/core/permissions/{prompt,screen}.rs`
- `rust/fontaine-sdk/tests/{permissions_auto,permissions_screen}.rs`
- `rust/fontaine-tui/src/ui/{mod,turn}.rs`, `ui/commands/model.rs`
- `CHANGELOG.md`

(A missed caller is a compile error.)

## Trade-offs

- **Keep the denied list and the approvals in one `RetryBook`.** `approve` is the seam between
  them: it marks the list entry `retried` and queues the approval in one call, which is what
  makes one entry queue exactly one approval. Two types would split that invariant across them.
- **Names drop the `_retry` / `_calls` suffix.** `state.retries.grant(..)`, `.take(..)`,
  `.approve(..)` already name the book; `record` and `denied` name its list half.
- **`retry.rs`, singular like `afk.rs` / `usage.rs`.** The book is the retry concern.

## Decisions

None yet.

## Documentation

`core::gate` is not part of the documented crate-root surface and `docs/` does not mention
these methods. Add a **Breaking:** `### Changed` entry under Unreleased in `CHANGELOG.md`
beside the three existing #936 entries, listing the five removed methods and their
`state.retries.…` replacements.

## Testing Strategy

The existing tests cover the behaviour and must pass with only call paths changed:
`tests/permissions_auto.rs` (the `/denied` then `r` flow), `tests/permissions_screen.rs` and
the TUI `denials` tests.

New unit tests in `retry.rs`, against a bare `RetryBook`:

- `record` then `denied` lists the calls oldest first.
- `approve` returns the call and marks it retried; approving the same index again is `None`, and
  an out-of-range index is `None`.
- `grant` then `take` returns the source once; a second `take` of the same call is `None`, and a
  different agent, tool or digest does not match.
- `approve` queues a `RetrySource::Human` approval that `take` returns for that call.

No manual verification: there is no behaviour change.

## Open Questions

None.
