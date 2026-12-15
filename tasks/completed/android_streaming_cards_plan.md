# Android Streaming Cards Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/922

## Overview

The Android remote app shows none of the streaming cards the terminal UI shows. A pending
`job_output` that waits on a subagent is one line, `[job_output] … - ...`, with no live tail of
what the subagent is doing, and streaming reasoning is a closed `+ reasoning ...` toggle, so
nothing streams on screen unless the user opens it. This plan adds both cards to the app's
transcript: the last rows of the waited-on subagent, dimmed behind a live gutter, under the
pending card, and the last rows of reasoning while it streams with its toggle closed. Settled
reasoning stays collapsed.

## Current State

- **Host side (TUI).** `App::live_tail` (`rust/fontaine-tui/src/app.rs:682`) takes a pending
  `Entry::Tool` whose `tool` is `job_output` and whose `call` does not start with `job-`, resolves
  `call.trim()` to an agent view by id, then by name through `agent_summaries`, and returns the
  last `REASONING_ROWS` (5, `transcript.rs:49`) rows of that agent's transcript
  (`Transcript::tail_rows`, `transcript.rs:1090`), each prefixed with `"  " + live_gutter` and
  dimmed. `live_lines_with` (`transcript.rs:1060`) places those rows right after the pending
  call's own rows. `reasoning_lines` (`transcript.rs:1521`) draws a streaming reasoning card as a
  `thinking` header over the last `REASONING_ROWS` rows of its `live` text.
- **App model.** `Entry::Tool` in `rust/fontaine-android/src/model.rs:50` keeps `tool`, `summary`,
  `status` and `output`. It drops the host's `call` field, which is what names the job or agent a
  `job_output` waits on. `Entry::Reasoning { text, streaming }` already holds the live text while
  `streaming` is true (`model.rs:117-126`).
- **App state.** Subagent transcripts are already on the device: `Mirror::entries_by_agent`
  (`app.rs:155`) is filled from the snapshot's `agent_entries` and from agent-tagged
  `Set`/`Append`/`Truncate` events (`app.rs:1042`, `app.rs:1128`). `status.agents` lists every
  agent with its `id` and `name`. `Mirror::view` (`app.rs:1215`, entries chosen at `app.rs:1269`)
  chooses `entries` for the agent on screen and builds the `View` (`app.rs:293`); `App::view`
  (`app.rs:740`) only forwards to it.
- **Rendering.** `select::blocks(entries, open_reasoning)` (`select.rs:116`) turns entries into
  selectable `Block`s, each with drawn `parts` and a separate `copy` text. A tool becomes one
  block: its `[tool] summary - mark` line, the failure reason and the first six output lines. A
  reasoning entry yields a block only while the user has opened it. `ui/session.rs` draws a
  `reasoning_toggle` button before each reasoning entry's blocks and then each block's parts with
  `colored_line` (never wrapped, so long lines scroll sideways). Selection indices are block
  indices; a toggle flip clears the selection because it shifts later indices
  (`session.rs:125`).
- **Parity test.** `the_android_mirror_decodes_what_the_host_publishes`
  (`rust/fontaine-tui/src/remote/event.rs:617`) serializes a real host snapshot and decodes it
  with the app's model.

## Design

### Model: decode `call`

Add `call: String` to the app's `Entry::Tool`, decoded with `text_of(field("call"))`; a host that
omits it yields an empty string, which matches no agent.

### Resolving the waited-on agent (new `live.rs`, portable)

A new portable module `rust/fontaine-android/src/live.rs` holds the pure logic, with no ImGui
types:

```rust
/// Rows a streaming card shows, matching the terminal UI's.
pub const LIVE_ROWS: usize = 5;
/// Drawn before each tail row; the ASCII form of the terminal's live gutter.
pub const LIVE_GUTTER: &str = "  : ";

/// The transcript of the subagent a pending `job_output` waits on: by id first, then by name
/// through `agents`. `None` for any other entry, a `job-…` id (a background job, not an agent),
/// an unknown agent, or a settled call.
pub fn waited_agent<'a>(
    entry: &Entry,
    by_agent: &'a BTreeMap<String, Vec<Entry>>,
    agents: &[AgentSummary],
) -> Option<&'a [Entry]>;

/// The last `LIVE_ROWS` lines of `entries` as the app draws them, each behind the gutter;
/// empty when the agent has drawn nothing yet.
pub fn tail_rows(entries: &[Entry]) -> Vec<String>;

/// The last `LIVE_ROWS` lines of streaming text.
pub fn last_rows(text: &str) -> Vec<&str>;
```

