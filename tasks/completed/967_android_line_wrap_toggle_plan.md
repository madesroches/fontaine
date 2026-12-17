# Android Line Wrap Toggle Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/967

## Overview

The Android remote-control app's transcript never wraps: a line wider than the screen runs off the
right edge and the transcript scrolls sideways. Add a **Wrap lines** toggle to the session drawer
that switches the transcript between that behaviour (off, the default) and wrapping every line at
the transcript's width (on), with no horizontal scrolling. The transcript reflows on the next frame
without touching the connection, the block under the top of the view stays in place across the
switch, and the choice is saved in the app's existing settings file so it survives a restart.

## Current State

- **Transcript drawing.** `session()` in `rust/fontaine-android/src/ui/session.rs` draws the
  transcript in the `"transcript"` child with `flag::HORIZONTAL_SCROLLBAR` (around line 81).
  `draw_block` draws each part with `colored_line` or `ui.text`, and `reasoning_card` uses
  `colored_line`; `colored_line` (`ui/widgets.rs`) is documented as "never wrapped at the window
  edge, so a wide one scrolls sideways". `wrapped()` in the same file pushes `text_wrap(0.0)`
  (wrap at the window's right edge) and is what the composer, dock and drawer use.
- **Horizontal scroll.** `UiState::reset_scroll_x` zeroes ScrollX on the next transcript frame
  (set when the viewed agent changes). `drag_scroll` pans both axes; the swipe back is armed only
  when there is nothing to scroll to the right (`scroll_max_x() <= 0` or at the right edge).
  `reasoning_toggle` offsets its button by `scroll_x()` so it stays in the visible span.
- **Scroll anchoring on relayout.** A text-scale change (pinch) anchors the scroll on the drawn
  block spans: `zoom::anchor` finds the block and fraction under a focus in last frame's spans
  (content coordinates via `spans_top`/`spans_scroll`/`scroll_next`), and after the rows are drawn
  at the new size `zoom::anchored_scroll_y` puts the same point back under the focus. It is
  triggered by `state.last_scale` differing from `frame.text_scale`.
- **Drawer.** `drawer_body` in `ui/overlays.rs` lays out the facts, the mode and agent dropdowns
  and `session_tiles` (Todos / Commands / Leave), then the `^` handle. Taps go to
  `Activity::handle_tap` (`android/mod.rs`, around line 737); the test harness mirrors chrome
  changes in `ui/tests.rs` `mirror`.
- **Settings.** `store.rs` holds `UiSettings { text_scale: Option<f32> }` in `ui_settings.json`,
  `#[serde(default)]` "so later display settings can join the file". `set_text_scale` writes a
  fresh `UiSettings` with only `text_scale`.
  `android_main` reads the text scale at startup (default on error, logged), and
  `Activity::save_text_scale` reports a write failure through `Activity::report`.
- **Frame.** `ui::Frame` (`ui/state.rs`) carries `text_scale`; `FrameParams`/`render` in
  `android/mod.rs` fill it from the `Activity`.

## Design

### Settings (`store.rs`)

`UiSettings` gains `wrap: Option<bool>` (serialized as `"wrap"`), so a file written before this
change reads as `wrap` unset.

Reading and writing go through two private helpers so each setter keeps the other settings:

- `fn settings(&self) -> io::Result<UiSettings>` — today's read: missing file is the default,
  corrupt file is `InvalidData`.
- `fn update_settings(&self, change: impl FnOnce(&mut UiSettings)) -> io::Result<()>` — reads the
  current settings (a corrupt file starts from the default rather than failing the write, so a
  bad file is repaired by the next change; any other read error fails the write), applies `change`, writes with `write_atomic`.

Public surface:

- `text_scale()` unchanged in behaviour, now via `settings()`.
- `set_text_scale(f32)` via `update_settings`, so it no longer erases `wrap`.
- `wrap() -> io::Result<bool>` — `false` when unset.
- `set_wrap(bool) -> io::Result<()>` via `update_settings`.

`None` fields are skipped on write (`#[serde(skip_serializing_if = "Option::is_none")]`), so the
existing text-scale file format test (`{"text_scale":1.23}`) still holds when only the scale was
saved.

### Frame and state

- `Frame` gains `wrap: bool`: transcript lines wrap at the transcript's width.
- `UiState` gains `spans_scroll_x: f32`, the ScrollX the transcript was drawn at, set beside
  `spans_scroll`; the harness reads it, as the child's ScrollX is otherwise unobservable. The field
  and its write are `#[cfg(test)]` (only ui/tests.rs reads it; a never-read field would fail the
  non-test Android clippy build), like the `ITEM_RECTS` / `record_item_rect` hooks in ui/widgets.rs.
- `UiState` gains `last_wrap: Option<bool>`, the wrap the transcript was last drawn with (`None`
  until drawn once, so the first frame never anchors, as with `last_scale`).

### Drawing (`ui/session.rs`)

1. **Child flags.** The transcript child takes `flag::HORIZONTAL_SCROLLBAR` only when
   `!frame.wrap`, so no horizontal bar is drawn with wrap on. `scroll_max_x()` is 0 there because
   wrapped rows never extend past the work area (step 3's reset covers the reasoning toggle's
   offset), so every code path that tests it (swipe-back arming, scroll-bar hit tests, edge scroll, fling edge
   checks) already behaves as for a narrow transcript.
2. **Wrapped text.** When `frame.wrap`, the rows are drawn under one `ui.text_wrap(0.0)` pushed
   right after the child begins and dropped before it ends, so `draw_block`'s parts and the
   streaming `reasoning_card` wrap at the child's content edge (left of the vertical scroll bar).
   ImGui breaks a word longer than the line at a character, so nothing overflows. `draw_block`'s highlight
   `right` already takes the wider of the window edge and the item's right edge, so it stays
   correct.
3. **Switching.** When `state.last_wrap` is `Some(old)` and differs from `frame.wrap`:
   - `state.reset_scroll_x = true` is set before the child begins only when wrap turns on:
     `reasoning_toggle` shifts its full-width button by ScrollX, which would keep a horizontal
     range alive. Turning wrap off needs no reset (the range is 0 while wrapped, so ScrollX is
     already clamped to 0).
   - The vertical scroll is anchored on the drawn spans exactly as the pinch does, with the
     focus at the first readable row, below the status-pill gap drawn before block 0 (screen y
     `frame_top(frame) + rects.pad_top`, taken relative to the child as the pinch's focus is). Not the
     child's top: with ScrollY inside that gap no block span is under it, so block 0 would scroll
     under the pill. The switch re-anchors only when the focus lies within or below block 0's
     drawn span (last frame's first span top in content coordinates is <= the focus); when the
     focus is above block 0 (the view at the top), ScrollY is left unchanged, so a view at the top
     keeps block 0 where it was. The existing
     `anchored`/post-draw `anchored_scroll_y` path is generalised from "scale changed" to
     "layout changed" (`scale changed || wrap changed`); the pre-draw `set_next_window_scroll`
     estimate stays scale-only (its line-height ratio says nothing about a wrap change), so a
     wrap switch corrects one frame late, which is behind the drawer's dimmed modal.
   - Horizontal anchoring (`zoom::anchored_scroll`) stays scale-only.
   - `state.last_wrap = Some(frame.wrap)` is recorded beside `last_scale`.
   Follow mode is unchanged: a transcript at the bottom stays at the end after the reflow.
4. **Selection.** Blocks and their indices do not depend on wrapping, so an existing block
   selection is kept; its spans are re-recorded from the wrapped rows the same frame. Copy still
   copies each block's source text, not the wrapped rows.

### Drawer toggle (`ui/overlays.rs`)

A new `Tap::ToggleWrap`. `drawer` and `drawer_body` take `wrap: bool`, and
`drawer_body` draws one full-width button after `session_tiles(...)`, so it sits under an opened
Todos/Commands list like the queued captions and the `^` handle:
`"Wrap lines: on##wrap-on"` with `ACCENT` colours when on, `"Wrap lines: off##wrap-off"` with `NEUTRAL`
when off — the same on/off colouring the Todos and Commands tiles use. A tap pushes
`Tap::ToggleWrap` and leaves the drawer open, so the person sees the label change and the
transcript reflow behind the dim.

### Android layer (`android/mod.rs`)

- `Activity` gains `wrap: bool`, read in `android_main` with `store.wrap()` (`false` on error,
  logged with `log::warn!` and `chain`, like the text scale).
- `FrameParams` gains `wrap`, passed into `Frame` in `render`.
- `handle_tap(Tap::ToggleWrap)`: flip `self.wrap`, then `self.store.set_wrap(self.wrap)`; on error
  `self.report("cannot save the line wrap setting", &e)` and keep the in-memory value (as
  `save_text_scale` does). No connection or app state is touched, which is what keeps the
  reflow free of a reconnect.

## Implementation Steps

1. `store.rs`: `UiSettings::wrap`, `skip_serializing_if`, `settings`/`update_settings`, move
   `text_scale`/`set_text_scale` onto them, add `wrap`/`set_wrap`; unit tests.
2. `ui/state.rs`: `Tap::ToggleWrap`, `Frame::wrap`, `UiState::last_wrap`, `#[cfg(test)]` `UiState::spans_scroll_x`.
3. `ui/session.rs`: conditional `HORIZONTAL_SCROLLBAR`, the wrap push around the rows, the
   layout-changed anchoring generalisation, `reset_scroll_x` when wrap turns on, `last_wrap`, `#[cfg(test)]` `spans_scroll_x` write;
   update the `colored_line` (ui/widgets.rs) and `UiState::reset_scroll_x` doc comments for the
   wrap case.
4. `ui/overlays.rs`: pass `wrap` into the drawer; the `Wrap lines` button.
5. `ui/tests.rs`: harness `wrap` field passed into `Frame`; `mirror` flips nothing (the harness
   test flips `h.wrap` itself on `Tap::ToggleWrap`); new harness tests.
6. `android/mod.rs`: `Activity::wrap`, startup read, `FrameParams::wrap`, `handle_tap` arm.
7. `docs/android.md`: replace "Transcript lines are not wrapped" with the two modes and the
   toggle (keeping the drag/flick and scroll-bar sentences); add **Wrap lines** to the drawer
   description.
8. `CHANGELOG.md` entry (done by the `pr` step).

## Files to Modify

- `rust/fontaine-android/src/store.rs`
- `rust/fontaine-android/src/ui/state.rs`
- `rust/fontaine-android/src/ui/session.rs`
- `rust/fontaine-android/src/ui/overlays.rs`
- `rust/fontaine-android/src/ui/tests.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `docs/android.md`
- `CHANGELOG.md`

## Trade-offs

- **Default off vs on.** Off keeps today's behaviour for everyone who already uses the app; code
  and tool output read better unwrapped, and the person opts in.
- **A separate row vs a fourth tile beside Todos/Commands/Leave.** Four tiles at a quarter of a
  phone's width would truncate "Commands"; a full-width row costs one line in a drawer that is
  sized to its contents.
- **Shared settings file with read-modify-write vs a file per setting.** The settings struct was
  built to grow (`#[serde(default)]`); one file keeps one atomic write path. Read-modify-write is
  safe here because only the UI thread writes the file.
- **Per-frame measuring with wrap on.** ImGui's `TextEx` word-wraps by measuring each part's full
  text every frame, losing the >2000-byte fast path that skips off-screen lines; parts can be
  large (a whole fenced code block, an opened reasoning part, long paragraphs). Accepted because
  wrap is opt-in and the transcript already draws every block every frame; a list clipper or
  cached wrapped heights is the follow-up if it shows on a device.

## Decisions

- 2026-12-16: AFK: Accepted per-frame measuring with wrap on (option a, no off-screen culling), recorded in Trade-offs, because wrap is opt-in and off by default and culling is a smaller-risk follow-up if it shows on a device.

## Documentation

`docs/android.md`, "In a session":

- The transcript bullet: lines are not wrapped by default and the transcript scrolls sideways;
  with **Wrap lines** on in the drawer every line wraps at the screen width and the transcript
  scrolls only up and down. The switch takes effect at once, keeps the reading position and is
  kept across restarts.
- The drawer bullet listing Todos, Commands and Leave gains **Wrap lines**.
- The drag/flick axis sentences and "The scroll bars still work. The composer and the docked card
  do wrap." in the replaced bullet are kept; with **Wrap lines** on only the vertical scroll bar
  exists.

## Testing Strategy

Unit tests (host, every OS):

- `store.rs`: a missing file reads `wrap` false; `set_wrap(true)` round-trips across reopen;
  `set_text_scale` after `set_wrap(true)` keeps `wrap` true and `set_wrap` after
  `set_text_scale` keeps the scale; a file
  with only `text_scale` reads `wrap` false; a corrupt file is `InvalidData` for `wrap()` and is
  replaced by a valid file on the next `set_wrap`.
- `ui/tests.rs` harness, with a transcript holding one line far wider than the display:
  - wrap on: that line's block span is several rows tall, a first leftward drag returns
    `[Tap::Back]`, and `transcript_rect().h` is taller than with wrap off (no horizontal bar);
  - switching wrap on while scrolled sideways resets ScrollX to 0: a fixture with a wide line and
    a reasoning entry, scrolled sideways, then wrap switched on; the recorded `spans_scroll_x`
    settles at 0 (without the reasoning entry ImGui's clamp zeroes it anyway);
  - switching wrap with the transcript at its top leaves block 0's top where it was;
  - switching wrap in a long transcript of lines wider than the display, with
    `h.scroll_to_end = false` and scrolled to the middle, keeps the point at the view's top: record
    `(at, fraction)` = `zoom::anchor(&state.block_spans, y)` at the view's readable top (screen y)
    before the switch; after it settles, block `at`'s top + `fraction * (bottom - top)` is within
    ~2 px of that y (both directions);
  - an existing block selection survives a switch;
  - the drawer shows `drawn("wrap-off")` with wrap off and `drawn("wrap-on")` with wrap on;
    tapping the drawn id yields `[Tap::ToggleWrap]` and leaves the chrome `Drawer`.

The `handle_tap` arm and the startup read in `android/mod.rs` only compile for Android; they are
one-line calls into the tested store methods, covered by Manual Verification.

## Manual Verification

On a device or emulator in a session with a transcript containing long lines. Not automated
because the `Activity` only runs on Android.

1. Open the drawer and tap **Wrap lines: off**: the label turns to **on**, the transcript behind
   the dim reflows with long lines wrapped, and the session stays connected (no "reconnecting").
2. Force-stop the app, reopen it and enter the session: lines are still wrapped; pinch the text
   size, force-stop again: both the size and the wrap are kept.
