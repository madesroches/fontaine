# Dialog Close Gap Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/990

## Overview

After a permission dialog closes, the TUI leaves a run of blank rows between the transcript rows
that were written to scrollback while the dialog was open and the rows still held in the live
area (issue #990). The gap is as tall as the rows the dialog freed. This plan anchors the held
transcript directly under the rows already written above the live area, so the rows the live area
no longer needs become padding between the transcript's last row and the input box, as the
`screen.rs` module doc already says they should be.

## Current State

- `Screen::draw_frame` (`rust/fontaine-tui/src/screen.rs`, ~line 470) commits the held rows that
  no longer fit (`Transcript::commit_within`, with `over = held + chrome - terminal_height`) and
  sizes the live area to `max(content, free)`, so the live area always reaches the bottom row and
  never shrinks while the screen is full.
- `view::draw_transcript` (`rust/fontaine-tui/src/view.rs:688`) always **bottom-aligns** the held
  rows in the transcript area: "A short transcript sits on the row above the input; the empty rows
  are above it."
- Opening an approval grows the chrome by the dialog's height, so the oldest held rows (often the
  tool call that triggered the dialog) are committed: written just above the live area's top row,
  into scrollback when the live area fills the screen. Once the dialog closes, the chrome shrinks,
  the live area keeps its height, and the freed rows become padding. Bottom alignment puts that
  padding **above** the held rows, so it sits right under the rows just written to scrollback.
- One-off overlays (ticket dialog, pairing, agents panel, transcript view) already repaint the
  whole transcript when they close after committing (`committed_under_overlay`, `app.reprint`),
  which hides the gap for them. Per-call dialogs (approval, question, elicitation) are excluded
  on purpose (`App::overlay_open`, `app.rs:1530`): a reprint purges scrollback, which would happen
  on nearly every approval.
- The gap is transient in the sense that later content fills the padding, but on screen and in a
  tmux capture taken before that, it shows exactly as reported.

Reproduced during design:
- vt100 harness, 80x30: 60 notices, a shell call with output, an approval with a 20-row diff
  preview, close it. Rows from `note 0` to the shell card hold 14 empty rows, between `note 52`
  (committed under the dialog) and `note 53` (still held).
- Real tmux (80x30, `live_area` driven the same way): the same 14-row gap between `note 52` and
  `note 53` after the dialog closes.
- 60x14: no gap, because the approval is capped to half the screen and the held rows refill it.

The same mechanism applies to any chrome that shrinks while rows have been committed: a
multi-line input box after sending, the task list or spinner row going away, the queued-messages
rows, a question or elicitation prompt. The approval is the tallest and most frequent.
Main-agent and subagent prompts are drawn by the same code, so both show it, and the gap's height
tracks the dialog's height.

The reproduction above, before and after the fix:

```
before (bottom-aligned)           after (top-aligned)
scrollback: … note 52             scrollback: … note 52
row 0:      <blank>               row 0:      note 53
…           <blank> x14           …           …
row 14:     note 53               row 10:     [exit code 0]
…                                 row 11:     <blank> x14
row 24:     [exit code 0]         …
row 25:     · Working…            row 25:     · Working…
row 26-29:  input box, status     row 26-29:  input box, status
```

## Design

### Anchor rule

`draw_transcript` aligns the held rows:

- **Top**, directly under the transcript area's top row, when the shown transcript has rows
  written above the live area since the last reprint (anything committed, or retired by a
  `/rewind` or a device-side cut and then written; `/clear` reprints, so it resets). Those rows
  sit immediately above the live area's top row (ratatui's `insert_before` writes there, or into
  scrollback when the live area fills the screen), so top alignment makes the transcript
  continuous. The unused rows of the transcript area fall between the transcript's last row and
  whatever is drawn below it (dialog, queue, task list, spinner, input box).
- **Bottom**, as today, while nothing has been committed: a short transcript, such as the startup
  warnings, stays directly above the input box with empty space above it.

### Interface

