# Subagent Handback Tool Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1130

## Overview

A subagent reports today by whatever its last assistant text happened to be, so a child that
stops talking for any other reason — a status line like `WAITING: stage`, a dropped tool call — is
indistinguishable from one that finished its task. Add a subagent-only `subagent_handback` tool
(Claude Code's `SubagentHandback`): the child calls it once with its full report, the call ends
its run, and that message — not the closing assistant text — is the run's report delivered to the
parent through the existing report notification. Final text stays a valid end and report for any
child that does not call it, so prompts and skills that never learned the tool keep working.

## Current State

- **The report is the last answer text.** `run_child` (`rust/fontaine-sdk/src/core/child_runner.rs:1160`)
  drives one run through `drive`; a run that ends on a text answer yields `TurnOutcome::Answer(text)`
  (`core/turn.rs:1147`), and `child_report` (`core/child_runner.rs:1510`) turns it into
  `ChildReport { status: Done, text }`. `Spawner::watch_report` (`agents/spawn.rs:432`) awaits
  `handle.report()`, offers the run to `continue_agent` (`spawn.rs:522` — mail, `subagent_stop`,
  `teammate_idle`, board reminders) and then `finish_run` (`spawn.rs:476`) queues a
  `NotificationKind::Report` whose body is `report_text(report)` (`spawn.rs:943`). An idle parent
  is woken for the report; a running one reads it in its next tool result.
- **`ChildReport`** (`agents/runner.rs:80`) carries only `status`, `text` ("what the child said
  last") and `reason`. `last_text` inside `run_child` (updated on every `SessionEvent::Assistant`)
  is the only record of the child's closing words and is only used as the partial text of a killed,
  stopped or failed run.
- **Tools.** Every built-in has one row in `TOOLS` (`tools/descriptor.rs:113`) carrying its risk
  class, `path_free`, `destructive`, specifier kind and its Claude Code names; rule names must be
  `[a-z0-9_-]`, and a Claude Code name maps to the Fontaine name for agent-file `tools` /
  `disallowedTools` entries through `find_claude` (`core/extensions.rs:142`). `COORDINATION`
  (`descriptor.rs:70`) names `send_message` and `board_update`, which `evaluate` allows at the
  `coordination` tier after the floor (`core/permissions/evaluate.rs`, `eval_coordination`).
  Extension tools are built in `extension_tools` (`core/agent/build.rs:342`) and enter the registry
  in `core/tools.rs`. The root's tool server is created in `setup::agent_tree`
  (`core/agent/setup.rs:469`); a child's tools are the root's, pruned to the child's names by
  `fork_tools` (`core/child_runner.rs:362`).
- **Toolsets.** `AgentType::toolset(parent)` (`agents/registry.rs:260`) cuts the parent's tool
  list to a type's `tools` / `disallowedTools`, strips `ROOT_ONLY`, and adds `job_output` /
  `job_cancel` for a type that can start agents. `AgentTool::call` computes the toolset at
  `spawn.rs:1058` and the child's mode a few lines later (`spawn.rs:1064`, from the type's ceiling
  capped by the parent's posture). A resumed session re-derives tools in
  `tree/lifecycle.rs:537` and `:936`. The read-only spawn fast path asks
  `adjudication::spawn_changes_state` (`core/adjudication.rs:80`), which recomputes the same
  toolset.
- **Tool-use accounting.** `CurrentCall::on_dispatch` (`core/agent/build.rs:68`) calls
  `SessionState::set_current_call` (`core/gate.rs:1239`) for every model tool call; that both
  records the call id hooks and the audit log read and increments the per-agent `tool_calls`
  count, read back through `tool_calls_of` (`gate.rs:1247`) by the `stop` / `subagent_stop` streak
  bound (`core/user_hooks/gates.rs:505`, `:784`). There is no other per-tool-use counter:
  `subagent_event` (`agents/spawn.rs:135`) reports no count.
- **Hooks.** `pre_tool_use` / `post_tool_use` matchers are the rule grammar over Fontaine's tool
  names, and the payload carries `tool_name`, `tool_input` (the call's normalized arguments) and
  `tool_use_id` (`core/user_hooks/adapters.rs:17-41`) — a new tool gets this for free by taking
  the ordinary guarded path. `subagent_stop` fires from `continue_agent` with `last` =
  `report.text` (`spawn.rs:538`), sent as `last_assistant_message` (`core/user_hooks/gates.rs:526`).

## What Claude Code does

`claude -p` could not be run for a live observation: the installed CLI (2.1.353) refuses with a
subscription billing error. The answers below come from three primary sources instead, and the
points they leave open are marked:

1. **Recorded transcript.** `rust/fontaine/tests/fixtures/claude_sdk/subagent.stdout.jsonl`
   (Claude Code 2.1.325, a background `helper` subagent in auto mode).
2. **The installed CLI's embedded strings** (`~/.local/share/claude/versions/2.1.353`).
3. **The published docs** (`code.claude.com/docs/en/tools-reference`, `/sub-agents`).

- **Name, schema, result.** The tool is `SubagentHandback` with `{"message": string}` and no
  recipient ("There is no recipient parameter: the report can only go to your caller."). Success
  returns `{"success":true,"message":"Report delivered to your caller."}`. Description: "Hand in
  your final report to your caller. The call ends your run, so make it your last."
- **The call ends the run.** The fixture shows the handback tool result followed at once by
  `task_updated` completed, with no further model call. The description says so too.
- **The report is the message.** The parent's `task_notification` carries
  `"handback":"send"` and `"handback_report":{"text":"…"}`; its `summary` says the report was
  delivered as a message from the agent "its SubagentHandback call", not repeated.
- **One report per result.** A second call after a report is refused ("This agent called
  SubagentHandback again after that report and was refused (one report per result)"), and a run
  resumed after a handback does not deliver its closing text as another report.
- **Grant condition (docs).** "Provided only in auto mode, to most subagents other than forks."
  Granted automatically where those conditions hold, "even if you leave it out of `tools` or list
  it in `disallowedTools`". It does not appear in the main conversation's tool list.
- **Hooks.** Per the issue: `SubagentStop`'s `last_assistant_message` is the child's closing text
  when a handback happened; `PreToolUse`/`PostToolUse` matching the tool see `tool_input.message`.
  Not checked live.
- **Accounting.** The docs say calls are excluded from `total_tool_uses`, `totalToolUseCount` and
  the `subagent_completed` event. The fixture's `usage.tool_uses` was 2 after one `Bash` plus one
  `SubagentHandback`, so that counter did include it; which counter the docs mean is unresolved.
- **Stop without a call.** The docs and the issue keep the final message as the report for a
  subagent without the tool. The binary also contains a contract-mode notice ("The subagent ended
  without delivering a report through SubagentHandback, so no report was delivered"), which
  suggests some configurations drop plain text; not observable live.

## Design

### The tool

`core/handback.rs`: `SubagentHandbackTool { state: Arc<SessionState> }`.

- `NAME = "subagent_handback"`; descriptor row `claude = &["SubagentHandback"]`, so an agent
  file's `tools` / `disallowedTools` may write either name. Hook matchers and deny/ask rules use
  Fontaine's name, as for every tool (`docs/hooks.md` `tool_name`).
- `Args { message: String }`, `#[serde(deny_unknown_fields)]`, `{"type":"object", "properties":
  {"message": {"type":"string"}}, "required": ["message"], "additionalProperties": false}`.
- Description, adapted from Claude Code's: deliver your final report to the agent that started
  you (your caller); use it once, for that hand-off only, with `message` holding the full report;
  the call ends your run, so do everything else first and put everything your caller needs in that
  one report; it is not a messaging channel — `send_message` is, and does not end the run.
- `call`:
  - `let caller = agent_id::caller(context)?;` a root caller is refused ("`subagent_handback` is
    for a subagent reporting to the agent that started it; write your report as plain text
    instead").
  - A handback already recorded for `caller` in this run is refused ("your report was already
    handed back this run").
  - `message` longer than `MESSAGE_CAP_CHARS` (50 000, as `send_message`) or blank is
    `invalid_args`.
  - `state.set_handback(&caller, message)`; returns
    `ToolOutput::json({"success": true, "message": "Report delivered to your caller."})`.

### Child-only registration

The root must neither hold nor advertise the tool, and Claude Code's main conversation does not
list it either. Children's tools are cut from the root's `ToolServerHandle` by name, so the tool
gets a handle of its own:

- `setup::agent_tree` creates a second `ToolServerHandle` beside the root's (`child_tools`), and
  `AgentRuntime` / `setup::subagent_support` / `ChildContext` carry it to the child runner.
- `build_agent` registers the `subagent_handback` tool into `child_tools` instead of
  `p.tool_server`, outside the `root_tools` filter: that filter (`--tools`) `continue`s over
  every tool it does not name except `tool_search`, so a registration inside the loop would drop
  the tool from both servers while the grant still listed it. It still passes through
  `tools::registry`, so the choke-point and risk-class tests cover it.
- `fork_tools(root, child_only, names)` keeps the root's tools named in `names` and adds each
  `child_only` tool named in `names`.
- `--tools` (`rust/fontaine/src/lib.rs` `tool_list`) refuses `subagent_handback` with a usage
  error saying it is a subagent's tool.

### Grant

Granted where Claude Code grants it: on the auto rung and to every type except a fork.

- `handback_granted(agent_type, mode)` = `mode == Ladder::Auto && !agent_type.inherits_context`.
  `Ladder::Auto` is the `auto` rung, which AFK also runs children at (`core/gate.rs:131`), so AFK
  grants it as `auto` does.
- The grant is fixed at spawn: a child's tool list is a spawn-time snapshot on `NodeInfo.tools`,
  rewritten only for rebuilt nodes by `refresh_rebuilt_toolsets`
  (`agents/tree/lifecycle.rs:936`), so a child spawned in `auto` keeps the tool after the session
  drops to `manual`. The grant is re-derived only on rebuild or resume.
- `AgentType::toolset` skips `subagent_handback` in its inherited loop the way it skips
  `ROOT_ONLY`, so a parent's copy never leaks to a child whose grant is false and a type's `tools`
  or `disallowedTools` can neither add nor remove it. A new `child_toolset(agent_type, parent,
  handback: bool)` calls `toolset` and appends the tool when granted; the existing `toolset`
  signature and its tests stay as they are.
- Callers compute the mode first: `AgentTool::call` (`agents/spawn.rs:1058-1064`, move the
  `mode` computation above the toolset), and the two `toolset` sites in `tree/lifecycle.rs`
  (`:537`, `:936`), where the mode is `Posture::child(agent_type.mode.ceiling(),
  self.parent_posture(parent)).mode`. A revived session's child is re-derived the same way at
  rebuild.
- `adjudication::spawn_changes_state` keeps calling `toolset` and lists `subagent_handback`
  among the tools that do not make a spawn state-changing (see below), so the read-only spawn
  fast path still takes a read-only child in `auto`.

### The call ends the run and becomes the report

- `SessionState` (`core/gate.rs`) keeps the pending handback per agent beside `current_calls` and
  `tool_calls`: `set_handback(agent, text)`, `handback_of(agent)`, `take_handback(agent)`. A run
  clears its slot when it starts (`ChildRun::start_run` / `launch`), so a resumed run starts
  clean.
- `run_child`'s `on_event` closure returns `Flow::Stop` on
  `SessionEvent::ToolResult { tool: "subagent_handback", success: true }`. `drive` then ends on
  `TurnOutcome::Stopped` before another model call. A refused or denied handback (`success:
  false`) leaves the run going, so the child can retry or end with plain text.
- `run_child` takes the slot at the end and hands it to `child_report`: when the run was not
  killed, a handback was recorded and the outcome is not `Failed`, the report is `ChildReport {
  status: Done, text: handback, closing: (!partial.is_empty()).then_some(partial), reason: None }`.
  Without a handback, `child_report` is unchanged (`Answer` → `Done`, `Stopped` → `BudgetExhausted`,
  and so on).
- `ChildReport` (`agents/runner.rs:80`) gains `pub closing: Option<String>`: the child's last
  assistant text when it differs from the delivered report. `watch_report` passes
  `report.closing.as_deref().unwrap_or(&report.text)` to `continue_agent`, which sends it as
  `subagent_stop`'s `last_assistant_message`. `finish_run` and `report_text` keep reading
  `report.text`, so the parent's notification is today's path unchanged.
- The run ends at the call: `join_wait` is reached only after an answer, so a child that hands
  back while its own subagents run does not wait for them. Those children keep running and their
  reports wake the idle child under the existing rules.
- One handback per run; a resumed run is a new run and may hand back again. Final assistant text
  remains a valid end and report in every case — a child that never calls the tool behaves
  exactly as today, and one whose call is refused still ends with text.

### Hooks

- `pre_tool_use` / `post_tool_use` with the matcher `subagent_handback` see the report as
  `tool_input.message`, with `tool_name: "subagent_handback"` and the call's `tool_use_id`; a
  pre-tool hook can deny or rewrite it like any call, and a post-tool hook sees the result.
- `subagent_stop`'s `last_assistant_message` is the closing assistant text
  (`ChildReport::closing`) when a handback ended the run, not the report text.
- No new hook event and no new payload field.

### Permission tier and risk

- Descriptor row: `subagent_handback`, `RiskClass::Arbitrary`, `path_free: true`,
  `Destructive::Always`, `Specifier::None`, `claude: &["SubagentHandback"]`, `ToolKind::Other`.
- Added to `COORDINATION` (`tools/descriptor.rs:70`), widening the array to three, so
  `eval_coordination` allows it at the `coordination` tier in every mode after the floor:
  deny/ask rules and hooks still apply, and
  the guardian and any prompt are skipped. It reaches only the caller in the same tree, exactly
  as `send_message` does, and can do nothing a child could not already do with `send_message`; the
  report is screened by the result pipeline when the parent reads the notification
  (`notification_prompt` / `screened_notes`, `core/child_runner.rs:144`).
- `spawn_changes_state`'s read-only predicate is unchanged (`is_coordination` now covers it), so a
  read-only child in `auto` still takes the read-only spawn fast path.

### Tool-use accounting

`CurrentCall::on_dispatch` still records the call id (hooks' `tool_use_id`, the audit record) but
does not increment the agent's tool-call count for `subagent_handback`: `set_current_call` takes a
`counts: bool` (or a sibling that sets the id without counting), and `build.rs` passes
`event.tool_name() != Some("subagent_handback")`. Fontaine has no other per-tool-use counter and
the subagent completion telemetry carries none, so this is the whole of the exclusion.

## Trade-offs

- **Name.** The issue says "with Claude Code's name". Every Fontaine built-in is a lower-snake
  rule name with the Claude Code name as its alias (`send_message` / `SendMessage`), rules and
  hooks match the Fontaine name, and the descriptor test enforces the character set. So the tool
  is `subagent_handback` with `SubagentHandback` as its alias; an agent file may write either.
- **Guardian or coordination tier.** Letting the guardian judge the handback call would mirror
  Claude Code's auto-mode classifier reviewing the report before delivery, but it would fail
  closed on a report (Claude Code delivers the report even when its review cannot run), spend a
  guardian call per subagent, and deny what `send_message` may send unchallenged. The
  coordination tier with the notification's own screening is the same trust boundary as
  `send_message`.
- **Always-on versus the auto rung.** Granting it in every mode would put a prompt-free
  report-ending tool into `manual`, where the user is meant to see the child's work and where
  Claude Code withholds it. The auto rung (including AFK) is Claude Code's condition and the
  intended mode for this stall.
- **Separate child-only tool server versus hiding the tool from the root.** Keeping the tool in
  the root's server and filtering it from what the root is told would leave it callable by the
  root and present in `root_tools`. A second handle is a few lines of plumbing and leaves the root
  with no way to see or call it.
- **Ending at once versus joining own subagents.** Waiting, as an answer does, would make a
  handback behave unlike "The call ends your run" and keep the parent waiting on a child that has
  already reported. Ending at once leaves nested reports to wake the idle child, which is the
  existing mechanism.

## Decisions

- Settled: tool name `subagent_handback`, Claude Code alias `SubagentHandback`; hooks and rules
  match the Fontaine name, agent files accept either.
- Settled: runs at the `coordination` tier (never guardian-judged, never prompts); the report is
  screened by the result pipeline on the parent's side.
- Settled: granted only on the auto rung (and AFK) and never to a fork, overriding a type's
  `tools` and `disallowedTools`.
- Settled: the call ends the run at once without joining the child's own subagents; one handback
  per run, reset by a resume.
- Settled: final assistant text remains a valid report everywhere; the handback is additional.
- Settled: the handback call does not count toward `tool_calls_of`.
- AFK: a handback run is not persisted — the child's log keeps only its settled runs, so a child
  resumed after handing back starts from the run before the handback (rig saves a conversation
  only when a run finishes, a stopped run's stream is dropped before that, and `RecoveryHook`
  appends only on `SettledOutcome::Error`); persisting a stopped run would be new persistence
  machinery outside this issue, and a test pins the resumed child's context.
- Implementation: `watch_report` lives in `agents/spawn.rs`, not `agents/runner.rs`, so the closing-text fallback is wired there.
- Implementation: `child_toolset` is a method on `AgentType` (`&self, parent: &[String], handback: bool`), with `handback_granted(agent_type, mode)` as a free function; the existing `toolset` signature and tests stay as they are.

## Implementation Steps

1. **Descriptor and accounting scaffolding.**
   - `tools/descriptor.rs`: add the `subagent_handback` row, add it to `COORDINATION` (widening
     the array to three), refresh the `rows_are_pinned` snapshot (`cargo insta review`).
   - `core/gate.rs`: `set_handback` / `handback_of` / `take_handback`, `set_current_call` with a
     counting flag; `core/agent/build.rs` `CurrentCall` passes whether the tool counts.
2. **The tool and its registration.**
   - New `core/handback.rs` with `SubagentHandbackTool` (description, parameters, `call`), unit
     tests beside it.
   - `core/agent/build.rs` `extension_tools`: push it; register it into `child_tools` before the
     `root_tools` filter, not in the filtered loop. `core/agent/setup.rs` `agent_tree` /
     `TreeParts` / `subagent_support` and
     `core/agent.rs`: create and thread `child_tools`; `core/child_runner.rs` `ChildContext` and
     `fork_tools` union it.
   - `rust/fontaine/src/lib.rs` `tool_list`: refuse `subagent_handback` in `--tools`.
3. **Grant.**
   - `agents/registry.rs`: skip `subagent_handback` in `toolset`'s inherited loop; add
     `handback_granted` and `child_toolset`.
   - `agents/spawn.rs` `AgentTool::call`: compute the mode before the toolset and use
     `child_toolset`; `agents/tree/lifecycle.rs` `:537` and `:936` likewise; `core/adjudication.rs`
     comment/predicate check.
4. **Run end, report and hooks.**
   - `core/child_runner.rs` `run_child`: clear the slot at start, stop on the handback result
     event, pass the taken handback to `child_report`; `agents/runner.rs` `ChildReport::closing`
     and every constructor; `agents/spawn.rs` `watch_report` / `continue_agent` use the closing
     text. It also corrects `ChildReport::text`'s doc comment (`agents/runner.rs:82`), which
     documents `text` as "What the child said last", and the `set_current_call` test call sites
     (`tests/lifecycle_hooks.rs`, `tests/afk.rs`, `tests/user_hooks.rs`, `tests/extensions.rs`,
     `tests/core_common/pipeline.rs`) if the parameter form is chosen.
   - No persistence change: the stopped run is not appended to the child's log, and the report is
     taken from the handback alone (see `## Decisions`).
5. **Tests, docs, parity row and the master-plan Decisions line** (below).

## Files to Modify

- `rust/fontaine-sdk/src/tools/descriptor.rs` (+ snapshot
  `tools/snapshots/fontaine_sdk__tools__descriptor__tests__rows_are_pinned.snap`)
- `rust/fontaine-sdk/src/core/handback.rs` (new)
- `rust/fontaine-sdk/src/core/gate.rs`
- `rust/fontaine-sdk/src/core/child_runner.rs`
- `rust/fontaine-sdk/src/core/agent/build.rs`
- `rust/fontaine-sdk/src/core/agent/setup.rs`
- `rust/fontaine-sdk/src/core/agent.rs`
- `rust/fontaine-sdk/src/core/adjudication.rs`
- `rust/fontaine-sdk/src/agents/runner.rs`
- `rust/fontaine-sdk/src/agents/registry.rs`
- `rust/fontaine-sdk/src/agents/spawn.rs`
- `rust/fontaine-sdk/src/agents/tree/lifecycle.rs`
- `rust/fontaine-sdk/src/agents/tree/tests.rs`
- `rust/fontaine-sdk/src/core/extensions.rs`
- `rust/fontaine/src/lib.rs`
- Tests: `rust/fontaine-sdk/tests/core_choke_point.rs`, `rust/fontaine-sdk/tests/seam.rs`,
  `rust/fontaine-sdk/tests/agent_resume.rs`, `rust/fontaine-sdk/tests/agent_pipeline.rs`,
  `rust/fontaine-sdk/tests/permissions_auto.rs`,
  `rust/fontaine-sdk/tests/activity.rs`, `rust/fontaine-sdk/tests/lifecycle_hooks.rs`,
  `rust/fontaine-sdk/tests/user_hooks.rs`, `rust/fontaine-sdk/tests/afk.rs`,
  `rust/fontaine-sdk/tests/extensions.rs`, `rust/fontaine-sdk/tests/core_common/pipeline.rs`,
  `rust/fontaine/tests/headless_bare.rs`, `rust/fontaine/tests/lifecycle_hooks_headless.rs`

## Documentation

- `docs/extensions.md`: the Claude Code name table gains a `SubagentHandback` →
  `subagent_handback` row.
- `docs/agents.md`: a "Reporting a result" subsection under the `agent` tool — the tool, its
  grant (auto rung only, not forks, overrides `tools`/`disallowedTools`), that the call ends the
  run, one per run, and that final text still reports as before; note it is added at spawn and not
  part of a type's tool row; the `send_message` sentence gains the distinction.
- `docs/hooks.md`: the tool-events note that a `subagent_handback` call carries the report as
  `tool_input.message`, and the `subagent_stop` row/paragraph that `last_assistant_message` is the
  closing text when a handback happened.
- `docs/headless.md` (`:56`): the `--tools` row's usage-error sentence gains the subagent-only
  tool.
- `docs/evals.md` (`:331`): the `coordination` sentence naming `send_message` and `board_update`
  gains `subagent_handback`.
- `CHANGELOG.md`: under `## [Unreleased]` → `### Changed / #### Core`, a `**Breaking:**` line for
  the new public `ChildReport::closing` field.
- `docs/tools.md`: the `subagent_handback` row; the coordination-tier sentence; the read-only
  spawn fast-path sentence (`:96`); the `mcp__<server>__<tool>` paragraph naming subagent tools;
  `--tools` prose (a subagent-only tool).
- `docs/permissions.md`: the mode table rows (`:19`, `:20`), the fast-path sentence (`:83`), step 7
  (`:176`) and the no-specifier table (`:344`).
- `docs/architecture.md` step 6c (`:164`) and `docs/guardian.md` (`:11`, `:263`): the coordination
  tool list.
- `AGENTS.md`: the coordination clause in the security-invariant bullet gains
  `subagent_handback`.
- `research/research-claude-code-parity.md`: an Agents & parallelism row for the subagent handback
  tool, with its CC doc links, `done` / `shipped` and notes on the coordination tier and the
  auto-rung grant.
- `tasks/fontaine_harness_plan.md` `## Decisions`: companion dated lines recording, at the end of
  `### Agents`, the name deviation (`subagent_handback` with `SubagentHandback` as its Claude Code
  alias), the grant (auto rung only, not forks, overriding a type's `tools`/`disallowedTools`),
  that a handback report is screened where the parent reads it rather than reviewed by the
  guardian before delivery, that the call does not count toward `tool_calls_of`, and that a
  handback run is not persisted so a resumed child's context ends at its previous settled run;
  and at the end of `### Permissions`, the `coordination` tier for `subagent_handback` with its row
  (`Arbitrary` / `Destructive::Always` / `Specifier::None`) and no new tier or fast path.

## Testing Strategy

Unit tests (in the crates, beside the code):

- `handback.rs`: root caller refused; blank and over-long messages are invalid args; a first call
  records the message and returns the Claude Code result shape; a second call in the same run is
  refused; the recorded message is readable and cleared by `take_handback`.
- `registry.rs`: `handback_granted` true only for `Ladder::Auto` and non-fork types;
  `child_toolset` appends it though the type's `tools` omits it and even though
  `disallowedTools` lists it, never appends for `fork`, never appends off the auto rung, and
  `toolset` never inherits a parent's `subagent_handback`.
- `gate.rs`: `set_current_call` with counting off leaves `tool_calls_of` unchanged and still
  records the current call id.
- `child_runner.rs`: `child_report` maps a recorded handback plus `Stopped` to
  `Done { text: message, closing: Some(last_text) }`; a kill still wins; `Stopped` without a
  handback stays `BudgetExhausted`.
- `descriptor.rs`: the pinned snapshot and the path policy test cover the new row.
- `rust/fontaine-sdk/tests/permissions_auto.rs`: add `subagent_handback` to `coordination_calls()`
  (widening it to `; 3`), so the three coordination-tier matrix tests cover it.
- `agents/runner.rs`: `watch_report` falls back to `report.text` when `ChildReport::closing` is
  `None` (a child that ended a handback run without speaking).

Integration tests (seam / scripted-model or `fontaine -p` with scripted endpoints):

- `rust/fontaine-sdk/tests/agent_resume.rs` (scripted model): a child in a `Ladder::Auto` session
  calls `subagent_handback` after a text line; the parent is notified with the handback message as
  the report and **not** the closing text; the child's run ends at the call (the scripted model
  receives no further request); a child spawned in a `manual` session never has the tool and
  reports by its final text; a child resumed after handing back sees only its previous settled
  run — the resumed run's model request carries that conversation and the new prompt, with none
  of the handback run's messages.
- `rust/fontaine-sdk/tests/agent_pipeline.rs`: the `agent` tool call's child toolset in `auto`
  includes `subagent_handback` and the root's does not; the audit log records the call at the
  `coordination` tier (`rust/fontaine/tests/headless_smoke.rs`
  `the_registered_tools_are_advertised_to_the_model` pins the root's advertised set).
- Hook payload test in `rust/fontaine-sdk/tests/user_hooks.rs` or `lifecycle_hooks.rs`: the
  `subagent_stop` hook body carries `last_assistant_message` equal to the closing text; a
  `pre_tool_use` hook matching `subagent_handback` sees `tool_input.message`; a block denies the
  call and the child ends with its plain text report.
- `rust/fontaine/tests/headless_bare.rs`: `--tools subagent_handback` is a usage error
  (`bad_flag_values_are_usage_errors`).
- `core_choke_point.rs`: add `subagent_handback` to the registry's extension tools and the
  `extras` list; `the_registered_set_is_the_phase_two_table_plus_exactly_the_extension_tools` and
  `every_registered_tool_has_a_descriptor_row_and_its_class` pass.
- `docs.rs`'s `the_tools_page_names_every_registered_built_in_tool` passes with the new
  `docs/tools.md` row; `core/extensions.rs`'s `an_unknown_tool_error_names_every_claude_code_alias`
  picks the new alias up through `claude_names()`, and a hardcoded `SubagentHandback` →
  `subagent_handback` mapping assertion covers the alias.

No manual verification is needed: every behavior above is reachable from constructed inputs or
the existing scripted-endpoint headless harness.
