# Subagent Context-Window Use Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1066

## Overview

A subagent has its own context window, its own model (a role can put it on a different one than
the main conversation's) and its own toolset, and nothing on screen says how full it is: an agent
row shows cumulative spend (`238k tok`) and, mid-step, `writing 4.2k chars`, and the bar's
`ctx N%` always belongs to the main conversation. This plan publishes each subagent's estimated
request size against its own model's window — counted the way the main conversation's is — as
`ctx N%` in the agent list, on the agents panel's spend line, and on the status bar while that
agent is the one on screen.

## Current State

- **Main conversation.** `AgentRuntime::context_usage()` (`rust/fontaine-sdk/src/core/agent.rs:1387`)
  estimates the next request — prompt pieces, instructions, memory, skills, the tool definitions
  `deferral_split` (line 1361) sorts into advertised, loaded and deferred, and the conversation's
  messages from the on-disk log (`rig_memory::estimate_tokens`) — and takes the window from
  `spec.context_window`. `Ui::refresh_context` (`rust/fontaine-tui/src/ui/mod.rs:326`) reads it at
  startup, when a turn settles, and after `/clear`, `/compact`, `/model` and `/rewind` into
  `App.status.context` (`ContextFigures { used, window }`, `app.rs:287`).
  `statusbar::context_percentage` (line 345) and `statusbar::snapshot` (line 351) turn those figures
  into the bar's `{context}` segment and the script values `context.*` through
  `statusline::used_percentage` (`rust/fontaine-sdk/src/core/statusline/mod.rs:312`).
- **Subagents.** `RunShared` (`rust/fontaine-sdk/src/core/child_runner.rs:565`) keeps the child's
  agent — its model handle and its forked tool server — across runs; `ChildModel` (line 1037)
  keeps its wire ids and cost basis. `build_child_agent` (line 807) assembles the child's system
  prompt (preamble plus the deferred-tools section) and its hooks. `run_child`'s `on_event`
  (line 1128) receives `SessionEvent::Usage` right after `UsageAccounting::record` debited the call
  (`core/turn.rs:958`) — the same moment the tree's spend moves.
- **Tree and rows.** `AgentTree` (`agents/tree.rs`) holds per-node display state `writing`
  (`note_writing`/`reset_writing` in `agents/tree/spend.rs`), woken on its own `display_changed`
  channel; `AgentRow` (line 271) is the snapshot the TUI reads on every draw. It carries `spend`,
  `budget` and `writing`, nothing about context.
- **TUI.** `agent_list::rows` (`agent_list.rs:69`) and `AgentList::lines` (line 360) build and
  render list rows (id tag, model and effort, and the `writing` suffix are the niceties that give
  way on a narrow row, never the `N unpriced tok` segment). `agents_panel::spend_text`
  (`agents_panel.rs:137`) renders the panel's spend line. `Ui::draw` (`ui/mod.rs:240`-320) reads
  `rows()` each frame and refreshes the list and the panel. The input border names the viewed
  agent and the bar's hint says `viewing …`, but `app.status.context` is still the main
  conversation's.

## Design

**A plain figure in the tree.** `rust/fontaine-sdk/src/agents/tree.rs` gains

```rust
/// What a subagent's request carries against its own model's window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextUse {
    pub used: u64,
    pub window: Option<u32>,
}
```

- `used`: estimated tokens of its request, counted the way the main conversation counts its next
  one; `window`: its model's `spec.context_window`, `None` when the catalog has none.
- `Node` gains `context: Option<ContextUse>`; `AgentTree::set_context(agent, Option<ContextUse>)`
  sets it and wakes `display_changed`, never `changed` (like `note_writing`). `AgentRow` gains
  `pub context: Option<ContextUse>`.
- Display state only: not part of `Spend`, never budgeted, never persisted, and it goes with the
  node on `/clear` and with a retired node. `agents` may not import `core`, so the struct and the
  setter live there and the TUI maps it into its own `ContextFigures`.

**The child measures its request; the settle publishes it.**

- A `ContextProbe` hook on the child agent (beside `DeferredAdvertiser` in
  `core/agent/deferred.rs`) runs at rig's request boundary, `on_completion_call`, with
  `event.history` and `event.prompt` in hand. It counts the three parts `context_usage` counts:
  `context::text_tokens` of the child's system prompt (computed once at build), `context::tool_tokens`
  of the definitions the request carries — the `DeferredAdvertiser`'s advertised names, so a
  deferred and unloaded tool is not counted and a loaded one is — and
  `rig_memory::estimate_tokens(history) + HeuristicTokenCounter::count(prompt)`. It stores the sum
  in `RunShared.request_tokens: Arc<AtomicU64>`, one cell per child, shared across model switches.
- `ChildModel` gains `window: Option<u32>` from `model.completion.spec().and_then(|s| s.context_window)`
  in `child_model` (line 759), so a fall-through switch changes the window with the model.
- `run_child`'s `on_event` publishes on `SessionEvent::Usage`: `set_context(id, Some(ContextUse {
  used: request_tokens.load(..), window: shared.model().window }))`. Nothing is read from disk and
  no task is spawned: the hook measured the request that was just sent, and the settle is the
  moment its spend lands. A call in flight is not counted, as spend is not; a call that fails
  without usage publishes nothing and the last figure stands.
- `switch_child` (line 1369) clears the node's context after replacing the model, so no percentage
  shows under a new model's window until its next call settles.

**What the TUI shows.**

- **Agent list.** `ListRow` gains `context: Option<u32>` (already the percentage, from
  `used_percentage`). The row shows ` · ctx 42%` after the spend and before ` · writing N chars`;
  both are appended only when the row fits, `writing` giving way first and `ctx` second, and never
  at the cost of the unpriced segment — the existing narrow-row rules then run on the row without
  them.
- **Agents panel.** `PanelRow` gains `context: Option<ContextUse>`; the spend line becomes
  `{spend} · ctx 42%` (then ` · writing …` while a step runs), e.g.
  `1.5k / 200k tok · $0.0021 / $2.00 · ctx 42%`. An ended row keeps its last figure until the
  node is pruned.
- **The bar follows the agent on screen.** `StatusFigures` gains
  `viewed_context: Option<ContextFigures>`, written on every `Ui::draw` from the viewed agent's
  `AgentRow.context` (a plain tree read, no await). `statusbar` replaces `context_percentage(app)`
  with one `context_figures(app)` helper: while `app.viewing` is `Some`, the bar's context is the
  viewed agent's figures — `None` when it has none yet, so the main conversation's figure never
  shows under an agent's name — and `app.status.context` otherwise. The `{context}` segment and
  every script value (`context.used_percentage`, `context.remaining_percentage`,
  `context.total_tokens`, `context.window_size`) read that one helper, so a scripted bar follows
  the viewed agent too.
- **One percentage renderer.** `used_percentage` computes the number. A `context_text` helper next
  to `writing_text` in `agents_panel.rs` formats `ctx N%`; the list and the panel use the same
  helper, and a model without a catalog window (`window: None`) renders nothing, as the main
  conversation's `ctx` does today.

**Not in this change.** `/context` in an agent view keeps reporting the main conversation's
breakdown: a breakdown needs the child's layered pieces across the `ChildHandle` seam, and the
issue marks it optional. Headless `result.usage.subagents` and the `[statusline]` command's JSON
payload keep their main-conversation `context_window`.

## Implementation Steps

1. `rust/fontaine-sdk/src/agents/tree.rs`: add `ContextUse`, `Node.context`, `AgentTree::set_context`
   (notify `display_changed`), `AgentRow.context`; initialize `context: None` in the root node and
   in the two nodes built in `agents/tree/lifecycle.rs` (lines 276 and 577).
2. `rust/fontaine-sdk/src/core/agent/deferred.rs`: make `DeferredAdvertiser` `Clone` with
   `registered`/`advertised` `pub(crate)`; add `ContextProbe { advertiser, prompt_tokens,
   request: Arc<AtomicU64> }` implementing `AgentHook::on_completion_call` to store the request's
   tokens; unit tests beside it.
3. `rust/fontaine-sdk/src/core/child_runner.rs`: `ChildModel.window` from the handle's spec;
   `build_child_agent` takes the `request: Arc<AtomicU64>` cell, keeps the assembled prompt text,
   computes its `text_tokens`, and adds the `ContextProbe`; `assemble` creates
   `RunShared.request_tokens` before calling `build_child_agent` and passes it in, and
   `switch_child`'s rebuild passes `shared.request_tokens.clone()`; `run_child`'s `on_event`
   publishes on `SessionEvent::Usage`; `switch_child` clears the node's context.
4. `rust/fontaine-tui/src/agents_panel.rs`: `PanelRow.context`, `context_percentage`/`context_text`,
   the spend line; `rust/fontaine-tui/src/agent_list.rs`: `ListRow.context`, the `ctx` suffix and
   its drop order.
5. `rust/fontaine-tui/src/app.rs`: `StatusFigures.viewed_context`; `ui/mod.rs`: set it in `draw`,
   copy `row.context` in `refresh_panel` and `agent_list::rows`; `statusbar.rs`: `context_figures`,
   and `snapshot`'s two direct `app.status.context` reads (lines 476-481) go through it too.
6. Update every `AgentRow`, `ListRow` and `PanelRow` literal (`agent_list.rs`, `agents_panel.rs`,
   `app/tests.rs`, `screen/tests.rs`, `spinner.rs`, `statusbar.rs`, `ui/mod.rs`, `view.rs`).
7. Docs and tests as listed below.

## Files to Modify

- `rust/fontaine-sdk/src/agents/tree.rs`, `rust/fontaine-sdk/src/agents/tree/lifecycle.rs`,
  `rust/fontaine-sdk/src/agents/tree/tests.rs`
- `rust/fontaine-sdk/src/core/agent/deferred.rs`, `rust/fontaine-sdk/src/core/child_runner.rs`
- `rust/fontaine-tui/src/agent_list.rs`, `rust/fontaine-tui/src/agents_panel.rs`,
  `rust/fontaine-tui/src/app.rs`, `rust/fontaine-tui/src/statusbar.rs`,
  `rust/fontaine-tui/src/ui/mod.rs`
- `rust/fontaine-tui/src/app/tests.rs`, `rust/fontaine-tui/src/screen/tests.rs`,
  `rust/fontaine-tui/src/spinner.rs`, `rust/fontaine-tui/src/view.rs` (test literals)
- `rust/fontaine-tui/tests/agents.rs`
- `docs/tui.md`, `docs/agents.md`, `CHANGELOG.md`

## Trade-offs

- **Heuristic, not the provider's reported prompt size.** A finished call reports the exact tokens
  it sent, which is free; but the main conversation's `ctx` is rig's bytes/4 estimate of its
  request, so a reported figure would not be comparable with the other `ctx` on the same bar and
  would lag a call. Counting the child's actual request with the same counter keeps one meaning of
  `ctx`. Claude Code's terminal UI shows no per-subagent context percentage (its status line's
  `context_window` is the session's own), so the main conversation's semantics are the reference.
- **Measured at the request boundary, published at settle.** The figure comes from rig's own
  request (`history` + `prompt`), so no log read and no async estimator task is needed and
  concurrent estimates cannot overtake each other. Reading the child's on-disk conversation
  instead would be wrong mid-run: the log holds only earlier runs, and the run's committed
  messages sit in the inflight journal, which may also carry a prefix already appended to the log.
  The cost is that the figure is the request that just settled, not the next one: the last reply
  is not counted until the following request is built. That is the issue's chosen moment — spend
  moves at the same settle — and `writing N chars` covers the gap.
- **Plain percentage, no threshold colour.** A subagent never compacts, so there is no trigger
  level to colour against; the number is the honest figure.
- **Scripted values follow the viewed agent; headless output and the command payload do not.** The
  Rune script reads the same snapshot as the bar, so it follows for free and stays consistent with
  what is on screen. `result.usage.subagents` and the `[statusline]` command's JSON are session
  level figures and stay as documented (separate work, as the issue suggests).
- **`/context` in an agent view stays main-only.** A breakdown needs the child's pieces on the far
  side of `ChildHandle`, which is more seam than the issue's optional bullet pays for; the figure
  on the bar and in the rows carries the information that matters while the agent runs.

## Documentation

- `docs/tui.md`: status bar (while viewing an agent, `ctx` follows it, and a subagent's figure
  refreshes when its model call settles); status line script (`context.*` follow the conversation
  on screen; the `[statusline]` command's `context_window` stays the main conversation's); agent
  list (` · ctx N%` after the spend and its narrow-row drop order); agents panel (the spend line
  and ended rows); Context (a subagent's percentage is its own request over its own model's window,
  and subagents never compact).
- `docs/agents.md`: one line in "A subagent's conversation" that the TUI shows its context use
  against its own model's window.
- `CHANGELOG.md`: an `[Unreleased]` → `### Added` entry for #1066: `ctx N%` in the agent list, on
  the agents panel's spend line, and on the status bar while that agent is the one viewed.

