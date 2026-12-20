# Extract AfkControl from SessionState Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/936

## Overview

Issue #936 splits `SessionState` (`rust/fontaine-sdk/src/core/gate.rs`) into cohesive
sub-structs, **one sub-struct per PR**. `UsageAccounting` (#986) and `SkillGrants` (#1024) have
shipped. This plan is the third: it moves the AFK state (the stretch and stop, the temperature
ceiling, the breaker-block announcement flag and the stop signal) into an `AfkControl` struct
that `SessionState` holds as a public `afk` field. It is a pure refactor with no behaviour
change. The issue stays open for `RetryBook`, `HookContextQueue` and the rest.

## Current State

In `gate.rs` (line numbers as of `main` at 7d5dfebb):

- `AfkState` (:46-52) and `AfkStretch` (:65-70) are the AFK value types. `AfkRefusal`,
  `Blocked`, `AFK_STOPPED_MESSAGE` and `ModeChanged` describe outcomes of `SessionState`
  operations.
- Fields (:398-403): `afk: RwLock<AfkState>`, `afk_ceiling: RwLock<f64>`,
  `afk_block_announced: AtomicBool`, `afk_stops: watch::Sender<u64>`, initialised in `new`
  (:443, :458-464) with the stop restored from the ledger view and
  `temperature::DEFAULT_CEILING`.
- Methods that touch them:
  - pure state: `afk()` (:750), `afk_ceiling()` (:760), `set_afk_ceiling` (:764),
    `afk_stop_signal` (:852);
  - interleaved with the mode lock, the ledger, the audit log and the activity tracker:
    `set_mode`/`switch_mode` (:563-645, the AFK write guard is passed into `switch_mode` and is
    taken before the mode lock), `set_guardian_off` (:702, AFK read lock first),
    `afk_stop` (:771, appends while holding the AFK write lock, then bumps `afk_stops`),
    `afk_review` (:811, hands its guard to `switch_mode`), `announce_blocked` /
    `block_unannounced` (:836-850, need `unattended_blocked`, which needs the breaker via
    `auto_paused`), `unattended_blocked` (:857), `stop_if_too_hot` (:1332).
  - `afk_on()` (:755) reads the **mode**, not the AFK state.
- External callers of the four pure-state methods: `afk()` in `fontaine-tui` (`ui/turn.rs`,
  `ui/mod.rs`, `ui/commands/{guardian,afk}.rs`, `lib.rs`), `fontaine-sdk` (`run.rs`,
  `core/permissions.rs`, `core/child_runner.rs`, `core/agent/{build,afk}.rs`) and
  `tests/afk.rs`; `afk_ceiling()` in `core/agent/afk.rs`; `set_afk_ceiling` in
  `core/agent/setup.rs` and `tests/afk.rs`; `afk_stop_signal` in `run.rs`, `fontaine-tui/src/lib.rs`
  and `tests/afk.rs`.
- Locks: `afk` and `afk_ceiling` use `read`/`write`, which panic on poison. Both feed decisions
  (a stop denies every call; the ceiling decides when to stop), so that policy must stay.

## Design

### Module layout

Add `rust/fontaine-sdk/src/core/gate/afk.rs`, declared beside `mod skills;` as `mod afk;` with
`pub use afk::{AfkControl, AfkState, AfkStretch};`, so `core::gate::AfkState` and
`core::gate::AfkStretch` keep their paths. `AfkRefusal`, `Blocked`, `AFK_STOPPED_MESSAGE` and
`ModeChanged` stay in `gate.rs`: they are results of the operations that stay there.

### `AfkControl`

```rust
/// AFK mode's own state: the running stretch, the stop that waits for a review, the ceiling
/// that triggers it, and what surfaces were already told.
pub struct AfkControl {
    state: RwLock<AfkState>,
    ceiling: RwLock<f64>,
    /// The blocked outcome was already announced for the breaker pause now in force.
    block_announced: AtomicBool,
    /// Counts temperature stops, so a surface that holds a receiver sees each one exactly once.
    stops: watch::Sender<u64>,
}
```

`AfkControl::new(restored_stop: Option<AfkStop>)` builds what `SessionState::new` builds today.
`SessionState` replaces the four fields with `pub afk: AfkControl`.

Public methods (replacing `SessionState` methods):

| New (`state.afk.…`) | Replaces (`state.…`) |
|---|---|
| `snapshot() -> AfkState` | `afk()` |
| `ceiling() -> f64` | `afk_ceiling()` |
| `set_ceiling(f64)` | `set_afk_ceiling` |
| `stop_signal() -> watch::Receiver<u64>` | `afk_stop_signal` |

`pub(super)` helpers for the operations that stay on `SessionState`:

- `read_state()` / `write_state()` returning the `RwLock` guards, lock label `"afk"`. The guard
  is what `switch_mode`, `set_guardian_off`, `afk_stop`, `afk_review` and `unattended_blocked`
  hold across their ledger appends and the mode lock, so the lock order (AFK before mode) is
  unchanged.
- `signal_stop()`: the `send_modify(|stops| *stops += 1)` from `afk_stop`.
- `claim_block_announcement(blocked: bool) -> bool`: the swap/store body of
  `announce_blocked`; `block_announced() -> bool`: the load in `block_unannounced`.

What stays on `SessionState`, bodies changed only to go through `self.afk`: `set_mode`,
`switch_mode`, `set_guardian_off`, `afk_stop`, `afk_review`, `announce_blocked`,
`block_unannounced`, `unattended_blocked`, `stop_if_too_hot` and `afk_on`. They need the mode
lock, the ledger, the audit log, the activity tracker or the breaker — the same reason
`SkillGrants` left the warnings and #986 left `offer_usage_choice` on `SessionState`.

### Locks

No lock changes kind or label: `"afk"` and `"afk ceiling"` keep `read`/`write` (panic on
poison), as AGENTS.md requires for decision-feeding state. The atomic and the watch sender have
no poison.

## Implementation Steps

1. Create `gate/afk.rs` with a module doc comment; move `AfkState` and `AfkStretch` into it and
   add `AfkControl` with the methods above.
2. In `gate.rs`: add `mod afk;` and the `pub use`; replace the four fields and their
   initialisers with `afk: AfkControl::new(restored_stop)`; delete the four moved methods;
   rewrite the staying methods to use the helpers. Trim imports that become unused (`watch`,
   `AfkStop`, possibly `AtomicBool`/`Ordering` — `setup_warned` and others still use them).
3. Update callers: `state.afk()` → `state.afk.snapshot()`, `afk_ceiling()` →
   `afk.ceiling()`, `set_afk_ceiling` → `afk.set_ceiling`, `afk_stop_signal()` →
   `afk.stop_signal()`, in the files listed under Current State. Leave `afk_on`,
   `afk_stop`, `afk_review`, `unattended_blocked`, `announce_blocked` and `block_unannounced`
   callers alone, and leave `ledger.view().afk()` and unrelated `afk()` methods (status line,
   the `Runtime` delegates) alone.
4. Add the unit tests below in a `#[cfg(test)] mod tests` in `afk.rs`.
5. From `rust/`: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, the Windows clippy,
   `cargo nextest run`, `cargo test --doc`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
   --workspace`, `../.github/scripts/check-examples-fresh.sh`.

## Files to Modify

- `rust/fontaine-sdk/src/core/gate.rs`, `rust/fontaine-sdk/src/core/gate/afk.rs` (new)
- `rust/fontaine-sdk/src/run.rs`, `core/{permissions,child_runner}.rs`,
  `core/agent/{build,afk,setup}.rs`, `rust/fontaine-sdk/tests/afk.rs`
- `rust/fontaine-tui/src/lib.rs`, `ui/{turn,mod}.rs`, `ui/commands/{guardian,afk}.rs`
- `CHANGELOG.md`

(A missed caller is a compile error.)

## Trade-offs

- **Keep the interleaved operations on `SessionState`, exposing guards to them.** Moving
  `switch_mode`, `afk_stop` or `afk_review` into `AfkControl` would drag in the mode cell, the
  ledger, the audit path and the activity tracker, and would split the AFK-before-mode lock
  ordering across two types. Handing the guard out `pub(super)` keeps the ordering in one place.
- **`snapshot()` rather than `state()`**: `state.afk.state()` reads poorly, and the method
  returns a clone.
- **`afk_on` stays**: it reads the mode cell, which `AfkControl` does not own.

## Decisions

None.

## Documentation

`core::gate` is not part of the documented crate-root surface and `docs/` does not mention
these methods. Add a **Breaking:** `### Changed` entry under Unreleased in `CHANGELOG.md`
beside the two existing #936 entries, listing the four removed methods and their
`state.afk.…` replacements.

## Testing Strategy

The existing tests cover the behaviour and must pass with only call paths changed: `tests/afk.rs`
(stop, review, ceiling, signal, breaker block), `tests/activity.rs`, `tests/goal.rs` and the TUI
tests.

New unit tests in `afk.rs`, against a bare `AfkControl`:

- `new` with a restored stop holds it and no stretch; the ceiling starts at
  `DEFAULT_CEILING` and `set_ceiling` changes it.
- `signal_stop` changes a `stop_signal()` receiver's value once per call.
- `claim_block_announcement(true)` is true once, then false; `claim_block_announcement(false)`
  re-arms it, so the next `true` claim is true again; `block_announced` tracks the flag.

No manual verification: there is no behaviour change.

## Open Questions

None.
