# SDK Error Sources Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/941

## Overview

AGENTS.md says to keep a cause as `source()` and to render the chain once, where the error reaches
a human. Several SDK paths still turn the cause into a `String` early: provider `connect` and
`served_model`, `PluginError`, `CompositionError`, `run_user_shell`, MCP server resolution and
resource reads, one trust-file write, and a few guardian fail-closed explanations that use `{e}`
instead of `chain()`. This plan makes each of them keep the cause and render it once. No decision
changes: the text can only explain a Deny, never change it.

## Current State

**Providers** (`rust/fontaine-sdk/src/core/providers/`)
- `mod.rs:204` `Provider::connect -> Result<Arc<dyn AccountClient>, String>`; `mod.rs:373`
  `AccountClient::served_model -> BoxFuture<Result<Option<ServedModel>, String>>`.
- `ConnectContext::http` (`mod.rs:479`) renders `caused_client`'s `RuntimeError` with `chain()`.
- Connectors flatten with `.map_err(|e| chain(&e))`: `kimi.rs:55,57`, `openai_compatible.rs:50,56`,
  `ollama.rs:70`, `databricks.rs:183`; plain-text errors in `databricks.rs:137,156`,
  `opencode_go.rs:98,119`, `claude_subscription/mod.rs:381-401` and `prepare_workdir`
  (`:421`, returns `String`).
- `gateway.rs:39` `ModelsFetcher::served -> Result<_, String>` flattens `reqwest` errors.
- `databricks.rs:428` `parse_model_services -> Result<_, String>` uses
  `format!("... not JSON: {e}")`; its caller wraps the string in rig's
  `ProviderError::Response(String)`.
- `models.rs:560` `client_for -> Result<Client, String>` passes `connect`'s string on. Its callers
  put that string into `ConfigError::Model`, `Probe::Failed`, `GuardianModel::Unavailable.reason`
  and `ExternalCheckError::Failed`, all public `String`-carrying report types.
- `models.rs:318` `ModelHandle::served_model` forwards the string; its only consumer is
  `fontaine-evals/src/live.rs:123`, which prints it.

**Core**
- `plugins.rs:72` `PluginError { plugin, file, message }`, `#[derive(Clone, Debug, PartialEq, Eq)]`,
  empty `impl Error`. Causes are folded into `message` at `:320`, `:338`, `:343`, `:499`, `:506`,
  `:581`, `:722`, `:947`, `:1276`, `:1281`, `:1655` (folds `chain(&e)` of the typed `parse_rule` error into the message), `:1723`; the struct literal at `:1923` (`apply_plugins`) needs `source: None`.
- `plugin_ops.rs:78` `From<PluginError> for OpError` is `OpError::msg(e.to_string())`.
- `skill_trust.rs:320` `ConfigError::Parse { message: format!("cannot encode the record: {e}") }`.
- `user_shell.rs:39` `run_user_shell -> Result<UserShellRun, String>` with
  `.map_err(|e| e.to_string())`; the TUI (`fontaine-tui/src/ui/commands/workspace.rs:75`) prints
  `could not run the command: {e}`.
