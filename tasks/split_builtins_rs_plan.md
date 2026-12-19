# Split tools/builtins.rs Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1006

## Overview

`rust/fontaine-sdk/src/tools/builtins.rs` is 1,716 lines and mixes the file-tool wrappers, the
whole `shell` and `powershell` implementation, the two MCP resource tools and the registry
`build`. Move the command tools to a new `tools/shell_tool.rs` and the MCP resource tools to a
new `tools/mcp/resources.rs`, leaving `builtins.rs` as the registry and the file-tool wrappers.
This is a pure refactor: behaviour, public paths and test bodies stay the same.

## Current State

Line numbers below are for `builtins.rs` today.

- Module doc and imports (:1-45).
- File-tool wrappers: `Ls`, `WriteTool`, `EditTool`, `GlobArgs`, `Glob`, `Grep` (:47-300).
- Command tools (:302-987):
  - `DEFAULT_TIMEOUT`, `quiet_for` (:302-312)
  - `ShellCall` and its `shell_args` (:314-331)
  - `Tracking` and `start_in` (:333-349)
  - `GitFastPathRunner` (:351-362; its doc comment is actually `ShellTool`'s, see Design)
  - `ShellTool`, its `Debug`, and `impl ShellTool` (`prepared`, `bounded`, `run`,
    `try_git_fast_path`, `launch`, `launch_tracked`) (:364-481)
  - free helpers `launch_in`, `run_job`, `Rendered`, `render_foreground`, `with_background`
    (:483-689)
  - `impl Tool for ShellTool` (:691-799)
  - `PowerShellTool`, `impl PowerShellTool`, `impl Tool for PowerShellTool` (:800-986)
- `ShellSettings` and its impls (:988-1020).
- `Confine` and the file-tool constructors `read_for` … `search_for` (:1022-1085).
- Command-tool constructors `shell_for`, `powershell_for` (:1087-1143).
- `BuiltinEnv`, `Registered` (:1145-1193).
- MCP resource tools: `ListMcpResources`, `ListMcpResourcesArgs`, `ReadMcpResource`,
  `ReadMcpResourceArgs`, and `decoded_base64_size` (:1195-1398).
- Registry: `risk_of`, `register`, `build`, `BuildError` (:1399-1641).
- Tests (:1643-1716), all four covering the command tools: `only_the_default_timeout_has_a_quiet_limit`,
  `a_quiet_move_to_the_background_says_it_is_not_an_error`,
  `the_powershell_description_says_what_the_output_cut_keeps`,
  `the_model_cannot_pass_an_argument_the_tool_does_not_define`.

Callers of the items that move:

- `tools/jobs/tools.rs:21` — `use crate::tools::builtins::ShellTool;` (`monitor` wraps one).
- `core/tools.rs:6` — `builtins::{self, BuiltinEnv, Registered, Seen, ShellSettings}`.
- `core/user_shell.rs:5` — `builtins::{ShellSettings, powershell_for, shell_for}`.
- SDK integration tests: `tests/jobs.rs:420` and `tests/tools_choke_point.rs:277,305`
  (`builtins::shell_for`), `tests/powershell.rs:144`, `tests/tools_choke_point.rs:9` and
  `tests/tools_common/mod.rs:6` (`builtins::ShellSettings`, `powershell_for`).
- Nobody outside `builtins.rs` names `ListMcpResources`/`ReadMcpResource`; `build` registers them.

## Design

| File | Contents |
|---|---|
| `tools/builtins.rs` | module doc, file-tool wrappers, `Confine` and the file-tool constructors, `BuiltinEnv`, `Registered`, `risk_of`, `register`, `build`, `BuildError`, and `pub use` re-exports of the moved public items |
| `tools/shell_tool.rs` (new) | everything in :302-987, `ShellSettings` (:988-1020), `shell_for` and `powershell_for` (:1087-1143), and the four existing tests |
| `tools/mcp/resources.rs` (new) | `ListMcpResources`, `ListMcpResourcesArgs`, `ReadMcpResource`, `ReadMcpResourceArgs`, `decoded_base64_size` |

`ShellSettings`, `shell_for` and `powershell_for` move with the tools: they are the command tools'
configuration and constructors, and leaving them would keep `builtins.rs` importing `Launcher`,
`GitBash` and `PowerShellSettings` only for them.

Module registration: `tools.rs` gains `pub mod shell_tool;` (alphabetical, after `shell_edit`),
and `tools/mcp.rs` gains `pub mod resources;` (alphabetical, after `register`).

**Public paths stay.** `builtins.rs` re-exports every moved item that was `pub`:

```rust
pub use crate::tools::mcp::resources::{
    ListMcpResources, ListMcpResourcesArgs, ReadMcpResource, ReadMcpResourceArgs,
};
pub use crate::tools::shell_tool::{
    GitFastPathRunner, PowerShellTool, ShellCall, ShellSettings, ShellTool, Tracking,
    powershell_for, shell_for,
};
```

So every existing caller compiles unchanged, including the integration tests and `core`. The one
in-crate import that would otherwise go through the registry, `jobs/tools.rs:21`, switches to
`crate::tools::shell_tool::ShellTool`, since a jobs module has no reason to depend on the
registry.

Visibility: `build` constructs `Tracking` and calls `tracking.start_in()`, which is private today.
`start_in` becomes `pub(crate)`. Every other item `build` uses from the moved code is already
`pub` (struct fields included). `launch` is already `pub(crate)` and stays so. Nothing becomes
`pub` that was not `pub` before.

Code moves verbatim: logic, names and comments do not change, apart from `use` lines, the one
visibility marker, and module docs for the two new files. One comment fix is allowed because the
move would otherwise make it wrong: the doc comment above `GitFastPathRunner` (":351-353", "rig's
`shell`, with the command kept off the Windows command line…") describes `ShellTool`, not the
type alias. It moves to sit above `pub struct ShellTool`, and `GitFastPathRunner` gets a
one-line doc ("The gix-based runner for supported read-only git commands", the wording
`BuiltinEnv` already uses).

The `builtins.rs` module doc says file tools "and `shell` are rig's own"; it is reworded to
describe what stays: "The built-in tool registry and the file-tool wrappers, each tool wrapped in
the gate. File tools are rig's own, configured rather than forked: one confined instance per
workspace root." `shell_tool.rs` gets a module doc stating it holds `shell` and `powershell`:
rig's `Shell` run as jobs, with a tracked working directory and the read-only git fast path.
`mcp/resources.rs` gets one saying it holds the `list_mcp_resources` and `read_mcp_resource`
built-ins.

Tests: the four unit tests move verbatim to a `#[cfg(test)] mod tests` in `shell_tool.rs`
(`use super::*; use crate::tools::jobs::Chunk;`). No tests cover the MCP resource tools in
`builtins.rs` (they are exercised by `tests/mcp_resources.rs`), so `builtins.rs` ends up with no
test module.

## Implementation Steps

1. Baseline: from `rust/`, run `cargo nextest run -p fontaine-sdk` and record the pass count.
2. Create `tools/shell_tool.rs` with the command-tool code, `ShellSettings`, `shell_for`,
   `powershell_for` and the four tests; add `pub mod shell_tool;` to `tools.rs`; make
   `Tracking::start_in` `pub(crate)`; apply the `GitFastPathRunner`/`ShellTool` doc fix.
3. Create `tools/mcp/resources.rs` with the MCP resource tools; add `pub mod resources;` to
   `tools/mcp.rs`.
4. In `builtins.rs`, delete the moved code, add the `pub use` re-exports, reword the module doc,
   and prune imports the move left unused. Delete the now-empty test module.
5. Switch `jobs/tools.rs:21` to `crate::tools::shell_tool::ShellTool`.
6. Update `CONTRIBUTING.md` ("Adding a tool"): a built-in is constructed and registered in
   `builtins.rs`, its module may live in its own file (as `shell_tool.rs` and
   `mcp/resources.rs` do).
7. Add the `CHANGELOG.md` line (Documentation).
8. Run the checks in Testing Strategy. Confirm the pass count matches step 1 and that
   `git diff -M --color-moved=dimmed-zebra` shows only moved blocks, `use` lines, the visibility
   marker and the doc comments named above.

## Files to Modify

- `rust/fontaine-sdk/src/tools/builtins.rs` (shrinks)
- `rust/fontaine-sdk/src/tools/shell_tool.rs` (new)
- `rust/fontaine-sdk/src/tools/mcp/resources.rs` (new)
- `rust/fontaine-sdk/src/tools.rs`, `rust/fontaine-sdk/src/tools/mcp.rs` (module lines)
- `rust/fontaine-sdk/src/tools/jobs/tools.rs` (one import)
- `CONTRIBUTING.md`, `CHANGELOG.md`

## Trade-offs

- **Re-export from `builtins` vs. update every caller.** Updating callers would leave one path per
  item, but `tools::builtins::*` has been treated as public surface (the changelog records a
  breaking change to it), and the issue promises no behaviour change. Re-exports keep every path;
  the canonical home is the new module.
- **`ShellSettings` and the constructors stay or move.** They are the command tools' config and
  constructors and pull in imports nothing else in `builtins.rs` needs, so they move. `Confine`
  and the file-tool constructors stay with the file-tool wrappers.
- **`shell_tool.rs` vs. a `shell/` directory with a separate `powershell` file.** `powershell.rs`
  already exists (argv encoding), and the two tools share `launch_in`, `run_job`,
  `render_foreground`, `with_background`, `quiet_for` and `DEFAULT_TIMEOUT`; splitting them would
  only add cross-module `pub(super)`. The issue names one `shell_tool.rs`.

## Decisions

## Documentation

- `CHANGELOG.md`: a `### Changed` line under `[Unreleased]`, saying `ShellTool`/`PowerShellTool`
  and their settings moved to `tools::shell_tool` and the MCP resource tools to
  `tools::mcp::resources`, with the `tools::builtins` paths kept as re-exports (#1006).
- `CONTRIBUTING.md`: the "Adding a tool" line (step 6).
- No `docs/` page describes the internal layout of the module.

## Testing Strategy

A pure refactor, so the existing suite covers it, with test bodies unchanged and the same
`fontaine-sdk` pass count (step 1). From `rust/`:

- `cargo nextest run` — includes the choke-point test (`tests/tools_choke_point.rs`), the shell,
  jobs, PowerShell and MCP resource integration tests, and the architecture tests that police
  `tools` imports
- `cargo test --doc`
- `cargo clippy --all-targets -- -D warnings`
- `cargo fmt --check`
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`
- `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
  (PowerShell code moves)

There are no new tests, because there is no new behaviour.
