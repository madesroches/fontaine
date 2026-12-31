# Usage Pause End Announce Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1121

## Overview

A usage pause that ends makes its ended state readable before it tells its observers the pause
ended. A run that reads it in that window reports its `result` first, so the `usage_resumed` event
is streamed after the run's last event — in `fontaine -p` output and, in the embed API, on the
next turn's `send` instead of the turn the pause stopped. That is what the flaky
`a_send_after_the_run_ended_is_a_runtime_error_and_close_reports_the_exit` test sees: the second
`send` yields the stranded `usage_resumed` instead of its runtime error. The fix is in the
pause, not in the test: the end must be announced before anyone can observe it.

## Current State

- `UsagePause` (`rust/fontaine-sdk/src/core/usage_pause.rs:207`) keeps its state in a `watch`
  channel (`Shared::tx`, line 157). `UsagePause::observe` (line 293) registers synchronous
  observers — the session's ledger and audit record (`core/gate.rs:844`, `wire_usage_pause`) and
  the two surfaces that stream pause events, the embed sink (`session.rs:685`) and `fontaine -p
  --output-format stream-json` (`rust/fontaine/src/headless.rs:99`), through
  `EventSink::usage_observer` (`run.rs:1146`). Its doc states the contract: an observer "runs
  where the event happens, so events reach it in order and before anything the pause then
  releases".
- `Shared::end` (line 170) breaks that contract. It applies the whole end in one
  `send_if_modified` closure — `active` cleared, `last_end`/`last_info` set, `terminal` set for a
  failure — and only then calls `announce(PauseEvent::Resumed { .. })`. Deferring the *waiter*
  wakeup (`send_modify` after the announce) gets the order right for callers blocked in
  `admit_with`'s `rx.changed().await`, but not for callers that read the state directly:
  - `admit_with` (line 400) returns as soon as `rc.borrow()` shows `active.is_none()`, from its
    entry check or from the check after taking the probe. `wait_ready`, `wait_open`, `admit`,
    `admit_for`, `gate` and `gate_for` all go through it, and `wait_ready` is the one
    `pause_for_usage` uses right after `engage`.
  - `failure()` (line 506) reads `terminal` straight off a `borrow()`; `run_session` reads it
    (`run.rs:1199`) right after the turn returns, to build the `error_usage_limit` result and end
    the run.
- So the driver task's `end` and the turn's task race: if the turn's `wait_ready` or `failure()`
  lands between the state change and `announce`, the turn reports its `result` and the spawned task
  finishes, and the `usage_resumed` event is sent afterwards. In the embed API's `Feed`
  (`session.rs:695`) that event is still in the channel when the next `send` starts, so the turn
  yields it before the runtime error; in `fontaine -p --output-format stream-json` the line is
  printed after the final `result` line.
- `UsagePause::engage` (line 317) announces the beginning after mutating the state too, but a
  pause beginning releases nothing, so no event can be emitted ahead of `usage_paused`; only the
  end is a hole.
- The regression tests already at the surfaces: `rust/fontaine/tests/embed.rs:318`
  (`a_send_after_the_run_ended_is_a_runtime_error_and_close_reports_the_exit`) and
  `rust/fontaine/tests/usage_limit_headless.rs:64`
  (`a_wait_that_reaches_its_cap_exits_3_and_streams_the_pause_events`, which asserts
  `resumed < kinds.len() - 1`).

## Design

Announce the end while the pause is still in force, and only then apply the ended state. Add a
claim marker to `State` so exactly one caller can end a pause and no reader can observe the end
early:

```rust
struct State {
    ...
    active: Option<PauseInfo>,
    /// A caller has claimed the end and is telling the observers; the pause stays in force until
    /// it commits, so no reader can report the end ahead of them.
    ending: bool,
    ...
}
```

`Shared::end` becomes three steps:

