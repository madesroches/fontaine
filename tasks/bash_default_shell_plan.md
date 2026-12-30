# Bash by Default for the Command Shell Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1043

## Overview

Every command Fontaine runs — the `shell` tool, `monitor`, hook commands, the status line, `!`
lines and the `shell`-backed skill lines — goes through `sh -c` on Linux and macOS. On Debian and
Ubuntu `sh` is dash, so bash syntax that Claude Code skills and prompts assume (here-strings,
`$'…'`, `[[ … ]]`, arrays, `set -o pipefail`) fails. This plan runs those commands with `bash -c`
when a bash is found at startup and falls back to `sh -c` when none is, with one shell selection
for every call site so there is a single command shell throughout (#1043).

## Current State

- `tools/command_shell.rs` decides the shell for configured command strings (hooks, status line):
  `CommandShell::{Sh, GitBash(GitBash), PowerShell(PowerShellSettings)}`. `select(windows,
  git_bash, powershell)` returns `Sh` off Windows and `invocation()` hardcodes `program: "sh"` for
  `Sh` and `GitBash` (`command_shell.rs:67`). Module doc: "`sh` where there is one, Git Bash's on
  Windows".
- `tools/shell_tool.rs` spawns the interpreter itself, never through `CommandShell`:
  `ShellTool::launch` and `launch_tracked` pass `OsStr::new("sh")` (`shell_tool.rs:185`, `:198`,
  `:207`); the tracked wrapper's `$0` is the literal `"sh"` (`:203`). `ShellTool::run` — the path
  `!` lines take through `core/user_shell.rs:59` — delegates to rig's `Shell::run`, which spawns
  `OsStr::new("sh")` inside rig-tools (`shell.rs:216`) and cannot be told otherwise. The tool
  description says "with `sh -c`" and "a fresh `sh`" (`shell_tool.rs:440`, `:449`).
- `tools/jobs/tools.rs:545` `MonitorTool` launches through `ShellTool::launch`, so it inherits
  whatever `launch` does; its `command` parameter description says "run with `sh -c`" (`:517`).
- Discovery exists only for Windows: `git_bash::discover` and `powershell::discover` run in
  `assemble.rs`'s `shells()` (Windows only; off Windows it returns `Shells::default()`), and the
  result is threaded `Shells` → `SessionPrep` → `AgentSetup` → `core::agent::Setup` →
  `RegistryParams`/`ShellSettings` and `command_shell(git_bash, powershell)`.
- Shell analysis (`tools/preclassify.rs`, `tools/shell_edit.rs`) parses with `brush-parser`
  0.5.0's bash-mode defaults (`ParserOptions::default()`: `sh_mode: false`, extglob on), so its
  AST already models bash: `[[ … ]]` is `CompoundCommand::ExtendedTest` and arithmetic
  `CompoundCommand::Arithmetic` (both mark the analysis `unanalyzed`), process substitution is
  walked, brace patterns are detected by `has_brace_pattern` and clear the word's `literal`,
  ANSI-C quoting is `WordPiece::AnsiCQuotedText` (an expanding piece, so `literal` is `None`).
  What is missing is not the modelling but the pinned coverage of the bash-only constructs the
  same text meant differently under dash.

## Design

### One shell selection, discovered once

Add to `tools/command_shell.rs`:

```rust
/// Overrides discovery with the path of the POSIX command shell.
pub const SHELL_OVERRIDE_VAR: &str = "FONTAINE_SHELL_PATH";

/// The POSIX command shell: the `bash` found at startup, or `sh` when none was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PosixShell {
    /// What is spawned: an absolute path when discovered, else `sh` resolved on `PATH`.
    pub program: PathBuf,
    /// How tool descriptions and the docs name it: the program's file stem (`bash`, `sh`).
    pub name: String,
}
```

- `PosixShell::sh()` → `{ program: "sh", name: "sh" }`; `PosixShell::from_path(path)` → `name` is
  the lowercased file stem, so an override naming `zsh` describes itself honestly as `zsh -c`.
  `impl Default` is `sh()`, so `ShellSettings::default()` and every existing test keep `sh`.
- `discover(probe: &git_bash::Probe<'_>) -> Result<PosixShell, ShellError>` mirrors the Git Bash
  discovery: `FONTAINE_SHELL_PATH` when set and non-empty wins and must name a file (else
  `ShellError::BadOverride`, a startup error, exit code 2, like `FONTAINE_GIT_BASH_PATH`);
  otherwise the first `bash` that is a file in `PATH`, as an absolute path; otherwise
  `PosixShell::sh()`. The `PATH` searched is the startup environment's (the same `env` the
  Windows discovery reads), not `[env] PATH`: an `[env]` PATH entry must not be able to swap the
  interpreter under the guardian.
