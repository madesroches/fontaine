# Device `!` shell line under AFK Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1097

## Overview

A `!` shell line typed on a paired device is refused while AFK is on, so the one direct action a
device is for when the user is away is dropped. Run it while AFK is on, exactly as a host-typed one
runs: a user shell line, outside the floor and guardian, attributed to the device. A device `!` line
is still dropped while an AFK temperature stop waits for a review, since the stop is a gate the
person at the host opens with `/afk review` and a device cannot.

## Current State

- `rust/fontaine-tui/src/ui/turn.rs:1024-1042` (`Submission::Shell` arm of `converse_loop`): when
  `current_remote` is set it refuses the line with an audit drop (`message_dropped`) and a transcript
  error, `"a shell line from a paired device was not run: <why>"`, for two reasons: a standing stop
  (`afk.snapshot().stopped.is_some()`), or AFK on (`afk_on()`).
- Nothing else gates a device `!` line on AFK: `RemoteSurface::classify`
  (`rust/fontaine-tui/src/remote/surface.rs:487-522`) queues `Queued::Shell` without looking at the
  mode, and `Ui::shell` (`rust/fontaine-tui/src/ui/commands/workspace.rs:31-79`) runs it with the
  device attribution (`Record::UserShell.remote`, the `[remote <name>] !command` transcript line, the
  harness note saying the command came from a paired device, `shell_accepted`).
- A host-typed `!` runs in AFK mode and while a stop stands: the stop refusal in the loop
  (`turn.rs:869-881`) covers `Message`, `Attached`, `Expanded` and `Skill`, not `Shell`, and the
  idle path (`rust/fontaine-tui/src/ui/mod.rs:1052-1057`) runs `Action::Shell` directly.
- The refusal was the deliberate answer to the AFK bullet of #903, recorded in the master plan's
  `## Decisions` (`### TUI`, 2026-12-08) and in the docs: `docs/afk.md:51`, `docs/remote.md:236-239`
  and `:329-333`, `docs/permissions.md:314-315`, `docs/android.md:157-158`, `CHANGELOG.md:565`
  (0.2.0), the archived `tasks/completed/remote_device_line_parity_plan.md`.
- `SECURITY.md:21-24` lists "a device `!` line that runs while AFK is on" as an in-scope
  vulnerability report; that claim falls with the refusal.
- Device clients carry no AFK-specific shell text: the Android app and `fontaine attach` send
  `ClientMsg::Line`, render the host transcript and the AFK on/off notices, and never mention a `!`
  line being dropped under AFK.

## Design

**The host refusal.** In `turn.rs`'s `Submission::Shell` arm keep only the standing-stop clause:

```rust
Submission::Shell(raw) => {
    // A stopped session waits for the host's review, and a device cannot run `/afk review`.
    if let Some(from) = self.current_remote.clone()
        && runtime.state.afk.snapshot().stopped.is_some()
    {
        let why = "the session was stopped by the AFK temperature ceiling";
        self.app
            .transcript
            .error(format!("a shell line from a paired device was not run: {why}"));
        self.audit_remote_drop(runtime, &from, why);
        continue;
    }
    let command = ...
```

Everything after it is unchanged: the line runs through `Ui::shell`, which already records
`Record::UserShell { remote: Some(..) }`, marks the transcript `[remote <name>] !command`, pushes the
harness note, and stays interruptible from either side. AFK's other machinery does not see it: a
user shell line is not a tool call, so there is no gate decision, no temperature, no AFK-report
entry, and no prompt.

**The stopped case.** A device `!` line stays refused while a stop stands; a host-typed one keeps
running. The stop clears only through `/afk review`'s confirmation in the host terminal, so the
person who can clear it is the one who can type at the host; a device line is unattended work the
host has not seen, while a host-typed one is that person acting. Recording the asymmetry (master
plan `### TUI`, and the docs) rather than refusing host-typed lines keeps a `!` shell usable at a
machine whose session a temperature stop has paused, and avoids a separate behavior change.

**No protocol change.** `ClientMsg::Line`, the host's classification, `Accepted`, and the device
notices stay as they are; the device learns nothing new.

## Implementation Steps

1. `rust/fontaine-tui/src/ui/turn.rs`: in the `Submission::Shell` arm drop the AFK clause and its
   comment, keeping the stopped refusal as above.
2. `rust/fontaine-tui/src/ui/tests.rs`: rewrite
   `a_remote_shell_line_is_dropped_while_afk_is_on_but_a_typed_one_runs` (at :1173) into the AFK
   runs test and add the stopped test (see Testing Strategy).
3. `rust/fontaine-tui/tests/remote.rs`: add the end-to-end AFK device shell line test beside
   `a_device_shell_line_runs_at_the_host_without_a_model_turn` (:531).
4. Docs (`docs/afk.md`, `docs/remote.md`, `docs/permissions.md`, `docs/android.md`), `SECURITY.md`,
   the master plan's `### TUI` decisions, and `CHANGELOG.md`, as listed under Documentation.
