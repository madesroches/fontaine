# Typed Input and Drive Errors Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/851

## Overview

`InputSource::next` (public SDK surface) returns `Result<Option<String>, String>`, so every
implementation flattens its errors with `format!("…{e}")`. `fontaine_tui::drive` and `run` do the
same with `Result<_, String>`, and `drive` takes eight parameters under
`#[allow(clippy::too_many_arguments)]`. This plan makes both carry real errors with a `source()`,
rendered once with `error_chain::chain`, and folds `drive`'s closure parameters into
`DriveOptions`.

## Current State

- `fontaine-sdk/src/run.rs:125-151`: `InputSource::next` returns `Result<Option<String>, String>`.
  `run_session` (`run.rs:1136-1149`) passes the message to `sink.notice` and `sink.input_failed`
  (`&str`, implemented in `fontaine/src/claude_compat/translate.rs:607`).
- Implementations: `fontaine/src/headless.rs:112-132` (`format!` at :124; helpers
  `parse_user_line`, `read_piped_stdin`, `open_input` also return `String` errors at :135, :149,
  :202), `fontaine/src/claude_compat/mod.rs:90-115` (`Next::Failed(String)` from
  `claude_compat/router.rs:68`), `fontaine/src/acp/session.rs:258` (never fails),
  `fontaine-sdk/src/session.rs:575` (never fails), and test impls in
  `fontaine-sdk/tests/activity.rs:805` and `tests/native_search.rs:489`.
- `fontaine-tui/src/lib.rs:501-512`: `drive(setup, launch_dir, notices, input, render, clipboard,
  suspend, options) -> Result<DriveOutcome, String>`. Its only fallible step is
  `AgentRuntime::new(setup)` (flattened with `chain` at :~536). `run` (`lib.rs:911`) returns
  `Result<RunOutcome, String>`, formatting terminal-start failures with `chain` into a string; the
  binary prints it at `fontaine/src/lib.rs:1088-1110`.
- `DriveOptions` (`fontaine-tui/src/shutdown.rs:14`) already holds the non-generic knobs
  (`budget`, `on_quit`, `wake`, `remote`, `remote_lookup`) and implements `Default`.
- Callers of `drive`: `fontaine-tui/src/lib.rs:1005` and the test harness
  `fontaine-tui/tests/common/mod.rs:510,555`; tests also build `DriveOptions` in `quit.rs`,
  `remote_binding.rs`.

## Design

### SDK input error

