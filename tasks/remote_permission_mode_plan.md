# Remote Permission Mode Control Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/803

## Overview

A paired device cannot change the session's permission mode: the person at the phone has to walk
back to the terminal to press Shift+Tab. This plan adds a `SetMode` message to the remote protocol,
applies it on the host through the same code path as the TUI's Shift+Tab (so AFK refusals, the
AFK-exit review, the auto-mode notices and the child-mode ceiling all hold unchanged), publishes the
modes a device may pick in the mirrored status, and gives the Android app a mode control that shows
the current mode and follows changes made on either side. Because the session screen has no room
left for another permanent control, the same change reorganizes that screen to give the transcript
most of the space and move the rest out of the way; of three mocked-up layouts the maintainer
chose the immersive one (option C): a full-screen transcript, a floating status pill whose touch
pulls a full-width drawer down from the top holding the mode and every other control, and a composer shown only while typing. Transcript lines no longer wrap: the transcript scrolls both vertically and horizontally. The `fontaine attach` terminal client gets the same ability on its Shift+Tab.
`/guardian-disable` stays unreachable from devices.

## Current State

- **Shift+Tab on the host.** `TuiAction::CycleMode` (`fontaine-tui/src/keymap.rs:40`) becomes
  `Action::CycleMode`, handled in the idle loop (`ui/mod.rs:1052`, then `review_afk_exits`), the turn
  loops (`ui/turn.rs:547,1098,1484`) and the provider picker (`ui/providers.rs:244`). All call
  `Ui::cycle_mode(runtime, deferred)` (`ui/mod.rs:765`), which picks `statusbar::next_mode`
  (`statusbar.rs:67-80`, the `CYCLE` is manual → acceptEdits → auto → afk; `dontAsk` is off the
  cycle and returns to manual), calls `Ui::change_mode(runtime, to, AfkSource::Cycle)`
  (`ui/mod.rs:740`), skips AFK when it is refused (`AfkRefusal`, `core/gate.rs:78`: guardian off,
  temperature stop, ledger unwritable), then posts the auto-mode notices (`announce_auto`) and the
  AFK-on notice. `change_mode` calls `SessionState::set_mode` (`core/gate.rs:606`), which writes
  the `Afk`/`ModeChange` ledger records, the session event and the log line, and, on entering AFK,
  `App::answer_for_afk` closes the open prompts. A stretch that leaving AFK closes waits in
  `Ui::pending_afk_review` and is reviewed by `review_afk_exits`, which the idle loop also runs on
  every pass through `drain_deferred` (`ui/mod.rs:1712-1721`).
- **Child mode.** Subagents take `min(ceiling, parent now)` on every call
  (`agents/tree.rs::posture`, see `tasks/completed/inherited_mode_tracks_parent_plan.md`), so changing
  the root mode through `set_mode` is all a mode change needs; children follow it and never exceed it.
- **Other mode-setting surfaces.** The Agent SDK compat control (`fontaine/src/claude_compat/control.rs:313`)
  and ACP (`fontaine/src/acp/session.rs:494`) call `set_mode(mode, AfkSource::Sdk)` and refuse AFK.
  `AfkSource` (`core/afk_report.rs:24`) is `Command | Cli | Cycle | Sdk`, serialized in the ledger.
- **Remote protocol.** `ClientMsg` (`fontaine-remote/src/protocol.rs:139`) is `Hello, Prompt,
  ApprovalAnswer, QuestionReply, Interrupt, Slash, AgentMessage, StopAgent, Ping`; `VERSION` is 1
  and grows additively. `server.rs::precheck` (`:401`) bounds field sizes. A message the host
  cannot parse is `Wire::Bad` and **ends the connection** (`server.rs:383-397`), so a new message may
  only be sent to a host that advertises it.
