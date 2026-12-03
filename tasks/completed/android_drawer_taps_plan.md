# Android Drawer Taps Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/824

## Overview

In the Android app, no control inside the drawer that the status pill opens does anything: picking
an agent, a command, a mode radio, the Todos tile or Leave just closes the drawer. The cause is one
line in the drawer's "touched outside" check. This plan fixes that check, and removes the tech debt
that let it ship: the ImGui layer (`android/ui.rs`) is only compiled for Android, so nothing on the
host ever builds, lints or tests it. The plan makes that layer build and run on the host, and adds
regression tests that tap each drawer control through the real `ui::draw`.

## Current State

- `rust/fontaine-android/src/android/ui.rs`, `drawer()` (~line 1921): after `drawer_body`, a press
  counts as outside the drawer when
  `igIsMouseClicked(0) && !igIsWindowHovered(ImGuiHoveredFlags_ChildWindows)`, and pushes
  `Tap::CloseChrome`.
- Dear ImGui's `IsWindowHovered` returns false whenever `g.ActiveId != 0` unless the caller passes
  `ImGuiHoveredFlags_AllowWhenBlockedByActiveItem` (`imgui.cpp`, `ImGui::IsWindowHovered`). On the
  frame a finger lands on a drawer button, that button takes the active ID before the check runs, so
  the press is taken for a press outside. `CloseChrome` sets `Chrome::Reading`. On the next frame
  `drawer()` sees `!wanted` and calls `igCloseCurrentPopup`, so the button is gone before the
  release that would have fired it.
- Reproduced on the host. With a headless ImGui context, `ui::draw` was driven by synthetic
  press/release frames down the drawer:
  - Before the fix, every row yielded only `CloseChrome`.
  - With `AllowWhenBlockedByActiveItem` added, the pill yielded `ToggleDrawer`, the agent rows
    yielded `ViewAgent(None)` and `ViewAgent(Some("a1"))`, and a press below the drawer still
    yielded `CloseChrome`.
- The same flag is already used for the same reason in `drag_scroll` and `handle_press` (~lines 1209,
  1407).
- Every drawer control is affected: agent rows (`agent_rows`), the mode radios (`mode_grid`), the
  Todos/Commands/Leave tiles and the command list (`session_tiles`, `command_list`), and the drawer
  handle. Only the pill drawn on the drawer worked by accident: its `ToggleDrawer` and the
  `CloseChrome` both close.
- Root of the tech debt: `src/lib.rs` declares `#[cfg(target_os = "android")] mod android;`, and
  `dear-imgui-sys` is an Android-only dependency (`fontaine-android/Cargo.toml`). So `ui.rs` is
  compiled only by the `android.yml` clippy job and never tested. #820's PR notes that the
  Android-only layer was not compiled locally and that no manual phone check ran, which is how this
  shipped.
- `ui.rs` itself uses no Android API: it imports only `dear_imgui_sys` and portable crate modules
  (`app`, `chrome`, `commands`, `field`, `layout`, `model`, `scroll`, `select`). The Android glue
  (`android/mod.rs`) calls it through `ui::{draw, Frame, PreviewView, Tap, UiState}`. The backend
  shims (`backend-shim-android`, `backend-shim-opengl3`) are used only in `android/mod.rs`.
- Checked: `dear-imgui-sys = "=0.22.0"` with `default-features = false` and no shim features builds
  from its vendored C++ on Linux. A context with `ImGuiBackendFlags_RendererHasTextures` set runs
  `igNewFrame` / `igRender` with no renderer and no font upload.

## Design

### 1. The fix

In `drawer()`, test the press with
`ImGuiHoveredFlags_ChildWindows | ImGuiHoveredFlags_AllowWhenBlockedByActiveItem`. Keep
`ChildWindows`: it keeps a child window added to the drawer later from counting as outside.
Put the check in a small helper, `pressed_outside_current_window()`, whose doc comment carries the
active-ID gotcha. That keeps the next overlay from repeating the bug.

### 2. Make the ImGui layer portable

- Move `src/android/ui.rs` to `src/ui.rs`. Declare it in `lib.rs` as
  `#[cfg(any(target_os = "android", test))] mod ui;`, and point `android/mod.rs` at `crate::ui`.
  Update the crate doc in `lib.rs`. The rule stays the same: everything outside `android` is
  portable. `ui` is portable; it is just built only where it is used.
- `Cargo.toml`:
  - Workspace: `dear-imgui-sys = { version = "=0.22.0", default-features = false }`, with no shim
    features.
  - `fontaine-android`: the Android target dependency adds
    `features = ["backend-shim-android", "backend-shim-opengl3"]`, and `dear-imgui-sys` becomes a
    `[dev-dependencies]` entry on every target.
- Host `cargo clippy --all-targets` then lints `ui.rs` in test builds, and `cargo test` runs its
  tests on Linux and Windows. The `android.yml` clippy job is unchanged.
