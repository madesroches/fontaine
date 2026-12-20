# Android Host Skills in Completion and the Command List Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1026

## Overview

The Android app should offer the host's user-invocable skills after `/` (prefix completion above
the prompt field) and in the drawer's **Commands** list, after the built-ins, matching names the
way the host terminal's `/` menu does. On a real phone neither shows them. The code path host → wire → device
is wired end to end and each piece has a unit test, so the defects are in how the device matches
and draws what it receives, not in whether it receives it. This plan fixes both, and adds the
end-to-end test the issue asks for (host → wire → device, including skills that change after a
device attached).

## Current State

Host side (correct, kept as is):

- `rust/fontaine-tui/src/lib.rs:694` sets `App::device_skills` to
  `commands::skill_summaries` of the `skill_menu` rows at startup; `ui/commands/plugin.rs:79`
  (`refresh_menu_with`) re-sets it on every menu refresh (plugin install/reload, skill watcher).
- `remote/event.rs:290` `status_of` copies `device_skills` into `Status.skills`;
  `MirrorTracker::diff` (`event.rs:383`) publishes a `RemoteEvent::Status` whenever the status
  differs from the last one sent, so a later skill change is re-sent; `MirrorTracker::snapshot`
  carries the last status for a device that attaches late. `ui/remote.rs:1013` runs the diff
  every loop iteration.

Wire: `fontaine-remote/src/mirror.rs:310` `Status { skills: Vec<SkillSummary>, .. }`,
`#[serde(default)]`.

Device side:

- `fontaine-android/src/mirror.rs:296` / `:250` store the status from an event or snapshot;
  `:459` exposes `status.skills` as `View::skills`.
- `fontaine-android/src/commands.rs:108` `device_entries(skills)` = built-ins in picker order,
  then skills sorted by name.
- `commands.rs:143` `suggestions(text, cursor, entries)` keeps entries whose name **starts with**
  the query (exact match first).
- `ui/overlays.rs:69` `command_list` draws every entry as a full-width button inside the drawer
  (`drawer_body` → `session_tiles`, `overlays.rs:495`). The drawer is a popup with
  `FITTED_FLAGS` (`ALWAYS_AUTO_RESIZE`) capped at `DRAWER_MAX_SHARE` = 85 % of the safe height
  (`layout.rs:172`, `overlays.rs:377`); the drawer has no touch scrolling (only the transcript
  has drag scrolling, `ui/session.rs:265`).

### Root causes

1. **Completion: namespaced skill names never prefix-match.** Plugin skills are named
   `plugin:skill` (`fontaine-sdk/src/core/extensions.rs:900` `namespaced`), e.g.
   `dev-skills:review`. The host's `/` menu (`fontaine-tui/src/commands.rs:866` `match_menu`)
   matches exact, then prefix, then **contains**, so `/rev` finds `dev-skills:review` at the
   host. The device's `suggestions` is prefix-only, so `/rev` finds nothing. The existing tests
   use a bare `review` skill, which is why they pass.
2. **Command list: the skill rows are below the drawer's bottom edge.** The list holds 20
   built-ins before any skill. Together with the pill, facts, mode and agent dropdowns, tiles and
   the wrap toggle, the drawer reaches its 85 % cap on a phone, and the rows past the cap, the
   skills, are clipped. ImGui gives the window a thin scroll bar but no touch drag, so the user
   cannot reach them.

A stale app build on the phone (the third hypothesis in the issue) can't be fixed in code. The two
defects above reproduce on the current code, so the fix does not depend on it.

## Design

### 1. Device completion matches like the host menu

