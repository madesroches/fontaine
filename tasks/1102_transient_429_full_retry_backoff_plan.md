# Full [retry] Backoff for a Transient 429 with No Entry Left Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1102

## Overview

A worker subagent died on a transient provider 429 and had to be re-spawned by hand. Retrying a
transient failure already exists; the gap is the budget. `drive` cuts every fall-through failure
to the short quota budget (2 retries, 10 s of waiting in total) — right while a model list has a
next entry to move to, wrong when it has none: a single-entry list, or the last entry of a spent
list, gives up after ~1.5 s of backoff where the configured `[retry]` policy would have waited a
per-minute rate limit out. The fix is to keep the short budget only for the attempts that are
about to move on, and let the configured policy apply once there is no entry left to move to.

## Current State

- `core/retry.rs:8-9` — `QUOTA_MAX_RETRIES = 2`, `QUOTA_MAX_TOTAL_DELAY = 10s`;
  `for_quota()` (`:46`) is `max_retries` and `max_total_delay` min'd against them.
- `core/turn.rs:864-866` — `drive` picks the budget with no knowledge of the list:
  `let active = if falls_through(&error) { policy.for_quota() } else { policy };`, then retries
  the same agent (same list entry) until `attempt >= active.max_retries` or `next_delay` returns
  `None`, and returns `TurnOutcome::Failed` carrying `unusable: Some(why)` (`:888-903`).
- The list walk lives in each caller, after `drive` returns: the root in `run.rs:304-348`
  (`run_one` keeps a `Tried`, calls `runtime.fall_through(class, why, &mut tried)` at `:309` and
  `run_attempt` again), the terminal UI in `fontaine-tui/src/ui/turn.rs:1212-1275`, a subagent in
  `core/child_runner.rs:1211-1275` (`fall_through_child` at `:1318`). None of them tells `drive`
  whether another entry exists, so a list of one — or the last entry of a spent list — retries on
  the short budget and then fails with the raw error.
- Only retryable failures spend any budget (`retryable`, `turn.rs:545`, is rig's
  `is_retryable`): 408/425/429 and 5xx, plus a transient envelope code. `retryable_status` in
  `rig-http` makes 402, 401, 403 and 404 non-retryable, so the budget only ever matters for a 429,
  a 529 or a status-less rate-limit code — exactly the transient throttle the issue names. A spent
  usage window (a `WINDOW_CODES` code or a `Retry-After` above 5 minutes,
  `core/usage_limit.rs`) already sets `usage_limit` at `:861` and short-circuits the retries.
- `Tried` (`core/model_roles.rs:403-420`) offers `note` and `order` (which notes and mutates);
  there is no query for "what is left" and no method on `AgentRuntime`
  (`core/agent/models.rs:487` has `fall_through_spent`) or `RunShared`
  (`core/child_runner.rs:615` has `list`) that answers "does this list have another entry to try".
