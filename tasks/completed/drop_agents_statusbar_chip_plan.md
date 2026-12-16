# Drop the Agents Chip from the Default Status Bar Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/927

## Overview

The TUI status bar shows `N agents running`, but the agent list drawn on the rows right below the
bar already lists every running subagent with its state, so the chip repeats it and costs width.
Take the chip out of the bar the TUI draws by default wherever that list is drawn. Background shell
and monitor counts stay.

## Current State

- The bar is the line a Rune script returns. The embedded default script,
  `rust/fontaine-sdk/src/core/statusline/default.rn`, places every segment, `{agents}` among them:
  `... · {effort} · {agents} · {jobs} · {scheduled} · ...`.
- `rust/fontaine-tui/src/statusbar.rs` `snapshot()` (around line 402) fills the `agents` segment
  from `app.status.running_agents` (`1 agent running` / `N agents running`) and sets
  `snapshot.running_agents`. `running_agents` is fed by `ui/mod.rs:208` (the live tree) and, on an
  attached terminal, by `remote/client_ui.rs:53`.
- `agents` is a public segment name (`SEGMENTS` in `core/statusline/snapshot.rs:71`) and
  `ctx.running_agents()` a public script value (`core/statusline/script.rs:380`), both documented
  in `docs/tui.md` under "The status line script".
- Tests in `statusbar.rs` that put the chip in the default bar:
  `a_background_job_follows_the_agents_and_shows_beside_a_command_line` (around line 1124) and
  `the_default_bar_reads_like_the_hand_built_one` (around line 1365). The test
  `every_segment_is_present_when_there_is_something_to_show_and_absent_when_not` checks the
  segment's text, not the default bar.
- The agent list is drawn only from `app.agent_list` rows (`AgentList::lines` returns nothing with
  no rows, `agent_list.rs` ~361; `AgentList::has_rows()` at ~265). The only production
  `set_rows` caller is the host's `refresh_agent_list` (`ui/mod.rs` ~561-577), run in the same
  refresh that sets `running_agents` (`ui/mod.rs` ~208-219); `agent_list::rows` lists every
  running subagent, so on the host `running_agents > 0` implies `has_rows()`. An attached terminal
  (`fontaine attach`) never fills `agent_list` (`apply_status`, `remote/client_ui.rs:39-65`, copies
  only `running_agents` and `agent_summaries`), so it draws no agent list; it always renders the
  default program through `render_default` (`client_ui.rs` ~595/671), with
  `SnapshotData::default()` (`scripted: false`). The screen-reader renderer (`linear.rs`) draws
  neither the bar nor the list.
- `SnapshotData::scripted` is false exactly when the default program renders the line: unset with
  no `[statusline] script`, and reset to false before the fallback render when a script fails
  (`ui/mod.rs` ~343). The `hint` segment already depends on it.
- The Android app (`rust/fontaine-android/src/app.rs:1211`) has its own status chips, including
  `N agents running`. It does not render the default script. Its agent list is a dropdown inside the
  drawer, not shown on the session screen.

## Design

Keep `{agents}` in `default.rn`. In `statusbar::snapshot()`, leave the `agents` segment empty when
the default program renders the line and the agent list has rows to show:

```rust
let agents_listed = !data.scripted && app.agent_list.has_rows();
put(
    "agents",
    dim(match app.status.running_agents {
        _ if agents_listed => String::new(),
        0 => String::new(),
        1 => "1 agent running".to_string(),
        n => format!("{n} agents running"),
    }),
);
```