- `Transcript::has_committed(&self) -> bool` in `rust/fontaine-tui/src/transcript.rs` returns a
  new `wrote_above: bool` field. `take_retired`, `commit_within` and `commit_all` set it when they
  return any line; only `recommit` resets it. So a reprint (agent switch, Ctrl-L, resize, closing
  a tall one-off overlay, `/clear`) returns to bottom alignment until something is written again,
  and a streaming reply that is partly written counts. `committed`/`committed_chars` are not
  used: `clear` (as `/rewind` calls it, without a reprint) zeroes them and retires the held
  entries, which `draw_frame` then writes right above the live area, and `mirror_cut` zeroes
  `committed_chars` after a partly committed reply; both would report nothing written while rows
  sit above the live area. `clear` and `mirror_cut` themselves do not change.
- `draw_transcript` reads `app.shown().has_committed()` and computes `spare` (the blank rows) as
  today, putting them below the rows when anchored to the top and above them otherwise.

Nothing else changes: the live area's height, the commit budget and the overlay reprint path stay
as they are. `view::height` and `view::chrome` are unaffected, since alignment does not change how
many rows are needed. The remote client (`remote/client_ui.rs`) draws through the same `view::draw`
and gets the fix too; the linear renderer does not use `draw_transcript`.

## Implementation Steps

1. `rust/fontaine-tui/src/transcript.rs`: add the `wrote_above` field and
   `Transcript::has_committed`, with a unit test that it is false for a new transcript, true
   after `commit_within` releases a row (whole entry and partial streaming reply), still true
   after `clear` and after `mirror_cut` of a partly committed reply, true after `take_retired`
   returns the rows `clear` retired from a transcript that had committed nothing, and false
   again after `recommit` (including `clear` then `recommit`, the `/clear` path).
2. `rust/fontaine-tui/src/view.rs`: in `draw_transcript`, anchor the held rows at the top of the
   area when `app.shown().has_committed()`, at the bottom otherwise. Update its comment to say
   why (rows already written sit right above the area). In `screen.rs` `draw_frame` (~line 473),
   reword the reprint comment: the gap no longer appears, but rows committed under a tall
   one-off overlay leave the last messages out of sight above the screen, so the transcript is
   written again.
3. `rust/fontaine-tui/src/screen.rs` tests:
   - `issue_990_closing_an_approval_leaves_no_gap_in_the_transcript` (vt100 harness, 80x30 and a
     second size such as 100x40): 60 notices, running turn, a shell call with output, an approval
     with a 20-row diff preview, close it. Assert that every row from `note 0` through the shell
     card's `[exit code 0]` row, across scrollback and the visible rows, is non-empty, and that
     the frames pass `Harness::render`'s checks. Then add an assistant reply (no trailing
     newline, which would render a blank row) and an `agent` call, with the turn still running
     throughout, and assert they sit directly under the shell card with no empty row between,
     and that the scrollback did not grow (the padding was consumed, not scrolled). The reply and
     the `agent` card together must stay under the padding at each size (14 rows at 80x30, 19 at
     100x40; the spinner is hidden while the prompt is open), or the scrollback assertion fails
     for the wrong reason. The no-empty-row assertion from `note 0` to `[exit code 0]` is the one
     that pins the bug: the follow-up assertions also pass before the fix, because bottom-aligned
     rows absorb new rows without committing.
   - `issue_990_shrinking_the_input_box_leaves_no_gap`: a tall transcript, type a five-line
     input, render, clear the input, render; the committed rows and the held rows are contiguous.
   - `issue_990_a_rewind_leaves_no_gap`: a tall transcript with rows committed and rows held,
     `app.transcript.clear()` without a reprint (as `run_rewind` does), a notice, render; the
     notice sits directly under the last retired row with no empty row between.
   - Keep `a_short_transcript_stays_above_the_input_and_nothing_is_committed` and
     `first_entries_sit_directly_above_the_input` passing unchanged (bottom alignment before any
     commit).
4. `rust/fontaine-tui/examples/live_area.rs`: add an `approval` mode (sixty notes, a shell call
   with output, an approval with a 20-row diff preview held for a few frames, closed, then a reply
   and an `agent` call), and describe it in the file's doc comment, so the tmux check in
   `tasks/design/testing.md` covers this case.
