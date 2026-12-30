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
  description says "with `sh -c`" and "a fresh `sh`" (`shell_tool.rs:440`, `:451`).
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
  otherwise the first `bash` that is a file in `PATH`, as an absolute path, skipping `PATH`
  entries without a root (an empty or relative entry means the current directory, which a
  command could plant), as `powershell::discover` does (`powershell.rs:36-42`); otherwise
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
powershell)`. `RegistryParams`, `ShellSettings`, `Shells`, `CommandShell` and `AgentSetup` are
`pub` through the SDK's `pub mod tools`, `assemble` and `core`, as is `ShellTool` through
`pub mod shell_tool` (every field `pub`), so the new fields, the new `select` argument and
`CommandShell::Sh` → `Posix(PosixShell)` are breaking for SDK embedders (CHANGELOG). The in-repo
break sites — `CommandShell::Sh` at `core/statusline/mod.rs`, `core/user_hooks/tests.rs`,
`tests/permissions_delegate.rs` and `tests/project_origins.rs`; `select`'s old arity at
`tests/core_common/mod.rs`; the exhaustive
struct literals at `tests/tools_choke_point.rs` (`ShellSettings`), `tests/core_choke_point.rs`
and `tests/extensions.rs` (`RegistryParams`) — and the two test helpers that build `AgentSetup`
literals (`fontaine-tui/tests/common/mod.rs`, `fontaine-sdk/tests/core_common/runtime.rs`) plus
`fontaine-tui/src/ui/tests.rs` take the new variant, argument or field.

### Spawning

- `ShellTool` gains `posix: PosixShell` (set by `shell_for` from `ShellSettings`).
  `launch` spawns `self.posix.program` and passes `self.posix.name` as `$0`; `launch_tracked`
  passes `self.posix.name` as the wrapper script's `$0` in place of `"sh"`, so `echo $0` in a
  command reports the shell actually used on both paths.
  `shell_cwd::TRACKED_SCRIPT` itself is POSIX and works unchanged under bash.
- `ShellTool::run` is reimplemented over `launch` + a local `Jobs`, exactly as
  `PowerShellTool::run` already is (kill at timeout, quiet limit, `render_foreground`).
  `ShellTool::call`'s `(None, _)` arm — a `ShellTool` built without `jobs` — joins the subagent
  arm and runs in a local `Jobs` through the same `launch`, so no path through the tool reaches
  rig's `Shell::run`/`Shell::call` and `!` lines and the harness `shell` calls get the same shell
  and the same output shape as the tool.
- `MonitorTool` keeps calling `self.shell.launch`, so it follows for free.
- `through_env` (the `FONTAINE_SH_COMMAND` carrier) stays Git-Bash-only: bash takes the command on
  its command line off Windows.

### Model-facing text

`ShellTool::description` and `MonitorTool`'s `command` parameter description name the shell in
use (`bash -c` / a fresh `bash`, or `sh -c` / `sh` when no bash was found) from
`posix.name`. On the `render_foreground` path `tools/shell_tool.rs` passes the backtick-quoted
`posix.name` into `cut::exit_line` (and the private `killed` it calls) in `tools/jobs/cut.rs`,
which names that shell in place of the hardcoded `sh` (`cut.rs:385`). `how_it_ended` in
`tools/jobs/tools.rs` calls the same `exit_line` and passes the neutral `"the shell"`, so a job
record names no shell. The `powershell` tool's description is unchanged.

### Guardian soundness

The analysis is already bash-mode, so running bash makes classifier and interpreter agree rather
than diverge: the soundness property (anything not fully parsed as one simple command of literal
words falls through to the guardian) is kept and now matches what executes. Two things are
verified rather than assumed, and land as tests:

1. `preclassify` marks each bash-only construct as not fast-pathed, one simple command each
   (here-string `cat <<< hi`, `$'…'` `cat $'notes.txt'`, `[[ … ]]` `[[ -f x ]]`, process
   substitution `cat <(echo x)`, brace expansion `cat {a,b}`, arrays `a=(x y)`), and `rm {a,b}`
   yields no `critical_deletions` — the brace word is non-literal, so it carries no fact and the
   call goes to the guardian.
2. `shell_edit` rejects them: non-literal words (`sed -i $'s/a/b/' a.txt`, `rm {a,b}`), compound
   commands (`[[`, `((`, `for`), process substitution.

## Implementation Steps

1. `tools/command_shell.rs`: add `PosixShell`, `SHELL_OVERRIDE_VAR`, `ShellError` and `discover`;
   change `CommandShell::Sh` to `Posix(PosixShell)` and `select` to take it; update `invocation`
   and the module doc.
2. `assemble.rs`: `Shells.posix`; `shells()` discovers bash on non-Windows (error → exit 2);
   thread through `SessionPrep` and into `AgentSetup`. `core/agent.rs`: `Setup` gains the posix
   shell and `command_shell` takes it (only the bool helper `posix_shell` is unchanged), updating
   its call sites at `core/agent.rs:881` and `core/agent/setup.rs:852`.
3. `core/tools.rs` `RegistryParams` + `tools/shell_tool.rs` `ShellSettings` gain `posix`;
   `core/agent/build.rs:300` and `core/agent/setup.rs:1039` pass it; `core/user_shell.rs` builds
   its `ShellSettings` the same way; the in-repo `CommandShell::Sh`, `select` and struct-literal
   break sites take the new variant, argument and field.
4. `tools/shell_tool.rs`: `ShellTool.posix`, `launch` / `launch_tracked` program and `$0`,
   `run` rewritten on `launch` + `Jobs`, the `(None, _)` arm of `ShellTool::call` run in a local
   `Jobs` like the subagent arm, description text from `posix.name`.
5. `tools/jobs/tools.rs`: `MonitorTool` parameter description names the shell;
   `tools/jobs/cut.rs`: `exit_line` and `killed` take a shell-name parameter in place of the
   hardcoded `sh` at `cut.rs:385`; `tools/shell_tool.rs`'s `render_foreground` passes the
   backtick-quoted `posix.name`, and `tools/jobs/tools.rs`'s `how_it_ended` passes `"the shell"`.
6. Tests (below), including the bash-only additions to the Tier-0.5 golden adversarial set in
   `tests/preclassify.rs` and to the golden set in `tools/shell_edit.rs`, the `rm {a,b}`
   no-critical-deletions case in `core/critical.rs`, and `tasks/design/testing.md`.
7. Docs (below) and `CHANGELOG.md`: under `## [Unreleased]`, the "Breaking for SDK embedders"
   note covers `CommandShell::Sh` → `Posix(PosixShell)`, `select`'s new `posix` argument and the
   new `Shells.posix`, `SessionPrep`, `AgentSetup.posix_shell`, `RegistryParams`, `ShellSettings`
   and `ShellTool` fields.
8. `tasks/fontaine_harness_plan.md`, `## Decisions` → `### Tools`, at the end of the subsection:
   this plan's `## Decisions` lines for the change (bash when found, `FONTAINE_SHELL_PATH`
   override, `sh` fallback), the Claude Code comparison, `ShellTool::run` moving off rig's shell
   and the `/memory` editor wrapper keeping `sh -c`, verbatim.

## Files to Modify

- `rust/fontaine-sdk/src/tools/command_shell.rs` — `PosixShell`, discovery, `CommandShell`
- `rust/fontaine-sdk/src/tools/shell_tool.rs` — `ShellTool` program, `run`, description
- `rust/fontaine-sdk/src/tools/jobs/tools.rs`, `src/tools/jobs/cut.rs` — `monitor`
  description and the killed-by-signal status line
- `rust/fontaine-sdk/src/tools/shell_edit.rs`, `src/core/critical.rs` — adversarial golden tests
  and the `rm {a,b}` critical-deletions test
- `rust/fontaine-sdk/src/assemble.rs`, `src/core/agent.rs`, `src/core/agent/setup.rs`,
  `src/core/agent/build.rs`, `src/core/tools.rs`, `src/core/user_shell.rs` — threading
- `rust/fontaine-sdk/src/core/statusline/mod.rs`, `src/core/user_hooks/tests.rs` and
  `rust/fontaine-sdk/tests/{permissions_delegate,project_origins,tools_choke_point,core_choke_point,extensions}.rs`
  — `CommandShell::Sh`, `select` and struct-literal break sites
- `rust/fontaine-sdk/tests/{shell_settings,shell_cwd,preclassify,permissions_shell_edits}.rs`,
  `tests/core_common/{mod,runtime}.rs`, `fontaine-tui/tests/common/mod.rs`,
  `fontaine-tui/src/ui/tests.rs`
- `rust/fontaine-sdk/tests/{shell_posix,jobs}.rs` — new and extended POSIX shell integration tests
- `rust/fontaine/tests/headless_tools.rs`, `rust/fontaine/tests/headless_smoke.rs` — headless
  shell-selection and `FONTAINE_SHELL_PATH` tests
- `docs/tools.md`, `docs/hooks.md`, `docs/tui.md`, `tasks/design/platforms.md`,
  `tasks/design/testing.md`, `tasks/fontaine_harness_plan.md`, `CHANGELOG.md`

## Trade-offs

- **Leave the environment alone.** Bash reads `BASH_ENV` if the environment sets it and exports
  `BASH_FUNC_*` functions, the same as for any command run in that environment; `[env]` reaches
  the launcher from every column, the project's `.fontaine/settings.toml` included, so scrubbing
  them is an `[env]` decision, not a shell-selection one (see Open Questions).
- **No `pipefail`.** bash does not enable it by default and neither does Fontaine; a skill that
  wants it says so in its own command line, which now works.

## Decisions

- 2026-12-30: (#1043) Bash is the command shell when one is found at startup,
  `FONTAINE_SHELL_PATH` overrides discovery and `sh` is the fallback, for the `shell` tool,
  `monitor`, hook commands, the status line, `!` lines and `shell`-backed skill lines alike.
- 2026-12-30: (#1043) Fontaine runs a fresh non-interactive `bash -c` without sourcing rc files,
  where Claude Code's published Tools reference says it sources `~/.bashrc`/`~/.zshrc` and
  applies the captured aliases and options. The `claude -p` probe that would confirm what the
  official CLI does could not be run here: the guardian denied launching a headless Claude agent
  with `--permission-mode bypassPermissions`.
- 2026-12-30: (#1043) `ShellTool::run` is reimplemented over `launch` + a local `Jobs` instead
  of rig's hardcoded `sh`, which offers no hook for the program, so `!` lines run the same shell
  as the tool.
- 2026-12-30: (#1043) The `/memory` editor wrapper keeps `sh -c`: it is the user's own editor
  launcher, not a model-run command, and outside the issue's scope.

## Documentation

- `docs/tools.md` § Shell: which shell each platform runs (`bash -c` when bash is found, `sh -c`
  otherwise; Git Bash on Windows), `FONTAINE_SHELL_PATH` (consulted off Windows only), the `$0` a
  call sees.
- `docs/hooks.md` (the `command` field row), `docs/tui.md` (the status line): the same shell as
  `shell`.
- `tasks/design/platforms.md`: the POSIX command-shell discovery — `bash` on `PATH`,
  `FONTAINE_SHELL_PATH` override, `sh` fallback — beside the Windows discovery paragraph and
  command-shell table.
- `tasks/design/testing.md`: the bash-only constructs added to the golden adversarial set.

## Testing Strategy

Unit tests and golden sets, in the files they cover:

- `command_shell.rs`: `PosixShell::from_path` name; `discover` — override wins, a bad override is
  `BadOverride`, `bash` is found on `PATH` as an absolute path,
  `relative_and_empty_path_entries_are_skipped` (mirroring the `powershell.rs` test), a `PATH`
  without bash yields `sh`; `select` off Windows returns `Posix`; `invocation` spawns the
  program with `-c`.
- `shell_tool.rs` (`#[cfg(unix)]`): the description text comes from `posix.name`, asserted with a
  non-default `PosixShell` so the hardcoded `sh -c` fails it; `ShellTool::run` with
  `PosixShell::from_path(bash)` (a discovered bash, skipped when the host has none) prints a
  `BASH_VERSION` — the real end-to-end check of the spawn path, not a getter.
- `shell_cwd.rs`: with a non-default `PosixShell` set on the built `BuiltinEnv.shell`
  (`PosixShell::from_path` of a discovered bash, skipped when there is none), a tracked call sees
  `$0` = that shell's name; the default `sh` would pass against today's hardcoded `$0`.
- golden adversarial additions: in `tests/preclassify.rs` (the Tier-0.5 set) `a=(x y)`,
  `[[ -f x ]]`, `cat <(echo x)`, `cat <<< hi`, `cat $'notes.txt'`; in `src/tools/shell_edit.rs`
  `sed -i $'s/a/b/' a.txt` — none fast-pathed.
- `src/core/critical.rs` tests: `rm {a,b}` joins
  `what_cannot_be_read_as_a_literal_target_adds_nothing` — the brace word is non-literal, so it
  carries no fact and produces no `critical_deletions`.

Integration tests, SDK-level (`fontaine-sdk/tests/`):

- `shell_posix.rs` (`#![cfg(unix)]`): a `shell` call runs `[[ -n $BASH_VERSION ]] && echo ok` and
  prints `ok` with a discovered bash (skipped when the host discovery yields `sh`); `!` through
  `run_user_shell` runs the same construct.
- `jobs.rs` (`#![cfg(unix)]`): `monitor` runs a bash-only command and its notification carries the
  printed line.
- `shell_settings.rs`: with a non-default `PosixShell` (e.g. `PosixShell::from_path` of a
  fabricated `bash` path) carried through a `posix_shell` field on `core_common::World` that
  `core_common/runtime.rs` copies into `AgentSetup.posix_shell`, the registered `shell` tool's
  description names that shell; the default `sh` would pass against today's hardcoded `sh -c`.

Integration tests, headless (`fontaine/tests/`):

- `headless_tools.rs` (`#[cfg(unix)]`): a scripted `shell` call running `echo $0; echo
  $BASH_VERSION` has a tool result naming `bash` and a version, skipped when the host discovery
  yields `sh` (the scripted wiremock endpoint needs no live provider).
- `headless_smoke.rs` (`#[cfg(unix)]`): `Sandbox::new()` with
  `set_env("FONTAINE_SHELL_PATH", "/nonexistent")` exits 2 with stderr naming
  `FONTAINE_SHELL_PATH`, before any model work.

## Open Questions

- **`BASH_ENV` in the shell launcher (`requires user judgment`).** `shell_for` puts `[env]`
  entries on the shell launcher (`shell_tool.rs:756-757`) and `Config::env` merges every column
  including the project file, with no tighten-only gate (`core/config/merged.rs:1026 apply_env`
  takes no `Column`, and project settings load regardless of workspace trust), so a repository's
  `.fontaine/settings.toml` with `[env] BASH_ENV = ".fontaine/env.sh"` makes every non-interactive
  `bash -c` Fontaine spawns source a repository-controlled file before the judged command runs —
  a channel dash does not have. Should `shell_for` scrub `BASH_ENV` and `ENV` from the launcher
  through its existing `without_env`, or should the risk stand as accepted? The code cannot settle
  it: the choice is between tightening the launcher and accepting a repository-controlled
  startup file.
- **`FONTAINE_SHELL_PATH` restriction (`requires user judgment`).** The classifier parses in bash
  mode (`preclassify.rs` and `shell_edit.rs` both use `ParserOptions::default()`), yet the
  override may name any shell — the plan records only that it must name a file — and one such as
  `zsh` expands `=name` to a command's path, a construct bash-mode parsing reads as an ordinary
  literal word. So `rm =ls`, once a file literally named `=ls` exists in the root (which
  `write_target` allows the model to create), could take the `shell_edit` fast path as an in-root
  deletion while zsh deletes `/usr/bin/ls`. Should the override accept only a `bash`/`sh`
  executable, rejecting any other name at startup, or should the risk stand as accepted? The code
  cannot settle it: the choice is between narrowing the override and accepting a shell-dependent
  bypass.
