# An Empty Thinking Block Renders No Card Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1101

## Overview

A provider that streams a whitespace-only reasoning delta as a placeholder between blocks makes the
TUI draw a `thinking` header over a blank dim row: `Transcript::on_event` opens a streaming
`Entry::Reasoning` for any `ReasoningDelta`, and `reasoning_lines` drops a blank card only once it
has settled. The fix makes a blank reasoning card draw no rows at all — streaming or settled, on
every renderer — while keeping the entry, so the deltas that follow still coalesce into one card
and a settled copy still reaches it.

## Current State

- `Transcript::on_event` (`rust/fontaine-tui/src/transcript.rs:731`) opens a streaming
  `Entry::Reasoning` for every `SessionEvent::ReasoningDelta`, whitespace included, and otherwise
  appends to a trailing one.
- `reasoning_lines` (`rust/fontaine-tui/src/transcript.rs:1624`) takes
  `source = if *streaming { live } else { text }` and returns early only when
  `source.trim().is_empty() && !*streaming` (`:1636`). A streaming card always pushes the `thinking`
  header (`:1640`) and then one indented row per line of `source`, so a lone `" "` draws the header
  plus an empty body row until the next settled event pops the card in `finish_streaming`
  (`transcript.rs:514`, pop at `:551`).
- `empty_settled_reasoning_is_dropped` (`rust/fontaine-tui/src/transcript/tests.rs:1513`) exercises
  settled `Reasoning("")` / `Reasoning("  \n")` and `think(&mut t, "")` followed by settle or
  `interrupt_pending`; it never renders a whitespace-only delta while it streams.
- Every terminal renderer of a reasoning entry goes through `reasoning_lines`: `entry_lines`
  (`transcript.rs:1573`) for the live area and scrollback, `verbose_render` (`transcript.rs:1031`)
  for the transcript view. `label` (`rust/fontaine-tui/src/linear.rs:262`) and `expanded_card`
  (`linear.rs:336`) print `thinking:` with no blank check, and `transcript_print` (`linear.rs:404`)
  routes settled reasoning to `expanded_card`.
- The Android app draws its own blocks from `mirror::Entry::shown_reasoning()`
  (`rust/fontaine-android/src/select.rs:318-324`), guarded by `text.is_empty()`, so a whitespace-only
  streaming entry yields a folded card with a blank row; `live::tail_rows`
  (`rust/fontaine-android/src/live.rs:48`) builds on the same `select::blocks`.
- A settled whitespace-only reasoning card cannot normally exist: `settle_reasoning`
  (`transcript.rs:612`) refuses a blank card of its own, `settle_card` (`transcript.rs:652`) pops a
  blank trailing card, and `finish_streaming` (`:551`) pops a blank trailing streaming card. One path
  leaves one: a card interrupted by another entry (so `ended == false`, `streaming == false`) and
  then settled by a whitespace-only `Reasoning` copy — `settle_card(i, full, trailing = false)`
  replaces the card's whole text with that copy, leaving a blank settled entry mid-list. The TUI
  drops it at render (the settled branch of the guard above); linear mode prints it.

## Design

Four small changes: no new state, no wire change, no `mirror::Entry` change.

1. **`reasoning_lines` draws nothing for a blank source.** Delete the `&& !*streaming` clause so the
   guard reads

   ```rust
   let source = if *streaming { live } else { text };
   if source.trim().is_empty() {
       return;
   }
   ```

   The entry stays in `entries`, so a following delta appends to it (coalescing unchanged), a
   settled `Reasoning` copy still reaches it through `settle_reasoning` and replaces or pops it, and
   `finish_streaming` still pops a blank card when the next settled event arrives. Drawing zero rows
   leaves nothing in the live area or scrollback, so there is no gap where the entry sits.

2. **Linear mode agrees.** `label`'s `Entry::Reasoning` arm (`linear.rs:262`) and `expanded_card`
   (`linear.rs:336`) return without output when `text.trim().is_empty()`. This is the
   interrupted-card case above, not the streaming one: `commit_entries` never commits a trailing
   reasoning card it is not flushing (`transcript.rs:1112-1117`) and the flush path pops a blank
   card before committing it.

