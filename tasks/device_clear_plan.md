# Device `/clear` Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/843

## Overview

A paired device (the Android app or `fontaine attach`) cannot run `/clear`: the host refuses it and
the app's `/` completion never offers it. This plan makes `/clear` a device command. The device's
`/clear` queues and runs like any other device slash line. To make that work, `/clear` stops ending
the remote-control endpoint, so the device that asked for the clear stays attached and its mirror
resets to the new, empty conversation through the existing event stream.

## Current State

- `BUILTINS` row `clear` (`rust/fontaine-tui/src/commands.rs:318`) has `device: false`, so
  `Command::device_allowed` (`commands.rs:219`) is false and `RemoteSurface::client_message`
  (`rust/fontaine-tui/src/remote/surface.rs:450`) answers a device's `/clear` with
  `refused_command` ("… can only be run at the host terminal").
- `DEVICE_COMMANDS` (`rust/fontaine-android/src/commands.rs:15`) omits `clear`; the test
  `the_device_command_picker_is_exactly_the_hosts_device_list`
  (`rust/fontaine-tui/src/remote/event.rs:1051`) pins it to the host rows with `device: true`.
  `device_allowed_lists_…` in `commands.rs:1870-1930` lists `/clear` among the refused lines.
- `/clear` runs `Ui::clear` (`rust/fontaine-tui/src/ui/commands/context.rs:12`). After
  `runtime.clear_conversation()` succeeds it calls `remote_clear`
  (`rust/fontaine-tui/src/ui/remote.rs:1165`), which:
  1. remembers a running project binding (`running_project_binding`, `remote.rs:562`),
  2. calls `remote_teardown`: every device gets `Bye`, the endpoint and its in-memory key end,
     session bindings and attached terminals are lost,
  3. restarts the project binding on a fresh endpoint (`start_remote_bound`),
  4. drains queued remote entries (`steering.drain_remote`) with an audit drop record each.
- The master plan's Decisions (TUI, 2026-12-03, #832) records "`/clear` and `/remote off` end the
  endpoint …"; `tasks/completed/android_agent_switching_parity_plan.md:125,186` kept `/clear`
  host-only because it "replaces the session the device is attached to".
- `/clear` keeps the session: same id, ledger, audit log, grants and mode (Sessions Decisions,
  2026-10-24). Only the conversation, transcript, todos, goal, schedule and idle agents go.
- Mirror: `MirrorTracker::diff` (`rust/fontaine-tui/src/remote/event.rs:357`) compares the host
  `App` with what was last published. After `Ui::clear` empties `app.transcript` and
  `app.agent_views`, the next `publish_remote` diff emits `Truncate { len: 0, agent: None }`, a
  `Set` for each notice the clear wrote, `AgentGone` for each mirrored agent, and a `Status` whose
  `session.task` (`suggested_name`, reset by the clear) changed. Android applies these in
  `Mirror::apply` (`rust/fontaine-android/src/app.rs:1101-1107`); the attach TUI applies them in
  `client_ui::apply_event` (`rust/fontaine-tui/src/remote/client_ui.rs:63`). The only gap is
  that `mirror_truncate` on the attach TUI does not request a reprint, so the old rows stay in the
  terminal's scrollback. A snapshot (`apply_snapshot`, `client_ui.rs:97`) sets `app.reprint`.
- Mid-turn: a device slash line is a `Queued::Command` in `Steering`. Like a typed `/clear` queued
  during a turn, it runs once the turn ends (`turn.rs:979-1004`). `CommandOutcome::Cleared` then
  drops every remote submission behind it with an audit record. `/clear` stays refused while a
  subagent runs or deliveries are pending (Sessions Decisions, 2026-10-24). Its refusal is a
  host transcript line, which the device sees through the mirror.

## Design

### 1. Allow the command

- `BUILTINS` `clear` row: `device: true`. This covers the aliases `/reset` and `/new` too, since
  `device_allowed` reads the row.
- `DEVICE_COMMANDS`: add `DeviceCommand { name: "clear", hint: "" }` after `btw`, keeping the
  alphabetical picker order. The pinning test then passes unchanged.
- Nothing changes in `surface.rs`: an allowed built-in becomes `Queued::Command(line)` and is
  audited `message_accepted` as today.

### 2. `/clear` keeps remote control running

`remote_clear` becomes "drop the queued remote entries" only:

```text
remote_clear(runtime) -> usize
    dropped = runtime.steering.drain_remote()
    audit each dropped entry ("the conversation was cleared")
    return dropped.len()
```

- No `remote_teardown`, no `running_project_binding` + `start_remote_bound`. The endpoint, its key,
  every binding (session and project), attached terminals, the hub's ring and its epoch carry on.
  `running_project_binding` loses its only caller and is removed.
- Order: `Ui::clear` already calls `remote_clear` only after `clear_conversation` succeeded, so a
  failed clear keeps the queue as today.
- The device's view resets through the ordinary diff (Current State, "Mirror"): no new event, no
  protocol change, protocol `VERSION` stays 1. A device that reconnects later resumes under the
  same epoch. Its replay contains the `Truncate`. A device past the ring gets a snapshot of the
  current (empty) state.