5. Docs and changelog (see Documentation).

## Files to Modify

- `rust/fontaine-tui/src/transcript.rs`: `wrote_above`, `has_committed` and its test.
- `rust/fontaine-tui/src/view.rs`: `draw_transcript` alignment.
- `rust/fontaine-tui/src/screen.rs`: regression tests and the reprint comment in `draw_frame`.
- `rust/fontaine-tui/examples/live_area.rs`: `approval` mode.
- `docs/tui.md`: live-area paragraph.
- `tasks/design/testing.md`: mention `live_area approval` in "Reproducing terminal layout bugs".
- `CHANGELOG.md`: fix entry.

## Trade-offs

- **Reprint after a per-call dialog commits rows** (extend `committed_under_overlay` to
  approvals): fixes the gap but purges and rewrites scrollback after most approvals on a full
  screen, which is why per-call dialogs were excluded. Rejected.
- **Shrink the live area after the dialog closes** (move its top down by the padding): the rows
  above it would have to move down too, and rows already in the terminal's scrollback cannot be
  moved, so the gap would just move to the top of the screen and later scroll into history.
  Rejected.
- **Scroll the screen down by the padding** (`scroll_region_down` over the rows above the live
  area): the same problem when the live area starts at the top row, which is the common case on a
  full screen. Rejected.
- **Top alignment always**: would move a short startup transcript to the top of the screen, away
  from the input box, against the current documented look. Rejected in favour of aligning to the
  top only once something has been committed. `tasks/completed/tui_fill_screen_plan.md` made
  the same choice for the padded live area, rejecting bottom anchoring because it leaves a gap.

## Decisions

- AFK: `has_committed` is a sticky flag set whenever rows are written above the live area and reset only by `recommit`, so `/rewind` and the device-side `mirror_cut` anchor to the top too, rather than accepting a bottom-aligned exception — it is a local change to `transcript.rs` that leaves no known gap.

## Documentation

- `docs/tui.md`, the live-area paragraph near the top ("A short transcript, typically just the
  startup warnings, sits on the rows directly above the input box with empty space above it."):
  add that once the transcript has rows in scrollback, the live area continues directly after
  them, and rows it no longer needs (after a prompt closes or the input box shrinks) stay empty
  between the transcript's last row and the input box until new output fills them.
- `tasks/design/testing.md`, "Reproducing terminal layout bugs": list `live_area approval` with
  what a healthy capture looks like (no empty row between `note 59` and the shell card, or
  between the notes).
- `CHANGELOG.md`: a Fixed entry for #990.

## Testing Strategy

- Unit: `Transcript::has_committed` across commit, partial streaming commit, `clear`,
  `take_retired`, `mirror_cut` and `recommit`.
- vt100 harness (`screen.rs` `emulated`): the three `issue_990_*` regression tests above. The bug
  reproduces in this harness (14 empty rows at 80x30 before the fix), so it is pinned there; the
  harness also checks the emulator against ratatui's model on every frame and fails any erase
  from the top-left corner or any scroll-up.
- Existing `screen.rs` and `view.rs` tests stay green: they pin bottom alignment before any
  commit, every line appearing once, and the live area ending on the bottom row.
- Standard gates from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test -p fontaine-tui`, and the workspace `cargo test`.

## Manual Verification

The vt100 harness cannot see how tmux treats erases, so check the reported terminal by hand once
(per `tasks/design/testing.md`):

1. `cargo build -p fontaine-tui --example live_area` (from `rust/`).
2. `env -u TMUX tmux -L repro -f /dev/null new-session -d -s repro -x 80 -y 30
   'target/debug/examples/live_area approval; sleep 30'`
3. After `DONE`, `env -u TMUX tmux -L repro capture-pane -p -t repro -S - -E -`: every
   `note N`, the shell card, the reply and the `agent` card appear once, in order, with no empty
   row between them. Before the fix the capture shows 14 empty rows between `note 52` and
   `note 53`.

## Open Questions

None.
