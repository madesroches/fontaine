# Android Swipe Back Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/838

## Overview

In the Android app, swiping left on a session's transcript returns to the home (welcome) screen,
exactly as the drawer's **Leave** tile does: the session stays live in its home card. The swipe must
not take over the transcript's own sideways scrolling or the composer's field, so it is recognised
only for a mostly horizontal leftward drag on the transcript that starts while the transcript
cannot scroll any further right. The recognition math lives in the portable part of the crate and is
unit-tested on every OS; the ImGui wiring is covered by the existing host-side ImGui harness in
`ui.rs`.

## Current State

- Leaving a session: the drawer's Leave tile (`session_tiles`, `rust/fontaine-android/src/ui.rs`
  ~2640) pushes `Tap::Back`. `Activity::handle_tap` (`android/mod.rs` ~863) handles it with
  `chrome.left_session()` then `App::back_home()` (`app.rs` ~441), which clears `selected` and
  sets `Screen::Home`; the session stays in `sessions` and its row stays live. Nothing is sent to
  the host, so leaving neither ends nor detaches the session.
- The transcript is one ImGui child drawn by `session()` (`ui.rs` ~1445) with
  `ImGuiWindowFlags_HorizontalScrollbar`: lines are not wrapped, so a wide line makes it scroll
  sideways (`ScrollMaxX > 0`).
- Touch scrolling: `drag_scroll()` (`ui.rs` ~1705) feeds ImGui's mouse to `scroll::Pan`
  (`scroll.rs`), which pairs two `DragScroll`s with a per-drag axis lock (`Lock::Vertical`,
  `Horizontal`, `Both`) decided when the finger leaves the slop (`AXIS_LOCK_RATIO = 2.0`). A press
  belongs to the transcript only when `state.press_owned` is set: no other widget held the active
  ID, the press is not on a scroll bar, the child is hovered, and no pinch cancelled the touch.
  A handle press (`handle_press`) and a long press (`selection_gestures`) take the press away from
  scrolling.
- The composer, the drawer, the pill and the floating buttons are separate overlay windows drawn
  after the transcript (`overlays`), so a press on them never makes `press_owned` true.
- `session()` returns the transcript's blocks and gets no `taps` vector; `draw()` holds `taps`.
- The ImGui host harness (`ui.rs` tests, `Harness`, `Input::{Move, Down, Up}`) already drives
  drags and taps through `draw()` on every OS.
- `docs/android.md` "In a session" documents leaving through the Leave tile only.

## Design

### Portable: `rust/fontaine-android/src/swipe.rs` (new)

No ImGui types; positions in pixels, time in seconds, as in `scroll.rs`.

```rust
/// Leftward travel, as a fraction of the transcript's width, that leaves on release.
pub const SWIPE_FRACTION: f32 = 0.3;
/// A leftward release at least this fast leaves after a shorter travel, in dp/s.
pub const SWIPE_FLING_DP: f32 = 1000.0;
/// The shortest travel a fast release still leaves on, in dp.
pub const SWIPE_MIN_DP: f32 = 48.0;

#[derive(Debug, Default)]
pub struct SwipeBack { armed: bool, start_x: f32, last_x: f32, samples: Vec<(f32, f32)> }

impl SwipeBack {
    /// A press the transcript owns began. `armed` is whether a swipe may leave from it.
    pub fn press(&mut self, x: f32, now: f32, armed: bool);
    /// The pointer moved while held.
    pub fn drag(&mut self, x: f32, now: f32);
    /// The finger lifted. Returns true when the touch was a swipe back: armed, `horizontal`
    /// (the pan locked to the x axis), moving left, and either `travel >= SWIPE_FRACTION * width`
    /// or a release velocity of at least `SWIPE_FLING_DP * scale` with
    /// `travel >= SWIPE_MIN_DP * scale`. Disarms in every case.
    pub fn release(&mut self, now: f32, horizontal: bool, width: f32, scale: f32) -> bool;
    /// The press was taken by something else (long press, handle, pinch): never leaves.
    pub fn disarm(&mut self);
}
```