3. **Android.** `rust/fontaine-android/src/select.rs:322` becomes `if text.trim().is_empty() {
   continue; }`, so a whitespace-only streaming entry yields no block and `live::tail_rows` drops it
   with it.

4. **`settle_card` is left as it is.** A whitespace-only settled copy replacing a card's text is the
   provider's copy being authoritative, and the resulting entry draws no rows in any renderer;
   removing it from mid-list would have to renumber `follow_ups` and `mirror_local`.

## Implementation Steps

1. `rust/fontaine-tui/src/transcript.rs`: the `reasoning_lines` guard (design item 1), and its doc
   comment gains that a card whose shown text is blank draws nothing.
2. `rust/fontaine-tui/src/linear.rs`: blank guard in `label`'s `Entry::Reasoning` arm and in
   `expanded_card`.
3. `rust/fontaine-android/src/select.rs`: trim the guard; extend
   `an_empty_reasoning_entry_yields_no_block_streaming_or_settled` (`select.rs:647`) to whitespace
   texts (`" "`, `"\n\n"`), streaming and settled.
4. `rust/fontaine-tui/src/transcript/tests.rs`: the transcript tests below.
5. `rust/fontaine-tui/src/linear.rs` tests: the interrupted-card case prints nothing.
6. Docs (below). `CHANGELOG.md` is left to the `pr` step.

## Files to Modify

- `rust/fontaine-tui/src/transcript.rs`
- `rust/fontaine-tui/src/transcript/tests.rs`
- `rust/fontaine-tui/src/linear.rs`
- `rust/fontaine-android/src/select.rs`
- `docs/tui.md`
- `docs/terminal.md`
- `docs/android.md`
- `CHANGELOG.md` (through the `pr` step)

## Trade-offs

- **Keep the entry and draw no rows** vs **open no card for a whitespace-only delta**: the entry is
  what a following delta appends to and what a settled copy targets, so keeping it leaves coalescing
  and settle targeting untouched and confines the fix to rendering; opening no card would still need
  a render guard for a card that becomes blank later (the interrupted-card case), and would have to
  decide where the placeholder whitespace goes.
- **Blank check at render** vs **trimming the card's leading whitespace**: `reasoning_lines` prints
  `source.trim_end_matches('\n')` verbatim otherwise, so reasoning that is legitimately indented
  keeps its indentation. The cost is that a provider sending a `" "` placeholder and then the real
  text as deltas keeps that leading space (a `"\n"` placeholder a blank first row) in the card that
  the deltas opened; a provider that follows its deltas with the block's settled copy replaces the
  whole open block, so this does not arise there.
- **Guard each renderer** vs **drop a blank card wherever it sits**: `settle_card`'s mid-list blank
  would need `follow_ups` and `mirror_local` renumbering for a provider shape that is not the one
  reported; a guard per renderer keeps the entry model unchanged and makes every surface agree.
  A residual of leaving the entry is a zero-row `CardSpan` in the transcript view for that blank
  card.

## Decisions

## Documentation

- `docs/tui.md` "Model reasoning": a block that holds only whitespace shows no card, streaming or
  settled.
- `docs/terminal.md` `thinking: ...` row: a blank reasoning block prints nothing.
- `docs/android.md` reasoning-card bullet: a block whose text is only whitespace draws nothing.

## Testing Strategy

All of it is reachable with constructed events, so unit tests cover it:

- `rust/fontaine-tui/src/transcript/tests.rs`:
  - a whitespace-only `ReasoningDelta` (`" "`, `"\n\n"`, `"  \n"`) keeps its entry but renders no
    lines through `live_lines`, `commit` and the full renderer `verbose_lines`, and
    `interrupt_pending` then drops the card;
  - real deltas after a whitespace-only delta join the same card (one entry, one `thinking` header);
  - a settled `Reasoning` after a whitespace-only delta settles that card, and a whitespace-only
    settled copy leaves no card at all;
  - a whitespace-only card followed by a tool call commits the tool card with no `thinking` header
    and no blank row before it;
- `rust/fontaine-tui/src/linear.rs`: a card wiped to whitespace by a late settled copy prints no
  `thinking:` line, through `Linear::render` and through `transcript_print`;
- `rust/fontaine-android/src/select.rs`: the extended empty-reasoning test above.