- Visibility: `ui`'s items are currently `pub` within a private module. On the host only tests use
  them, so non-test items may trip `dead_code` under `cfg(test)`. Silence that only for the host
  test build, with `#[cfg_attr(not(target_os = "android"), allow(dead_code))]` on the module, plus
  a one-line reason. Never use a crate-wide allow.

### 3. Headless UI test harness

In `ui.rs`, add a `#[cfg(test)] mod tests` with a small driver:

- **Context.** `Harness::new()` creates an ImGui context, sets `RendererHasTextures` and a display
  size, sets `io.IniFilename` to null (as `Imgui::new` in `android/mod.rs` does, so `DestroyContext`
  writes no `imgui.ini` into the crate directory), and destroys the context on drop. Dear ImGui's current context is a process-wide global, so
  every harness holds a `static` `Mutex<()>` guard for its lifetime. A poisoned guard is recovered,
  since it guards no data.
- **Frames.** `harness.frame(&view, &mut state, input)` runs one `igNewFrame` → `draw` →
  `igRender` and returns the taps. `input` is `None`, `Move(x, y)`, `Down(x, y)` or `Up(x, y)`. The
  `Activity`'s `handle_tap` is mirrored for every tap that changes chrome (`ToggleDrawer`,
  `CloseChrome`, `ViewAgent` via `dismiss_drawer`, `InsertCommand` and `Compose` via `compose`,
  `SubmitField` via `sent`, `Back` via `left_session`), applying the same `Chrome` transitions to
  `state.chrome`, so the next frame sees what the phone would.
- **Finding controls.** Each test locates a control by its rect rather than by sweeping
  coordinates. A `#[cfg(test)]` `thread_local!` sink in `ui.rs`, `ITEM_RECTS:
  RefCell<Vec<(String, Rect)>>`, is cleared at the start of `draw` and filled, right after the
  button call, from `igGetItemRectMin`/`igGetItemRectMax` by `styled_button_sized` and by `pill_body`
  for the pill's `igInvisibleButton("##pill")`; neither has `UiState`, so no production signature
  changes. Each rect is keyed
  by the part of the label after `##`, or by the whole label when it has none (`Stop`, `Msg`,
  `Send`), together with its item rect. `harness.tap(&view, &mut state, id)` moves to the rect's centre, presses, releases and idles
  one frame, then returns every tap from those frames.
- **Views.** Views come from the test-only fixtures `app.rs` already has (`paired`, `with_modes`,
  `with_agents`, `approval`, `ticket`), through `app.view()`. They are private fns in the private
  `#[cfg(test)] mod tests`, as are the `event` and `snapshot` helpers that `with_modes` and
  `with_agents` call; move them all into a `#[cfg(test)] pub(crate) mod fixtures` in `app.rs`
  rather than duplicating them.

### 4. Drawer regression tests (pin #824)

Each test opens the drawer (`state.chrome = Chrome::Drawer`, then idles a frame), taps one control,
and asserts on the taps and on `state.chrome`:

- An agent row yields `ViewAgent(Some("a1"))` and no `CloseChrome`. Main's row yields
  `ViewAgent(None)`.
- A mode radio that is not current yields `SetMode("auto")`. The drawer stays open.
- The Commands tile opens the list, a command entry then yields `InsertCommand(..)`, and the drawer
  stays open in between.
- The Todos tile toggles the list. Leave yields `Back`.
- The drawer handle and a press below the drawer, on the dimmed transcript, each yield
  `CloseChrome`.
- The pill drawn on the drawer yields `ToggleDrawer` and no `CloseChrome`.

The agent-row, command and mode tests are the regression tests for the bug. Each one fails on
`main`'s check.

### 5. Tech debt swept in this area

The scope is the session-screen overlays (`overlays`, `drawer`, `dock`, `composer`,
`floating_buttons`):

- **Cover the other overlay taps with the harness.**
  - The floating message button yields `Compose`.
  - The stop button yields `Interrupt` on main and `StopAgent` on a subagent.
  - The pill in `Reading` yields `ToggleDrawer`, and the harness leaves `Chrome::Drawer`.
  - The composer's Send yields `SubmitField`.
  - A docked approval choice yields `Approval(..)`.

  Each is the same class of touch path that shipped untested. Any of them that turns out broken is
  fixed here.
- **Leaving from the drawer.** `draw` closes the drawer popup when the screen leaves the session,
  which was #820's review fix. Add a harness test: tap Leave, switch the view to `Screen::Scan`
  with `camera_ready: false` (the scan screen draws no Cancel/Back), then tap "Allow camera" and
  assert `GrantCamera` fires, not blocked by a leftover modal.
- **Out of scope.** Unrelated parts of `ui.rs` (scan screen, field editing, transcript gestures) are
  out of scope beyond what the move touches. They already carry host tests of their pure logic.

## Implementation Steps

1. `rust/Cargo.toml` and `rust/fontaine-android/Cargo.toml`: dependency changes from Design §2.
2. `git mv rust/fontaine-android/src/android/ui.rs rust/fontaine-android/src/ui.rs`; update
   `lib.rs` (the module declaration and its doc) and `android/mod.rs` (`mod ui;` removed;
   `use crate::ui::{...}`; `ui::Frame` / `ui::draw` paths).
