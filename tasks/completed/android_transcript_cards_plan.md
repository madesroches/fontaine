# Android Transcript Cards Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1088

## Overview

In the Android app a settled reasoning cell is a full-width, filled, bordered button reading
`+ reasoning`, and nothing else: it is the only transcript entry whose closed state carries no
information, it draws as action chrome inside the prose, and it costs about two and a half text
lines to show nothing — a busy AFK run becomes a column of empty bars. This plan makes every
folding card (reasoning, tool, shell) draw as a normal transcript cell whose extent and
expandability are shown graphically — a rail in the left gutter spanning the card, and a drawn
triangle beside its first row when it can be expanded — with a capped preview of rows and a
`… +N rows` marker, and a tap anywhere on the card flipping it between the preview and the whole
content the device already holds. Reasoning is not labelled: the app is not limited to a text
console, so its card needs no `thinking`/`reasoning` header. The plan also fixes the open-state
bookkeeping, which today is keyed only by agent and entry index and so leaks across sessions and
survives a transcript truncation.

## Current State

- **Toggle row.** `reasoning_toggle` (`rust/fontaine-android/src/ui/session.rs:404`) draws the
  full-width `styled_button` (`ui/widgets.rs:120`) labelled `+ reasoning` / `- reasoning` /
  `+ reasoning ...` in the `NEUTRAL` palette, the same chrome as drawer tiles and dialog buttons.
  `widgets::record_item_rect` records it under `reasoning-N` for the ImGui tests.
- **Reasoning blocks.** `select::blocks` (`rust/fontaine-android/src/select.rs:123`) takes
  `open_reasoning: impl Fn(usize) -> bool` and emits a reasoning block only while it is true
  (`select.rs:217-226`). A closed streaming reasoning entry is drawn by `reasoning_card`
  (`session.rs:443`) as its last `LIVE_ROWS` (5, `live.rs:10`) rows; it is not a block, and its
  rect joins `state.toggle_rects` so a long press on it selects nothing. `live::tail_rows`
  (`live.rs:48`) calls `select::blocks` with `|_| false`, plus a special case for streaming
  reasoning.
- **Tool and shell previews.** A tool's block draws its `[tool] summary - mark` line, the first
  `TOOL_ARG_LINES` (6, `select.rs:15`) argument rows followed by `… N more rows`
  (`select.rs:180-190`), the failure or denial reason, and the first `TOOL_OUTPUT_LINES` (6,
  `select.rs:13`) output lines with no marker at all (`select.rs:193-200`); the host's
  head-and-tail output clipping (`fontaine_remote::mirror::ToolOutput::clipped`) is never shown.
  A `job_output` tail part is drawn after the output and is not copied. A shell's block draws
  `$ command` and its whole output (`select.rs:207-216`).
