# Split child.rs and listing.rs Out of claude_subscription/cli.rs Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1007

## Overview

`rust/fontaine-sdk/src/core/providers/claude_subscription/cli.rs` (1,552 lines) holds the `Cli`
program checks and launch, the `initialize` answer parsing, the per-launch temp files and the
child-process guard. Move the temp files and the process guard to `child.rs` and the `initialize`
handling to `listing.rs`, each with the tests that cover it. Split out of #939. No behaviour
change.

## Current State

Line numbers are of `cli.rs` today.

- Imports (:7-31).
- `Cli` side, staying: `MIN_VERSION`, the env tables, `inherited_env_names`, `Timeouts`
  (:33-242), `WORKDIR_NAME`, `INSTRUCTION_ENTRIES`, `login_command`, `Cli`, `LaunchOptions`,
  `impl Cli` (:257-757), `PROBE_OUTPUT_CAP`, `ProbeOutput`, `Status` (:759-774), `protocol`
  (:776-778), `parse_version`, `reported_version` (:800-815), `base_settings`, `fixed_args`
  (:923-993), `limit_error` (:1252-1261).
- Listing side: `ModelRow` (:244-255), `initialize_id`, `initialize_request` (:780-790),
  `CliContext`, `Listing`, `cli_context`, `model_rows`, `capabilities` (:817-903), and the
  `CliChild::list_models` method (:1095-1163), which reads lines until the `initialize` answer
  and parses it.
- Child side: `ChildFiles` + `ChildFiles::empty` (:905-921), `Scratch` + `Drop` (:995-1031),
  `scratch_error` (:792-798), `STDERR_CAP`, `drain_stderr` (:1033-1049), the
  `LineReader`/`ReadFail` re-export (:1051), `CliChild` struct, `STOP_GRACE`, the rest of
  `impl CliChild` and its `Drop`, `kill_tree`, `detached_kill` (:1053-1250).
- `Cli` reaches into `CliChild`'s private fields twice: `launch_inner` builds the struct
  (:678-708, spawn, take pipes, start the stderr drain), and `probe` reads
  `child.stdout.inner` with a cap and waits on `child.child` (:710-756).
- Tests `#[cfg(test)] mod tests { use super::*; … }` (:1263-1552).

Callers inside `claude_subscription` (no caller outside it, and none outside the SDK):

- `mod.rs:37` `pub mod cli;`, `:45` `pub use cli::{CONFLICTING_ENV, Cli, MIN_VERSION, Timeouts,
  inherited_env_names, login_command};`, `:597` and `:639-640` `cli::ModelRow`.
- `transport.rs:23-26` `use super::cli::{ChildFiles, Cli, CliChild, ModelRow, ReadFail, Scratch,
  fixed_args, initialize_id, initialize_request, scratch_error};`.
- `reminder.rs:23` `use super::cli::{ChildFiles, Cli, Scratch, fixed_args};`.
- `context.rs:22` `use super::cli::CliContext;`, `:636` `super::cli::parse_version`.
- `protocol.rs:20` `use super::cli::limit_error;`, `:392` `super::cli::base_settings()`.
- `protocol/tests.rs:1414` `use crate::core::providers::claude_subscription::cli::CliContext;`.
- `context/tests.rs` uses `CliContext` through `use super::*`-style imports of `context.rs`.

## Design

### New modules

| File | Contents |
|---|---|
| `child.rs` | `ChildFiles` (+ `empty`), `Scratch` (+ `Drop`), `scratch_error`, `STDERR_CAP`, `drain_stderr`, `CliChild` (+ `Drop`), `STOP_GRACE`, `kill_tree`, `detached_kill`, every `CliChild` method but `list_models`; the scratch-removal test |
| `listing.rs` | `ModelRow`, `CliContext`, `Listing`, `initialize_id`, `initialize_request`, `cli_context`, `model_rows`, `capabilities`, and an `impl CliChild { list_models }` block; the listing tests |

Bodies move verbatim. Each file gets a one-line `//!` module doc; `cli.rs`'s module doc drops "and
the child process guard that kills its whole tree", which now describes `child.rs`.

