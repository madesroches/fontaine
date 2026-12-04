# Deduplicate Root-Agent Helpers Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/856

## Overview

The "who is calling" helper and the "is this the root agent?" check are written out by hand in
several places, and the Android crate hard-codes the root agent's id. Give each form one home, so
that a change to the root-agent convention (its id, or how a missing `AgentId` is treated) is made
once. Pure refactor: no behavior changes.

## Current State

- `ROOT_AGENT` (`"root"`) is defined in `rust/fontaine-sdk/src/tools/gate.rs:31`.
- **Caller id from the context, failing when absent.** Two byte-identical functions:
  - `rust/fontaine-sdk/src/agents/spawn.rs:64` `pub(crate) fn caller_of`, used by `spawn.rs:1098,
    1322` and `agents/tools.rs:122, 269` (imported at `agents/tools.rs:12`).
  - `rust/fontaine-sdk/src/tools/guarded.rs:283` `fn agent_of`, used at `guarded.rs:261, 333, 462`.
- **"Does the context name the root agent?"** (a missing `AgentId` counts as *not* root, the
  stricter side):
  - `context.require::<AgentId>().is_ok_and(|agent| agent.0 == ROOT_AGENT)` at
    `tools/builtins.rs:1372-1374` and `tools/mcp/register.rs:263-265`.
  - `context.get::<AgentId>().ok().flatten().is_some_and(|id| id.0 == ROOT_AGENT)` at
    `tools/bug_draft.rs:95-99`, and the same as a `match` in `tools/schedule.rs:136-143`
    (`require_root`). Same semantics as above; not listed in the issue, folded in here.