- Tests that pin today's 3-attempt budget and change with this: `tests/turn_recovery.rs:491`,
  `tests/usage_pause_turn.rs:122`, `tests/usage_limit_headless.rs:134` (all single-model) and
  `tests/model_roles.rs:98` (two-entry, both 429: the second entry's 3 requests become the full
  policy's).

## Design

### 1. The hint travels from the caller that owns the list

`drive` retries one entry; the caller owns the chain and the `Tried` set. So the caller answers,
as a boolean on `TurnParams` (`turn.rs:224`) and `Drive` (`turn.rs:462`):

```rust
/// Whether the model list this agent runs on has another entry this request has not tried.
/// A failure a list moves on from then gets the short quota budget, so the list moves quickly;
/// without an entry left (a single model, or the last entry) the configured `[retry]` policy
/// applies in full, so a transient throttle is waited out instead of ending the turn.
pub can_fall_through: bool,
```

`drive`'s choice (`turn.rs:864`):

```rust
let active = if falls_through(&error) && params.can_fall_through {
    policy.for_quota()
} else {
    policy
};
```

Nothing else in `drive` changes: the notice, `attempt`, `waited`, the usage-window short-circuit
and the `TurnFailure` it returns are the same code. Each `drive` call is one entry, so the
configured policy starts fresh on the entry a fall-through moved to.

### 2. Who computes it

`Tried` gains the query, and `order` keeps its noting behaviour on top of it
(`core/model_roles.rs:403`):

```rust
impl Tried {
    /// The entries of `chain` a failure on `failed` may still move to, in the order to try them.
    pub fn remaining(&self, chain: &ModelChain, failed: usize) -> Vec<usize> {
        chain
            .fall_through_order(failed)
            .into_iter()
            .filter(|index| !self.0.contains(index))
            .collect()
    }

    /// The order to try after `failed` failed, without the entries already tried.
    pub fn order(&mut self, chain: &ModelChain, failed: usize) -> Vec<usize> {
        self.note(failed);
        self.remaining(chain, failed)
    }
}
```

(`fall_through_order` never yields `failed`, so noting it first changes nothing about the result;
`order` stays byte-for-byte the same walk.)

Two thin answerers, one per owner of a list:

- `core/agent/models.rs`, beside `fall_through_spent` (`:487`):
  ```rust
  /// Whether the main list has an entry this request has not tried that a failure could move to.
  pub fn can_fall_through(&self, tried: &Tried) -> bool {
      let list = &self.models.main_chain;
      !tried.remaining(list, list.active()).is_empty()
  }
  ```
- `core/child_runner.rs`, on `RunShared` beside `list` (`:615`):
  ```rust
  /// Whether the list the child is on has an entry its request has not tried yet.
  fn can_fall_through(&self, tried: &Tried) -> bool {
      self.list().is_some_and(|list| {
          !tried
              .remaining(&list.chain, list.index.load(Ordering::Acquire))
              .is_empty()
      })
  }
  ```

A child with no list (`ModelSpec::Model`, a lone reference) answers `false` — it has nothing to
move to; a child on `$main` answers from the main chain with `settles: false`, which is the same
list it walks for itself; a child moved to the `fallback` role answers from that chain.

### 3. The three callers pass it

- Root: `run_attempt` (`run.rs:368`) takes `can_fall_through: bool` and puts it on `TurnParams`.
  Its three call sites in `run_one` (`:306`, `:330`, `:345`) pass
  `runtime.can_fall_through(&tried)` — the `:330` one right after `tried = Tried::default()`, so a
  request that goes again after a usage-window wait is measured afresh.
- Subagent: the `Drive` literal at `child_runner.rs:1198` passes `shared.can_fall_through(&tried)`.
- Terminal UI: `attempt` (`fontaine-tui/src/ui/turn.rs:1337`) takes `can_fall_through: bool` and
  puts it on its `TurnParams` (`:1467`); its four call sites in `turn_scoped` (`:1213`, `:1223`,
  `:1239`, `:1263`) pass `runtime.can_fall_through(&tried)`, with `let mut tried = Tried::default()`
  moved above the first one (`:1215` today).

The remaining `TurnParams` / `Drive` literals — 30 in `rust/fontaine-sdk/tests/*` and the two in
`rust/fontaine-sdk/tests/audit_telemetry.rs` and `billing.rs` that build a `Drive` — all run
against a one-entry chain and take `can_fall_through: false`.

### 4. What does not change

- A spent usage window: still no retry at all, still the pause path in `run.rs`, the child runner
  and the TUI.
- `for_quota` and its constants: the short budget stays exactly 2 retries / 10 s, now applied only
  while there is an entry to move to. `docs/configuration.md`'s `[retry]` scope (user file and
  `--settings`) and every key are unchanged.
- The retry notice line, `model_fell_through` records, fall-through notices and the
  `every model in <role> failed` suffix.

## Implementation Steps

1. `core/model_roles.rs`: add `Tried::remaining`, express `order` through it, and add a unit test
   beside the existing `Tried` tests.
2. `core/agent/models.rs`: add `AgentRuntime::can_fall_through(&self, tried: &Tried) -> bool`.
3. `core/child_runner.rs`: add `RunShared::can_fall_through`; pass it on the `Drive` literal at
   `:1198`.
4. `core/turn.rs`: add `can_fall_through: bool` to `TurnParams` (`:224`) and `Drive` (`:462`),
   thread `params.can_fall_through` through `run_turn`'s `Drive` literal (`:344`) and the one
   `drive` rebuilds per attempt (`:815`), and gate `for_quota()` on it at `:864`. Update the
   comment above the choice.
