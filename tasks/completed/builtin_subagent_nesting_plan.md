# Built-in Subagent Nesting Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/951

## Overview

Let the built-in `explore`, `reviewer` and `worker` subagent types start subagents of their own, up to the existing depth cap. Today only `fork` can
nest, because the other three name explicit toolsets that leave out `agent`. To keep spawning an
`explore` prompt-free in `manual`/`acceptEdits`, the read-only spawn fast path learns that the
spawn-and-wait tools (`agent`, `job_output`, `job_cancel`) change nothing on a toolset that is
otherwise read-only.

## Current State

- `AgentTypes::builtin` (`rust/fontaine-sdk/src/agents/registry.rs:351`) gives `explore`
  `EXPLORE_TOOLS` (`ls`, `read`, `glob`, `grep`, `lsp`, `send_message`), `reviewer` those plus
  `REVIEWER_SHELL` (`shell(...)` allowlist), and `worker` an explicit list with edit tools and
  `shell`. None names `agent`. `fork` has `tools: None` and inherits everything.
- `AgentType::toolset` (`registry.rs:254`) cuts a type's set to the parent's, and naming `agent`
  also grants `job_output` and `job_cancel` (`registry.rs:264`).
- The depth cap drops `agent` at spawn (`agents/spawn.rs:1128`) and on rebuild
  (`agents/tree/lifecycle.rs:538`, `:931`); `Limits::max_depth = 3` (`agents/tree.rs:58`).
- `adjudication::spawn_changes_state` (`rust/fontaine-sdk/src/core/adjudication.rs:80`) returns
  `false` (fast path) only when every child tool is a coordination tool or `ReadOnly` +
  `Destructive::Never`. `agent` is `Arbitrary`/`Destructive::Always`, `job_cancel` is `Arbitrary`
  (`tools/descriptor.rs:129`, `:246`), `job_output` is already `ReadOnly`/`Never`. It is consumed by
  `eval_read_only_spawn` (`core/permissions/evaluate.rs:409`).
- `reviewer` is not on the fast path today: its `shell` entry makes the spawn state-changing
  (`adjudication.rs` test `explore_cannot_change_state_and_worker_can` asserts `Some(true)`;
  `docs/agents.md:122` says so).