`waited_agent` mirrors `App::live_tail`'s match: `Entry::Tool { tool == "job_output",
status: Pending, call }`, rejecting `call.starts_with("job-")`, looking up `call.trim()` in
`by_agent`, else finding the `AgentSummary` whose `name` equals it and looking up its `id`.

`tail_rows` walks the agent's entries from the end, calling `select::blocks` on one entry at a
time (`&entries[i..=i]`; no tails of its own, no reasoning opened, so a streaming reasoning card
in the subagent still shows its rows), splitting each block's parts into lines, and stops once
`LIVE_ROWS` lines are collected, as `Transcript::tail_rows` does on the host. A long subagent
transcript costs only its tail. Lines are the unit, not wrapped rows: the app never wraps transcript lines.

### Computing tails per view

`View` gains `tails: BTreeMap<usize, Vec<String>>`, keyed by the index into `View::entries`.
`Mirror::view` fills it for the transcript on screen (main or a subagent's, as the TUI's
`live_lines_with` applies to whichever transcript is shown): for each pending entry,
`live::waited_agent(...)` then `live::tail_rows(...)`, keeping only non-empty results. A subagent
view tails the grandchild it waits on, from `Mirror::entries_by_agent`, which holds every agent's
transcript because the host mirrors every agent view to devices; the TUI does the same by tailing
`app.shown()` with `live_tail` resolving against all agent views. A pending
`job_output` is rare (one or two per screen), so computing it each frame costs little.

### Blocks

`select::blocks` gains the tails:

```rust
pub fn blocks(
    entries: &[Entry],
    open_reasoning: impl Fn(usize) -> bool,
    tails: &BTreeMap<usize, Vec<String>>,
) -> Vec<Block>;
```

- **Pending call tail.** A tool's block gets one extra `Part` with `ColorTag::Dim` holding the tail
  rows joined by `\n`, after its other parts. `copy` is computed before the tail is added, so the
  tail is drawn but not copied. The tail lives inside the tool's block and is not a block of its
  own, so a tail appearing, growing or vanishing never shifts block indices or an active
  selection.
- **Streaming reasoning.** Reasoning blocks do not change: a reasoning entry yields a block only
  while its toggle is open, streaming or not. The closed streaming card is drawn but is not a
  block, so it is never selected or copied, and its settling never changes the block list. (Were
  it a block, settling would drop it in the same diff batch that `Set`s the next entry, whose first
  block would take its index, and a selection on the card would silently copy that other text.)
  In `ui/session.rs`, right after `reasoning_toggle`, an entry with `streaming: true` whose toggle
  is closed draws `live::last_rows(text).join("\n")` with `colored_line(ui, DIM, ..)` when it is
  non-empty, and pushes the card's rect, spanning `state.content_x`, onto `state.toggle_rects`, so
  a long press on the card starts no selection, as on the toggle. It records no block span. The
  toggle row stays as it is (`+ reasoning ...`), so the card sits under its toggle: the toggle is
  the card's header, the way `thinking` is in the TUI. To copy reasoning, the person opens the
  toggle, which shows the full text as a block, as today.

`ui/session.rs` passes `&view.tails`; `draw_block` needs no change since every part is drawn
with `colored_line`.

```
[job_output] worker - ...           <- Pending colour
  : [read] src/lib.rs - ok          <- Dim, the tail part (not copied)
  : I found the parser; now
  : checking the tests.
+ reasoning ...                     <- toggle (closed)
The user wants the tail…            <- Dim, last 5 lines while streaming (not a block)
```

## Implementation Steps

1. **Model** — `rust/fontaine-android/src/model.rs`: add `call: String` to `Entry::Tool`, decode
   it, and extend `an_unknown_entry_kind_decodes_to_a_placeholder_and_the_rest_still_decode` to
   assert `call == "x"`. Update every `Entry::Tool { .. }` construction in the crate's tests.
2. **Live module** — create `rust/fontaine-android/src/live.rs` with `LIVE_ROWS`, `LIVE_GUTTER`,
   `waited_agent`, `tail_rows`, `last_rows` and their unit tests; register it in `lib.rs`.
3. **Blocks** — `rust/fontaine-android/src/select.rs`: add the `tails` parameter and the tail
   part on tool blocks (excluded from `copy`); reasoning blocks are unchanged. Update the existing
   tests' calls (`none_open` plus an empty map) and the doc comment on `blocks`.
4. **View** — `rust/fontaine-android/src/app.rs`: add `tails` to `View` and fill it in
   `Mirror::view`.
5. **Session screen** — `rust/fontaine-android/src/ui/session.rs`: pass `&view.tails` to
   `select::blocks`, and draw the closed streaming reasoning card after its toggle as described
   under Blocks (not a block; its rect joins `toggle_rects`).
6. **Host parity test** — `rust/fontaine-tui/src/remote/event.rs`: in
   `the_android_mirror_decodes_what_the_host_publishes`, add a pending `job_output` call with
   `args: {"id": "worker"}` and assert the mirrored `Entry::Tool` has `call == "worker"`; also
   assert a streaming reasoning entry decodes with `streaming: true` and its live text. Stream
   it on the agent view, after its user line: `host.view_of("a1".into()).transcript.on_event(
   SessionEvent::ReasoningDelta(..))`, so it is the last entry of that transcript (later pushes on
   the main transcript call `finish_streaming` and would settle it). Assert on
   `mirrored.agent_entries["a1"]` and change the existing `== vec![User(..)]` assertion there to
   `[User(..), Reasoning { streaming: true, .. }]`.
7. **Docs** — `docs/android.md`: update the reasoning line (~193) and the selection paragraph
   (~184-192) for the streaming card and the subagent tail.

## Files to Modify

- `rust/fontaine-android/src/model.rs`
- `rust/fontaine-android/src/live.rs` (new)
- `rust/fontaine-android/src/lib.rs`
- `rust/fontaine-android/src/select.rs`
- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/ui/session.rs`
- `rust/fontaine-android/src/ui/tests.rs`
- `rust/fontaine-tui/src/remote/event.rs`
- `docs/android.md`
- `CHANGELOG.md` (through the `pr` step)