- **Host surface.** `RemoteSurface::dispatch` (`fontaine-tui/src/remote/surface.rs:300-395`) turns
  device messages into `DeviceInput` (`surface.rs:27`) and wakes the loop; `Ui::sync_remote`
  (`ui/remote.rs:443`, run on every draw and every remote wake, wherever the loop is) applies them:
  `apply_stop_agent`/`apply_agent_message` (`ui/remote.rs:805-865`) audit with the device's node and
  answer refusals with `hub().notice_to(node, Warning, ..)`.
- **Mirror.** `Status` (`remote/event.rs:172`) already carries `mode` (`PermissionMode::as_str`),
  `afk`, `afk_stopped` and `guardian_off`. The attach client maps it back with `mode_of`
  (`remote/client_ui.rs:38`) and answers Shift+Tab locally with "the mode is changed at the host"
  (`client_ui.rs:421`).
- **Android app.** `model.rs::Status.mode` is decoded; `App::view` (`app.rs:604`) folds it into
  the text `status_line` ("model · mode · branch · afk"). The session screen
  (`android/ui.rs::session`, `:959-1112`) stacks status line, chips, transcript, then full-width
  rows: dialog, Todos, queued list, Commands, selection bar, agent combo, prompt field,
  Send/Interrupt, Leave session. On a 360×800 dp phone that leaves the transcript about 330 dp, and
  about one line with the keyboard up (see `current-layout.html` below).
- **Recorded decisions this reverses.** `android_agent_switching_parity_plan.md` kept "Permission
  mode changes (Shift+Tab), `/afk`" host-only ("a phone cannot loosen the mode of an unattended
  host"), and `docs/remote.md` ("What stays at the host") says so. The master plan's 2026-11-15
  (#664) line refuses `/guardian-disable`, `/guardian-enable` and `/afk` to devices; only the mode
  part of that is changed here, the `/afk` command stays refused.

## Design

### 1. Wire

- `ClientMsg::SetMode { mode: String }` (`fontaine-remote/src/protocol.rs`). The crate is core-free,
  so the mode is its settings name (`"manual"`, `"acceptEdits"`, `"auto"`, `"afk"`). A pick, not a
  "cycle once": two devices and the terminal can press at the same time, and a pick lands where the
  person meant while a relative step would not. Shift+Tab's cycling is a client-side convenience on
  top (the attach client computes the next mode from the mirrored one).
- `precheck`: refuse an empty `mode` or one longer than a new `MAX_MODE_BYTES = 32` with
  `Reason::Malformed`, before the session sees it.
- `VERSION` stays 1. A device sends `SetMode` only to a host whose status lists `modes` (below); an
  older host never does, so it never receives a message it would drop the connection over.

### 2. Mirror: the modes a device may pick

- `Status.modes: Vec<String>` (`#[serde(default)]`) in `remote/event.rs`: the Shift+Tab `CYCLE` as
  settings names, in cycle order, built from a new `statusbar::cycle_modes() -> &'static
  [PermissionMode]` (the existing private `CYCLE`, made readable). It is the capability flag
  (empty = old host, mode shown read-only) and the list the app renders, so the app holds no copy of
  the cycle and no contract test is needed to keep two lists equal. `Status.mode` continues to carry
  the current mode, which may be `dontAsk` (outside the list) when the host started there.
- Mode name → `PermissionMode` is one function, `remote::mode_named(&str) -> Option<PermissionMode>`
  (the existing `client_ui::mode_of` loop, returning `None` instead of a default), used by the
  attach client (`.unwrap_or(Manual)`, as today) and by the host apply below.

### 3. Host: one path for Shift+Tab and devices

Split `Ui::cycle_mode` so the TUI and a device run the same code:

```text
Ui::switch_mode(runtime, to, source, deferred) -> Result<(), AfkRefusal>
    change_mode(runtime, to, source)?          // set_mode, ledger, answer_for_afk, pending review
    announce_auto if to.rules() == Auto
    AFK-on notice | "AFK mode off; reviewed when this work ends" (deferred)

Ui::cycle_mode(runtime, deferred)              // Shift+Tab, unchanged behavior
    to = next_mode(current)
    switch_mode(to, Cycle) or, on refusal: error line, to = next_mode(to), switch_mode(to, Cycle)

apply_device_mode(from, name)                  // a device's SetMode
    to = mode_named(name) filtered on cycle_modes()   else refuse "not a mode a device can pick"
    switch_mode(to, Remote, deferred = app.running)   on Err(refusal): refuse with refusal text
    on Ok: host transcript notice "mode set to <label> from <device name>"; audit mode_change
```

- `DeviceInput::SetMode { from: Sender, mode: String }`; `dispatch` queues it and wakes the loop
  (`Handled::Silent`, like `StopAgent`). `sync_remote` collects these while it walks
  `take_inputs()` and applies them after the loop releases its borrow of `self.remote` (it needs
  `&mut self` for `switch_mode`), then audits through the surface.
- Applying in `sync_remote` rather than turning the wake into an `Action::CycleMode` means the
  change lands wherever the loop is (idle, a turn, a picker, a dialog loop); none of those loops
  needs a new arm. The one asynchronous part, the AFK-exit review, is already deferred: it waits in
  `pending_afk_review` and the idle loop's `drain_deferred` runs it on its next pass (immediately
  when idle, at the end of the work otherwise), exactly as for Shift+Tab during a turn.
