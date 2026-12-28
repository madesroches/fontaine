# Trailing Backslash on a `!` Command Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1050

## Overview
Pressing Enter on input ending in a backslash replaces the backslash with a newline, so a terminal
without Shift+Enter has a newline key. The rule runs before the input is classified, so it also
rewrites a `!` shell command or a `/` command, where a trailing backslash is literal: on Windows
`!dir C:\` loses its backslash, does not run, and a second Enter runs `dir C:` — a drive-relative
path. Narrow the continuation to message text: a `!` or `/` input is submitted exactly as typed.

## Current State
- `App::enter` (`rust/fontaine-tui/src/app.rs:2552-2561`) applies `text.ends_with('\\')` before
  anything else: it backspaces the backslash and inserts `\n`. `App::message_key`
  (`app.rs:2485`) sends the `submit` key there as `enter(false)`. The rule therefore precedes the
  `!` classification (`app.rs:2579`), the mid-turn queue (`app.rs:2582-2584`) and the
  `Action::Submit` path (`app.rs:2601`).
- `TuiAction::Newline` (`app.rs:2486-2490` — Shift+Enter, Alt+Enter, Ctrl+J) inserts a newline
  into any input and does not look at the text, so multi-line `!` commands stay possible through
  those keys.
- A `/` input is not classified in `enter`: it is trimmed and returned as `Action::Submit`, then
  `parse_command` (`rust/fontaine-tui/src/commands.rs:786-788`) trims it and requires a leading
  `/`; the command runs in `Ui::submit` (`rust/fontaine-tui/src/ui/mod.rs:1153`).
- The attach client (`rust/fontaine-tui/src/remote/client_ui.rs`) drives the same
  `App::handle_input` and forwards `Action::Submit` / `Action::Shell` text verbatim, so one fix
  covers the host TUI and a paired device.
- The execution route is sound already: `run_user_shell`
  (`rust/fontaine-sdk/src/core/user_shell.rs:40-66`) hands the command unchanged to
  `shell_for(...)`, which carries it in `FONTAINE_SH_COMMAND` on Windows
  (`rust/fontaine-sdk/src/tools/git_bash.rs:40`) and in `-EncodedCommand` on PowerShell.
  `rust/fontaine-sdk/tests/shell.rs` pins that for the `shell` tool
  (`a_double_backslash_reaches_git_bash_as_written`); nothing pins it for `run_user_shell`.
- No test types a trailing backslash; `docs/terminal.md:17` and `docs/tui.md:336` describe the
  continuation without its scope.

## Design
In `enter`, skip the continuation for a command line — text whose trimmed start is `!` or `/`:

```rust
let text = self.input.text();
// A trailing backslash continues the message on a new line, for terminals that cannot
// tell Shift+Enter from Enter. A `!` or `/` line is a command, where a trailing
// backslash is literal (a Windows path) and a newline would rewrite it.
let command_line = text.trim_start().starts_with(['!', '/']);
if newline || (text.ends_with('\\') && !command_line) {
    if !newline {
        self.input.backspace();
    }
    self.input.insert('\n');
    return Action::None;
}
```

One condition, placed where the rule already sits, so every path below it (the `!` arm, the queue
arm, the view arm and `Submit`) sees the typed text. Message text is untouched: `hi\` then Enter
still continues the line. The leading whitespace is trimmed because both classifications trim:
`parse_command` on a `/` line, and `enter_in_view`'s `!` test (`app.rs:2609-2615`).

## Implementation Steps
1. `rust/fontaine-tui/src/app.rs`: narrow the rule in `enter` as above.
2. `rust/fontaine-tui/src/app/tests.rs`: the unit tests below; `rust/fontaine-tui/src/remote/client_ui.rs`: one row in the attach client's table.
3. `rust/fontaine-sdk/tests/user_shell.rs` (new, `#![cfg(windows)]`): the `run_user_shell` test
   below.