- Rationale: the endpoint ended at `/clear` only because of the original remote-inbox rule that
  nothing crosses a context boundary (#627). The queued entries are what could cross it, and
  they are still drained. Pairings and bindings belong to the session, which `/clear` keeps.
  Keeping them is what lets the device that asked for the clear stay attached; a session binding
  would otherwise be gone and the app would show the session as closed.

### 3. Attach TUI scrollback

In `client_ui::apply_event`, a `Truncate { len: 0, agent: None }` that actually cut entries
(`mirror_truncate` returns `true`) sets `app.reprint = true`, as `apply_snapshot` does. The device's
terminal then drops the old conversation from screen and scrollback the way the host's `/clear`
does (`context.rs:30`). A truncate to a non-zero length (a rewind) keeps today's behaviour.

### 4. Mid-turn

No change: `/clear` is `MidTurn::No`, so a device's `/clear` during a turn waits in the queue and
runs when the turn ends, exactly as a typed one does. Remote entries queued after it are dropped
with audit records, and those queued before it run first, in arrival order.

## Implementation Steps

1. `rust/fontaine-tui/src/commands.rs`: `clear` row `device: true`; in the device-list test move
   `"/clear"` from the refused list to the allowed list, and add `"/reset"` and `"/new"` to it.
2. `rust/fontaine-android/src/commands.rs`: add the `clear` entry after `btw`.
3. `rust/fontaine-tui/src/ui/remote.rs`: reduce `remote_clear` to the drain + audit; update its
   doc comment; delete `running_project_binding` if unused.
4. `rust/fontaine-tui/src/remote/client_ui.rs`: reprint on a main truncate to 0 that cut entries.
5. Tests (see Testing Strategy).
6. Docs and the master plan's Decisions (see Documentation).

## Files to Modify

- `rust/fontaine-tui/src/commands.rs`
- `rust/fontaine-android/src/commands.rs`
- `rust/fontaine-tui/src/ui/remote.rs`
- `rust/fontaine-tui/src/remote/client_ui.rs`
- `rust/fontaine-tui/src/remote/event.rs` (test)
- `rust/fontaine-tui/tests/remote.rs`, `rust/fontaine-tui/tests/remote_binding.rs`
- `docs/remote.md`
- `tasks/fontaine_harness_plan.md` (Decisions)

## Trade-offs

- **Keep the endpoint (chosen) vs. keep tearing it down.** Tearing down would disconnect the
  device that sent `/clear`; a session binding or attached terminal would need a new ticket, and
  only a project binding would come back. That defeats "runs from the app as it does at the
  terminal".
- **Keep the endpoint only for a device-sent `/clear`.** Rejected: two behaviours for one command,
  and the host-typed case has the same reason to keep devices attached.
- **A dedicated `Cleared` event or a forced snapshot.** Rejected: the diff already emits
  `Truncate{0}` + `AgentGone` + `Status`, which both clients apply. A new event variant would need
  a client-side fallback for older apps for no gain.

## Decisions

## Documentation

- `docs/remote.md`:
  - The device command list (`/btw`, `/cost`, …) gains `/clear`, and the "refused" list loses it.
  - The "What stays at the host" table row becomes `/resume`, `/branch`, `/rewind`.
  - The lines saying `/clear` ends the endpoint, needs a new ticket, or brings a project binding
    back (around lines 75, 139, 154-155, 193, 301, 310) are rewritten. `/clear` keeps remote
    control and every device attached and empties their view; `/resume`, `/branch` and quitting
    still say goodbye.
  - The "too large to attach" limit (line ~415) still holds: `/clear` empties the transcript, so a
    snapshot fits again.
- Master plan `## Decisions`, TUI subsection, at its end: a dated `(#843)` line recording that
  `/clear` is a device command (reversing the agent-switching parity plan's host-only row for it),
  and that `/clear` no longer ends the remote-control endpoint (superseding that part of the
  2026-12-03 (#832) line), with the reason. Mark the #832 line "(superseded in part by the
  2026-12-05 (#843) line below)".

## Testing Strategy

Unit:
- `commands.rs`: `/clear`, `/reset`, `/new` are `device_allowed`; the existing
  `runs_mid_turn` test still lists `/clear` as queued.
- `fontaine-android/src/commands.rs`: `names_are_unique` and the picker tests still pass; a
  `/cl` prefix suggests `clear`.
- `event.rs`: the pinning test passes. A new test: host with entries and an agent view, diff
  delivered to a device app, then the host `transcript.clear()` + `agent_views.clear()`, and the
  next diff delivered. The device's main transcript then holds only what the host shows, and the
  agent view is gone.
- `client_ui.rs`: a `Truncate { len: 0 }` that cuts entries sets `reprint`; a non-zero truncate
  and a truncate on an empty transcript do not.

Integration (`fontaine-tui/tests`, loopback iroh as the existing remote tests use; these check that
the endpoint is not torn down, which a unit test with a fake surface cannot observe):
- `tests/remote.rs`: replace `a_clear_says_goodbye_to_devices_and_a_terminal_needs_a_new_ticket`
  with `a_device_clear_clears_the_host_and_keeps_the_device_attached`. An attached client sends
  `Slash "/clear"` and gets `Accepted`. The host shows "cleared the conversation", the client sees
  no `Bye` and its mirror applies a `Truncate { len: 0 }`, and a prompt sent afterwards is accepted
  on the same connection. The ledger has `context_cleared`.
- `tests/remote.rs`: a host-typed `/clear` keeps an attached terminal attached (no `Bye`, the
  remote indicator still shows).
- `tests/remote_binding.rs`: rewrite
  `a_clear_in_a_bound_project_brings_remote_control_back_and_off_then_clear_does_not`. A `/clear`
  in a bound project keeps the binding up without a redial (the controller sees no second
  `SessionUp`), and `/remote off` then `/clear` stays off.
- The existing remote-drop audit test for `/clear` (entries queued before a clear get a drop
  record) keeps passing.

## Manual Verification

On a phone with the dev APK attached through a session binding:
1. Type `/cl` in the app; `/clear` is offered. Send it.
2. The app's transcript empties to the host's "cleared the conversation" notice, the agent list
   empties, and the session row stays live; the host terminal shows the same.

This is manual because the Android rendering layer is only built for `target_os = "android"`.

## Open Questions

None.
