# Split core/permissions.rs by Pipeline Stage Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/198

## Overview

`rust/fontaine-sdk/src/core/permissions.rs` is 3,719 lines (tests from :3547): public approver and
hook types, one ~2,250-line `impl PermissionPipeline`, and helpers. Split it into submodules
along the pipeline's stages. Pure refactor: no behaviour change, public paths unchanged, the
existing tests pass unmodified.

## Current State

Line numbers are of `permissions.rs` today.

- Approver types: `ApprovalRequest`, `Offers`, `Answer`, `HumanChannel`, `Approver`,
  `GuardianUnavailable`, `UnavailableChoice`, `PauseChoice`, `DenyAll`, `AfkApprover` (:56-342).
- Hook types and runners: `HookPermission`, `HookDecision`, `HookError`, `PreToolUseEvent/Hook`,
  `PermissionDeniedEvent/Hook`, `ElicitationEvent/Hook`, `run_elicitation_hooks`,
  `fail_closed_denial`, `GIT_BASH_FAIL_CLOSED` (:345-688), plus `Adjudicated`/`pause_ended`
  (:363-388), which are guardian-side and not hook types.
- Pipeline types: `PipelineParams`, `PermissionPipeline`, `HookOutcome`, `CallCtx`, `Again`,
  `Pass`, `Redo`, `Screened`, `Dropped`, `Prompt`, `Verdict`, `NoHuman`, `Refusal` (:691-925).
- Free helpers: `ruled_hit`, `read_tools`, `ruled_read_calls`, `secret_read_calls`,
  `explanation_of` (:926-1015); `TargetState`, `HooksDir`, `root_holds_home`, `ShellTargets`
  with its `TargetCheck` impl (:1017-1157).
- `impl PermissionPipeline` (:1158-3449): construction and view helpers, `run_hooks`,
  `evaluate` (~420 lines, :1356), unjudged-edit tiers, `target_state`, record/emit helpers,
  `adjudicate`/`adjudicate_pass`, `guardian_branch`, `adjudication_pass`, the screen/composition
  steps (:2742-2893), `settle` (:2893), `ask_human` (:3109, ~250 lines), `publish_preview`, `emit`.
- Tail: `record_decision`, `summarize`, `impl ToolGate` (:3451-3545); tests (:3547-).
- Outside users reach it as `crate::core::permissions::X` and through the `permissions` module in
  `fontaine-sdk/src/lib.rs:26-34`; `core.rs:53` declares `pub mod permissions;`.

Private items are visible to child modules of `permissions`, so submodules can hold further
`impl PermissionPipeline` blocks and touch private fields without widening any visibility.

## Design

`permissions.rs` stays as the module root (no `mod.rs`) and keeps the pipeline struct, its
params, the small shared pipeline types and `impl ToolGate`. Each submodule re-exports its public
items with `pub use` from the root, so every existing path is unchanged.

| New file | Contents |
|---|---|
| `permissions/approver.rs` | the approver types listed above, `AfkApprover` |
| `permissions/hooks.rs` | hook types/traits, `run_elicitation_hooks`, `fail_closed_denial`, `GIT_BASH_FAIL_CLOSED`, and the pipeline's `run_hooks` / `denied_hooks` / `hooks_name_*` methods |
| `permissions/targets.rs` | `TargetState`, `HooksDir`, `root_holds_home`, `ShellTargets`, `target_state`, `unjudged_edit`, `unjudged_shell_edit`, `normalize_external` |
| `permissions/floor.rs` | `evaluate` split into one private method per step (hook outcome, floor, read-only fast path, preclassifier, rules, mode default) plus `ruled_hit`/`ruled_read_calls`/`secret_read_calls`/`read_tools` |
| `permissions/screen.rs` | `Screened`, `Dropped`, `note_composition`, `screen_allow`, `screen_stop`, `screen_deny`, `adjudication_pass`, `guardian_branch`, `Adjudicated`, `pause_ended` |
| `permissions/prompt.rs` | `Prompt`, `Verdict`, `NoHuman`, `Refusal`, denial text helpers, `would_prompt`, `settle`, `ask_about_guardian_verdict`, `ask_human`, `deny_answer`, `approved`, `prompt_or_ask`, `human_or_deny`, `publish_preview` |
| `permissions/record.rs` | `record`, `with_guardian`, `note`, `action`, `denial`, `denial_by`, `allow`, `deny`, `emit`, `record_decision`, `converted_of`, `answered_by` |