- **Drawing.** `draw_block` (`session.rs:357`) draws each `Part` as one unwrapped (or wrapped,
  when the drawer's wrap is on) text item — `colored_line` for a coloured tag, `ui.text` for
  `Plain` — and records the block's vertical span; `DrawList` (`ui/imgui.rs:377-462`) exposes
  `add_rect_filled`, `add_rect`, `add_line`, `add_circle_filled`, `add_text`, `add_text_font`,
  `add_image_quad`, `clip_rect_min` and `clip_rect_max` on the current window's draw list. There
  is no filled-triangle wrapper, and `igIndent`/`igUnindent` are not wrapped.
- **Whole content.** The host ships reasoning and tool output kept head-and-tail to
  `OUTPUT_KEEP_BYTES` (64 KiB, `fontaine-tui/src/transcript.rs:39`) with a `clipped` flag,
  arguments kept to `ARG_KEEP_BYTES`, and every wire field capped at `FIELD_CAP` (256 KiB); no
  protocol change is needed.
- **Open state.** `UiState::open_reasoning` is a `HashSet<(String, usize)>` of
  `(agent id, entry index)` (`ui/state.rs:26`), `""` for main, in the one `UiState` an `Activity`
  keeps for its whole life (`android/mod.rs:628`, `ui_state`). It is never pruned: opening
  reasoning at index 3 in one session opens index 3 in every other session's main transcript, and
  indexes past a truncation stay open for whatever later takes them. Opening or closing shifts
  every later block index, so `session()` clears the block selection when a toggle fired
  (`session.rs:165-167`).
- **Tap guards.** `drag_scroll` sets `state.swallow_tap` when a press stops a fling
  (`session.rs:287`); `session()` computes `no_toggle = state.swallow_tap || long_release`
  (`session.rs:56-58, 137`); `selection_gestures` fires the long press, skipping it on a rect in
  `state.toggle_rects` (`session.rs:542-554`), and clears a block selection on a release without
  a long press or drag (`session.rs:574-582`).
- **State key.** `Mirror::view` (`rust/fontaine-android/src/mirror.rs:497`) builds the `View`
  (`app.rs:240`) and does not carry the session key; `App::view` (`app.rs:720`) has
  `self.selected: Option<SessionKey>`. The mirror applies transcript events in `Mirror::apply`
  (`mirror.rs:402`) and replaces everything from a snapshot in `Mirror::on_client_event`
  (`mirror.rs:342`); neither records that a transcript was cut.
- **TUI for reference.** The terminal draws a settled reasoning card as a dim `thinking` header
  over its first `REASONING_ROWS` (5) wrapped rows and `… +N rows`
  (`fontaine-tui/src/transcript.rs:1611-1688`), and its full view adds a `… clipped` note when
  `clipped`; a tool's full output does the same (`transcript.rs:1865`). The header is a console
  necessity the app does not share.

## Design

### One card shape

Every folding card is one selectable block drawn as ordinary transcript text: no frame, no fill,
no label. Only the entries that already name something keep their first line — a tool's
`[tool] summary - mark` in its status colour and a shell's `$ command` in the user colour; a
reasoning card has no header line at all. What says "these rows are one card" is drawn beside
them, not written into them.

| Card | Folded (default) | Expanded |
|---|---|---|
| Reasoning | first 5 rows, `… +N rows`; while streaming: last 5 rows, no marker | the whole kept text, `… clipped` when `clipped` |
| Tool | `[tool] summary - mark`, first 6 arg rows + `… +N rows`, reason, first 6 output lines + `… +N rows`, tail rows | `[tool] summary - mark`, all arg rows, reason, all output lines + `… clipped` when `output.clipped`, tail rows |
| Shell | `$ command`, first 5 output rows + `… +N rows` | `$ command`, whole output |

### Card extent and disclosure

The rail and the triangle are drawn on the transcript's draw list and add no height: a card's
rows are the same line boxes as plain text, with no padding above or below, so a folded card
costs exactly its preview rows. The only layout cost is the gutter's left indent on a card's
text. Neither decoration depends on a font glyph:

- **Gutter and rail.** A card's rows are indented by a fixed `CARD_GUTTER_DP` (14 dp, scaled by
  the frame's density), and a 2 dp-wide rounded rail in `DIM` at 45% alpha runs the full height
  of the block in that gutter. The rail is the card's extent: it starts at the first row's top
  and ends at the last row's bottom, so an expanded card visibly grows its rail.
- **Triangle.** A 6 dp filled triangle, drawn with the same colour, sits in the gutter beside
  the first row: pointing right when the card is folded, down when it is expanded. It is drawn
  only when a tap would reveal or hide something (see What folds) — a card with nothing hidden and
  nothing clipped shows its rail but no triangle, and a tap on it does nothing.
- **Streaming.** A reasoning card whose entry is still streaming draws its rail (and triangle,
  when it has one) in `ACCENT` instead of the dim colour: the accent bar is the liveness cue the
  `+ reasoning ...` label used to give, and it settles to `DIM` with the entry.
- **No relocation.** The rail and triangle live in content coordinates, inside the transcript
  child's clip rect, so they scroll vertically with the card and sideways with a long line. The
  indent narrows the card's wrap width by `CARD_GUTTER_DP` scaled: the wrap's right edge stays
  the window edge, and a long card line wraps there.

`draw_block` gains the frame's `scale` and the block's `Entry` (from `session()`'s loop), which
tell it whether the block is a card at all and whether it is streaming reasoning — the rail
colour and card-ness come from the entry, not from `parts` or `toggles`. It indents a card's
parts (new `Ui::indent` / `Ui::unindent` guards around `igIndent` / `igUnindent`), and after
drawing the parts draws the rail from the block's top to its bottom and the triangle at the
first row's line centre (new `DrawList::add_triangle_filled`). The block's recorded span and the
selection highlight keep the unindented left edge, so the highlight covers the gutter as it
covers the card.

The **rows and markers** keep their present colours: `DIM` for reasoning rows and tool args,
`Output` for tool and shell output, `USER` for `$ command`, the tool header in its status
colour. A folded preview that hides rows ends with `… +N rows` (`N` hidden line count) — one
wording wherever rows are hidden, replacing today's `… N more rows` on tool args (the docked
approval card keeps its `… N more rows`); a folding card with nothing hidden (the streaming
tail, or one foldable only for its `… clipped` note) carries no marker — and an expanded card
adds, when the host flagged the text clipped, `… clipped: only the first and last 32 KiB of the
reasoning are kept` (or `of the output`), the terminal's full-view wording, because "whole" is
not whole when the host already dropped the middle. Both markers stay as text rows in the
colour of the rows they follow: a count is information, not a label.

**What folds.** A card is foldable while it has something a tap would reveal: content with
more rows than the folded preview draws — settled reasoning or a shell with more than 5 rows,
streaming reasoning with more than 5 rows (its folded tail then differs from its whole), a
tool with more than 6 arg rows or more than 6 output lines — or text the host flagged clipped
(`Entry::Reasoning.clipped` or `Entry::Tool.output.clipped`, whose expanded card adds the
`… clipped` note even within the preview caps). `Block` carries that as `toggles: bool` so the
drawing and gesture layers never recompute it.

**Tool card order** stays header, args, failure/denial reason, output, clipped note, tail. The
`job_output` tail is drawn the same folded and expanded: it is a live glance, not the call's
content, and folding must not hide it. **Empty reasoning:** a reasoning entry whose shown text
is empty draws no block, streaming or settled, like every other entry that draws nothing.

**Caps.** The preview caps stay as they are — 6 for tool args and tool output, and a new
`CARD_ROWS: usize = 5` in `select.rs` for reasoning and shell.

### `select::blocks`

`blocks` keeps its shape and loses the reasoning special case:

```rust
pub fn blocks(
    entries: &[Entry],
    expanded: impl Fn(usize) -> bool,
    tails: &BTreeMap<usize, Vec<String>>,
) -> Vec<Block>;

pub struct Block {
    pub entry: usize,
    pub parts: Vec<Part>,
    pub copy: String,
    /// A tap on this block flips the entry's expanded state; set when the folded preview hides
    /// rows or the host clipped the text.
    pub toggles: bool,
}
```

Each card arm builds its preview or whole parts (including the markers), sets `toggles`, and
composes `copy` from the drawn parts: what is copied is what is on screen at the moment of Copy,
markers included. Reasoning copies its shown text (folded preview or whole, with the marker or
clipped note); tool and shell copy their first line and body parts as today, the tool tail
staying out of `copy`. Every entry yields the same number of blocks in both states (one for a
tool, a shell or a reasoning entry that shows text), so a toggle never shifts a later block's
index.

`live::tail_rows` passes `|_| false`, so a subagent's tail shows the folded cards' rows as the
app draws them; its streaming-reasoning special case goes because a streaming reasoning entry is
a block now.

### Open state and pruning

`UiState` replaces `open_reasoning` with `expanded: HashSet<(String, usize)>` (agent id, entry
index) plus the pair it was collected for:

```rust
/// Cards the person expanded, by agent on screen (empty is main) and entry index.
pub(super) expanded: HashSet<(String, usize)>,
/// The session and transcript epoch `expanded` belongs to; any change clears it.
pub(super) expanded_for: Option<(Option<SessionKey>, u64)>,
```

The view supplies both halves:

- `View` gains `session: Option<SessionKey>` and `epoch: u64`. `Mirror::view` takes the session
  key from `App::view` (`self.selected`) and reads `Mirror`'s new `transcript_epoch: u64`.
- `Mirror::transcript_epoch` starts at 0 and is incremented by one in `Mirror::apply` for a
  `RemoteEvent::Truncate` or `RemoteEvent::AgentGone`, and in the `ClientEvent::Snapshot` branch
  that calls `apply_snapshot`. An epoch rather than a length check is what makes a truncation
  reliable: a rewind or `/clear` followed by new entries in the same batch of queued events
  never shows a shorter `entries` slice to the UI, and would otherwise reopen a stale index.

`session()` compares `expanded_for` with `(view.session, view.epoch)` each frame and clears
`expanded` when it differs. In-memory only, never persisted across restarts.

### Tap to toggle

`reasoning_toggle`, `reasoning_card`, `state.toggle_rects`, `no_toggle` and `long_release` all go:
the cards are drawn by `draw_block` like every other block (it already draws every `Part` with
the part's colour, and already records each block's span).

The toggle is decided on the release that ends a tap, inside `selection_gestures`, which runs
after the rows are drawn with this frame's spans:

- A tap is a release with `press_owned`, no `touch_cancelled`, no `long_press_handled` and no
  `is_mouse_drag_past_threshold` — the guards the selection-clearing release has today.
- With a block selection active, the tap only clears the selection, as every tap does today,
  including a release that stopped a fling: `swallow_tap` does not gate this branch.
- Otherwise, if the tap has no `swallow_tap` (it did not stop a fling, the toggle's guard
  today), `mouse_pos().y` lies inside a block's span and that block `toggles`, flip
  `(owner, block.entry)` in `state.expanded`. Strict span containment, not `select::block_at`'s
  nearest block, so a tap in the gap between two cards toggles nothing.
- A press on a card scrolls like a press anywhere else, and a long press on a card selects it as
  a block (it is a block now) without toggling.

`session()` passes `&blocks` and `owner` to `selection_gestures`; the `if toggled {
clear_block_selection() }` branch goes away because toggling no longer moves any block index.

```
> fix the flaky test                       User
┃ The failure is a timing race...          Dim rows; rail in the gutter, triangle beside row 1
┃ …                                         (folded: triangle points right)
┃ … +3 rows                                 Dim, marker
┃ [bash] cargo test -p fontaine foo - ok    Ok-coloured first line
┃ call: cargo test ...                      Dim, first 6 arg rows
┃ …
┃ … +2 rows                                 Dim
┃ running 1 test                            Output, first 6 output lines
┃ …
┃ … +4 rows                                 Output
┃ $ git status --short                      User, shell folded
┃  M rust/src/foo.rs                        Output, first 5 rows
┃ …

tap a card -> its triangle points down, its rail grows to the whole content
```

## Mockups

- `tasks/android_transcript_cards_mockups/option-a-gutter-rule.html` — the chosen shape: a dim
  rail in the left gutter plus a drawn triangle, folded beside expanded.

## Implementation Steps

1. **Card constants and drawing helpers** — `rust/fontaine-android/src/ui/widgets.rs`: add
   `CARD_GUTTER_DP: f32 = 14.0` and the rail, triangle and alpha colours. `ui/imgui.rs`: add
   `DrawList::add_triangle_filled` (wrapping `ImDrawList_AddTriangleFilled` the way
   `add_circle_filled` does) and `Ui::indent` / `Ui::unindent` guard tokens (wrapping `igIndent` /
   `igUnindent`).
2. **Cards in `select.rs`** — rename the closure to `expanded`; give `Block` the `toggles` field,
   set from hidden rows or a clipped flag; build the reasoning, tool and shell previews and
   wholes with the markers, clipped notes and `copy` as under `select::blocks`; drop the
   closed-reasoning rule (an empty reasoning entry yields no block); update the doc comments.
   Update the existing tests and add the new ones.
3. **Tail** — `rust/fontaine-android/src/live.rs`: `tail_rows` drops its streaming-reasoning
   special case and passes `|_| false`; update the module doc and the `LIVE_ROWS` doc to drop
   the streaming reasoning mention; adjust its test to expect a folded card's rows; delete
   `last_rows` and `last_rows_keep_five_lines_and_ignore_a_trailing_newline` (`LIVE_ROWS` stays
   for `tail_rows`).
4. **Epoch and view** — `rust/fontaine-android/src/mirror.rs`: add `transcript_epoch` to `Mirror`,
   bump it for `Truncate`, `AgentGone` and a snapshot; add `epoch` to `View` and take
   `session: Option<SessionKey>` in `Mirror::view`. `rust/fontaine-android/src/app.rs`: pass
   `self.selected` into `Mirror::view` and add the two fields to `View`.
5. **State** — `rust/fontaine-android/src/ui/state.rs`: replace `open_reasoning` with `expanded`
   and `expanded_for`, delete `toggle_rects`, update the comments on `reset_scroll_x` (drop "or
   lines started wrapping"), `swallow_tap` and `cancel_touch`.
6. **Session screen** — `rust/fontaine-android/src/ui/session.rs`: clear `expanded` when
   `(session, epoch)` changes; build the blocks with the `expanded` closure; delete
   `reasoning_toggle`, `reasoning_card`, `long_release`, `no_toggle`, the wrap-on
   `reset_scroll_x` branch and its comment, and the per-entry reasoning branch; pass
   `frame.scale` and the block's `Entry` to `draw_block`, which takes card-ness and the
   streaming flag from the entry (card-ness from its kind, not from `parts` or `toggles`) and
   indents a card's parts and draws its rail and triangle; toggle on tap in
   `selection_gestures` (`&blocks`, `owner`); delete the long-press
   `toggle_rects` check and the index-shift selection clear; remove the imports the deletions
   orphan (`HashSet`, `NEUTRAL`, `styled_button` and `crate::live`); update the comments that name
   the reasoning button.
7. **Tests** — rewrite the toggle tests in `rust/fontaine-android/src/ui/tests.rs` against block
   spans instead of `rect_of("reasoning-0")`, and add the ones listed under Testing Strategy;
   add the epoch, session and view tests in `mirror/tests.rs` and the block tests in `select.rs`.
8. **Docs** — `docs/android.md` as under Documentation; `CHANGELOG.md` through the `pr` step.

## Files to Modify

- `rust/fontaine-android/src/select.rs`
- `rust/fontaine-android/src/live.rs`
- `rust/fontaine-android/src/mirror.rs`
- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/ui/imgui.rs`
- `rust/fontaine-android/src/ui/widgets.rs`
- `rust/fontaine-android/src/ui/state.rs`
- `rust/fontaine-android/src/ui/session.rs`
- `rust/fontaine-android/src/ui/tests.rs`
- `rust/fontaine-android/src/mirror/tests.rs`
- `docs/android.md`
- `CHANGELOG.md` (through the `pr` step)

## Decisions

- 2026-12-29: Supersedes the 2026-12-15 line "No separate `thinking` header; the reasoning toggle
  row is the header" in `tasks/completed/android_streaming_cards_plan.md`: a reasoning card has no
  header line or label at all; every folding card's extent and expandability are shown with a
  gutter rail and a drawn triangle, and a tap anywhere on a card toggles it.
- 2026-12-29: The card's extent is a gutter rail with a drawn triangle (the mockup's option A),
  not a tinted panel: a transcript full of panels is a stack of boxes, the weight the filled
  reasoning button was criticised for.
- 2026-12-29: The disclosure mark is a filled triangle drawn on the draw list, not a font glyph
  and not text.
- 2026-12-29: A card adds no vertical padding; a folded card is exactly its preview rows tall.
- 2026-12-29: A streaming reasoning card's rail and triangle take the accent colour as its
  liveness cue instead of a `...` suffix.
- 2026-12-29: The tool header keeps its status colour; only the reasoning rows and tool args are
  dim.
- 2026-12-29: One marker wording, `… +N rows`, wherever a folded preview hides rows, replacing
  `… N more rows` on tool arguments; the docked approval card keeps `… N more rows`. A folding
  card with nothing hidden — the streaming tail, or one foldable only for its `… clipped`
  note — carries no marker.
- 2026-12-29: Expanded reasoning and expanded tool output add the terminal's `… clipped` note
  when the host flagged the text clipped, since "whole" is what the host kept, not the whole
  generation.
- 2026-12-29: A card with nothing hidden (rows within the preview cap and neither a clipped
  reasoning entry nor a clipped tool output) draws its rail but no triangle and does not toggle;
  a reasoning entry with no shown text draws no block.
- 2026-12-29: The `job_output` tail is drawn in both states; folding the call does not hide the
  agent it waits on.
- 2026-12-29: The closed streaming reasoning card is a selectable block (the archived decision's
  reason — an index handed on as it settles — is gone, because it keeps its index when settled).
- 2026-12-29: Card state is cleared when the session or the session's transcript epoch changes,
  the epoch bumped by `Truncate`, `AgentGone` and a snapshot. The epoch is one session-wide
  counter, not per agent, so another agent's truncation folds every open card in the session.

## Documentation

`docs/android.md`:

- The selection paragraph (lines 187-198): reasoning is selectable whether folded or expanded;
  a card copies as shown; a tap on a card with a selection active only clears the selection; a
  long press on a card selects it; replace the copy parenthetical "the summary, its argument
  rows, the failure or denial reason, and the first six lines of output" with every row the card
  draws, the `… +N rows` markers and the `… clipped` note included; drop "toggling a reasoning
  row", "Holding a reasoning toggle selects nothing" and "opened reasoning", keeping that
  tapping the transcript or switching agents clears the selection.
- The tool card paragraph (199-201): first six arg rows and first six output lines, each with
  `… +N rows`, and a tap on the card expands it to every argument row and the whole output the
  host kept, with a `… clipped` note when the host clipped the output.
- The reasoning paragraph (204-206): a reasoning card has no label — a rail in the left gutter
  marks its extent and a triangle beside its first row says it can be expanded; it shows its
  first five rows (streaming: the last five, with the rail in the accent colour), `… +N rows`
  when more were hidden, and a tap expands it to the kept text with a `… clipped` note when the
  host kept only its ends. Shell commands fold the same way.

## Testing Strategy

All of it is reachable with constructed inputs, so unit tests cover it:

- `select.rs`:
  - folded reasoning: first five rows then `… +3 rows`, and no header part of any kind; `copy`
    is those rows and the marker; expanded: every row; `clipped` adds the note; streaming folded
    shows the last five rows with no marker.
  - foldable: five rows or fewer and not clipped sets `toggles = false`; six does; a clipped
    reasoning entry or a clipped tool output sets `toggles = true` even within the caps, and
    expanding it shows the `… clipped` note.
  - empty settled or streaming reasoning yields no block.
  - tool folded: the status-coloured first line, the marked args, the reason and the marked
    output; only args beyond six, output beyond six or a clipped output make it foldable;
    expanded draws every arg row and output line and copies them; a clipped output adds the
    note; the tail is drawn in both states and never copied.
  - shell folded and expanded, with the same foldable rule.
  - block count is the same folded and expanded for every card kind, and a reasoning entry is one
    block in both states.
- `live.rs`: `tail_rows` includes a folded reasoning or tool card's rows and drops the
  streaming-reasoning special case.
- `mirror/tests.rs` / `app.rs`: `view().epoch` bumps on a `Truncate`, an `AgentGone` and a
  snapshot, and not on `Set`/`Append`; `view().session` is the selected key and `None` on the
  idle mirror.
- `ui/tests.rs` (ImGui harness):
  - tapping inside a folded reasoning card's span (from `state.block_spans`) expands it — the
    span grows and `state.expanded` holds `("", 1)` — and tapping again folds it; the same for a
    tool and a shell card; a tap on a non-foldable card changes nothing.
  - the drawn card's rail, triangle and indent from the frame's draw list: the rail spans the
    block's height in the gutter in `DIM`, and in `ACCENT` while its reasoning entry streams;
    the triangle is present beside the first row, pointing right folded and down expanded, and
    absent when `toggles` is false; the card's first row starts `CARD_GUTTER_DP` scaled past the
    unindented left edge.
  - a card's rows wrap at the window's right edge: with wrap on, a long card line wraps into
    several rows whose right edge is the window edge, and the block spans more than one row.
  - a tap with a block selection active clears the selection and does not toggle.
  - a long press (45 idle frames) on a card selects it and does not toggle.
  - a drag starting on a card scrolls and does not toggle; a tap that stopped a fling (the
    existing fling-then-tap sequence) does not toggle, and with a block selection active it
    clears the selection and still does not toggle; `cancel_touch` during a press does not
    toggle (replaces `a_cancelled_touch_neither_toggles_a_reasoning_row_nor_flings`, which used
    `rect_of("reasoning-0")`).
  - a streaming reasoning card is one block, selectable and copied as drawn, and its open state
    and block index survive it settling with an assistant entry appended after it (replaces
    `a_streaming_reasoning_card_is_drawn_but_never_selected`).
  - open state does not leak across sessions: bind two sessions (`set_bindings` with `up(5, 1)`
    and `up(6, 1)`), snapshot the same card into each through
    `ControllerEvent::Session(session_key(5|6), ..)`, expand the card in session 5, then
    `open_session(session_key(6))` with the same `UiState` and the card is folded (the pattern at
    `app.rs:1106-1129`). Across a truncation: bumping the epoch (a `Truncate` event through the
    app) folds an open card.
  - the tool card's block span is taller expanded than folded.

## Manual Verification

On a device attached to a running session (`fontaine attach`, see `docs/android.md`), open a
session that ran a few tools with long reasoning and judge how it looks: that the rail and
triangle read cleanly against the prose, that the accent rail on a streaming reasoning card is
a clear liveness cue, and that selection highlights and wrapped lines still look right inside
indented cards. The rail's extent and colour, the triangle and the indent are unit tested
above; only the visual judgement is left to the device.