## Testing Strategy

- Unit (`agents/tree/tests.rs`): `set_context` reaches `rows()`, `None` clears it, an unknown id is
  a no-op, and `display_changed` fires while `changed` does not.
- Unit (`core/agent/deferred.rs`): `ContextProbe` stores prompt tokens plus advertised tool tokens
  plus history and prompt tokens; a deferred unloaded tool is not counted and a loaded one is; with
  deferral inactive every registered definition counts.
- Unit (TUI formatters): `context_percentage`/`context_text` for a known window (rounds as
  `used_percentage` does), no window, no figure; panel spend line with `ctx 42%`, and with
  `writing` beside it.
- Unit (`agent_list.rs`): a row shows ` · ctx 42%` after its spend; a narrow row drops `writing`
  then `ctx` and keeps the unpriced segment; an ordinary narrow row still cuts at the end.
- Unit (`statusbar.rs`): while viewing, `{context}` and every `context.*` value come from
  `viewed_context`; a viewed agent without figures shows none, not the main conversation's; with
  nothing viewed the main conversation's are unchanged.
- Integration (`rust/fontaine-tui/tests/agents.rs`): with `World::routed_known` (a catalog model,
  so the window is known) a spawned worker's list row and agents-panel line show `ctx N%` once its
  first call settles, and viewing it keeps `ctx N%` on the bar; with `World::routed` (no catalog
  window) no `ctx` segment appears for the child. This is the layer no unit test reaches: the
  probe on the real child agent, the settle publishing into the tree, and the TUI reading it.

## Open Questions

None. The issue's three — heuristic or reported, threshold styling, and scripted and headless
output — are settled in Trade-offs.
