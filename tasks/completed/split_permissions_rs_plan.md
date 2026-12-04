# Split core/permissions.rs by Pipeline Stage Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/198

## Overview

`rust/fontaine-sdk/src/core/permissions.rs` is 3,719 lines (tests from :3547): public approver and
hook types, one ~2,250-line `impl PermissionPipeline`, and helpers. Split it into submodules
along the pipeline's stages. Pure refactor: no behaviour change, public paths unchanged, the
existing test bodies pass unchanged.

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
  `explanation_of` (:926-1015); `elicitation_matcher_covers` (:622), `converted_of` (:896),
  `answered_by` (:916); consts `TARGET` (:55), `AFK_RECOVERY`/`ATTENDED_RECOVERY` (:879-881);
  `TargetState`, `HooksDir`, `root_holds_home`, `ShellTargets`
  with its `TargetCheck` impl (:1017-1157).
- `impl PermissionPipeline` (:1158-~3410): construction and view helpers, `run_hooks`,
  `evaluate` (~420 lines, :1356), unjudged-edit tiers, `target_state`, record/emit helpers,
  `adjudicate`/`adjudicate_pass`, `guardian_branch`, `adjudication_pass`, the screen/composition
  steps (:2742-2893), `settle` (:2893), `ask_human` (:3109, ~250 lines), `publish_preview`, `emit`.
- Tail: `record_decision` (:3412-3447, outside the impl), `names_no_path`, `text_number`, `with_cwd`,
  `summarize`, `impl ToolGate`, `isolated` (:3451-3545); tests (:3547-).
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
| `permissions/hooks.rs` | hook types/traits, `run_elicitation_hooks`, `elicitation_matcher_covers`, `fail_closed_denial`, `GIT_BASH_FAIL_CLOSED`, and the pipeline's `run_hooks` / `denied_hooks` / `hooks_name_*` methods |
| `permissions/targets.rs` | `TargetState`, `HooksDir`, `root_holds_home`, `ShellTargets`, `target_state`, `unjudged_edit`, `unjudged_shell_edit` |
| `permissions/evaluate.rs` | `evaluate` split into step methods (see below), plus `ruled_hit`/`ruled_read_calls`/`secret_read_calls`/`read_tools`/`names_no_path`; each new file carries its own imports (including `use crate::core::floor;`) |
| `permissions/screen.rs` | `Screened`, `Dropped`, `note_composition`, `screen_allow`, `screen_stop`, `screen_deny`, `adjudication_pass`, `guardian_branch`, `Adjudicated`, `pause_ended`, `isolated` |
| `permissions/prompt.rs` | `Prompt`, `Verdict`, `NoHuman`, `Refusal`, denial text helpers (`denied_text`, `recovery`, `deny_asks`, `explanation_of`, `AFK_RECOVERY`, `ATTENDED_RECOVERY`), `no_human`, `denied`, `refuse`, `would_prompt`, `settle`, `ask_about_guardian_verdict`, `ask_human`, `deny_answer`, `approved`, `prompt_or_ask`, `human_or_deny`, `publish_preview` |
| `permissions/record.rs` | `record`, `with_guardian`, `note`, `action`, `denial`, `denial_by`, `allow`, `deny`, `emit`, `record_decision`, `converted_of`, `answered_by` |

The root keeps `PermissionPipeline::new`, `state`, `posture_of`, `workspace_view`,
`restricted_read`, `adjudicate`, `adjudicate_pass`, `normalize_external`, `apply_updates`, `TARGET` (`pub(super)`), `CallCtx`/`Again`/`Pass`/
`Redo`/`HookOutcome`, `summarize` (with `text_number`, `with_cwd`) and the `ToolGate` impl. The exact assignment of a helper is
settled by which module uses it most; a helper used by several stays in the root as
`pub(super)`/private.

Visibility: moved items, their fields and exposed methods (`Prompt`, `Refusal`, `Screened`,
`Dropped`, `NoHuman::clause`, `Screened::annotate`) get `pub(super)` where a sibling or the root
uses them, so no `private_interfaces` warning arises; nothing becomes `pub` that was not already
(SDK surface stays as in `lib.rs`). `record_decision`
stays `pub(crate)` and is re-exported from the root so `permissions::record_decision` resolves.

