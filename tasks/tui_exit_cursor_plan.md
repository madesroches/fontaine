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
  top down, one row at a time (`erase_rows`, `screen.rs:396`), then moves the cursor back up to
  `(0, top)`. `TerminalGuard::drop` (`rust/fontaine-tui/src/lib.rs:834`) calls it on exit and then
  `restore_terminal()` (`lib.rs:819`), which ends the synchronized update, turns bracketed paste
  off, shows the cursor and disables raw mode.
- The live area is bottom-anchored: it always ends on the terminal's bottom row (`screen.rs` module
  doc; `view::chrome`, `view.rs:88`). After the final `commit_all` frame (`lib.rs:766`) every held
  transcript row has gone to scrollback, so the live area is the message box, the status bar and
  whatever padding sits above them, and its top is the row under the transcript — the box's top
  border when there is no padding.
- `run` (`rust/fontaine-tui/src/lib.rs:912`) arms `ExitWatchdog` at the first quit request
  (`lib.rs:991`) with `restore_terminal` as its restore action. When the watchdog fires the live
  area is never erased and the cursor stays wherever the last frame left it — the input box's text
  row.
- The reported screen is that path. With remote control on, `drive` awaits
  `ui.remote_shutdown(...)` (`lib.rs:744`) before the final frame and before the guard's drop, and
  nothing bounds that await by the quit deadline. Teardown hangs there, the watchdog fires,
  `restore_terminal` shows the cursor in the box, and the shell prompt (PowerShell prints a newline
  first) lands on the box's bottom border row with the status bar still below it.
- The watchdog's contract (`rust/fontaine-tui/src/shutdown.rs:69`): its thread must not depend on
  the runtime, the screen, or any lock the interface holds, so it cannot clear the live area through
  `Screen`.

## Design

**The rows an exit erases are the rows below the transcript.** `view::draw_widgets` (`view.rs:146`)
lays out the transcript first (`Constraint::Min(0)`) and every interface row below it — any open
prompt, queued messages, the todo list, the spinner, the message box, the status bar, the agent
list. `view::draw` (`view.rs:138`) returns `transcript.bottom()`: the first row of that block, in
terminal rows.

**Publish that row after every frame.** `Screen` holds a `ChromeTop` handle — a clone of an
`Arc<AtomicU16>`, `u16::MAX` until the first frame so nothing of ours is erased before one is drawn
— written at the end of `Screen::draw_frame` (`screen.rs:569`) from the value `view::draw` returns,
and handed out by `Screen::chrome_top()`. A frame that fails to draw leaves the previous value.

**Exit erases from the published row down and parks the cursor on the last row.**

- `Screen::clear_live` erases from the published row instead of the frame area's top, down to the
  terminal's current height, and leaves the cursor at `(0, height - 1)` (where `erase_rows` already
  ends). In the orderly exit the final `commit_all` frame has committed the transcript into
  scrollback, so this erases blank padding, the box and the status bar. In `/memory`'s editor
  handover (`suspend`, `lib.rs:956`) it leaves the held transcript tail visible while the editor
  runs rather than blanking it.
- The watchdog erases the same rows straight on stdout, since it may not touch the screen or its
  backend: `screen::erase_live_on_stdout(top)` reads the terminal's current height
  (`crossterm::terminal::size()`) and writes `MoveTo(0, row)` + `Clear(CurrentLine)` for every row
  in `top..height`, then parks the cursor at `(0, height - 1)`. The row loop is
  `erase_rows_to(out: &mut impl Write, top: u16, height: u16)`, which a unit test drives directly.
  `run` clones the `ChromeTop` handle into the restore closure it arms: end the synchronized
  update, erase, then `restore_terminal()`. The erase must come before `restore_terminal` disables
  raw mode, because crossterm restores the console's output mode there and the escape sequences
  would then be printed as text on conhost. With no screen (screen-reader mode) only
  `restore_terminal()` runs.
- Erasing row by row, never one erase to end of screen, is deliberate: tmux moves the visible rows
  into its scrollback on the latter (`erase_rows`'s doc comment).

```
quit latches ──► on_quit(deadline) ──► ExitWatchdog armed with restore_exited_terminal(chrome_top)
                                              │
  deadline passes ────────────────────────────┴─► stdout: EndSynchronizedUpdate
                                                   stdout: erase rows chrome_top..height
                                                   stdout: MoveTo(0, height - 1)
                                                   restore_terminal()
                                                   process::exit(0)
```

## Implementation Steps

1. `rust/fontaine-tui/src/view.rs`: `draw_widgets` returns the transcript rect's bottom row, and
   `draw` returns it (`pub fn draw(...) -> u16`). Update the two call sites (`screen.rs:570`,
   `screen/tests.rs:989`).
2. `rust/fontaine-tui/src/screen.rs`:
   - Add `pub struct ChromeTop` (clone of `Arc<AtomicU16>`, `row()` accessor, initial `u16::MAX`,
     doc comment saying what it is and why it is published).
   - `Screen` holds one; `draw_frame` publishes the row `view::draw` returned; `chrome_top()`
     returns a clone.
   - `erase_rows` takes the height as an argument and leaves the cursor on the last row; and
     `Screen::clear_live` erases from `chrome_top().row()` to the height without moving the cursor
     back up.
   - Add `erase_rows_to` (writer-based) and `pub fn erase_live_on_stdout(top: u16)`.
3. `rust/fontaine-tui/src/lib.rs`: keep the `ChromeTop` clone from the screen `run` builds
   (`lib.rs:924`) and pass it through `on_quit` into the watchdog's restore closure (`lib.rs:991`),
   via a new `restore_exited_terminal(chrome_top: Option<ChromeTop>)` that ends the synchronized
   update, calls `screen::erase_live_on_stdout`, then `restore_terminal()`.
4. `rust/fontaine-tui/examples/live_area.rs`: a `live_area exit` mode that renders notices and the
   box, then runs the watchdog's own path (`erase_live_on_stdout(chrome_top.row())` followed by
   disabling raw mode), so the bytes and the cursor row can be checked in a real terminal.