- Velocity uses the same 100 ms window as `DragScroll` (make `VELOCITY_WINDOW` `pub(crate)` in
  `scroll.rs` and reuse it, so a pause before lift-off is not a flick in either module).
- Travel is `start_x - last_x`; a drag that went left and came back right is measured at release.

`scroll::Pan` gains `pub fn is_horizontal(&self) -> bool` (lock is `Lock::Horizontal`), so the
swipe reuses the pan's axis decision instead of deciding it a second time. A `Both` (diagonal)
drag never leaves.

### When a swipe is armed (the conflict rule)

Armed at the press, in `drag_scroll`, only when all hold (`press` is called on every click, with
`armed` false whenever any of these fails, so a press the transcript does not own never keeps a
previous touch armed):

1. The transcript owns the press (`state.press_owned`, already computed there).
2. The transcript cannot scroll further right: `ScrollMaxX <= 0.0` or
   `ScrollX >= ScrollMaxX - 0.5`. A leftward drag then has nothing to scroll, so taking it for
   the swipe steals nothing from sideways scrolling. Decided at the press only: a drag that
   *reaches* the right edge mid-way never leaves, nor does the fling after it.
3. Nothing else is open: `state.chrome == Chrome::Reading` (no composer, no drawer). With the
   composer open the transcript above it can own a press, but `Tap::Back` does not hide the
   keyboard, so leaving from there would go home with it still showing.

A long press (`selection_gestures` sets `long_press_handled` and abandons the scroll) and a pinch
(`cancel_touch`) each call `disarm`. A handle press needs no disarm: `handle_press` is true only on
its click frame, where `free` is false, so `SwipeBack::press` already runs with `armed = false`.

### Android layer: `ui.rs`

- `UiState` gains `swipe_back: SwipeBack`.
- `drag_scroll` feeds it beside the `Pan`: `press` on every click (with the armed rule above;
  `armed` is false when the press is not owned), `drag` while down, and on release
  `swipe.release(now, scroll.is_horizontal(), transcript width, scale)`; the transcript width is
  `state.transcript_rect` width. Read `is_horizontal` before `Pan::release` (either order works;
  the lock resets only at the next press). On true, `drag_scroll` returns `true`.
- `draw()`'s off-session reset block also calls `swipe_back.disarm()`, so a touch released off the
  session screen cannot stay armed.
- `drag_scroll` returns `bool` (swiped back); `session()` takes `taps: &mut Vec<Tap>` and pushes
  `Tap::Back` when it is true. `draw()` passes its `taps`. So the swipe goes through exactly the
  path the Leave tile does: `handle_tap(Tap::Back)` -> `chrome.left_session()` +
  `App::back_home()`; nothing new reaches `App` or the host.
- When the swipe fires, cancel the pan's fling (`scroll.cancel()`) so no fling state carries into
  the next session shown.
- No visual follow of the finger (no sliding page): the session is left on release.

### Conflicts

- Sideways scrolling: rule 2 above. A transcript with no wide line has nothing to scroll sideways,
  so any leftward swipe leaves; a wide one scrolled to its right edge does too; otherwise the drag
  scrolls as today.
- Prompt field and composer: they are overlay windows, so a press there never sets
  `press_owned`; the swipe is never armed from them, and the field's own drag selection and the
  keyboard's spacebar cursor drag are untouched.
- Vertical scrolling: needs `Lock::Horizontal`, so a vertical or diagonal drag never leaves.
- Reasoning toggles and block selection: a swipe is past the drag threshold, so the existing
  `dragged` test already keeps a toggle from firing and the release never clears a selection.
- Swiping right does nothing new.

## Implementation Steps

1. `scroll.rs`: make `VELOCITY_WINDOW` `pub(crate)`; add `Pan::is_horizontal` and a unit test.
2. Add `swipe.rs` with `SwipeBack` and its unit tests; declare `pub mod swipe;` in `lib.rs`.
3. `ui.rs`: add `swipe_back` to `UiState`; disarm it in `cancel_touch` and the long-press branch of `selection_gestures`; arm/feed/release it in
   `drag_scroll` on every click and make that return whether it fired; disarm it in `draw()`'s
   off-session reset block; give `session()` the `taps` vector and push
   `Tap::Back`.