- Specifier-limited tools (the reviewer's `shell(...)` allowlist) are enforced per call by
  `ChildRestrictions` (`core/child_runner.rs:373`), and `SessionState::child_restriction`
  (`core/gate.rs:1586`) checks the restrictions of the calling agent **and every ancestor**. A
  descendant of a `reviewer` therefore stays on the reviewer's command allowlist even when its own
  type lists bare `shell`.
- Board ownership follows the `agent` tool: `create_board` (`agents/tools.rs:194`) puts a
  `board_update create` on the caller's own board when its toolset holds `agent`, else on its
  parent's.

## Design

### 1. Built-in toolsets name `agent`

Append `"agent"` to the `explore`, `reviewer` and `worker` lists in `AgentTypes::builtin`. Since
`reviewer` is built from `EXPLORE_TOOLS`, add `agent` to `EXPLORE_TOOLS` once (making it a
7-element array) and to the `worker` list. Everything else follows from existing code:

- `toolset` grants `job_output`/`job_cancel` alongside, cut to the parent's set.
- A parent without `agent` (for example a type of yours that omits it) never grants it.
- The depth trim withholds `agent` at the cap; `job_output`/`job_cancel` stay, as they already do
  for a `fork` at the cap.
- A user `[agents.types.explore]` (config) or agent file of the same name replaces the built-in as
  today; `enable_teams` only touches `TypeOrigin::Builtin` entries and is unaffected.

### 2. Spawn-and-wait tools on the read-only spawn fast path

In `tools/descriptor.rs`, next to `COORDINATION`, add:

```rust
/// The tools that start, wait for and stop subagents. On a toolset whose other tools are all
/// read-only they change nothing themselves: each child's tools are cut to its parent's and every
/// spawn is judged on its own child.
const SPAWN_CONTROL: [&str; 3] = ["agent", "job_output", "job_cancel"];
pub fn is_spawn_control(name: &str) -> bool
```

In `spawn_changes_state`, extend the `read_only` predicate with `|| descriptor::is_spawn_control(tool)`.
Because the predicate is applied to every tool with `all`, a spawn-control tool only passes when
all the others are read-only or coordination, which is the issue's condition. Unchanged: MCP
tools (no descriptor row) still count as state-changing; an unknown parent toolset
(`parent_tools: None`) still fails closed; the descriptor rows of `agent`/`job_cancel` keep their
risk class, so a direct `agent` or `job_cancel` call is adjudicated exactly as before.

Why this is contained:
- Spawning writes nothing by itself; each `agent` call is judged on the toolset of the child it
  creates, so the fast path covers the spawn of a read-only child only.
- A child's tools are a subset of its parent's, so nothing below an `explore` can hold a write,
  shell, network or MCP tool: a `worker` it starts gets only read-only and spawn tools,
  and that spawn is itself read-only.
- `job_cancel` from such an agent can stop only the subagents it started (it has no shell or
  monitor jobs), all of them read-only.
- Spawning costs tokens and concurrency, which the guardian does not bound: `max_parallel` and the
  depth cap bound concurrency and depth, and total spend is bounded only by the subagent budgets,
  which are unset by default.

Resulting fast-path status of the built-ins (parent = full tool set):

| Child | Before | After |
|---|---|---|
| `explore` | fast path | fast path (now with `agent`, `job_output`, `job_cancel`) |
| `reviewer` | not fast path (`shell`) | not fast path (`shell`), unchanged |
| `worker` | not fast path | not fast path |
| `fork` | not fast path | not fast path |
| any type spawned by an `explore` | n/a | fast path (cut to read-only + spawn tools) |

## Implementation Steps

1. `rust/fontaine-sdk/src/agents/registry.rs`: add `"agent"` to `EXPLORE_TOOLS` (size 7) and to the
   `worker` list in `AgentTypes::builtin`. Update the doc comment on `builtin` to say these types can
   start subagents below the nesting limit.
2. `rust/fontaine-sdk/src/tools/descriptor.rs`: add `SPAWN_CONTROL` and `is_spawn_control`.
3. `rust/fontaine-sdk/src/core/adjudication.rs`: extend the `read_only` predicate in
   `spawn_changes_state` and update its doc comment (spawn-and-wait tools count as non-changing
   alongside read-only and coordination tools); also remove the sentence (~:78-79) saying that
   leaving out the depth trim "only makes the answer more conservative", since the trim can no
   longer change the answer.
4. Update the tests listed under Testing Strategy.
5. Docs and records (see Documentation).

## Files to Modify

- `rust/fontaine-sdk/src/agents/registry.rs` (toolsets, tests)
- `rust/fontaine-sdk/src/tools/descriptor.rs` (`SPAWN_CONTROL`)
- `rust/fontaine-sdk/src/core/adjudication.rs` (`spawn_changes_state`, tests)
- `rust/fontaine-sdk/src/agents/tree.rs` (depth-cap rebuild test)
- `rust/fontaine-sdk/tests/agent_pipeline.rs` (fast-path tests, lineage restriction test)
- `rust/fontaine/tests/parallel_agents.rs` (`a_child_cannot_spawn_past_the_toolset_its_type_allows`)
- `CHANGELOG.md` (`[Unreleased]` entry)
- `docs/agents.md`, `docs/permissions.md` (step 3), `docs/tools.md` (spawn fast-path paragraph, ~:95),
  `docs/architecture.md` (~:156)
- `tasks/design/permissions.md` (fast-path rule, ~:44-48)
- `rust/fontaine-sdk/tests/seam.rs` (two worker tests)
- `AGENTS.md` (fast-path invariant sentence)
- `tasks/fontaine_harness_plan.md` (`### Agents` and `### Permissions` Decisions)

## Decisions

- 2026-12-15: `reviewer` stays off the read-only spawn fast path; the issue's "keep the fast path
  for `explore` and `reviewer`" rested on a wrong premise (its limited `shell` already made it
  state-changing). Only `explore` is asserted on the fast path.
