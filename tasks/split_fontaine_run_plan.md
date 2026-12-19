# Split fontaine `run` Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1009

## Overview

`run` in `rust/fontaine/src/lib.rs` (:339-690) is about 350 lines. It parses the command line,
returns early for each subcommand, asks the trust question and reloads the settings, sets up the
headless options and the session, and drives the `/resume` session loop. Split it into
`dispatch_subcommand`, `resolve_trust` and `session_loop`, so that `run` only sequences them, and
fold the repeated "print the pending warnings, print the error, exit" sequence into one helper.
This is a pure refactor: every exit code, every stderr line and their order stay the same. Split
out of #939.

## Current State

`run` (lib.rs:339-690), in order:

1. **Subcommand dispatch** (:340-459):
   - the hidden Claude CLI tool-inventory mode (:343-356)
   - Claude Agent SDK argv translation (:360-374), which keeps `sdk: Option<claude_compat::cli::Options>`
   - clap parse (:375-383)
   - `update-helper`, `attach` and `remote`, which need no config (:385-398)
   - `check_session_flags`, `check_context_flags`, `apply_cd`, the `acp` first-run-flag refusal (:399-417)
   - `plugin` (:421-423), the `DebugSink` (:425-431), `mcp` (:435-437), `doctor` (:440-442)
   - `load_config` (:444-450), `claude_compat::apply_to_config` (:452-454)
   - `acp`, `auto-mode`, `update`, `models` (:455-466)
2. **Session preconditions** (:468-482): `check_mode_flags`, `--remote` with `-p`, `session_mode`,
   the terminal check, `screen_reader_mode` (which yields `ax_warnings`).
3. **Trust** (:483-532): the headless `require_trust` check via
   `assemble::headless_project_executables`. In the interactive case, the trust prompt; on Trust it
   records the decision and reloads the config, and on DontTrust it sets
   `project_executables = false`.
4. **Setup** (:533-582): `prepare_headless`, `prepare_session`, `claude_compat::apply_strict_mcp`,
   printing the headless warnings, the plugin notice feed and auto-update, `start_self_update`,
   `telemetry::install`, `set_build_info`.
5. **Session loop** (:583-689): `export.runtime()`, the `loop` that runs a headless or interactive
   session and, on `Outcome::Switch`, rebuilds `cli` for `--resume` and calls `prepare_session`
   again. Then the runtime-error branch, `export.finish` and the watchdog disarm.

The warn-and-exit sequence `print_warnings(..); eprintln!("fontaine: ..."); return ..` appears:

- in the trust block three times (:505-511, :516-520, :524-529), each with `ax_warnings`
- in the runtime-error branch (:662-668), with `ax_warnings` and `prep.warnings`, code 1
- in `run_interactive`, through its `bail` closure (:1056-1059) followed by `eprintln!` (:1084-1086,
  :1088-1094, :1101-1103), and once with `pending` (:1150-1156)

Exit-code coverage: the headless integration tests (`tests/exit_code.rs`, `headless_*.rs`,
`cd_flag.rs`, `debug_file.rs`, `claude_sdk_compat.rs`, `models_cmd.rs`, `mcp_cmd.rs`,
`doctor_cmd.rs`, `update_cmd.rs`, `remote_cmd.rs`, `resume.rs`, and others) drive `fontaine` as a
subprocess and pin the dispatch and headless exit codes. The trust prompt and the interactive loop
need a real terminal and are not covered by them.

## Design

All new items are private to `lib.rs`; nothing public changes.

### `dispatch_subcommand`

```rust
/// What the command line asks for, once it is not a subcommand that already ran.
struct Launch {
    cli: Cli,
    sdk: Option<claude_compat::cli::Options>,
    sink: Option<DebugSink>,
    config: Config,
    dirs: Dirs,
}

/// Parses the command line and runs any subcommand it names. `Break` carries the exit code of a
/// run that is over; `Continue` carries what a session starts from.
fn dispatch_subcommand(args: Vec<OsString>, host: &mut Host) -> ControlFlow<ExitCode, Launch>
```

The body is section 1 above, moved verbatim, with each `return X` becoming
`return ControlFlow::Break(X)`. `host` is `&mut` because of `apply_cd`. `std::ops::ControlFlow` is
the standard type for this shape; a private `enum` would duplicate it.

### `resolve_trust`

```rust
/// Whether the repository's executables may start in this session: decided by
/// `[headless] require_trust` for a headless run, by the trust prompt for an interactive one.
/// Trusting reloads the settings, since an untracked `settings.local.toml` now loads.
fn resolve_trust(
    cli: &Cli,
    host: &Host,
    sink: Option<&DebugSink>,
    config: &mut Config,
    dirs: &Dirs,
    screen_reader: Option<accessibility::Source>,
    ax_warnings: &[Notice],
) -> Result<bool, ExitCode>
```

Section 3, moved verbatim. Its three failure exits use `fail` (below). The `Ok` value is
`project_executables`.

### `session_loop`