1. **Claim** (under the watch lock): bail when `epoch` names another generation, when nothing is
   paused, or when `s.ending` is already set; otherwise set `s.ending = true`, set
   `s.probe = Probe::Idle` (nothing may take the probe of a pause that is ending), take a copy of
   `active` and sample `waited` from its `since` for the event. `active` stays `Some`: `info()`,
   `is_paused()` and `total_paused()` still report the pause, and every reader that gates on
   `active.is_none()` keeps waiting. Returning `false` from the closure keeps this invisible to
   `changed()` waiters. `ending` is what closes the probe for the whole window: the three state
   writes that would otherwise act on a pause whose end is being announced — `check_source`'s
   probe-opening guard and its spent-window branch, and `drive`'s `reset_at` write — each also
   require `!s.ending`. Without that, `check_source` (which gates on `epoch`, `active.is_some()`
   and `Probe::Idle`, all true in the window, after awaiting `fetch()` for up to `FETCH_TIMEOUT`)
   reopens the probe and a `pause_for_usage` caller is let through to the spent account ahead of
   the announce. `clear_failure` is the one other write that acts on a pause while it is ending:
   it takes `terminal`, which is `None` until the commit, so a clear landing in the window is a
   no-op (an accepted consequence; see Trade-offs).
2. **Announce** `PauseEvent::Resumed { end, info, waited }` outside the watch lock, as `end` does
   today (`announce` runs the ledger write and the surface's stream send). Observers must not
   panic: nothing guards the claim, so an unwind out of `announce` leaves `ending` set with
   `active` still `Some` and every later `end` — the driver's deadline end, the human's
   `resume`/`cancel` — bails, parking `admit_with` and never resolving `closed()`. That
   requirement is documented on `UsagePause::observe` and in `end`'s doc comment.
3. **Commit** (under the watch lock, notifying waiters): move the end into the state exactly as
   the current closure does — measure `waited` afresh from `info.since.elapsed()` here, not the
   value sampled at claim, add it to `closed` and then clear `active` (so `total_paused()`, which
   adds `active.since.elapsed()`, does not jump backwards by the length of the announce), set
   `last_end`, `last_info`, `terminal` for a failure and `recent`, clear `ending` — and return
   `true`. Waiters in `admit_with` wake here, after the announce.

`engage` needs no change: during the claim-to-commit window `active` is `Some` and `probe` is
`Idle`, so its `Some(active)` branch declines to touch the pause and returns `false`.
`set_deadline` needs none either: a deadline written in the window lands on the pause the commit
drops. `note_success` and the human's `resume`/`cancel` go through `end`, so at most one of them
wins the claim and only the winner announces.

## Implementation Steps

1. `rust/fontaine-sdk/src/core/usage_pause.rs`:
   - add `ending: bool` to `State` (line 136), initialized `false` in `UsagePause::new` (line 268),
   - rewrite `Shared::end` (line 170) as claim → announce → commit, sampling the announced
     `waited` at claim and the `closed` increment at commit, and state the invariant in its doc
     comment: no reader sees the pause ended before the observers have heard of it, and the
     claim is unguarded, so an observer that panics leaves the pause unfinishable,
   - document on `UsagePause::observe` (line 293) that an observer must not panic,
   - add `!s.ending` to the three guards that would act on a pause that is ending:
     `check_source`'s probe-opening guard (line 773) and its spent-window branch (line 759), and
     `drive`'s `reset_at` write (line 678).
2. `rust/fontaine-sdk/src/core/usage_pause/tests.rs`: add the unit test below.
3. `rust/fontaine/tests/embed.rs`: add the ordering assertion below to
   `a_send_after_the_run_ended_is_a_runtime_error_and_close_reports_the_exit`.
4. `docs/headless.md` (`#usage-windows`, around line 239): say that a `usage_resumed` that ends
   the run is streamed before the `result` that reports it.
5. `docs/embedding.md` (`Turns and events`, line 151) and `Session::send`'s rustdoc
   (`rust/fontaine-sdk/src/session.rs:752-755`): say that a `usage_resumed` ending the turn's own
   wait arrives on that turn before its `result`, while events emitted between turns still arrive
   on the next turn.
6. `CHANGELOG.md`: add an entry under `## [Unreleased]` → `### Fixed` for #1121 saying that a
   `usage_resumed` that ends the run is now streamed before the `result` in `stream-json` output,
   and that it arrives on the embed turn whose wait it ended instead of the next turn.

## Files to Modify

- `rust/fontaine-sdk/src/core/usage_pause.rs`
- `rust/fontaine-sdk/src/core/usage_pause/tests.rs`
- `rust/fontaine-sdk/src/session.rs`
- `rust/fontaine/tests/embed.rs`
- `docs/headless.md`
- `docs/embedding.md`
- `CHANGELOG.md`

## Trade-offs

- **Announce before the state change vs. announcing inside the `send_if_modified` closure:** the
  closure runs under the watch's write lock, so observers (the ledger write and audit entry among
  them) would run there and any observer that reads the pause would deadlock. The claim marker
  keeps the announce outside the lock and still makes the end invisible until then.
