# Extract HookContextQueue from SessionState Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/936

## Overview

Issue #936 splits `SessionState` (`rust/fontaine-sdk/src/core/gate.rs`) into cohesive
sub-structs, **one sub-struct per PR**. `UsageAccounting` (#986), `SkillGrants` (#1024),
`AfkControl` (#1040) and `RetryBook` (#1086) have shipped, and the `UsageRecord`
parameter-list fix landed with the first of them. This plan is the fifth extraction and the last
sub-struct the issue names: it moves the two harness-note queues into a `HookContextQueue` that
`SessionState` holds as a public `hook_context` field. It is a pure refactor with no behaviour
change. The issue stays open for the concerns still inline (the decision and preview feed, agent
view events, child restrictions), so the pull request links it with `Part of #936`, never
`Closes`.

## Current State

In `gate.rs` (line numbers as of `main` at 05b652fb):

- Fields (:378-379): `hook_context: Mutex<Vec<String>>` and `prompt_context: Mutex<Vec<String>>`,
  initialised with `Mutex::new(Vec::new())` in `new` (:433-434).
- Methods, the whole concern:
  - `queue_hook_context(note)` (:1256) pushes a note onto the queue the next root prompt takes;
  - `set_prompt_context(note: Option<String>)` (:1263) replaces the single note a
    `user_prompt_submit` hook added to the prompt being gated;
  - `clear_prompt_context()` (:1268) drops that note;
  - `take_hook_context()` (:1273) drains the queued notes and then the prompt note;
  - `clear_hook_context()` (:1283) empties both.
  No `SessionState` method touches either field beyond these five.
- Callers on `SessionState` directly: `core/agent/reload.rs` (:443 `queue_hook_context`),
  `core/agent/rewind.rs` (:110 `clear_hook_context`), `core/agent.rs` (:1301
  `clear_hook_context`), `core/user_hooks/gates.rs` (:742 `queue_hook_context` on
  `self.inner.state`), `core/agent/hooks.rs` (:79 `set_prompt_context`, :85
  `clear_prompt_context`, :93 `take_hook_context`), and the `state.*` calls in
  `tests/lifecycle_hooks.rs` (:138, :141, :152, :154, :224, :1243, :1257-:1262, :1264) and
  `tests/plugin_reload.rs` (:120, :143, :160, :360).
- `AgentRuntime` wraps three of them in `core/agent/hooks.rs`: `prompt_submit` :79,
  `clear_prompt_context` :85 and `take_hook_context` :93, the last also swallowing the notes and
  warning once under `--bare`. Those wrappers keep their names and signatures, so the TUI
  (`ui/turn.rs`, `ui/goal.rs`, `ui/schedule.rs`) and `run.rs` (`with_hook_context` :284) need no
  change.
- Locks: both fields use `lock`, which panics on poison, under the labels `"hook context"` and
  `"prompt context"`. They stay that kind: the queued notes are prepended to the next root
  prompt, so they are text the model reads and the guardian judges.

## Design

### Module layout

Add `rust/fontaine-sdk/src/core/gate/hook_context.rs`, declared between `mod afk;` and
`mod retry;` as `mod hook_context;` with `pub use hook_context::HookContextQueue;`.
`core::context`, which counts the model's context window, is a different module; inside `gate`
the name is unambiguous.

### `HookContextQueue`

```rust
/// The harness notes hooks left for the model: those queued for the next root prompt and the
/// one a `user_prompt_submit` hook added to the prompt being gated.
#[derive(Default)]
pub struct HookContextQueue {
    queued: Mutex<Vec<String>>,
    prompt: Mutex<Vec<String>>,
}
```

`SessionState` replaces the two fields with `pub hook_context: HookContextQueue`, initialised
with `HookContextQueue::default()`.

Public methods:

| New (`state.hook_context.…`) | Replaces (`state.…`) |
|---|---|
| `push(note: String)` | `queue_hook_context` |
| `set_prompt(note: Option<String>)` | `set_prompt_context` |
| `clear_prompt()` | `clear_prompt_context` |
| `take() -> Vec<String>` | `take_hook_context` |
| `clear()` | `clear_hook_context` |

Each body moves verbatim apart from `&self` being the queue and the field names. All five
methods leave `SessionState` with no delegate: none of them needs another concern, as in the
retry extraction. `take` still takes one lock at a time, the queued notes first and the prompt
note after, so the two guards are never held at once.

### Locks

No lock changes kind or label: `"hook context"` and `"prompt context"` keep `lock` (panic on
poison). The invariant the two-queue split exists for — dropping the prompt-gate note of a
command that ended without its turn while keeping the notes queued for the next prompt — moves
with the type.

## Implementation Steps

1. Create `gate/hook_context.rs` with a module doc comment and `HookContextQueue` with the
   methods above.
2. In `gate.rs`: add `mod hook_context;` and the `pub use`; replace the two fields and their
   initialisers with `pub hook_context: HookContextQueue`; delete the five moved methods.
3. Update the callers listed under Current State: `state.queue_hook_context(..)` →
   `state.hook_context.push(..)`, `state.set_prompt_context(..)` →
   `state.hook_context.set_prompt(..)`, `state.clear_prompt_context()` →
   `state.hook_context.clear_prompt()`, `state.take_hook_context()` →
   `state.hook_context.take()`, `state.clear_hook_context()` →
   `state.hook_context.clear()`. The `AgentRuntime` wrappers keep their names; only their bodies
   change.
4. Add the unit tests below in a `#[cfg(test)] mod tests` in `hook_context.rs`.
5. From `rust/`: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, the Windows clippy,
   `cargo nextest run`, `cargo test --doc`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
   --workspace`, `../.github/scripts/check-examples-fresh.sh`.

## Files to Modify

- `rust/fontaine-sdk/src/core/gate.rs`, `rust/fontaine-sdk/src/core/gate/hook_context.rs` (new)
- `rust/fontaine-sdk/src/core/agent.rs`, `core/agent/{hooks,reload,rewind}.rs`
- `rust/fontaine-sdk/src/core/user_hooks/gates.rs`
- `rust/fontaine-sdk/tests/{lifecycle_hooks,plugin_reload}.rs`
- `CHANGELOG.md`

(A missed caller is a compile error.)

## Trade-offs

- **One type for both queues.** `take` and `clear` are the two operations that span them, and
  they are what keeps "the gate note is dropped alone, the queued notes are not" in one place.
  Two types would split that invariant across them.
- **Names drop the `_context` suffix.** `state.hook_context.push(..)`, `.take()`, `.clear()`
  and `.set_prompt(..)` already name the queue; the lock labels keep the full names.
- **`hook_context.rs`, named for the type's own subject**, as `afk.rs` and `usage.rs` are.

## Decisions

None yet.

## Documentation

`core::gate` is not part of the documented crate-root surface and `docs/` does not mention these
methods. Add a **Breaking:** entry under `### Changed` in `## [Unreleased]` in `CHANGELOG.md` in
a `#### Core` subject section — `### Changed` does not exist yet there, so create it between
`### Added` and `### Fixed` with `#### Core` as its first subject section — listing the five
removed methods and their `state.hook_context.…` replacements, and cite the issue as `(#936)`,
matching the four existing #936 entries.

## Testing Strategy

The existing tests cover the behaviour and must pass with only call paths changed:
`tests/lifecycle_hooks.rs` (the `user_prompt_submit` gate note, the session-start queue, taking
the notes once, clearing them), `tests/plugin_reload.rs` (the stale-plugin note) and
`rust/fontaine/tests/lifecycle_hooks_headless.rs`.

New unit tests in `hook_context.rs`, against a bare `HookContextQueue`:

- `push` then `take` returns the notes in order and empties the queue.
- `take` returns the queued notes before the prompt note.
- `set_prompt(Some(..))` replaces an earlier prompt note; `set_prompt(None)` drops it.
- `clear_prompt` drops the prompt note and leaves the queued notes to `take`.
- `clear` drops both.

No manual verification: there is no behaviour change.

## Open Questions

None.
