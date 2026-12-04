# Android Drawer Dropdowns Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/842

## Overview

The Android app's drawer (the top menu pulled down from the status pill) draws every permission mode
as its own radio button and every session agent as its own full-width button. With four modes and a
few subagents that is most of the drawer. Replace both with a single dropdown each: one combo for
the mode, one combo for the agent on screen. What a pick does is unchanged: picking a mode asks the
host and leaves the drawer open, and picking an agent views it and closes the drawer.

## Current State

- `rust/fontaine-android/src/ui.rs::drawer_body` (~:2550) draws, in order: the pill, the facts
  caption, the chips, `agent_header`, `mode_grid(view, taps)`, `agent_rows(&view.agents, taps)`,
  `session_tiles`, the queued list and the handle.
- `mode_grid` (~:2599): the caption "mode"; with `view.mode_choices` empty (an older host) the
  current mode as colored text plus "this host changes the mode at its own terminal"; otherwise
  one `styled_button` per `ModeChoice`, two per row, labelled `(o)`/`( )` plus `plain(label)`, id
  `##mode-{name}`, wrapped in `igBeginDisabled(!mode.settable)`; a tap on a non-current choice
  pushes `Tap::SetMode(name)`.
- `agent_rows` (~:2109): returns when `view.agents` is empty (only main: `layout::agents_bar_visible`);
  otherwise the caption "agents" and one `styled_button` per `AgentChip`, labelled
  `layout::agent_combo_preview(name, status, waiting)` with id `##agent-{i}`, ACCENT when selected;
  a tap pushes `Tap::ViewAgent(id)`, which `chrome::dismiss_drawer` turns into `Reading`.
- Before #820 the agents were a footer combo (`agent_combo`, commit 2b800025, plan
  `tasks/completed/android_agent_combo_plan.md`): `igBeginCombo("##agent-combo", preview)` with one
  `igSelectable_Bool` per chip, the preview `! `-marked when another agent waits. #820 moved the
  agents into the drawer as rows; `layout::agent_combo_preview` survived and its tests still cover
  the labels.
- The drawer is a `igBeginPopupModal`; `pressed_outside_current_window` closes it on a press outside
  the window, testing `igIsWindowHovered(ChildWindows | AllowWhenBlockedByActiveItem)`.
- Host-side ImGui tests (`ui.rs` `mod tests`, `Harness`) tap controls by the ids
  `record_item_rect` records: `agent-3`, `agent-0`, `mode-auto` today.
- `docs/android.md` :125-138 describes "the mode as a 2x2 grid of radios" and "the agent list".

## Design

Presentation only: no wire, `App` or `View` change. `ModeChoice`, `ModeView`, `AgentChip`,
`Tap::SetMode`, `Tap::ViewAgent` and the chrome transitions are reused as they are.

### Mode dropdown (`mode_combo`, replaces `mode_grid`)

- Caption "mode", then a full-width `igBeginCombo("##mode-combo", preview, 0)` with
  `igSetNextItemWidth(avail_width())`. The preview is `plain(mode.label)`, drawn in
  `mode_color(mode.name)` (push `ImGuiCol_Text` around `igBeginCombo` only, so the list items keep
  the default text color and are colored one by one below).
- Popup: one `igSelectable_Bool` per `view.mode_choices`, in cycle order, label
  `plain(choice.label)` with id `##mode-{name}`, `selected = choice.current`, text in
  `mode_color(choice.name)`. Picking a non-current choice pushes `Tap::SetMode(name)`; picking the
  current one is a no-op. ImGui closes the combo; the drawer stays open (no chrome change), so the
  preview is seen to move when the host confirms.
- `igBeginDisabled(!mode.settable)` wraps the combo, as it wraps the grid today, so it cannot be
  opened while reconnecting.
- Older host (`mode_choices` empty): unchanged read-only text and caption.

### Agent dropdown (`agent_combo`, replaces `agent_rows`)

