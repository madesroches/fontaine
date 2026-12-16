# Error Chains in the Bin, Android and Evals Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/942

## Overview

Outside the SDK, several places print an error with `{e}`, which shows only the top-level message
and drops its `source()` chain. Others flatten an error into a `String` early. AGENTS.md requires
keeping the cause as `source()` and rendering the chain once, where the error reaches a human. This
plan fixes the four groups the issue lists:
- the user-facing prints in `fontaine` and `fontaine-android`;
- the evals error paths that build `String`s;
- the hand-parsed `[remote] relay` in `attach_cmd`;
- the second, panicking parse of `session_facts` in `live.rs`.

## Current State

**Prints that skip `chain()`** (each `e` is a typed error with a possible source):
- `fontaine/src/lib.rs:506` `could not save the trust decision: {e}` (`ConfigError` from
  `core::trust::record`); `:514` `fontaine: {e}` (`ConfigError` from `load_config`); `:522`
  `cannot show the trust prompt: {e}` (`io::Error`); `:668`, `:703` `cannot start the async
  runtime: {e}` (`io::Error`).
- `fontaine/src/models_cmd.rs:35` and `fontaine/src/auto_mode.rs:259`, `:693`, the same runtime
  message.
- `fontaine/src/plugin.rs:155`: `warning: marketplace `{}`: {e}` (`OpError` from `read_catalog`).
- `fontaine/src/acp/session.rs:548`: `a session task failed: {e}` (`JoinError`).
- `fontaine-android/src/app.rs:406`: `that is not a Fontaine pairing code: {e}` (`TicketError`).
  The crate has its own `crate::error_chain::chain`, which `app.rs` already imports.

**Evals flatten to `String`:**
- `fontaine-evals/src/case.rs:585-644`: `MaterializeError::{Skip(String), Io(String)}`, and
  `io_err` builds `Io` with `format!("{}: {e}", path.display())`. Its callers (`none.rs:97`,
  `live.rs:494`, `baseline.rs:334`) turn the string into an `EvalError` with `e.into()`. The one
  `Skip` built from an `io::Error` (`case.rs:617`, a symlink that cannot be created) stays a
  string. A skip reason is a report field, not an error chain.
- `fontaine-evals/src/sequences.rs:126-131`: `.map_err(|e| e.to_string())` on serde errors,
  then `format!("{place}: {e}")`. Each problem is one line of a `Vec<String>` problem list.
- `fontaine-evals/src/baseline.rs:254`: `map_err(|_| EvalError::from(format!("not JSON: {e}")))`
  flattens the outer serde error into a string.
- `fontaine-evals/src/error.rs` already provides `EvalError` and `WithContext::context`, which keep
  the cause as `source()`.

**`attach_cmd` relay parsing:**
- `fontaine/src/attach_cmd.rs:127` `user_relay` reads the user file into a raw `toml::Table`.
- `:141` `relay_mode` string-matches `"default"`/`"disabled"` and returns `Result<RelayMode, String>`.
- The SDK models the same key: `RemoteRelay` and `RemoteSection` in
  `fontaine-sdk/src/core/config/settings.rs:1081-1106`, re-exported from `core::config`.
- `fontaine-tui/src/ui/remote.rs:612` maps `RemoteRelay` to `RelayMode` with an exhaustive match.

**Eval cases parsed twice:**
- `case.rs:365-412` (`validate_case`) parses `session_facts.{project_environment, active_skills,
  invoked_skill, git_operation}` with `serde_json::from_value` and collects the errors.
- `live.rs:308-331` (`facts_from`) parses the same four values again, with `panic!` on failure.
- `Case.session_facts` stays an untyped `Option<serde_json::Value>`, since `facts_from` also reads
  many other keys loosely.

## Design

### 1. Prints use `chain`

Replace `{e}` with `{}` + `chain(&e)` at every listed site. Use the module's existing `chain`
import where there is one (`acp/session.rs`, `auto_mode.rs`, `models_cmd.rs`, `app.rs`). Elsewhere
use the fully-qualified `fontaine_sdk::tools::error_chain::chain`, as `lib.rs` already does. In
`auto_mode.rs` the message goes to `fail(String, u8)`, so it becomes
`fail(format!("cannot start the async runtime: {}", chain(&e)), 1)`.