## Decisions

- 2026-12-15: The tail is drawn inside the tool block, not as its own block, so a tail appearing,
  growing or vanishing never shifts block indices or a selection.
- 2026-12-15: The tail is drawn but not copied; copying the call gives the call.
- 2026-12-15: Tails are computed in the view model (`Mirror::view`), not in `ui/`, so the logic is
  unit-testable without ImGui.
- 2026-12-15: `LIVE_ROWS` is repeated because `fontaine-android` cannot depend on `fontaine-tui`.
- 2026-12-15: No separate `thinking` header; the reasoning toggle row is the header.
- 2026-12-15: AFK: The closed streaming reasoning card is drawn but is not a selectable block (a
  long press on it selects nothing); as a block, its settling would hand its index to the next
  entry's block and Copy would copy other text. Opening the toggle still selects the full text.

## Documentation

- `docs/android.md`: the transcript section says streaming reasoning shows its last rows under
  its toggle, not selectable (open the toggle to select it), and that settled reasoning stays
  collapsed; a pending `job_output` that waits on a
  subagent shows that agent's last rows dimmed under it, drawn but not copied with the call.

## Testing Strategy

All of it is reachable with constructed inputs, so it is unit tests:

- `model.rs`: `call` decodes; an absent `call` decodes to empty.
- `live.rs`:
  - `waited_agent` resolves by id and by name; returns `None` for a `job-…` id, an unknown name, a
    settled call, a tool other than `job_output`, and an empty `call`.
  - `tail_rows` returns the last 5 lines behind the gutter across several entries, includes a
    streaming subagent reasoning card's rows, and is empty for an agent with no drawn entries.
  - `last_rows` keeps the last 5 lines and handles a trailing newline.
- `select.rs`:
  - a tool block with a tail draws the tail as a last `Dim` part and its `copy` does not contain
    it; block count is the same with and without the tail.
  - extend `reasoning_is_a_block_only_while_open`: a closed reasoning entry yields no block
    whether `streaming` is true or false; open, its full text.
- `app.rs`: `Mirror::view` fills `tails` for a pending `job_output` in the main conversation from a
  snapshot carrying `agent_entries` and `status.agents`; a `Set` on the subagent grows the tail;
  an `AgentGone` drops it.
- `ui/tests.rs`: with a pending `job_output` and a subagent that has drawn lines, the tool's block
  span is taller than with no subagent entries (the tail is drawn).
  - `a_streaming_reasoning_card_is_drawn_but_never_selected`: with `[User, Reasoning { streaming:
    true, 7 lines }]` and the toggle closed, the card is drawn under its toggle (`toggle_rects`
    holds two rects, the second below the first and taller than one line) while `block_spans`
    holds only the user block; a long press on the card leaves `block_selection` `None`; and with
    block 0 selected, a frame where the reasoning settles and a new `Assistant` entry follows keeps
    the selection and `copy_text` still gives the user line.
- `fontaine-tui` parity test: the host's real `call` and streaming reasoning decode as the app
  expects.

## Manual Verification

On a device attached to a running session (`fontaine attach`, see `docs/android.md`), start a
subagent and have the main agent `job_output` it, then check that the subagent's last rows scroll
under the pending card and that reasoning streams under a closed toggle. It is manual because the
real ImGui/Android draw is only reachable on a device; every decision it depends on is unit
tested above.