- Hidden while `view.agents` is empty, as today. Caption "agents", then a full-width
  `igBeginCombo("##agent-combo", preview, 0)`.
- Preview: the selected chip's `agent_combo_preview(name, status, waiting_elsewhere)` where
  `waiting_elsewhere` is any *other* chip waiting, so a dialog waiting on a different agent stays
  visible while the combo is closed. When no chip is selected (the viewed agent left the list), the
  preview is `view.header`'s name, falling back to "main" (the pill uses the same source), marked if
  any chip waits. This restores the pre-#820 combo's logic; the preview computation lives in a
  portable `app::agent_combo_label(chips: &[AgentChip<'_>], fallback: &str) -> String`, built on
  `layout::agent_combo_preview`. It sits in `app.rs` next to `AgentChip` because `app` already imports
  `layout`, not the reverse.
- Popup: one `igSelectable_Bool` per chip, label `agent_combo_preview(name, status, waiting)` with
  id `##agent-{i}`, `selected = chip.selected`. Picking a non-selected chip pushes
  `Tap::ViewAgent(id)` (which closes the drawer, as an agent-row tap does today); picking the
  selected one is a no-op.

### Shared details

- Combo and selectable rects are recorded with `record_item_rect` under `cfg(test)` (the combo under
  `mode-combo`/`agent-combo`, each item under its `##` id), so the harness can tap them. The combo
  rect is recorded only when `igBeginCombo` returns false: when it returns true the popup's Begin
  overwrites the last-item data, so it would record the popup's title rect. Tests tap a combo only
  while it is closed.
- Touch: the combo opens on a tap (press and release on it); an item fires on its own fresh tap's
  release, so the tap that opened the combo cannot also pick an item.
- The combo list is a popup window above the drawer modal. `igIsWindowHovered(ChildWindows)`
  includes the popup hierarchy by default (only `NoPopupHierarchy` excludes it), so a press on a
  combo item is not "outside" the drawer and does not close it. A test pins this (below), since
  breaking it would close the drawer on every mode pick.
- Height: the list opens below the combo and ImGui flips or clamps it to the display; the default
  `ImGuiComboFlags_HeightRegular` (about 8 items) covers four modes and a typical agent count, and
  scrolls beyond that.

## Implementation Steps

1. `rust/fontaine-android/src/ui.rs`:
   - Replace `mode_grid` with `mode_combo` and `agent_rows` with `agent_combo` as above; update the
     two calls in `drawer_body` and their doc comments. `agent_combo` takes `view` (it needs
     `view.header` for the fallback preview).
   - A small helper `selectable(label, selected) -> bool` that calls `igSelectable_Bool` and records
     the item rect under `cfg(test)`, shared by both combos; `combo(id, preview, color) -> bool`
     likewise for `igBeginCombo` with the full width, the optional preview color and the rect record
     (only when `igBeginCombo` returns false).
2. `ui.rs` tests: rewrite the three drawer tests that tap `agent-3`, `agent-0` and `mode-auto` to tap
   the combo first, then the item (new tests listed under Testing Strategy).
