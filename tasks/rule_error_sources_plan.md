# Keep Error Sources in Rule and Plugin Parsing Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/894

## Overview

Permission-rule parsing and the plugin fingerprint/hash code flatten underlying errors into a
`String` with `.map_err(|e| e.to_string())`, which breaks the `AGENTS.md` error-handling rule:
keep a cause as `source()` and render the chain once, with
`fontaine_sdk::tools::error_chain::chain`, where it reaches a human. This plan keeps the
`ignore::Error`, `io::Error`, `PluginError` and `toml` causes as real `source()` links. It also
makes every place that renders a `RuleError` use `chain`, so the detail still reaches the user.
This changes only what error messages carry. No allow/ask/deny outcome changes.

## Current State

- `rust/fontaine-sdk/src/core/permission_rules.rs`
  - `RuleError { pub rule: String, pub reason: String }` (line 87) derives
    `Clone, Debug, PartialEq, Eq` and has an empty `impl Error` (no `source()`).
  - `parse_rule` (line 104) builds it with a `fail(&str)` closure from `String` reasons that come
    back from `validate_specifier` → `shell_spec` / `domain_spec` / `path_spec` → `gitignore`.
  - `gitignore()` (lines 281-295) maps `ignore::Error` from `case_insensitive`, `add_line` and
    `build` to `e.to_string()`, so the cause is lost. In `ignore` 0.4.33, `Error::Glob` already
    holds the globset text as a `String`. The cause we can keep is the `ignore::Error` itself.
  - `path_spec` / `shell_spec` / `domain_spec` are also used by the matchers (lines 462, 540,
    587, 696). They only check `is_ok()` there, so changing their error type does not affect
    matching.
- Places that render a `RuleError` today with `to_string()`/`{e}`:
  - `core/config/validate.rs:945` `rule_error` → `ConfigError::invalid(path, key, e.to_string())`
  - `core/config/load.rs:473` → `ConfigError::usage(format!("{flag}: {e}"))`
  - `core/plugins.rs:1651` → `PluginError::in_plugin(.., format!("`permissions.{key}`: {e}"))`
  - `core/user_config.rs:32` → `invalid(e.to_string())` (an `io::Error`)
  - `core/extensions.rs:166` (`map_tool_entry`), `core/plugins.rs:1567, 1571`
    (`single_matcher`), `core/skills.rs:240-241`, `fontaine/src/claude_compat/approver.rs:78`
    (`rule_of`): `parse_rule(..).map_err(|e| e.to_string())` inside `Result<_, String>` validation
    helpers.
  - `fontaine-evals/src/case.rs:389` → `err(format!("permissions.{list}: {e}"))`. The evals'
    `baseline.rs:82` / `none.rs:38` turn the error into `EvalError` (a boxed error), so its
    source is kept.
- `rust/fontaine-sdk/src/core/plugins.rs`
  - `PluginError { plugin, file, message }` (line 71) derives `Clone, PartialEq, Eq` and has no
    `source()`.
  - `tree_hash` (line 1958), and through it `content_hash` (1952), turns `io::Error` into a
    `String` (`read_dir` at 1968, `entry.file_type()` at 1975, `metadata` / `canonicalize`
    below them).
  - `skill_commands` (2082) and `approval_fingerprint` (2118) return `Result<_, String>` and do
    the same with `read_to_string`, `serde_json`, `canonicalize` and `build_plugin`
    (`PluginError` at line 2173).
  - `validate_plugins_toml` (347) flattens `toml::de::Error`. Only `tests/docs.rs:97` uses it,
    in a `match` whose arms are all `Result<(), String>`.
  - Callers: `plugin_ops.rs:620` (`skill_commands`, rendered with `{e}`), `plugin_ops.rs:666`
    (`approval_fingerprint`, `{e}`), `plugin_ops.rs:1130, 1194, 1204` (`content_hash`,
    `map_err(OpError::msg)` / `.ok()`), and `fontaine/src/plugin_auto_update.rs:368`
    (`approval_fingerprint`, `{e}`).
- `plugin_ops::OpError` (line 27) already has `caused(message, source)`, a model for a
  message-plus-source error.

## Design

### 1. `RuleError` carries a source