- A refusal never moves the mode: a device asking for AFK while the guardian is off gets
  `AfkRefusal::GuardianOff`'s text as a warning notice and an audit `mode_change_refused` (Deny);
  unlike Shift+Tab it does not skip ahead to the next mode, because the device named a target.
  `dontAsk` and unknown names are refused the same way. Asking for the current mode is a silent no-op
  (`set_mode` reports `changed: false`), audited as nothing.
- Attribution: a new `AfkSource::Remote` ("a paired device's mode control") on the `Afk` ledger
  record and the `afk` session event, so `/afk report` can say a stretch was started or ended from a
  device; the audit record (`remote` tool name, as for every device action) names the node; the host
  transcript notice names the device by its paired label (`surface.device_name`). The notice is
  mirrored, so every attached device sees the change confirmed too.
- Rules that hold because the path is shared: modes off the cycle stay unreachable; AFK's own refusals
  apply; entering AFK answers open prompts as denied or unavailable (the device's own open dialog
  included); leaving AFK queues its review; entering auto shows the suspended allow rules and an
  unavailable guardian; children follow through `posture`. Nothing a device sends reaches
  `set_guardian_off`, and the `/afk`, `/guardian-disable` and `/guardian-enable` refusals in
  `device_allowed` are untouched.

### 4. Attach terminal client

`client_ui.rs`: `Action::CycleMode` sends `ClientMsg::SetMode { mode: next_mode(app.mode) }` when
the mirrored `Status.modes` is non-empty, and keeps today's local "the mode is changed at the host"
line otherwise. Its status bar already shows the mirrored mode, so the change appears when the host's
status arrives.

### 5. Android app: model and state (portable, unit-tested)

- `model.rs`: `Status.modes: Vec<String>` (`#[serde(default)]`).
- `app.rs`:
  - `ModeChoice { name, label, current }` and `App::mode_choices() -> Vec<ModeChoice>` from
    `Status.modes`, with labels from a small name → label table that matches the TUI's
    `statusbar::mode_label` wording ("manual", "⏵⏵ accept edits", "⏵⏵ auto", "⏵⏵⏵ AFK") plus a
    one-line description each; an unknown name shows as itself, so a host that adds a mode still works.
  - `View.mode: Option<ModeView { label, name, settable }>` replacing the mode part of `status_line`
    (model and branch move to the drawer header).
  - `App::set_mode(name) -> Option<Action>`: `Action::Send(ClientMsg::SetMode)` only on the session
    screen, while connected (`reconnecting` is `None`), when `name` is in `Status.modes` and differs
    from `Status.mode`; otherwise `None`.
  - No optimistic update: the control shows `Status.mode` and moves when the host confirms, so a
    refused pick never shows a mode the host is not in.
