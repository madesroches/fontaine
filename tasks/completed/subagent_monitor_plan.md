# Subagent Monitor Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/993

## Overview

Let a subagent call `monitor`, and `job_output` / `job_cancel` on the monitors it started, with
every job owned by the agent that started it: its notifications go to the owner's inbox, the
job list and the job ids a caller can reach are the owner's, and an agent's jobs are stopped
when it ends. This lets a `worker` watch a 20-minute CI run (`babysit-pr`), a long build or a log
without re-running a 600-second foreground `shell` call over and over. Permissions do not change:
`monitor` stays a shell-class `arbitrary` tool, gated at every call like any of the child's
calls.

## Current State

- `MonitorTool::call` refuses any caller but the root with `root_only(context, "monitor")`
  (`rust/fontaine-sdk/src/tools/jobs/tools.rs:544`). `JobCancelTool::call` does the same for a
  `job-*` id (`tools.rs:477`). `JobOutputTool::call` refuses a subagent anything but an
  `agent-*` id or a name (`tools.rs:339-345`) and lists every job of the session for the root.
- `Jobs` (`rust/fontaine-sdk/src/tools/jobs.rs`) is one session-wide registry
  (`AgentSetup::jobs`, `core/agent.rs:368`). A `Job` has no owner. `Shared::post` hands each
  `JobNote { job, text }` to the one `JobSink`. In core that is `TreeJobs`
  (`core/agent/setup.rs:724-733`), which always calls `tree.post_to_root`.
- `MAX_RUNNING = 8` caps background jobs plus monitors across the session (`jobs.rs:28`,
  `Inner::counted`).
- A subagent's `shell` call runs in a throwaway local `Jobs` and is never promoted
  (`builtins.rs:770-797`). `run_in_background` from a subagent is refused with
  `JobError::NotRoot`.
- Child inboxes already handle `NotificationKind::Job`. `AgentTree::push`
  (`agents/tree/inbox.rs:142`) caps a sender's queued job notes at `NOTE_BYTES` for any node,
  not just the root. `notification_prompt` (`core/child_runner.rs:151`) screens job notes as
  `job_output` results for any agent. `NotificationStage` attaches a child's queued notes to its
  next tool result. `bounce_to` drops job notes of a retired agent (`agents/spawn.rs:220`).
- A child's run ends only once it has no running subagents: `join_wait`
  (`core/child_runner.rs:1060`) loops on `tree.running_below(id)` and turns queued notes into a
  further turn. `ChildContext` (`child_runner.rs:319`) does not hold the job registry.
- `AgentType::toolset` (`agents/registry.rs:257`) grants `job_output` and `job_cancel` when a
  type names `agent`. The built-in `worker` names `shell` but not `monitor`
  (`registry.rs:388-404`). A `tools: None` type already inherits `monitor`, but every `monitor` call is
  refused at call time.
- Surfaces read the whole registry. The status bar and the remote mirror use
  `running_background()` (`fontaine-tui/src/ui/mod.rs:259`). The agents panel uses `snapshot()`
  (`ui/mod.rs:562-575`, `JobRow` in `agents_panel.rs:48`) and the user kill uses
  `kill_by_user` (`ui/mod.rs:1131`). Goal check-ins use `running_background()`
  (`core/agent/goal.rs:498`, `run.rs:622`), and so does the activity snapshot
  (`core/activity.rs:362`).
