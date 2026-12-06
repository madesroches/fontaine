# Split agents/tree.rs into Submodules Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/846

## Overview

`rust/fontaine-sdk/src/agents/tree.rs` is 3,813 lines (tests from :2239), and `impl AgentTree`
(:658-2201) holds about 120 methods. Split it into submodules of `agents/tree/` along the seams
the issue names: names, the inbox, spend, lifecycle, and the `AgentWaits` impl. Give
`reserve_named` (7 parameters, at clippy's limit) a `Reservation` argument struct. This is a pure
refactor: no behaviour change, every `agents::tree::X` path stays the same, and the test bodies
are unchanged except at the one `reserve_named` call site.

## Current State

Line numbers below are for `tree.rs` today.

- Names: `MAIN`, `MAX_NAME_CHARS` (:29-32), `name_problem` (:36), `slug` (:67),
  `Inner::name_free` / `Inner::generated_name` (:543-560), `AgentTree::seed_names` (:976).
- Shared shape: `Limits` (:88), `Refusal` (:282), `NodeInfo` (:319), `Node` and its free helpers
  `is_idle` / `retire_node` / `blocker_of` / `Node::live_status` (:332-403), `Inner` with
  `paused`, `paused_in`, `running_descendants`, `descendants`, `end_below`, `resolve_target`,
  `owned_node`, `name_of` (:405-541), `AgentRow` (:563), `WakeHold` (:589), `AgentTree` (:607).
- Lifecycle types: `RevivalEnd`, `Attach`, `Killed`, `Retired`, `KillOutcome`, `Finish`,
  `RebuildRecord`, `revivable_ids` (:114-209), `WakeBlocker` (:265).
- Inbox types: `NotificationKind`, `Notification` + `render` (:214-260), `DeliverError` (:307),
  `Flight` (:635), `PendingNotes` (:648).
- `impl AgentTree` (:658-2201):
  - setup and accessors: `set_pause_clock`, `new`, `set_teams` ... `runner`, `is_idle`,
    `any_idle`, `free_slots`, `by_spawn_order`, `shutting_down`, `aborted`, the wake-hold
    methods, `lock`, `limits`, the root mode/tools/model setters, `set_model`, `set_effort`,
    `tools_of`, `known_tools_of`, `depth_of`, `parent_of`, `type_of`, `name_of`, the posture
    methods, `running_children` (:661-974);
  - lifecycle: `reserve`, `reserve_named`, `release`, `attach`, `lineage_intact`, `is_child`,
    `was_killed`, `is_running`, `finish`, `resume_blocker`, `wake_blocker`, `continue_blocker`,
    `status_of`, `handle_of`, `model_of`, `revival_request`, `rebuild`, `resume`, `report_of`,
    `kill`, `kill_outcome`, `retire`, `retire_all_idle`, `idle_ids`, `kill_all`, `abort_all`,
    `set_watcher`, `clear_ended`, `settled` (:981-1680), plus `revival_end` and
    `refresh_rebuilt_toolsets` (:1946-1988);
  - spend: `debit`, `note_writing`, `reset_writing`, `writing_of`, `spend_of`, `subagent_spend`,
    `session_spend`, `exhausted_of`, `first_unpriced_cap`, `first_facts_notice` (:1683-1781) and
    `WRITING_WAKE_INTERVAL` (:26);
  - inbox: `deliver`, `notify_report`, `post_to_root`, `push`, `discard_job_notifications`,
    `flight`, `end_settled`, `pending_notes`, `has_agent_notifications`,
    `root_notification_kinds`, `has_only_root_reminders`, `has_subagent_mail`,
    `discard_root_reminders`, `has_job_notifications`, `has_message`, `take_notifications`,
    `requeue`, `has_notifications` (:1785-2130);
  - waits: `owned_child`, `agent_state` (:2058-2100), `impl AgentWaits` (:2203-2237);
  - running-state queries and display: `running_count`, `any_running`, `running_below`,
    `running_ids`, `changed`, `display_changed`, `poke`, `rows` (:1930, :2132-2200).
- `agents.rs:15` declares `pub mod tree;`. Users reach it as `crate::agents::tree::X` (spawn,
  tools, core's agent/setup/child_runner/export/gate, the TUI, evals). Nothing re-exports it from
  the crate root.
- `reserve_named` is called once in production (`agents/spawn.rs:1135`) and once in the tree
  tests (:2508); `reserve` (5 parameters) has about 40 callers across the SDK tests.

Private items of `tree` are visible to its child modules, so submodules can hold further
`impl AgentTree` / `impl Inner` blocks and read private fields without wider visibility.

## Design

`tree.rs` stays the module root (no `mod.rs`, as with `core/agent.rs` and
`core/permissions.rs`). It keeps the shared shape: `Limits`, `Refusal`, `WakeBlocker`,
`NodeInfo`, `Node` and its helpers (`is_idle`, `retire_node`, `blocker_of`, `live_status`),
`Inner` with its traversal and lookup helpers (`paused`, `paused_in`, `running_descendants`,
`descendants`, `resolve_target`, `name_of`), `AgentRow`, `WakeHold`, `AgentTree`, the
setup/accessor/posture methods, the running-state queries, `rows`, and the tests. Each
submodule re-exports its public items with `pub use` from the root, so every existing path
resolves.

| New file | Contents |
|---|---|
| `tree/names.rs` | `MAIN`, `MAX_NAME_CHARS`, `name_problem`, `slug`, `Inner::name_free`, `Inner::generated_name`, `AgentTree::seed_names` |
| `tree/inbox.rs` | `NotificationKind`, `Notification` (+ `render`), `DeliverError`, `Flight`, `PendingNotes`, and every inbox method listed above |
| `tree/spend.rs` | `WRITING_WAKE_INTERVAL` and the spend methods listed above |
| `tree/lifecycle.rs` | `Reservation` (new), `RevivalEnd`, `Attach`, `Killed`, `Retired`, `KillOutcome`, `Finish`, `RebuildRecord`, `revivable_ids`, `Inner::end_below`, and the lifecycle methods listed above |
| `tree/waits.rs` | `Inner::owned_node`, `AgentTree::owned_child`, `AgentTree::agent_state`, `impl AgentWaits for AgentTree` |

Placement rule for a helper not listed: it goes to the submodule that uses it alone; one that
several submodules use stays in the root, private or `pub(super)`. Moved items that were private
and are used by a sibling or the root become `pub(super)`. Nothing becomes `pub` that was not
already. `push` stays `pub(crate)` and `set_watcher` stays `pub(crate)`.

`lifecycle.rs` comes out at roughly 750 lines. It is still one seam, and the issue lists it as
one, so it is not split further.

### `Reservation`

```rust
/// What `reserve_named` takes a place for.
pub struct Reservation<'a> {
    pub parent: &'a str,
    pub agent_type: &'a str,
    pub model: &'a str,
    pub tools: Vec<String>,
    pub ceiling: Ladder,
    /// `None` gives the child a generated `<type>-<k>` name.
    pub name: Option<&'a str>,
}

pub fn reserve_named(&self, reservation: Reservation<'_>) -> Result<String, Refusal>
```

The struct borrows like the parameters it replaces, so callers allocate nothing new.
`reserve(parent, agent_type, model, tools, ceiling)` keeps its signature: it is under clippy's
limit, its ~40 test callers stay untouched, and it builds a `Reservation` with `name: None`. The
body of `reserve_named` destructures the struct at the top, so the rest of the body is unchanged.
`Reservation` is re-exported from the root as `agents::tree::Reservation`. `spawn.rs:1135` and
the tree test at :2508 move to the struct.

## Implementation Steps

1. Baseline: from `rust/`, `cargo test -p fontaine-sdk` and
   `cargo clippy --all-targets -- -D warnings` are green on the branch.
2. Create `agents/tree/` and add `mod names; mod inbox; mod spend; mod lifecycle; mod waits;`
   plus the `pub use` re-exports to `tree.rs`.
3. Move the names items to `tree/names.rs`; build.
4. Move the spend items to `tree/spend.rs`; build.
5. Move the inbox items to `tree/inbox.rs`; build.
6. Move the wait items to `tree/waits.rs`; build.
7. Move the lifecycle items to `tree/lifecycle.rs`; build.
8. Add `Reservation`, change `reserve_named` and `reserve`, and update `agents/spawn.rs:1135`
   and the test call at `tree.rs:2508`.
9. The tests stay in `tree.rs` behind `use super::*`, so the root keeps the private
   `use self::x::{...}` (and, where only tests need it, `#[cfg(test)] use`) lines for what they
   reach: `name_problem`, `slug`, `WRITING_WAKE_INTERVAL` and the like. Only the test module's
   `use` lines and the :2508 call may change.
10. Run the full check set in Testing Strategy.

Move code verbatim: cut and paste, then fix imports. Do not change logic, names or comments,
except the `reserve_named` signature and its doc comment.

## Files to Modify

- `rust/fontaine-sdk/src/agents/tree.rs` (shrinks)
- `rust/fontaine-sdk/src/agents/tree/{names,inbox,spend,lifecycle,waits}.rs` (new)
- `rust/fontaine-sdk/src/agents/spawn.rs` (the `reserve_named` call)
- `CHANGELOG.md`

## Trade-offs

- **Submodules of one `AgentTree` vs. separate owned components** (e.g. an `Inbox` or `Ledger`
  struct inside `Inner`): components would change locking. The inbox, spend and lifecycle all
  run under the one `Inner` lock, and their atomicity (a kill and its outcome under one lock, a
  report queued before the node leaves running) is load-bearing. Submodules split the file
  without touching that.
- **Keep `reserve` positional vs. make it take `Reservation` too**: it sits under clippy's limit,
  and changing it would edit about 40 test call sites for no gain.
- **Tests stay in `tree.rs`**: they use `super::*` and private items. Moving them risks the "test
  bodies unchanged" rule for no gain, as in the `permissions.rs` split.

## Documentation

No `docs/` page names this file. Add a `### Changed` entry under `[Unreleased]` in
`CHANGELOG.md`. It is marked **Breaking:** because `agents::tree` is a public SDK module and
`AgentTree::reserve_named` now takes a `Reservation`.

## Testing Strategy

This is a pure refactor, so the existing suite covers it, and it must pass with the test bodies
unchanged (the single `reserve_named` call excepted):
- from `rust/`: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`;
- the architecture tests in `fontaine-sdk/src/lib.rs`, which keep `agents` free of `core`
  imports. The new files are scanned like any other under `agents/`;
- `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`.

A review of `git diff --color-moved=dimmed-zebra` confirms the moved code is verbatim. No new
tests are needed: no behaviour changes, and `Reservation` is covered by the existing
`reserve_named` test and every spawn test that goes through `spawn.rs`.