`lib.rs:449` and `:514` (`fontaine: {e}` for the `ConfigError` from `load_config`) get the same
treatment, as they are the same kind of site. Every other `eprintln!("fontaine: {e}")` in the bin that the issue does not
list is out of scope. That includes `attach_cmd.rs:191`/`:292`, where `resolve_dirs` returns a
`ConfigError` that has no source.

### 2. Evals keep the source

`MaterializeError` becomes:

```rust
#[derive(Debug)]
pub enum MaterializeError {
    Skip(String),
    Io(EvalError),
}
```

`io_err(path, e)` becomes `MaterializeError::Io(caused(path.display().to_string(), e))`, with a
small `pub fn caused(message, source) -> EvalError` helper in `error.rs` that
`WithContext::context` also uses. This drops `PartialEq, Eq` from the derive: `EvalError` is a
`Box<dyn Error>`, and nothing compares `MaterializeError` values. The three callers' `MaterializeError::Io`
arms (`none.rs:97`, `live.rs:494`, `baseline.rs:334`) change from `e.into()` to `return Err(e)`, since
`EvalError` to `EvalError` would trip clippy `useless_conversion`.

`baseline.rs:254`: when a line fails, the current code reports the *whole-text* parse error `e`,
flattened into the message. Keep that semantic but keep `e` as the source. Collect the per-line
parse into `Result<Vec<Value>, serde_json::Error>` and, on failure, return
`Err(e).context("not JSON")` (`e` is moved once; `serde_json::Error` is not `Clone`):

```rust
Err(e) => match text.lines().map(serde_json::from_str).collect::<Result<Vec<Value>, _>>() {
    Ok(events) => Ok(events),
    Err(_) => Err(e).context("not JSON"),
},
```

`sequences.rs:126-131`: the `.map_err(|e| e.to_string())` calls become
`.map_err(|e| chain(&e))`. No type change.

### 3. `attach_cmd` reads the SDK type

Replace the raw-table parse with a typed, user-scope-only read:

```rust
#[derive(Deserialize, Default)]
struct UserRemote { remote: Option<RemoteSection> }
```

This is deserialized with `toml::from_str::<UserRemote>`. It would ignore unknown top-level keys,
and the user file has many. But `RemoteSection` is `deny_unknown_fields`, so a typo inside
`[remote]` is still an error. A wrong value such as `relay = "disable"` fails serde's enum
deserialization, and the error names the variants.

The mapping is a `fn relay_mode(relay: RemoteRelay) -> RelayMode` with an exhaustive `match`. A
new `RemoteRelay` variant then fails to compile here instead of being silently ignored. That is
the property the issue asks for.

`user_relay` returns `Result<RelayMode, RuntimeError>`, built with
`RuntimeError::caused(format!("cannot parse {}", path.display()), e)` for the parse failure and
`cannot read …` for the read failure, so the cause stays a `source()`. The caller prints `chain(&e)` and exits `EXIT_CONFIG`, as today.

### 4. Eval `session_facts` parsed once

Parse inside deserialization: `session_facts` deserializes through a type that parses the four
typed fields and keeps the raw value for the loose keys:

```rust
#[derive(Clone, Debug, Default)]
pub struct SessionFactsInput {
    pub raw: serde_json::Value,
    pub project_environment: Option<ProjectEnvironmentFacts>,
    pub active_skills: Vec<ActiveSkill>,
    pub invoked_skill: Option<InvokedSkill>,
    pub git_operation: Option<GitOperation>,
}

impl<'de> Deserialize<'de> for SessionFactsInput { /* deserialize Value, then parse the four,
    each failing with serde::de::Error::custom(format!("`session_facts.{key}` does not parse: {e}")) */ }
```