```rust
#[derive(Clone, Debug)]
pub struct RuleError {
    pub rule: String,
    pub reason: String,
    source: Option<Arc<ignore::Error>>,
}
impl Error for RuleError {
    fn source(&self) -> Option<&(dyn Error + 'static)> { self.source.as_deref().map(|e| e as _) }
}
```

- `Arc` keeps `Clone`. `PartialEq`/`Eq` are dropped unless the compiler shows a user. If one
  exists, write a manual `PartialEq` that compares `rule` and `reason` only.
- The field is concrete (`ignore::Error`) because that is the only cause this grammar can have
  today. It stays private, so it can later become a boxed `dyn Error` without breaking callers.
- `Display` stays `invalid permission rule `{rule}`: {reason}`.

Private plumbing: add a `struct Reason { text: String, source: Option<ignore::Error> }` with
`From<String>`, so `shell_spec` / `domain_spec` / name checks still use `String` via `?` / `into`.
`gitignore()` and `path_spec()` return `Result<_, Reason>`. On an `ignore::Error`, `gitignore`
returns `Reason { text: "invalid path pattern".into(), source: Some(e) }`, its own text rather
than the cause's. The `num_ignores() != 1` branch keeps its current text, with no source.
`validate_specifier` returns `Result<(), Reason>`. `parse_rule`'s `fail` becomes two
constructors (`String` / `Reason`) that fill `RuleError`.

### 2. Every `RuleError` renderer uses `error_chain::chain`

The `reason` no longer repeats the glob detail, so every place that turns a `RuleError` into text
must call `chain(&e)` or keep it as a source:

- `validate.rs::rule_error` → `ConfigError::invalid(path, key, chain(&e))`
- `load.rs:473` → `format!("{flag}: {}", chain(&e))`
- `plugins.rs:1651` → `format!("`permissions.{key}`: {}", chain(&e))`
- `user_config.rs:32` → `io::Error::new(InvalidData, e)` (keeps the source; its callers already
  render `io::Error` with `chain`)
- the `Result<_, String>` helpers (`extensions.rs:166`, `plugins.rs:1567/1571`,
  `skills.rs:240-241`, `approver.rs:78`) → `.map_err(|e| chain(&e))`
- `fontaine-evals/src/case.rs:389` → `chain(&e)`

These helpers' `String` errors are validation messages. Callers prefix them and put them into
other messages that end up on screen, so rendering the full chain at the `String` boundary is
"render once where it reaches a human". See Trade-offs for why their signatures stay as they are.

### 3. Plugin hashing keeps its causes

Add a small error type in `plugins.rs`, modeled on `OpError`:

```rust
#[derive(Debug)]
pub struct FingerprintError { message: String, source: Option<Box<dyn Error + Send + Sync>> }
impl FingerprintError {
    fn msg(message: impl Into<String>) -> Self;
    fn caused(message: impl Into<String>, source: impl Error + Send + Sync + 'static) -> Self;
}
// Display = message; source() = source
```

- `tree_hash`, `content_hash`, `skill_commands`, `approval_fingerprint` return
  `Result<_, FingerprintError>`.
- Each `format!("cannot read {}: {}", path, e)` becomes
  `FingerprintError::caused(format!("cannot read {}", path), e)`. This covers `read_dir`,
  `metadata`, `canonicalize`, `read_to_string` and `serde_json`. `entry.file_type()` becomes
  `caused(format!("cannot stat {}", path), e)`; it used to be a bare `e.to_string()` with no path.
  The `build_plugin` error becomes `caused("cannot build the plugin", e)`. The "has no `name`"
  error becomes `msg(..)`.
- Callers:
  - `plugin_ops.rs:1130, 1204`: `content_hash(&temp).map_err(OpError::msg)` →
    `.map_err(|e| OpError::caused("cannot hash the marketplace", e))`
  - `plugin_ops.rs:1194`: `.ok()`, unchanged
  - `plugin_ops.rs:620, 666` and `plugin_auto_update.rs:368`: `{e}` → `{}` with `chain(&e)`
  - the `content_hash(..).unwrap()` tests are unchanged
- `validate_plugins_toml` returns `Result<(), Box<dyn Error + Send + Sync>>`. The `toml` error
  is passed through with `?`, and `registry_names_valid`'s `String` goes in with `.into()`.
  `tests/docs.rs:97` adds `.map_err(|e| chain(&*e))` to that arm.

