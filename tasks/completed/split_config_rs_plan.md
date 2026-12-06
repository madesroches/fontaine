# Split core/config.rs by Concern Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/845

## Overview

`rust/fontaine-sdk/src/core/config.rs` is 4,995 lines (tests from :4826) and holds four concerns:
settings types, per-file validation, guardian composition, and loading/diagnosis. Make it a
module folder split by concern, re-exported so every public path stays the same, and break up its
four oversized functions. Pure refactor: no behaviour change, no change to any error's text or to
which error wins when a file has several problems; `fontaine-sdk/tests/config.rs` passes unchanged.

## Current State

Line numbers are of `config.rs` today.

- Errors and shared enums: `CONFIG_EXIT_CODE`, `ConfigError` with its `Display`/`Error` impls
  (:23-185), `Column` (:190), `PermissionMode` (:213).
- Settings types (:252-1650): `AccountKind`, `Account` and its provider enums, `NetworkSection`,
  `OneOrMany`, every `*Section` (`ModelSection` … `TuiSection`), `HookEvent` and hook types,
  `McpServer`, `LspServer` and its consts, `EnvValue`, and the top-level `Settings`.
- Validation (:1651-2393): `parse_settings`, `validate_settings`, `parse_settings_with_hint`,
  `bare_toml_message`, `line_col`, `check_model_entries`, `model_ref_ok`, `check_account`
  (:1750-1853, nine near-identical "not used by kind" blocks), `check_context_editing`,
  `case_colliding_env_name`, `check_network_shape`, `check_mcp_server`, `validate_values`
  (:1948-2316, ~370 lines, one block per section), `WEBSEARCH_MAX_RESULTS_LIMIT`,
  `check_websearch_values`, `check_handler_fields`, `rule_error`.
- Guardian composition (:2395-2608): `Guardian`, `GuardianComposition`, `CompositionRead` and
  their impls, `backend_of`, `systemone_endpoint`, `screen_key`, `composition_params`,
  `ConfigSpecError`, `DEFAULT_SCREEN_TIMEOUT_MS`, `DEFAULT_HF_TOKEN_ENV`.
- Merged config types (:2611-3160): `Permissions`, `Hooks`, `AutoMode`, `Agents`, `Telemetry`,
  `Websearch`, `ENV_RESERVED_PREFIX`, `Slot`, `ScopeEntry`, `Context`, the goal/retry/shell
  limit consts, `Schedule` … `Tui`, `MainSource`, `Config`, `Config::lsp_table`.
- Merge (:3162-3759): `Config::effective_auto_mode`, `Config::defaults`, `Config::apply`
  (:3312-3711, ~400 lines, one `if let Some` per section), `union`, `union_hooks`, `union_rules`.
- Loading and diagnosis (:3761-4824): `EnvLookup`, `CliRules`, `LoadParams`, file-name consts,
  `Layer`, `leaf_paths`, `collect_sources`, `ProjectFiles`, `project_files`, `local_column`,
  `LayerOutcome`, `LayerDiagnosis`, `diagnosis_order`, `diagnose_file`, `diagnose`, `load`
  (:4079-4331, ~250 lines), `main_source`, `check_network`, `Config::network_for` /
  `loaded_network`, `check_scanner`, `check_composition` (pub, used by `fontaine-evals`),
  `check_statusline`, `check_composition_credentials`, `model_key`, `composition_key`,
  `resolve_telemetry`, `check_websearch`, `websearch_key`, `Config::websearch_config*`,
  `default_search_runtime`, `demotion_hint`, `read_optional`.
- Tests (:4826-4995) use `super::` paths, including private items (`case_colliding_env_name`,
  `Config::apply`, `Settings`).
- Outside users: `crate::core::config::X` across ~215 files, crate-internal calls to
  `bare_toml_message`, `check_mcp_server`, `check_handler_fields`, `union_hooks`, `screen_key`
  (`pub(crate)`), `fontaine-evals/src/live.rs:249` calls `config::check_composition`, and
  `lib.rs` re-exports `PermissionMode`/`HookEvent`. `core.rs:14` declares `pub mod config;`.

Precedent: `tasks/completed/split_permissions_rs_plan.md` (same mechanics: root file kept,
child modules with `pub use` re-exports, items cut verbatim).

## Design

`config.rs` stays as the module root (no `mod.rs`, matching `permissions.rs`) and keeps
`ConfigError`, `CONFIG_EXIT_CODE`, `Column`, `PermissionMode`, `Slot`, `Origin`, `ScopeEntry`,
`MainSource`, `Config` (struct only) and the tests. Each child module's public items are
re-exported with explicit `pub use self::x::{..}` lists (no globs), and `pub(crate)` items with
`pub(crate) use`, so every existing path resolves unchanged.