- `agent/mcp.rs:384` `resolved_server -> Result<Option<McpServer>, String>`, folding the expansion
  error with `format!("MCP server `{name}`: {e}")`; `server_spec` (`:412`) returns `String` and
  flattens `mcp_auth::stored_resource`'s error with `chain()` at `:444`. Callers: `mcp.rs:845,
  931, 990, 1175`, `fontaine/src/mcp_cmd.rs:507`, `fontaine/src/mcp_probe.rs:98`,
  `tests/mcp_scopes.rs:195`, unit test `mcp.rs:1402-1415`.
- `agent/mcp_supervisor.rs:659` `SlotQueries::read_resource` (trait `McpResourceQueries` in
  `tools/mcp/listings.rs:122`) returns `String`, flattening the rmcp error with `chain()` at `:689`;
  `builtins.rs:1331` turns the string into a tool result. `SlotQueries::target` (`:589`) returns
  plain messages with no cause.

**Guardian** (`rust/fontaine-sdk/src/guardian/`)
- `guardian.rs:383` `not a valid verdict: {error}` (the branch above uses `chain(&error)`).
- `scanner.rs:194` `{error}`, `scanner.rs:335` `{e}`, `scanner/pg2.rs:287` `{e}` (JoinError),
  `composition/mod.rs:584` `{error}` (JoinError), `composition/eval.rs:221` `{error}` (JoinError).
- `composition/mod.rs:41` `CompositionError { key, message }`, `#[derive(Clone, Debug, PartialEq,
  Eq)]`, empty `impl Error`; `build()` (`:288`) formats every rune error into the message.
  `core/config/composition.rs:310-373` copies `e.message` into `ConfigError::invalid`.

Existing helpers: `crate::core::RuntimeError` (`new`, `caused`) and `crate::error_chain::chain`
(re-exported as `tools::error_chain::chain`). The guardian module may use `crate::error_chain` but
not `core`.

## Design

### Providers: `ConnectError`

New public type in `core/providers/mod.rs`:

```rust
/// Why an account's client could not be built or asked. Display names the account; the cause is
/// `source()`, so render it with `chain`.
#[derive(Debug)]
pub struct ConnectError {
    pub account: String,
    source: Box<dyn std::error::Error + Send + Sync>,
}
impl ConnectError {
    pub fn new(account: impl Into<String>, source: impl Into<Box<dyn Error + Send + Sync>>) -> Self;
}
// Display: "account `{account}`"; source(): Some(&*self.source)
```

- `Provider::connect -> Result<Arc<dyn AccountClient>, ConnectError>`.
- `ConnectContext::error(&self, source: impl Into<Box<dyn Error + Send + Sync>>) -> ConnectError`
  builds one for `ctx.account_name`. `ConnectContext::http` returns `Result<CausedClient,
  ConnectError>`, wrapping `caused_client`'s `RuntimeError` as is.
- Connectors: an error with a cause becomes `ctx.error(RuntimeError::caused("<context>", e))` or
  `ctx.error(e)` when the error already says what failed; a message with no cause becomes
  `ctx.error(RuntimeError::new("<message>"))`. `prepare_workdir` returns `RuntimeError`.
  Messages that already name the account (`opencode_go.rs:98`) drop the `account `x`` prefix,
  since `ConnectError`'s Display now carries it.
- `AccountClient::served_model -> BoxFuture<Result<Option<ServedModel>, RuntimeError>>`;
  `ModelsFetcher::served` returns `RuntimeError` built with `caused` around the `reqwest` error
  (still `.without_url()`). `ModelHandle::served_model -> BoxFuture<'_, Result<Option<ServedModel>, ConnectError>>` maps it
  to `ConnectError::new(&reference.account, e)`.
  `fontaine-evals/src/live.rs` prints it with `chain`.
- `databricks::parse_model_services -> Result<_, RuntimeError>` with
  `RuntimeError::caused("the model services listing is not JSON", e)`. Its caller renders it with
  `chain()` into `ProviderError::Response`, rig's `String`-only variant (the AGENTS.md third-party
  exception).
- `client_for` keeps `Result<Client, String>` and renders `ConnectError` with `chain()` once.
  Its own credential messages already name the account, and its callers' report types carry
  `String`s; see Trade-offs.

### `PluginError`

- Add `source: Option<Box<dyn Error + Send + Sync>>`; drop the derives that cannot hold it
  (`Clone`, `PartialEq`, `Eq`). If a caller needs one, implement it by hand over the other fields.
  Construction stays private.
- Add `in_plugin_caused(plugin, file, message, source)` and `in_file_caused(file, message,
  source)`. `impl Error for PluginError` returns the source.
- The listed sites pass the cause: `"cannot read it"`, `"cannot write it"`, `"cannot encode the
  registry"`, `"cannot resolve it"`, `"not JSON"`, each with the `io`/`serde_json`/`toml` error as
  the source. `:1655` becomes `in_plugin_caused(plugin, path, format!("`permissions.{key}`"), e)`
  with the typed `parse_rule` error as the source; the `:1923` struct literal gets `source: None`.
- `From<PluginError> for OpError` becomes `OpError::caused(e.to_string(), e)`: `chain` skips the
  repeated top line and goes on to the cause.

### `CompositionError`

- Same shape: add `source: Option<Box<dyn Error + Send + Sync>>` and a `caused(message, source)`
  constructor. Drop the derives the code no longer needs, or implement them by hand ignoring the
  source. `impl Error` returns the source.