- `Tap::SetMode(String)` in `android/ui.rs`, dispatched in `android/mod.rs` like `Tap::StopAgent`.

### 6. Android app: session screen layout (option C, immersive)

The maintainer chose option C (`option-c-immersive-drawer.html`). The transcript fills the whole
safe area; nothing is a permanent bar. Over it float:

- **The status pill**, centered at the top: the mode label in its mode color, the viewed agent's
  name, and a badge counting agents with a waiting dialog. **Touching the pill opens the drawer**;
  that is the only way to open it. While reconnecting, the pill reads "reconnecting in 2.1s" in the
  warning color; a host notice (`View.notice`) shows as a short line under the pill.
- **The message button** (bottom right): opens the composer and the keyboard. A dot on it marks a
  draft left in the field.
- **The stop button** (left of the message button), only while the viewed agent runs: `Interrupt`
  on main, `StopAgent` on a subagent. It replaces today's Interrupt and Stop agent buttons.
- **The composer**, only while composing: the existing `field_frame` with a round Send button,
  docked on the keyboard.
- **The drawer** drops down from the pill and spans the **full width** of the safe area, over a
  scrim on the rest of the transcript; it is as tall as its contents, capped at 85% of the safe
  height with its own scroll beyond that. Its top is the pill itself (so the pill stays where the
  finger touched), then host name, model, branch and the status chips on one line; the
  **mode as a 2×2 radio grid** (`mode_choices`, cycle order, current one checked; a tap emits
  `Tap::SetMode` and leaves the drawer open so the radio can be seen moving when the host
  confirms); the agent list (the rows `agent_combo` lists today, with the waiting badge; a tap
  views the agent and closes the drawer); then a row of three tiles: Todos (expands the existing todo list in place),
  Commands (the existing picker; picking one closes the drawer and opens the composer with the line
  in it) and Leave session; Queued, when non-empty, is a list under them. A handle at the bottom
  edge closes it.
- **Dialogs are never hidden**: an approval or question docks as a card at the bottom, above the
  floating buttons, which move up by its height. The block-selection bar (copy) takes the same
  bottom slot while a selection is active.

Behavior:

- **Chrome state** is one enum in a new portable module `fontaine-android/src/chrome.rs`:
  `Chrome { Reading, Composing, Drawer }`, with pure transitions unit-tested on the host:
  pill tap → `Drawer`; pill, handle or scrim tap, or Back, in `Drawer` → `Reading`; message button or
  `Tap::InsertCommand` → `Composing`; Send → `Reading`; Back in `Composing`, or the keyboard
  closing → `Reading` with the draft kept; leaving the session screen → `Reading`.
- **Only the pill opens the drawer**: no swipe gesture, so nothing competes with the system's own
  edge gestures.
- **The system Back key** is handled for the first time: `android/mod.rs` returns
  `InputStatus::Handled` for `Keycode::Back` when the chrome is `Drawer` or `Composing` (and
  closes it), and stays `Unhandled` in `Reading`, so Back still behaves as it does today when nothing
  is open.
- **Nothing is hidden under the overlays**: the transcript child gets top padding of the pill's
  height and bottom padding of the floating buttons' (or the docked dialog's) height, so a
  transcript scrolled to the end shows its last line above the buttons.
- **Geometry** is computed in `layout.rs` (`chrome_rects(safe, scale, keyboard, dock_h) ->
  ChromeRects { pill, message, stop, composer, drawer_max, pad_top, pad_bottom }`, the drawer's rect
  being the full safe width from the safe top, at most 85% of the safe height) and unit-tested, like
  the rest of the layout arithmetic. The overlays are ImGui windows drawn after the transcript
  window, positioned from those rects (no new dependency); the scrim is a full-screen window under
  the drawer that turns a tap into "close". The drawer's height is its measured content height of
  the previous frame (as `footer_px` is today), clamped to `drawer_max`.

