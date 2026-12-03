# Android Pinch Text Size Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/823

## Overview

In the Android remote-control app the transcript's text size is fixed at 18 dp. Add pinch-to-zoom
on the session screen: two fingers spreading apart make the transcript text bigger, pinching
together makes it smaller, the size stays between fixed bounds, and the chosen size is saved in the
app's private files directory so it survives a restart. The gesture math, the clamp, the scroll
anchoring and the settings file format live in portable code with unit tests on every OS; the
Android layer only routes multi-touch events, applies the scale while drawing the transcript and
writes the file.

## Current State

- **Input.** `Activity::input` (`rust/fontaine-android/src/android/mod.rs`, around line 869)
  forwards only pointer index 0 of each `MotionEvent` to ImGui as the mouse
  (`Imgui::mouse`): `Down` presses, `Up`/`Cancel` release, every other action (including
  `PointerDown`/`PointerUp` of a second finger, and `Move`) only moves the mouse. A second finger
  is therefore ignored, and a two-finger gesture today drags/scrolls with the first finger.
- **Font.** `Imgui::new` sets `style.FontSizeBase = 18.0` and `style.FontScaleDpi = scale`
  (density); `style.FontScaleMain` stays 1.0. ImGui's font size is
  `FontSizeBase * FontScaleMain * FontScaleDpi`, and `igPushFont(NULL, size)` changes it for a
  region — `heading()` in `rust/fontaine-android/src/ui.rs` already does that with
  `FontSizeBase * HEADING_SCALE`.
- **Transcript.** `session()` in `ui.rs` draws the transcript in the `"transcript"` child and
  reads `igGetTextLineHeight()` before the child for its minimum height, the follow-mode check and
  edge auto-scroll (`selection_gestures(state, frame.scale, line)`). Drag scroll (`Pan` in
  `scroll.rs`), block selection (`select.rs`) and long press all run from ImGui's single mouse.
- **Storage.** `store.rs` `DirStore` owns the private files directory (`internal_data_path()`),
  with `write_atomic` (owner-only temp file + rename). It holds the device key and the hosts file;
  nothing else is persisted, and there is no settings file.
- **Docs.** `docs/android.md` "In a session" describes transcript scrolling and block selection;
  "Limits" says the app has no TalkBack support.

## Design

### Portable: `rust/fontaine-android/src/zoom.rs` (new)

No ImGui or Android types, in the style of `scroll.rs`.

```rust
/// Smallest and largest transcript text scale, as a factor of the 18 dp base.
pub const MIN_TEXT_SCALE: f32 = 0.6;   // ~11 dp
pub const MAX_TEXT_SCALE: f32 = 2.5;   // 45 dp
pub const DEFAULT_TEXT_SCALE: f32 = 1.0;

/// Clamps to the bounds; a non-finite value (a corrupt file, a zero-distance pinch) is the default.
pub fn clamp_text_scale(scale: f32) -> f32;

/// A two-finger pinch. `start` records the finger distance and the scale when the second finger
/// lands (`slop` is the touch slop in pixels, passed by the caller as `TOUCH_SLOP_DP * scale`, as
/// with `Pan`); `update` returns the new clamped scale, `start_scale * distance / start_distance`.
#[derive(Debug, Default)]
pub struct Pinch { /* start_distance, start_scale, active */ }
impl Pinch {
    pub fn start(&mut self, a: (f32, f32), b: (f32, f32), scale: f32, slop: f32) -> bool; // false: no pinch started
    pub fn update(&mut self, a: (f32, f32), b: (f32, f32)) -> Option<f32>; // None when inactive
    pub fn end(&mut self) -> bool;  // true when a pinch was active
    pub fn is_active(&self) -> bool;
}

/// The scroll offset that keeps the content under `focus` (a distance from the view's top or
/// left edge, in pixels) in place when the content grows by `ratio`: `(scroll + focus) * ratio -
/// focus`, never below zero.
pub fn anchored_scroll(scroll: f32, focus: f32, ratio: f32) -> f32;

pub enum TouchAction { Down, PointerDown, Move, PointerUp, Up, Cancel }

/// What `input` does with one touch event.
pub enum Route {
    Forward,                     // to ImGui as today
    Suppress,                    // drop it
    StartPinch(f32),             // cancel the first finger's press; the scale to draw
    Pinch(f32),                  // the new scale
    EndPinch,                    // a finger lifted or the gesture was cancelled: save the scale
}