`list_models` lives in `listing.rs` as a second `impl CliChild` block: it is the `initialize`
answer handling the issue names, and it calls the public `next_line` and the `pub(super)` free
functions `transport::next` and `transport::rejected`, none of which touch a private field.

`fixed_args` and `base_settings` stay in `cli.rs`: they describe the CLI invocation, not the
process, and the issue does not list them. `ChildFiles::empty` calls `super::cli::base_settings`.
`parse_version` stays in `cli.rs` (the version check owns it); `listing.rs` imports it.
`limit_error` stays, as the issue leaves it.

The `protocol(message)` helper is used only by `model_rows` and by
`CliChild::write_line`/`list_models`. It moves to `child.rs` as `pub(super) fn protocol`, imported
by `listing.rs` (one definition, no copy).

### Closing `CliChild`'s fields to `Cli`

`CliChild`'s fields stay private to `child.rs`. The two places `Cli` touches them become two
`child.rs` functions, each the moved code verbatim:

- `CliChild::new(child: Child, scratch: Scratch) -> CliChild` — the part of `launch_inner` after
  `command.spawn()` (take pid and pipes, start the stderr drain, build the struct). `launch_inner`
  keeps `refuse_instruction_files`, the command, `Stdio` setup and `spawn().map_err(start_error)`,
  then calls `CliChild::new(child, scratch)`.
- `pub(super) async fn CliChild::read_to_end(&mut self, cap: u64) -> (Vec<u8>, std::io::Result<ExitStatus>)` — the
  `run` future of `probe` (read stdout up to `cap`, ignoring a read error, then wait on the
  child). `probe` keeps the `timeout`, the `stop` calls and `ProbeOutput`, and passes
  `PROBE_OUTPUT_CAP`, which stays in `cli.rs`.

Both are `pub(super)`.

### Visibility

- `mod child;` (private): every item is already `pub(crate)` or private and its users are siblings.
- `pub mod listing;`: `ModelRow`, `CliContext`, `Listing`, `cli_context` and `model_rows` are
  `pub` in today's `pub mod cli`, so they keep a public path. `initialize_id`/`initialize_request`
  stay `pub(crate)`.
- Item visibility is otherwise unchanged. The `LineReader`/`ReadFail` re-export is dropped:
  `child.rs` imports `LineReader` and `ReadFail` from `crate::core::line_reader` privately, and
  `listing.rs` (which matches on `ReadFail` in `list_models`) and `transport.rs` import `ReadFail`
  from there directly.

### Caller updates

- `cli.rs`: `use super::child::{ChildFiles, CliChild, Scratch, scratch_error};`,
  `use super::listing::{ModelRow, initialize_id, initialize_request};`.
- `mod.rs`: add `mod child;` and `pub mod listing;` in alphabetical position; `cli::ModelRow` →
  `listing::ModelRow` (:597, :639-640).
- `transport.rs`: `use super::child::{ChildFiles, CliChild, Scratch, scratch_error};`,
  `use super::cli::{Cli, fixed_args};`, `use super::listing::{ModelRow, initialize_id,
  initialize_request};`, `use crate::core::line_reader::ReadFail;`.
- `reminder.rs`: `use super::child::{ChildFiles, Scratch};`, `use super::cli::{Cli, fixed_args};`.
- `context.rs:22`: `use super::listing::CliContext;` (`:636` keeps `super::cli::parse_version`).
- `protocol/tests.rs:1414`: `…::claude_subscription::listing::CliContext`.

### Tests

Each test moves verbatim, with only its `use` lines adjusted:

- `listing.rs` `mod tests`: `credit_markers_fail_closed`,
  `capability_flags_are_read_and_wrong_types_read_as_absent`,
  `a_listing_without_models_is_a_protocol_error`, `the_email_is_in_no_listing_error_text`,
  `listing_with` and its three `#[tokio::test]`s, and
  `the_context_is_read_and_missing_or_malformed_fields_give_none`. Besides `use super::*;` they
  need nothing beyond what `use super::*` brings in (`json`, `Capabilities`, `ClaudeError`,
  `ErrorKind`, `Duration`), except that `listing_with` is `#[cfg(unix)]`, so `Cli`, `Timeouts`,
  `Scratch`, `Warn`, `claude_error`, `PathBuf`, `Arc` are imported under `#[cfg(unix)]`.