5. `core/retry.rs`: doc comments on `QUOTA_MAX_RETRIES`, `QUOTA_MAX_TOTAL_DELAY` and `for_quota`
   say "while a model list has an entry to move to".
6. `run.rs`: `run_attempt` takes `can_fall_through: bool` and puts it on its `TurnParams`; the
   three call sites in `run_one` compute it from `runtime.can_fall_through(&tried)`.
7. `fontaine-tui/src/ui/turn.rs`: `attempt` takes `can_fall_through: bool`, `turn_scoped` passes
   it at its four call sites, and `tried` is created before the first attempt.
8. Update the `TurnParams` / `Drive` literals in the 20 `rust/fontaine-sdk/tests/*` files (see
   Files to Modify), `rust/fontaine-sdk/src/run.rs` and the TUI.
9. Tests (below), docs (below), then one dated line at the end of `### Providers` in
   `tasks/fontaine_harness_plan.md`.

## Files to Modify

- `rust/fontaine-sdk/src/core/turn.rs`, `core/retry.rs`, `core/model_roles.rs`,
  `core/child_runner.rs`, `core/agent/models.rs`
- `rust/fontaine-sdk/src/run.rs`
- `rust/fontaine-tui/src/ui/turn.rs`
- `docs/configuration.md`
- `tasks/fontaine_harness_plan.md` (one Decisions line)
- Test call-site updates: `rust/fontaine-sdk/tests/{account_session,afk,agent_pipeline,agent_reply,agent_resume,audit_telemetry,billing,effort,max_tokens,memory,multimodal,native_search,native_tool_search,output_styles,prefix_stability,rewind,teams,tool_search,turn_recovery,usage_pause_turn}.rs`
- Tests changed or added: `rust/fontaine-sdk/tests/turn_recovery.rs`,
  `rust/fontaine-sdk/tests/usage_pause_turn.rs`,
  `rust/fontaine-sdk/tests/model_roles_runtime.rs`, `rust/fontaine/tests/model_roles.rs`,
  `rust/fontaine/tests/usage_limit_headless.rs`, `rust/fontaine-sdk/src/core/model_roles.rs`

## Trade-offs

- **A boolean on `TurnParams` / `Drive`, not a closure `drive` re-queries per retry.** A shared
  role chain can be settled by another subagent while this one retries, so a live query would be
  marginally more current. But the hint only chooses a wait length: after the budget the
  fall-through walk re-reads the chain (`fall_through_order` puts a freshly settled entry first),
  so a stale `true` or `false` costs at most one entry's retries and never a wrong outcome. A
  `Fn() -> bool` also cannot be `Copy` on the per-attempt `Drive` rebuild, which the current
  struct literal relies on.
- **The hint is answered from those entries the chain has not tried, not from an entry that can
  serve.** Knowing whether the next entry actually resolves needs an async resolve, and an entry
  that cannot serve never spends a budget anyway (401/403/404 are not retryable). Under an
  explicit `--max-budget-usd` an unpriced next entry answers `true` though the walk will skip it:
  with a next entry the short budget is the conservative direction anyway, and the walk still
  skips it.
- **No new config key and no change to `QUOTA_MAX_RETRIES`.** A single-model session now follows
  the same `[retry]` policy its 5xx and transport failures already follow; a user who wants less
  waiting lowers `max_retries` or `max_total_delay_secs`. Separately tuning the quota budget was
  rejected as a key nobody asked for.
- **The hint lives on `TurnParams` rather than on `SessionState`.** The chain belongs to
  `AgentRuntime` (root, TUI) and to the child's `ChildList`, not to the state they share; putting
  it on the state would give every agent the root's answer.

## Decisions

- Accepted: the hint is computed once per run (`run_attempt` / `drive` call), not re-queried per
  retry; a concurrent settle on a shared role chain is picked up by the walk after the budget.
- Accepted: an entry an explicit `--max-budget-usd` will skip as unpriced still counts as a next
  entry for the hint.

## Documentation

- `docs/configuration.md` §`[retry]` (`:1275-1281`): the sentence that a 402, 429 or 529 gets at
  most 2 retries and at most 10 seconds of waiting in total becomes conditional — while the model
  list has another entry to move to; on the last entry (a list with nothing left, or a single
  model) the policy above applies in full before the turn fails; a spent usage window is still not
  retried at all.
