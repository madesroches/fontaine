# Guardian: Keep Error Causes as `source()` Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/850

## Overview

AGENTS.md says to keep a cause as `source()` and never `format!("{e}")` it into another error's
message. The guardian's fail-closed paths flatten causes into `String`s, and that string is the
reason that reaches the audit log. Replace the `Result<_, String>` plumbing in the guardian with
small per-module error types that carry `#[source]`-style causes, and render the chain once with
`fontaine_sdk::tools::error_chain::chain` where the reason is recorded. No outcome changes: every
path stays fail-closed exactly as today, and the rendered reason text stays as close to today's as
the chain allows.

## Current State

All under `rust/fontaine-sdk/src/guardian/`. The crate has no `thiserror`; error types are
hand-written (`impl Display` + `impl std::error::Error`, e.g. `evasion.rs`, `critique.rs`).
The guardian module must not import `core`/`tools`/`agents` (test-enforced, `lib.rs:107-112`), so it
uses the crate-root re-export `crate::chain` (`lib.rs:20`). `screen.rs` (~l.480) has its own private
`fn chain` that does not de-dup; delete it and use `crate::chain`. Reason text may change slightly
from de-duplication; update exact-text tests whose text changes.

- `scanner.rs` ~257/276/280: `CommandScanner::run` builds `failed(format!("...: {e}"))` and an
  inner `Result<_, String>`. `failed()` (l.100) makes `Scan::Failed { reason: String }`.
  l.160: `Err(reason)` from `mode.resolve()` is formatted into the reason.
- `scanner/pg2.rs` 95-213: `Loaded::open`, `Loaded::score`, `finite_score`, `malicious_class`,
  `Pg2Scanner::load` all return `Result<_, String>` built with `format!("...: {e}")`.
- `screen.rs` 286, 392, 416, 464: `warm_up`, `ask_ollama`, `ask_systemone` flatten `url join`,
  `serde_json`, `parse_levels` errors; `read`/`read_detailed`/`warm_up` return `Result<_, String>`.
  `check_pairing`/`check_backend`/`risk_from` also return `String`.
- `composition/mod.rs` 494/498: `run_script` flattens Rune VM errors; returns
  `Result<VerdictKind, String>`. `ReadRecord.result: Result<f64, String>` (eval.rs) and
  `host.rs` `read()` pass the string into the Rune script; `Outcome::Failed(String)`.
- `systemone.rs` 124: `json_body` wraps `serde_json::Error` into `ParseError { detail: String }`
  via `format!("not JSON: {e}")`.
- `structured.rs` 380-391: `ModelReachability::detail` uses `error.to_string()` on a
  `PromptError`, dropping rig's `source()` chain.

## Design