- `CommandShell::Sh` becomes `CommandShell::Posix(PosixShell)`; `select` grows the `posix`
  argument and returns it off Windows. `invocation()` spawns `posix.program` with `["-c", …]`.
  `CommandShell::GitBash` keeps `sh` (Git for Windows' `sh` is bash in POSIX mode, so Windows
  behavior is unchanged).

### Threading

`Shells` gains `posix: PosixShell`, filled by `shells()` on every platform (on Windows it stays
`sh()`, unused), and it travels the path `git_bash` already takes: `SessionPrep` → `AgentSetup`
(new `pub posix_shell: PosixShell`, a public field — CHANGELOG note) → `core::agent::Setup` →
`RegistryParams` → `ShellSettings.posix`, plus `core::agent::command_shell(posix, git_bash,
powershell)`. `Setup` and `RegistryParams` are crate-internal or constructed by the host; the two
test helpers that build `AgentSetup` literals (`fontaine-tui/tests/common/mod.rs`,
`fontaine-sdk/tests/core_common/runtime.rs`) and `fontaine-tui/src/ui/tests.rs` add the field.

### Spawning

- `ShellTool` gains `posix: PosixShell` (set by `shell_for` from `ShellSettings`).
  `launch` spawns `self.posix.program`; `launch_tracked` passes `self.posix.name` as the wrapper
  script's `$0` in place of `"sh"`, so `echo $0` in a command reports the shell actually used.
  `shell_cwd::TRACKED_SCRIPT` itself is POSIX and works unchanged under bash.
- `ShellTool::run` is reimplemented over `launch` + a local `Jobs`, exactly as
  `PowerShellTool::run` already is (kill at timeout, quiet limit, `render_foreground`). That
  removes the last path that went through rig's hardcoded `sh` and gives `!` lines and the harness
  `shell` calls the same shell and the same output shape as the tool.
- `MonitorTool` keeps calling `self.shell.launch`, so it follows for free.
- `through_env` (the `FONTAINE_SH_COMMAND` carrier) stays Git-Bash-only: bash takes the command on
  its command line off Windows.

### Model-facing text

`ShellTool::description` and `MonitorTool`'s `command` parameter description name the shell in
use (`bash -c` / a fresh `bash`, or `sh -c` / `sh` when no bash was found) from
`posix.name`. The `powershell` tool's description is unchanged.

### Guardian soundness

The analysis is already bash-mode, so running bash makes classifier and interpreter agree rather
than diverge: the soundness property (anything not fully parsed as one simple command of literal
words falls through to the guardian) is kept and now matches what executes. Two things are
verified rather than assumed, and land as tests:

1. `preclassify` marks each bash-only construct as not fast-pathed (here-string, `$'…'`,
   `[[ … ]]`, process substitution, brace expansion, arrays), and `rm {a,b}` yields no
   `critical_deletions` — the brace word is non-literal, so it carries no fact and the call goes
   to the guardian.
2. `shell_edit` rejects them: non-literal words (`sed -i $'s/a/b/' f`, `rm {a,b}`), compound
   commands (`[[`, `((`, `for`), process substitution.

`FONTAINE_SHELL_PATH` cannot widen anything: a different shell still receives the same text
through the same gate, and the classifier's bash assumptions are what it already encodes.

