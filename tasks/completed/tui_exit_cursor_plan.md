# TUI Exit Cleanup Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1089

## Overview

Quitting the terminal UI must hand the terminal back ready for the shell: everything the interface
drew below the transcript (the message box, the status bar, any open prompt) erased, and the cursor
on the terminal's last row, so the shell's prompt appears there. Today the orderly exit leaves the
cursor on the first of the erased rows instead of the last, and the exit watchdog — the thread that
ends the process when teardown overruns the two-second quit budget — restores the terminal's modes
without erasing anything, so the box and the status bar stay on screen with the prompt printed into
the box. This fixes both paths, and keeps the transcript that was still held in the live area on
screen when the watchdog fires.

## Current State

- `Screen::clear_live` (`rust/fontaine-tui/src/screen.rs:617`) erases the live rows from the frame's
  top down, one row at a time (`erase_rows`, `screen.rs:395`), then moves the cursor back up to
  `(0, top)`. `TerminalGuard::drop` (`rust/fontaine-tui/src/lib.rs:835-836`) calls it on exit and then
  `restore_terminal()` (`lib.rs:819`), which ends the synchronized update, turns bracketed paste
  off, shows the cursor and disables raw mode.
- The live area is bottom-anchored: it always ends on the terminal's bottom row (`screen.rs` module
  doc; `view::chrome`, `view.rs:88`). After the final `commit_all` frame (`lib.rs:769`) every held
  transcript row has gone to scrollback, so the live area is the message box, the status bar and
  whatever padding sits above them, and its top is the row under the transcript — the box's top
  border when there is no padding.
- `run` (`rust/fontaine-tui/src/lib.rs:913`) arms `ExitWatchdog` at the first quit request
  (`lib.rs:994`) with `restore_terminal` as its restore action. When the watchdog fires the live
  area is never erased and the cursor stays wherever the last frame left it — the input box's text
  row.
- The reported screen is that path. With remote control on, `drive` awaits
  `ui.remote_shutdown(...)` (`lib.rs:744`) before the final frame and before the guard's drop, and
  nothing bounds that await by the quit deadline. Teardown hangs there, the watchdog fires,
  `restore_terminal` shows the cursor in the box, and the shell prompt (PowerShell prints a newline
  first) lands on the box's bottom border row with the status bar still below it.
- The watchdog's contract (`rust/fontaine-tui/src/shutdown.rs:64-66`): its thread must not depend on
  the runtime, the screen, or any lock the interface holds, so it cannot clear the live area through
  `Screen`.

## Design

**The rows an exit erases are the rows below the transcript.** `view::draw_widgets` (`view.rs:145`)
lays out the transcript first (`Constraint::Min(0)`) and every interface row below it — any open
prompt, queued messages, the todo list, the spinner, the message box, the status bar, the agent
list. `view::draw` (`view.rs:138`) returns the first row that is not transcript: the welcome
block's top row when the block is on screen, otherwise `transcript.bottom()`, the first row of
that block, in terminal rows. The welcome is no entry and never reaches scrollback, so an exit
that erased only the interface rows would leave it on the terminal.

**Publish that row after every frame.** `Screen` holds an `ExitTop` handle — a clone of an
`Arc<AtomicU16>`, `u16::MAX` until the first frame so nothing of ours is erased before one is drawn
— written at the end of `Screen::draw_frame` (`screen.rs:569`) from the value `view::draw` returns,
and handed out by `Screen::exit_top()`. A frame that fails to draw leaves the previous value.

**Exit erases from the published row down and parks the cursor on the last row.**

- `Screen::clear_live` is the exit path: it erases from the published row instead of the frame
  area's top, down to the terminal's current height (no rows when the published row is at or below
  that height), then parks the cursor at `(0, height - 1)`. In the orderly exit the final
  `commit_all` frame has committed the transcript into scrollback, so this erases the box, the
  status bar and any open prompt below the transcript, while the padding above them is already
  blank.