Change `fontaine-android/src/commands.rs` `suggestions` to rank like `match_menu`:
case-insensitive **exact**, then **prefix**, then **contains**, each group in `entries` order.
The activation rules stay unchanged (whole text is `/` + non-blank chars, cursor after the `/`).
Update the `suggestions` doc comment and the `docs/android.md` sentence ("While the field holds
only `/` and a name prefix…"), which become "a name or part of one".

### 2. The drawer scrolls by touch

Give the drawer vertical drag scrolling so every row of an open Commands list (and anything
else past the cap, such as a long queued list) can be reached:

- Add `drawer_scroll: DragScroll` (from `crate::scroll`) to `ui/state.rs` `UiState`.
- The pill stays pinned where the finger touched; only what follows it scrolls. In `drawer_body`,
  after the pill and its `set_cursor_pos` below `rects.pill.bottom()`, everything else (facts
  through the `^` handle) is drawn in a child region opened with the existing
  `Ui::child(name, size, child_flags, window_flags)` wrapper (`ui/imgui.rs`), e.g.
  `ui.child("drawer-scroll", v2(0.0, 0.0), flag::CHILD_AUTO_RESIZE_Y, 0)` preceded by
  `set_next_window_size_constraints` capping its height at the room left between
  `rects.pill.bottom()` and the drawer's cap, so the fitted drawer still shrinks to short
  contents. Rows scroll inside that child and so never pass under the pill.
- Inside that child, after its contents, feed the pointer to `drawer_scroll` while the press
  started inside the child (press/drag/release/step, `hit_edge` at the ends), and apply the
  returned delta to the child with `set_scroll_y`. The transcript's
  `free` / no-active-item gate (`session.rs` `drag_scroll`) is not copied: the drawer owns a press
  that lands inside the drawer window (hover test with `HOVER_CHILD_WINDOWS |
  HOVER_ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM`, as `pressed_outside_current_window` uses), since every
  drawer row is a button. Follow the
  transcript's `drag_scroll` pattern in `ui/session.rs` for the slop. Tap guard: every drawer
  button (via one shared drawer-button wrapper in `overlays.rs`) skips its action when
  `ui.is_mouse_drag_past_threshold(0)`, as `reasoning_toggle` does; a press that stopped a drawer
  fling is swallowed through a drawer-owned flag in `UiState`, not the transcript's `swallow_tap`.
  Covered buttons: `cmd-` rows, Todos/Commands/Leave tiles, the wrap toggle, the `^` handle, the
  pill's `##pill` invisible button, and the dropdown `selectable` rows (mode list, agent list: a
  drag starting on an open dropdown row scrolls the drawer and must not push `Tap::SetMode` /
  `Tap::ViewAgent`).
- The mode/agent combo openers (`combo` in `ui/widgets.rs`) cannot use the post-hoc check, because
  `igBeginCombo` opens the popup inside the call. A list that was closed
  is not opened while `live` is false (a drag past the threshold, or a press that stopped a
  fling): `combo` takes `live` and calls `close_current_popup` on the returned token. A list that
  is already open stays open, so its own scroll bar can be dragged, and the drawer's press
  ownership excludes the popup hierarchy (`NoPopupHierarchy`), so a press on the list is not the
  drawer's. The rows are submitted with `NoAutoClosePopups` and close the list only on a live pick.
- On the frame the drawer opens (the `wanted && !was_open` branch in `drawer`), reset
  `drawer_scroll` and call `ui.set_next_window_scroll(v2(-1.0, 0.0))` before the scrolling
  child's `ui.child`, so it reopens at the top whichever way it was closed.

The layout cap itself (`DRAWER_MAX_SHARE`) is unchanged.

### 3. End-to-end coverage host → wire → device

`fontaine-tui` already depends on `fontaine-android` (dev/test use in `remote/event.rs:1067`).
Add a test in `fontaine-tui/src/remote/event.rs` tests that:

1. builds a host `App` with `device_skills` = `[dev-skills:review "[pr]", ship ""]`;
2. runs `MirrorTracker::diff`, serializes the events to JSON and back as the wire does
   (as `a_device_built_only_from_events_renders_the_host_transcript` does);
3. from the decoded `Status.skills`, checks `fontaine_android::commands::device_entries` lists
   both after the built-ins and `suggestions("/rev", 4, ..)` yields `dev-skills:review` with its
   hint, and `line()` gives `/dev-skills:review `;
4. changes `device_skills` (adds one, removes one) and checks the next `diff` carries exactly one
   `RemoteEvent::Status` whose skills match the new set: the case where skills change after a
   device attached.

## Implementation Steps