```rust
/// Everything the session loop carries from startup into each session of a `/resume` chain.
struct SessionStart {
    cli: Cli,
    headless: Option<headless::Options>,
    prep: SessionPrep,
    scratch: Option<Scratch>,
    config: Config,
    sdk: Option<claude_compat::cli::Options>,
    mode: PermissionMode,
    project_executables: bool,
    screen_reader: Option<accessibility::Source>,
    ax_warnings: Vec<Notice>,
    plugin_feed: /* the type `fontaine_tui::notice_feed()` returns as its second value */,
}

fn session_loop(
    start: SessionStart,
    export: telemetry::Telemetry,
    dirs: &Dirs,
    host: &Host,
    sink: Option<&DebugSink>,
) -> ExitCode
```

Section 5, moved verbatim: from `let mut watchdog` through `ExitCode::from(code)`. The fields are
destructured into `let mut` locals at the top, so the loop body stays as it is. The runtime-error
branch uses `fail`. Its early `return ExitCode::from(code)` after `export.finish` (:648-651) stays
as it is, since it prints nothing.

### `run`

```rust
pub fn run(args: impl IntoIterator<Item = OsString>, mut host: Host) -> ExitCode {
    let Launch { cli, sdk, sink, mut config, dirs } =
        match dispatch_subcommand(args.into_iter().collect(), &mut host) {
            ControlFlow::Break(code) => return code,
            ControlFlow::Continue(launch) => launch,
        };
    // section 2 (preconditions), unchanged
    let project_executables = match resolve_trust(..) { Ok(p) => p, Err(code) => return code };
    // section 4 (setup), unchanged
    session_loop(SessionStart { .. }, export, &dirs, &host, sink.as_ref())
}
```

Sections 2 and 4 stay in `run`. They are straight-line setup with no shared theme, and moving them
would only add another parameter struct. `run` comes to roughly 100 lines.

### Warn-and-exit helper

```rust
/// Prints the startup warnings that will reach no conversation, then the error that ends the
/// run, and returns the code the run exits with.
fn fail(warnings: &[&[Notice]], message: impl std::fmt::Display, code: u8) -> u8 {
    for list in warnings {
        print_warnings(list);
    }
    eprintln!("fontaine: {message}");
    code
}
```

It returns `u8`, not `ExitCode`, because `run_interactive` needs `Outcome::Done(u8)` and
`session_loop` passes the code to `export.finish`. Call sites wrap it in `ExitCode::from` where
they return one.

Apply it where the sequence is exactly "warnings, then one `fontaine:` line, then exit":

- the three trust failures (`&[&ax_warnings]`; codes 1, `e.exit_code()`, 1)
- the runtime-error branch (`&[&ax_warnings, &prep.warnings]`, code 1)
- `run_interactive`'s `Ok(None)` and final `Err(error)` arms of the setup step
  (`&[&ax_warnings, &prep.warnings]`, `error.exit_code()`), and its `fontaine_tui::run` error arm
  (`&[&pending.0, &pending.1]`, code 1)

The "cannot show the setup screen" arm prints two lines after the warnings. It keeps the `bail`
closure and its two `eprintln!`s, because the single-message helper cannot keep that order and a
second form for one site is not worth it. `bail` stays for that one arm.

Message text is passed exactly as today: the `chain(&e)` call goes inside a `format!` for the
prefixed messages (`"could not save the trust decision: {}"`). The `fontaine: ` prefix moves into
`fail`.

## Implementation Steps

1. Add `fail` next to `print_warnings` and convert the `run_interactive` sites.
2. Extract `dispatch_subcommand` with `Launch`, and add `use std::ops::ControlFlow;`.
3. Extract `resolve_trust`, using `fail`.
4. Extract `session_loop` with `SessionStart`, using `fail` for the runtime error.
5. Reduce `run` to the sequence above.
6. `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, and `cargo nextest run -p fontaine`.

## Files to Modify

- `rust/fontaine/src/lib.rs`

## Trade-offs

- **`ControlFlow` vs `Result<Launch, ExitCode>`** for `dispatch_subcommand`: a subcommand that
  succeeds also "stops early", so `Err` would mislabel a successful `fontaine mcp list`.
  `ControlFlow` names it right.
- **A parameter struct for `session_loop`** rather than eleven arguments: clippy's
  `too_many_arguments` would fire, and the struct documents what crosses a `/resume`.
- **Not splitting `run` further** (preconditions, setup): the issue names three functions, and the
  remaining straight-line code reads fine in `run`.
- **`fail` takes a slice of warning lists** rather than one list, so the two-list sites need no
  concatenation and the print order stays the same.

## Decisions

## Documentation

None. This is an internal refactor with no user-visible change.

## Testing Strategy

- The existing headless integration tests pin every dispatch and headless exit code and stderr
  line; they must pass unchanged. No test is added or edited.
- The existing unit tests in `lib.rs` (`trust_tests`, `tests`) must pass unchanged.
- The trust-prompt and interactive failure paths need a terminal and have no automated coverage
  today. Their correctness rests on the move being verbatim and on `fail` printing in the same
  order. A reviewer can check this from the diff.

## Open Questions
