# AgentTree Wiring and spawn.rs Argument Sprawl Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/940

## Overview

`AgentTree` is assembled in two steps: `new()` and then seven setters that fill
`RwLock<Option<..>>` / `RwLock<..>` slots, so every read has to handle "not wired yet" and a tree
someone forgot to wire silently behaves differently (no teams, `NoLifecycle`, root tools unknown,
warnings to `tracing` only). Separately, `agents/spawn.rs` threads the same
`(&Arc<AgentTree>, &Arc<dyn RootLedger>)` pair through ~20 free functions, duplicates
`retire_all_idle`/`kill_agent` as `_no_remind` twins that differ by a bool, and carries two
`too_many_arguments` allowances; three more such allowances elsewhere (`announce_fall_through`,
`switch_child`, `build_payload`) exist only for want of a value type. This is a behavior-preserving
refactor: a builder that takes the tree's collaborators up front, one explicit late-wiring step for
the collaborators that genuinely form a cycle with the session state, a `Spawner` context with a
`Remind` parameter, and value types that remove every listed `too_many_arguments` allowance.

## Current State

### `AgentTree` setters (`rust/fontaine-sdk/src/agents/tree.rs`)

| Setter | Field | Production caller | Depends on |
|---|---|---|---|
| `set_warn` (:424) | `warn: RwLock<Option<WarnSink>>` | `core/agent/setup.rs:453` (`agent_tree`) | the approver — available before the tree |
| `set_root_model` (:541) | root node's `info.model` | `setup.rs:1187` (`wire_root_tree`), also on every model switch (`core/agent/models.rs:422`, `:842`) | the models — available before the tree |
| `set_root_tools` (:537) | `root_tools: RwLock<Option<RootToolsSource>>` | `setup.rs:1189` (`wire_root_tree`) | the tool server, created in `subagent_support` (`setup.rs:1066`), which itself has no dependencies |
| `set_root_mode` (:526) | `root_mode: RwLock<RootModeSource>` | `core/gate.rs:446` inside `SessionState::new` | the mode cell `SessionState::new` creates (`gate.rs:441`) |
| `set_teams` (:405) | `teams: RwLock<Option<Arc<Teams>>>` | `setup.rs:740` (`start_teams`, from `permission_pipeline`) | `TeamGate`, which holds `Arc<SessionState>` — **and `SessionState` holds the tree** |
| `set_lifecycle` (:414) | `lifecycle: RwLock<Arc<dyn LifecycleGate>>` | `setup.rs:872` (`permission_pipeline`) | `SubagentGate`, which holds `Arc<SessionState>` — same cycle |
| `set_runner` (:439) | `runner: RwLock<Option<Weak<dyn ChildRunner>>>` | `setup.rs:1074` (`subagent_support`) | `CoreChildRunner`, which holds the state — same cycle, already `Weak` |

Construction order in `AgentRuntime::new` (`core/agent.rs:418-450`): `agent_tree` → `session_types_and_state`
(builds `SessionState` around the tree; `SessionState::new` calls `set_root_mode`) → `gates`
(`permission_pipeline` sets teams and lifecycle) → `subagent_support` (sets root model, root tools,
runner) → `build_agent` → `rebuild_agents`.

So the issue's premise that only the runner forms a cycle is not quite right: **teams and the
lifecycle gate also hold `Arc<SessionState>`**, which owns the tree. They cannot be handed to the
builder. Restructuring `TeamGate`/`SubagentGate` to not hold the state is a far larger change and
out of scope (see Trade-offs).

`set_pause_clock` (:339, from `SessionState::wire_usage_pause`, `gate.rs:943`) is the same pattern
but stores into `Inner` and is not listed in the issue; it is left alone.

Readers: `teams()` returns `Option`, checked in `spawn.rs` (10 sites), `tree/inbox.rs:287`,
`agents/tools.rs:18` (`board_of`), the TUI (`fontaine-tui/src/ui/mod.rs:264`, `:570`), and tests.
`None` there legitimately means `[agents] teams = false`; the problem is that it also means "not wired yet".