- **A `clear_failure` landing between claim and commit is lost:** `clear_failure` takes
  `terminal`, which stays `None` until the commit sets it for a failure end, so a clear that
  lands in the window is a no-op and the commit's `terminal` stands — a new turn can see a
  failure the clear was meant to drop. Today a clear after the state change wins; the losing
  window grows by the announce (a ledger fsync plus an audit write). Making a clear in the
  window survive the commit would need a mechanism the design does not otherwise have.
- **A `usage_resumed` between turns is still possible in general:** a pause can end while no turn
  runs (a human's resume, a probe between turns), and it still arrives on the next turn. What
  changes is the event the run's own turn was waiting for: it arrives on that turn, before its
  `result`, and `docs/embedding.md` and `Session::send`'s rustdoc are tightened to say so.

## Testing Strategy

- Unit, `rust/fontaine-sdk/src/core/usage_pause/tests.rs`
  (`#[tokio::test(flavor = "multi_thread", worker_threads = 2)]`, because the observer blocks its
  thread): `the_end_is_announced_before_any_reader_can_observe_it`. Register an observer that, on
  `PauseEvent::Resumed`, signals a `oneshot` and then blocks on a `std::sync::mpsc::Receiver<()>`
  shared as an `Arc<Mutex<…>>` (the shape `observers_hear_both_ends` uses), keeping the closure
  `Sync`; engage a pause, then end it (`cancel()`) from a spawned task. Once the signal shows the
  observer is running its announce:
  - assert `pause.is_paused()` and `pause.failure().is_none()` — both fail today, where the state
    change precedes the announce;
  - spawn `pause.wait_ready()` and, with its `JoinHandle` awaited through `&mut` so it can be
    awaited again afterwards, assert it does not finish within a short `tokio::time::timeout` (the
    waiter must stay held until the announce is done);
  - release the observer, then assert the handle returns `Some(PauseEnd::Cancelled)` and
    `failure()` is `Some`.
- Integration, `rust/fontaine/tests/embed.rs`: in
  `a_send_after_the_run_ended_is_a_runtime_error_and_close_reports_the_exit`, assert
  `kinds(&first).contains(&"usage_resumed")` right after the `error_usage_limit` subtype assert.
  Today that event can land on the next turn instead; with the fix the first turn carries the
  pause's end before its `result` and the next `send` yields only `Err(EmbedError::Runtime(_))`.
- `rust/fontaine/tests/usage_limit_headless.rs`'s
  `a_wait_that_reaches_its_cap_exits_3_and_streams_the_pause_events` already asserts the order at
  the CLI surface and needs no change.
- Run the issue's reproduce command in a loop (for example 50 iterations of
  `cargo test -p fontaine --test embed a_send_after_the_run_ended_is_a_runtime_error_and_close_reports_the_exit`
  from `rust/`) to confirm the flake is gone, alongside `cargo test -p fontaine-sdk usage_pause`
  and `cargo test -p fontaine --test usage_limit_headless`.

## Open Questions

None

## Decisions

- AFK: Observers must not panic — the claim is not guarded and no `catch_unwind` or drop guard is added around `announce`/`end`, so an unwind out of an observer leaves `ending` set and the pause unfinishable; the requirement is documented on `UsagePause::observe` and the liveness invariant in `end`'s doc comment.
- AFK: `clear_failure` is named as the fourth write that acts on a pause while it is ending and is left unguarded: it takes `terminal`, which stays `None` until the commit, so a clear landing in the claim-to-commit window is a no-op and the commit's `terminal` stands — accepted, recorded in `## Trade-offs`.