- **"Does this agent string name the main conversation?"** (`""` or `ROOT_AGENT`):
  - `rust/fontaine-tui/src/app.rs:1403-1406` (`deny_pending`'s `root` closure), `app.rs:1427`,
    `app.rs:2338-2339`.
  - `rust/fontaine-tui/src/approval.rs:290` (`"" | ROOT_AGENT` match arm).
  - `rust/fontaine/src/claude_compat/approver.rs:61, 280` (negated form).
  - `rust/fontaine-android/src/app.rs:1136`.
- `rust/fontaine-android/src/app.rs:26` defines its own `const ROOT_AGENT: &str = "root"`, because
  the Android crate depends only on `fontaine-remote`, and `fontaine-remote` (core-free) exports no
  such constant. The id reaches the device through the remote protocol's dialog `agent` field
  (`fontaine-tui/src/remote/event.rs:48, 70`), so the root id is part of the wire contract.

Out of scope: the many `get::<AgentId>().map_or_else(|| ROOT_AGENT.to_string(), |id| id.0)` sites
(`builtins.rs:749, 945`, `todo.rs:163`, `skill.rs:117`, …) treat a missing id as *root* — a
different, looser semantic. Unifying them would change behavior and is a separate decision.

## Design

### `tools::agent_id` (new module, `rust/fontaine-sdk/src/tools/agent_id.rs`)

```rust
/// Who is calling. A call that does not say fails rather than defaulting to the root agent,
/// which would give it the root's toolset, depth, mode and restrictions.
pub fn caller(context: &ToolContext) -> Result<String, ToolExecutionError>;

/// Whether the call is the root agent's. A call that does not say counts as a subagent's, the
/// stricter side.
pub fn is_root(context: &ToolContext) -> bool;
```

`caller` is the body of today's `caller_of`/`agent_of`, error text unchanged. `is_root` is
`context.get::<AgentId>().ok().flatten().is_some_and(|id| id.0 == ROOT_AGENT)` — `get`'s
`Ok(None)` and `require`'s `Err` both give `false`, so both existing spellings map onto it.
Registered in `tools.rs` as `pub mod agent_id;`. `agents` already imports `tools`, so the module
boundary rule is unaffected.

### `gate::is_main(agent: &str) -> bool` (in `rust/fontaine-sdk/src/tools/gate.rs`)

`agent.is_empty() || agent == ROOT_AGENT`, for the approval/question surfaces where an empty agent
means the main conversation. Named `is_main` rather than the issue's `is_root` so it does not read
as the context-based `agent_id::is_root`, and because the UI calls this conversation "main".

### Root id on the wire (`rust/fontaine-remote/src/protocol.rs`)

Add `pub const ROOT_AGENT: &str = "root";` with a doc line saying it is the agent id the host gives
the main conversation in a dialog, and re-export it from `lib.rs`'s `pub use protocol::{…}` list.
Android imports it instead of its private constant. `fontaine-sdk` cannot depend on
`fontaine-remote` (and vice versa — remote is core-free), so the two constants stay separate and a
test in `fontaine-tui` (which depends on both) pins them equal.

## Implementation Steps

1. Create `tools/agent_id.rs` with `caller` and `is_root`, plus unit tests; add `pub mod agent_id;`
   to `rust/fontaine-sdk/src/tools.rs`.
2. Delete `caller_of` from `agents/spawn.rs`; replace its uses in `spawn.rs` and `agents/tools.rs`
   with `crate::tools::agent_id::caller`. Drop the now-unused `AgentId` import from `spawn.rs` if
   nothing else uses it.
3. Delete `agent_of` from `tools/guarded.rs`; use `agent_id::caller`.
4. Replace the root checks in `builtins.rs:1372`, `mcp/register.rs:263`, `bug_draft.rs:95` and
   `schedule.rs:137` (`require_root` keeps its error, built on `is_root`) with
   `agent_id::is_root(context)`; prune unused imports.
5. Add `gate::is_main` with a unit test; use it at `fontaine-tui/src/app.rs:1403, 1427, 2338`,
   `fontaine/src/claude_compat/approver.rs:61, 280` (as `!is_main(..)`), and rewrite
   `fontaine-tui/src/approval.rs:290`'s match as an `if is_main(..)` guard arm.
6. Add `ROOT_AGENT` to `fontaine-remote/src/protocol.rs` and its re-export; in
   `fontaine-android/src/app.rs` remove the local const and import `fontaine_remote::ROOT_AGENT`.
7. Add a `fontaine-tui` test asserting `fontaine_remote::ROOT_AGENT ==
   fontaine_sdk::tools::gate::ROOT_AGENT`.
8. Run fmt, clippy, tests; the Windows clippy check for the Android/TUI crates is not needed (no
   platform code touched).

## Files to Modify

- `rust/fontaine-sdk/src/tools/agent_id.rs` (new), `rust/fontaine-sdk/src/tools.rs`
- `rust/fontaine-sdk/src/tools/gate.rs`
- `rust/fontaine-sdk/src/agents/spawn.rs`, `rust/fontaine-sdk/src/agents/tools.rs`
- `rust/fontaine-sdk/src/tools/guarded.rs`, `builtins.rs`, `mcp/register.rs`, `bug_draft.rs`,
  `schedule.rs`
- `rust/fontaine-tui/src/app.rs`, `rust/fontaine-tui/src/approval.rs` (+ the equality test)
- `rust/fontaine/src/claude_compat/approver.rs`
- `rust/fontaine-remote/src/protocol.rs`, `rust/fontaine-remote/src/lib.rs`
- `rust/fontaine-android/src/app.rs`

## Trade-offs

- **`fontaine-remote` owns the one constant, sdk re-exports it** — rejected: it would make the
  SDK depend on the iroh transport crate for one string. An equality test is cheaper.
- **`is_main` in `fontaine-remote` too, for Android's one use** — rejected: one call site; Android
  keeps `agent.is_empty() || agent == ROOT_AGENT` with the imported constant.
- **Folding `bug_draft`/`schedule` in** — same semantics as the issue's listed sites, so leaving
  them would leave the duplication the issue is about.

## Decisions

## Documentation

None: internal helpers only; no user-facing behavior or SDK-documented surface changes beyond two
new public functions, which carry doc comments.

## Testing Strategy

- `agent_id` unit tests: `caller` returns the id when present and errors when absent; `is_root` is
  true for `AgentId("root")`, false for another id, false for no `AgentId`.
- `gate::is_main` unit test: `""` and `"root"` true, `"agent-1"` false.
- `fontaine-tui` test pinning the two `ROOT_AGENT` constants equal.
- The existing suites (spawn/agents tools, guarded, schedule, bug_draft, MCP register, TUI approval,
  claude_compat approver, Android app) cover the call sites' unchanged behavior.

## Open Questions