`PluginError` itself is unchanged. Its messages are already rendered with `chain` at the sites
the issue does not list, and giving it a source would break its `PartialEq`/`Eq` derives for no
cause the issue names.

## Implementation Steps

1. `permission_rules.rs`: add `Reason`, change `gitignore` / `path_spec` / `validate_specifier`
   signatures, add the `source` field and `Error::source` to `RuleError`, and adjust
   `parse_rule`'s `fail`. Fix any compile errors from the dropped `PartialEq`/`Eq`.
2. Update the `RuleError` renderers listed in Design §2.
3. `plugins.rs`: add `FingerprintError`, convert `tree_hash` / `content_hash` /
   `skill_commands` / `approval_fingerprint`, and convert `validate_plugins_toml`.
4. Update the callers in `plugin_ops.rs`, `plugin_auto_update.rs` and `tests/docs.rs`.
5. Add the tests below. Run `cargo fmt --check`,
   `cargo clippy --all-targets -- -D warnings` and `cargo test` from `rust/`.

## Files to Modify

- `rust/fontaine-sdk/src/core/permission_rules.rs`
- `rust/fontaine-sdk/src/core/config/validate.rs`
- `rust/fontaine-sdk/src/core/config/load.rs`
- `rust/fontaine-sdk/src/core/user_config.rs`
- `rust/fontaine-sdk/src/core/extensions.rs`
- `rust/fontaine-sdk/src/core/skills.rs`
- `rust/fontaine-sdk/src/core/plugins.rs`
- `rust/fontaine-sdk/src/core/plugin_ops.rs`
- `rust/fontaine-sdk/tests/docs.rs`
- `rust/fontaine/src/claude_compat/approver.rs`
- `rust/fontaine/src/plugin_auto_update.rs`
- `rust/fontaine-evals/src/case.rs`

## Trade-offs

- **Change the `Result<_, String>` helpers to return `RuleError` or a new enum (the issue's
  step 3)** vs. **render with `chain` at the `String` boundary.** `map_tool_entry` alone has
  about 30 call sites in three crates, and its `String` errors also carry reasons that have
  nothing to do with `RuleError` (unknown Claude tool names, variable substitution). A new enum
  would spread through all of them for a message that is only ever shown. Rendering with `chain`
  at the boundary keeps the cause's text and is the smallest change. The `RuleError` itself
  keeps its source up to that point.
- **Keep `reason = e.to_string()` and also store the source.** `chain` would de-duplicate the
  repeated text, but that is exactly the `format!("{e}")`-into-another-message pattern
  `AGENTS.md` forbids. Rejected.
- **Box `dyn Error` in `RuleError`.** That loses `Clone`. `Arc<ignore::Error>` keeps it, and the
  field is private, so it can be widened later.
- **Put a source on `PluginError` instead of adding `FingerprintError`.** `PluginError` needs a
  `file` and derives `PartialEq`/`Eq`, and the fingerprint errors are not tied to one file.
  Rejected.

## Decisions

## Documentation

None. No user-facing behavior or documented message changes. A glob error in a rule still
names the bad pattern, now as `…: invalid path pattern: error parsing glob '…': …`.

## Testing Strategy

Unit tests, all in-crate:

- `permission_rules.rs`: a path rule whose glob `ignore` rejects (e.g. `read(a[)`; confirm the
  exact input against globset when writing the test) gives a `RuleError` whose `source()` is
  `Some`. `chain(&e)` contains the bad pattern's glob text. A plain grammar error
  (`read(`) has `source()` = `None`. The existing `parse_rule(..).is_err()` tables stay green,
  so outcomes are unchanged.
- `config/validate.rs`: a settings file with `deny = ["read(a[)"]` fails validation with a
  message that still holds the glob detail. This is a regression guard: rendering the
  `ConfigError` must not drop the cause now that the reason no longer repeats it.
- `plugins.rs`: `content_hash` of a missing directory returns a `FingerprintError` whose
  `source()` downcasts to an `io::Error` with `ErrorKind::NotFound`. `validate_plugins_toml("x =")`
  returns an error whose source chain holds a `toml::de::Error`.
- `extensions.rs`: `map_tool_entry("Read(a[)")` error text contains the glob detail. This checks
  the `chain` rendering at the `String` boundary.

## Open Questions

None.