- `build()`: `fail` becomes a generic fn taking `impl Error + Send + Sync + 'static` and builds
  `CompositionError::caused(what, error)` at all five setup sites. The compile-diagnostics branch stays a message, because it is a rendered report, not an error.
- Add `CompositionError::detail(&self) -> String`: `message` followed by the source chain. Use it
  where `core/config/composition.rs` copies `e.message` into `ConfigError::invalid`, so the
  config error a human reads still has the cause.

### Core one-offs

- `skill_trust::write`: `ConfigError::Write { path, source: io::Error::other(e) }`. An encode
  failure is a failure to write the record. `io::Error::other` keeps the `toml` error as its
  payload, so Display and `get_ref()` still reach it.
- `run_user_shell -> Result<UserShellRun, RuntimeError>` with
  `RuntimeError::caused("could not run the command", e)`; the TUI prints `chain(&e)`.
- `resolved_server` and `server_spec -> Result<_, RuntimeError>`. The headers-helper refusal and
  the other single-line messages become `RuntimeError::new`; the expansion error becomes
  `RuntimeError::caused(format!("MCP server `{name}`"), RuntimeError::new(e))`; the
  stored-credentials error becomes `RuntimeError::caused(format!("MCP server `{name}`: cannot read
  the stored credentials"), e)`. Callers that store a `String` (`McpState::Failed`,
  `mcp_cmd` `Failure`, the `mcp.rs` state and warning sites) render with `chain()` at that point.
- `McpResourceQueries::read_resource` returns `Result<_, Box<dyn Error + Send + Sync>>` (the
  `tools` module cannot name `core::RuntimeError`). `SlotQueries` builds
  `RuntimeError::caused(format!("reading `{uri}` from MCP server `{server}` failed"), error)` for
  the rmcp error. The other messages convert from `String`. `builtins.rs` renders the tool result
  with `chain()`. `SlotQueries::target` keeps its `String`, because it has no underlying cause.

### Guardian

Use `chain(&error)` at `guardian.rs:383`, `scanner.rs:194`, `scanner.rs:335`, `scanner/pg2.rs:287`,
`composition/mod.rs:584` and `composition/eval.rs:221`. Only the explanation text changes; the
`FailClosed` kind and the Deny stay the same.

Left alone, as the issue says: `Result<_, String>` helpers that produce single-line validation
messages with no underlying cause (rule and trust parsers, `SlotQueries::target`, `client_for`'s
credential messages).

## Implementation Steps

1. **Providers**: add `ConnectError` and `ConnectContext::error`; change `Provider::connect`,
   `ConnectContext::http`, every connector (`anthropic`, `openai`, `gemini`, `openai_compatible`,
   `kimi`, `ollama`, `opencode_go`, `databricks`, `openrouter`, `claude_subscription`), and the
   test impl `NoOverride` in `providers/mod.rs`, and callers in `tests/providers.rs` (use `chain`
   in the `:519` panic). `RuntimeError` has no `PartialEq`, so `assert_eq!` on these results
   (`providers/mod.rs:569`, `gateway.rs:122,135-136,145-148,167-174`) becomes `matches!` or
   `.unwrap()` checks on `Ok`. Then `served_model` (`mod.rs`, `kimi.rs`,
   `openai_compatible.rs`, `gateway.rs`), `ModelHandle::served_model`, `parse_model_services`,
   `client_for`, and `fontaine-evals/src/live.rs`.
2. **PluginError**: add the field, constructors and `source()`; convert the listed sites and
   `From<PluginError> for OpError`.
3. **CompositionError**: add the field, `caused` and `detail`; convert `build()`; use `detail` in
   `core/config/composition.rs`.
4. **Core one-offs**: `skill_trust::write`, `run_user_shell` and its TUI caller,
   `resolved_server`/`server_spec` and their callers, and `McpResourceQueries::read_resource`
   (trait, no-server impl, `SlotQueries`, `builtins.rs`, and the `Fake` impl and `ScriptedRead`
   alias in `rust/fontaine-sdk/tests/mcp_resources.rs:249,257`; scripted errors become
   `Box<dyn Error + Send + Sync>` from `String`).