5. From `rust/`: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test -p fontaine-tui --lib`, `cargo test -p fontaine-tui --test remote`,
   `cargo nextest run`.

## Files to Modify

- `rust/fontaine-tui/src/ui/turn.rs`, `rust/fontaine-tui/src/ui/tests.rs`
- `rust/fontaine-tui/tests/remote.rs`
- `docs/afk.md`, `docs/remote.md`, `docs/permissions.md`, `docs/android.md`
- `SECURITY.md`
- `tasks/fontaine_harness_plan.md` (`## Decisions`, end of `### TUI`)
- `CHANGELOG.md`

## Trade-offs

- **Run a device `!` line while AFK as a user shell line, not as a gated `shell` tool call.** Under
  AFK most useful commands would prompt, convert to a denial and never run, which is not the user's
  own command. The reason the refusal cited ("an attached device is not human presence") does not
  distinguish AFK from non-AFK: with AFK off a paired device can already run a `!` line and approve
  any call. AFK converts prompts into denials; it is not an attempt to lock the user out of their
  own actions (rejected alternative from the issue).
- **Refuse the device line while a temperature stop stands, leave the host-typed line running.**
  Refusing host-typed `!` lines under a stop too would make the two cases symmetric but takes a
  working host action away with no issue asking for it; the asymmetry is real (the stop waits for
  the person at the host) and is recorded rather than smoothed over.
- **Update `SECURITY.md`.** The in-scope list names "a device `!` line that runs while AFK is on";
  keeping that after the change would tell reporters to file intended behavior.

## Decisions

## Documentation

- `docs/afk.md:51` (device paragraph): AFK does not hold a device `!` line; it runs as it does
  without AFK, and a standing stop drops it with an audit record.
- `docs/remote.md:236-239` (`!` line bullet) and `:329-333` (`### AFK`): a device `!` line runs while
  AFK is on; a temperature stop drops it with a `message_dropped` audit record and a transcript
  notice. `### What the floor still does` stays as written (it is not AFK-specific).
- `docs/permissions.md:314-315`: "unless AFK is on or stopped" becomes "under AFK too; refused
  while a temperature stop waits for a review".
- `docs/android.md:157-158`: drop "and refused while AFK is on" from the composer's `!` line
  wording.
- `SECURITY.md:23`: "runs while AFK is on" becomes "runs while an AFK temperature stop stands".
- `tasks/fontaine_harness_plan.md` `## Decisions`, end of `### TUI`: a dated line superseding the
  2026-12-08 (#903) "refused while AFK is on or stopped" line — a device `!` line runs while AFK is
  on, reason: a `!` line is the user's own direct action, and AFK converts prompts into denials, not
  the user's direct actions — and a second dated line recording the stop asymmetry: a device `!`
  line is dropped while a stop stands, a host-typed one runs, reason: the stop waits for the person
  at the host, who can run `/afk review` and a device cannot.
- `CHANGELOG.md`, `## [Unreleased]` → `### Changed`, first entry: a `!` shell line typed on a paired
  device runs while AFK is on, attributed to the device; it is still dropped while an AFK
  temperature stop waits for a review (#1097).

## Testing Strategy

Unit tests in `rust/fontaine-tui/src/ui/tests.rs`:

- `a_remote_shell_line_runs_while_afk_is_on_attributed_to_the_device` (rewrite of :1173): with AFK
  on, `remote_shell("!echo from-device")` yields exactly one `Record::UserShell { command:
  "echo from-device", exit_code: Some(0), remote: Some(from) }` with `from.node == "phone-node"`,
  the notice naming the paired device and the command, no `message_dropped` audit record, and a
  typed `!echo typed` still runs too.
- `a_remote_shell_line_is_dropped_while_the_afk_stop_stands_but_a_typed_one_runs`:
  `runtime.state.afk_stop(1.0, 0.5, Vec::new())`, `remote_shell("!echo from-device")` leaves
  `user_shell_records` empty and writes a `message_dropped` audit record whose explanation names
  the temperature ceiling; a typed `!echo typed` then adds one `UserShell` record (pins the
  asymmetry).

Integration test in `rust/fontaine-tui/tests/remote.rs` (the bug was met in the wild through a
paired device, and this is the path that failed):

- `a_device_shell_line_runs_while_afk_is_on`: `World::new(Vec::new()).in_mode(PermissionMode::Afk)`
  with `DIRECT_ONLY`; attach, send `ClientMsg::Line` `!echo hi-from-device`; expect `Accepted`, the
  host screen showing the command line and `hi-from-device`, no model request
  (`w.requests().is_empty()`), `shell_accepted` in the audit and no `message_dropped`, and the
  ledger holding `user_shell` with the device's `message_id`.

## Manual Verification

None: the host loop, the attribution and the device path over loopback are all covered above, and
no behavior lives only in the Android app or the terminal.