- 2026-12-15: Observed with `claude -p` on Claude Code 2.1.346: the built-in general-purpose
  subagent has `Agent`; the built-in Explore subagent does not (its docs claim it excludes only
  Edit/Write/NotebookEdit). `worker` naming `agent` is parity with general-purpose.
- 2026-12-15 (user): Deviation from Claude Code: `explore` and `reviewer` name `agent` although Claude
  Code's Explore lacks `Agent`, so a read-only research or review task can fan out per module or
  per finding without returning to the main conversation; the read-only spawn fast path keeps it
  contained. Kept as the maintainer's choice (#951).
- 2026-12-15: declined reclassifying the `agent`/`job_cancel` descriptor rows; the change is scoped
  to `spawn_changes_state`.
- 2026-12-15: A `worker` below the depth cap now owns a board for `board_update create`, as any
  type naming `agent` does; accepted as the existing rule applied, no special case.

## Documentation

- `docs/agents.md`:
  - Built-in types table (line ~89): add `agent` to `explore` and `worker` (and thus `reviewer`,
    via "the `explore` tools"), with a sentence that the three start subagents of their own, with
    `job_output` and `job_cancel`, below the nesting limit, and their children's tools are cut to
    theirs (so an `explore`'s children can only read, and a `reviewer`'s commands stay on its
    allowlist for every descendant). Say explicitly that the type list tags each type by its
    declared tools, so a `worker` started by an `explore` cannot edit or run commands.
  - Spawn permissions paragraph (line ~221): an `explore` spawn keeps the read-only fast path; a
    child set that holds `agent`, `job_output` or `job_cancel` alongside only read-only tools still
    counts as read-only; "any type with `agent`" no longer forces the slow path by itself. Note that
    `max_parallel` and the depth cap bound concurrency and depth, and total spend is bounded only by
    the subagent budgets when they are set.
  - Limits section (line ~429): say which built-ins can nest (all four, `fork` included).
  - Task-board Permissions bullet (line ~377): the sentence on a type that "holds only read-only
    tools, `board_show` and the coordination tools" also lists `agent`, `job_output` and
    `job_cancel`.
  - Boards (line ~324): replace "The built-in `worker` and `explore` cannot start agents, so they
    own none" with the new rule (a `worker` below the nesting limit owns a board; at the limit it
    creates on its parent's).
- `docs/permissions.md` step 3 (~:83-86): drop `agent` from the list of what disqualifies a type
  (`worker`, `fork` and any type whose set holds `shell`, a write tool, ...), and say that `agent`,
  `job_output` and `job_cancel` on an otherwise read-only set still qualify.
- `docs/tools.md` (~:95-96): the child that still qualifies is one holding `send_message`,
  `board_update`, `agent`, `job_output` or `job_cancel` alongside only read-only tools.
- `tasks/design/permissions.md` (~:44-48): the fast-path rule reads "ReadOnly + Destructive::Never
  tools (plus the coordination tools, and `agent`, `job_output` and `job_cancel`)".
- `AGENTS.md` security invariants: the read-only spawn sentence becomes "holds only read-only,
  non-destructive tools (plus the coordination tools, and `agent`, `job_output` and `job_cancel`)".
- `docs/architecture.md` (~:156): "an `agent` spawn whose child's toolset is read-only" becomes
  "whose child's toolset is read-only apart from the coordination and spawn-and-wait tools".
