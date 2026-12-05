# Android ui.rs: Safe Dear ImGui Layer and File Split Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/849

## Overview

`rust/fontaine-android/src/ui.rs` is ~3,925 lines (code to :2800, tests after) and calls raw
`dear-imgui-sys` in ~137 `unsafe` mentions. Each block carries a `SAFETY` comment, but most rest
on "a frame is open" or "balances the push above", checked by hand across the push/begin calls.
This plan adds a small safe layer (`ui/imgui.rs`) that makes those two invariants type-enforced
(a frame token, drop guards), moves `ui.rs` into a `ui/` folder split along its seams, and turns
on `clippy::undocumented_unsafe_blocks` for the crate. Behavior and pixels do not change.

## Current State

- `ui.rs` is one module declared in `lib.rs` as
  `#[cfg(any(target_os = "android", test))] mod ui;`. It is used by `android/mod.rs`
  (`ui::{Frame, PreviewView, Tap, UiState, draw}`) and nothing else.
- Frame lifecycle is outside `ui.rs`: `android/mod.rs` calls `igNewFrame` / `ui::draw` /
  `igRender` (~:469-487); the test `Harness` in `ui.rs` does the same (~:2895).
- Seams in `ui.rs` (line numbers approximate; verify before cutting):
  - helpers and style: `c`, `v2`, `text`, `colored*`, `wrapped`, buttons, `heading`, `gap`,
    `avail*`, palette constants (:60-420)
  - `UiState`, `Frame`, `Tap`, `PreviewView` (:22-300)
  - `draw` and the composer/field frame/layout (:417-915)
  - home and scan screens (:917-1430)
  - session transcript, scrolling, blocks, selection gestures (:1436-2110)
  - agent combo, todo/command lists, overlays, pill, floating buttons, dock, composer, drawer,
    tiles, dialog (:2108-2800)
  - `mod tests` (:2801-end), with a `Harness` that owns an ImGui context and a `ITEM_RECTS`
    thread-local fed by `record_item_rect` (cfg(test)).
- Push/pop pairs the safe layer must cover: `igPushStyleColor_Vec4`/`PopStyleColor`,
  `PushStyleVar_*`/`PopStyleVar`, `PushFont`/`PopFont`, `PushTextWrapPos`/`PopTextWrapPos`,
  `PushClipRect`/`PopClipRect`, `BeginDisabled`/`EndDisabled`; begin/end pairs: `igBegin`/`igEnd`
  (always ended), `BeginChild_Str`/`EndChild` (always ended), `BeginPopup`, `BeginPopupModal`,
  `BeginCombo` (`End*` only when true).
- No crate sets `clippy::undocumented_unsafe_blocks`; `rust/clippy.toml` only sets
  `too-many-lines-threshold = 80`.
- `android/camera.rs`, `android/mod.rs`, JNI bridges have their own `unsafe` (GL, NDK, JNI);
  those are out of scope.

## Design

### Module layout

```
src/ui/mod.rs        // re-exports Tap, UiState, Frame, PreviewView, draw; module docs
src/ui/imgui.rs      // the safe layer (the only file in ui/ with `sys::` calls, apart from tests' harness)
src/ui/widgets.rs    // drawing helpers: text/colored/heading/caption/buttons/combo/selectable, palette
src/ui/state.rs      // UiState, Selecting, Frame, PreviewView, Tap
src/ui/screen.rs     // draw(), Layout/field_frame/composer field (the root window + non-session screens' glue)
src/ui/home.rs       // home, home_group, session_row, idle_line, scan, scan_card, draw_preview
src/ui/session.rs    // session(), scrolling, draw_block, handles, selection gestures, selection_bar
src/ui/overlays.rs   // overlays, pill, floating buttons, dock, composer, drawer, tiles, dialog_panel
src/ui/tests.rs      // #[cfg(test)] mod tests (Harness + existing tests + new guard tests); existing tests unchanged except imports
```

The exact file boundaries follow the function groups above; a function moves with the group it
is called from. Items used across files are `pub(super)`; `Tap`, `UiState`, `Frame`,
`PreviewView` and `draw` stay the only crate-visible API, re-exported from `ui/mod.rs`, so
`android/mod.rs` and `lib.rs` do not change. Test-only items (`ITEM_RECTS`, `item_key`,
`record_item_rect`) live in `ui/widgets.rs` under `#[cfg(test)]` as `pub(super)`; `ITEM_RECTS` is
cleared from `draw` in `screen.rs` and read in `tests.rs`. `record_item_rect` uses the safe `Ui`
item-rect getters, not raw `sys::`.

### Safe layer (`ui/imgui.rs`)

Everything below is a thin wrapper; no new behavior.