4. `docs/terminal.md`, `docs/tui.md`: state the rule's scope.
5. `CHANGELOG.md`: a Fixed entry naming the bug: a `!` command ending in `\` lost the backslash
   and did not run.

## Files to Modify
- `rust/fontaine-tui/src/app.rs`
- `rust/fontaine-tui/src/app/tests.rs`
- `rust/fontaine-tui/src/remote/client_ui.rs` (one table row in an existing test)
- `rust/fontaine-sdk/tests/user_shell.rs` (new)
- `docs/terminal.md`
- `docs/tui.md`
- `CHANGELOG.md`

## Trade-offs
The issue offers two narrowings: exempt `!` and `/` inputs, or honor the continuation only when
the backslash follows whitespace. The second was rejected: Claude Code documents `\` then Enter
as the newline key for prompts with no whitespace condition, and under the whitespace rule
`hello\` then Enter would submit `hello\` — the documented newline key turning into a stray
backslash for the terminals that rely on it. Exempting command lines fixes the reported bug and
leaves the documented key as it is.

The issue's bullet about a Windows message ending in a path (`the path is C:\`) is not addressed:
changing it means the whitespace rule above, which costs more than it buys. Claude Code behaves
the same way, so this is parity, not a deviation, and no master-plan Decisions line is needed.

## Documentation
- `docs/terminal.md` "New lines in the message box": the `\` then Enter row says it works in a
  message; a `!` shell command or a `/` command is sent as typed and keeps a trailing backslash.
- `docs/tui.md` Keys table, Enter row (line ~336): the trailing `\` continuation applies to a
  message, not to a `!` or `/` line.
- `docs/tui.md` "Shell commands" (line ~441): the command runs exactly as typed, so a trailing
  `\` (a Windows path such as `dir C:\`) is kept; Alt+Enter, Shift+Enter or Ctrl+J still break a
  long command over lines.

## Testing Strategy
Unit tests in `rust/fontaine-tui/src/app/tests.rs` (type with `type_text`, then
`press(&mut app, KeyCode::Enter)`):
- `!dir C:\` + Enter → `Action::Shell("dir C:\\".into())` and the input is empty. Pins the
  reported bug.
- `!echo a \` (backslash after whitespace) + Enter → `Action::Shell("echo a \\".into())`: the
  exemption is by command-line prefix, not by whitespace.
- `!dir C:\` while `app.running` → `Action::Queue(Queued::Shell("!dir C:\\".into()))`: the
  mid-turn path keeps the backslash too.
- `/status\` + Enter → `Action::Submit("/status\\".into(), Vec::new())`, and ` /status\` with a
  leading space likewise: a `/` line is submitted as typed, not continued.
- `hi\` + Enter → `Action::None` with the input `hi\n`, then `there` + Enter →
  `Action::Submit("hi\nthere".into(), Vec::new())`: the newline key still works in a message.

In the attach client's `a_host_that_classifies_lines_gets_every_line_as_typed`
(`rust/fontaine-tui/src/remote/client_ui.rs:983`), add `("!dir C:\\", "!dir C:\\")` to the
table: a paired device sends the command as typed.

Windows integration test `rust/fontaine-sdk/tests/user_shell.rs` (`#![cfg(windows)]`,
`#[path = "core_common/mod.rs"] mod common;`), mirroring `tests/shell.rs`:
`a_trailing_backslash_in_a_bang_command_reaches_git_bash_as_written` — assert
`common::git_bash().is_some()` (Git for Windows is on the Windows CI image), build a runtime with
`common::runtime::build(&World::new(), PermissionMode::Manual, Vec::new(), false).runtime`, run
`runtime.run_user_shell(r"printf '%s\n' 'C:\'").await.unwrap()`, and assert exit code `0` and an
output line equal to `C:\`. Only a real Git Bash can catch the MSYS double-parse that halves a
backslash, which is why this check lives on the Windows leg and not in a unit test.

## Manual Verification
1. On Windows in a real terminal, run `fontaine`, type `!printf '%s\n' 'tail\'` and press Enter.
   Expected: the line runs as typed and the output shows `tail\`; no newline is inserted in the
   input. Why manual: the unit tests stop at `Action::Shell` and the SDK test starts at
   `run_user_shell`, so only a real terminal covers the keystroke path between them, and a
   failure there is plain on screen.

## Open Questions
None.