- Add `pub type InputError = Box<dyn std::error::Error + Send + Sync>;` in `fontaine-sdk/src/run.rs`
  and use it as `next`'s error type. A boxed error keeps the trait open for hosts (open/closed) and
  lets `?` convert any error, and `String`/`&str` still convert via `.into()` for sources that
  have only a message (the router's `Next::Failed(String)`).
- `run_session` renders the error once: `let message = error_chain::chain(&*error)` then passes it
  to `sink.notice` and `sink.input_failed` (unchanged `&str` signatures — sinks display text).
- Headless: replace the `String` errors on the input path with a small typed enum
  `InputReadError` in `headless.rs` (variants: `Stdin(io::Error)`, `PromptIo(io::Error)`,
  `PromptUtf8(FromUtf8Error)`, `NotJson(serde_json::Error)`, `NotUser`, `UserLine(Malformed)`,
  `NoPrompt`), hand-written `Display` plus `source()` like `release_signature.rs` (no new
  dependency; `thiserror` is not in the workspace). Display holds only the prefix (`cannot read
  stdin`, `input line is not JSON`, `cannot read the prompt from stdin`) and the cause comes from
  `source()` through `chain`, which reproduces the old `prefix: cause` text; `NotUser` and
  `NoPrompt` keep their text, and `UserLine` forwards the `Malformed` text with no prefix.
  `Malformed` (`fontaine/src/user_line.rs`) gains `impl std::error::Error` so it can be a source. `open_input` returns
  it; its caller renders with `chain` where it prints/exits (exit code 2 preserved).
- `claude_compat`/`acp`/`session.rs` impls change only the signature; `Failed(why)` converts with
  `.into()`.

### TUI errors

- `pub enum TuiError` in `fontaine-tui`, hand-written `Display` plus `source()`: `Terminal(io::Error)`
  for raw-mode / screen start, displayed as "could not start the terminal UI", and
  `Runtime(fontaine_sdk::core::RuntimeError)` for `AgentRuntime::new`, whose Display forwards
  to the runtime error with no prefix (as today). Callers dispatch on nothing today, so the enum
  exists to keep the `source()` chain; the binary renders it with `chain` once.
- `drive` and `run` return `Result<_, TuiError>`.
- `DriveOptions` gains `render: Box<dyn FnMut(&mut App)>`, `clipboard: Box<dyn FnMut(&str) ->
  io::Result<()>>` and `suspend: Suspend`; `drive` becomes
  `drive(setup, launch_dir, notices, input, options)` (five parameters, `#[allow]` removed).
  `Default` keeps working for tests: discarding render, `Ok(())` clipboard, `no_suspend()`.
  Harness code sets the fields it needs with struct-update syntax.

## Implementation Steps

1. SDK: add `InputError`, change `InputSource::next` and its doc, render with `chain` in
   `run_session`; update the SDK impls (`session.rs`) and test impls (`tests/activity.rs`,
   `tests/native_search.rs`).
2. `fontaine`: update `claude_compat/mod.rs`, `acp/session.rs`; `impl Error for Malformed` in
   `user_line.rs`; add `InputReadError` in `headless.rs` and convert `Input::next`, `parse_user_line`, `read_piped_stdin`, `open_input`;
   keep exit codes and rendered message text. Rewrite the `#[cfg(test)]` block at
   `headless.rs:273-297`: the error is no longer a `String` or `PartialEq`, so assert on
   `Ok(..)` and on the error's `chain()` text.
3. `fontaine-tui`: add `TuiError`; extend `DriveOptions`; change `drive`/`run`; update
   `lib.rs:1005` call; update `tests/common/mod.rs` and tests that build `DriveOptions`.
4. `fontaine/src/lib.rs`: render `TuiError` with `chain` at the `Err(message)` arm.
5. `CHANGELOG.md` under Unreleased → Changed, marked **Breaking**: `InputSource::next` error type,
   `fontaine_tui::drive` signature and error, `DriveOptions` gaining fields, and
   `fontaine_tui::run` returning `TuiError` (#851).
6. Docs: check `docs/` for `InputSource`/`drive` mentions (none found by grep); the crate-root
   docs of `fontaine-sdk` if `InputSource` is described.

## Files to Modify

`rust/fontaine-sdk/src/run.rs`, `rust/fontaine-sdk/src/session.rs`,
`rust/fontaine-sdk/tests/{activity,native_search}.rs`, `rust/fontaine/src/headless.rs`, `rust/fontaine/src/user_line.rs`,
`rust/fontaine/src/claude_compat/mod.rs`, `rust/fontaine/src/acp/session.rs`,
`rust/fontaine/src/lib.rs`, `rust/fontaine-tui/src/{lib,shutdown}.rs`,
`rust/fontaine-tui/tests/*` (harness and option builders), `CHANGELOG.md`.

## Trade-offs

- Boxed error vs an associated `type Error` on `InputSource`: an associated type would force
  `run_session` to be generic over it for no gain, since it only renders the error.
- One `TuiError` vs separate types for `drive` and `run`: the two share the runtime-start failure,
  and the binary treats them the same.
- Boxed closures in `DriveOptions` vs generics: boxing costs one indirection per render and lets
  `DriveOptions` stay a plain struct with `Default`.

## Documentation

`CHANGELOG.md` only, unless the SDK crate docs describe `InputSource` (checked in step 6).

## Testing Strategy

- Unit: `run_session` with a test `InputSource` whose error has a `source()` — the notice and
  `input_failed` text carry the whole chain once (extend the existing failing-input test in
  `fontaine-sdk/tests/activity.rs`), exit code from `failure_code` preserved.
- Unit: the chain of each `InputReadError` variant renders the old text; the `parse_user_line`
  cases are rewritten to assert on it.
- Existing headless integration tests (`fontaine -p`) cover exit code 2 and stderr text for bad
  stdin; the TUI test harness covers `drive` with the new options.
- Standard gates from `AGENTS.md` (fmt, clippy `-D warnings`, test, doc).