The transcript goes from ≈330 dp to ≈736 dp when reading, and from ≈60 dp to ≈380 dp with the
keyboard up.

### 7. Transcript: no wrapping, scrolling on both axes

Transcript lines are drawn as they come, never wrapped at the screen edge; a line wider than the
screen is read by scrolling sideways (maintainer). Today `draw_block` (`android/ui.rs:1199`) draws
every part through `wrapped`/`colored`, which push a wrap position at the window edge, and
`DragScroll` (`scroll.rs`) follows the finger on y only.

- **Drawing.** `draw_block` draws each part with `text` (no wrap position) in its color; a new
  `colored_line` helper does the color push without the wrap. Only explicit newlines in the text
  break a line. The transcript child is opened with `ImGuiWindowFlags_HorizontalScrollbar`, so ImGui
  sizes the content to the widest line and keeps `ScrollX`/`ScrollMaxX`.
- **Panning.** `scroll.rs` gains `Pan`, a portable two-axis scroller made of two `DragScroll`s (x
  and y; the 1-D physics stay as they are) plus an **axis lock** decided once per drag when the
  finger leaves the slop: mostly vertical (|dy| ≥ 2·|dx|) locks to y, mostly horizontal
  (|dx| ≥ 2·|dy|) locks to x, anything between pans both. A fling continues only on the locked
  axes, each stopping at its own edge. So reading down a long transcript never drifts sideways, and a
  sideways swipe across a wide line does not jump vertically. `drag_scroll` feeds `Pan` the pointer's
  x and y and applies both deltas (`igSetScrollX_Float`/`igSetScrollY_Float`). `UiState.transcript_scroll`
  becomes a `Pan`.
- **Edges and bars.** A press on either scroll bar is not a pan: the existing `on_bar` test (right
  bar by x) gains the bottom bar by y. The bottom padding of §6 adds the horizontal bar's height
  so the last line is not under it.
- **Follow mode.** Auto-scroll to the end stays vertical only and leaves `ScrollX` where the user put it.
  Switching the viewed agent resets `ScrollX` to 0 along with the selection it already clears.
- **What does not move sideways.** The pill, floating buttons, drawer, composer and docked dialog
  are separate windows over the transcript and stay put. The block-selection highlight spans the
  content width (`igGetContentRegionMax`), not the visible width, so a selected wide block is
  highlighted to its end; the selection handles stay in the visible region (`content_x` is already
  the visible span). A reasoning toggle row keeps the visible width.
- **Where wrapping stays.** The composer field keeps its own wrapping (`field.rs::wrap_lines`):
  you edit what you can see. The docked approval/question card keeps wrapping too: it is short, and its
  answer buttons must stay on screen.

## Mockups

All in `tasks/remote_permission_mode_mockups/`, 360×800 dp phone, the app's dark ImGui palette:

- `current-layout.html`: today's session screen, as the baseline; the transcript box is marked.
- `option-a-top-bar-overflow.html`: one 48 dp top bar (mode chip with dropdown, agent chip with a
  waiting badge, todos icon, ⋮ overflow for Commands, Queued, model/branch, Leave), one-row composer.
  Mode always visible and one tap away; todos and commands one tap further than today.
- `option-b-bottom-sheet.html`: a 26 dp read-only status strip and a pull-up control sheet with a
  4-way mode segmented control, the agent list and tiles. Most transcript and one place for all
  controls, but every mode or agent switch is two taps and the strip text is small.
- `option-c-immersive-drawer.html` (**chosen**): no bars; a floating status pill whose touch pulls
  a full-width drawer down from the top with mode radios, agents and session links, floating message/stop buttons, and a
  composer that appears only while typing. The most reading space; floating controls cover a strip
  of text (handled by transcript padding) and composing is one tap more.

## Implementation Steps

