# Android Round Button Label Centering Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/923

## Overview

On the Android app, the labels of the round floating buttons (**Stop**, **Msg**) and of the
composer's round **Send** button sit right of center. The app style's 14 dp horizontal frame
padding leaves less room inside the button than the label needs, and ImGui then starts the
label at the left padding instead of centering it. The fix zeroes the horizontal frame padding
for those buttons only, and adds a UI test that measures where each label is actually drawn.

## Current State

- The app style is set in `Imgui::new` (`rust/fontaine-android/src/android/mod.rs:253-273`):
  from `let style = sys::igGetStyle()` through `igStyleColorsDark`, the `color` closure,
  `FontSizeBase = 18`, `FramePadding = (14, 12)`, `ImGuiStyle_ScaleAllSizes(style, scale)` and
  `FontScaleDpi`.
  This module is compiled only for `target_os = "android"`, so the host UI tests in
  `src/ui/tests.rs` run with ImGui's default style (`FramePadding = (4, 3)`, 13 px font), where
  the labels fit and the bug does not reproduce.
- `round_button` (`src/ui/overlays.rs:211-241`) draws Stop and Msg at 52 dp
  (`layout.rs:180`), pushing `VarFloat::FrameRounding` around `styled_button_sized`.
- `composer` (`src/ui/overlays.rs:342-348`) draws Send at 56 dp with the same rounding push.
- The safe ImGui layer (`src/ui/imgui.rs:78-86`, `446-463`) exposes `VarVec2::WindowPadding`
  and `VarFloat::FrameRounding` only.
- Tests locate buttons through `ITEM_RECTS` / `rect_of` (`src/ui/widgets.rs:42-72`,
  `src/ui/tests.rs:170`); nothing records where a label's text lands.

## Design

1. **`VarVec2::FramePadding`** — add the variant to `VarVec2` and map it to
   `sys::ImGuiStyleVar_FramePadding` in `Ui::style_var_vec2`.
2. **Round buttons** — in `round_button` and around Send, push
   `VarVec2::FramePadding` with `x = 0` and `y` kept from `ui.style().frame_padding().1`
   (read before the push), in the same scope as the rounding guard. The buttons have explicit
   sizes, so the vertical padding does not change their height; keeping `y` avoids changing
   anything but the horizontal placement. To keep the two call sites from drifting, add one
   helper in `overlays.rs`, e.g. `fn round_styled_button(ui, label, side: (f32, f32), colors)`,
   that pushes rounding (`side.0 * 0.5`) and padding and calls `styled_button_sized`; both
   `round_button` and `composer` call it.
3. **Shared app style** — move the style block of `Imgui::new` (from `let style = sys::igGetStyle()`
   through `FontScaleDpi`, including `igStyleColorsDark` and the `color` closure that the `Colors` writes need) into
   `pub(crate) unsafe fn apply_style(scale: f32)` in the `ui` module (new small function in
   `src/ui/imgui.rs`, re-exported from `src/ui.rs`), with a `# Safety` note that a context must
   be current and no frame open. `Imgui::new` calls it; `MouseDragThreshold` stays in
   `Imgui::new` since it is IO, not style. The test harness calls it too, so the test runs with
   the padding and font size that produce the bug.
4. **Label measurement in tests** — a test helper `label_ink(window: &str, button: Rect) -> (f32, f32)`
   in `tests.rs` that, after a rendered frame, finds the window with `igFindWindowByName`, walks
   its `DrawList` vertex buffer, keeps the vertices inside `button` whose `col` equals the
   packed `ImGuiCol_Text` color (the label's glyph quads; the border uses `ImGuiCol_Border` and
   the fill `ImGuiCol_Button*`; a UV filter would also catch the anti-aliased border, which
   samples the line texture), and returns the min/max x of those vertices. The label's center is their midpoint.

## Implementation Steps

1. `src/ui/imgui.rs`: add `VarVec2::FramePadding` and its mapping; add `apply_style(scale)`
   with the style lines moved from `android/mod.rs`.
2. `src/ui.rs`: `pub(crate) use imgui::apply_style;`, placed under the same
   `#[cfg_attr(not(target_os = "android"), allow(unused_imports))]` that `src/ui.rs` already uses
   for its re-exports (`apply_style` itself is `pub(crate)` in `imgui.rs`).
3. `src/android/mod.rs`: replace the moved lines in `Imgui::new` with `ui::apply_style(scale)`.
4. `src/ui/tests.rs`: add `label_ink` and a test (below); confirm it fails.
5. `src/ui/overlays.rs`: add the round-button helper; use it in `round_button` and in
   `composer` for Send.

## Files to Modify

- `rust/fontaine-android/src/ui/imgui.rs`
- `rust/fontaine-android/src/ui.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `rust/fontaine-android/src/ui/overlays.rs`
- `rust/fontaine-android/src/ui/tests.rs`

## Trade-offs

- **Zero padding per button vs. lowering the global `FramePadding.x`** — the global value sizes
  every other button and field; changing it would shift the whole UI for a problem only these
  fixed-size round buttons have.
- **Measuring the drawn glyphs vs. recomputing ImGui's label position** — recomputing would
  restate ImGui's centering formula and pass whatever it does; the draw list is what the user
  sees.
- **Shared `apply_style` vs. setting `FramePadding` in the test only** — a test-only copy of the
  padding would drift from the app's value; sharing the function keeps the test on the real style.

## Decisions

## Documentation

None: no user-facing behavior or setting changes beyond the visual fix; `CHANGELOG.md` gets an
entry via the PR step.

## Testing Strategy

Unit test in `src/ui/tests.rs`, pinning the reported bug:
`round_button_labels_are_centered` — a `Harness` with `apply_style(1.0)` applied after
creation; with a running status (as in `the_stop_button_interrupts_main_and_stops_a_subagent`)
idle two frames and, for `Stop` (window `stop`) and `Msg` (window `message`), assert
`|label_center - (rect.x + rect.w / 2)| <= 1.0`; then in `Chrome::Composing`, the same for
`Send` (window `composer`). Tolerance 1 px covers glyph ink vs. advance asymmetry while still
failing the measured 3 px (Msg) to 8 px (Stop) offsets. Confirm the test fails before step 5
and passes after.

Existing tests (`the_stop_button_…`, `the_message_button_…`, `the_composers_send_button_…`,
`style_guards_restore_the_stacks_on_drop_and_on_early_return`) keep covering taps and guard
balance.

## Manual Verification

Optional, on a phone with the dev APK, paired to a session through `/remote-control-session`: the Stop, Msg and Send labels look centered. Not
automated beyond the unit test because it needs a phone.

## Open Questions