- `pub(super) struct Ui<'f>` — a frame token, `Copy`-free, created inside `ui::draw` and
  borrowed by every drawing function (`ui: &Ui`). Its existence proves "a frame is open",
  which is the SAFETY justification of nearly every call. Construction:
  `unsafe fn Ui::assume_frame_open() -> Ui` (the one audited constructor; SAFETY contract: the
  caller is between `igNewFrame` and `igRender` on the thread owning the context). `draw` keeps
  its public signature. The frame bracket (backend shims, `igNewFrame`, `igRender`) stays in
  `android/mod.rs` and `Harness::frame`.
  `Ui` is `!Send`/`!Sync` (PhantomData of a raw pointer) since ImGui state is thread-bound.
  `'f` is the lifetime of the `draw` call. Every guard and wrapper below (including `DrawList`)
  holds a `PhantomData<&'ui Ui>` borrowing the token, so it cannot outlive it.
- Guards, each created by a `Ui` method and undoing on `Drop`:
  - `style_color(&self, idx, rgba) -> StyleColor` (pops 1), plus `style_colors` for the 3-color
    button push (one guard, count n)
  - `style_var_vec2` / `style_var_float` -> `StyleVar`
  - `font(&self, scale_of_base) -> FontToken` (PushFont/PopFont; reads `FontSizeBase`)
  - `text_wrap(&self, pos) -> WrapToken`
  - `clip_rect(&self, min, max, intersect) -> ClipToken`
  - `disabled(&self, on) -> DisabledToken`
  - `window(&self, name, flags) -> Window` — `Begin` always paired with `End` on drop;
    `Window::visible()` exposes the return value
  - `child(&self, name, size, child_flags, window_flags) -> Child` — same, `EndChild` always
  - `popup(...) -> Option<PopupToken>`, `popup_modal(...) -> Option<PopupToken>`,
    `combo(...) -> Option<ComboToken>` — `Some` only when the begin returned true, so `End*`
    runs exactly then
- Safe leaf helpers on `Ui`: `text`, `text_wrapped`, `colored_text`, `button(label, size)`,
  `calc_text_size`, `separator`, `dummy`, `same_line`, `avail`, cursor and scroll getters/setters,
  item rect getters, mouse getters, `draw_list`-adjacent calls the code already uses, `time`.
  Each is one audited `unsafe` block whose SAFETY text is "`&self` proves a frame is open", plus
  any call-specific argument invariant (NUL-terminated string kept alive for the call).
- String handling: one `fn cstr(&str) -> CString` (the existing `c`, NULs stripped) used inside
  the layer so callers never see pointers.
- Calls that take or return raw pointers (draw list, font, `igGetStyle`, `igGetIO_Nil`) never
  expose them:
  - `draw_list(&self) -> DrawList<'ui>` wraps `igGetWindowDrawList`, borrows `&'ui Ui`, and has
    one method for exactly each `ImDrawList_*` call `ui.rs` uses today (`add_rect_filled`,
    `add_rect`, `add_line`, `add_circle_filled`, `add_text` (both `FontPtr` and `Vec2` forms),
    `add_image_quad`, `clip_rect_min`, `clip_rect_max`) and no others.
  - `style()` and `io()` return read-only value accessors (`style().scrollbar_size()`,
    `io().delta_time()`, `io().mouse_clicked_pos(0)`, …) that copy plain data out; they hand out
    no pointer or `&mut`.
  - The few IO mutations (display size, delta time, backend flags, ini filename; used only in
    `Harness` setup and per-frame display-size updates) are named `Ui` methods, not a mutable IO
    handle. Where an ImGui call
  is used exactly once with unusual arguments, it still goes behind a named `Ui` method rather
  than leaving `sys::` in a caller.
- One audited `unsafe` block per wrapped call, grouped by macro where trivial; the exact count
  is measured at implementation. No `unsafe` and no `sys::` outside `imgui.rs`, except the test
  `Harness`'s context/IO setup and `android/mod.rs`.
- Where today's code relies on the nesting order of pushes (e.g. `heading` pushes font then
  color and pops color then font), guards are bound to named locals so drop order (reverse of
  declaration) matches; `drop(guard)` is used when a push must end before the end of the scope.

### Lint

Add to `fontaine-android/Cargo.toml` a `[lints.clippy]` table with
`undocumented_unsafe_blocks = "deny"` (the workspace has no `[workspace.lints]`; a crate-local
table also covers `android/*`). Any `unsafe` in `android/` that lacks a `// SAFETY:` comment is
fixed with a real comment as part of this change (not an `allow`). The host CI run
(`cargo clippy --all-targets`) does not compile `android/`; the Android-target check is the
`.github/workflows/android.yml` step
`cargo ndk -t arm64-v8a --platform 26 clippy -p fontaine-android --all-targets -- -D warnings`,
which runs on every PR.