- `child.rs` `mod tests`: `a_scratch_that_cannot_be_removed_warns_with_the_error_chain`; the test
  is `#[cfg(unix)]`, so `child.rs` declares `#[cfg(all(test, unix))] mod tests` (as `tools/jobs.rs`
  does).
- `cli.rs` keeps the version, environment and timeout tests and `cli_over`.

The test modules stay inline (each well under the size the earlier splits moved to `tests.rs`).

## Implementation Steps

1. Baseline from `rust/`: `cargo nextest run -p fontaine-sdk -E 'test(claude_subscription)'`
   and `cargo nextest run -p fontaine-sdk --test claude_subscription` are green.
2. Create `child.rs` with the child side, `CliChild::new` and `CliChild::read_to_end`; switch
   `launch_inner` and `probe` to them; move `protocol` there as `pub(super)`; add `mod child;`.
3. Create `listing.rs` with the listing side and `impl CliChild { list_models }`; add
   `pub mod listing;`.
4. Move each test with its code.
5. Update the callers listed above, including the new `cli.rs` imports from `child` and
   `listing`; drop imports left unused in `cli.rs`. These stay: `Deserialize` (for `Status`),
   `Value`/`json` (`base_settings`), `claude_error`, `Arc`, `Stdio`. These go: `AsyncWriteExt`,
   `ChildStdin`, `ChildStdout`, `Mutex`, `lock_recovering`, `procgroup`, `owner_only`, `Event`,
   `Reader`, `next`, `rejected`, `Capabilities`, `Failure`, `Child` (tokio::process),
   `AsyncReadExt`.
6. `cargo check --all-targets` from `rust/`, then the checks in Testing Strategy; add the
   `CHANGELOG.md` line.

## Files to Modify

- `rust/fontaine-sdk/src/core/providers/claude_subscription/cli.rs` (shrinks)
- `rust/fontaine-sdk/src/core/providers/claude_subscription/{child,listing}.rs` (new)
- `rust/fontaine-sdk/src/core/providers/claude_subscription/mod.rs`
- `rust/fontaine-sdk/src/core/providers/claude_subscription/{transport,reminder,context}.rs`
- `rust/fontaine-sdk/src/core/providers/claude_subscription/protocol/tests.rs`
- `CHANGELOG.md`

## Trade-offs

- Two narrow `CliChild` functions rather than `pub(super)` fields: keeps the guard's invariants
  (scratch outlives the process, drain aborted on drop) inside the module that owns them.

## Decisions

- 2026-12-19: no `pub use` re-exports from `cli` (matches the #1005 split; `core::providers::` paths are not the stable crate-root surface).

## Documentation

No `docs/` page names `cli.rs` or these items. Add a `### Changed` line under `[Unreleased]` in
`CHANGELOG.md`, beside the earlier split entries: `claude_subscription/cli.rs` is split, the temp
files and process guard moving to a private `child` module and the `initialize` listing to
`claude_subscription::listing`; **breaking for SDK embedders** who imported `ModelRow`,
`CliContext`, `Listing`, `cli_context` or `model_rows` from `claude_subscription::cli` (#1007).

## Testing Strategy

Pure move, covered by the existing suite with no assertion edited: the moved unit tests (now in
`child.rs` and `listing.rs`), the `cli.rs` tests that stay, the `transport`, `reminder`,
`context` and `protocol` unit tests, and the `claude_subscription`, `provider_warn_claude_*`
integration tests in `fontaine-sdk` and `fontaine` that drive the CLI double through launch,
probe, listing and kill. Run the AGENTS.md core set from `rust/`: `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings`,
`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
(the Windows `kill_tree`/`detached_kill` move), `cargo nextest run`, `cargo test --doc`, and
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`.
`git diff --color-moved=dimmed-zebra` confirms the moved code is verbatim apart from `use` lines,
module docs and the two extracted `CliChild` functions.