1. **Protocol** (`fontaine-remote/src/protocol.rs`, `server.rs`): `ClientMsg::SetMode`,
   `MAX_MODE_BYTES`, the `precheck` arm; round-trip and precheck tests.
2. **SDK** (`fontaine-sdk/src/core/afk_report.rs`): `AfkSource::Remote`; fill every exhaustive
   match the compiler points to (report wording).
3. **Host mirror** (`fontaine-tui/src/statusbar.rs`, `remote/event.rs`, `remote/mod.rs`):
   `cycle_modes()`, `Status.modes`, `mode_named` (moved from `client_ui::mode_of`).
4. **Host apply** (`fontaine-tui/src/ui/mod.rs`, `remote/surface.rs`, `ui/remote.rs`):
   extract `switch_mode` from `cycle_mode`; `DeviceInput::SetMode` and its `dispatch` arm;
   `apply_device_mode` in `sync_remote` with audit, host notice and device refusal notice.
5. **Attach client** (`remote/client_ui.rs`): Shift+Tab sends `SetMode` when the host lists modes.
6. **Android model and state** (`fontaine-android/src/model.rs`, `app.rs`): `Status.modes`,
   `ModeChoice`, `mode_choices`, `ModeView`, `set_mode`; `status_line` loses the mode.
7. **Android chrome** (`fontaine-android/src/chrome.rs` new, `lib.rs`, `layout.rs`): the `Chrome`
   state machine and `chrome_rects`, both portable and unit-tested.
8. **Android screen** (`android/ui.rs`, `android/mod.rs`): option C as in Design §6: pill, the
   full-width top drawer with mode radios, agent rows, todos, commands, queued and leave; floating message/stop buttons;
   the composer while composing; the docked dialog and selection bar; transcript padding;
   `Tap::SetMode`, `Tap::OpenDrawer`, `Tap::CloseChrome`, `Tap::Compose` dispatch; `Keycode::Back`
   handling. Remove the status line, chips line and every full-width row under the transcript.
9. **Unwrapped transcript** (`fontaine-android/src/scroll.rs`, `android/ui.rs`): `Pan` with the
   axis lock; `draw_block` without wrap; the horizontal scroll bar flag; `drag_scroll` on both axes;
   bottom-bar press test; `ScrollX` reset on agent switch; full-content-width selection highlight.
10. **Contract test** (`remote/event.rs`): `the_android_mirror_decodes_what_the_host_publishes`
   also checks `modes` decodes, and that the app's label table names every mode `cycle_modes()`
   returns (so a new cycle mode never shows as a raw name by accident).
11. **Docs, changelog, decisions**: see Documentation; the master plan line in Decisions below.

## Files to Modify

- `rust/fontaine-remote/src/{protocol.rs,server.rs}`
- `rust/fontaine-sdk/src/core/afk_report.rs` (and any match on `AfkSource`)
- `rust/fontaine-tui/src/{statusbar.rs,ui/mod.rs,ui/remote.rs}`
- `rust/fontaine-tui/src/remote/{mod.rs,event.rs,surface.rs,client_ui.rs}`
- `rust/fontaine-android/src/{model.rs,app.rs,layout.rs,lib.rs,android/ui.rs,android/mod.rs}`
- `rust/fontaine-android/src/chrome.rs` (new), `scroll.rs`
- `tasks/remote_permission_mode_mockups/` (kept as the visual reference; moved with the plan to `tasks/completed/`)
- `tasks/fontaine_harness_plan.md` (`### TUI` Decisions line)
- `docs/remote.md`, `docs/android.md`, `docs/afk.md`, `CHANGELOG.md`

## Trade-offs

- **Absolute `SetMode` vs a relative `CycleMode` message**: a relative step applied after another
  device's or the terminal's change lands on a mode nobody chose; a pick is idempotent and lets the
  app offer a menu. The attach client still feels like Shift+Tab because it computes the next mode.
