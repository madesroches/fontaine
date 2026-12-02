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
most of the space and move the rest out of the way; the maintainer chose layout option C: a full-screen transcript, a floating status pill whose touch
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
  (`ui/remote.rs:446`, run on every draw and every remote wake, wherever the loop is) applies them:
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
- **Recorded decisions this reverses.** The host-only mode change in `android_agent_switching_parity_plan.md` (#746) and `docs/remote.md`; see Decisions.

## Design

### 1. Wire

- `ClientMsg::SetMode { message_id: String, mode: String }` (`fontaine-remote/src/protocol.rs`); the id is
  what the ledger's `RemoteSender` records, as for `AgentMessage` and `Slash`. The crate is core-free,
  so the mode is its settings name (`"manual"`, `"acceptEdits"`, `"auto"`, `"afk"`).
- `precheck`: refuse an empty `mode` or one longer than the existing `MAX_MESSAGE_ID_BYTES`, and an
  empty or over-long `message_id` as the other id-carrying arms do, with
  `Reason::Malformed`, before the session sees it.
- `VERSION` stays 1. A device sends `SetMode` only to a host whose status lists `modes` (below); an
  older host never does, so it never receives a message it would drop the connection over.

### 2. Mirror: the modes a device may pick

- `Status.modes: Vec<String>` (`#[serde(default)]`) in `remote/event.rs`: the Shift+Tab `CYCLE` as
  settings names, in cycle order, built from a new `statusbar::cycle_modes() -> &'static
  [PermissionMode]` (the existing private `CYCLE`, made readable). It is the capability flag
  (empty = old host, mode shown read-only) and the list the app renders, so the app holds only labels,
  and step 10 checks they cover the cycle. `Status.mode` continues to carry
  the current mode, which may be `dontAsk` (outside the list) when the host started there.
- Mode name → `PermissionMode` is one function, `remote::mode_named(&str) -> Option<PermissionMode>`
  (the existing `client_ui::mode_of` loop, returning `None` instead of a default), used by the
  attach client (`.unwrap_or(Manual)`, as today) and by the host apply below.

### 3. Host: one path for Shift+Tab and devices

Split `Ui::cycle_mode` so the TUI and a device run the same code:

```text
Ui::switch_mode(runtime, to, source, remote, deferred) -> Result<bool, AfkRefusal>   // Ok(changed)
    changed = change_mode(runtime, to, source)?   // set_mode, ledger, answer_for_afk, pending review; returns ModeChanged.changed
    if !changed: return Ok(false)                 // no notices
    announce_auto if to.rules() == Auto
    AFK-on notice | "AFK mode off; reviewed when this work ends" (deferred)
    Ok(true)

Ui::cycle_mode(runtime, deferred)              // Shift+Tab, unchanged behavior
    to = next_mode(current)
    switch_mode(to, Cycle) or, on refusal: error line, to = next_mode(to), switch_mode(to, Cycle)

apply_device_mode(by, name)                  // a device's SetMode
    to = mode_named(name) filtered on cycle_modes()   else refuse "not a mode a device can pick"
    switch_mode(to, Cycle + remote sender, deferred = app.running)   on Err(refusal): refuse with refusal text
    on Ok(true): host transcript notice "mode set to <label> from <device name>"; audit mode_change
    on Ok(false): nothing (the device asked for the current mode)
```

- `DeviceInput::SetMode { by: RemoteSender, mode: String }`, built in `dispatch` with
  `sender(&message_id)`; it queues it and wakes the loop (`Handled::Silent`). The surface audit and
  notice name the device from `by.node`. `sync_remote` collects these while it walks
  `take_inputs()` and applies them after the loop releases its borrow of `self.remote` (it needs
  `&mut self` for `switch_mode`), then audits through the surface.
- `review_afk_exits` takes `activity().turn_scope()` itself when the pending review is non-empty
  (as the turn-end drain does), so the guardian's `assess_afk` never runs while activity reads idle,
  whether reached from the idle loop's `drain_deferred`, the provider picker (`ui/providers.rs:244`)
  or Shift+Tab; the explicit scope around it at `ui/mod.rs:1055` is removed as redundant.
- `sync_remote` also runs inside draw during `serve_modal` (`ui/turn.rs:1043-1100`) and the provider
  sign-in loop (`ui/providers.rs:244-246`), where `app.running` is false but the idle loop is not
  running: both run `review_afk_exits` after a remote wake when `pending_afk_review` is non-empty, as
  they already do after Shift+Tab.
- A refusal never moves the mode: a device asking for AFK while the guardian is off gets
  `AfkRefusal::GuardianOff`'s text as a warning notice and an audit `mode_change_refused` (Deny);
  unlike Shift+Tab it does not skip ahead to the next mode.
  For `AfkRefusal::Stopped` the device notice adds "at the host", since its Display says "run /afk
  review first", which a device cannot do.
  `dontAsk` and unknown names are refused the same way. Asking for the current mode is a silent no-op
  (`change_mode` returns `ModeChanged.changed`, which `switch_mode` passes on and gates every notice and the audit on).
- Attribution: an optional `remote: Option<RemoteSender>` (serde default, skipped when none, as
  `Record::GuardianOff` carries) on the `Record::Afk` ledger record (`core/ledger.rs`).
  `SessionState::set_mode` and `switch_mode` (`core/gate.rs`), which write that record, take an
  optional sender; every existing caller, production and tests, passes none (production: `fontaine-sdk/src/run.rs:1262`, `core/agent/setup.rs:583`, `core/permissions.rs:2278` and `:2562`, the internal `switch_mode` call at `gate.rs:855`, the compat control and ACP). `afk_report::Stretch`
  carries the sender, so `/afk report` can say a stretch was started from a device (`build_one` takes it from the start record; the off record still stores its own `remote` in the ledger). `AfkSource` gains no variant:
  an older build fails to read an unknown ledger value (`ledger.rs:128-129`, `Ledger::open` fails on
  an unparseable line), so the device's change is recorded as `Cycle` plus the sender; the audit record (`remote` tool name, as for every device action) names the node; the host
  transcript notice names the device by its paired label (`surface.device_name`). The notice is
  mirrored, so every attached device sees the change confirmed too.
- Nothing a device sends reaches `set_guardian_off`, and the `/afk`, `/guardian-disable` and `/guardian-enable` refusals in
  `device_allowed` are untouched.

### 4. Attach terminal client

`client_ui.rs`: `apply_status` writes only into `App`, so `RemoteClientUi` keeps the `Status.modes`
list, set on each status, with the status's `guardian_off` and `afk_stopped`. `Action::CycleMode` sends `ClientMsg::SetMode` with the entry after the
mirrored mode in that list (the first entry when the mirrored mode is not listed, as `statusbar::next_mode` does) when it is non-empty, skipping `afk`
(wrapping to the first entry) when the last status shows `guardian_off || afk_stopped`, as the host's `cycle_mode` skips a refusal; it keeps today's local "the mode is changed at the
host" line when it is empty. Its status bar already shows the mirrored mode, so the change appears when the host's
status arrives.

### 5. Android app: model and state (portable, unit-tested)

- `model.rs`: `Status.modes: Vec<String>` (`#[serde(default)]`).
- `app.rs`:
  - `ModeChoice { name, label, current }` and `App::mode_choices() -> Vec<ModeChoice>` from
    `Status.modes`, with labels from a small `pub` name → label table ("manual", "⏵⏵ accept edits", "⏵⏵ auto",
    "⏵⏵⏵ AFK", derived from `statusbar::mode_label`'s "⏵⏵ accept edits on" etc., not equal to it);
    step 10 reads the table to check coverage; an unknown name shows as itself, so a host that adds a mode still works.
  - `View.mode: Option<ModeView { label, name, settable }>` (`settable` = `!modes.is_empty() && reconnecting.is_none()`, like `DialogView.answerable`) replacing `View.status_line`, which is deleted (its only outside reader, `android/ui.rs:960-962`, goes in Step 8; AFK shows in the mode label)
    (model and branch move to the drawer header, so `View` gains `host`, `model` and `branch`: model and
    branch are today only inside the joined `status_line`, `app.rs:604-616`; the host is kept in `App`,
    set at pairing and cleared in `reset_session`).
  - `App::set_mode(name) -> Option<Action>`: `Action::Send(ClientMsg::SetMode)` only on the session
    screen, while connected (`reconnecting` is `None`), when `name` is in `Status.modes` and differs
    from `Status.mode`; otherwise `None`. It mints the `message_id` with `App::message_id`, as for prompts.
  - No optimistic update: the control shows `Status.mode` and moves when the host confirms.
- `Tap::SetMode(String)` in `android/ui.rs`, dispatched in `android/mod.rs` like `Tap::StopAgent`.

### 6. Android app: session screen layout (option C, immersive)

Option C (`option-c-immersive-drawer.html`). The transcript fills the whole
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
  pill tap → `Drawer` (from `Composing` too: the app calls `ime_bridge::hide` and keeps the draft,
  and the keyboard's visible→hidden edge moves only `Composing`, so the drawer stays open; closing it
  lands in `Reading` with the dot on the message button); pill, handle or scrim tap, or Back, or an agent-row tap (`Tap::ViewAgent`), in `Drawer` → `Reading`; message button or
  `Tap::InsertCommand` → `Composing`; Send → `Reading`; Back in `Composing`, or the keyboard
  closing → `Reading` with the draft kept (the keyboard closing is a visible→hidden edge of an IME
  visibility flag, see Geometry); leaving the session screen → `Reading`. The `Chrome` value lives on `UiState` (`android/ui.rs`), the per-screen state that outlives a frame.
- **The system Back key** is handled for the first time: `android/mod.rs` returns
  `InputStatus::Handled` for `Keycode::Back` when the chrome is `Drawer` or `Composing` (and
  closes it), and stays `Unhandled` in `Reading`, so Back still behaves as it does today when nothing
  is open.
- **Nothing is hidden under the overlays**: the transcript child starts with an `igDummy` of the
  pill's height (WindowPadding is symmetric, so uneven padding is a dummy item) and ends at the top
  of the floating buttons (or the docked dialog), so a transcript scrolled to the end shows its last
  line, and ImGui's horizontal bar at the child's bottom edge, above them. Any dummy after the
  content must be submitted before `igSetScrollHereY(1.0)` (`ui.rs:1053-1061`).
- **Geometry** is computed in `layout.rs` (`chrome_rects(safe, scale, keyboard, dock_h) ->
  ChromeRects { pill, message, stop, composer, drawer_max, transcript_bottom, pad_top }`, the drawer's rect
  being the full safe width from the safe top, at most 85% of the safe height) and unit-tested, like
  the rest of the layout arithmetic. The overlays are ImGui windows drawn after the transcript
  window, positioned from those rects (no new dependency); the scrim is a full-screen window under
  the drawer that turns a tap into "close". IME visibility is carried separately from the insets: `jni_bridge::system_insets` ORs system bars,
  cutout and IME into one mask and `WindowInsets` holds one merged bottom inset, so `RawInsets` (`android/jni_bridge.rs:241`) and
  `WindowInsets` gain `ime_visible` (`Type.ime()` visibility on API 30+; on API 26-29, where `system_insets` takes the legacy path, the keyboard is visible when the content-rect bottom sits above the window's bottom bar inset), `Frame` (`android/ui.rs:189`) gains `keyboard`
  (visible, height), and `Chrome` moves `Composing` → `Reading` on a visible→hidden edge. A dialog that
  docks while composing stacks on the composer: the composer stays on the keyboard, the card sits
  directly above it, and the transcript ends at the card's top (never above `pad_top`; the card
  is never clipped for the transcript's sake). The drawer's height is its measured content height of
  the previous frame (as `footer_px` is today), clamped to `drawer_max`.

The transcript goes from ≈330 dp to ≈736 dp when reading, and from ≈60 dp to ≈380 dp with the
keyboard up.

### 7. Transcript: no wrapping, scrolling on both axes

Transcript lines are drawn as they come, never wrapped at the screen edge; a line wider than the
screen is read by scrolling sideways. Today `draw_block` (`android/ui.rs:1199`) draws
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
- **Edges and bars.** A press on either scroll bar is not a pan: the existing `on_bar` local in `drag_scroll` (`android/ui.rs:1142`; right
  bar by x) gains the bottom bar by y, gated on `igGetScrollMaxX` so it applies only when the bar is drawn. The transcript child ends above the floating buttons (§6), so the
  horizontal bar, drawn at the child's bottom edge, is not under them.
- **Follow mode.** Auto-scroll to the end stays vertical only and leaves `ScrollX` where the user put it.
  Switching the viewed agent resets `ScrollX` to 0 along with the selection it already clears; the selection is cleared before `igBeginChild` (`ui.rs:999-1002`), so the ScrollX reset runs inside the transcript child (or uses `igSetNextWindowScroll`).
- **What does not move sideways.** The pill, floating buttons, drawer, composer and docked dialog
  are separate windows over the transcript and stay put. ImGui shifts the cursor start by
  -ScrollX, so `content_x` (`ui.rs:1020-1021`) would move with the scroll: the selection handles
  (`handle_centers`) and `handle_press`'s hit test use the visible span computed unscrolled
  (`igGetCursorScreenPos().x + igGetScrollX()`). A selected block is highlighted to
  `max(left + igGetScrollX() + avail_width(), largest igGetItemRectMax().x over its parts)`, so a wide block is
  highlighted to its end (`igGetContentRegionMax` is compiled out of the bindings and returns the
  visible width anyway). `handle_press`'s right-bar test (`ui.rs:1325`) also takes the bottom bar,
  `edge_scroll`'s bottom trigger zone (`ui.rs:1424-1426`) ends above the horizontal bar, and
  `reasoning_toggle` is positioned from the unscrolled visible span.
- **Where wrapping stays.** The composer field keeps its own wrapping (`field.rs::wrap_lines`):
  you edit what you can see. The docked approval/question card keeps wrapping too: it is short, and its
  answer buttons must stay on screen.

## Mockups

All in `tasks/remote_permission_mode_mockups/`, 360×800 dp phone, the app's dark ImGui palette:

- `current-layout.html`: today's session screen, as the baseline; the transcript box is marked.
- `option-a-top-bar-overflow.html` (rejected)
- `option-b-bottom-sheet.html` (rejected)
- `option-c-immersive-drawer.html` (**chosen**): no bars; a floating status pill whose touch pulls
  a full-width drawer down from the top with mode radios, agents and session links, floating message/stop buttons, and a
  composer that appears only while typing.

## Implementation Steps

1. **Protocol** (`fontaine-remote/src/protocol.rs`, `server.rs`): `ClientMsg::SetMode { message_id, mode }`,
   the `precheck` arm (bounds `mode` by `MAX_MESSAGE_ID_BYTES` and refuses an empty or over-long `message_id`); round-trip and precheck tests.
2. **SDK** (`fontaine-sdk/src/core/{ledger.rs,gate.rs,afk_report.rs}`): an optional `remote` sender on
   `Record::Afk` (`ledger.rs`); `set_mode`/`switch_mode` take an optional sender and write it
   (`gate.rs`; every existing caller, production and tests, passes none, including ~25 sites in `fontaine-sdk/tests/*.rs` and `fontaine-tui/src/ui/tests.rs:1316`); `afk_report::Stretch` carries it and the
   every exhaustive `Record::Afk` pattern and literal (`afk_report.rs` :264/:534/:580 and its tests, `gate.rs` :635/:643, the `Stretch` literal in the `fontaine-sdk/src/events.rs` test (~:902), `fontaine-sdk/tests/afk.rs` and `tests/ledger.rs`) gains the field or `..`; `AfkSource` unchanged.
3. **Host mirror** (`fontaine-tui/src/statusbar.rs`, `remote/event.rs`, `remote/mod.rs`):
   `cycle_modes()`, `Status.modes`, `mode_named` (moved from `client_ui::mode_of`).
4. **Host apply** (`fontaine-tui/src/ui/mod.rs`, `remote/surface.rs`, `ui/remote.rs`):
   extract `switch_mode` from `cycle_mode`; `Ui::change_mode`/`switch_mode` take the optional sender and forward it to `set_mode`; `DeviceInput::SetMode` and its `dispatch` arm;
   `apply_device_mode` in `sync_remote` with audit, host notice and device refusal notice.
   `fontaine-tui/src/reports.rs`: `afk_outcome_words` (which maps `AfkSource::Cycle` to "Shift+Tab")
   names the device when the stretch carries a sender.
5. **Attach client** (`remote/client_ui.rs`): Shift+Tab sends `SetMode` with a `message_id` from `RemoteClientUi::message_id` (next mode from the `modes` list kept on `RemoteClientUi`) when the host lists modes.
6. **Android model and state** (`fontaine-android/src/model.rs`, `app.rs`): `Status.modes`,
   `ModeChoice`, `mode_choices`, `ModeView`, `set_mode`; `View.status_line` is deleted (model, branch and mode move to `View.model`/`branch`/`mode`).
7. **Android chrome** (`fontaine-android/src/chrome.rs` new, `lib.rs`, `layout.rs`): the `Chrome`
   state machine and `chrome_rects`, both portable and unit-tested; `RawInsets`/`WindowInsets` carry `ime_visible`
   (`layout.rs`, `android/jni_bridge.rs`), from `Type.ime()` on API 30+ and from the legacy content-rect data on 26-29.
8. **Android screen** (`android/ui.rs`, `android/mod.rs`): option C as in Design §6: pill, the
   full-width top drawer with mode radios, agent rows, todos, commands, queued and leave; floating message/stop buttons;
   the composer while composing; the docked dialog and selection bar; transcript top dummy and bottom edge;
   `Frame.keyboard`; `Tap::SetMode`, `Tap::ToggleDrawer` (the pill tap also closes an open drawer), `Tap::CloseChrome`, `Tap::Compose` dispatch; `Keycode::Back`
   handling (separate from `Tap::Back`, which stays "Leave session"). Remove the status line, chips line and every full-width row under the transcript.
9. **Unwrapped transcript** (`fontaine-android/src/scroll.rs`, `android/ui.rs`): `Pan` with the
   axis lock; `draw_block` without wrap; the horizontal scroll bar flag; `drag_scroll` on both axes;
   bottom-bar press test in `on_bar` and `handle_press`; `edge_scroll` bottom zone; `ScrollX` reset on agent switch; unscrolled handle span and full-content-width selection highlight; `reasoning_toggle` from the visible span.
10. **Contract test** (`remote/event.rs`): `the_android_mirror_decodes_what_the_host_publishes`
   also checks `modes` decodes, and that the app's label table names every mode `cycle_modes()`
   returns (so a new cycle mode never shows as a raw name by accident).
11. **Docs, changelog, decisions**: see Documentation; the master plan line in Decisions below.

## Files to Modify

- `rust/fontaine-remote/src/{protocol.rs,server.rs}`
- `rust/fontaine-sdk/src/run.rs`, `rust/fontaine-sdk/src/core/agent/setup.rs` (`set_mode` callers pass none)
- `rust/fontaine-sdk/src/events.rs` (the `Stretch` literal in a test, ~:902, gains `remote`)
- `rust/fontaine-sdk/src/core/{afk_report.rs,ledger.rs,gate.rs}` (`set_mode`/`switch_mode` take an optional sender; stale `set_mode` doc, :604-605) and the comment at `core/permissions.rs:2274`
- `rust/fontaine/src/claude_compat/control.rs` (comment at :303)
- `rust/fontaine-tui/src/{statusbar.rs,reports.rs,ui/mod.rs,ui/remote.rs}`
- `rust/fontaine-tui/src/remote/{mod.rs,event.rs,surface.rs,client_ui.rs}`
- `rust/fontaine-android/src/{model.rs,app.rs,layout.rs,lib.rs,android/ui.rs,android/mod.rs,android/jni_bridge.rs}`
- `rust/fontaine-android/src/chrome.rs` (new), `scroll.rs`
- `tasks/remote_permission_mode_mockups/` (kept as the visual reference; moved with the plan to `tasks/completed/`)
- `tasks/fontaine_harness_plan.md` (`### TUI` Decisions line)
- `docs/remote.md`, `docs/android.md`, `docs/afk.md`, `CHANGELOG.md`

## Decisions

- A paired device may change the permission mode to any mode on the Shift+Tab cycle, AFK included,
  reversing the #746 plan's "mode changes stay host-only": a device can already approve each call
  one by one, which is more authority than choosing a mode whose calls the floor and guardian still
  gate, so the change grants nothing new. `/afk`, `/guardian-disable` and `/guardian-enable` stay
  refused to devices (the #664 line is otherwise unchanged). Master plan line to add at the end of
  `### TUI`: "2026-12-02 (#803): A paired device may set the permission mode (`SetMode`) to any
  Shift+Tab mode, applied through the TUI's Shift+Tab path (`switch_mode`) with a `remote` sender on the `Afk` record,
  audited and announced in the host transcript; reverses the #746 plan's host-only row for mode changes and extends #431's list of ways into AFK,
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
- AFK: a pill tap while composing hides the keyboard, keeps the draft and opens the drawer (closing it lands in `Reading`), and a dialog docking while composing sits directly above the composer on the keyboard with the transcript shrinking to fit — reuses the existing hide path and stack order, never loses the draft and never hides a pending dialog.

## Documentation

- `docs/remote.md`: "What a device sees and can do" gains the mode control (any Shift+Tab mode,
  same refusals, announced at the host, audited); "What stays at the host" loses "Permission mode
  changes" and keeps `/afk`; "AFK" says a device may turn AFK on or off but is still not presence.
- `docs/android.md`: the new session screen: full-screen transcript, the status pill (touch it to pull
  the drawer down from the top), the drawer's mode, agents, todos, commands and leave, the message and stop buttons,
  Back closing the drawer or composer, and the transcript's unwrapped lines with sideways
  scrolling. The status line and the full-width buttons are gone.
- `docs/afk.md`: the table of ways in and out (lines 24-36) gains a row: a paired device's mode control enters or leaves AFK like Shift+Tab; line 47 ("A device cannot run `/afk`…") is reconciled with it.
- `docs/remote.md` also: the intro sentence on what a device sends (:126) and the Trust model list of audited device actions (:240-243) gain the mode change and the refused mode change.
- `CHANGELOG.md`: user-visible entry for the mode control and the new layout.

## Testing Strategy

All unit or in-crate integration tests; nothing here needs a live service.

- `protocol.rs`: `SetMode` round-trips as `{"type":"set_mode","message_id":…,"mode":"auto"}`.
- `server.rs`: an empty or over-long `mode`, or an empty or over-long `message_id`, is refused `Malformed` before the session sees it.
- `surface.rs`: `SetMode` becomes `DeviceInput::SetMode` with the `RemoteSender` (node and `message_id`), wakes the loop, and a
  closed surface refuses it.
- `ui/tests.rs` (the `Ui` test seam that `pending_afk_review` tests already use):
  - `/afk report` does not read "Shift+Tab" for a stretch started from a device (`reports.rs`
    `afk_outcome_words` names the device).
- Shift+Tab behavior is unchanged after the split: the existing BackTab tests in
  `fontaine-tui/tests/afk.rs` (including `a_refused_entry_shows_the_error_and_lands_in_manual`) and
  `fontaine-tui/tests/tui.rs` stay green.
- `fontaine-tui/tests/remote.rs` (beside the existing device-action tests; `ui/tests.rs` builds
  `RemoteState::Off`, and `Running` needs a real `RemoteServer`/`FileLock`):
  - A device `SetMode("auto")` from manual sets the mode, posts the host notice naming the device,
    audits `mode_change`, and shows the suspended allow rules as Shift+Tab does.
  - A device `SetMode("afk")` while the guardian is off is refused with the `GuardianOff` text to
    that device, audited `mode_change_refused`, and the mode is unchanged (security: a refusal must
    never move the mode).
  - `"dontAsk"` and `"bogus"` are refused; the current mode is a no-op with no notice.
  - Entering AFK from a device answers the open approval dialog as denied; leaving AFK from a device
    while idle queues the stretch and the next idle pass reviews it; while `app.running` it prints
    the deferred notice.
- `event.rs`: `Status::of` lists the cycle modes; an old-shape `Status` without `modes` still parses; the extended contract test (step 10).
- `client_ui.rs`: Shift+Tab sends `SetMode` with the next mode when the host lists modes, and the
  local line otherwise (old host); from `auto` with `guardian_off` or `afk_stopped` it skips `afk` to the first entry; from an unlisted mode (`dontAsk`) it sends the first entry.
- `fontaine-android` (`app.rs`): `mode_choices` marks the current mode and keeps cycle order;
  `set_mode` sends only for a listed, different mode on a connected session screen and never on an
  old host (empty `modes`); `view().mode` is not settable when `modes` is empty or while reconnecting; the mode follows a
  `Status` event from the host; the mirror `Status` in `model.rs` parses without `modes`; the `app.rs:900` `status_line` assertion becomes checks on `View.mode`/`model`/`branch`.
- `chrome.rs`: every transition listed in Design §6 (pill → drawer; pill, handle, scrim, Back or an agent-row tap → reading; message
  button and inserted command → composing, Send → reading, keyboard closing keeps the draft, leaving
  the session resets, a pill tap in `Composing` → drawer with the draft kept and a keyboard-hidden edge
  then leaving the drawer open), and that Back is reported as handled only outside `Reading`.
- `scroll.rs` (`Pan`): a vertical drag locks to y and returns no x delta even with sideways
  jitter; a horizontal drag locks to x; a diagonal drag pans both; the lock is held for the whole
  drag and its fling; a fling on one axis stops at that axis's edge without stopping the other;
  a press after a fling resets the lock. The existing `DragScroll` tests stay as they are.
- `layout.rs`: `chrome_rects` keeps the pill, buttons and composer inside the safe rect with the
  keyboard up and down, moves the buttons above a docked dialog, with the keyboard up stacks a docked card directly above the
  composer with the transcript ending at the card's top, gives the drawer the full safe width
  from the safe top and caps its height at 85%, and gives the transcript a bottom edge at the buttons' (or dialog's) top and a top padding equal to the pill's height; `resolve_insets` carries `ime_visible`, including the API 26-29 legacy case (content-rect bottom above the bottom bar inset).
- `fontaine-sdk`: an `Afk` ledger record with `remote` round-trips, and one without the field still
  parses.

## Manual Verification

Needs a phone and the ImGui renderer.

1. `cargo run -p fontaine -- --remote`, pair the APK built with
   `rust/fontaine-android/build-apk.sh`. Expected: the mode control shows `manual`.
2. Pick `accept edits` in the app. Expected: the terminal shows accept edits.
3. Read with nothing open: only the pill and the buttons float over the transcript, and the last line
   scrolled to the end sits above the buttons. Touch the pill: the drawer drops from the top across the
   full width; touch the pill again, tap the dimmed transcript or press Back: it closes. Tap the message button: the composer opens on the keyboard; Back closes it
   and keeps the draft. With an approval pending, the card docks at the bottom with the buttons
   above it. Open a transcript with a long shell line: it runs off the right edge unwrapped; a
   sideways swipe reveals it without moving vertically, a vertical swipe scrolls without drifting
   sideways, and the horizontal scroll bar sits above the floating buttons.

## Open Questions

- None.