Splitting `evaluate` into step methods must preserve evaluation order and short-circuit
semantics exactly. The steps share state, so `evaluate` builds `scope` and `rules` first, then a
small private carried struct `Eval<'a>` holding references to them plus `ctx`, `allow_ctx` and the
mutable later-read state (`located`, `secret_note`, `edit_class`, `mode`), and passes it to each
step. `forced_ask` stays local to step 4; the `needs_approval` closure becomes a method on `Eval`.
Steps 1-17 return `Option<Verdict>` and step 18 returns `Verdict` (the code is synchronous with
plain early returns); a step may fall through after mutating carried state (`secret_note` is set by the
secret-path check and by the preclassifier branch, and read later by the `needs_approval` prompt).
The steps, in their current order:

1. pre_tool_use hook deny
2. deny rules
3. child-agent tool restriction deny
4. forced ask (ask rules, MCP requires-user-interaction, hook ask)
5. protected-path floor for file tools
6. memory-store protected path
7. `arg_error` deny
8. `locate` and secret-path note for read-only reads
9. read-only fast path
10. read-only `agent` spawn fast path
11. shell preclassifier (read-path deny/restricted/ask rules, secret operands; may set `secret_note`)
12. allow rules and skill grants
13. hook allow
14. out-of-scope containment deny
15. coordination tier
16. bug-draft tier
17. `agent` spawn tier
18. mode default

No step is merged, reordered or dropped, and no regex or argument matching is introduced
(security invariants).

## Implementation Steps

1. Baseline: from `rust/`, record `cargo test -p fontaine-sdk` and clippy green on the branch.
2. Move approver types → `approver.rs`; re-export; build.
3. Move hook types/runners → `hooks.rs`; re-export; build.
4. Move `ShellTargets`/`HooksDir` and the unjudged-edit methods → `targets.rs`.
5. Move the screen/composition methods → `screen.rs`.
6. Move the prompt/settle/ask_human methods → `prompt.rs`.
7. Move record/emit helpers → `record.rs`.
8. Split `evaluate` into the ordered step methods and carried struct above in `evaluate.rs`.
   `ask_human` and `settle` stay unsplit.
9. Run the full core CI set (including the Windows clippy check from Testing Strategy); confirm the test bodies in `permissions.rs` were not edited. The
   tests use `use super::*` and reach private items (`denied_text`, `deny_asks`, `NoHuman`,
   `root_holds_home`) and root imports (`Adjudication`, `ElicitUrl`, `ElicitReply`, `BoxFuture`,
   `Path`, `Arc`, `SessionState`, ...), so the root keeps private `use self::x::{...}` /
   `#[cfg(test)] use` lines for what they reach; only the test module's `use` lines may change.

Each step is a separate compile-clean commit-able unit: cut code verbatim, then fix imports.
Do not touch logic, names or comments while moving.

## Files to Modify

- `rust/fontaine-sdk/src/core/permissions.rs` (shrinks)
- `rust/fontaine-sdk/src/core/permissions/{approver,hooks,targets,evaluate,screen,prompt,record}.rs` (new)
- `CHANGELOG.md`

## Trade-offs

- **Split by stage vs. by type**: the issue asks for stage seams; impl blocks across child
  modules reach private fields without visibility changes, so stage files cost nothing in API.
- **Convert `evaluate` into step methods vs. only moving it whole**: moving it whole leaves a
  420-line function in `evaluate.rs`; per-step methods are what the issue's "one function per step"
  asks, at the cost of a riskier edit, mitigated by the unchanged permission tests.
- **Tests stay in `permissions.rs`**: they use `super::*`; moving them risks the "test bodies
  unchanged" requirement for no gain.

## Decisions

- AFK: 2026-12-04: Only `evaluate` is decomposed; `ask_human` and `settle` stay whole and no
  `too_many_lines` deny attribute is added (the crate threshold is 80, enforced only in `core/agent.rs`).

## Documentation

Add a `### Changed` line under `[Unreleased]` in `CHANGELOG.md`, as the `agent.rs` split did.

## Testing Strategy

Pure refactor, covered by the existing suite, which must pass with the test bodies unchanged:
`cargo test` (the permission pipeline tests, `fontaine-sdk/tests/afk.rs`, the choke-point test),
`cargo clippy --all-targets -- -D warnings`,
`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
(`target_state` has a `#[cfg(unix)]` block), `cargo fmt --check`, the rustdoc `-D warnings` run,
the architecture tests that police `guardian`/`tools`/`agents` imports, and the fixture guardian
evals from AGENTS.md. A diff review confirms the moved code is verbatim (e.g. compare
`git diff --color-moved=dimmed-zebra`). No new tests: nothing new is behaviour.