Test-only constructions (`AgentTree::new(Limits::default(), 1)` plus optional `set_root_tools`,
`set_root_mode`, `set_runner`, `set_teams`, `set_warn`): `tree.rs` tests, `core/{gate,questions,
permissions,steering,export,child_runner}.rs` tests, `core/gate/usage.rs` tests,
`fontaine-sdk/tests/{seam,agent_pipeline,core_choke_point}.rs`, `tests/core_common/pipeline.rs`,
`fontaine-tui/src/ui/test_support.rs`, `fontaine-evals/src/none.rs` (non-test, eval driver).

### `spawn.rs` (`rust/fontaine-sdk/src/agents/spawn.rs`)

Free functions taking `(tree, ledger, ..)`: `release_tasks`, `release_tasks_of`, `bounce`,
`bounce_to`, `settle_retired`, `retire`, `retire_all_idle`, `retire_all_idle_no_remind`,
`conclude`, `kill_agent`, `kill_agent_no_remind`, `kill_agent_inner`, `slot_freed`,
`remind_owners`, `watch_report` (owned `Arc`s), `after_end`, `finish_run`, `continue_agent`,
`wake_for_inbox`, `wake_idle`, `resume_child`, `resume_inner`, `start_run`, `revive_failed`
(10 args, `#[allow]` :875), `killed_revival` (8 args, `#[allow]` :935), `resume_missed`.
`remind_main(tree)` takes only the tree.

The `remind: bool` threads through `settle_retired`, `release_tasks_of`, `bounce`'s `wake`, and
`kill_agent_inner`. Structs that carry the pair: `AgentTool`, `SendMessageTool`, `TreeKills`,
`ReleaseOnDrop` (spawn.rs), `BoardUpdateTool` (`agents/tools.rs:186`).