/// Multi-touch routing: tracks the first two pointers by id and owns the `Pinch`. After a pinch
/// ends, the remaining finger is suppressed until every finger is up.
#[derive(Debug, Default)]
pub struct TouchRouter { /* pinch, first pointer id, suppressing */ }
impl TouchRouter {
    /// `pointers` are the (id, position) of every finger down in the event; `pointer` is the id
    /// the action is for; `may_start` is whether a pinch may begin now (session screen, drawer
    /// closed, first finger's press owned by the transcript).
    pub fn route(&mut self, action: TouchAction, pointer: i32, pointers: &[(i32, (f32, f32))],
                 scale: f32, slop: f32, may_start: bool) -> Route;
}
```

A start distance under `slop` (fingers landing on top of each other) does not start a
pinch (`start` returns false), so the ratio never divides by a near-zero distance.

### Portable: settings file in `store.rs`

`DirStore` gains `text_scale() -> io::Result<f32>` and `set_text_scale(f32) -> io::Result<()>`
over a new file `ui_settings.json`, written with `write_atomic`:

```json
{"text_scale": 1.25}
```

A `#[derive(Serialize, Deserialize, Default)] struct UiSettings { text_scale: Option<f32> }`
with `#[serde(default)]`, so later display settings can join the same file. A missing file reads
as the default; a corrupt file is `InvalidData`, which the caller logs and treats as the default
(a bad display setting must not keep the app from starting). The value read is passed through
`clamp_text_scale`. The value written is rounded to two decimals.

### Android layer

1. **Multi-touch routing.** `TouchRouter::route` (portable, `zoom.rs`) decides; `android/mod.rs`
   `input` only translates the `MotionEvent` into it and acts on the result. A pinch may start
   (`may_start`) only when the screen is the session, `ui_state.chrome` is not `Chrome::Drawer`,
   and the first finger's press is owned by the transcript (`UiState::press_owned()`, a new
   getter), so a pinch that begins on the composer, a docked card or a button is ignored. The
   router calls `Pinch::start` with both positions, the current text scale and
   `TOUCH_SLOP_DP * scale`. On `Route`:
   - `StartPinch`: cancel the first finger's ImGui press without a click (move the ImGui mouse
     off-screen, `-f32::MAX`, and release the button there, so no button under the finger fires
     on release) and call `UiState::cancel_touch()` (below).
   - `Pinch`: store the new scale and the pinch centre on the `Activity`; the event is not
     forwarded to ImGui.
   - `EndPinch`: save the scale with `set_text_scale`; a write error is logged and shown once as
     the app's notice (the same way other failures reach the person), and the in-memory scale
     stays. The router suppresses the remaining finger until it also lifts, so ending a pinch
     never turns into a drag or a tap.
   - `Suppress`: drop the event. `Forward`: today's behaviour (a second finger outside a pinch is
     ignored).
2. **Startup.** `android_main` reads `store.text_scale()` into `Activity::text_scale`
   (default on error, logged).
3. **Drawing (`ui.rs`).** `Frame` gains `text_scale: f32` and `zoom_focus: Option<(f32, f32)>`
   (the pinch centre in screen pixels while a pinch moved this frame). `session()` pushes the
   font with `igPushFont(NULL, FontSizeBase * text_scale)` at its top, before `line` is read, and
   pops it after `igEndChild`, so the minimum height, follow mode and edge auto-scroll use the
   scaled line. Only the transcript scales: the pill, drawer, composer,
   docked cards and buttons keep their size.
