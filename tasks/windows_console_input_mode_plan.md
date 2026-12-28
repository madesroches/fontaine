# Windows Console Input Mode Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1055

## Overview

On Windows the TUI reads keys through crossterm's console-record reader, and how those records
decode depends on the console input buffer's mode bits — state shared by every process on that
console. When `ENABLE_VIRTUAL_TERMINAL_INPUT` (`0x0200`) is left set — by a child process that
died before restoring it, or by whatever ran before the TUI in the same console — the console
hands the TUI the terminal's VT bytes as character records: Esc, Enter, Tab and Ctrl-C are
dropped, and `[`, `A`, `B` arrive as typed characters. In the question dialog that traps the user:
arrow keys type `[A`/`[B` into the "Other" row, Enter does not confirm, Esc does not decline and
Ctrl-C does not interrupt or quit, so the only way out is killing the terminal.

This change makes the TUI claim the console input mode itself, at startup (the workspace trust
prompt included) and whenever the reader is about to wait for a key, so a dirty console is
corrected before the next key is decoded. It also lets a paste land in the question dialog's
"Other" field, which `App::dispatch_input` currently swallows there.

## Current State

- **Reader.** `read_terminal` (`rust/fontaine-tui/src/lib.rs:851`) polls `event::poll(100 ms)` and
  reads `event::read()` from crossterm, with `paste_burst::coalesce` for a Windows burst. It is the
  one reader behind all three terminal surfaces: `run` (`lib.rs:939`), the setup screen
  (`setup.rs:215`) and the `fontaine attach` client (`remote/client_ui.rs:697`).
- **Raw mode.** `enable_raw_mode()` is called at `lib.rs:910`, again after a child hands the
  terminal back (`lib.rs:963`), at `setup.rs:198`/`259` and at `remote/client_ui.rs:664`.
  crossterm 0.29's Windows implementation clears only
  `ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT`
  (`crossterm-0.29.0/src/terminal/sys/windows.rs:24-41`); it neither clears nor restores
  `ENABLE_VIRTUAL_TERMINAL_INPUT`. Nothing else in Fontaine reads or writes the console input mode.