- `CHANGELOG.md`: an `[Unreleased]` entry (#951): `explore`, `reviewer` and `worker` can start
  subagents; `agent`, `job_output` and `job_cancel` on an otherwise read-only toolset keep the
  spawn fast path.
- `tasks/fontaine_harness_plan.md`: under `### Agents`, a dated line that the built-in `explore`,
  `reviewer` and `worker` name `agent`: `worker` nesting is parity with Claude Code's general-purpose
  subagent, `explore`/`reviewer` nesting is a recorded deviation, marked `(user)` as the maintainer's choice; supersedes the "Claude Code's
  subagents cannot nest" clause of the 2026-10-30 (#301) line. Under `### Permissions`, a dated line
  that the read-only spawn fast path also admits `agent`/`job_output`/`job_cancel` on an otherwise
  read-only toolset, with the containment reason in one line.

## Testing Strategy

Unit tests (all reachable with constructed inputs):

- `registry.rs`
  - `a_toolset_is_never_wider_than_the_parents`: the `worker` toolset from
    `["read", "send_message", "agent"]` now includes `agent`.
  - New: each of `explore`, `reviewer`, `worker` from a parent holding `agent`, `job_output`,
    `job_cancel` gets all three; from a parent without `agent` gets none of `agent`.
  - New: a `worker` from an `explore`'s toolset holds no `edit`, `write`,
    `notebook_edit`, `memory`, `shell` or `powershell`.
  - Adjust any test asserting the exact `explore`/`reviewer` lists
    (`the_reviewer_is_the_explore_tools_plus_shell`).
- `tree.rs`: extend the depth-cap rebuild test (or add one) so a built-in `explore` at the cap has
  no `agent`, and one below it does. The extended test's root tools must include `agent`: the
  existing root is only `["read"]`, so its `!contains("agent")` assertion can never fail.
- `adjudication.rs`
  - `explore_cannot_change_state_and_worker_can`: unchanged expectations (explore `false`, reviewer,
    worker, fork `true`) now with `agent` in the sets.
  - `agent_and_mcp_tools_make_a_spawn_state_changing`: `nests` (`read`, `agent`) becomes read-only;
    rename to reflect that MCP and network tools make a spawn state-changing; add `shell` to the
    test's `parent` array (a child's set is cut to its parent's) and add a type with `read`,
    `agent`, `shell` that keeps `shell` and stays state-changing (`Some(true)`).
  - New: `explore` spawned with an `explore`-shaped parent set (read-only + spawn tools) and the
    `worker` spawned from that same parent set are read-only.
  - The unknown-parent fail-closed case stays.

Integration (`rust/fontaine-sdk/tests/agent_pipeline.rs`, headless pipeline with a fake guardian):

- `a_read_only_spawn_takes_the_fast_path_in_every_mode_without_the_guardian`: its existing tier
  assertion now covers the fast path with `agent` in `explore`'s set.
- `a_nested_child_whose_type_lists_agent_does_not_qualify` (~:725): rename it to suit and use two
  types: `nests` (`read`, `agent`) expecting `ReadOnlyFastPath`, and a second type (`read`,
  `agent`, `shell`) expecting `Tier::Spawn`; add `shell` to the tools passed to
  `rig.agents.reserve` for the parent so the second type keeps `shell`.
- `state_changing_types` / `a_spawn_that_can_change_state_is_allowed_in_auto_without_the_guardian`:
  move `nests` out (it is now read-only) and add a `read` + `agent` + `shell` type in its place.
- A `reviewer` descendant keeps the reviewer's allowlist: extend
  `an_ancestors_specifiers_bind_the_subagents_it_spawns` (~:448) with a reviewer-`only` parent and a
  grandchild whose `shell("rm -rf x")` is refused and `shell("git status")` is allowed.

`rust/fontaine/tests/parallel_agents.rs` (headless, `--allowed-tools agent`):

- `a_child_cannot_spawn_past_the_toolset_its_type_allows` (~:1158) breaks: its `worker` child now
  advertises `agent` and the grandchild runs. Rewrite it with a custom agent type lacking `agent`,
  defined as the file does for `repo-bot` (`s.add_file(".fontaine/agents/<name>.md", ...)`), so
  the grandchild still never runs and the child's advertised tools exclude `agent`.

`rust/fontaine-sdk/tests/seam.rs`:

- `the_runner_gets_type_mode_budget_a_cut_toolset_and_the_roots_ledger` (~:410): the worker's exact
  toolset now includes `agent`: `["ls", "read", "glob", "grep", "edit", "write", "shell", "agent",
  "send_message"]`. Update the stale comment "`agent` is not in the worker's toolset" (~:419) too.
- `a_worker_creates_on_its_parents_board_and_an_agent_that_can_spawn_on_its_own` (~:2064): a worker
  below the cap now creates on its own board. Keep a parent-board case with a type that lacks
  `agent`, or a worker at the cap.

Run the AGENTS.md gate: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test`, rustdoc, and the two fixture evals.

## Open Questions

None.