5. `rust/fontaine-tui/src/screen/tests.rs`: the tests below, plus a `Harness::cursor()` accessor
   reading the emulator's cursor.
6. Documentation and the master plan's Decisions line (see Documentation).

## Files to Modify

- `rust/fontaine-tui/src/screen.rs`
- `rust/fontaine-tui/src/view.rs`
- `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/src/screen/tests.rs`
- `rust/fontaine-tui/examples/live_area.rs`
- `docs/tui.md`, `docs/architecture.md`, `tasks/design/testing.md`
- `tasks/fontaine_harness_plan.md` (`## Decisions`, `### TUI`)

## Trade-offs

- **The watchdog erases on stdout instead of through `Screen`**: the row loop exists twice, over a
  backend and over a writer, but the watchdog keeps its independence from the screen lock (a stuck
  render holds it) and from the backend the main thread writes frames through.
- **Erase from below the transcript, not from the frame's top**: the live area can cover the whole
  screen with held transcript rows in it, so its top is row 0 for a long conversation. Erasing from
  there when the watchdog fires would wipe the visible transcript, not just the interface rows.
- **A held transcript tail stays on screen when the watchdog fires**, though it never reached
  scrollback: scrolling back will not show it. Erasing the whole live area would lose it from the
  screen as well.
- **`drive`'s `remote_shutdown` await is not bounded by the quit deadline here**: the watchdog is
  the backstop for any slow teardown and the terminal is now right either way.
- **The cursor is parked on the screen's last row**, as the issue asks, rather than at the top of
  the erased rows; when the live area has padding above the box the prompt sits a few blank rows
  below the transcript.

## Decisions

## Documentation

- `docs/tui.md`, the intro paragraph ending "Leaving the UI writes whatever was still held back
  there too, so the conversation stays in the terminal." and `## Quitting`: leaving erases the
  message box and status bar and leaves the cursor on the terminal's last row, where the shell's
  prompt appears, and the watchdog does the same when teardown is still stuck at the deadline.
- `docs/architecture.md`, "Quitting the terminal UI": the watchdog erases the rows below the
  transcript, restores the terminal and ends the process.
- `tasks/design/testing.md`, "Reproducing terminal layout bugs": name `live_area exit` among the
  example's modes.
- `tasks/fontaine_harness_plan.md` `## Decisions`, end of `### TUI`: one dated line recording that
  the exit leaves the shell's prompt on the screen's last row.

## Testing Strategy

Unit tests in `rust/fontaine-tui/src/screen/tests.rs`:

- `erase_rows_to` through a `vt100::Parser` over a `Vec<u8>`, as the `emulated` module does for
  frames: rows above `top` keep their text, rows `top..height` are blank, the cursor ends at
  `(0, height - 1)`, and the bytes hold no whole-screen erase (`ESC[2J`, `ESC[J`).
- `ChromeTop` publication: after a render with just the box the published row is the box's top row
  (`height - 4`); an open approval or a queued message moves it up by the rows that block takes;
  after `commit_all` it is the first row below the transcript; a clone read from another thread sees
  the same row.
- `clear_live` in the emulated harness after `commit_all`: the transcript rows (visible and in
  scrollback) are unchanged, every row from the published row down is blank, and the emulator's
  cursor is at `(0, height - 1)`.
- `clear_live_keeps_scrollback_and_blanks_the_live_rows` and
  `leaving_without_committing_loses_nothing_that_was_committed` also assert
  `screen.backend().cursor_position() == Position::new(0, height - 1)`.

## Manual Verification

1. In a real terminal (the tmux steps in `tasks/design/testing.md`, or Windows Terminal), run
   `cargo run -p fontaine` and then `/exit`. Expected: the message box and status bar are gone, the
   last transcript row is visible above, and the shell prompt sits on the bottom row (in tmux,
   `display -p '#{cursor_y}'` is `rows - 1`). Not automated because it needs a real terminal and a
   shell that prints its prompt after the process exits.
2. Watchdog path: `cargo build -p fontaine-tui --example live_area`, run `live_area exit` in the
   same terminal. Expected: `capture-pane -p -S - -E -` shows no `message ·` box and no status bar,
   each transcript row once, the cursor on the bottom row, and nothing copied into scrollback. Not
   automated for the same reason; the bytes the erase writes are covered by the unit test.

## Open Questions

- Should `drive`'s `remote_shutdown` await also be bounded by the quit deadline? It is what let the
  watchdog take over in the reported session, and the documented promise is that the whole exit
  shares the two-second budget.
