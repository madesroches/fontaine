# Split tools/mcp/elicitation.rs Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/847

## Overview

`rust/fontaine-sdk/src/tools/mcp/elicitation.rs` is 3,457 lines: about 1,720 of production code
and 1,735 of tests. One `impl<T: Transport<RoleClient>> ElicitationTap<T>` block (:892-1653) does
three jobs: the form and URL dialogs, the driver for calls a server answers with
`input_required` or a task, and the message router. Split the file into a module directory with
one file per job. This is a pure refactor: behaviour, public paths and test bodies stay the same.

## Current State

Line numbers below are for `elicitation.rs` today.

- Module doc (:1-14), imports (:16-38), `TARGET` (:40).
- Public dialog types: `ElicitForm`, `ElicitUrl`, `ElicitRequest`, `openable_url`, `ElicitReply`,
  `Elicitor`, `CancelAll` (:42-108).
- Schema description and validation (:110-605). This code is pure and uses only rmcp types:
  `TextFormat`, `Choice`, `FieldKind`, `Field`, `choices`, `titled`, `text_format`, `describe`,
  `unknown_kind`, `FieldKind::value_of_text`, `impl ElicitForm { fields, validate }`, `check`,
  `format_ok`, `email_ok`, `digits`, `date_ok`, `date_time_ok`.
- Call tracking: `InFlight`, `CallTracker`, `CallGuard` (:608-676).
- Dialog bookkeeping: `Pending`, `Answer` (:678-689).
- Driver state: `Event`, `MAX_REQUESTS`, `DEFAULT_POLL`/`MIN_POLL`/`MAX_POLL`, `poll_interval`,
  `UNSUPPORTED_INPUT`, `PollKind`, `TaskState`, `Phase`, `Driven`, `has_unsupported_input`,
  `task_error`, `is_eligible`, `set_inputs` (:691-811).
- `ElicitationTap` struct and `new` (:813-881), plus `action_name` (:883).
- `impl ElicitationTap` (:892-1653):
  - dialogs: `respond`, `answer_with`, `deliver`, `gate`, `start`, `start_url`, `end_calls`
    (:897-1056)
  - call ending: `drop_call`, `fail`, `finish`, `finish_error` (:1058-1109)
  - driver: `task_cancel_message` … `task_input` (:1111-1516). This covers the task methods
    and also the `input_required` retry rounds (`dispatch`, `record_answer`, `retry`,
    `on_event`, `input_required`, `start_dialogs`), because both share `Driven`, `Phase` and
    `record_answer`.
  - router: `route`, `outgoing`, `take` (:1518-1653)
- `impl Transport<RoleClient> for ElicitationTap` (:1655-1719).
- Tests (:1721-3457):
  - shared fixtures (:1723-1956): `Script`, `Scripted`, `DropCount`, `name_schema`,
    `elicit_request`, `ping`, `cancelled`, `Rig`, `rig`, `drain`, `settle`, `response`
  - tap and dialog tests (:1958-2318), with `url_request`
  - `input_required` tests (:2320-2752) with their helpers (`tap_with`, `call_tool`,
    `get_prompt`, `read_resource`, `cancel_call`, `form_input`, `url_input`, `needs_input`,
    `done`, `tool_done`, `retries`, `answer_of`, `SHORT`)
  - task tests (:2754-3287) with their helpers (`created`, `task_status`, `task_requests`,
    `rpc_error`, `ack`, `start_task`, `input_status`). The task tests also use the
    `input_required` helpers.
  - form validation tests (:3289-end) with `form` and `answer`
- Callers: `tools/mcp.rs:18` re-exports `CallGuard, CancelAll, Choice, ElicitForm, ElicitReply,
  ElicitRequest, ElicitUrl, Elicitor, Field, FieldKind, TextFormat, openable_url`.
  `servers.rs:39` uses `CallGuard, CallTracker, CancelAll, ElicitationTap, Elicitor`;
  `register.rs:14` uses `CallTracker`. `fontaine/src/acp/approver.rs`, `fontaine-tui` and the SDK
  integration tests use `elicitation::{ElicitForm, ElicitReply, ElicitationSchema}`.

## Design

`elicitation.rs` becomes `elicitation/mod.rs`, as the issue proposes. It gets two new child
modules and one test-only support module:

| File | Contents |
|---|---|
| `elicitation/mod.rs` | module doc, `TARGET`, the public dialog types, `CallTracker`/`InFlight`/`CallGuard`, `Pending`, `Answer`, `ElicitationTap` and `new`, `action_name`, the dialog methods (`respond` … `end_calls`), the call-ending methods (`drop_call`, `fail`, `finish`, `finish_error`), the router (`route`, `outgoing`, `take`), `impl Transport`, and the tap and dialog tests |
| `elicitation/form.rs` | schema description and validation (:110-605) and the form validation tests |
| `elicitation/tasks.rs` | driver state (:691-811) and an `impl<T: Transport<RoleClient>> ElicitationTap<T>` block holding the driver methods (:1111-1516), plus the `input_required` and task tests and their helpers |
| `elicitation/test_support.rs` (`#[cfg(test)]`) | the shared fixtures (:1723-1956) |

