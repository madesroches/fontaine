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
src/ui/tests.rs      // #[cfg(test)] mod tests (Harness + existing tests), unchanged in content
```

The exact file boundaries follow the function groups above; a function moves with the group it
is called from. Items used across files are `pub(super)`; `Tap`, `UiState`, `Frame`,
`PreviewView` and `draw` stay the only crate-visible API, re-exported from `ui/mod.rs`, so
`android/mod.rs` and `lib.rs` do not change. Test-only items (`ITEM_RECTS`, `record_item_rect`)
live in `ui/tests.rs`/`widgets.rs` under `#[cfg(test)]`.

### Safe layer (`ui/imgui.rs`)

Everything below is a thin wrapper; no new behavior.

- `pub(super) struct Ui<'f>` — a frame token, `Copy`-free, created by the one function that
  brackets a frame, and borrowed by `draw` and every drawing function (`ui: &Ui`). Its
  existence proves "a frame is open", which is the SAFETY justification of nearly every call.
  Construction: `Ui::frame(f: impl FnOnce(&Ui) -> R) -> R` — this calls `igNewFrame`, runs the
  closure, calls `igRender`. Both the Android loop and the test `Harness` use it. The Android
  loop's own `igNewFrame`/`igRender` stay `unsafe` in `android/mod.rs` unless trivially movable;
  `Ui::frame` is `unsafe` only for "a context is current", documented once.
  `Ui` is `!Send`/`!Sync` (PhantomData of a raw pointer) since ImGui state is thread-bound.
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
- Calls that take or return raw pointers (draw list, font, `igGetStyle`, `igGetIO_Nil`) get safe
  accessors returning plain data (`style().frame_padding()`, `io().delta_time()`, …) or a
  short-lived borrowed wrapper where the code mutates through the pointer. Where an ImGui call
  is used exactly once with unusual arguments, it still goes behind a named `Ui` method rather
  than leaving `sys::` in a caller.
- Target: ~10-20 audited `unsafe` blocks in `imgui.rs` for the whole drawing code (the issue's
  "roughly 10" is a goal, not a gate); no `unsafe` and no `sys::` outside `imgui.rs` except the
  test harness's context setup and `android/mod.rs`.
- Where today's code relies on the nesting order of pushes (e.g. `heading` pushes font then
  color and pops color then font), guards are bound to named locals so drop order (reverse of
  declaration) matches; `drop(guard)` is used when a push must end before the end of the scope.

### Lint

Add to `fontaine-android/Cargo.toml` a `[lints.clippy]` table with
`undocumented_unsafe_blocks = "deny"` (the workspace has no `[workspace.lints]`; a crate-local
table also covers `android/*`). Any `unsafe` in `android/` that lacks a `// SAFETY:` comment is
fixed with a real comment as part of this change (not an `allow`). The host CI run
(`cargo clippy --all-targets`) does not compile `android/`, so the Android-only blocks are
checked with the Android target (see Testing).

## Implementation Steps

1. Baseline: `cargo test -p fontaine-android` and note test count; record that nothing
   outside `ui.rs` imports it except `android/mod.rs`.
2. Mechanical split first, no behavior change: convert `ui.rs` to `ui/mod.rs` + files per the
   layout, move functions verbatim, set visibility, move `mod tests` to `ui/tests.rs`. Tests
   green, clippy green. Commit.
3. Create `ui/imgui.rs` with `Ui`, the guards and leaf helpers; add the host unit tests below.
4. Migrate callers file by file (`widgets` first, then `home`, `session`, `overlays`, `screen`),
   replacing raw pairs with guards/helpers and threading `ui: &Ui` through the drawing functions.
   Keep tests green after each file.
5. Make `Ui::frame` the single frame bracket; use it in `Harness::frame`; switch
   `android/mod.rs` to it if that stays a small diff, otherwise leave a documented raw
   bracket there.
6. Add `[lints.clippy] undocumented_unsafe_blocks = "deny"`; fix every remaining violation
   (host and, via the Android target check, `android/`).
7. Docs: nothing user-facing; add `CHANGELOG.md` entry per repo convention.
8. Run the Essential Commands (`fmt`, `clippy --all-targets -D warnings`, `test`, `doc`).

## Files to Modify

- `rust/fontaine-android/src/ui.rs` → removed; `rust/fontaine-android/src/ui/{mod,imgui,widgets,state,screen,home,session,overlays,tests}.rs` created
- `rust/fontaine-android/Cargo.toml` (lints table)
- `rust/fontaine-android/src/android/mod.rs` (frame bracket; SAFETY comments if missing)
- `rust/fontaine-android/src/android/{camera,jni_bridge}.rs` (SAFETY comments only, if the lint finds gaps)
- `CHANGELOG.md`

`lib.rs` is unchanged (`mod ui;` resolves to `ui/mod.rs`).

## Trade-offs

- **Adopt the `dear-imgui-rs` safe crate** instead of a local layer: rejected — the app is
  pinned to `dear-imgui-sys` with its Android/GL3 backend shim and a version of ImGui with
  `PushFont` taking a size; swapping the binding is a far larger change than the issue asks for.
- **Frame token as a runtime flag checked in each helper**: rejected; a borrowed zero-size token
  makes misuse a compile error at no cost.
- **Closure-style scopes (`ui.window(.., |ui| ..)`)** instead of guards: rejected; the code
  early-returns and mutates `taps`/`state` across scopes, and closures would force large
  restructuring. Guards keep call sites near-identical.
- **Split before or after the safe layer**: split first, as a pure move, so the review of the
  safe-layer migration is not mixed with 4k lines of relocation.
- **Portable controller for `android/mod.rs` tap/input logic** (the issue's "related" item): out
  of scope; the issue marks it a possible follow-up. File a follow-up issue instead.

## Decisions

## Documentation

No `docs/` page covers this internal structure. `CHANGELOG.md` gets a line under Unreleased
(internal refactor). If `docs/android.md` mentions `ui.rs` by path, update it.

## Testing Strategy

- Existing `ui` tests (~1,000 lines, the `Harness` driving real ImGui frames and asserting taps
  and item rects) are the behavior-preservation net: they must pass unchanged in content after
  the split and after migration.
- New host unit tests in `ui/imgui.rs` (real ImGui context via the same harness pattern):
  - each guard restores state on drop: style-color/var stack sizes (read via
    `GImGui->ColorStack.Size` accessors or by observing the resulting color) return to their
    previous values after the guard drops, including on early return paths
  - `window`/`child` always call `End`/`EndChild` even when `Begin` returns false (a frame
    that begins a collapsed child must not trip ImGui's end-of-frame stack assertion)
  - `popup`/`combo` return `None` when closed and never call `End*` then
  - NUL bytes in labels/text are stripped, not panics (`cstr`)
- `cargo clippy --all-targets -- -D warnings` enforces the new lint on the host build.
- Android-only code (`android/*`) is not built on the host. Verify the lint there by
  `cargo clippy -p fontaine-android --target aarch64-linux-android -- -D warnings` if the NDK
  toolchain is available locally or in CI; if not available, the Android blocks are reviewed by
  grep (`unsafe` without a preceding `SAFETY:`) and the gap is reported.

## Manual Verification

On a device or emulator, open each screen (home, scan, session with transcript scroll,
selection handles, drawer, dialog, composer) and compare against the pre-change build. Why not
automated: GL rendering and touch input exist only on Android; the host harness covers layout
and taps but not pixels.

## Open Questions

- Does `rust/` CI build the `aarch64-linux-android` target for this crate? If not, is it
  acceptable that the lint on `android/*` is only checked locally?