## Implementation Steps

1. `tools/command_shell.rs`: add `PosixShell`, `SHELL_OVERRIDE_VAR`, `ShellError` and `discover`;
   change `CommandShell::Sh` to `Posix(PosixShell)` and `select` to take it; update `invocation`
   and the module doc.
2. `assemble.rs`: `Shells.posix`; `shells()` discovers bash on non-Windows (error → exit 2);
   thread through `SessionPrep` and into `AgentSetup`. `core/agent.rs`: `Setup`, `command_shell`,
   `posix_shell` unchanged.
3. `core/tools.rs` `RegistryParams` + `tools/shell_tool.rs` `ShellSettings` gain `posix`;
   `core/agent/build.rs:300` and `core/agent/setup.rs:1039` pass it; `core/user_shell.rs` builds
   its `ShellSettings` the same way.
4. `tools/shell_tool.rs`: `ShellTool.posix`, `launch` / `launch_tracked` program and `$0`,
   `run` rewritten on `launch` + `Jobs`, description text from `posix.name`.
5. `tools/jobs/tools.rs`: `MonitorTool` parameter description names the shell.
6. Tests (below), including the bash-only additions to the golden adversarial set in
   `tools/preclassify.rs`, `tools/shell_edit.rs` and `tasks/design/testing.md`.
7. Docs (below) and `CHANGELOG.md`.
8. `tasks/fontaine_harness_plan.md`, `## Decisions` → `### Tools`, at the end of the subsection:
   one line for the change (bash when found, `FONTAINE_SHELL_PATH` override, `sh` fallback), one
   for the Claude Code comparison (see Open Questions), and one for `ShellTool::run` moving off
   rig's shell.

## Files to Modify

- `rust/fontaine-sdk/src/tools/command_shell.rs` — `PosixShell`, discovery, `CommandShell`
- `rust/fontaine-sdk/src/tools/shell_tool.rs` — `ShellTool` program, `run`, description
- `rust/fontaine-sdk/src/tools/jobs/tools.rs` — `monitor` description
- `rust/fontaine-sdk/src/tools/preclassify.rs`, `shell_edit.rs` — adversarial tests
- `rust/fontaine-sdk/src/assemble.rs`, `src/core/agent.rs`, `src/core/agent/setup.rs`,
  `src/core/agent/build.rs`, `src/core/tools.rs`, `src/core/user_shell.rs` — threading
- `rust/fontaine-sdk/tests/{shell,shell_settings,shell_cwd,preclassify,permissions_shell_edits}.rs`,
  `tests/core_common/mod.rs`, `fontaine-sdk/tests/core_common/runtime.rs`,
  `fontaine-tui/tests/common/mod.rs`, `fontaine-tui/src/ui/tests.rs`
- `docs/tools.md`, `docs/hooks.md`, `docs/tui.md`, `docs/instructions.md`,
  `tasks/design/testing.md`, `tasks/fontaine_harness_plan.md`, `CHANGELOG.md`

## Trade-offs

- **Thread a discovered path rather than resolve `bash` per spawn.** A per-spawn `PATH` lookup is
  less code, but it would pick a `bash` from `[env] PATH` and make the shell in use depend on
  config; startup discovery keeps one shell per session and matches the Git Bash precedent.
- **Reimplement `ShellTool::run` instead of passing bash through rig.** rig-tools hardcodes `sh`
  in its own spawn and offers no hook for the program; wrapping the command as `sh -c 'exec bash
  -c "$1"'` would change `$0`/`$@` and add a second parse. `PowerShellTool::run` already shows the
  `launch` + `Jobs` shape, so the cost is a deleted call, not new machinery.
- **Do not source rc files.** Claude Code sources `~/.bashrc` for bash and captures aliases and
  options. Sourcing user rc files in a gated tool would run unreviewed code on every call and
  change what the guardian sees; out of scope here.