| New file | Contents |
|---|---|
| `config/settings.rs` | every per-file settings type: `AccountKind`, `Account` and its enums/consts, `NetworkSection`, `OneOrMany`, all `*Section` types, hook types (`HookEvent` … `HooksSection`), `McpServer`, `ToolSearch`, `LspServer` and consts, `LspTable`, `AgentType`, `EnvValue`, `Settings` |
| `config/validate.rs` | `parse_settings`, `validate_settings`, `parse_settings_with_hint`, `bare_toml_message`, `line_col`, `check_model_entries`, `model_ref_ok`, `check_account`, `check_context_editing`, `case_colliding_env_name`, `check_network_shape`, `check_mcp_server`, `validate_values` (now a dispatcher), `WEBSEARCH_MAX_RESULTS_LIMIT`, `check_websearch_values`, `check_handler_fields`, `rule_error` |
| `config/composition.rs` | `Guardian`, `GuardianComposition`, `CompositionRead`, `backend_of`, `systemone_endpoint`, `screen_key`, `composition_params`, `ConfigSpecError`, `DEFAULT_SCREEN_TIMEOUT_MS`, `DEFAULT_HF_TOKEN_ENV`, plus the post-merge composition checks `check_scanner`, `check_composition`, `check_composition_credentials`, `model_key`, `composition_key` |
| `config/merged.rs` | the merged config section types (`Permissions`, `Hooks`, `AutoMode`, `Agents`, `Telemetry`, `Websearch`, `Context`, `Schedule` … `Tui`) with their defaults/impls and limit consts, `Config::defaults`, `Config::effective_auto_mode`, `Config::lsp_table`, `Config::apply` (now a dispatcher), `union`, `union_hooks`, `union_rules` |
| `config/load.rs` | `EnvLookup`, `CliRules`, `LoadParams`, file-name consts, `Layer`, provenance (`leaf_paths`, `collect_sources`), `ProjectFiles`, `project_files`, `local_column`, diagnosis (`LayerOutcome`, `LayerDiagnosis`, `diagnosis_order`, `diagnose_file`, `diagnose`), `load` (split, below), `main_source`, `check_network`, `Config::network_for`/`loaded_network`, `check_statusline`, `resolve_telemetry`, `check_websearch`, `websearch_key`, `Config::websearch_config*`, `default_search_runtime`, `demotion_hint`, `read_optional` |

The issue names four files; `merged.rs` is the fifth because the merged types and `apply` are
neither per-file settings nor loading, and folding ~900 lines of them into `settings.rs` or
`load.rs` would leave a file near the size this issue objects to. Composition's post-merge checks
live in `composition.rs`, not `load.rs`, so everything about the composition sits together.

Constants shared across children (`ENV_RESERVED_PREFIX`, `MAX_GOAL_*`, `MAX_RETRY_COUNT`,
`MAX_SHELL_TIMEOUT_SECS`, `MIN_OLLAMA_CONTEXT_TOKENS`) go with the type they bound and become
`pub(super)` where a sibling reads them. Private helpers a sibling calls become `pub(super)`;
nothing becomes `pub` that was not already, and nothing `pub` becomes narrower. Each file carries
its own `use` lines. The root tests import the private `case_colliding_env_name` from
`super`, so it becomes `pub(super)` in `validate.rs` and the root gets
`#[cfg(test)] use self::validate::case_colliding_env_name;`; `Config::apply`, which the root
tests call, also becomes `pub(super)`.

Impl blocks of `Config` may live in any child module (child modules see the root's private items),
so the merge and load methods move with their concern without widening field visibility.

### Splitting `Config::apply`

`apply` becomes a sequence of calls, one per section, each a method
`fn apply_<section>(&mut self, s: &<Section>, …)` (or a free function on the target type when it
touches one field) living in `merged.rs` beside the merged section type. Sections whose body is
one `if let Some` stay inline in the dispatcher. Methods take `slot`, `column` or `origin` only
where today's body reads them (guardian composition (`column`), permissions (`slot`), hooks and
MCP servers (`origin`), afk (`column`)). The keybinding canonicalisation and the Windows env-name
fold move verbatim, comments included. Today's `[model]`/`[models]` pieces (model.model,
models.roles, then model.effort/max_output_tokens) and the two `[mcp]` pieces (mcp.servers after
hooks; mcp.tool_search/native_tool_search later, after remote) are each grouped into one
per-section call: they write disjoint fields that no code in between reads, so it is
behaviour-neutral. Order is preserved exactly within each section.

### Splitting `validate_values`

`validate_values` becomes a dispatcher in the same order, calling one
`fn check_<section>(… , path: &Path) -> Result<(), ConfigError>` per section block with `?`. The
`bad` closure becomes a small private fn `bad(path, key, msg) -> Result<(), ConfigError>` shared
by the helpers. Every message, key and check order inside a section stays as is; the first
failing section still wins, so the reported error for a multiply-broken file is unchanged.