Principle: an error type exists only where a cause is actually being wrapped; leaf errors with no
cause (e.g. "the question has no yes or no answer", non-finite score) stay plain message variants
of the module's enum rather than separate types. Types are `#[derive(Debug)]`, implement `Display`
(own message only, never the cause's text) and `Error::source()`. `chain()` already de-duplicates
a source the message repeats.

1. **`structured.rs`**: `ModelReachability::detail` renders `chain(error)` instead of `error.to_string()` for the
   `Unreachable`, `Unusable` and empty-body `Refused` arms; `PromptError` is a real `Error`.
   `guardian.rs:362` (the `lacks_tool_support` explanation) uses `chain(&error)` as well.
2. **`systemone.rs`**: `ParseError` keeps its kind (`unparseable` etc.) and gains
   `source: Option<Box<dyn Error + Send + Sync>>`; `json_body` sets it to the `serde_json::Error`
   and the detail becomes just `not JSON`. `Error::source()` returns it. The `PartialEq, Eq`
   derive on `ParseError` is dropped (the boxed field). `fontaine-evals/src/screen.rs:354-358`
   (`Failure::new(error.reason, error.detail)`) builds the detail with `chain(&error)`.
3. **`scanner/pg2.rs`**: new `Pg2Error` enum, one variant per current message: `Read { name, source: io::Error }`,
   `Config { source: serde_json::Error }`, `EmptyLabelMap`, `Tokenizer { source: Box<dyn Error+Send+Sync> }`
   (both tokenizer.json sites), `Weights { source: candle_core::Error }`,
   `Build { source: candle_core::Error }`, `Tokenize { source: Box<dyn Error+Send+Sync> }`,
   `Abandoned`, `Inference { source: candle_core::Error }`, `NonFinite(f64)`, `LoadTimeout(secs)`,
   `LoadFailed(String)` (tokio's `JoinError` has no `source()`). Functions return `Result<_, Pg2Error>`;
   `Pg2Scanner::load` returns `Result<Pg2Scanner, Pg2Error>`. Its sole caller,
   `core/scanner_stage.rs:284-288` (`Err(e) => fail(notices, e)`), becomes
   `fail(notices, crate::tools::error_chain::chain(&e))`. `Pg2Scanner::run` renders
   `failed(chain(&e))`.
4. **`scanner.rs`**: new private `CommandError` enum (`Read { source }`, `Wait { source }`),
   carrying only what the `work` block returns, rendered with `failed(chain(&error))`. The spawn,
   no-output and timeout sites stay `failed(format!(..))`; spawn uses
   `format!("cannot start the scanner command: {}", chain(&e))`. The model-unavailable message stays
   `failed(format!("the scanner model is unavailable: {reason}"))` (`reason` is a `String`).
5. **`screen.rs`**: new `ReadError` enum (`Endpoint { source: url::ParseError }`,
   `Request { source: reqwest::Error }`, `Body { source: reqwest::Error }`, `Status { server: &'static str,
   status, detail: Option<String> }`, `Unparseable { source: Box<dyn Error + Send + Sync> }`, `Pairing(String)`, `Backend(String)`,
   `Answer(String)`, `Question`, `Timeout(Duration)` (text "no answer within {ms} ms", asserted by `screen.rs:879`/`1098`),
   `WarmUpTimeout` (uses the `WARM_UP_TIMEOUT` constant)) used by `warm_up`, `read`, `read_detailed`,
   `ask_ollama`, `ask_systemone`. `check_pairing`, `check_backend` and `risk_from` keep returning
   `String` (no wrapped cause; `check_*` are `pub` and re-exported at `guardian.rs:43`);
   `read_detailed`/`ask_ollama` wrap them as `Pairing`/`Backend`/`Answer`. `ReadError` is `pub` and
   re-exported next to `Reader`; the crate root is semver-stable. Existing
   `format!("request failed: {}", chain(&e))` sites become `ReadError::Request`, whose Display is
   `request failed`.
6. **`composition/`**: `run_script` returns `Result<VerdictKind, ScriptError>` (`Start { source }`,
   `Run { source }`, `NotAVerdict(String)` wrapping `host.rs` `verdict_of`'s message, which is
   unchanged); `eval.rs` `Answered.result` and `ReadRecord.result`
   stay `Result<f64, String>`: `send` renders the `ReadError` with `chain` once where it builds
   `Answered`. Its own string errors ("the read was cancelled", "no reader is configured for ...")
   stay strings; "the read did not finish: {error}" (a `JoinError`, no `source()`) is left as is.
   `host.rs` is unchanged (`ReadRecord.result` is already a `String`). `Outcome::Failed(String)` stays a
   string — it is the rendering point; `Ran::Failed(_, String)` likewise is built with `chain`.
   `warm_up` returns `Vec<(String, Result<(), ReadError>)>`; its caller
   `fontaine-evals/src/runner.rs` (~l.898, prints failures with `{e}`) renders with `chain`.

Rendering rule: `chain` is called exactly where a `String` reason is created for `Scan::Failed`,
`Outcome::Failed`, `FailClosed` explanations, or a user warning — never mid-stack.

## Implementation Steps

1. `structured.rs`/`guardian.rs`: `ModelReachability::detail` and the `lacks_tool_support`
   explanation with `chain`.
2. `systemone.rs`: `ParseError` source; update `fontaine-evals/src/screen.rs`.
3. `screen.rs`: `ReadError`, delete the private `chain`; migrate functions; update
   `composition/eval.rs`, `composition/mod.rs` (`warm_up`, `run_script`) and `fontaine-evals/src/runner.rs`.
4. `scanner.rs`: `CommandError`.
5. `scanner/pg2.rs`: `Pg2Error`; update `load` callers.
6. Update/extend tests (below), then run the gate commands from `rust/`: `cargo fmt --check`,
   `cargo clippy --all-targets -- -D warnings`, `cargo test`, and (pg2 is feature-gated)
   `cargo clippy --all-targets --features fontaine/pg2 -- -D warnings` on Linux.

## Files to Modify

`guardian/structured.rs`, `guardian/guardian.rs`, `guardian/systemone.rs`, `guardian/screen.rs`,
`guardian/scanner.rs`, `guardian/scanner/pg2.rs`, `guardian/composition/{mod,eval}.rs`,
`core/scanner_stage.rs`, `fontaine-evals/src/{runner,screen}.rs`, `CHANGELOG.md` (the entry notes the
signature change of `Reader::read`/`read_detailed`/`warm_up`, `Composition::warm_up` and
`Pg2Scanner::load` (error type `String` -> `Pg2Error`), and that `systemone::ParseError` drops its
`PartialEq, Eq` derives and gains a source field).

## Decisions

- 2026-12-05: `ModeResolver::resolve` keeps `Result<_, String>` (the string is the probe's reason, no cause to preserve).
- 2026-12-05: one error enum per module, not a shared one (keeps variant sets meaningful in a dependency-light module).
- 2026-12-05: hand-written impls, no `thiserror` (matches neighboring modules, avoids a new dependency and `cargo deny` review).
- 2026-12-05: `Outcome::Failed(String)` / `Scan::Failed { reason: String }` stay strings (audit-log, serialized shapes; render once at recording).
- 2026-12-05: flattening sites are in scope only where the type has a real `source()` chain; `JoinError` sites (`composition/mod.rs:557`, pg2 `run` "the scan failed", `eval.rs:217`) and rig `StructuredOutputError` sites (`scanner.rs` "no usable verdict", `guardian.rs:384`) are left alone.

## Documentation

No `docs/` page changes expected: reason text stays equivalent. Add a `CHANGELOG.md` entry under
Unreleased. If a docs page quotes an exact reason string that changes, update it
(`grep -rn` the old text in `docs/`).

## Testing Strategy

Unit tests only, in the existing test modules:

- Fail-closed pinning: for each migrated path, existing tests that assert `Scan::Failed` /
  `FailClosed` / `Outcome::Failed` must stay green — they are the proof outcomes did not change.
  Tests that touch the new types are rewritten: the `screen.rs` `unwrap_err()` assertions (~850,
  879, 942, 1079, 1098, 1105, 1127) assert on `chain(&err)`, and the `pg2.rs` tests at ~235
  (`assert_eq!(finite_score(..), Ok(..))`) and ~257-261 (`malicious_class`) use `unwrap()` /
  `matches!` since `Pg2Error` cannot be `PartialEq`; it derives `Debug`, so existing `.unwrap()`
  calls stay valid.
- New: each new error type's `source()` returns the cause (`Pg2Error::Config`, `CommandError::Read`/`Wait`, `ReadError::Request`/`Unparseable`, `ParseError` from `json_body`,
  `ScriptError`), and `chain()` of it includes the cause text.
- New: `ModelReachability::detail` for an `Unreachable` `PromptError` with a source includes the
  source text.