4. Harness tests in `ui.rs` (see Testing Strategy).
5. `docs/android.md`: in "In a session", say that swiping left on the transcript also leaves the
   session (it stays live in its card), and that on a transcript scrolled sideways the swipe works
   once it is scrolled to its right edge; update the home-screen paragraph's "Leave a session with
   the drawer's Leave tile" sentence to mention the swipe.
6. `CHANGELOG.md` entry (done by the `pr` step).

## Files to Modify

- `rust/fontaine-android/src/swipe.rs` (new)
- `rust/fontaine-android/src/lib.rs`
- `rust/fontaine-android/src/scroll.rs`
- `rust/fontaine-android/src/ui.rs`
- `docs/android.md`
- `CHANGELOG.md`

## Trade-offs

- **Arm at the right edge vs. a reserved edge zone.** A swipe that starts in a strip at the screen's
  right edge would work at any horizontal scroll, but on gesture-navigation phones that strip is the
  system Back gesture, which the app does not get. Arming on "cannot scroll further right" needs no
  zone and cannot steal a scroll.
- **Arm at press vs. mid-drag.** Arming when the drag hits the edge would let one long drag scroll to
  the edge and then leave, an unexpected exit; arming at the press makes the leave a deliberate,
  separate gesture.
- **Leave on release vs. a sliding page that follows the finger.** A follow animation needs a second
  render of home under the session; the issue asks for navigation, not an animation. Release keeps
  it to one decision point and is reversible by not lifting (dragging back right cancels it).
- **Own state machine vs. extending `Pan`.** `Pan` scrolls; a leave decision on top of it would
  mix navigation into scrolling. `SwipeBack` reuses `Pan`'s lock and the velocity window instead.

## Documentation

- `docs/android.md`: the "In a session" bullets and the home-screen paragraph that names the Leave
  tile.

## Testing Strategy

Unit tests in `swipe.rs` (host, every OS), with constructed samples:

- an armed, horizontal, leftward drag past `SWIPE_FRACTION * width` leaves; just under it does not.
- a fast leftward flick past `SWIPE_MIN_DP` leaves; the same travel released slowly, or after a
  pause longer than the velocity window, does not; a fast flick under `SWIPE_MIN_DP` does not.
- an unarmed press never leaves; `disarm` mid-drag never leaves.
- `horizontal == false` never leaves.
- a rightward drag never leaves; a drag that went left past the threshold and came back right under
  it does not leave.
- `scale` scales `SWIPE_FLING_DP` and `SWIPE_MIN_DP`.
- the constants are pinned.

`scroll.rs`: `Pan::is_horizontal` is true for a horizontal lock only (not vertical, diagonal or
undecided).

ImGui harness tests in `ui.rs` (host, every OS), driving `draw()` with `Input` frames on a session
view:

- a leftward drag across most of a narrow transcript returns `[Tap::Back]`.
- on a transcript with a wide line at `ScrollX == 0`, the same drag returns no `Tap::Back` and
  scrolls sideways; after scrolling it to the right edge, a new leftward drag returns `Tap::Back`.
- a drag that reaches the right edge part-way through does not return `Tap::Back`.
- a vertical drag and a short leftward drag return no `Tap::Back`.
- a long press held past `LONG_PRESS_SECS` then dragged left selects and does not leave.
- a press on the composer (open composer, drag left in its field) returns no `Tap::Back`.
- with the composer open, a leftward drag on the transcript above it returns no `Tap::Back`.
- a press not owned by the transcript (e.g. on an overlay) after an armed touch never leaves.

That `Tap::Back` from a session keeps the session live is already pinned by the existing `app.rs`
tests of `back_home` from `Screen::Session`; no new `App` code path exists.

## Manual Verification

On a device paired to a host, since the Android motion-event path to ImGui and the feel of the
thresholds only exist there:

1. Open a session with short lines; swipe left across the transcript: home shows, the session's row
   is still **live**; tap it: the transcript is intact.
2. Open a session with a wide line; swipe left: it scrolls sideways and stays; scroll to the right
   edge, lift, swipe left again: home shows.
3. Open the composer and drag left in the field: the field selects or moves the cursor and the
   session stays.