## Implementation Steps

1. Baseline: `cargo test -p fontaine-android` and note test count; record that nothing
   outside `ui.rs` imports it except `android/mod.rs`.
2. Mechanical split first, no behavior change: convert `ui.rs` to `ui/mod.rs` + files per the
   layout, move functions verbatim, set visibility, move `mod tests` to `ui/tests.rs`. Tests
   green, clippy green. Commit.
3. Create `ui/imgui.rs` with `Ui` (including `Ui::assume_frame_open`, with `ui::draw` creating
   the token), the guards and leaf helpers; add the host unit tests below.
4. Migrate callers file by file (`widgets` first, then `home`, `session`, `overlays`, `screen`),
   replacing raw pairs with guards/helpers and threading `ui: &Ui` through the drawing functions.
   Keep tests green after each file.
5. Add `[lints.clippy] undocumented_unsafe_blocks = "deny"`; fix every remaining violation
   (host and, via the Android target check, `android/`).
6. Docs: nothing user-facing; add the `CHANGELOG.md` entry per repo convention.
7. Run the Essential Commands (`fmt`, `clippy --all-targets -D warnings`, `test`, `doc`).

## Files to Modify

- `rust/fontaine-android/src/ui.rs` → removed; `rust/fontaine-android/src/ui/{mod,imgui,widgets,state,screen,home,session,overlays,tests}.rs` created
- `rust/fontaine-android/Cargo.toml` (lints table)
- `rust/fontaine-android/src/android/mod.rs` (SAFETY comments only, if the lint finds gaps)
- `rust/fontaine-android/src/android/{camera,jni_bridge}.rs` (SAFETY comments only, if the lint finds gaps)
- `CHANGELOG.md`

`lib.rs` is unchanged (`mod ui;` resolves to `ui/mod.rs`).

## Decisions

- 2026-12-05 Keep the local safe layer over `dear-imgui-rs`: the app is pinned to `dear-imgui-sys` with its Android/GL3 shim and a `PushFont`-with-size ImGui.
- 2026-12-05 Frame token is a borrowed zero-size `Ui`, not a runtime flag: misuse is a compile error at no cost.
- 2026-12-05 Guards, not closure-style scopes: the code early-returns and mutates `taps`/`state` across scopes.
- 2026-12-05 Split first as a pure move, then migrate to the safe layer, so the migration review is not mixed with relocation.
- 2026-12-05 AFK: the frame bracket stays in `android/mod.rs` and `Harness::frame`; `ui::draw` keeps its signature and creates the token via one audited `unsafe fn Ui::assume_frame_open()`; no `Ui::frame`.
- 2026-12-05 AFK: draw-list, IO and style access: `draw_list()` returns a `DrawList<'ui>` borrowing `&'ui Ui` with methods for exactly the `ImDrawList_*` calls in use; `style()`/`io()` are read-only value accessors and the few IO mutations are named `Ui` methods.
- 2026-12-05 AFK: every guard and wrapper holds `PhantomData<&'ui Ui>` so it cannot outlive the token; `'f` is the lifetime of the `draw` call.
- 2026-12-05 The portable controller for `android/mod.rs` tap/input logic is out of scope; file it as a follow-up issue.

## Documentation

No `docs/` page covers this internal structure. `CHANGELOG.md` gets a line at the end of the
matching subject's section under `[Unreleased]` (internal refactor).

## Testing Strategy

- Existing `ui` tests (~1,000 lines, the `Harness` driving real ImGui frames and asserting taps
  and item rects) are the behavior-preservation net: they must pass unchanged in content after
  the split and after migration (imports aside).
- New guard tests live in `ui/tests.rs`, sharing the `Harness` and the `CONTEXT` mutex (real ImGui context):
  - each guard restores state on drop: style-color/var stack sizes (read via
    `GImGui->ColorStack.Size` accessors or by observing the resulting color) return to their
    previous values after the guard drops, including on early return paths
  - `window`/`child` always call `End`/`EndChild` even when `Begin` returns false (a frame
    that begins a collapsed child must not trip ImGui's end-of-frame stack assertion)
  - `popup`/`combo` return `None` when closed and never call `End*` then
  - NUL bytes in labels/text are stripped, not panics (`cstr`)
- `cargo clippy --all-targets -- -D warnings` enforces the new lint on the host build.
- Android-only code (`android/*`) is not built on the host; the lint there is checked by the
  `android.yml` step quoted under Lint.

## Manual Verification

On a device or emulator, open each screen (home, scan, session with transcript scroll,
selection handles, drawer, dialog, composer) and compare against the pre-change build. Why not
automated: GL rendering and touch input exist only on Android; the host harness covers layout
and taps but not pixels.
