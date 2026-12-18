# Extract UsageAccounting from SessionState Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/936

## Overview

`SessionState` (`rust/fontaine-sdk/src/core/gate.rs:414`) has about 50 fields and 130 methods
spanning ten concerns. Issue #936 asks to split it into cohesive sub-structs, **one sub-struct
per PR**. This plan is the first of those PRs: it extracts the usage concern (the usage ledger,
the usage pause, the wait bounds and the guardian's quota source) into a `UsageAccounting`
struct that `SessionState` holds as a public `usage` field. It also replaces the usage-recording
parameter lists (`record_usage_split` / `record_usage_answered`, 7–8 positional arguments under
`#[allow(clippy::too_many_arguments)]`, with easily swapped `bool, bool` pairs) and their five
public wrappers with one `UsageRecord` value and a single `UsageAccounting::record`. This is a
pure refactor: no behaviour change. The issue stays open for the remaining extractions
(`AfkControl`, `SkillGrants`, `RetryBook`, `HookContextQueue`, …).

## Current State

In `gate.rs` (line numbers as of `main` at 5c7b519a):

- Fields of `SessionState` (:414-475) for this concern: `usage_pause: UsagePause` (:428),
  `usage_wait: RwLock<UsageWait>` (:429), `guardian_quota: RwLock<Option<Arc<dyn QuotaSource>>>`
  (:431), `usage: UsageLedger` (:457). Initialized in `new` (:477-548).
- Types already in `gate.rs` for this concern: `UsageWait` (:381), `UsagePauseEnded` (:392, with
  `Display` and `Error`), and the free fn `spend_of` (:1887, also used by
  `tests/agent_pipeline.rs:443` as `fontaine_sdk::core::gate::spend_of`).
- Methods:
  - Pause and gates: `usage_pause` (:976), `wire_usage_pause` (:982, needs `self: &Arc<Self>` and
    `agents.set_pause_clock`), `record_usage_event` (:993, appends ledger records and audit
    entries), `set_guardian_quota` / `guardian_quota` (:1050/:1054), `set_usage_wait` /
    `usage_wait` (:1059/:1063), `usage_deadline` (:1069, reads `afk_on`), `pause_for_usage`
    (:1079, uses the approver via `offer_usage_choice`), `adapt_usage_pause_to_mode` (:1101,
    called from `switch_mode`), `offer_usage_choice` (:1119), `usage_gate` (:1138),
    `usage_gate_idle` (:1148), `usage_gate_for` (:1155), `ended` (:1167).
  - Recording: `record_usage` (:1333), `record_usage_split` (:1348), `record_usage_answered`
    (:1373, private; records in the ledger, debits the agent tree, notes a success on the pause
    when `answered && !served.model.is_empty()`), `usage_ledger` (:1395),
    `add_guardian_usage` (:1400), `add_guardian_adjudication` (:1421, passes
    `answered = sent_request && answered`), `add_guardian_usage_answered` (:1444, `sent = true`),
    `guardian_usage` (:1465), `add_goal_usage` (:1472, `ROOT_AGENT`, `sent = true`),
    `goal_usage` (:1486), `subagent_usage` (:1491).
- Every wrapper reduces to one ledger entry with these inputs: `source`, `agent`, `usage`,
  `writes` (only `record_usage_split` passes `Some`), `sent`, `answered`, `served`, `basis`. In
  every path, the pause is told of a success only when the request was sent, the provider
  answered and the model is known: `record_usage` / `record_usage_split` pass `answered = sent`,
  `add_guardian_adjudication` passes `sent && answered`, and the other two pass `sent = true`.
- Callers (by `rg`): production in `core/turn.rs:957`, `core/permissions/screen.rs`
  (:223, :268, :282, :354), `core/agent/{goal,advisor,afk,setup,build,models}.rs`, `run.rs`,
  `events.rs:328`, `fontaine/src/claude_compat/translate.rs:437`, `fontaine-tui/src/lib.rs:521`,
  `fontaine-tui/src/ui/{mod,turn}.rs`, `fontaine-tui/src/ui/commands/{reports,auto_mode_setup}.rs`;
  tests in `fontaine-sdk/tests/{agent_pipeline,usage_pause,usage_pause_turn,side_question,billing,
  model_roles_runtime,goal,permissions_auto,permissions_screen}.rs` and
  `fontaine-tui/src/ui/tests.rs`.
- `core::gate` is reachable as `fontaine_sdk::core::gate` but is not part of the documented
  crate-root surface (`lib.rs` re-exports neither `SessionState` nor the usage types).

## Design

### Module layout

`gate.rs` stays the module root and gains a child module, `rust/fontaine-sdk/src/core/gate/usage.rs`,
declared `mod usage;` with `pub use usage::{UsageAccounting, UsageRecord, UsagePauseEnded, UsageWait, spend_of};`
so every existing `core::gate::UsageWait` / `UsagePauseEnded` / `spend_of` path keeps working.
`UsageWait`, `UsagePauseEnded` (with its `Display` / `Error` impls) and `spend_of` move into it.

### `UsageAccounting`

```rust
pub struct UsageAccounting {
    ledger: UsageLedger,
    pause: UsagePause,
    wait: RwLock<UsageWait>,
    /// Where the guardian's account reads its own usage figures, for a pause on that account.
    guardian_quota: RwLock<Option<Arc<dyn QuotaSource>>>,
    /// Debited for every recorded call.
    agents: Arc<AgentTree>,
}
```

`SessionState::new` binds `let usage = UsageAccounting::new(params.agents.clone());` before the struct
literal (which moves `params.agents`). `SessionState` holds it as
`pub usage: UsageAccounting` (the old private `usage: UsageLedger` field is replaced).

Methods, each with the body of the `SessionState` method it replaces:

| New (`state.usage.…`) | Replaces (`state.…`) |
|---|---|
| `record(UsageRecord)` | `record_usage`, `record_usage_split`, `record_usage_answered`, `add_guardian_usage`, `add_guardian_adjudication`, `add_guardian_usage_answered`, `add_goal_usage` |
| `pub(super) fn new(agents: Arc<AgentTree>) -> Self` | the four field initialisers in `SessionState::new` |
| `ledger() -> &UsageLedger` | `usage_ledger()`; `guardian_usage()`, `goal_usage()`, `subagent_usage()` become `ledger().bucket(UsageSource::Guardian)` etc. |
| `pause() -> &UsagePause` | `usage_pause()` |
| `set_wait` / `wait` | `set_usage_wait` / `usage_wait` |
| `set_guardian_quota` / `guardian_quota` | same names on `SessionState` |
| `gate()`, `gate_idle()`, `gate_for(account)` | `usage_gate`, `usage_gate_idle`, `usage_gate_for` |
| `pub(super) ended(PauseEnd)` | private `SessionState::ended` (`pause_for_usage` still calls it) |
| `deadline(afk_on: bool)` (`pub(super)`) | private `usage_deadline` (AFK is passed in, so the struct does not reach back into the mode) |

What stays on `SessionState`, because it crosses concerns (approver, mode, ledger records, the
`Arc<Self>` observer): `wire_usage_pause`, `record_usage_event`, `pause_for_usage`,
`adapt_usage_pause_to_mode`, `offer_usage_choice`. Except `record_usage_event`, whose body is unchanged, their bodies change only to reach the pause,
wait and gates through `self.usage`.

### `UsageRecord`

```rust
/// One model call, as the session records it.
pub struct UsageRecord<'a> {
    pub source: UsageSource,
    pub agent: &'a str,
    pub usage: &'a Usage,
    /// Cache writes split by lifetime, when the reply reported them.
    pub writes: Option<CacheWrites>,
    /// False for a record that stands for no request.
    pub sent: bool,
    /// False when the request failed without an answer from the provider.
    pub answered: bool,
    pub served: &'a Served,
    pub basis: CostBasis,
}

impl<'a> UsageRecord<'a> {
    /// A sent, answered request with no split cache writes.
    pub fn new(source: UsageSource, agent: &'a str, usage: &'a Usage, served: &'a Served, basis: CostBasis) -> Self;
    pub fn writes(self, writes: Option<CacheWrites>) -> Self;
    pub fn sent(self, sent: bool) -> Self;
    pub fn answered(self, answered: bool) -> Self;
}
```

Fields are public (it is a plain value, and the issue names it as such); the constructor and
the three named setters are what call sites use, so no call site passes a bare `bool` in a
position. `record` does exactly what `record_usage_answered` did, with the success condition
written as `record.sent && record.answered && !record.served.model.is_empty()`. That one rule
matches every old wrapper (see Current State), so `add_guardian_adjudication`'s explicit
`sent && answered` and `record_usage_split`'s `answered = sent` both fold into it.

Call-site translations:

- `record_usage(src, a, u, sent, s, b)` → `record(UsageRecord::new(src, a, u, s, b).sent(sent))`
- `record_usage_split(src, a, u, w, sent, s, b)` → `… .writes(w).sent(sent)`
- `add_guardian_usage(a, u, sent, s, b)` → `UsageRecord::new(UsageSource::Guardian, a, u, s, b).sent(sent)`
- `add_guardian_adjudication(a, u, sent, ans, s, b)` → `… Guardian … .sent(sent).answered(ans)`
- `add_guardian_usage_answered(a, u, ans, s, b)` → `… Guardian … .answered(ans)`
- `add_goal_usage(u, ans, s, b)` → `UsageRecord::new(UsageSource::Goal, ROOT_AGENT, u, s, b).answered(ans)`

The `#[allow(clippy::too_many_arguments)]` attributes go away with the methods that carried them.

### Locks

No lock changes kind: `wait` and `guardian_quota` keep `read`/`write` (panic on poison; they
bound a wait and route a probe), and `UsageLedger` keeps its own `lock` (a spend tally). Each
lock still covers the same data, so the poison policy stays as it was.

## Implementation Steps

1. Create `rust/fontaine-sdk/src/core/gate/usage.rs`. Move `UsageWait`, `UsagePauseEnded` (and
   impls) and `spend_of` into it, along with its unit test
   `spend_of_counts_the_tokens_of_a_call_with_no_price_as_unpriced` (from gate.rs's test module),
   and add `UsageRecord` and `UsageAccounting` with the methods in
   the table. Declare `mod usage;` and the `pub use` in `gate.rs`; trim the imports that
   become unused.
2. In `SessionState`: replace the four fields with `pub usage: UsageAccounting`, bound as `let usage = UsageAccounting::new(params.agents.clone());` before the struct literal in `new`. Delete the
   moved methods. Rewrite `wire_usage_pause`, `pause_for_usage`, `adapt_usage_pause_to_mode`
   and `offer_usage_choice` to reach the pause, wait and gates through
   `self.usage`.
3. Update every production caller listed in Current State (SDK `core/`, `run.rs`, `events.rs`,
   the `fontaine` bin, the TUI) to the new paths.
4. Update the test callers (`fontaine-sdk/tests/*.rs`, `fontaine-tui/src/ui/tests.rs`). Only
   call paths change; assertions stay as they are.
5. Add the unit tests below to `usage.rs`, next to the moved `spend_of` test.
6. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`,
   `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`, and the Windows clippy check
   from `rust/`. Run `git diff --color-moved` and confirm `UsageWait`, `UsagePauseEnded` and
   `spend_of` show as moved blocks, not edits.

## Files to Modify

- `rust/fontaine-sdk/src/core/gate.rs`
- `rust/fontaine-sdk/src/core/gate/usage.rs` (new)
- `rust/fontaine-sdk/src/core/turn.rs`, `core/permissions/screen.rs`,
  `core/agent/{goal,advisor,afk,setup,build,models}.rs`, `run.rs`, `events.rs`
- `rust/fontaine/src/claude_compat/translate.rs`
- `rust/fontaine-tui/src/lib.rs`, `src/ui/{mod,turn,tests}.rs`,
  `src/ui/commands/{reports,auto_mode_setup}.rs`
- `rust/fontaine-sdk/tests/{agent_pipeline,usage_pause,usage_pause_turn,side_question,billing,model_roles_runtime,goal,permissions_auto,permissions_screen}.rs`

(The implementer confirms the full list with `rg` for each removed method name; a missed caller
is a compile error.)

## Trade-offs

- **One sub-struct now, not all of them.** The issue asks for one extraction per PR, so each
  stays reviewable and mechanical. Usage goes first because the issue's signature smell lives
  there, and because it is the largest group (about 25 methods).
- **`UsageAccounting` holds `Arc<AgentTree>`** rather than `record` taking the tree as an
  argument: every record debits the tree, so passing it at every call would bring the
  long-argument problem back. The tree is already shared by `Arc`.
- **Cross-concern orchestration stays on `SessionState`**: `pause_for_usage` needs the approver
  and the mode, and `wire_usage_pause` needs `Arc<SessionState>` to append ledger records. Moving
  them would re-couple the concerns the split separates.
- **A `UsageRecord` value with setters** rather than several named constructors
  (`UsageRecord::guardian(..)`, `::goal(..)`): a new source needs no new constructor.

## Decisions

None.

## Documentation

`core::gate` is not part of the documented crate-root surface, and `docs/` does not
mention these methods. `CHANGELOG.md` gets a `### Changed` **Breaking:** entry under Unreleased naming #936, the
removed `SessionState` methods (`core::gate` is pub) and their `state.usage.…` / `UsageRecord`
replacements.

## Testing Strategy

The existing gate, usage-pause, billing, goal, screen and side-question tests cover the behaviour
and must pass unchanged apart from call paths; `tests/agent_pipeline.rs` and `tests/model_roles_runtime.rs` pin `record`'s bookkeeping (source bucket, `by_model`, agent debit). New unit tests in `usage.rs`, against a
`UsageAccounting` built over a fresh `AgentTree`:

- `#[tokio::test(start_paused = true)]`, with the tree built by `AgentTree::new(Limits::default(), 1)`
  and records naming `ROOT_AGENT`. Engage a pause on account `a`, sleep past
  `FIRST_PROBE_INTERVAL`, then `admit_for("a")` and `detach()` the token so the probe stays
  `Claimed` (dropping the token resets it). A record with `sent(false)` and one with `answered(false)`
  each leave `pause().is_paused()` true (a negative record never calls
  `note_success`, so no re-claim is needed); then a sent, answered record for `a/m` ends the pause
  as a success, which proves the claim survived, since `note_success` only ends a pause whose probe is claimed. In a separate engage-and-claim cycle on account `""`, a sent, answered record with
  an empty `served.model` leaves that pause in force. See `tests/usage_pause_turn.rs:239-242` and
  `tests/agent_pipeline.rs:1801-1806`. This pins the folded success rule, the one place the refactor
  rewrites logic rather than moving it.

No manual verification: there is no behaviour change, and everything is reachable from unit
and integration tests.

## Open Questions

None.
