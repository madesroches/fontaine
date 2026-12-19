# Split core/plugins.rs by Responsibility Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1004

## Overview

`rust/fontaine-sdk/src/core/plugins.rs` is 2,433 lines. It mixes registry I/O, the manifest
builder (`build_plugin`), the MCP/LSP/hooks/permissions component parsers, the marketplace
catalog parser, an inherent `impl Config { apply_plugins }` that sits outside `config/`, and the
content hashing used for pins and approval fingerprints. Split it into submodules along those
seams, move `apply_plugins` into `core/config/` next to `union_hooks`, and move the inline tests
to their own file. No behaviour change and no public API change: every `core::plugins::X` path
and `Config::apply_plugins` stay as they are.

## Current State

Line numbers are of `plugins.rs` today.

- Module doc, imports, the nine public file/dir consts (`REGISTRY_FILE` … `LSP_FILE`) (:1-35).
- Shared types: `PluginDir`, `PluginFile`, `PluginContext` (:37-68); `PluginError` with
  `Display`, `Error` and the private constructors `in_plugin`, `in_plugin_caused`, `in_file`,
  `in_file_caused` (:70-147); `PluginHooks`, `PluginBuild`, `PluginSummary`,
  `PluginContributions` (:149-203).
- Registry: `Registry`, `MarketplaceEntry`, `InstalledPlugin` (:205-255); `staged_dir`, `sibling`
  (:257-269); `registry_path`, `marketplace_dir`, `checkout_dir`, `short_pin` (:313-339);
  `read_registry`, `write_registry`, `validate_plugins_toml`, `registry_names_valid`,
  `valid_plugin_name` (:341-411).
- Catalog types: `Catalog`, `CatalogPlugin`, `CatalogSource` + `display` (:271-311).
- `plugin_origin` (:413), used by `parse_hooks_file` and `apply_plugins`.
- Loading: `load_installed` (:424-503), `build_plugin` (:507-721), and the manifest path helpers
  `inside`, `manifest_file_paths`, `resolved_component_paths`, `strings_of`, `sorted_entries`,
  `skill_components`, `markdown_files`, `walk_markdown` (:723-904).
- Component parsers: `McpLoad`, `parse_mcp`, `parse_mcp_file`, `McpLoad::merge` (:906-985);
  `LspSources`, `parse_lsp`, `LSP_KEYS`, `parse_lsp_map` (:987-1234); `parse_hooks`,
  `parse_hooks_file`, `expand_plugin_dirs`, `map_hook_matcher`, `single_matcher` (:1236-1589);
  `rewrite_mcp_reference` (`pub(crate)`, used by `core/extensions.rs:18`), `is_mcp_tool_name`
  (:1591-1609); `PluginRules`, `parse_permissions` (:1611-1713); `warn_once` (:1715), used by the
  manifest builder and the parsers.
- Catalog parsing: `parse_catalog`, `git_positional_ok`, `parse_source` (:1721-1877).
- `impl crate::core::config::Config { pub fn apply_plugins }` (:1879-1954). It builds a
  `PluginError` with a struct literal (the private `source` field set to `None`) and calls
  `plugin_origin()` and `crate::core::config::union_hooks`.
- Hashing: `content_hash`, `tree_hash`, `definition_text`, `referenced_vars`, `skill_commands`,
  `approval_fingerprint` (:1956-2198).
- Inline tests `mod tests { use super::*; use crate::tools::error_chain::chain; ... }` (:2200-2433).
  They call `read_registry`, `registry_path`, `parse_catalog`, `short_pin`, `valid_plugin_name`,
  `map_hook_matcher`, `parse_permissions`, `content_hash`, the catalog types and `expand_vars`.

Outside users reach these items as `crate::core::plugins::X` / `fontaine_sdk::core::plugins::X`
(`plugin_ops.rs`, `extensions.rs`, `mcp_json.rs`, `skill_trust.rs`, `agent/reload.rs`,
`assemble.rs`, the `fontaine` bin's `plugin.rs`/`plugin_auto_update.rs`/`mcp_*`/`doctor_cmd.rs`,
`fontaine-tui`, and SDK integration tests `plugins.rs`, `plugin_reload.rs`, `core_lsp.rs`,
`trusted_skills.rs`, `lifecycle_hooks.rs`, `docs.rs`). `core.rs:58` declares `pub mod plugins;`.
`config.rs` re-exports `union_hooks` as `pub(crate)` from `config/merged.rs:1063`.

## Design

