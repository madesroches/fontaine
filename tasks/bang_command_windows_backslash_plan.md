# Windows Backslashes in a `!` Command Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1053

## Overview
On Windows a `!` line with an unquoted Windows path loses its backslashes before the command runs:
`!dir c:\users` runs `dir c:users`. The transport is sound (the line reaches Git Bash's `sh`
unchanged); it is bash's own unescaping, which is right for a POSIX shell and is what Claude Code's
`!` does on Windows too. Keep that behavior and say so: document in the terminal UI docs that a `!`
line on Windows is parsed by Git Bash and how to keep a backslash in a path, and pin the escaping
and the quoted form with tests so the documented behavior cannot drift.

## Current State
- `AgentRuntime::run_user_shell` (`rust/fontaine-sdk/src/core/user_shell.rs:40-66`) hands the line
  unchanged to `shell_for(...)` on Windows with Git Bash (or to `powershell_for(...)` without it).
- `shell_for` (`rust/fontaine-sdk/src/tools/shell_tool.rs:751-779`) sets `through_env =
  settings.git_bash.is_some()`, so the command travels in `FONTAINE_SH_COMMAND` and
  `RUN_COMMAND_SCRIPT` (`rust/fontaine-sdk/src/tools/git_bash.rs:19`) evaluates it with `eval`.
  The text therefore arrives intact and is then parsed by bash, where an unquoted `\` escapes the
  next character (`c:\users` becomes `c:users`). `a_double_backslash_reaches_git_bash_as_written`
  (`rust/fontaine-sdk/tests/shell.rs:38`) pins the transport for the `shell` tool only.
- `docs/tui.md` "Shell commands" (~line 453) says a `!` line runs with the `shell` tool's
  environment and that on Windows without Git Bash it runs in PowerShell, but nothing says the
  line is parsed by Git Bash on Windows, and `docs/terminal.md` does not mention `!` shell parsing
  either. `docs/tools.md` (~line 363) covers only the without-Git-Bash fallback.
- No test types a mid-command backslash into a `!` line. The sibling test
  `a_trailing_backslash_in_a_bang_command_stays_in_the_command`
  (`rust/fontaine-tui/tests/tui.rs:1230`) covers the input box keeping a trailing `\`, not the
  shell's parse.

## Design
No behavior change. `!` stays Git Bash on Windows, like Claude Code and like the `shell` tool.

1. **Document the surface.** In `docs/tui.md` "Shell commands", add one bullet after the
   environment/PowerShell bullet: on Windows with Git Bash the line is parsed by Git Bash as a
   POSIX command, so an unquoted backslash escapes the next character (`!dir c:\users` runs `dir
   c:users`); quote the path (`!dir 'c:\users'`), use forward slashes (`!dir c:/users`), or pass
   the native command to `cmd` as one quoted argument (`!cmd //c 'dir c:\users'`).
2. **Record the decision** in this plan's `## Decisions` section; parity with Claude Code, so no
   master-plan Decisions line (the harness plan records deviations only).
3. **Pin the behavior** through typed `!` lines in `rust/fontaine-tui/tests/tui.rs`, next to the
   trailing-backslash test.

## Implementation Steps
1. `docs/tui.md` "Shell commands": the bullet above.
2. `rust/fontaine-tui/tests/tui.rs`: the tests under Testing Strategy.
3. `CHANGELOG.md` `[Unreleased]` `### Changed`: a line naming the decision and the docs, `(#1053)`.

## Files to Modify
- `docs/tui.md`
- `rust/fontaine-tui/tests/tui.rs`
- `CHANGELOG.md`

## Trade-offs
The issue offers a second route: a prefix or a setting that runs a `!` line through `cmd /c` or
PowerShell as typed. Rejected. It needs a new user-scope key or a new line syntax (with
validation, project-scope rules, history/completion and remote-device parity — a device sends a
`!` line as typed, so the host's setting would apply there too), and it departs from Claude Code,
whose `!` is bash on Windows. The three documented forms already do what a user wants
(`!dir 'c:\users'`, `!dir c:/users`, or `!cmd //c 'dir c:\users'`), and the existing PowerShell
route (`!powershell -EncodedCommand ...`, or running without Git Bash) stays available.

`docs/terminal.md` is not changed: it owns terminal setup (keys, tmux, colours), and its
`\` then Enter row already scopes that rule to the input box, not to shell parsing. The page that
owns `!` lines is `docs/tui.md` "Shell commands".

## Decisions
- 2026-12-29: Keep `!` as Git Bash on Windows (Claude Code parity) and document the quoting,
  instead of adding a native-shell route; test-pin the unquoted escape, the quoted path and the
  `cmd //c` recipe.

## Documentation
- `docs/tui.md` "Shell commands": the Windows parsing bullet in Design step 1.

## Testing Strategy
In `rust/fontaine-tui/tests/tui.rs`, typed with `type_text` and `press(KeyCode::Enter)` like the
sibling `!` tests (they run through `run_user_shell` over real Git Bash on the Windows CI leg and
`/bin/sh` on Linux):
- `an_unquoted_backslash_in_a_bang_command_is_an_escape`: `!printf '%s\n' c:\users` → an output
  line `c:users`. Pins the reported behavior.
- `a_quoted_backslash_in_a_bang_command_reaches_the_command`: `!printf '%s\n' 'c:\users'` → an
  output line `c:\users`. Pins the quoted form the docs recommend.
- `#[cfg(windows)] a_bang_command_reaches_cmd_with_its_path_quoted`: `!cmd //c 'echo c:\users'`
  → an output line `c:\users`. Pins the documented native-shell recipe on the Windows CI leg; it
  cannot run off Windows.

A unit test cannot reach any of this: the behavior under test is bash's own parse of the command
text, reached only through a real shell.

## Open Questions
None.