External callers: `core/agent/messaging.rs` (`kill_agent`, `kill_agent_no_remind`,
`retire_all_idle`, `retire_all_idle_no_remind`, `resume_child` at :161), `core/agent/afk.rs:125-127` (the
runtime's `_no_remind` wrappers), `core/agent/rewind.rs:91`, `:111` (`retire_idle_agents`),
`core/agent.rs:1256`, `:1289` (`settle_retired(.., true)`),
`core/agent/goal.rs:448` (`remind_main`), `agents/tools.rs:352` (`remind_owners`),
`core/agent/build.rs:310-400` (tool construction), and `fontaine-sdk/tests/seam.rs`
(`resume_child`, `wake_idle`, `slot_freed`, `kill_agent`, `retire`/`retire_all_idle`,
`remind_main`, `TreeKills`, `AgentTool`, `SendMessageTool`, `BoardUpdateTool` at :1404),
`tests/core_choke_point.rs:155-169` (tool constructions).

### Other allowances

- `core/agent/models.rs:58` `announce_fall_through(state, approver, agent, subject, chain, from, to, class)`
  — called from `models.rs:341` (method wrapper, itself 7 args) and `core/agent/goal.rs:156`.
- `core/child_runner.rs:1354` `switch_child(shared, list, order, tried, spent, from, class, notice)`
  — called from `fall_through_child` (:1274) and `fall_back_child` (:1327).
- `core/statusline/mod.rs:294` `build_payload(..15 args..)` — called from
  `fontaine-tui/src/ui/mod.rs:433` (`build_statusline_payload`), `tests/activity.rs:780`, and three
  unit tests in `statusline/mod.rs`. `Payload::with_afk` / `with_activity` exist only because
  `build_payload` leaves those fields off.

## Design

### 1. `AgentTree` builder plus one late-wiring step

```rust
pub struct AgentTreeBuilder { limits, next_agent, names: Vec<String>, warn: Option<WarnSink>,
    root_mode: RootModeSource, root_tools: Option<RootToolsSource>, root_model: String,
    session: Option<SessionWiring> }

/// The collaborators that hold the session state, which holds the tree: they can only be
/// built after it, so they arrive in one step, once.
pub struct SessionWiring {
    pub teams: Option<Arc<Teams>>,          // None = `[agents] teams = false`
    pub lifecycle: Arc<dyn LifecycleGate>,
    pub runner: Option<Weak<dyn ChildRunner>>,   // None = no runner (`Weak::new` needs `Sized`)
}

impl AgentTree {
    pub fn builder(limits: Limits, next_agent: u64) -> AgentTreeBuilder;
    /// Called exactly once on a tree built with `late_session_wiring()`; a second call panics.
    pub fn wire_session(&self, wiring: SessionWiring);
}

impl AgentTreeBuilder {
    pub fn seed_names(self, names) -> Self;
    pub fn warn(self, sink) -> Self;
    pub fn root_mode(self, source) -> Self;
    pub fn root_tools(self, source) -> Self;
    pub fn root_model(self, model: String) -> Self;
    /// Session collaborators given now (tests, the eval driver). Default when neither this nor
    /// `late_session_wiring` is called: no teams, `NoLifecycle`, no runner.
    pub fn session(self, wiring: SessionWiring) -> Self;
    /// The session will call `wire_session` before the tree is used; reading its session
    /// collaborators before that panics.
    pub fn late_session_wiring(self) -> Self;
    pub fn build(self) -> AgentTree;
}
```

Fields in `AgentTree`:

- `warn: Option<WarnSink>`, `root_mode: RootModeSource`, `root_tools: Option<RootToolsSource>` —
  plain immutable fields, no lock. `None` root tools stays a legitimate state for trees with no
  session (tests; `known_tools_of(ROOT)` keeps returning `None` there, which the read-only spawn
  fast path already treats as "unknown").
- `session: OnceLock<SessionWiring>` — set at `build()` when the builder was given one (or the
  defaults when neither `session` nor `late_session_wiring` was called), left empty with
  `late_session_wiring()`. `teams()`, `lifecycle()` and `runner()` (which returns `None` when no runner was given) read it with
  `expect("the session wires the agent tree before it runs")`, so a forgotten wire fails loudly
  instead of silently running without teams or hooks. `wire_session` uses `OnceLock::set` and
  panics (`expect`) on a second call. `teams()` keeps returning `Option<Arc<Teams>>`, whose `None`
  now only ever means teams are off.
- `set_root_model` stays: it is a runtime update on model switch, like `set_model` for children,
  not wiring. The builder's `root_model` gives the initial value.
- `AgentTree::new` is removed; every construction site uses the builder.

**Root mode without a setter.** `SessionState::new` today creates the mode cell and then calls
`set_root_mode`. Instead, the mode cell is created before the tree: `StateParams.mode` becomes
`ModeCell` (`pub type ModeCell = Arc<RwLock<PermissionMode>>`, with `pub fn mode_cell(mode) ->
ModeCell` in `core/gate.rs`), `SessionState::new` stores the given cell, and a
`pub fn root_mode_source(cell: &ModeCell) -> impl Fn() -> Ladder` builds the tree's source from the
same cell. `set_root_mode` is removed. Test helpers that build both a tree and a state create one
cell and pass it to both; tests that only need a fixed root mode pass `.root_mode(|| Ladder::Auto)`.

**Production order** (`core/agent.rs`, `core/agent/setup.rs`):

1. `setup::agent_tree` creates the mode cell and the tool server (`ToolServer::new().run()`, moved
   out of `subagent_support`), and builds the tree with `seed_names`, `warn` (approver),
   `root_mode(root_mode_source(&cell))`, `root_tools` (from the tool server),
   `root_model(models.main.reference)` and `late_session_wiring()`. It returns the tree, the cell
   and the tool server (a small `TreeParts` struct).
2. `session_state` passes the cell into `StateParams`.
3. `permission_pipeline` / `start_teams` **return** the `Option<Arc<Teams>>` and the
   `Arc<SubagentGate>` (in `HookStages`/`Gates`) instead of setting them.
4. `subagent_support` takes the tool server, drops `wire_root_tree`, and returns the runner as now.
5. `AgentRuntime::new` calls `tree.wire_session(SessionWiring { teams, lifecycle, runner:
   Some(Arc::downgrade(&runner_dyn)) })` right after `subagent_support`, before `build_agent` and
   `rebuild_agents` — the first points that can read those collaborators. The implementer
   confirms nothing between `agent_tree` and that call reads `teams()`/`lifecycle()`/`runner()`
   (the late-wiring `expect` makes any such read a test failure, not a silent difference).

### 2. `Spawner` context and `Remind`

```rust
/// What every spawn-side transition needs: the tree and the ledger it records to.
#[derive(Clone)]
pub struct Spawner {
    pub tree: Arc<AgentTree>,
    pub ledger: Arc<dyn RootLedger>,
}

/// Whether ending an agent reminds owners of claimable work and wakes senders of bounced mail.
/// `No` during an AFK stop, whose caller discards queued reminders itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remind { Yes, No }
```

Every free function listed above that takes `(tree, ledger, ..)` becomes a method on `Spawner`
(`&self`), with the same name and remaining arguments; `watch_report` takes `&self` and clones the
`Arc`s into its task. `remind_main(tree)` stays a free function (it takes no ledger).
`kill_agent`/`kill_agent_no_remind`/`kill_agent_inner` collapse into
`Spawner::kill_agent(&self, id, Remind) -> bool`; `retire_all_idle`/`retire_all_idle_no_remind`
into `Spawner::retire_all_idle(&self, why, Remind)`. `settle_retired`, `release_tasks_of` and
`bounce` take `Remind` instead of `bool` (`bounce`'s `wake` parameter is exactly the remind flag at
every call that passes it through; call sites that pass a literal pass `Remind::Yes`/`Remind::No`).
`bounce_to`'s `to_root: bool` becomes a private two-variant enum (`BounceTo::Senders`/`Root`) so the
two adjacent bools stop being positional.

`AgentTool`, `SendMessageTool`, `TreeKills`, `BoardUpdateTool` and `ReleaseOnDrop` hold a
`spawner: Spawner` in place of their `tree` + `ledger` fields (`AgentTool` keeps `types`, `runner`,
`roles`). `AgentRuntime` gains `fn spawner(&self) -> Spawner` (tree + `ledger_window()`), which
`messaging.rs`, `rewind.rs`, `agent.rs` use. The runtime's public
`kill_agent_no_remind`/`retire_idle_agents_no_remind` collapse into `kill_agent(id, Remind)` and
`retire_idle_agents(why, Remind)`; callers in `afk.rs`, `rewind.rs`, the TUI
(`ui/mod.rs:1091`, `ui/remote.rs:1281`; `ui/actions.rs:36` calls the TUI's own `kill_agent`, not the runtime's) and `tests/agent_resume.rs:484` are updated.

**Revival arguments.** `resume_inner` builds one value that `revive_failed` and `killed_revival`
consume:

```rust
/// A handle-less resume in flight: who it reports to and what it was woken with.
struct Revival {
    parent: String,
    id: String,
    type_name: String,
    waking: Vec<Notification>,
    reminder: Option<Reminder>,
    text: String,
    from_human: bool,
}
```

`Spawner::revive_failed(&self, revival: Revival, why: &str)` and
`Spawner::killed_revival(&self, revival: Revival)` replace the 10- and 8-argument functions; both
`#[allow(clippy::too_many_arguments)]` go. (`killed_revival` ignores `reminder`, as today.)

### 3. Value types for the other allowances

- **`announce_fall_through`** (`core/agent/models.rs`): a
  `pub(super) struct FallThrough<'a> { agent: &'a str, subject: &'a str, chain: &'a ModelChain,
  from: &'a ModelRef, to: &'a ModelRef, class: &'a str }`; the free function becomes
  `announce_fall_through(state, approver, &FallThrough)` and the runtime method
  `announce_fall_through(&self, &FallThrough)`. Callers: `models.rs` `fall_through`, `goal.rs:156`.
- **`switch_child`** (`core/child_runner.rs`): a
  `struct SwitchRequest<'a> { list: &'a ChildList, spent: &'a BTreeSet<String>, from: &'a str,
  class: &'a str }`; signature becomes
  `switch_child(shared, request: SwitchRequest<'_>, order, tried, notice)`. Callers:
  `fall_through_child`, `fall_back_child`.
- **`build_payload`** (`core/statusline/mod.rs`): removed. The TUI's
  `build_statusline_payload` builds `Payload` as a struct literal. The derivations it would
  otherwise duplicate become small constructors on the field types, so the TUI does not re-derive
  them: `ModelInfo::new(model: String)` (id and display name), `WorkspaceInfo::new(cwd, project_dir,
  added_dirs)`, `EffortInfo::from(Effort)` (or `Option<Effort>` mapped by the caller),
  `ContextWindowInfo::from_usage(used: Option<u64>, window: Option<u32>) -> Option<Self>` (wraps
  `used_percentage`), `CostInfo { total_cost_usd }` directly, and `account_usage` as
  `usage.iter().map(AccountUsage::json).collect()`. The literal also sets `cwd` (a separate copy of
  `workspace.current_dir`), `mode` (`mode.as_str().to_string()`) and `guardian: GuardianInfo { model, off }`.
  `Payload::with_afk` and `Payload::with_activity` are removed: the literal sets `afk` and
  `activity` directly. The unit tests in `statusline/mod.rs` and `tests/activity.rs` build their
  payload through one test helper each (a struct literal).

## Implementation Steps

1. **Value types (independent, smallest first).**
   - `core/agent/models.rs`: add `FallThrough`, change `announce_fall_through` (free + method), update
     `fall_through` and `core/agent/goal.rs`.
   - `core/child_runner.rs`: add `SwitchRequest`, change `switch_child` and its two callers.
   - `core/statusline/mod.rs`: add the field-type constructors, remove `build_payload`,
     `with_afk`, `with_activity`; update `fontaine-tui/src/ui/mod.rs` `build_statusline_payload`,
     the unit tests, `tests/activity.rs`.
2. **`Spawner`.** In `agents/spawn.rs`: add `Spawner`, `Remind`, `Revival`, `BounceTo`; move the free
   functions to methods; collapse the `_no_remind` pairs; swap the tools' and `ReleaseOnDrop`'s
   fields to `spawner`. Update `agents/tools.rs` (`BoardUpdateTool`), `core/agent/build.rs`,
   `core/agent/messaging.rs` (add `AgentRuntime::spawner`, collapse the runtime wrappers),
   `core/agent/afk.rs`, `core/agent/rewind.rs`, `core/agent.rs`, the TUI callers, and
   `fontaine-sdk/tests/{seam,core_choke_point,agent_resume}.rs`.
3. **Builder.** In `agents/tree.rs`: add `AgentTreeBuilder`, `SessionWiring`, `wire_session`; make the
   fields plain / `OnceLock`; remove `new`, `set_warn`, `set_root_mode`, `set_root_tools`,
   `set_teams`, `set_lifecycle`, `set_runner`. In `core/gate.rs`: `ModeCell`, `mode_cell`,
   `root_mode_source`; `StateParams.mode: ModeCell`; drop the `set_root_mode` call. In
   `core/agent/setup.rs` and `core/agent.rs`: the production order above. Update every test
   construction site listed in Current State, `fontaine-tui/src/ui/test_support.rs` and
   `fontaine-evals/src/none.rs`. Sites that mutate the tree after building it change shape:
   `seam.rs:499` (root mode AcceptEdits→Auto mid-test) uses a shared mode cell (`ModeCell` or a
   closure over its own cell) written mid-test; `rig_with`/`team_rig_with` (`seam.rs:265-285`,
   `:1375-1399`), `tests/core_common/pipeline.rs` Options/Rig, `agent_pipeline.rs` `rig_for_spawns`
   (:654) and the `tree()` helper in `tree.rs` tests (:735; callers at :1981-:2116) take root
   tools, warn sink and optional teams/runner as parameters up front (`team_rig_with` passes them
   into `rig_with`).
4. Run the full check set from `rust/` (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test`, rustdoc) and confirm `rg 'too_many_arguments'` no longer lists `spawn.rs`,
   `models.rs`, `child_runner.rs` or `statusline/mod.rs`.

## Files to Modify

- `rust/fontaine-sdk/src/agents/tree.rs`, `agents/spawn.rs`, `agents/tools.rs`
- `rust/fontaine-sdk/src/core/gate.rs`, `core/agent.rs`, `core/agent/{setup,build,messaging,afk,rewind,models,goal}.rs`
- `rust/fontaine-sdk/src/core/child_runner.rs`, `core/statusline/mod.rs`
- Test construction sites: `core/{questions,permissions,steering,export}.rs`, `core/gate/usage.rs`,
  `rust/fontaine-sdk/tests/{seam,agent_pipeline,core_choke_point,agent_resume,activity,teams}.rs`,
  `tests/core_common/pipeline.rs`
- `rust/fontaine-tui/src/ui/{mod,remote,test_support}.rs`
- `rust/fontaine-evals/src/none.rs`

## Trade-offs

- **Late wiring for teams, lifecycle and runner vs. everything up front.** The issue asks for all
  collaborators up front with a `Weak` only for the runner. `TeamGate` and `SubagentGate` hold
  `Arc<SessionState>`, which holds the tree, so building them first would mean giving them a
  `Weak<SessionState>` or a late-set state, moving the same "not wired yet" problem into the hook
  gates (where a missed upgrade silently skips a hook — worse than today). One `OnceLock`, set
  once, read with `expect`, removes the silent-difference failure mode the issue is about while
  keeping the cycle where it already is.
- **Free functions to methods vs. a context struct passed by reference.** Methods on a cloneable
  `Spawner` read the same as today's calls and let the tools hold one field; the tree and ledger
  stay public fields so callers that only need the tree keep using it directly.

## Decisions

- Implementation: the `wire_session` call sits in a `setup::wire_session(&tree, &gates, &runner)` helper that `AgentRuntime::new` calls, because inlining it pushed `new` past the crate's `too_many_lines` limit; the order (right after `subagent_support`, before `build_agent`) is as designed.
- Implementation: `setup::agent_tree` returns a `TreeParts { tree, mode, tool_server }` and `permission_pipeline` returns the teams and lifecycle gate in `HookStages`, which `gates` carries as `Gates { teams, subagents }`; `Gates` is what `wire_session` reads.
- Implementation: `Spawner` methods are plain `impl Spawner` blocks in `spawn.rs`, and `RETIRED` stays a module-level constant rather than an associated one, so `core/export.rs` keeps `spawn::RETIRED`.
- Implementation: the test rigs gained `Options::root_tools` (`tests/core_common/pipeline.rs`) and a `RigParts` builder input in `tests/seam.rs` so root tools, warn sink and teams are passed up front; `seam.rs` keeps the root mode in a shared `Arc<Mutex<Ladder>>` that the mid-test mode change writes.

## Documentation

None: no user-visible behavior, config or CLI changes, and `docs/` does not describe these internal
types. `CHANGELOG.md` gets an internal-refactor line at PR time.

## Testing Strategy

This is a behavior-preserving refactor; the existing suites are the main guard: `tree.rs` unit tests,
`spawn.rs`-driven integration tests (`tests/seam.rs`, `tests/teams.rs`, `tests/agent_resume.rs`),
`statusline` unit tests, `tests/activity.rs`, and the core pipeline tests. New unit tests in `tree.rs`:

- A tree built with `late_session_wiring()` panics when `teams()` is read before `wire_session`
  (`#[should_panic]`), and returns the wired teams after it.
- A second `wire_session` call panics.
- A tree built without `session`/`late_session_wiring` reports no teams, `NoLifecycle` behavior and
  no runner (the old unwired defaults, which test trees rely on).
- The root posture follows the mode cell: changing the cell passed to both `StateParams` and
  `root_mode_source` changes `root_posture_now()` (replaces the `set_root_mode` coverage at
  `tree.rs:904`/`:920`).

New `seam.rs` test for `Remind::No`: teams on, no wake hold, a claimable task on an owner's board;
call `kill_agent(id, Remind::No)` directly and assert no `Reminder` reaches the owner or the root,
and contrast with `Remind::Yes`, which does produce one. (The only AFK-stop test,
`tests/teams.rs:356`, never checks reminders.) `statusline`: the existing payload JSON
tests keep their assertions on the serialized fields (model id/display name, workspace,
context percentage, cost, effort), now built through the new constructors.

## Open Questions

None.