`plugins.rs` stays the module root (no `mod.rs`, as in the `permissions`, `config` and
`user_hooks` splits) and re-exports each submodule's public items with `pub use`, so every
existing `core::plugins::X` path is unchanged. Child modules see the root's private items (the
`PluginError` constructors and its private `source` field included), so items kept in the root
need no visibility change. Items one submodule uses from a sibling widen from private to
`pub(super)`; nothing private becomes `pub`.

| File | Contents |
|---|---|
| `plugins.rs` (root) | module doc, the nine consts, `PluginDir`, `PluginFile`, `PluginContext`, `PluginError` (+ impls), `PluginHooks`, `PluginBuild`, `PluginSummary`, `PluginContributions`, `plugin_origin`, `warn_once`, the `mod` / `pub use` / `pub(crate) use` lines |
| `plugins/registry.rs` | `Registry`, `MarketplaceEntry`, `InstalledPlugin`, `staged_dir`, `sibling`, `registry_path`, `marketplace_dir`, `checkout_dir`, `short_pin`, `read_registry`, `write_registry`, `validate_plugins_toml`, `registry_names_valid`, `valid_plugin_name` |
| `plugins/manifest.rs` | `load_installed`, `build_plugin`, `inside`, `manifest_file_paths`, `resolved_component_paths`, `strings_of`, `sorted_entries`, `skill_components`, `markdown_files`, `walk_markdown` |
| `plugins/components.rs` | `McpLoad` (+ `merge`), `parse_mcp`, `parse_mcp_file`, `LspSources`, `parse_lsp`, `LSP_KEYS`, `parse_lsp_map`, `parse_hooks`, `parse_hooks_file`, `expand_plugin_dirs`, `map_hook_matcher`, `single_matcher`, `rewrite_mcp_reference`, `is_mcp_tool_name`, `PluginRules`, `parse_permissions` |
| `plugins/catalog.rs` | `Catalog`, `CatalogPlugin`, `CatalogSource` (+ `display`), `parse_catalog`, `git_positional_ok`, `parse_source` |
| `plugins/fingerprint.rs` | `content_hash`, `tree_hash`, `definition_text`, `referenced_vars`, `skill_commands`, `approval_fingerprint` |
| `plugins/tests.rs` | the current inline test module, bodies unchanged |

Placement notes:

- `load_installed` goes with `build_plugin` in `manifest.rs`: it is the loop that calls
  `build_plugin` per registry entry and folds the builds into `PluginContributions`; the registry
  module stays pure file I/O and naming, and the dependency stays one-way (manifest → registry).
- `plugin_origin` stays in the root because `components` and `config/` use it; `warn_once`
  because `manifest` and `components` both use it.
- `valid_plugin_name` is the registry's naming rule; `manifest.rs` and `catalog.rs` (`parse_catalog`
  calls it at :1733, :1757) import it from `super::registry` (it is already `pub`).
- `rewrite_mcp_reference` keeps `pub(crate)` and is re-exported from the root with
  `pub(crate) use self::components::rewrite_mcp_reference;` so `extensions.rs:18` is unchanged.
- `pub(super)` widenings: `parse_mcp`, `parse_lsp`, `LspSources` (and its fields, built with a
  struct literal in `build_plugin`), `parse_hooks`, `parse_permissions`, `PluginRules` (type and
  fields, read in `build_plugin`), `McpLoad` (type and fields), `map_hook_matcher` (tests),
  `registry_names_valid` (called by `load_installed`), `inside` (called by `parse_lsp`);
  `strings_of` stays private to `manifest.rs`; `tree_hash` stays private to `fingerprint.rs`.
  Private types returned from `pub(super)` fns would trip `private_interfaces`, hence the types
  are widened too.

### `apply_plugins` moves into `config/merged.rs`

The `impl Config { pub fn apply_plugins(..) }` block moves verbatim into `config/merged.rs`,
directly after `union_hooks`, so `config/` owns every inherent method on `Config` and the hook
union it calls sits beside it. Two edits are forced by the move out of `plugins`' privacy scope:

- The collision error's struct literal `PluginError { plugin: Some(..), file, message, source: None }`
  cannot name the private `source` field from `config/`. It becomes
  `PluginError::in_plugin(plugin, PathBuf::from(USER_FILE), format!(..))`, which builds the same
  value (`in_plugin` sets `plugin: Some(plugin.to_string())` and `source: None`). `in_plugin`
  widens to `pub(crate)`; the other three constructors stay private.