3. `ui.rs`: add the `pressed_outside_current_window()` helper and use it in `drawer()` (the fix).
4. `ui.rs`: add the `#[cfg(test)]` `ITEM_RECTS` thread-local recording in `styled_button_sized` and `pill_body`,
   `#[derive(Debug, PartialEq)]` on `Tap` (the tests `assert_eq!` on taps), and the test
   harness and tests (Design §3–§5). Expose the `app.rs` fixtures the tests need.
5. `tasks/fontaine_harness_plan.md`: update the `fontaine-android` layout line (~236), which says
   Dear ImGui sits in the Android-only layer, and add a dated (2026-12-02) line amending #710 at
   the end of the `### Build and release` subsection of `## Decisions` (it holds the #710 Android
   lines): `ui` is portable and host-tested; `dear-imgui-sys` is an all-target dev-dependency.
6. `AGENTS.md` (Essential Commands) and `CONTRIBUTING.md`: prefix the Windows cross clippy command
   with `IMGUI_SYS_SKIP_CC=1` (dear-imgui-sys's switch to skip its C++ build; clippy never links,
   and without it the build needs mingw g++).
7. Run the gates from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test -p fontaine-android`, the full `cargo test`, and the Windows cross clippy with
   `IMGUI_SYS_SKIP_CC=1`.

## Files to Modify

- `rust/Cargo.toml`
- `rust/fontaine-android/Cargo.toml`
- `rust/fontaine-android/src/lib.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `rust/fontaine-android/src/android/ui.rs` → `rust/fontaine-android/src/ui.rs`
- `rust/fontaine-android/src/app.rs` (test fixtures visibility only)
- `tasks/fontaine_harness_plan.md` (layout line and Decisions)
- `AGENTS.md` and `CONTRIBUTING.md` (Windows cross clippy command)
- `docs/android.md` (only if a swept overlay bug changes described behavior)

## Decisions

- 2026-12-02: fix the check and also build `ui` on the host, not the one-flag fix alone: the layer shipped broken because nothing off-device compiled it.
- 2026-12-02: keep ImGui's hover check with `AllowWhenBlockedByActiveItem` rather than hit-testing the drawer by rects from `layout`, which would duplicate ImGui and go stale when the drawer scrolls or resizes.
- 2026-12-02: move `ui.rs` to `src/ui.rs` rather than `#[path]` from `lib.rs`, so `android/` holds only the phone glue.
- 2026-12-02: `dear-imgui-sys` is a dev-dependency on every host, expected to build on the Windows MSVC runner (its `build.rs` supports MSVC and the job already compiles C++ via `cc`); only if the Windows CI goes red, gate the dev-dependency and the `ui` test module on `not(windows)` and record it here.
- AFK: test rect recording uses a `#[cfg(test)]` `thread_local!` `ITEM_RECTS` sink in `ui.rs` (filled via `igGetItemRectMin/Max` after the button call, cleared at the start of `draw`), not a `UiState.item_rects` field threaded through every helper: the helpers have no `UiState`, and the sink needs no production signature changes.
- AFK: the Windows cross clippy without mingw g++ is resolved as planned: steps 6–7 run it with `IMGUI_SYS_SKIP_CC=1` (clippy never links) and document that prefix in `AGENTS.md` and `CONTRIBUTING.md`.

## Documentation

`docs/android.md` already describes the intended drawer behavior. This fix makes the app match it,
so no change is needed unless a swept overlay bug changes described behavior. `CHANGELOG.md` gets a
Fixed line (the `pr` step). `tasks/fontaine_harness_plan.md` gets the layout-line update and the
Decisions line (Implementation Steps, step 5).

## Testing Strategy

- **Unit tests through the headless ImGui context** (Design §3–§5). They drive the real `ui::draw`
  with synthetic touches and assert on the taps it returns. That is the tier that reproduces #824:
  the bug is in how ImGui's hover and active-ID state interact, which no pure-logic test reaches. Each
  regression test's name says what it pins (for example
  `a_tap_on_an_agent_row_views_it_and_does_not_close_the_drawer_first`); the code does not cite
  #824.
- **Existing tests stay green**: the `chrome` state machine, `layout` geometry, and the `app` view
  tests.
- **Host clippy over `ui.rs`** in test builds.

## Manual Verification

Rendering on a real phone (GLES, touch latency, the Android backend shim) is outside the harness.
Breakage there is obvious on first use:

1. `rust/fontaine-android/build-apk.sh <out.apk> --debug-sign`, install, and pair with a host that
   has a subagent running. Expected: the session screen shows.
2. Touch the pill, then an agent row. Expected: the drawer closes and the agent's transcript shows.
3. Touch the pill, then Commands, then a command. Expected: the composer opens with the line in it.
4. Touch the pill, then a mode radio. Expected: the host's terminal shows the new mode.