- Decisions in force: Tools 2026-10-27 ("Background shell jobs and `monitor` (#25) are
  root-only"), Agents 2026-10-30 (#301: "jobs and the list stay root-only"), and TUI 2026-11-16
  (#680: "the status bar's background-job count covers the main agent's registry only, because
  subagents cannot start background jobs").
- Claude Code 2.1.352, observed with `claude -p` on 2026-12-18: a general-purpose subagent holds
  `Monitor` and `TaskStop`, and can run `Bash` with `run_in_background`. Its monitor events and
  its background-task completion arrive as notifications in the subagent's own conversation. The
  parent received none of them.

## Design

### Job ownership (`tools/jobs.rs`)

- `Start` gains `owner: String`, the id of the agent whose call started the job (`ROOT_AGENT`
  for the main conversation). `Job` stores it, and `JobInfo` exposes it as `owner`.
- `JobNote` gains `owner: String`. `Shared::post` fills it from the job, so the sink knows
  where the note goes.
- `Jobs::output`, `Jobs::cancel` and a new `Jobs::snapshot_of(owner)` take the caller.
  `output`/`cancel` return `JobError::UnknownJob(id)` for a job owned by someone else, so a
  caller learns nothing about another agent's jobs. `snapshot()` (all owners) stays for the
  human surfaces.
- Cap: `MAX_RUNNING` (8) stays one session-wide cap that every agent's jobs count against. A new
  `MAX_RUNNING_PER_SUBAGENT = 2` caps the running jobs of any one non-root owner. A new
  `MAX_RUNNING_SUBAGENTS = MAX_RUNNING - 2` (6) caps the running jobs of all non-root owners
  together, so 2 slots are left that only the main conversation can use. The per-subagent cap
  alone does not do this: 4 subagents (the default `max_parallel`) × 2 = 8. `has_room` becomes
  `has_room_for(owner) -> Result<(), JobError>`. For a non-root owner it checks the per-subagent
  cap (`TooManyForAgent`), then the subagent total (`TooManyForSubagents`), then the session cap
  (`TooMany`). For the root it checks only the session cap. `start` runs the same check under
  the lock. `TooManyForAgent` is worded "you already run N monitors; stop one with job_cancel
  first". `TooManyForSubagents` is worded "subagents already run 6 jobs, the most they may run
  together; wait for one to end".
- `Jobs::owns_running(owner) -> bool` and `Jobs::stop_owned(owner)` (async). `stop_owned`
  requests `Kill::Shutdown` on the owner's running jobs and waits up to the same bound as
  `terminate_all`, posting nothing, as `Kill::Shutdown` already does. Factor the shared
  request-and-wait loop of `terminate_all` into a private helper that takes a filter.

### Tools (`tools/jobs/tools.rs`)

- `MonitorTool::call`: drop `root_only`. Pass `caller(context)` as the owner and use
  `has_room_for`. The start reply states the cap that applies to the caller (the per-subagent
  cap for a subagent, `MAX_RUNNING` for the root) instead of "At most {MAX_RUNNING} jobs run at
  once". The description loses nothing root-specific; it already says nothing about
  the main agent.
- `JobOutputTool::call`: a subagent may now list jobs and read or wait on a `job-*` id. The list
  is `snapshot_of(caller)` for every caller, the root included: the root's list stops showing a
  subagent's monitors. The description changes "(no `id`, main agent only)" to "(no `id`)".
- `JobCancelTool::call`: drop `root_only` and pass the caller to `cancel`.
- `root_only` has no callers left and is removed. `JobError::NotRoot` stays for `shell` /
  `powershell` `run_in_background`, which stays root-only (see Decisions).

### Delivery (`core/agent/setup.rs`)

`TreeJobs::post` routes by owner: `tree.post_to_root(...)` for `ROOT_AGENT`, otherwise
`tree.push(&note.owner, &note.job, NotificationKind::Job, note.text)`. `push` already drops a
note for an owner that is neither running nor idle, and already caps the queued job notes per
job. A parent's `job_output` wait on an `agent-*` id is not woken by its child's monitor notes,
because they never enter the parent's inbox. `CoreWake::pending` is unchanged.

### Lifetime (`core/child_runner.rs`)

- `ChildContext` gains `jobs: Arc<Jobs>`, filled from `retained.jobs` where the runner is built
  (`setup.rs:1152`).
- `join_wait` keeps a child's run open while `tree.running_below(id) ||
  jobs.owns_running(id)`, so a worker that ends its turn with a monitor running gets the
  monitor's lines as further turns, as it gets its subagents' reports. It still wakes on
  `tree.changed()`, which `push` notifies, or on its `WAKE_POLL` tick. A job end that posts no
  note (`Kill::Shutdown`, `Cap`, `Model`) wakes only the `Jobs` watch, not the tree, so the
  `WAKE_POLL` tick catches it.
- `launch` calls `shared.context.jobs.stop_owned(&shared.id).await` after `run_child` returns and
  before it publishes the report. This covers a kill, a failure and a spent budget. The AFK stop
  (`handle_afk_stop`, `core/agent/afk.rs`) kills agents and then `kill_by_user`s every job in
  `snapshot()`, which now includes subagents' monitors, so its own loop stops them and
  `stop_owned` is the backstop. A killed subagent's monitors stop within `KILL_GRACE` plus
  `terminate_all`'s stop bound after the kill.
  A `Done` end already has no running job, because `join_wait` waited them out. An idle kill and
  a retirement have no run and hence no running job. A final-exit `abort_all` aborts the task
  before this point, but `Jobs::force_stop_all` already stops every job.

### Toolsets (`agents/registry.rs`)

- The built-in `worker` names `monitor` after `shell`.
- `monitor` joins `SHELL_TOOLS` (`registry.rs:181`), so the `agent` listing tags a type that
  names it as having a shell.
- In `toolset`, a type that names `monitor` also gets `job_output` and `job_cancel`, as a type
  that names `agent` does. A type that disallows them still loses them.
- In `toolset`, a bare `shell` entry in `disallowed` also removes `monitor`, as a `shell` deny
  rule already covers `monitor`. Without this, an inheriting type (`tools: None`) that disallows
  `shell` and `powershell` keeps `monitor`, which is a working shell once `root_only` is gone.
  `capabilities` applies the same rule, so such a type still tags as "no shell" with `monitor`
  in `SHELL_TOOLS`. A bare `powershell` entry does not remove `monitor`.
- `explore` and `reviewer` stay without `monitor`. `explore` has no command tool. A `reviewer`
  has only the fixed review commands, and `monitor` cannot take its `shell(...)` specifiers.

### Surfaces

- `fontaine-tui` agents panel: `JobRow` gains `owner_name: Option<String>` (`None` for the
  root). The row shows `(<name>)` after the job id. `kill_by_user` is unchanged, and its note
  goes to the owner through the routed sink.
- The status bar, the remote mirror and the activity snapshot keep counting the whole registry,
  which now includes subagents' monitors.
- Goal check-ins (`core/agent/goal.rs` `background_work`) list the whole registry, but the root's
  `job_output` / `job_cancel` cannot reach a subagent's job. The line for a subagent's job names
  its owner via `tree.name_of`, e.g. `monitor job-x (agent fixer): …`.

## Implementation Steps

1. `tools/jobs.rs`: add the owner to `Start`, `Job`, `JobInfo` and `JobNote`. Add
   `snapshot_of`, `owns_running`, `stop_owned`, `has_room_for`,
   `MAX_RUNNING_PER_SUBAGENT`, `MAX_RUNNING_SUBAGENTS`, `JobError::TooManyForAgent`,
   `JobError::TooManyForSubagents`, and the ownership check in `output` and `cancel`. Update every `Start { .. }` construction to pass
   the owner: the two `.start(` sites in `builtins.rs` are `run_job` and `PowerShellTool::run`.
   `run_job` is the only site that takes the caller (it is reached only by the root for
   background, since a subagent's `run_in_background` is refused earlier, so use the agent
   passed in). `PowerShellTool::run` has no agent and is a harness path (the user's `!` shell),
   so it passes `ROOT_AGENT` like the other harness `run` paths. The monitor's own `Start` in
   `tools/jobs/tools.rs` passes the caller, and the test literals pass `ROOT_AGENT`. `has_room`
   is replaced by `has_room_for`: change `run_job`'s call (`builtins.rs` ~538) to
   `has_room_for(<caller>)`, and update the other callers, `tools/jobs/tools.rs:548` (monitor)
   and `tools/jobs/tests.rs:236`.
2. `tools/jobs/tools.rs`: open `monitor`, `job_output` and `job_cancel` to subagents with owner
   scoping, remove `root_only`, update the `job_output` description and its `id` parameter
   text (line 324, "omit to list every job" becomes "omit to list your jobs"), and make the
   monitor start reply (~578) state the caller's cap.
3. `core/agent/setup.rs`: route `TreeJobs::post` by owner.
4. `core/child_runner.rs`: add `jobs` to `ChildContext`, extend `join_wait`, and call
   `stop_owned` in `launch`.
5. `agents/registry.rs`: add `monitor` to `worker`, and grant `job_output` and `job_cancel` with
   `monitor`. Make a bare `shell` entry in `disallowed` also remove `monitor`, in both `toolset`
   and `capabilities`. Add `monitor` to `SHELL_TOOLS` and drop the comment at line 180 ("`monitor` is
   root-only, so a subagent never holds it").
6. `fontaine-tui`: add the owner name to `JobRow` and its panel line. Fix the `JobRow` doc
   (`agents_panel.rs:46`, "of the main agent").
7. `agents/tree/inbox.rs:9`: fix the `NotificationKind::Job` doc ("of the main agent").
8. `core/agent/goal.rs`: name the owning agent in `background_work` for a subagent's job. In
   `core/goal.rs` (~1417), change the check-in prompt ("Read its output; … fix or stop anything
   that is stuck") to say a job listed with an owning agent is reached through that agent
   (`send_message`), since the root's `job_output` / `job_cancel` cannot reach it.
9. Plan Decisions and docs (below).

## Files to Modify

- `rust/fontaine-sdk/src/tools/jobs.rs`, `rust/fontaine-sdk/src/tools/jobs/tools.rs`,
  `rust/fontaine-sdk/src/tools/jobs/tests.rs`
- `rust/fontaine-sdk/src/tools/builtins.rs` (owner on `Start`, `has_room_for`)
- `rust/fontaine-sdk/src/core/agent/setup.rs`
- `rust/fontaine-sdk/src/core/agent/goal.rs`, `rust/fontaine-sdk/src/core/goal.rs`
- `rust/fontaine-sdk/src/core/child_runner.rs`
- `rust/fontaine-sdk/src/agents/registry.rs`, `rust/fontaine-sdk/src/agents/tree/inbox.rs`
- `rust/fontaine-sdk/tests/jobs.rs`, `rust/fontaine-sdk/tests/agent_pipeline.rs`
- `rust/fontaine-sdk/tests/account_session.rs`, `tests/activity.rs`, `tests/core_scanner.rs`,
  `tests/goal.rs` (the `Start` / `JobInfo` literals gain `owner`)
- `rust/fontaine-tui/src/agents_panel.rs`, `rust/fontaine-tui/src/ui/mod.rs`,
  `rust/fontaine-tui/src/ui/tests.rs` (`JobInfo` literals)
- `docs/tools.md`, `docs/agents.md`, `docs/tui.md`, `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (Decisions)

## Trade-offs

- **Per-owner registry vs one registry with an owner field.** One registry keeps the
  session-wide cap, the human panel, `/clear` termination and final-exit force-stop in one place.
  Separate registries per agent would need each of those to fan out. Owner field chosen.

## Decisions

Lines to add to `tasks/fontaine_harness_plan.md`:

- Tools: `2026-12-18: (#993) A subagent may use monitor, and job_output / job_cancel on the jobs
  it started; every job has an owner, its notes go to the owner's inbox, job ids and the job list
  are per owner (the root's included), and an agent's jobs stop when its run ends, a Done run
  waiting until its monitors end, as Claude Code 2.1.352 does. This amends the 2026-10-27 line and
  the Agents 2026-10-30 (#301) root-only lines for monitor.`
- Tools: `2026-12-18: (#993) A subagent's shell run_in_background stays refused and its shell
  keeps kill-at-timeout, a deviation from Claude Code 2.1.352 which allows background Bash in a
  subagent, because monitor covers the long watch and promotion would change every subagent
  shell call's timeout and cwd semantics.`
- Tools: `2026-12-18: (#993) The 8-job cap stays session-wide, a subagent may run at most 2 jobs
  at once, and all subagents together at most 6, so 2 slots stay for the main conversation.`
- Agents: `2026-12-18: (#993) A bare shell entry in an agent type's disallowed list also removes
  monitor, as a shell deny rule covers monitor, so a type that forbids shell gets no monitor.`
- Agents: `2026-12-18: (#993) The built-in worker names monitor, as Claude Code's general-purpose
  subagent holds Monitor, and a type that names monitor also gets job_output and job_cancel.`
- AFK: subagents' running jobs together are capped at `MAX_RUNNING_SUBAGENTS` (6), refused
  with `TooManyForSubagents`, so 2 of the 8 slots stay for the main conversation; checked in
  `has_room_for` and in `start` under the lock, on top of the per-subagent cap of 2.
- AFK: a bare `shell` entry in an agent type's `disallowed` also removes `monitor` (in `toolset`
  and `capabilities`), matching the rule that a `shell` deny covers `monitor`.
- TUI: `2026-12-18: (#993) The status bar's background-job count and the agents panel cover every
  agent's jobs, the panel naming a subagent owner; this supersedes the 2026-11-16 (#680) reason.`

## Documentation

- `docs/tools.md`: line 23 (`monitor` row, "Main conversation only."), line 383 ("the main
  conversation gets a notification") and the Limits bullet at line 408 (add the per-subagent
  cap and the 6-job subagent total). In "Background jobs", rewrite "Who can use them" (monitors and owner scoping
  for subagents; background `shell` still main-only) and the `job_output` list wording. In
  "Monitor", replace "main conversation only" with owner delivery, the per-subagent cap, and
  stop-at-owner-end. Update the `job_cancel` / `job_output` table rows (lines 21-22). In the
  "Ending" bullet (~line 420), add that a subagent's jobs also stop when its run ends.
- `docs/agents.md`: one paragraph on a subagent's monitors (notes to the subagent, its run waits
  for them, stopped when it ends) and that `worker` has `monitor`. Fix line 91 (built-in types
  table: `worker` tools), and lines 95 and 175 (only a type naming `agent` gets `job_output` /
  `job_cancel`; naming `monitor` grants them too).
- `docs/tui.md`: the agents panel names a subagent's job owner, and the status bar counts every
  agent's jobs. Fix lines 127-128 (status bar covers main-conversation jobs only), line 1635
  (panel rows cover main-conversation jobs only), lines 1662-1663 (killing a job row tells the
  job's owner, not "the main conversation") and lines 1669-1671 (only the main conversation's own
  jobs start a main-conversation turn; a subagent's job ends or monitor lines go to that
  subagent), and lines 1544-1547 (the goal "Background work" paragraph: a job listed with an
  owning agent is reached through that agent).
- `CHANGELOG.md`: an `[Unreleased]` line saying subagents (and the built-in `worker`) can use
  `monitor`, each job belonging to the agent that started it.

## Testing Strategy

Unit (`tools/jobs/tests.rs`):
- A job's note carries its owner.
- `snapshot_of` filters by owner.
- `output` and `cancel` on another owner's job return `UnknownJob`.
- `has_room_for` enforces the per-subagent cap, the subagent total and the session cap. With 6
  subagent-owned jobs running across 3 owners, a fourth subagent owner is refused with
  `TooManyForSubagents`, and the root still starts 2 more jobs before `TooMany`.
- `stop_owned` stops only that owner's jobs and posts no note.

Integration (`tests/jobs.rs`, through the registered tools with `run_as_child`), replacing
`a_subagent_gets_no_jobs_and_keeps_kill_at_timeout`:
- A child's `monitor` starts, and its notes reach the sink with the child's owner.
- The child's `job_output` lists only its own job.
- The root's `job_output` / `job_cancel` on the child's job get the unknown-job error, and so does
  a second child.
- A third concurrent child monitor is refused naming `job_cancel`.
- The child's `shell` `run_in_background` is still refused, and its `shell` still stops at its
  timeout.

Update the `job_cancel` subagent test whose `job-0000` case expected the root-only refusal.
Update `an_agent_id_reaches_the_agent_seam_from_a_subagent_and_other_ids_do_not` (~514-520): a
subagent's `{}` now lists its own jobs, and `job-0000` gets the unknown-job error.

Registry unit tests: `worker` includes `monitor`, and naming `monitor` grants `job_output` /
`job_cancel` unless they are disallowed. A `tools: None` type that disallows bare `shell` (with or
without a posix `shell` in the parent) gets no `monitor`; one that disallows only `powershell` or
`shell(git *)` keeps it. Update
`an_inheriting_type_is_no_shell_only_when_every_shell_tool_is_disallowed` (~973-991): its cases
keep their tags because a bare `shell` entry now covers `monitor`; add a case that
`["monitor", "powershell"]` still tags as "your tools" (the shell is left). Update
`shell_or_powershell_counts_and_monitor_does_not` (~995-1005; rename it): `["read", "monitor"]`
now tags as having a shell, and its `["shell(git *)", "monitor"]` "limited shell" case changes
to match, since the bare `monitor` entry carries no specifier.

Core:
- A `TreeJobs` test that a note for a subagent owner lands in that node's inbox and not the
  root's.
- In `tests/agent_pipeline.rs` (harness `with_child`, `spawn_turn`, `text_turn`): a test that a child whose answer leaves a monitor running gets a further turn
  carrying the monitor's line.
- In `tests/agent_pipeline.rs`: a test that a killed child's monitor is stopped (`jobs.owns_running` false after
  its report).

These are the silent-failure paths: a stray note to the root, or an orphaned process.

Goal: a check-in line for a subagent's monitor names its owning agent.

TUI: the agents panel renders `(<name>)` for a subagent-owned job row.

## Open Questions

None blocking.