- The child handover keeps what it does today, in `Screen::clear_for_child`: erase the live area
  from the frame area's top and leave the cursor there. `suspend` (`lib.rs:960`) hands the terminal
  to plain-stdout children (`/memory`'s editor, the login CLI), and a cursor parked on the last row
  would have the child's first newline scroll the held transcript rows into history, which `resume`
  then draws and `commit_within` commits a second time.
- The watchdog erases the same rows straight on stdout, since it may not touch the screen or its
  backend: `screen::erase_live_on_stdout(top)` reads the terminal's current height
  (`crossterm::terminal::size()`) and writes `MoveTo(0, row)` + `Clear(CurrentLine)` for every row
  in `top..height`, then parks the cursor at `(0, height - 1)`. The row loop is
  `erase_rows_to(out: &mut impl Write, top: u16, height: u16)`, which a unit test drives directly.
  `run` clones the `ExitTop` handle into the restore closure it arms: end the synchronized
  update, erase, then `restore_terminal()`. The erase must come before `restore_terminal` disables
  raw mode, because crossterm restores the console's output mode there and the escape sequences
  would then be printed as text on conhost. With no screen (screen-reader mode) only
  `restore_terminal()` runs.

```
quit latches ──► on_quit(deadline) ──► ExitWatchdog armed with restore_exited_terminal(exit_top)
                                              │
  deadline passes ────────────────────────────┴─► stdout: EndSynchronizedUpdate
                                                   stdout: erase rows exit_top..height
                                                   stdout: MoveTo(0, height - 1)
                                                   restore_terminal()
                                                   process::exit(0)
```

## Implementation Steps

1. `rust/fontaine-tui/src/view.rs`: `draw_widgets` returns the first row that is not transcript —
   the welcome block's top from `draw_transcript` when it draws one, `transcript.bottom()`
   otherwise — and `draw` returns it (`pub fn draw(...) -> u16`). Update all five call sites:
   `screen.rs:570` publishes the returned row, and `screen/tests.rs:989` plus the three closure
   bodies in `view.rs`'s tests (`view.rs:1017`, `view.rs:1287`, `view.rs:1307`) discard it.
2. `rust/fontaine-tui/src/screen.rs`:
   - Add `pub struct ExitTop` (clone of `Arc<AtomicU16>`, `row()` accessor, initial `u16::MAX`,
     doc comment saying what it is and why it is published).
   - `Screen` holds one; `draw_frame` publishes the row `view::draw` returned; `exit_top()`
     returns a clone.
   - `erase_rows` takes the terminal height (`backend.size()?.height`) as an argument and erases
     `top..height` (no rows when `top >= height`); `Screen::clear_live` erases from
     `exit_top().row()` to that height, then parks the cursor at `(0, height - 1)`; its doc
     comment says it erases from the published row down and leaves the cursor on the last row.
   - Add `Screen::clear_for_child`, unchanged from today's `clear_live`: erase from the frame area's
     top to the terminal height and park the cursor at `(0, top)`; its doc comment says it leaves
     the cursor at the top of the erased rows for a child process. `suspend` (`lib.rs:960`) calls
     it in place of `clear_live`.
   - Add `erase_rows_to` (writer-based) and `pub fn erase_live_on_stdout(top: u16)`.
3. `rust/fontaine-tui/src/lib.rs`: keep the `ExitTop` clone from the screen `run` builds
   (`lib.rs:927`) and pass it through `on_quit` into the watchdog's restore closure (`lib.rs:994`),
   via a new `restore_exited_terminal(exit_top: Option<ExitTop>)` that ends the synchronized
   update, calls `screen::erase_live_on_stdout`, then `restore_terminal()`.
4. `rust/fontaine-tui/src/shutdown.rs`: add `pub(crate) async fn within<T>(deadline: Option<Instant>,
   work: impl Future<Output = T>) -> Option<T>` — `tokio::time::timeout_at` when there is a
   deadline, the plain await when there is none. `rust/fontaine-tui/src/lib.rs`, `drive`: run
   `ui.remote_shutdown(&runtime, "the session ended")` through it with `ui.quit_deadline()`, so
   the `/resume`/`/branch` switch (`lib.rs:745`) and the input-closed latch (`lib.rs:755-761`) stay
   unbounded. When the deadline expires the shutdown future is dropped mid-close, and the process
   exits right after, so the endpoint is never closed cleanly. Tests:
   - `the_work_is_abandoned_at_the_deadline`, in `shutdown.rs`'s tests: `within` given a deadline
     and `std::future::pending::<()>()` returns `None`, awaited under an outer two-second
     `tokio::time::timeout`, so an unbounded await fails the test instead of hanging it.
5. `rust/fontaine-tui/examples/live_area.rs`: a `live_area exit` mode that renders notices and the
   box, then runs the watchdog's own path (`erase_live_on_stdout(exit_top.row())` followed by
   disabling raw mode), so the bytes and the cursor row can be checked in a real terminal. Add
   `exit` to the mode list in the example's module doc comment.
6. `rust/fontaine-tui/src/screen/tests.rs`: the tests below, plus a `Harness::cursor()` accessor
   reading the emulator's cursor for the emulator-based tests; the two `TestBackend` exit tests
   read `screen.backend().cursor_position()` instead.
7. Documentation and the master plan's Decisions line (see Documentation).

## Files to Modify

- `rust/fontaine-tui/src/screen.rs`
- `rust/fontaine-tui/src/view.rs`
- `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/src/shutdown.rs`
- `rust/fontaine-tui/src/screen/tests.rs`
- `rust/fontaine-tui/examples/live_area.rs`
- `docs/tui.md`, `docs/architecture.md`, `tasks/design/testing.md`
- `tasks/fontaine_harness_plan.md` (`## Decisions`, `### TUI`)
- `CHANGELOG.md`

## Decisions