- `plugin_origin` widens to `pub(crate)` and is imported; the bare `plugin_origin()` call stays
  unchanged. `crate::core::config::union_hooks` becomes the local `union_hooks`.

`merged.rs` adds `use crate::core::plugins::{PluginContributions, PluginError, plugin_origin};`,
`use super::USER_FILE;` and `std::collections::BTreeSet`.

### Tests

The `#[cfg(test)] mod tests { ... }` block moves to `plugins/tests.rs`, declared as
`#[cfg(test)] mod tests;` in the root. `use super::*;` then reaches the root and its `pub use`
re-exports; the tests add `use` lines for the items that are not re-exported (`super::components::{map_hook_matcher, parse_permissions}`)
and for root imports the tests relied on through `super::*`. The exact set is
`use super::*; use super::components::{map_hook_matcher, parse_permissions};
use crate::core::mcp_json::expand_vars; use crate::tools::error_chain::chain;`. Only `use` lines
are added; the test bodies stay byte-for-byte.

## Implementation Steps

1. Baseline from `rust/`: `cargo test -p fontaine-sdk --lib plugins` and
   `cargo nextest run -p fontaine-sdk --test plugins --test plugin_reload --test core_lsp --test trusted_skills --test lifecycle_hooks --test docs`
   are green.
2. Move the tests to `plugins/tests.rs`; fix only `use` lines; build the tests.
3. Cut `catalog.rs`, `registry.rs`, `fingerprint.rs`, `components.rs`, `manifest.rs` verbatim, in
   that order, adding the root `mod`/`pub use` lines and fixing imports and visibilities
   (`pub(super)` only). `cargo check -p fontaine-sdk --all-targets` after each file.
4. Move `apply_plugins` to `config/merged.rs` after `union_hooks`, with the two forced edits
   above (`in_plugin` and `plugin_origin` widened to `pub(crate)`).
5. Confirm the root holds only the items in the Design table and no file under
   `core/plugins*` contains `impl crate::core::config::Config` or `impl Config`.
6. Run the checks in Testing Strategy, and add the `CHANGELOG.md` line.

## Files to Modify

- `rust/fontaine-sdk/src/core/plugins.rs` (shrinks to the root)
- `rust/fontaine-sdk/src/core/plugins/{registry,manifest,components,catalog,fingerprint,tests}.rs` (new)
- `rust/fontaine-sdk/src/core/config/merged.rs` (gains `apply_plugins`)
- `CHANGELOG.md`

## Documentation

No product documentation names `plugins.rs` or its internals (`docs/` only describes plugin
behaviour), so no page changes. Add a `### Changed` line under `[Unreleased]` in `CHANGELOG.md`,
as the earlier file splits did, citing #1004 (internal refactor, not breaking).

## Testing Strategy

Pure refactor, covered by the existing suite with no assertion edited: the moved unit tests, and
`tests/plugins.rs` (which calls `Config::apply_plugins` directly, including the
re-application and collision paths), `tests/plugin_reload.rs`, `tests/core_lsp.rs`,
`tests/trusted_skills.rs`, `tests/lifecycle_hooks.rs`, `tests/docs.rs`, the `plugin_ops` unit
tests and the `fontaine`/`fontaine-tui` plugin tests. Run the AGENTS.md core set from `rust/`:
`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
(the hashing code has path-separator handling), `cargo nextest run`, `cargo test --doc`, and
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace` (intra-doc links such as
``[`content_hash`]`` and ``[`PluginBuild`]`` must still resolve from their new modules).
`git diff --color-moved=dimmed-zebra` confirms the moved code is verbatim apart from `use` lines,
visibilities, intra-doc link paths and the collision-error constructor. The one link path that
changes is `approval_fingerprint`'s ``[`PluginBuild`]``, which becomes
``[`PluginBuild`](super::PluginBuild)`` in `fingerprint.rs` (importing it only for the link would
trip `unused_imports`).

## Decisions

- 2026-12-18: `apply_plugins` goes in `config/merged.rs` beside `union_hooks` rather than a new `config/plugins.rs` (the issue asks for it; a 75-line method does not warrant a file).
- 2026-12-18: the collision error uses `PluginError::in_plugin` widened to `pub(crate)` rather than making `source` `pub(crate)` (keeps the field encapsulated).
- Implementation: removed the now-unused `pub(crate) use self::merged::union_hooks;` re-export from `config.rs` (its only outside user was `apply_plugins`, now in `merged.rs`; kept it would trip `unused_imports`).