3. `rust/fontaine-android/src/app.rs`: add `agent_combo_label` (above) with its unit tests; reword
   the doc comment on the agent status sort ("Where a status sorts in the agents bar" → "in the agent
   dropdown").
   `rust/fontaine-android/src/layout.rs`: reword the `agents_bar_visible` doc comment ("the agents
   bar" → "the agent dropdown"); the `agent_combo_preview` doc already says "combo box".
   `rust/fontaine-android/src/chrome.rs`: reword the `dismiss_drawer` doc ("an agent row" → "an agent
   picked from the dropdown").
4. `docs/android.md`: the drawer paragraph lists "the **mode** dropdown" and "the **agent**
   dropdown"; the mode and agent-list bullets describe a dropdown whose closed box shows the current
   mode (in its color) or the agent on screen (with `!` when another agent waits), and whose list
   is picked from.
5. `CHANGELOG.md`: in the `[Unreleased]` → `### Added` #803 entry, change "as radios" to "as a
   dropdown". No separate entry: the radios and the drawer's agent rows (#820) are unreleased, and
   the released app already had an agent dropdown.

## Files to Modify

- `rust/fontaine-android/src/ui.rs`
- `rust/fontaine-android/src/app.rs` (`agent_combo_label`, doc comment)
- `rust/fontaine-android/src/layout.rs` (doc comment)
- `rust/fontaine-android/src/chrome.rs` (doc comment)
- `docs/android.md`, `CHANGELOG.md`

## Trade-offs

- **ImGui combo vs. a custom inline expanding list**: an inline list pushes the rest of the drawer
  down while open; the combo floats over it, is the standard widget, and was used for agents before
  #820, so it is known to work on the device.

## Decisions

- AFK: no HTML mockup; the change swaps two lists for stock ImGui combos in the same drawer slots.

## Documentation

- `docs/android.md`: the drawer's mode and agent controls become dropdowns.
- `CHANGELOG.md`: the #803 entry says "as a dropdown".

## Testing Strategy

Host-side ImGui harness tests in `ui.rs` (the same `Harness` the drawer tests use; no device needed):

- `a_mode_pick_from_the_dropdown_asks_for_that_mode_and_keeps_the_drawer_open`: open the drawer,
  tap `mode-combo` (no tap emitted, drawer stays open), tap `mode-auto` → `[Tap::SetMode("auto")]`,
  chrome still `Drawer`. Pins the popup-hierarchy hover rule: a press on the combo list must not
  read as outside the drawer.
- `picking_the_current_mode_sends_nothing`: tap `mode-combo`, tap `mode-manual` → no taps.
- `the_mode_dropdown_cannot_open_while_reconnecting`: send `ClientEvent::Reconnecting` to a paired
  app that has modes; a tap on `mode-combo` leaves `mode-auto` undrawn.
- `an_older_host_shows_the_mode_read_only`: empty `modes` → no `mode-combo` drawn.
- `an_agent_pick_from_the_dropdown_views_it_and_closes_the_drawer`: tap `agent-combo`, tap
  `agent-3` → `[Tap::ViewAgent(Some("a1"))]`, chrome `Reading`.
- `picking_main_from_the_agent_dropdown_views_main`: after viewing `a1`, tap `agent-combo`, tap
  `agent-0` → `[Tap::ViewAgent(None)]`.
- `only_one_control_per_list_is_drawn_while_closed`: with the drawer open and both combos closed,
  no `mode-{name}` id for any listed choice (only `mode-combo`) and no `agent-{i}` id is drawn (the
  issue's point: one control each).
- `no_agent_dropdown_with_only_main`: `paired()` draws no `agent-combo`.
- Existing `layout::agent_combo_preview` tests cover the label text and stay unchanged.
- `app.rs` unit tests for `agent_combo_label`: another agent waits → `!`; only the selected
  agent waits → no `!`; no chip selected → the fallback name, marked if any chip waits.

Gates from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test -p fontaine-android`, and `cargo clippy -p fontaine-android --target
aarch64-linux-android -- -D warnings` when that target is installed (the Android layer is
cfg-gated).

## Manual Verification

Needs a phone and the device's touch input (not automated: the harness feeds mouse events, not
the Android touch path).

1. Build with `rust/fontaine-android/build-apk.sh`, pair with `cargo run -p fontaine -- --remote`
   running a session with two subagents. Open the drawer. Expected: one mode dropdown showing the
   current mode in its color and one agent dropdown; no radio grid, no agent rows.
2. Open the mode dropdown and pick **auto**. Expected: the list closes, the drawer stays open, and
   the dropdown and the terminal both show auto.
3. Open the agent dropdown and pick a subagent. Expected: the drawer closes and its transcript shows.

## Open Questions

- None.
