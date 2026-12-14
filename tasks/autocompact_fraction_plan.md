# Auto-compact at a Fraction of the Window Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/919

## Overview

Make the default threshold for automatic compaction a fraction of the model's input limit
instead of the limit minus rig-memory's fixed 16,384-token reserve. Models whose context window
is at least 1,000,000 tokens compact at 50% of their input limit. All other models compact at 75%. On large windows today
the trigger fires near the limit (~98% at 1M), so every late request is expensive and runs where
model quality has already dropped. `[context] autocompact_window` still wins when it is lower.
The trigger check and `/context` will share one computation.

## Current State

- `rust/fontaine-sdk/src/core/session.rs`
  - `Session::over_threshold` (l. 511) computes
    `fitted_policy(&self.policy, spec.context_window).over_threshold(tokens, spec) || autocompact_window.is_some_and(|w| tokens > w)`.
    rig-memory 0.46's `CompactionPolicy::over_threshold` compares against
    `spec.input_limit() - reserve`, where `input_limit` is the min of `max_input_tokens` and
    `context_window`.
  - `Session::autocompact_at` (l. 518) computes `context_window - reserve`, capped by
    `autocompact_window`. It uses `context_window` only, so it can disagree with the check above
    when `max_input_tokens < context_window`.
  - `Session::reserve` (l. 531) exposes the fitted reserve. Its only callers are `/context` and
    one test.
  - `compact_via` (l. 642) skips a threshold compaction early when
    `spec.context_window.is_none() && self.autocompact_window.is_none()`. It then calls
    `self.over_threshold`.
  - `fitted_policy` (l. 1180) caps the reserve and `summary_tokens` at a quarter of a window
    below 2 × (16,384 + 32,000). That is where today's 3/4 rule below 65,536 comes from. The
    summarizer's request sizing also uses the fitted limits (rig's `Summarizer::request`:
    `room = limit - reserve`, at least half the limit), and that stays as it is.
  - `set_autocompact_window` (l. 496) caps `keep_recent` and `summary_tokens` at a quarter of
    the configured window.
- `rust/fontaine-sdk/src/core/context.rs`: `ContextUsage { window, autocompact_at, configured, reserve, .. }`.
- `rust/fontaine-sdk/src/core/agent.rs:1377` `context_usage` fills `autocompact_at` and
  `reserve` from the session.
- `rust/fontaine-tui/src/reports.rs:1016-1040` renders `auto-compacts when messages pass ~X (window minus a R reserve)`,
  or `([context] autocompact_window)` when the configured value is the lower one. Tests are at
  l. 1659 and l. 1997-2056.
- Tests: `rust/fontaine-sdk/tests/ledger.rs:496`
  (`the_autocompact_trigger_is_the_lower_of_the_reserve_and_the_configured_window`) and the
  `session.rs` unit tests (l. 1208, l. 1247).
- Docs: `docs/configuration.md` l. 473 (Ollama: "three quarters of a window under about 57k")
  and l. 1168-1170 (`[context]` table and text), `docs/tui.md` l. 892-903 (Context),
  `docs/headless.md` l. 171, `docs/architecture.md` l. 204.

Compaction never leaves a conversation above the new trigger. After a threshold compaction
the conversation holds at most the kept tail, min(`keep_recent` 20,000, input_limit/4) (rig
`CompactionPolicy::keep`), plus a summary of at most min(`summary_tokens` 32,000, room/2) with
room = max(limit − reserve, limit/2) (rig `Summarizer::request`). That is under 0.75 × limit,
and at most 52,000 tokens, which is under 50% of any limit of 104,000 or more. The 50% rule is
keyed to the context window, so a ≥ 1M window can have a smaller input limit; `window_trigger`
uses 50% only when the input limit is also at least 104,000. So no new compaction loop is possible.

## Design

### One trigger computation

In `session.rs`:

```rust
/// Context windows from this size up compact at half the input limit; smaller ones at three quarters.
const LARGE_WINDOW: u32 = 1_000_000;

/// Below this input limit, half the limit could be under what a compaction leaves behind
/// (kept tail 20,000 + summary 32,000), so it would compact again at once.
const MIN_HALF_LIMIT: u32 = 2 * (20_000 + 32_000);

/// The share of `spec`'s input limit at which a threshold compaction runs, in percent, and the
/// token count it gives. `None` when the limit is not known. The size test uses the context
/// window, falling back to the input limit when the window is unknown.
fn window_trigger(spec: &ModelSpec) -> Option<(u8, u64)> {
    let limit = spec.input_limit()?;
    let window = spec.context_window.unwrap_or(limit);
    let percent = if window >= LARGE_WINDOW && limit >= MIN_HALF_LIMIT { 50 } else { 75 };
    Some((percent, u64::from(limit) * u64::from(percent) / 100))
}
```