- **Decoder.** crossterm's `parse_key_event_record` maps named virtual keys (`VK_UP`, `VK_RETURN`,
  `VK_ESCAPE`, …) to key codes; any other record whose `u_char` is `0x00..=0x1f` goes through
  `get_char_for_key` (`ToUnicodeEx` on the record's virtual key). A VT byte from a VT-input console
  carries no virtual key, so Esc (`0x1b`), Enter (`0x0d`), Tab (`0x09`) and Ctrl-C (`0x03`) decode
  to nothing and are dropped, while `[` (`0x5b`) and `A`/`B` decode to `KeyCode::Char`.
- **Question dialog.** `App::handle_key` (`app.rs:1571`) maps Ctrl-C to `TuiAction::Interrupt`
  before any layer dispatch; with the turn running that is `Action::Interrupt`, which ends the turn
  as `TurnEnd::Interrupted` and lets `settle_turn` (`ui/turn.rs:1820`) call `App::deny_pending`,
  declining the root agent's questions. `Layer::Question` goes to `question_key` → 
  `QuestionPanel::handle_key_at` (`question.rs:190-260`), which handles `KeyCode::Up` / `Down` /
  `Tab` before the catch-all that forwards other keys to `InputBuffer`. Esc declines from an option
  row and returns the highlight to the options from the "Other" row. Rendering (`QuestionPanel::body`,
  `view::draw_overlay`) wraps every line to the block's inner width and draws the bordered block;
  it needs no change.
- **Paste.** `App::dispatch_input`'s paste arm (`app.rs:1427-1450`) routes paste to Accounts, Roles
  and Elicitation only; `Some(_) => {}` drops it for everything else, so a paste aimed at the "Other"
  row does nothing.

## Design

### 1. `rust/fontaine-tui/src/console.rs` (new)

```rust
/// The console input mode the TUI reads in: raw, and without VT input, so a key press reaches the
/// reader as a record carrying its virtual key code.
pub fn claimed(mode: u32) -> u32;

/// Puts the console input buffer in `claimed` mode. Best-effort: a stdin that is not a console (a
/// pipe in tests, a redirected run) has no mode to claim, and nothing else is worth failing the
/// session over.
pub fn claim_input();
```

- `claimed` is a pure mask over the four bits the TUI must own: `ENABLE_PROCESSED_INPUT` (`0x0001`),
  `ENABLE_LINE_INPUT` (`0x0002`), `ENABLE_ECHO_INPUT` (`0x0004`) — the three crossterm's raw mode
  clears — plus `ENABLE_VIRTUAL_TERMINAL_INPUT` (`0x0200`). Everything else (`ENABLE_WINDOW_INPUT`,
  `ENABLE_MOUSE_INPUT`, `ENABLE_QUICK_EDIT_MODE`, `ENABLE_EXTENDED_FLAGS`) is preserved.
- `claim_input` is `#[cfg(windows)]`: `GetStdHandle(STD_INPUT_HANDLE)`, `GetConsoleMode`,
  `SetConsoleMode` with `claimed(mode)` when it differs, all errors ignored. Elsewhere (and in the
  unit-test build on any OS) it is an empty function.
- `windows-sys` gains the `Win32_System_Console`, `Win32_System_IO` and `Win32_System_Pipes`
  features in `rust/Cargo.toml`: the first for `GetStdHandle`, `GetConsoleMode`, `SetConsoleMode`
  and `CreatePseudoConsole`, the second for the pseudoconsole test's `ReadFile`/`WriteFile`, the
  third for its `CreatePipe` (0.101.0 gates `ReadFile`/`WriteFile` behind `Win32_System_IO` and
  `CreatePipe` behind `Win32_System_Pipes`). The test's remaining calls — `CreateProcessW`,
  `InitializeProcThreadAttributeList`, `UpdateProcThreadAttribute`, `CloseHandle` — need only
  `Win32_System_Threading`, `Win32_Storage_FileSystem` and `Win32_Foundation`, which the workspace
  already enables. `fontaine-tui/Cargo.toml` takes `windows-sys.workspace = true` under
  `[target.'cfg(windows)'.dependencies]`.

### 2. Call sites (`rust/fontaine-tui/src/lib.rs`, `rust/fontaine-tui/src/trust_prompt.rs`)

- Declare `pub mod console;` in the crate root (`claim_input` stays public so the probe example of
  step 5 drives the production function; `fontaine-tui` is not the published SDK surface).
- Call `console::claim_input()` once right after `enable_raw_mode()` at `lib.rs:910`, so the first
  poll already reads in the claimed mode.
- Call it on every `read_terminal` loop iteration *after* the `pause.requested` branch and
  immediately before `event::poll`. While a child owns the terminal the loop parks in that branch
  (setting `pause.parked`, sleeping 20 ms and retrying), so a claim at the top of the iteration
  would change the shared console mode underneath the handoff to the suspended child; after the
  branch the terminal is ours again. The reader waits at most 100 ms per poll, so a child that
  dirties the shared console input buffer — a background shell job, a background agent's tool
  call, the status-line script — is corrected before the next key is decoded. This one call also
  covers the setup screen and the attach client, which share the reader.
- The trust prompt reads keys in its own loops — `ask` polls `event::poll`/`event::read` itself
  after `ratatui::try_init()`, and `ask_linear` polls through `next_key` after its own
  `enable_raw_mode()` — and never goes through `read_terminal`, while `run` claims only once the
  prompt has been answered. Both paths therefore call `console::claim_input()` themselves right
  after their raw-mode setup, before the first poll: `ask` right after `ratatui::try_init()`
  returns, `ask_linear` right after `enable_raw_mode()` (so every `next_key` poll in `ask_with` is
  covered).

### 3. Paste into the question dialog

- `QuestionPanel::handle_paste(&mut self, text: &str)`: clean the text with the existing `clean`
  in `question.rs`, the same cleaner a typed single-line answer is rendered through: `\n` and `\t`
  become a space and every other control character, `\r` included, is dropped, so a pasted CRLF
  yields one space rather than two. Ignore an empty result, otherwise move the highlight to the
  "Other" row (as typing a character does) and append the text to `InputBuffer` with `insert_str`.
- `App::dispatch_input`: add `Some(Layer::Question)` to the paste match, calling the front panel's
  `handle_paste`. Nothing else about the paste path changes.

## Implementation Steps

1. Add `console.rs` (mask, `claim_input`, unit tests), the `Win32_System_Console`, `Win32_System_IO`
   and `Win32_System_Pipes` features on `windows-sys` and the `fontaine-tui` dependency; declare
   the module in `lib.rs`.
2. Call `claim_input()` after `enable_raw_mode()` in `run`; in `read_terminal`'s loop, after the
   pause branch and immediately before `event::poll`, with a comment saying why the mode is
   re-claimed on every read rather than once; and in both trust-prompt paths, `ask` after
   `ratatui::try_init()` and `ask_linear` right after `enable_raw_mode()`.
3. Add `QuestionPanel::handle_paste` and wire `Layer::Question` into `App::dispatch_input`'s paste
   arm.
4. Add `rust/fontaine-tui/examples/console_probe.rs`: enables raw mode on its own console, applies
   `--vt-input` (sets `0x0200`, simulating a console left dirty), applies `--claim` (calls
   `console::claim_input()`), and writes the report below to the file named by `--report`, flushing
   every line as it is written. `--count` counts key *presses* and `--deadline` is in milliseconds;
   the probe exits at whichever of the two is reached, and with neither it uses a default deadline.
   On non-Windows it writes `unsupported` and exits. The report is one event per line:
   - `mode=<hex>`: the input mode read back after raw mode and `--vt-input`, before any claim.
   - `claimed=<hex>`: the input mode read back after `--claim` (only with `--claim`).
   - `key <press|repeat|release> <code> <modifiers>`: one per `event::read()` key event, `<code>`
     crossterm's `KeyCode` (`Up`, `Enter`, `Char(x)`) and `<modifiers>` a `+`-joined set of
     `SHIFT`/`CONTROL`/`ALT`, or `-` for none.
   - `done <count|deadline> keys=<n>`: the last line, `<n>` the number of presses seen.
5. Add `rust/fontaine-tui/tests/windows_console.rs` with the regression test below. Two
   `CreatePipe` pairs feed `CreatePseudoConsole` (80x24): the input pipe's read end and the output
   pipe's write end go to the console. The child starts with `CreateProcessW` over a
   `STARTUPINFOEXW` whose attribute list carries `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` for the
   `HPCON` and with `EXTENDED_STARTUPINFO_PRESENT`, running the probe from
   `fontaine_testkit::example_bin("fontaine-tui", "console_probe")` with
   `--vt-input --claim --count 4 --report <file>`. A thread drains the pseudoconsole's output pipe
   so the console host never blocks on a full pipe. The test waits, under one deadline for the
   whole test, for the report file's `mode=` and `claimed=` lines before writing `\x1b[A`, `x`,
   `\r`, `\x03` to the input pipe, then waits for `done` and asserts the report. On timeout or
   assertion failure it closes the input pipe and the pseudoconsole, calls `TerminateProcess` and
   `WaitForSingleObject` on the child if it has not exited, closes every handle, and panics with
   the report it read. Then the no-claim companion: a second, fresh pseudoconsole and child run the
   probe with `--vt-input --deadline 2000 --report <file>` under its own bounded deadline, take the
   same four byte writes once its `mode=` line is in, and use the same timeout cleanup; the test
   asserts its broken-mode report — `mode=` with `0x0200` set, no `claimed=` line, the presses
   `Char([) -`, `Char(A) -`, `Char(x) -`, and no `Up`, `Enter` or `CONTROL` press — so an empty
   report or a console that stops delivering VT bytes in that mode fails the test.
6. Update `tasks/design/testing.md`, `CHANGELOG.md`.

## Files to Modify

- `rust/fontaine-tui/src/console.rs` (new)
- `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/src/app.rs`
- `rust/fontaine-tui/src/question.rs`
- `rust/fontaine-tui/src/trust_prompt.rs`
- `rust/fontaine-tui/examples/console_probe.rs` (new)
- `rust/fontaine-tui/tests/windows_console.rs` (new)
- `rust/fontaine-tui/Cargo.toml`, `rust/Cargo.toml`
- `tasks/design/testing.md`, `CHANGELOG.md`

## Trade-offs

- **Re-claim on every read** vs only at startup and after a child hands the terminal back: children
  keep running alongside the TUI (background shells, background agents, the status-line script), so
  a claim made only at startup can be undone mid-turn. Cost is two console calls per 100 ms idle
  poll, and only when the mode actually reads back different does the third call happen.
- **Claim the mode** vs teach `read_terminal` to reassemble VT sequences: the console records carry
  virtual keys and modifiers that a byte parser would have to reconstruct; crossterm already
  decodes them correctly when the console is in the mode it expects.
- **Leave the bit cleared on exit** rather than restoring what was found: the TUI did not set it,
  and handing a dirty mode back to the shell would only spread the problem.

## Testing Strategy

- Unit, all OS (`console.rs`): `claimed` clears `0x0001 | 0x0002 | 0x0004 | 0x0200` and preserves
  `0x0008`, `0x0010`, `0x0040`, `0x0080`; `claim_input()` is a no-op that does not panic when stdin
  is not a console (the test runner's stdin).
- Unit, all OS (`question.rs`, `app/tests.rs`): `handle_paste` appends to the "Other" field and
  selects its row; `\n`/`\t` become spaces and every other control character, `\r` included, is
  dropped, so a pasted `\r\n` becomes one space; an empty cleaned paste leaves the highlight where
  it was; a paste from an option row lands in the "Other" field; `Input::Paste` with a question
  panel open reaches the panel and leaves `app.input` empty; a multi-select panel keeps its toggles
  and the pasted text rides along as the answer's note.
- Windows-only integration (`tests/windows_console.rs`) — **the regression test for the reported
  bug**: a console created with `CreatePseudoConsole`, run with `--vt-input --claim --count 4`,
  reports `mode=` with `0x0200` set (the bit is dirty before the claim) and `claimed=` with `0x0200`
  clear, and the `\x1b[A`, `x`, `\r`, `\x03` written to the pseudoconsole arrive as the presses
  `Up -`, `Char(x) -`, `Enter -`, `Char(c) CONTROL` in that order (`release` lines are ignored; a
  release is not a key the dialog sees). This tier is the point: the question dialog's behaviour is
  decided by what the real Windows console host hands `ReadConsoleInputW`, which no unit test
  against a fake event stream can reproduce. A companion `--vt-input --deadline 2000` run without
  `--claim` writes its report until the deadline — the broken console drops Esc, CR and Ctrl-C, so
  four presses never arrive — and asserts `mode=` with `0x0200` set, no `claimed=` line, the presses
  `Char([) -`, `Char(A) -`, `Char(x) -`, and no `Up`, `Enter` or `CONTROL` press, so an empty report
  or a console that stops delivering VT bytes in that mode fails the test.
- Existing `question` tests (38, passing on Windows) stay green; `cargo test -p fontaine-tui`, and
  the workspace gates from AGENTS.md.

## Manual Verification

None required beyond the pseudoconsole test. For a quick look in the reporting terminal (Windows
Terminal), run `target\debug\examples\console_probe.exe --vt-input --claim --count 4 --report out.txt`
from `rust/` after `cargo build -p fontaine-tui --example console_probe`: pressing ↑, typing `x`,
Enter and Ctrl-C writes `mode=...`, `claimed=...`, the lines `key press Up -`,
`key press Char(x) -`, `key press Enter -`, `key press Char(c) CONTROL` and `done count keys=4`
to `out.txt`; dropping `--claim` and passing `--deadline 5000` shows the report a dirty console
produces, the bytes that used to reach the dialog.

## Documentation

- `CHANGELOG.md`: under `## [Unreleased]` / `### Fixed`, an entry for the Windows question dialog
  being unanswerable when the console was left in VT input mode, ending `(#1055)`.
- `tasks/design/testing.md`, "Reproducing terminal layout bugs": a short paragraph on running the
  TUI's console behaviour under a pseudoconsole (`CreatePseudoConsole` + `console_probe`), and that
  console input mode is shared state a child can dirty.
- No `docs/` page describes console input modes; the dialog's documented keys stay as they are.

## Open Questions

- **Test the production call sites** (Implementation Steps 2, 4–5; Testing Strategy): whether to
  extend the regression test to exercise the production reader's startup and re-claim path, which
  may require a testable reader entry point. The probe calls `console::claim_input()` directly, so
  the planned test would still pass if the call were removed from `run` or `read_terminal`, and it
  does not exercise the planned per-read recovery when a child dirties the mode during a session.
- **Close the window between `poll` and `read`** (Design §2, “Call sites”; Trade-offs): whether to
  define a way to prevent or handle shared-mode changes across the pending read, or to narrow the
  plan's guarantee. `read_terminal` calls `event::poll(100 ms)` and then `event::read()` without
  another claim, and crossterm's Windows `poll` only waits on the console input handle without
  checking the mode, so a child that changes the shared mode during the wait can leave the next
  input unusable; the planned pseudoconsole test does not cover a concurrent change, and a claim
  only before or after `poll` cannot repair records already produced under the dirty mode.