with a one-line *why* comment (the list below the bar already names them; a script's `{agents}`
is the script's choice). The empty segment collapses with its separator as every empty segment
does, so the host's default line reads `... · {effort} · {jobs} · ...` while subagents run.

Result:
- Host TUI, default bar, list drawn: no chip.
- Attached terminal (no agent list): chip stays, the only running-agent indicator there.
- A user `[statusline] script` placing `{agents}`: unchanged, always the count.
- `ctx.running_agents()`, `snapshot.running_agents`, `app.status.running_agents`, `SEGMENTS`,
  `default.rn`: unchanged.

## Implementation Steps

1. `rust/fontaine-tui/src/statusbar.rs` `snapshot()`: gate the `agents` segment as in Design.
2. `rust/fontaine-tui/src/statusbar.rs` tests (add a small `listed(app)` helper that calls
   `app.agent_list.set_rows(...)` with a `main` row (`id: None`, `name: "main"`, `status: None`) and
   one running subagent row; `ListRow`'s fields are public, `ListRow::main()` is not):
   - Keep `a_background_job_follows_the_agents_and_shows_beside_a_command_line` as it is: with no
     list rows it pins the no-list side (`· 2 agents running · 1 monitor running · CUSTOM`).
   - New `the_default_bar_leaves_the_agents_to_the_agent_list`: same app plus `listed(&mut app)`;
     assert the bar contains `· 1 monitor running · CUSTOM` and not `agents running`.
   - New `a_script_places_the_agents_count_even_beside_the_agent_list`: `listed(&mut app)`,
     `running_agents = 2`, `scripted(&app, r#"pub fn statusline(ctx) { ctx.format("{agents}") }"#, 120)`
     starts with `2 agents running`.
   - `the_default_bar_reads_like_the_hand_built_one` and the snapshot segment test stay as they are
     (`populated()` has no list rows).
3. `rust/fontaine-tui/src/remote/client_ui.rs` test: new
   `an_attached_bar_keeps_the_agents_count_with_no_agent_list`: a host `app()` with one running
   `agent_summaries` entry and `status.running_agents = 1` (`Status::of` copies both,
   `remote/event.rs` ~223-257), fed to `RemoteClientUi::new(app())` with
   `device.event(RemoteEvent::Status { status: Box::new(Status::of(&host)) })` as
   `a_devices_live_tail_resolves_an_agent_by_name_from_the_status` does, then
   `crate::statusbar::render_default(&mut device.app)`; assert
   `!device.app.agent_list.has_rows()` and that `screen_text` contains `1 agent running`.
4. Docs (step below).

## Files to Modify

- `rust/fontaine-tui/src/statusbar.rs` (`snapshot()` and tests)
- `rust/fontaine-tui/src/remote/client_ui.rs` (test only)
- `docs/tui.md`
- `CHANGELOG.md` (by the `pr` step)

## Trade-offs

- **Remove the segment and value entirely** (what the issue literally names): rejected, because
  `agents` is a documented script surface and a script naming it would start failing; blanking it in
  the default line already removes the chip from every bar that has no custom script and draws the
  list.
- **Drop `{agents}` from `default.rn`**: rejected, because an attached terminal renders the default
  program and draws no agent list, so its only running-agent indicator would silently go.
- **Build the attached terminal's agent list from `status.agents`**: rejected for this change; it is
  new feature surface (selection, keys, dismissals on a device), not what the issue asks.
- **Blank the segment for every script, not only the default**: rejected; it would change what a
  user script's documented `{agents}` shows. Gating on `!data.scripted` mirrors how `hint` already
  treats the command line.
- **Gate on `has_rows()`, not on the drawn line count**: `snapshot()` has no screen height, and
  `AgentList::lines` also draws nothing when the screen leaves it zero rows. On such a tiny terminal
  both the list and the chip are hidden; accepted as an edge the bar cannot see.

## Decisions

- 2026-12-16: keep the `agents` segment and `ctx.running_agents()` for user scripts; only the default line drops the chip.
- 2026-12-16: Android keeps its agents chip because its agent list sits inside the drawer.
- AFK: 2026-12-16: keep `{agents}` in the default script and blank the segment only when the default program renders and the agent list has rows, because an attached terminal draws no agent list and the chip is its only running-agent indicator.

## Documentation

`docs/tui.md`:
- The "## Status bar" opening paragraph (line 118): change "how many subagents are running, " to
  "how many subagents are running when no [agent list](#the-agent-list-and-the-agent-view) is drawn
  below it (an [attached terminal](remote.md) has none), ".
- The segment list (around line 203): add one sentence that the default line leaves `agents` empty
  while the agent list has rows, since the list names the running subagents; in a script,
  `{agents}` is always the count.
- The default-script code block, the narrow-terminal sentence, the "while the main turn runs"
  sentence and "Custom status line" stay: `{agents}` is still in the default script and still
  shows where no list is drawn.

`docs/remote.md` and the Android docs are unchanged: an attached terminal's bar is unchanged, and
Android keeps its chip.

`docs/assets/screenshots/tui-afk.png` (used by `README.md` and `docs/index.md`) shows the old
`· 1 agent running ·` chip beside the list and may be re-taken; optional for this change.

## Testing Strategy

Both sides are pinned:
- Host, default bar, agent list with rows: no chip, job counts kept
  (`the_default_bar_leaves_the_agents_to_the_agent_list`).
- Default bar with no list rows: chip shown
  (`a_background_job_follows_the_agents_and_shows_beside_a_command_line`,
  `the_default_bar_reads_like_the_hand_built_one`), and on an attached terminal fed by a host
  `Status` (`an_attached_bar_keeps_the_agents_count_with_no_agent_list`).
- A user script's `{agents}` beside the list: count shown
  (`a_script_places_the_agents_count_even_beside_the_agent_list`).

`default.rn` is unchanged, so no SDK test changes. Run `cargo test -p fontaine-tui statusbar` and
`cargo test -p fontaine-tui client_ui`, then the workspace gates.

## Open Questions

None.