- `Session::autocompact_at(spec)` becomes
  `min(window_trigger(spec).map(|(_, at)| at), self.autocompact_window)`. As today, it is
  `None` when `spec` is `None`.
- `Session::over_threshold(tokens, spec)` becomes
  `self.autocompact_at(Some(spec)).is_some_and(|at| tokens > at)`. It no longer calls rig's
  `CompactionPolicy::over_threshold`.
- `compact_via`'s early skip becomes `self.autocompact_at(Some(spec)).is_none()`. This replaces
  the `context_window`-only test, so a model with a known `max_input_tokens` but no
  `context_window` now gets a threshold. rig already treats that as its input limit.
- `fitted_policy` keeps its job of sizing the summarizer (reserve and `summary_tokens` on small
  windows). Its whole doc comment is reworded to cover only summarizer sizing, because the trigger no
  longer comes from it.
- `Session::reserve` is removed, since nothing reads it once `/context` stops showing it.
  `Session::autocompact_percent(spec) -> Option<u8>` is added and returns
  `window_trigger(spec).map(|(p, _)| p)`, for `/context`.

### `/context`

`ContextUsage.reserve: u64` is replaced by `window_percent: Option<u8>`, the share of the input
limit the model-derived trigger uses (chosen by the context window's size). `None` when the limit is unknown. `agent.rs` fills it
from `Session::autocompact_percent`.

`reports.rs` renders the last line like this:

- `configured` is used when `usage.configured == Some(at)`. That covers both a lower setting
  and an equal one, and either way the setting is the binding limit:
  `auto-compacts when messages pass ~X ([context] autocompact_window)`.
- Otherwise: `auto-compacts when messages pass ~X (P% of the model's input limit)`.

`ContextUsage.window` and the `free` row still come from `context_window`.

The "not in the catalog" and "window unknown" lines are unchanged.

## Implementation Steps

1. `session.rs`: add `LARGE_WINDOW` and `window_trigger`, rewrite `autocompact_at`,
   `over_threshold` and `compact_via`'s early skip, replace `reserve` with
   `autocompact_percent`, and update `fitted_policy`'s and `set_autocompact_window`'s doc
   comments ("when that is sooner than the model's window less the summarizer's reserve" →
   "when that is sooner than the model's own trigger").
2. Unit tests in `session.rs` (see Testing Strategy). In the existing
   `default_window_compacts_only_a_long_conversation_with_a_budget` (l. 1208), drop the two
   `policy.over_threshold` assertions (Fontaine no longer calls it) and rename the test to say it
   tests the summarizer budget.
3. `context.rs`: replace `reserve` with `window_percent`, with a doc comment. `agent.rs`: fill
   it.
4. `reports.rs`: render the new label, and update `usage()` (`autocompact_at: Some(150_000)`,
   `window_percent: Some(75)`) and the tests at l. 1997-2056. Also update `context_shows_the_window_the_rows_and_the_reserve`
   (l. 1939), which asserts the whole output: expect `~150.0k (75% of the model's input limit)`
   and rename it so it no longer mentions the reserve.
5. `tests/ledger.rs`: rewrite the l. 496 test as
   `the_autocompact_trigger_is_the_lower_of_the_window_share_and_the_configured_window`, and
   rename l. 527 `a_configured_window_compacts_a_conversation_the_reserve_would_leave_alone` to
   `a_configured_window_compacts_a_conversation_the_model_trigger_would_leave_alone`.
6. Run the workspace tests. Fix any fixture whose expectations assumed the near-full trigger,
   for example a test that counted on a 100k window not compacting a short history (still true
   at 75k).
7. Docs (see Documentation).
8. `CHANGELOG.md` `[Unreleased]`: a Changed entry for the new 50%/75% default trigger (#919),
   and a `**Breaking:**` entry: `ContextUsage.reserve` is replaced by `window_percent`, and
   `Session::reserve` by `Session::autocompact_percent`.
9. Master plan: add the Decisions line (see Decisions) at the end of `### Sessions`.

## Files to Modify

- `rust/fontaine-sdk/src/core/session.rs`
- `rust/fontaine-sdk/src/core/context.rs`
- `rust/fontaine-sdk/src/core/agent.rs`
- `rust/fontaine-tui/src/reports.rs`
- `rust/fontaine-sdk/tests/ledger.rs`
- `docs/configuration.md`, `docs/tui.md`, `docs/headless.md`, `docs/architecture.md`
- `tasks/design/config.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (Decisions)

## Trade-offs

- **Own trigger vs. tuning rig's reserve per call.** A large-window reserve such as
  `reserve = limit/2` would also move rig's `over_threshold`. But the reserve also sizes the
  summarizer's request (`room = limit - reserve`), so a half-window reserve would shrink what the
  summarizer reads. A separate trigger leaves the summarizer's budget alone.
- **Step at 1M vs. a smooth curve.** The issue asks for the two-step rule. It is simple to
  explain in docs and in `/context`.

## Decisions

- 2026-12-14: The default auto-compact trigger is 50% of the model's input limit when its
  context window is ≥ 1M tokens and 75% otherwise, capped by `[context] autocompact_window`. This deviates from Claude Code, which
  triggers near the full window. Reason: late requests on large windows are expensive and
  quality drops well before the window is full (#919). The same line goes into the master plan's
  `### Sessions` subsection.
- 2026-12-14: The threshold check and `/context` both use `ModelSpec::input_limit()`. A
  catalogued model with a known `max_input_tokens` and no `context_window` now compacts by
  threshold (#919).
- AFK: 2026-12-14: The ≥ 1M size test uses `context_window` (falling back to `input_limit()`
  when unknown) while the percentage applies to `input_limit()`, so models such as gpt-5.4+
  (window 1,050,000, input 922,000) compact at 50% of 922k, not 75%. Reason: the issue keys the
  rule to the window, and earlier compaction is the conservative direction it asks for. An
  input limit under 104,000 keeps 75% so a compaction cannot re-trigger itself.

## Documentation

- `docs/configuration.md`:
  - The Ollama paragraph (l. 472-473): compaction starts when the conversation fills three
    quarters of the window. Drop "under about 57k".
  - `[context]` table and paragraph (l. 1168-1170): the effective trigger is the lower of this
    and the model's own trigger, which is half the model's input limit for a context window of 1M
    tokens or more and three quarters of it otherwise. Replace "window less the reserve" in the next
    paragraph.
- `docs/tui.md` Context section (l. 892-894): "once the conversation passes half the model's
  input limit (context window of 1M tokens or more) or three quarters of it (smaller windows),
  or earlier if you set …". The input limit is the smaller of the model's context window and its maximum input. Mention that `/context` names which rule applies.
- `docs/headless.md` l. 171 and `docs/architecture.md` l. 204: replace "outgrows the model's
  context window less a reserve" / "outgrows the model's context window" with the share
  wording, linking to `configuration.md#context` for the numbers.
- `tasks/design/config.md` l. 126-128 (the `[context]` example comment): unset = 50% of the
  model's input limit when its context window is ≥ 1M tokens and 75% otherwise; a model with no known input limit compacts
  only when set.

## Testing Strategy

All unit or integration tests with constructed `ModelSpec`s. No live model.

- `session.rs` unit tests for `window_trigger`:
  - 1,000,000 → (50, 500,000); 2,000,000 → (50, 1,000,000); 999,999 → (75, 749,999);
    200,000 → (75, 150,000); 16,384 → (75, 12,288) (window only, and input only).
  - `max_input_tokens = 150_000` with `context_window = 1_000_000` gives (50, 75,000). This
    pins the window-based size test and the shared `input_limit` base.
  - `max_input_tokens = 922_000` with `context_window = 1_050_000` gives (50, 461,000).
  - `max_input_tokens = 100_000` with `context_window = 1_000_000` gives (75, 75,000) (the
    `MIN_HALF_LIMIT` guard).
  - No limit gives `None`.
- `tests/ledger.rs` (rewritten l. 496 test):
  - 200k window: `autocompact_at == 150_000`; `over_threshold(150_001)` is true and
    `over_threshold(150_000)` is false.
  - With `autocompact_window = 50_000`, 50,000 wins. With 900,000, 150,000 wins.
  - Unknown window plus a setting gives the setting. No spec gives `None`.
  - 1M window: `autocompact_at == 500_000`, and `over_threshold` agrees at the boundary.
- `tests/ledger.rs` new async test: with a `max_input_tokens`-only spec (no `context_window`),
  `compact_if_needed` compacts a history over 75% of the limit. This pins the early-skip change.
- `reports.rs` tests:
  - `(75% of the model's input limit)`, and `(50% of the model's input limit)` for a 1M usage.
  - The configured label when `configured == Some(at)`.
  - The existing unknown-window and not-in-catalog lines are unchanged.
- The existing threshold-compaction tests in `tests/ledger.rs` and `headless_contract.rs`
  keep passing (a 1,000-token window now triggers at 750, still under their histories).

## Open Questions

None.