- 2026-12-29: The row loop exists twice, over the backend (`erase_rows`) and over a writer
  (`erase_rows_to`), so the watchdog never takes the screen lock a stuck render may hold.
- 2026-12-29: On the watchdog path a held transcript tail stays visible on the screen, though it
  never reached scrollback.
- 2026-12-29: The cursor is parked on the terminal's last row rather than at the top of the erased
  rows.
- AFK: The `suspend` handover keeps today's erase from the frame area's top with the cursor left
  there, through a separate `Screen::clear_for_child`; parking `clear_live`'s cursor on the last row
  there would have a plain-stdout child scroll the held transcript rows into history and have them
  drawn and committed a second time.
- AFK: The two `TestBackend` exit tests assert the cursor through
  `screen.backend().cursor_position()`, since `Harness::cursor()` reads the emulated harness they do
  not use.
- Implementation: `clear_live_keeps_scrollback_and_blanks_the_rows_below_the_transcript` checks that the rows blank
  from the published row down instead of the whole live area, since the transcript rows above it
  stay on screen now.
- Implementation: `live_area exit` commits the transcript (`app.flush = true` and `commit_all`)
  before running the watchdog's erase, the way the last frame of a real exit does.
- Implementation: the exit erase starts at the welcome block's top row when a fresh conversation
  shows one, since the block is drawn inside the transcript rect above the chrome and never reaches
  scrollback; `ChromeTop` is renamed `ExitTop` for the wider row it now publishes.

## Documentation

- `docs/tui.md`, the intro paragraph ending "Leaving the UI writes whatever was still held back
  there too, so the conversation stays in the terminal." and `## Quitting`: leaving erases the
  message box and status bar and leaves the cursor on the terminal's last row, where the shell's
  prompt appears, and the watchdog does the same when teardown is still stuck at the deadline.
- `docs/architecture.md`, "Quitting the terminal UI": the watchdog erases the rows below the
  transcript, restores the terminal and ends the process.
- `tasks/design/testing.md`, "Reproducing terminal layout bugs": name `live_area exit` among the
  example's modes, and add `exit` to the mode list in the example's own module doc comment.
- `tasks/fontaine_harness_plan.md` `## Decisions`, end of `### TUI`: one dated line recording that
  the exit leaves the shell's prompt on the screen's last row.
- `CHANGELOG.md`, `## [Unreleased]` → `### Fixed`: an entry for the exit erasing the message box and
  status bar and leaving the cursor on the terminal's last row, ending "(#1089)".

## Testing Strategy

Unit tests in `rust/fontaine-tui/src/screen/tests.rs`:

- `erase_rows_to` through a `vt100::Parser` over a `Vec<u8>`, as the `emulated` module does for
  frames: rows above `top` keep their text, rows `top..height` are blank, the cursor ends at
  `(height - 1, 0)`, and the bytes hold no whole-screen erase (`ESC[2J`, `ESC[J`).
- `erase_rows_to` with `top >= height` writes no erase, only the cursor park, and `clear_live` with
  a published row at or below the terminal height blanks nothing and still leaves the emulator's
  cursor at `(height - 1, 0)`.
- `ExitTop` publication: after a render with just the box the published row is the box's top row
  (`height - 4`); a pristine conversation publishes the welcome block's top row until the first
  entry takes the block away; an open approval or a queued message moves it up by the rows that
  block takes; after `commit_all` it is the first row below the transcript; a clone read from
  another thread sees the same row.
- `clear_live` in the emulated harness after `commit_all`: the transcript rows (visible and in
  scrollback) are unchanged, every row from the published row down is blank, and the emulator's
  cursor is at `(height - 1, 0)`, read through the `Harness::cursor()` accessor.
- `clear_for_child` blanks the live area from its top and leaves the emulator's cursor at that top
  row, so a child writing there does not scroll the transcript rows above it into history.
- `clear_live_keeps_scrollback_and_blanks_the_rows_below_the_transcript` and
  `leaving_without_committing_loses_nothing_that_was_committed` are built on `Screen<TestBackend>`
  rather than the emulated harness, so they assert
  `screen.backend().cursor_position() == Position::new(0, height - 1)`.

## Manual Verification

1. In a real terminal (the tmux steps in `tasks/design/testing.md`, or Windows Terminal), run
   `cargo run -p fontaine` and then `/exit`. Expected: the message box and status bar are gone, the
   last transcript row is visible above, and the shell prompt sits on the bottom row (in tmux,
   `display -p '#{cursor_y}'` is `rows - 1`). Not automated because it needs a real terminal and a
   shell that prints its prompt after the process exits.
2. Watchdog path: `cargo build -p fontaine-tui --example live_area`, run `live_area exit` in the
   same terminal. Expected: `capture-pane -p -S - -E -` shows no `message ·` box and no status bar,
   each transcript row once, and nothing copied into scrollback; `display -p '#{cursor_y}'` is
   `rows - 1`. Not automated for the same reason; the bytes the erase writes are covered by
   the unit test.