4. **Scroll anchoring.** `UiState` keeps the text scale it last drew with as an `Option<f32>`
   starting `None`. When it is `Some(old)` and `old` differs from
   `frame.text_scale` inside the transcript child, set ScrollX and ScrollY with
   `anchored_scroll(scroll, focus - child_origin, new / old)` on each axis, with `zoom_focus`
   (or the child's top-left when there is none). The text under the fingers stays under them, as
   in a browser. While a pinch is active, `render()` passes `Frame::scroll_to_end = false` (every
   frame of the pinch, not only those where the scale changed), so a transcript at the bottom does
   not snap to the end and discard the anchor.
5. **Cancelled touch.** `UiState::cancel_touch()` calls `transcript_scroll.abandon_press()` and
   `cancel()`, clears `press_owned`, `selecting`, `selecting_blocks`, `handle_drag` and `long_press_handled`,
   and sets `swallow_tap`, so a pinch neither scrolls, flings, starts a block selection, opens the
   copy popup nor toggles a reasoning row. An existing block selection is kept: its indices do not change with the size.

## Implementation Steps

1. Add `zoom.rs` (`clamp_text_scale`, `Pinch`, `anchored_scroll`, `TouchRouter`, constants) with
   unit tests;
   declare `pub mod zoom;` in `lib.rs`.
2. `store.rs`: `UiSettings`, `text_scale`, `set_text_scale` with unit tests.
3. `ui.rs`: `Frame::text_scale`/`zoom_focus`, `UiState::press_owned`, the font push around the transcript child, the
   scaled `line`, scroll anchoring, `UiState::cancel_touch`; update the test harness's `Frame` and
   add harness tests.
4. `android/mod.rs`: translate `MotionEvent` into `TouchRouter` and act on its `Route` in `input`, `text_scale` on `Activity`,
   load at startup, save on pinch end, pass the scale and focus in `FrameParams`.
5. `docs/android.md`: the pinch gesture, bounds, persistence.
6. `CHANGELOG.md` entry (done by the `pr` step).

## Files to Modify

- `rust/fontaine-android/src/zoom.rs` (new)
- `rust/fontaine-android/src/lib.rs`
- `rust/fontaine-android/src/store.rs`
- `rust/fontaine-android/src/ui.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `docs/android.md`
- `CHANGELOG.md`

## Trade-offs

- **Transcript only vs `style.FontScaleMain` (whole UI).** Scaling every widget would also grow
  the pill, drawer and buttons, which on a phone at 2.5x pushes controls off screen. The issue
  asks for the conversation view, so only the transcript child scales.
- **Native `ScaleGestureDetector` in Java vs reading the pointers in Rust.** The Java detector
  would need a new JNI callback and threading to the native loop; `android-activity` already
  delivers every pointer in the `MotionEvent`, and the math is a distance ratio, so Rust does it
  and the math is host-tested.
- **Own settings file vs extending the hosts file.** The hosts file is `fontaine-remote`'s
  `AttachHosts` format, shared with the desktop client; a display preference does not belong
  there.
- **Continuous scale vs fixed steps.** Continuous follows the fingers like other Android apps;
  only the persisted value is rounded.

## Decisions

- 2026-12-02: A pinch only starts on the session screen with the drawer closed; with the drawer open a second finger is ignored as before.
- 2026-12-02: `Pinch::start` takes the touch slop in pixels and returns whether a pinch started; the ImGui press is cancelled only when it did.
- 2026-12-02: The last-drawn text scale is an `Option<f32>`, so the first frame never anchors the scroll.
- 2026-12-02: A pinch starts only when the first finger's press is owned by the transcript.
- 2026-12-02: Multi-touch routing lives in portable `zoom.rs` (`TouchRouter`); `android/mod.rs` only translates `MotionEvent`s.

## Documentation

`docs/android.md`, "In a session": a bullet saying that pinching the transcript with two fingers
changes its text size between about 60% and 250% of the default, only the transcript scales, and
the size is kept across restarts.

## Testing Strategy

Unit tests (host, every OS):

- `zoom.rs`: spreading to twice the distance doubles the scale; pinching to half halves it;
  results clamp at both bounds; `update` before `start` or after `end` is `None`; a start distance
  below the slop starts nothing; `clamp_text_scale` maps NaN/infinity to the default;
  `anchored_scroll` keeps the focus point fixed (content offset under the focus before equals the
  one after divided by the ratio) and never goes negative.
- `zoom.rs` `TouchRouter`: a second finger down with `may_start` starts a pinch and moves update
  it; with `may_start` false the second finger is forwarded/ignored as before; lifting one finger
  ends the pinch, and the other finger's moves are suppressed until all fingers are up; `Cancel`
  ends the pinch; a start distance below the slop starts nothing.
- `store.rs`: a missing settings file reads the default; a set value round-trips across reopen,
  rounded to two decimals; an out-of-range stored value reads clamped; a corrupt file is
  `InvalidData`.
- `ui.rs` harness: with `text_scale = 2.0` the transcript's rows are taller than at 1.0 while the
  footer buttons keep their size; a scale change with a focus keeps the scroll anchored; the first frame with a non-default scale leaves the scroll unchanged;
  `cancel_touch` during a held press means the following release neither toggles a reasoning row
  nor starts a fling, and a long hold after it starts no selection; `cancel_touch` during a
  field long-press selection means the release opens no copy popup.

The `MotionEvent` translation in `android/mod.rs` only runs on Android; see Manual Verification.

## Manual Verification

On a device or emulator in a session with a long transcript. Not automated because multi-touch
`MotionEvent` delivery only exists on Android.

1. Pinch out on the transcript: the text grows smoothly and the words between the fingers stay
   under them; the pill, buttons and composer keep their size.
2. Pinch in past the smallest size and out past the largest: the size stops at the bounds.
3. Start a pinch with the first finger on a reasoning row: lifting does
   not toggle the row or tap anything, and the transcript does not fling.
4. Force-stop the app and reopen it: the text size is the last one chosen.