`form.rs` is a child of `elicitation`, so its inherent `impl ElicitForm { fields, validate }`
still resolves `ElicitForm` with `use super::ElicitForm`.

Re-exports keep every existing path: `mod.rs` gets `pub use form::{Choice, Field, FieldKind,
TextFormat};`, so `elicitation::FieldKind` and `tools::mcp::FieldKind` both still resolve. The
`pub use rmcp::model::ElicitationSchema;` line stays in `mod.rs`.

Visibility rules:

- A child module can see its parent's private items. `tasks.rs` therefore reaches the tap's
  private fields and the private methods in `mod.rs` (`start`, `start_url`, `answer_with`,
  `drop_call`, `fail`, `finish`, `finish_error`) with no change.
- The reverse direction is not automatic. Whatever `mod.rs` uses from `tasks.rs` gets
  `pub(super)`:
  - types: `Driven`, `Phase`, `TaskState`, `PollKind`, `Event`
  - every `Driven` field (`route` builds a full `Driven` literal and `outgoing` reads
    `driven.retry`), and `TaskState::poll` (read by `drop_call`)
  - functions: `is_eligible`
  - methods: `input_required`, `task_created`, `task_answered`, `on_event`, `cancel_task`,
    `task_cancel_message`, `record_answer` (called from `respond`)
- In the same way, the router `use`s `tasks::{...}`.
- Nothing becomes `pub` that was not `pub` before.

Test modules:

- `mod.rs` tests: `use super::*; use super::test_support::*;`. `tasks.rs` tests: `use super::*;`
  plus `use crate::tools::mcp::elicitation::{test_support::*, ...};` for the `mod.rs` items they
  use (e.g. `CallTracker`, `CancelAll`, `ElicitForm`). `form.rs` tests: `use super::*;` only.
- `test_support` items get `pub(super)`, and so does every `Script`/`Scripted`/`Rig` field the
  tests read.
- Only `use` lines and these visibility markers may change in test code. Test bodies move
  verbatim.

Code is cut and pasted verbatim. Logic, names and comments do not change, apart from the
`pub(super)` markers and the imports each file needs.

## Implementation Steps

1. Baseline: from `rust/`, run `cargo test -p fontaine-sdk elicitation` and record the number of
   tests that pass.
2. `git mv rust/fontaine-sdk/src/tools/mcp/elicitation.rs
   rust/fontaine-sdk/src/tools/mcp/elicitation/mod.rs`. Do this as its own step so that git
   tracks the history across the rename.
3. Move the schema and validation code (:110-605) and its tests (`form`, `answer` and the five
   `validation_*`/`fields_*`/`typed_text_*` tests) into `form.rs`. Add the `pub use` and fix the
   imports. Build.
4. Move the shared fixtures into `test_support.rs`, behind
   `#[cfg(test)] mod test_support;` in `mod.rs`. Build the tests.
5. Move the driver state and methods into `tasks.rs`, with their `input_required` and task tests
   and the helpers of both (the `input_required` helpers move with the tests). Add the `pub(super)` markers. Build.
6. Prune the imports in `mod.rs` that the move left unused.
7. Run the checks in Testing Strategy. Confirm that the passing count matches step 1 and that
   `git diff -M --color-moved=dimmed-zebra` shows only moved blocks, `use` lines and visibility
   markers.

## Files to Modify

- `rust/fontaine-sdk/src/tools/mcp/elicitation.rs` → `elicitation/mod.rs` (renamed; shrinks)
- `rust/fontaine-sdk/src/tools/mcp/elicitation/{form,tasks,test_support}.rs` (new)
- `CHANGELOG.md`

## Trade-offs

- **Where the `input_required` retry rounds go.** One option is `tasks.rs`, which the issue's
  :1111-1477 range already covers. The other is a fourth `retry.rs`. Retries and tasks share
  `Driven`, `Phase`, `record_answer`, `start_dialogs` and `dispatch`, so splitting them would
  mean a lot of cross-module `pub(super)` for little gain. They go in `tasks.rs`, the file for
  the driver of calls that continue after their first answer.
- **`mod.rs` or a `elicitation.rs` root.** The issue names `mod.rs`. The repo has both
  conventions (`tools/lsp/mod.rs`, `core/permissions.rs`), and no clippy lint picks one, so
  this follows the issue.
- **Where the tests go.** The issue asks for tests to move with the code they test. The shared
  fixtures need one home that the `mod.rs` and `tasks.rs` test modules can import, so they go in a `#[cfg(test)]`
  support module. The repo already has precedent for this (`mod test_support;`).

## Decisions

## Documentation

Add a `### Changed` line under `[Unreleased]` in `CHANGELOG.md`. No `docs/` page describes the
internal layout of the module.

## Testing Strategy

This is a pure refactor, so the existing suite covers it. It must pass with the test bodies
unchanged and the same number of elicitation tests (step 1). Run from `rust/`:

- `cargo test`, which includes the tap's unit tests, `fontaine-sdk/tests/elicitation_hooks.rs`,
  `tests/afk.rs`, the TUI elicitation tests and the architecture tests that police `tools`
  imports
- `cargo clippy --all-targets -- -D warnings`
- `cargo fmt --check`
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`
- `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`

There are no new tests, because there is no new behaviour.