- **Leave the environment alone.** Bash reads `BASH_ENV` if the user's environment sets it and
  exports `BASH_FUNC_*` functions; both are the user's own environment, the same as for any
  command they run, and scrubbing them is an `[env]` decision, not a shell-selection one.
- **No `pipefail`.** bash does not enable it by default and neither does Fontaine; a skill that
  wants it says so in its own command line, which now works.

## Decisions

## Documentation

- `docs/tools.md` § Shell: which shell each platform runs (`bash -c` when bash is found, `sh -c`
  otherwise; Git Bash on Windows), `FONTAINE_SHELL_PATH`, the `$0` a tracked call sees.
- `docs/hooks.md` (the `command` field row), `docs/tui.md` (the status line),
  `docs/instructions.md` (the editor wrapper): the same shell as `shell`.
- `tasks/design/testing.md`: the bash-only constructs added to the golden adversarial set.

## Testing Strategy

Unit tests, in the modules they cover:

- `command_shell.rs`: `PosixShell::from_path` name; `discover` — override wins, a bad override is
  `BadOverride`, `bash` is found on `PATH` as an absolute path, a `PATH` without bash yields
  `sh`; `select` off Windows returns `Posix`; `invocation` spawns the program with `-c`.
- `shell_tool.rs`: the description names `bash`/`sh` per `posix.name`; `ShellTool::run` with
  `PosixShell::from_path(bash)` prints a `BASH_VERSION` and with `PosixShell::sh()` it is empty —
  this is the real end-to-end check of the spawn path, not a getter.
- `shell_cwd.rs`: a tracked call sees `$0` = the shell's name.
- `preclassify.rs` and `shell_edit.rs` golden adversarial additions: `cat <<< x`, `cat $'a\tb'`,
  `[[ -f x ]] && echo y`, `cat <(echo x) > out`, `diff <(ls) <(ls)`, `rm {a,b}`, `rm -rf {/,x}`,
  `a=(x y); echo ${a[0]}`, `sed -i $'s/a/b/' f` — none fast-pathed; `rm {a,b}` and `rm -rf {/,x}`
  produce no `critical_deletions`.

Integration tests, SDK-level (`fontaine-sdk/tests/`):

- `shell.rs`: a `shell` call runs `[[ -n $BASH_VERSION ]] && echo ok` and prints `ok` when the
  host has bash (skipped when `PosixShell::sh()` was selected); `!` through `run_user_shell`
  runs the same construct.
- `background_jobs.rs` / `jobs.rs`: `monitor` runs a bash-only command and its notification
  carries the printed line.
- `shell_settings.rs`: the registered `shell` tool's description names the selected shell.

## Manual Verification

1. `cargo run -p fontaine -- -p "run: echo \$0; echo \$BASH_VERSION"` on Debian/Ubuntu → output
   shows `bash` and a 5.x version. Not automated as a `fontaine -p` run because it needs a live
   provider; the same assertion is covered at SDK level, so this only confirms the assembled
   binary picks the shell up.
2. `FONTAINE_SHELL_PATH=/nonexistent cargo run -p fontaine -- -p "hi"` → exits 2 naming the
   variable. Same reason.

## Open Questions

- **Claude Code parity observation.** The issue asks for a `claude -p` probe (`echo $0; echo
  $BASH_VERSION`) to record what Claude Code's Bash and Monitor tools run. That probe could not
  be run in the design session: the guardian denied launching a headless Claude agent with
  `--permission-mode bypassPermissions`. Claude Code's published *Tools reference* ("What
  persists between commands") states it "starts a non-interactive shell, sources `~/.zshrc` for
  Zsh or `~/.bashrc` for Bash, and applies the aliases, functions, and shell options it captures
  to Bash commands" — i.e. bash, or zsh when the user's shell is zsh. Recommended resolution:
  ship bash by default as the issue asks, and record one Decisions line that Fontaine runs a
  fresh non-interactive `bash -c` without sourcing rc files, where Claude Code sources them; the
  probe can be run by the maintainer later and, if it disagrees, only that line changes.