1. **Tests first (red):**
   - `commands.rs` tests: a skill `dev-skills:review` is suggested for `/rev`, `/review`,
     `/dev`; ranking puts exact before prefix before contains (`/cost` with `cost`, `costly`,
     `my:cost`), and `nothing_is_offered_off_a_bare_slash_prefix` still holds.
   - `ui/tests.rs`: `a_namespaced_host_skill_is_suggested_by_part_of_its_name` (tap `sug-dev-skills:review`
     inserts `/dev-skills:review `);
     `every_command_row_including_skills_is_reachable_in_the_drawer`: with 15 or more skills
     on the harness display, open the drawer and the Commands tile, first assert the last `cmd-`
     row's top is below the drawer window's bottom edge (clipped before scrolling), drive the
     gesture with the existing `drag(h, view, state, from, to, steps)` helper, let the fling settle
     (idle frames, as the "Past the fling" precedent in `ui/tests.rs` does) and re-read the row
     rect, then assert the row lies inside the drawer's visible rect (not merely the display) and
     a tap on it yields `Tap::InsertCommand`. The visible rect is the scrolling child's rect,
     recorded under `cfg(test)`: it starts at or below `rects.pill.bottom()`, so the pinned
     pill's area never counts as visible. Add a case showing a drag that starts on a command row does not insert
     it.
   - Rename the existing harness test `a_host_skill_is_suggested_by_its_name_prefix` (`ui/tests.rs`)
     to `a_host_skill_is_suggested_by_its_name`, since matching is no longer prefix-only.
   - The fontaine-tui test from Design §3.
2. **Fix `suggestions`** in `fontaine-android/src/commands.rs` (Design §1).
3. **Drawer drag scrolling** in `ui/state.rs`, `ui/overlays.rs` (Design §2).
4. **Docs:** `docs/android.md` — completion matches a name or part of one; edit the existing sentence in
   `docs/android.md` (~line 129–130, drawer reaches up to 85% "with its own scroll beyond that") to
   say the drawer scrolls by dragging when its contents are taller than its cap (no new
   sentence). `CHANGELOG.md` entry under the
   unreleased section.
5. Run, from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo nextest run -p fontaine-android -p fontaine-tui -p fontaine-remote`.

## Files to Modify

- `rust/fontaine-android/src/commands.rs`
- `rust/fontaine-android/src/ui/overlays.rs`
- `rust/fontaine-android/src/ui/state.rs`
- `rust/fontaine-android/src/ui/tests.rs`
- `rust/fontaine-tui/src/remote/event.rs` (tests)
- `docs/android.md`, `CHANGELOG.md`

## Trade-offs

- **Scrolling the drawer vs. a separate scrollable child for the command list**: a child list
  inside the drawer needs its own height budget and its own drag state, and still leaves other
  overflow (queued lines) unreachable. Scrolling the drawer fixes every overflow with one drag
  state.

## Decisions

- Implementation: the drawer's tap guard is one `live` flag (no drag past the threshold, no swallowed fling press) passed to a shared `drawer_button` and the dropdown pick sites, and `combo` takes `live` too: a closed list is not opened while it is false, an already open list stays open (its scroll bar is dragged), the drawer's press ownership excludes the popup hierarchy, and the dropdown rows use `NoAutoClosePopups` and close the list only on a live pick, rather than a per-button check.
- Device completion matches names only, with no aliases (the device lacks them).
- Built-ins first, then skills, as the issue asks (the host sorts its whole `/` menu together by name).
- No special rule for the segment after `:`; the host's exact/prefix/contains rule on the whole name applies.
- AFK: Once the drawer scrolls, the pill stays pinned and only the content below `rects.pill.bottom()` scrolls, in a child region, because that keeps today's documented behaviour of the pill staying where the finger touched.

## Documentation

`docs/android.md` (composer completion paragraph and drawer description), `CHANGELOG.md`.

## Testing Strategy

All unit-level (the Android crate's portable part and the ImGui harness in `ui/tests.rs` run on
every OS), per Design §3 and Implementation step 1. The namespaced-name case and the clipped
drawer are each pinned by a test that fails before the fix.

## Manual Verification

On a phone with a current app build, attach to a host with the `dev-skills` plugin: type `/rev`
and see `/dev-skills:review` above the field; open the drawer → Commands, drag up and tap a skill
row. This isn't automated because it needs a device and the live iroh link. The unit and harness
tests cover the logic and layout.