- **Apply in `sync_remote` vs return an `Action::CycleMode`-like action from `on_remote_wake`**
  (the `Interrupt` pattern): an action is only acted on by loops that match it, and several modal
  loops would silently drop it; `sync_remote` runs everywhere, and the only async step (the AFK
  review) is already deferred to the idle loop.
- **Host publishes `Status.modes` vs the app hardcodes the cycle**: the list doubles as the
  capability flag an old host lacks (which the connection-dropping parser requires), and keeps the
  cycle defined once.
- **A device may enter AFK**: AFK is on the Shift+Tab cycle and the issue asks for the same rules;
  "I'm leaving, turn AFK on" from the phone is a natural use. AFK still converts every ask to a deny,
  and an attached device is still not human presence.
- **Layout**: A (top bar and overflow) kept the mode always visible and changed the least code; B
  (pull-up sheet) put every control in one place but made each switch two taps. C gives the
  transcript nearly the whole screen, and the pill keeps the mode visible at all times, which was A's
  main advantage. C costs the most new UI code (overlay windows, chrome state, Back handling).

## Decisions

- A paired device may change the permission mode to any mode on the Shift+Tab cycle, AFK included,
  reversing the #746 plan's "mode changes stay host-only": a device can already approve each call
  one by one, which is more authority than choosing a mode whose calls the floor and guardian still
  gate, so the change grants nothing new. `/afk`, `/guardian-disable` and `/guardian-enable` stay
  refused to devices (the #664 line is otherwise unchanged). Master plan line to add at the end of
  `### TUI`: "2026-12-02 (#803): A paired device may set the permission mode (`SetMode`) to any
  Shift+Tab mode, applied through the TUI's Shift+Tab path (`switch_mode`) with `AfkSource::Remote`,
  audited and announced in the host transcript; reverses the #746 host-only line for mode changes,
  since a device that can approve each call gains nothing by choosing a mode; `/afk` and the
  guardian toggles stay refused (#664)."
- A device's refused pick does not skip ahead to the next mode, unlike Shift+Tab: the device named
  a target.
- No optimistic UI on the device: the mode control shows the host's mirrored mode only.
- Layout: option C, chosen by the maintainer (2026-12-02).
- Touching the status pill is the only way to open the drawer, and the drawer drops from the top
  across the full width (maintainer, 2026-12-02).
- The system Back key closes the drawer or composer first and otherwise behaves as today.
- Transcript lines never wrap; the transcript scrolls on both axes with a per-drag axis lock
  (maintainer, 2026-12-02). The composer field and the docked dialog card keep wrapping.

## Documentation

- `docs/remote.md`: "What a device sees and can do" gains the mode control (any Shift+Tab mode,
  same refusals, announced at the host, audited); "What stays at the host" loses "Permission mode
  changes" and keeps `/afk`; "AFK" says a device may turn AFK on or off but is still not presence.
- `docs/android.md`: the new session screen: full-screen transcript, the status pill (touch it to pull
  the drawer down from the top), the drawer's mode, agents, todos, commands and leave, the message and stop buttons,
  Back closing the drawer or composer, and the transcript's unwrapped lines with sideways
  scrolling. The status line and the full-width buttons are gone.
- `docs/afk.md`: the table of ways in and out (lines 24-36) gains a row: a paired device's mode control enters or leaves AFK like Shift+Tab.
- `CHANGELOG.md`: user-visible entry for the mode control and the new layout.

## Testing Strategy

All unit or in-crate integration tests; nothing here needs a live service.

- `protocol.rs`: `SetMode` round-trips as `{"type":"set_mode","mode":"auto"}`; an old-shape `Status`
  without `modes` still parses.
- `server.rs`: an empty or over-long `mode` is refused `Malformed` before the session sees it.
- `surface.rs`: `SetMode` becomes `DeviceInput::SetMode` with the sender, wakes the loop, and a
  closed surface refuses it.
- `ui/tests.rs` (the `Ui` test seam that `pending_afk_review` tests already use):
  - Shift+Tab behavior is unchanged after the split: the existing `tests/afk.rs` and `tests/tui.rs`
    BackTab tests stay green, plus a unit test that a refused AFK on Shift+Tab still skips to manual.
  - A device `SetMode("auto")` from manual sets the mode, posts the host notice naming the device,
    audits `mode_change`, and shows the suspended allow rules as Shift+Tab does.
  - A device `SetMode("afk")` while the guardian is off is refused with the `GuardianOff` text to
    that device, audited `mode_change_refused`, and the mode is unchanged (security: a refusal must
    never move the mode).
  - `"dontAsk"` and `"bogus"` are refused; the current mode is a no-op with no notice.
  - Entering AFK from a device answers the open approval dialog as denied; leaving AFK from a device
    while idle queues the stretch and the next idle pass reviews it; while `app.running` it prints
    the deferred notice.
  - A child agent's posture after a device sets the root from auto to manual is manual
    (the invariant "child never looser than parent", reached through the device path).
- `event.rs`: `Status::of` lists the cycle modes; the extended contract test (step 8).
- `client_ui.rs`: Shift+Tab sends `SetMode` with the next mode when the host lists modes, and the
  local line otherwise (old host).
- `fontaine-android` (`app.rs`): `mode_choices` marks the current mode and keeps cycle order;
  `set_mode` sends only for a listed, different mode on a connected session screen and never on an
  old host (empty `modes`); `view().mode` is not settable when `modes` is empty; the mode follows a
  `Status` event from the host.
- `chrome.rs`: every transition listed in Design §6 (pill → drawer; pill, handle, scrim or Back → reading; message
  button and inserted command → composing, Send → reading, keyboard closing keeps the draft, leaving
  the session resets), and that Back is reported as handled only outside `Reading`.
- `scroll.rs` (`Pan`): a vertical drag locks to y and returns no x delta even with sideways
  jitter; a horizontal drag locks to x; a diagonal drag pans both; the lock is held for the whole
  drag and its fling; a fling on one axis stops at that axis's edge without stopping the other;
  a press after a fling resets the lock. The existing `DragScroll` tests stay as they are.
- `layout.rs`: `chrome_rects` keeps the pill, buttons and composer inside the safe rect with the
  keyboard up and down, moves the buttons above a docked dialog, gives the drawer the full safe width
  from the safe top and caps its height at 85%, and gives the transcript padding that equals the overlays' heights.
- `fontaine-sdk`: `AfkSource::Remote` serializes as `"remote"` and an `Afk` ledger record with it
  reads back.

## Manual Verification

Needs a phone and the ImGui renderer, which no unit test reaches; layout breakage is obvious on
first use.

1. `cargo run -p fontaine -- --remote`, pair the APK built with
   `rust/fontaine-android/build-apk.sh`. Expected: the mode control shows `manual`.
2. Press Shift+Tab twice in the terminal. Expected: the app shows `auto` within a second.
3. Pick `accept edits` in the app. Expected: the terminal status bar shows accept edits and the
   transcript reads "mode set to accept edits from <phone name>".
4. Pick `AFK`, then `manual` in the app. Expected: AFK on/off notices on both sides and the AFK
   review runs at the host.
5. Read with nothing open: only the pill and the buttons float over the transcript, and the last line
   scrolled to the end sits above the buttons. Touch the pill: the drawer drops from the top across the
   full width; touch the pill again, tap the dimmed transcript or press Back: it closes. Tap the message button: the composer opens on the keyboard; Back closes it
   and keeps the draft. With an approval pending, the card docks at the bottom with the buttons
   above it. Open a transcript with a long shell line: it runs off the right edge unwrapped; a
   sideways swipe reveals it without moving vertically, a vertical swipe scrolls without drifting
   sideways, and the horizontal scroll bar sits above the floating buttons.

## Open Questions

- None.
