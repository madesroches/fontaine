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
from de-duplication; update exact-text tests accordingly.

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
- `structured.rs` 115: `ModeResolver::resolve() -> Result<OutputMode, String>` (the string is the
  probe's `Incapable(reason)`); 380-391: `ModelReachability::detail` uses `error.to_string()` on a
  `PromptError`, dropping rig's `source()` chain.

## Design

Principle: an error type exists only where a cause is actually being wrapped; leaf errors with no
cause (e.g. "the question has no yes or no answer", non-finite score) stay plain message variants
of the module's enum rather than separate types. Types are `#[derive(Debug)]`, implement `Display`
(own message only, never the cause's text) and `Error::source()`. `chain()` already de-duplicates
a source the message repeats.

1. **`structured.rs`**: `ModeResolver::resolve` keeps `Result<_, String>`.
   `ModelReachability::detail` renders `chain(error)` instead of `error.to_string()` for the
   `Unreachable`, `Unusable` and empty-body `Refused` arms; `PromptError` is a real `Error`.
   `guardian.rs:362` (the `lacks_tool_support` explanation) uses `chain(&error)` as well.
2. **`systemone.rs`**: `ParseError` keeps its kind (`unparseable` etc.) and gains
   `source: Option<Box<dyn Error + Send + Sync>>`; `json_body` sets it to the `serde_json::Error`
   and the detail becomes just `not JSON`. `Error::source()` returns it.
3. **`scanner/pg2.rs`**: new `Pg2Error` enum, one variant per current message: `Read { name, source: io::Error }`,
   `Config { source: serde_json::Error }`, `EmptyLabelMap`, `Tokenizer { source: Box<dyn Error+Send+Sync> }`
   (both tokenizer.json sites), `Weights { source: candle_core::Error }`,
   `Build { source: candle_core::Error }`, `Tokenize { source: Box<dyn Error+Send+Sync> }`,
   `Abandoned`, `Inference { source: candle_core::Error }`, `NonFinite(f64)`, `LoadTimeout(secs)`,
   `LoadFailed { source: JoinError }`. Functions return `Result<_, Pg2Error>`;
   `Pg2Scanner::load` returns `Result<Pg2Scanner, Pg2Error>`. Its sole caller,
   `core/scanner_stage.rs:284-288` (`Err(e) => fail(notices, e)`), becomes
   `fail(notices, crate::tools::error_chain::chain(&e))`. `Pg2Scanner::run` renders
   `failed(chain(&e))`.
4. **`scanner.rs`**: new private `CommandError` enum (`Spawn { source }`, `NoOutput`,
   `Read { source }`, `Wait { source }`, `Timeout(secs)`), the `work` future returns it, and the
   single `failed(chain(&error))` site renders it. The model-unavailable message becomes
   `failed(format!("the scanner model is unavailable: {}", chain(&reason)))`.
5. **`screen.rs`**: new `ReadError` enum (`Endpoint { source: url::ParseError }`,
   `Request { source: reqwest::Error }`, `Body { source }`, `Status { server: &'static str,
   status, detail: Option<String> }`, `Unparseable { source }`, `Pairing(String)`, `Backend(..)`,
   `Question`, `Timeout`, `WarmUpTimeout`) used by `warm_up`, `read`, `read_detailed`,
   `ask_ollama`, `ask_systemone`, `risk_from`, `check_pairing`, `check_backend`. `ReadError` is
   `pub` and re-exported next to `Reader` (as `guardian.rs:43` does for the check fns); the crate
   root is semver-stable. Existing
   `format!("request failed: {}", chain(&e))` sites become `ReadError::Request`, whose Display is
   `request failed`.
6. **`composition/`**: `run_script` returns `Result<VerdictKind, ScriptError>` (`Start { source }`,
   `Run { source }`, `NotAVerdict(type)`); `eval.rs` `Answered.result` and `ReadRecord.result`
   stay `Result<f64, String>`: `send` renders the `ReadError` with `chain` once where it builds
   `Answered`. Its own string errors ("the read was cancelled", "no reader is configured for ...")
   stay strings; "the read did not finish: {error}" flattens a `JoinError`, so that site renders
   it with a proper source/chain instead. `host.rs` `read()` renders `chain` for the Rune script's
   `Result<Score, String>` (the script boundary stays a string). `Outcome::Failed(String)` stays a
   string — it is the rendering point; `Ran::Failed(_, String)` likewise is built with `chain`.
   `warm_up` returns `Vec<(String, Result<(), ReadError>)>`; its callers (`core/agent/setup.rs`
   discards it) render with `chain`, including `fontaine-evals/src/runner.rs` (~l.898, prints
   `warm_up` failures with `{e}`). `composition/mod.rs:215-217` feeds `check_pairing`/`check_backend`
   errors into `CompositionError::at(name, string)`: render with `chain`/`to_string`.
   `Composed::unavailable_reason` (~l.428) likewise renders with `chain`.

Rendering rule: `chain` is called exactly where a `String` reason is created for `Scan::Failed`,
`Outcome::Failed`, `FailClosed` explanations, or a user warning — never mid-stack.

## Implementation Steps

1. `structured.rs`/`guardian.rs`: `ModelReachability::detail` and the `lacks_tool_support`
   explanation with `chain`.
2. `systemone.rs`: `ParseError` source.
3. `screen.rs`: `ReadError`, delete the private `chain`; migrate functions; update
   `composition/eval.rs`, `host.rs`, `composition/mod.rs` (`warm_up`, `run_script`,
   `check_pairing`/`check_backend` call, `unavailable_reason`) and `fontaine-evals/src/runner.rs`.
4. `scanner.rs`: `CommandError`.
5. `scanner/pg2.rs`: `Pg2Error`; update `load` callers.
6. Update/extend tests (below), then run the gate commands from `rust/`: `cargo fmt --check`,
   `cargo clippy --all-targets -- -D warnings`, `cargo test`, and (pg2 is feature-gated)
   `cargo clippy --all-targets --features fontaine/pg2 -- -D warnings` on Linux.

## Files to Modify

`guardian/structured.rs`, `guardian/guardian.rs`, `guardian/systemone.rs`, `guardian/screen.rs`,
`guardian/scanner.rs`, `guardian/scanner/pg2.rs`, `guardian/composition/{mod,eval,host}.rs`,
`core/scanner_stage.rs`, `fontaine-evals/src/runner.rs`, `CHANGELOG.md` (the entry notes the
signature change of `Reader::read`/`read_detailed`/`warm_up`, `check_pairing`, `check_backend` and
`Composition::warm_up`).

## Trade-offs

- One shared guardian error enum vs one per module: per-module (as the issue proposes) keeps each
  variant set meaningful and avoids a catch-all type in a module that must stay dependency-light.
- `thiserror`: not a current dependency; hand-written impls match neighboring modules and avoid a
  new dependency (and a `cargo deny` review).
- Keeping `Outcome::Failed(String)` / `Scan::Failed { reason: String }`: these are the audit-log
  record shapes (and serialized); the rule is to render once at the point of recording, so they
  stay strings.

## Decisions

- 2026-12-05: `ModeResolver::resolve` keeps `Result<_, String>` (the string is the probe's reason, no cause to preserve).

## Documentation

No `docs/` page changes expected: reason text stays equivalent. Add a `CHANGELOG.md` entry under
Unreleased. If a docs page quotes an exact reason string that changes, update it
(`grep -rn` the old text in `docs/`).

## Testing Strategy

Unit tests only, in the existing test modules:

- Fail-closed pinning: for each migrated path, existing tests that assert `Scan::Failed` /
  `FailClosed` / `Outcome::Failed` must stay green unchanged — they are the proof outcomes did not
  change. Where a test asserts exact reason text, update it only if the chain order changes it.
- New: each new error type's `source()` returns the cause (`Pg2Error::Config`, `CommandError::Spawn`
  with a missing program, `ReadError::Request`/`Unparseable`, `ParseError` from `json_body`,
  `ScriptError`), and `chain()` of it includes the cause text.
- New: `ModelReachability::detail` for an `Unreachable` `PromptError` with a source includes the
  source text.
