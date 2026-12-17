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
  fresh `UiSettings` with only `text_scale`, so a second setting would be erased by it as written.
  `android_main` reads the text scale at startup (default on error, logged), and
  `Activity::save_text_scale` reports a write failure through `Activity::report`.
- **Frame.** `ui::Frame` (`ui/state.rs`) carries `text_scale`; `FrameParams`/`render` in
  `android/mod.rs` fill it from the `Activity`.
- **Docs.** `docs/android.md` "In a session" says transcript lines are not wrapped and describes
  the drawer's Todos, Commands and Leave.

## Design

### Settings (`store.rs`)

`UiSettings` gains `wrap: Option<bool>` (serialized as `"wrap"`), so a file written before this
change reads as `wrap` unset.

Reading and writing go through two private helpers so each setter keeps the other settings:

- `fn settings(&self) -> io::Result<UiSettings>` — today's read: missing file is the default,
  corrupt file is `InvalidData`.
- `fn update_settings(&self, change: impl FnOnce(&mut UiSettings)) -> io::Result<()>` — reads the
  current settings (a corrupt file starts from the default rather than failing the write, so a
  bad file is repaired by the next change), applies `change`, writes with `write_atomic`.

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
- `UiState` gains `last_wrap: Option<bool>`, the wrap the transcript was last drawn with (`None`
  until drawn once, so the first frame never anchors, as with `last_scale`).

### Drawing (`ui/session.rs`)

1. **Child flags.** The transcript child takes `flag::HORIZONTAL_SCROLLBAR` only when
   `!frame.wrap`. With wrap on there is no horizontal scroll range, so `scroll_max_x()` is 0 and
   every code path that tests it (swipe-back arming, scroll-bar hit tests, edge scroll, fling edge
   checks) already behaves as for a narrow transcript.
2. **Wrapped text.** When `frame.wrap`, the rows are drawn under one `ui.text_wrap(0.0)` pushed
   right after the child begins and dropped before it ends, so `draw_block`'s parts and the
   streaming `reasoning_card` wrap at the child's content edge (left of the vertical scroll bar).
   ImGui breaks a word longer than the line at a character, so nothing overflows. The reasoning
   toggle is a button and is unaffected; its `scroll_x()` offset is 0. `draw_block`'s highlight
   `right` already takes the wider of the window edge and the item's right edge, so it stays
   correct.
3. **Switching.** When `state.last_wrap` is `Some(old)` and differs from `frame.wrap`:
   - `state.reset_scroll_x = true` is set before the child begins only when wrap turns on:
     `reasoning_toggle` shifts its full-width button by ScrollX, which would keep a horizontal
     range alive. Turning wrap off needs no reset (the range is 0 while wrapped, so ScrollX is
     already clamped to 0).
   - The vertical scroll is anchored on the drawn spans exactly as the pinch does, with the
     focus at the top of the visible transcript (`focus_y = 0` relative to the child, i.e. the
     first visible block and the fraction of it above the view's top). The existing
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

A new `Tap::ToggleWrap`. `drawer` and `drawer_body` take the `Frame` (or just its `wrap`), and
`drawer_body` draws one full-width button below `session_tiles`:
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
2. `ui/state.rs`: `Tap::ToggleWrap`, `Frame::wrap`, `UiState::last_wrap`.
3. `ui/session.rs`: conditional `HORIZONTAL_SCROLLBAR`, the wrap push around the rows, the
   layout-changed anchoring generalisation, `reset_scroll_x` on a switch, `last_wrap`.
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
- **Drawer button vs a gesture or a pill control.** The drawer already holds every session
  control; a gesture (e.g. double-tap) would collide with the existing tap/long-press/drag
  vocabulary and be undiscoverable, and the pill has no room.
- **A separate row vs a fourth tile beside Todos/Commands/Leave.** Four tiles at a quarter of a
  phone's width would truncate "Commands"; a full-width row costs one line in a drawer that is
  sized to its contents.
- **Shared settings file with read-modify-write vs a file per setting.** The settings struct was
  built to grow (`#[serde(default)]`); one file keeps one atomic write path. Read-modify-write is
  safe here because only the UI thread writes the file.
- **Anchor on the top of the view vs keep ScrollY.** A wrap switch changes every block's height,
  so keeping the raw ScrollY would land on unrelated text in a long transcript; anchoring the top
  block reuses the pinch's span machinery.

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
  `set_text_scale` keeps the scale (the erase bug the shared file would otherwise have); a file
  with only `text_scale` reads `wrap` false; a corrupt file is `InvalidData` for `wrap()` and is
  replaced by a valid file on the next `set_wrap`; a scale-only save still writes exactly
  `{"text_scale":1.23}`.
- `ui/tests.rs` harness, with a transcript holding one line far wider than the display:
  - wrap off: a first leftward drag on the wide transcript scrolls rather than returning
    `Tap::Back` (as today);
  - wrap on: that line's block span is several rows tall, a first leftward drag returns
    `[Tap::Back]`, and `transcript_rect().h` is taller than with wrap off (no horizontal bar);
  - switching wrap on while scrolled sideways resets ScrollX to 0;
  - switching wrap in a long transcript scrolled to the middle keeps the block at the view's top
    within a pixel of the view's top after the switch settles (both directions);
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