`Case.session_facts` becomes `Option<SessionFactsInput>`. A malformed fact then fails at case
deserialization with the field named. `load_dataset` already reports that as a `file:line:
<serde message>` problem; every other line is still loaded and checked, and a case whose fact does
not parse reports only that error. `validate_case` drops its four parse
blocks. The other `session_facts` checks (`agent_task`, `git_remote_names`) read `facts.raw`.
`facts_from` in `live.rs` reads the typed fields directly, with no `panic!`. `baseline.rs:146`
(`case.session_facts.is_some()`) is unchanged.

## Implementation Steps

1. **Prints** — edit `fontaine/src/lib.rs` (6 sites), `models_cmd.rs`, `auto_mode.rs` (2),
   `plugin.rs`, `acp/session.rs`, `fontaine-android/src/app.rs`.
2. **Evals error paths** — `fontaine-evals/src/case.rs` (`MaterializeError::Io(EvalError)`,
   `io_err`), `error.rs` (`caused` helper, used by `WithContext::context`), `baseline.rs` (`events`, and its
   `MaterializeError::Io` arm), `none.rs` and `live.rs` (their `MaterializeError::Io` arms),
   `sequences.rs` (`chain`).
3. **attach relay** — `fontaine/src/attach_cmd.rs`: typed `UserRemote` read, exhaustive
   `RemoteRelay → RelayMode` mapping, `RuntimeError`-based errors with `chain` at the print;
   update its two unit tests.
4. **Eval facts** — `fontaine-evals/src/case.rs` (`SessionFactsInput`, `validate_case`),
   `live.rs` (`facts_from`), plus any test in `fontaine-evals` that reads `case.session_facts` as a
   `Value`.
5. Add one line to `CHANGELOG.md` under the unreleased section.
6. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test -p fontaine -p
   fontaine-evals -p fontaine-android`, and the two fixture evals.

## Files to Modify

- `rust/fontaine/src/{lib.rs, models_cmd.rs, auto_mode.rs, plugin.rs, acp/session.rs, attach_cmd.rs}`
- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-evals/src/{case.rs, error.rs, baseline.rs, sequences.rs, live.rs, none.rs}`
- `CHANGELOG.md`

## Decisions

- 2026-12-15: `attach` uses a narrow typed read of `[remote]` rather than `parse_settings`, so unrelated user-file problems don't block attach.
- 2026-12-15: `session_facts` are parsed inside `Deserialize`, so no `Case` can exist unparsed.
- 2026-12-15: `sequences.rs` and `load_dataset` keep their `Vec<String>` problem lists; only the `sequences.rs:126-131` `to_string()` calls switch to `chain`.

## Documentation

None: no user-visible behavior or configuration changes. Error messages gain their cause text, and
an attach-time `[remote] relay` typo is reported through serde's message, which names the valid
values. `CHANGELOG.md` gets one line under the unreleased section, through the PR step.

## Testing Strategy

Unit tests (all reachable with constructed inputs):
- `attach_cmd`:
  - `user_relay` returns `Default` for a missing file, `Disabled` for `relay = "disabled"`, and an
    error whose `chain` contains `cannot parse` for malformed TOML (the existing test, adapted).
  - A bad value (`"disable"`, `false`, `3`) and an unknown key inside `[remote]` are errors.
  - Unrelated top-level keys and sections in the user file are ignored.
- `case.rs`:
  - A malformed `session_facts.git_operation` (the existing test) still yields a problem naming
    `session_facts.git_operation`, now through `load_dataset`/deserialization. Adapt the test to
    deserialize and assert the error text.
  - A well-formed case carries the typed `git_operation`/`invoked_skill` on `session_facts`.
- `case.rs` `materialize`: an I/O failure (a file path whose parent is an existing *file*)
  yields `MaterializeError::Io` whose rendered chain contains both the path and the OS cause, and
  whose `source()` is `Some`.
- `rust/fontaine-evals/tests/baseline.rs` (the existing `extract_denials("not json")` check, ~line 52):
  assert the rendered chain starts with `not JSON` and `source()` is `Some`.
- `live.rs`: the existing `facts_from` tests keep passing on typed fields. The `panic!` paths are
  gone, so no test is needed for them.
- The print-site changes are one-line formatting swaps with no branch logic. The existing suites
  and clippy cover them, and no new test is added for them.

## Open Questions
