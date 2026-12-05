# Error-Chain Sweep Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/852

## Overview

AGENTS.md requires errors to carry context as a `source()` chain, never `format!("{e}")` /
`e.to_string()` flattened into another error, and the chain rendered once, where it reaches a human,
with `fontaine_sdk::tools::error_chain::chain`. Many sites outside the guardian and `InputSource`
(which have their own issues) still flatten, so `source()` links are dropped and users see only the
outermost message. This plan sweeps the sites listed in the issue, crate by crate.

## Current State

- `chain` (`rust/fontaine-sdk/src/tools/error_chain.rs`) joins `Display` of each `source()` link,
  skipping links the outer message already repeats.
- `RuntimeError::caused(context, source)` keeps a source; `RuntimeError::new(String)` does not
  (`agent/setup.rs:207` uses `new` with an interpolated `{e}` three lines after a `caused`).
- Flattening sites, per the issue:
  - **Binary**: `plugin.rs` (every fn returns `Result<_, String>` with `.map_err(|e| e.to_string())`
    at :87, :91, :121, :187, :296, :306, :412, :451, :507; rendered once at :66), `plugin_auto_update.rs`,
    `telemetry/{mod,micromegas,otlp}.rs`, `attach_cmd.rs`, `claude_compat/{control,approver}.rs`.
  - **TUI**: `ui/mod.rs`, `ui/commands/{auto_mode_setup,session,workspace,reports}.rs`, `ui/remote.rs`,
    `recent.rs`, `url_elicitation.rs`.
  - **SDK core**: `agent/{reload,mcp,setup}.rs`, `child_runner.rs`, `memory_tool.rs`, `keybindings.rs`,
    `extensions.rs`, `bug_drafts.rs`, `mcp_auth.rs`, `config.rs`.
  - **SDK tools/agents**: `websearch.rs`, `webfetch.rs`, `guarded.rs`, `lsp/tool.rs`, `search.rs`,
    `notebook.rs`, `agents/spawn.rs`.
  - **Evals**: ~40 functions return `Result<_, String>`; `{e}` formatting at `runner.rs:529, 900`.
- Exact line numbers are in the issue; re-grep when starting a crate, as lines drift.

## Design

Classify each site and apply the matching fix; no new abstraction except where a `String` error type
forces one.

1. **Site wraps an error into another error type** (`RuntimeError`, `ConfigError`, a local enum):
   replace the interpolation with a constructor that keeps the cause (`RuntimeError::caused(ctx, e)`,
   or an enum variant with `#[source]`). If a type lacks a causal constructor, add one rather than
   formatting.
2. **Site produces a message for a human at the boundary** (eprintln, TUI notice, tool-result text):
   render with `chain(&e)` once there. Where the site is already the boundary, replace `e.to_string()` /
   `{e}` with `chain(&e)`.
3. **`Result<_, String>` plumbing** (`plugin.rs`, evals): change the error type to a typed error
   carrying the source (e.g. `PluginError` with `#[source]`, or `Box<dyn Error + Send + Sync>` where no caller
   dispatches), and render with `chain` at the single boundary (`plugin.rs:66`; the eval entry points).
   `fail(message)` helpers that only wrap a message become a variant with no source.
4. **Third-party errors that drop `source()`**: leave `Display` interpolation as AGENTS.md permits.

Sites whose `{e}` is a deliberate leaf (an error without a source, or a value that isn't an error) are
left alone and listed under Decisions if non-obvious.

## Implementation Steps

One PR-sized phase per crate, in dependency order; each phase compiles and tests on its own.

1. **fontaine-sdk core**: `agent/reload.rs`, `child_runner.rs`, `memory_tool.rs`, `keybindings.rs`,
   `extensions.rs`, `agent/mcp.rs`, `bug_drafts.rs`, `mcp_auth.rs`, `config.rs`, `agent/setup.rs:207`.
2. **fontaine-sdk tools/agents**: `websearch.rs`, `webfetch.rs`, `guarded.rs`, `lsp/tool.rs`, `search.rs`,
   `notebook.rs`, `agents/spawn.rs`.
3. **fontaine-tui**: sites listed above.
4. **fontaine (bin)**: introduce the typed plugin error and convert `plugin.rs`; then
   `plugin_auto_update.rs`, telemetry, `attach_cmd.rs`, `claude_compat`.
5. **fontaine-evals**: replace `Result<_, String>` with a typed/boxed error, render with `chain` at the
   entry points; fix `runner.rs:529, 900`.
6. Final grep over `rust/` for `format!(".*{e}` / `e.to_string()` / `map_err(|e| e.to_string())` outside the
   guardian, `InputSource`, tests and the excluded leaf cases; resolve or record each remaining hit.

## Files to Modify

All files named under Current State; plus `CHANGELOG.md`.

## Trade-offs

- **One PR vs. per crate**: the issue allows per-crate PRs. This chain ships one branch with a commit per
  crate phase so each commit is independently green.
- **Typed error per module vs. `Box<dyn Error>`**: AGENTS.md wants typed enums only where a caller
  dispatches; plain boxed errors suffice for display-only paths.

## Decisions

## Documentation

None; no user-facing behavior beyond fuller error text. Add a `CHANGELOG.md` line.

## Testing Strategy

- Unit tests per converted module with a two-level error (outer wrapper, inner cause) asserting the
  rendered message contains the inner cause text. Priority regression: `plugin.rs` read/write registry
  failure includes the `ConfigError` source (the case the issue names).
- Existing tests that assert exact old messages are updated to the chained text.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and the Windows
  clippy check from AGENTS.md since TUI/bin code is touched.

## Open Questions

- Whether any eval `Result<_, String>` signatures are public to external scripts (assumed not).
