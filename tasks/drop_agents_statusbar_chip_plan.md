# Drop the Agents Chip from the Default Status Bar Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/927

## Overview

The TUI status bar shows `N agents running`, but the agent list drawn on the rows right below the
bar already lists every running subagent with its state, so the chip repeats it and costs width.
Take the chip out of the bar the TUI draws by default. Background shell and monitor counts stay.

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
- The Android app (`rust/fontaine-android/src/app.rs:1211`) has its own status chips, including
  `N agents running`. It does not render the default script. Its agent list is a dropdown inside the
  drawer, not shown on the session screen.

## Design

Remove `{agents} · ` from `default.rn`, so the default line reads
`... · {effort} · {jobs} · {scheduled} · ...`. That is the whole behaviour change.

The `agents` segment, `ctx.running_agents()`, `snapshot.running_agents` and
`app.status.running_agents` stay unchanged.

## Implementation Steps

1. `rust/fontaine-sdk/src/core/statusline/default.rn`: drop `{agents} · ` from the template.
2. `rust/fontaine-tui/src/statusbar.rs` tests:
   - `a_background_job_follows_the_agents_and_shows_beside_a_command_line`: rename to say the job
     follows the effort/sits beside the command line (for example
     `a_background_job_shows_beside_a_command_line_and_running_agents_add_nothing`), keep
     `running_agents = 2`, and assert the bar contains `· 1 monitor running · CUSTOM` and does not
     contain `agents running`.
   - `the_default_bar_reads_like_the_hand_built_one`: remove `1 agent running · ` from the expected
     line.
   - Leave the snapshot segment test as it is: the segment still exists for scripts.
3. Docs (step below).

## Files to Modify

- `rust/fontaine-sdk/src/core/statusline/default.rn`
- `rust/fontaine-tui/src/statusbar.rs` (tests only)
- `docs/tui.md`
- `CHANGELOG.md` (by the `pr` step)

## Trade-offs

- **Remove the segment and value entirely** (what the issue literally names): rejected, because
  `agents` is a documented script surface and a script naming it would start failing; dropping it
  from the default already removes the chip from every bar that has no custom script.
- **Hide the chip only while the agent list is visible**: rejected as more state for no gain, since
  the list shows whenever a subagent is running or recently ended, which covers every case where the
  chip had anything to show.

## Decisions

- 2026-12-16: keep the `agents` segment and `ctx.running_agents()` for user scripts; only the default line drops the chip.
- 2026-12-16: Android keeps its agents chip because its agent list sits inside the drawer.

## Documentation

`docs/tui.md`:
- The "## Status bar" opening paragraph (line 118): drop the phrase "how many subagents are running, ".
- "Custom status line" (lines 244-245): drop "agents, " from the list of segments the command's
  line follows ("effort, agents, scheduled tasks, goal, context and cost segments").
- The default-script code block (around line 178): drop `{agents} · `.
- The "while the main turn runs" sentence (around line 167): drop `agents` from the list of
  segments shown.
- The narrow-terminal sentence (docs/tui.md:160-161): rewrite "the key hint, goal, scheduled and agent counts, and the guardian's…" so the phrase reads "the key hint, goal and scheduled counts".
- The segment list (around line 203) and `ctx.running_agents()` stay. Add a short note that
  `agents` is not in the default line, since the agent list shows the running subagents, but a
  script may place it.

`docs/remote.md` and the Android docs are unchanged: Android keeps its chip.

`docs/assets/screenshots/tui-afk.png` (used by `README.md` and `docs/index.md`) shows the old
`· 1 agent running ·` chip and may be re-taken; optional for this change.

## Testing Strategy

Unit tests in `statusbar.rs` (step 2): the default bar with running agents has no agents
chip and keeps the job counts beside it.
`the_default_script_compiles_and_every_segment_and_value_it_names_exists` in
`core/statusline/script.rs` covers the edited script. Run `cargo test -p fontaine-sdk statusline`
and `cargo test -p fontaine-tui statusbar`, then the workspace gates.

## Open Questions

None.
