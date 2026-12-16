# Worker Skill Tool Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/959

## Overview

Give the built-in `worker` subagent type the `skill` tool, and put the skill list in the system
prompt of any subagent whose toolset holds `skill`, so a worker handed a task a skill covers
("implement this plan", "open a PR") can load that skill's instructions itself instead of the
parent pasting them in. Claude Code's general-purpose subagent can invoke skills, so this closes a
parity gap. `explore` and `reviewer` stay without it.

## Current State

- `AgentTypes::builtin()` (`rust/fontaine-sdk/src/agents/registry.rs`, the `worker` entry) names
  `ls`, `read`, `glob`, `grep`, `lsp`, `edit`, `write`, `notebook_edit`, `memory`, `shell`,
  `send_message`, `agent`; `enable_teams` adds the board tools. No `skill`. `fork` has
  `tools: None` and so already inherits `skill` from its parent.
- `AgentType::toolset` cuts a type's list to the parent's tools, so a type naming `skill` gets it
  only when the parent holds it.
- The child preamble closure in `child_runner()` (`rust/fontaine-sdk/src/core/agent/setup.rs`,
  ~line 1102) assembles the prompt with `skill_index: None`. So even a `fork`, which does hold
  `skill`, is not told which skills exist; the tool description says the names are "in the skill
  list of the system prompt". The root builds its index with `skills::index(&p.skills.extensions())`
  (`core/agent/build.rs:231`).
- The preamble closure is called from `build_child_agent` (`core/child_runner.rs:801`), which also
  receives the child's `ToolServerHandle`; `child_section` (`core/agent/deferred.rs:113`) already
  shows the pattern of a prompt section keyed on the child's held tool names.
- `tools/skill.rs` `SkillTool::call` reads the calling `AgentId` from the tool context and passes
  it through `SkillSource::load` (`core/skills.rs` ~532) to `SkillRuntime::expand`, so per-agent behavior already exists:
  - `run_command` refuses a skill's `!` lines when the agent's own toolset has no `shell`
    (`core/skills.rs:~335`; test `a_subagent_without_a_shell_cannot_run_a_skills_commands` in
    `fontaine-sdk/tests/extensions.rs`), and otherwise runs them through the `shell` tool with
    the child's `AgentId`, so each goes through the permission pipeline as that child.
  - `lend_rules` grants a skill's `allowed-tools` to the invoking agent id only
    (`SessionState::grant_skill_rules`, `core/gate.rs:1497`), cleared at `end_turn`.
- Permission order (`core/permissions/evaluate.rs:179-195`): hook deny → deny rules →
  `eval_child_restriction` (the type's and every ancestor's specifier restrictions) → forced ask →
  protected path → … → allow rules (which include skill grants). So a lent rule can never get a
  child past its own or an ancestor's restrictions, the deny/ask rules, or the floor, and a tool
  outside the child's toolset is never registered on its tool server at all.
- `skill` is `RiskClass::ReadOnly`, `Destructive::Never` (`tools/descriptor.rs:265`).

## Design

1. **Toolset.** Add `"skill"` to the built-in `worker` list in `AgentTypes::builtin()`. The
   intersection with the parent's tools is unchanged, so a worker under a parent without `skill`
   (an `explore`, a `reviewer`, a `--tools` restricted root) does not get it.
2. **Skill list for children.** The child preamble gains the skill index when, and only when, the
   child's toolset holds `skill`:
   - Change the `Preamble` type (`core/child_runner.rs:314`) from `Fn(&AgentType) -> String` to
     `Fn(&AgentType, bool) -> String`, the flag being "the child holds `skill`". `build_child_agent`
     computes it from `tools.snapshot().names()` (as `child_section` does) and passes it.
   - `child_runner()` in `setup.rs` captures the session's `Arc<Live<Extensions>>` (the same one
     `SkillRuntime` reads, so `/reload-plugins` changes reach later children) and binds
     `let skill_index = holds_skill.then(|| skills::index(&extensions.get())).flatten();` and passes
     `skill_index: skill_index.as_deref()`, as `core/agent/build.rs` does. Thread the
     extensions in through `ChildDeps` (add a field; `AgentRuntime::new` already has `exts` from
     `ext_runtimes` before `ChildDeps::new`).
   - This also gives a `fork` the list, which it lacked while holding the tool.
3. `explore` and `reviewer` do not get `skill` (see Decisions).
4. **Subagent interaction with a skill's `allowed-tools` and `!` lines** needs no code change: the
   existing per-agent paths above already keep a worker inside its parent's effective mode and
   toolset. A subagent's lent `allowed-tools` last until the end of the user's turn (not its own
   run), as for any agent. The plan pins that with tests rather than new mechanism.

## Implementation Steps

1. `rust/fontaine-sdk/src/agents/registry.rs`: add `"skill"` to the `worker` list. Unit tests:
   - `the_worker_type_can_load_skills_when_its_parent_can`: `worker.toolset(&["read","skill"])`
     holds `skill`; `worker.toolset(&["read"])` does not.
   - Extend `a_worker_started_by_an_explore_cannot_edit_or_run_commands` (or a sibling test) so a
     worker from an `explore`'s toolset has no `skill`.
   - `explore` and `reviewer` toolsets from a parent holding `skill` do not contain it.