The root keeps `PermissionPipeline::new`, `state`, `posture_of`, `workspace_view`,
`restricted_read`, `adjudicate`, `adjudicate_pass`, `apply_updates`, `CallCtx`/`Again`/`Pass`/
`Redo`/`HookOutcome`, `summarize` and the `ToolGate` impl. The exact assignment of a helper is
settled by which module uses it most; a helper used by several stays in the root as
`pub(super)`/private.

Visibility: items moved out only need `pub(super)` where the root or a sibling calls them;
nothing becomes `pub` that was not already (SDK surface stays as in `lib.rs`). `record_decision`
stays `pub(crate)` and is re-exported from the root so `permissions::record_decision` resolves.

Splitting `evaluate` into per-step methods must preserve evaluation order and short-circuit
semantics exactly; each extracted step returns an `Option<Outcome>` (or `ControlFlow`) that the
orchestrating `evaluate` tries in the original order. No step is merged, reordered or dropped, and
no regex or argument matching is introduced (security invariants).

## Implementation Steps

1. Baseline: from `rust/`, record `cargo test -p fontaine-sdk` and clippy green on the branch.
2. Move approver types → `approver.rs`; re-export; build.
3. Move hook types/runners → `hooks.rs`; re-export; build.
4. Move `ShellTargets`/`HooksDir` and the unjudged-edit methods → `targets.rs`.
5. Move the screen/composition methods → `screen.rs`.
6. Move the prompt/settle/ask_human methods → `prompt.rs`.
7. Move record/emit helpers → `record.rs`.
8. Split `evaluate` into per-step methods in `floor.rs`; likewise `ask_human` and `settle` if
   that is needed to keep every function under the file's lint limits (check for a
   `clippy::too_many_lines` threshold in the crate before deciding).
9. Run the full core CI set; confirm the tests in `permissions.rs` were not edited (only their
   `use` lines may change if a moved item needs a new import path).
10. Update any doc/plan references to the file layout (see Documentation).

Each step is a separate compile-clean commit-able unit: cut code verbatim, then fix imports.
Do not touch logic, names or comments while moving.

## Files to Modify

- `rust/fontaine-sdk/src/core/permissions.rs` (shrinks)
- `rust/fontaine-sdk/src/core/permissions/{approver,hooks,targets,floor,screen,prompt,record}.rs` (new)
- `rust/fontaine-sdk/src/lib.rs` only if a re-export path needs adjusting (expected: no)
- `tasks/design/*.md` / `AGENTS.md` / `docs/` where they cite `permissions.rs` internals (grep)

## Trade-offs

- **Split by stage vs. by type**: the issue asks for stage seams; impl blocks across child
  modules reach private fields without visibility changes, so stage files cost nothing in API.
- **Convert `evaluate` into step methods vs. only moving it whole**: moving it whole leaves a
  420-line function in `floor.rs`; per-step methods are what the issue's "one function per step"
  asks, at the cost of a riskier edit, mitigated by the unchanged permission tests.
- **Tests stay in `permissions.rs`**: they use `super::*`; moving them risks the "unchanged"
  requirement for no gain.

## Decisions

- 2026-12-04: Hook runner methods on the pipeline move with the hook types to `hooks.rs`, since
  hooks are the stage they implement.

## Documentation

Grep `docs/`, `tasks/design/` and `AGENTS.md` for `permissions.rs`; update any that describe the
file's internals. Completed plans under `tasks/completed/` are history and are left alone. Add a
`CHANGELOG.md` line only if the project logs internal refactors (check the existing entries).

## Testing Strategy

Pure refactor, covered by the existing suite, which must pass with no test edits:
`cargo test` (the permission pipeline tests, `fontaine-sdk/tests/afk.rs`, the choke-point test),
`cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`, the rustdoc `-D warnings` run,
the architecture tests that police `guardian`/`tools`/`agents` imports, and the fixture guardian
evals from AGENTS.md. A diff review confirms the moved code is verbatim (e.g. compare
`git diff --color-moved=dimmed-zebra`). No new tests: nothing new is behaviour.

## Open Questions

- Should `evaluate` be decomposed in this PR or only moved? Default: decompose, per the issue.