### Splitting `load`

`load` becomes three stages:

1. `read_layers(params) -> Result<([Layer; 4], ReadLayers), ConfigError>`: read and parse the
   user, project, project-local and `--settings` files, fold `--allowed-tools`,
   `--disallowed-tools` and `--afk-temperature-ceiling` into the CLI layer (its own helper
   `fold_cli_flags`), and build the four `Layer`s in precedence order. Returns what the merge
   needs besides the layers: `ReadLayers { workspace: PathBuf, user_path: PathBuf, flag_rules: bool }`
(the CLI path comes from `params.settings_file`).
2. `merge_layers(params, &layers, &read) -> Config`: scope entries, `mcp-local.toml` and `.mcp.json`
   servers, `apply` per layer, `sources`.
3. `post_merge_checks(&mut config, &layers, params, &user_path) -> Result<(), ConfigError>`:
   `main_source` through `websearch_config`, in today's order.

Read order, error order and every side effect (the `canonicalize`, the files read, the
credentials loaded) are unchanged; read failures still stop before any merge.

### `check_account` as a table

The nine "not used by kind" blocks become rows of `(key, is_set, accepts)` and one loop, in a
helper `not_used(name, provider, rows) -> Result<(), (String, String)>`. To keep which error wins
for an account with several problems, the two value checks interleaved between them stay where
they are: the helper runs over three ordered slices, (wires, model_facts, prompt_caching,
cache_ttl, context_editing), then the `context_editing` value check, then (quota, auth,
context_tokens, think, thinking_off), then the `context_tokens` minimum, then (cli_path,
claude_config_dir) with `accepts` = credential policy is `ExternalCli`. The rest of the function
is unchanged.

No regex or argument matching is introduced, and no permission, guardian or scope rule changes
(security invariants): `check_scope` and `validate_values` run in the same order on the same input.

## Implementation Steps

1. Baseline: from `rust/`, `cargo test -p fontaine-sdk --test config` and
   `cargo clippy --all-targets -- -D warnings` green on the branch.
2. Create `config/settings.rs`; move the settings types verbatim; re-export; build.
3. Create `config/composition.rs`; move the composition types and checks; re-export; build.
4. Create `config/validate.rs`; move validation verbatim; re-export; build.
5. Create `config/merged.rs`; move merged types, `defaults`, `apply`, union helpers; build.
6. Create `config/load.rs`; move loading and diagnosis; build. Root now holds only what the
   Design lists. Commit (move-only).
7. Split `Config::apply` per section (merged.rs). Build + test.
8. Split `validate_values` per section (validate.rs). Build + test.
9. Split `load` into `read_layers`, `fold_cli_flags`, `merge_layers`, `post_merge_checks`. Build + test.
10. Table-drive `check_account`. Build + test.
11. Full CI set (Testing Strategy). Confirm `git diff main -- rust/fontaine-sdk/tests/config.rs`
    is empty and the root's `mod tests` bodies are unchanged (only its `use` lines may change).
12. `CHANGELOG.md`: one `### Changed` line under `[Unreleased]`.

Moves (steps 2-6) are verbatim: cut code, fix imports and visibility only. Logic, names and
comments are untouched until steps 7-10, which each keep their own commit so
`git diff --color-moved` stays reviewable.

## Files to Modify

- `rust/fontaine-sdk/src/core/config.rs` (shrinks to the root)
- `rust/fontaine-sdk/src/core/config/{settings,validate,composition,merged,load}.rs` (new)
- `CHANGELOG.md`

## Trade-offs

- **`apply`/`validate_values` helpers beside each type vs. per-section `impl` on `*Section`**:
  the issue says "next to each `*Section` type"; the merge helpers sit in `merged.rs` next to the
  merged type they write and the validate helpers in `validate.rs`, so settings types stay plain
  data and each file stays one concern.
- **`check_account` single loop vs. three slices**: one loop over all rows with the value checks
  after it would change which error wins for an account with both a bad `context_editing` value
  and a later not-used key; three slices of one helper keep the order.

## Documentation

No user docs change (no behaviour change). Add a `### Changed` line under `[Unreleased]` in
`CHANGELOG.md`, as the `permissions.rs` split did.

## Testing Strategy

Pure refactor, covered by the existing suite, which must pass with the test bodies unchanged:
`cargo test` (notably `fontaine-sdk/tests/config.rs`, the docs-example config test, the
choke-point test and the architecture import tests),
`cargo clippy --all-targets -- -D warnings`,
`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
(the env-name case fold is `cfg!(windows)`), `cargo fmt --check`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace` (intra-doc links such as
[`load`] and [`Config::network_for`] must still resolve from their new modules), and the fixture
guardian evals from AGENTS.md.
A diff review with `git diff --color-moved=dimmed-zebra` confirms steps 2-6 are verbatim. No new
tests: nothing new is behaviour.