5. **Guardian**: the six `chain()` substitutions.
6. Tests (below), then `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and
   `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace` from `rust/`.

## Files to Modify

- `rust/fontaine-sdk/src/core/providers/{mod,anthropic,openai,gemini,openai_compatible,kimi,ollama,opencode_go,databricks,openrouter,gateway}.rs`, `providers/claude_subscription/mod.rs`
- `rust/fontaine-sdk/src/core/models.rs`
- `rust/fontaine-sdk/src/core/plugins.rs`, `core/plugin_ops.rs`
- `rust/fontaine-sdk/src/core/skill_trust.rs`, `core/user_shell.rs`
- `rust/fontaine-sdk/src/core/agent/mcp.rs`, `core/agent/mcp_supervisor.rs`,
  `tools/mcp/listings.rs`, `tools/builtins.rs`
- `rust/fontaine-sdk/src/core/config/composition.rs`
- `rust/fontaine-sdk/src/guardian/{guardian,scanner}.rs`, `guardian/scanner/pg2.rs`,
  `guardian/composition/{mod,eval}.rs`
- `rust/fontaine-tui/src/ui/commands/workspace.rs`
- `rust/fontaine/src/mcp_cmd.rs`, `rust/fontaine/src/mcp_probe.rs`
- `rust/fontaine-evals/src/live.rs`
- Tests: `rust/fontaine-sdk/tests/{providers,core_network,mcp_scopes,mcp_resources}.rs` as signatures require

## Trade-offs

- **A typed `ConnectError` vs `RuntimeError` for `connect`.** The issue asks for a type that names
  the account. Each connector already has the account name, so `ConnectError` puts the account
  prefix in one place instead of in each message.
- **Render at `client_for` vs thread `ConnectError` through `ModelError`/`Probe`/`GuardianModel`.**
  Threading it would change public report types (`Probe::Failed(String)`,
  `GuardianModel::Unavailable.reason`, `ConfigError::Model`) and every surface that reads them,
  well beyond this issue. `client_for` is where the connect failure joins its sibling
  credential messages and becomes a report line, so it renders once there.
- **`Box<dyn Error>` vs a typed error in `McpResourceQueries`.** The trait lives in `tools`, which
  cannot import `core`. A boxed error keeps the chain without a new shared type.
- **`ConfigError::Write` with `io::Error::other` vs a new `ConfigError` variant for the trust
  encode failure.** The failure cannot happen for this fixed schema, so it does not justify a new
  variant that every `match` would have to handle.

## Decisions

## Documentation

None. These are internal error types; no page in `docs/` describes them. The changelog entry is
added at PR time.

## Testing Strategy

Unit tests (each failure path can be built with constructed inputs):
- `ConnectError`: Display is `account `x``, `source()` is the cause, and `chain` shows
  `account `x`: <context>: <cause>`. A connector failure (`databricks` without `base_url`) returns
  a `ConnectError` naming the account. `opencode_go` without a sign-in does not repeat the account
  in `chain`.
- `parse_model_services` on non-JSON: the error's `source()` is a `serde_json::Error`.
- `ModelsFetcher::served`: update the existing wiremock tests in `gateway.rs` to assert through
  `chain()`. A connection-refused case keeps a `source()`.
- `PluginError`: `read_registry` on an unreadable path and `parse_catalog` on non-JSON each have a
  `source()`, and the Display does not repeat the cause. `OpError::from(plugin_error)` gives the
  same `chain` text as the `PluginError`.
- `CompositionError::caused`: `source()` is set and `detail()` includes the cause.
- `resolved_server`: update `mcp.rs:1409` to `chain(&err).contains("HOST")` and assert that
  `source()` is set.
- `skill_trust::write`: encoding cannot be made to fail with the fixed schema, so no new test.
  The change is a one-line mapping.
- `run_user_shell`: failing rig's shell runner needs a broken shell binary. The change is a
  one-line mapping onto `RuntimeError::caused`, whose behavior is already unit-tested, so no new
  test.
- Guardian sites: the `JoinError` and serde sites give the same `chain` text as Display today.
  The `StructuredOutputError` sites (`guardian.rs:383`, `scanner.rs:194`) may now add the cause,
  since its Prompt variant is transparent over rig's `PromptError`. The existing fail-closed tests
  still cover the Deny and must stay green.

## Open Questions