- `docs/configuration.md` §"Falling through to the next entry" (`:718-745`): the opening paragraph's
  "persists past the retries on the same model" gains that the retries on the last entry are the
  full `[retry]` policy, so a spent list waits a transient throttle out before it fails with
  `every model in <role> failed`.
- `tasks/fontaine_harness_plan.md`, end of `### Providers`: one dated line recording that the short
  quota budget applies only while a list has an entry to move to, with the reason (Claude Code
  keeps one retry policy for the same model; the short budget is ours, so a multi-entry list still
  switches quickly).

## Testing Strategy

Unit (`core/model_roles.rs`):

- `Tried::remaining` on a two-entry chain: one entry left before anything is noted, none once the
  other entry is noted; a one-entry chain never has one; a shared chain whose active entry moved
  offers the moved-to entry first.

Unit (`rust/fontaine-sdk/tests/model_roles_runtime.rs`):

- `AgentRuntime::can_fall_through`: true on a two-entry `main` list before any fall-through, false
  after `fall_through` moved to the second entry with the same `Tried`, and false for a lone
  `[model] model` — the walk's existing `Tried` threading pins the rest.

Integration, `rust/fontaine-sdk/tests/turn_recovery.rs` (scripted mock model, no network):

- `a_quota_failure_gets_fewer_retries_and_still_falls_through` keeps pinning 3 requests for a list
  with a next entry: its `run` helper gains the hint and this test passes `true`.
- New `a_throttle_with_no_entry_left_retries_on_the_configured_policy`: `can_fall_through: false`,
  `FAST_RETRY`, four `error_turn(429)` then `answer_turn("done")` — the turn answers, the mock saw
  5 requests (past the 3 the short budget allowed), and the recorded warnings read `retry 1 of 4`
  through `retry 4 of 4`.

Integration, `rust/fontaine-sdk/tests/usage_pause_turn.rs`:

- `a_throttle_is_still_retried_and_is_not_a_usage_limit`: five refusals, 5 requests ("the
  configured policy: the first attempt and four retries"), `usage_limit == None` — a single-entry
  chain has nothing to fall through to.
- New `a_throttle_with_a_long_retry_after_is_a_window_and_is_not_retried`: a 429 whose body is
  `THROTTLE` and which carries `Retry-After: 3600` — one request, `usage_limit.is_some()`,
  `falls_through()` still true; the budget change must not reach a spent window.

Integration, `rust/fontaine/tests/model_roles.rs` (the `Endpoint` harness, `fontaine -p`):

- `a_spent_list_fails_the_turn_naming_the_role` (two entries, both 429) gains
  `[retry] max_retries = 3`, `base_delay_ms = 1`, `max_delay_secs = 1`: the first entry makes 3
  requests (its notices say `retry 1 of 2`, `retry 2 of 2`), the last entry makes 4 (`retry 1 of 3`
  through `retry 3 of 3`), exit code 1, and the result's error carries the provider's 429 text and
  `every model in main failed`.
- New `a_single_entry_list_waits_out_a_throttle_on_the_configured_policy`: `main = ["quota/q1"]`,
  `[retry] max_retries = 4`, `base_delay_ms = 1`, `max_delay_secs = 1`, the endpoint answering 429
  four times then text — exit code 0 with the text, 5 requests, notices `retry 1 of 4` through
  `retry 4 of 4`.
- New `a_worker_on_a_single_entry_role_survives_a_throttle`: the root on `ok/o1` spawns a worker
  whose role is `coding = ["quota/q1"]`; the `quota` endpoint answers 429 four times and then the
  worker's answer — the root's `job_output` carries the answer, and the `quota` endpoint saw 5
  requests. This is the reported bug, a subagent dying on a transient 429.

Integration, `rust/fontaine/tests/usage_limit_headless.rs`:

- `a_throttle_is_retried_and_ends_as_an_ordinary_failure`: a single model (no list) now spends the
  configured policy — `[retry] base_delay_ms = 1`, `max_delay_secs = 1` in the sandbox's user
  config to keep the test quick, 5 requests, `error_during_execution` with no `usage_limit`.

## Manual Verification

None: every behavior above is reachable from a test with a constructed config and a scripted
endpoint, so none of it is left to hand checking.