2. `rust/fontaine-sdk/src/core/child_runner.rs`: change `Preamble` to take the `holds_skill` flag;
   in `build_child_agent`, compute it from the child's tool server snapshot and pass it. Update any
   other `(context.preamble)(…)` call sites and test constructions of `ChildContext` (grep
   `preamble:`).
3. `rust/fontaine-sdk/src/core/agent/setup.rs`: add the extensions handle to `ChildDeps`, capture
   it in the preamble closure, and fill `skill_index` as in Design 2. Update `ChildDeps::new`'s
   caller in `core/agent.rs`.
4. Integration test in `rust/fontaine/tests/parallel_agents.rs` (headless `fontaine -p`, routed
   deterministic `Endpoint`): a user skill `probe` in the sandbox config dir
   (`skills/probe/SKILL.md`, description `MARK-SKILL-DESC`, body `MARK-SKILL-BODY`); root spawns a
   `worker` (pre-approved with `--allowed-tools agent`), the worker calls
   `skill {"name":"probe"}` then answers. Assert:
   - the worker's model request advertises `skill` and its system prompt contains
     `MARK-SKILL-DESC`;
   - the worker's next request carries a tool result containing `MARK-SKILL-BODY`.
   In the same run root also spawns an `explore` whose prompt starts with a distinct marker on its
   own route; assert only that the explore child's system prompt lacks `MARK-SKILL-DESC`.
   Select each child's request by its spawn-prompt marker while excluding the root's requests
   (`!contains("root task")`), as `a_child_cannot_spawn_past_the_toolset_its_type_allows` does;
   never by a marker anywhere in the body (the root's system prompt carries `MARK-SKILL-DESC` and
   its later requests carry both spawn prompts).
5. `rust/fontaine-sdk/tests/extensions.rs`: test that a lent grant cannot get a child past its
   restriction. Reserve a child, call `set_child_restrictions` on it with `shell(git status)` only,
   have the child load a user skill with `allowed-tools: Bash(cargo test)`, and assert a
   `cargo test` shell call as that child is denied by the restriction.
6. Docs (Documentation below), then CHANGELOG via the `pr` step.

## Files to Modify

- `rust/fontaine-sdk/src/agents/registry.rs`
- `rust/fontaine-sdk/src/core/child_runner.rs`
- `rust/fontaine-sdk/src/core/agent/setup.rs`
- `rust/fontaine-sdk/src/core/agent.rs`
- `rust/fontaine/tests/parallel_agents.rs`
- `rust/fontaine-sdk/tests/extensions.rs`
- `docs/agents.md`, `docs/extensions.md`
- `tasks/fontaine_harness_plan.md` (Decisions, `### Agents`)

## Trade-offs

- **Skill list in every child prompt vs. only when it holds `skill`.** Only when it holds it: a
  child that cannot load a skill gains nothing from the list, and the list costs tokens on every
  child turn.
- **Flag on the preamble closure vs. passing the full tool list.** A bool keeps the closure's
  contract narrow; nothing else in the preamble depends on the toolset today.
- **Giving `explore`/`reviewer` `skill` when the skill has no `!` lines or `allowed-tools`.**
  Rejected: it needs a per-skill filter on the index and on `expand`, new surface for little gain;
  a parent that wants a read-only skill run can spawn a `worker` or paste the text.

## Decisions

- 2026-12-16 AFK: `explore` and `reviewer` do not get `skill`; only `worker` (and `fork`, which
  inherits) does. Reason: conservative; a skill's body can prescribe edits and commands those
  types cannot make. Claude Code's Explore subagent's skill access was not observed.

## Documentation

- `docs/agents.md`: add `skill` to the `worker` row of the built-in types table; one sentence that
  a subagent holding `skill` gets the skill list in its prompt.
- `docs/extensions.md` (Skills): one sentence that a subagent holding `skill` can load skills; its
  `!` lines run only when it holds `shell`, and lent `allowed-tools` belong to that subagent until
  the end of the user's turn (not its own run) and never get it past its type's or an ancestor's restrictions.
- `tasks/fontaine_harness_plan.md`: a dated `(#959)` line at the end of `### Agents` recording
  the `explore`/`reviewer` choice and that children holding `skill` get the skill index (amends
  the 2026-10-27 fork line's "root-only skill index"); also amend the `### TUI` 2026-10-30 (#321)
  line's reason so it no longer claims no child-side skill path exists (the refusal stays: a typed
  skill is still not routed to a child).

## Testing Strategy

- Unit tests in `registry.rs` for the toolset intersection (step 1).
- Existing `fontaine-sdk/tests/extensions.rs` tests already cover a subagent without `shell`
  having its `!` lines refused.
- New `extensions.rs` test (step 5): a child's lent `allowed-tools` cannot pass its own restriction
  (`eval_child_restriction`).
- Headless integration tests in `parallel_agents.rs` (step 4) cover the wiring a unit test cannot:
  the child's advertised tools, its prompt carrying the index (and an `explore` child's lacking it),
  and the `skill` call round trip.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` from `rust/`.
