# Test Timeout Injection Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/966

## Overview

Ten tests spend most of their run time waiting out production timeouts that are hard-coded
constants (or, in one case, a slow test-harness pattern). This plan makes each duration injectable
from where the test can reach it, keeps every production default unchanged, and rewrites each test
to use a short value without weakening what it asserts. All ten causes below were confirmed by
timed runs or timestamped traces before planning, except the Windows-only evals case, which is
reasoned from code.

## Current State

| Test | Time | Confirmed cause |
|---|---|---|
| `fontaine-sdk::activity a_headless_input_error_exit_delivers_a_final_snapshot_without_running_agents` | 35.6s | The test reserves an agent nothing settles; the input-error exit in `run_session` (`fontaine-sdk/src/run.rs:1152`) calls `settled(KILL_SETTLE)` after `kill_all`, and `AgentTree::settled` (`agents/tree/lifecycle.rs:875`) waits the full bound for a killed node with no report. |
| `fontaine::parallel_agents a_spent_headless_cap_kills_a_parent_that_is_joining_and_its_child` | 31.2s | The grandchild's stream (60s) outlives the kill, so the child runner's `tokio::time::timeout(KILL_GRACE, &mut run)` (`core/child_runner.rs:1175`) runs out (30s). |
| `fontaine::parallel_agents a_spent_budget_with_a_child_running_stops_the_run_and_kills_the_child` | 30.4s | Same `KILL_GRACE` wait. |
| `fontaine-tui::remote a_device_that_left_before_the_answer_is_never_recorded_as_confirmed` | 35.5s | iroh's QUIC idle timeout (30s negotiated default, plus heartbeat slack): the stopped client sends no close, and the host's `connect()` (`fontaine-remote/src/server.rs:364-369`) waits in a `select!` of `pairing_timeout` (60s, not reachable from the TUI) against `connection.closed()`. `IDLE_LIMIT` is not involved: it is only checked in `run()`, which a pairing connection never reaches. |
| `fontaine-remote::loopback shutdown_says_goodbye_and_a_later_attach_cannot_connect` | 23.1s | The late attach waits `CONNECT_LIMIT` (20s, `fontaine-remote/src/client.rs:30`, applied at `:272`) for a handshake to an endpoint that is gone. |
| `fontaine-remote::loopback a_controller_that_comes_back_on_a_new_port_is_redialed_and_resumes_from_the_ring` | 12.2s | After the first controller drops, the dialer sleeps `DIAL_FIRST` (1s) and redials the stale address 12ms before the test publishes the new one; that attempt runs to `DIAL_ATTEMPT` (8s, `fontaine-remote/src/dialer.rs:21,146`), then a 2s backoff, then success. |
| `fontaine-remote::loopback a_connection_that_opens_no_stream_is_closed` | 10.1s | `STREAM_TIMEOUT` (10s, `server.rs:35`) around `accept_bi` (`server.rs:327-332`). |
| `fontaine-evals::screen a_key_is_sent_only_over_https_or_to_loopback` | 17.5s Windows, <1s Linux | The four loopback URLs point at port `:1`, where nothing listens. Windows retries a refused SYN for about 2s before reporting it; each run makes two requests (`warm_up` at `fontaine-evals/src/screen.rs:442`, called from `fontaine-evals/src/runner/score.rs:844-846` before the case is scored, plus the case), so about 2s × 2 requests × 4 runs ≈ 16s. (Reasoned from code; Windows cannot be run locally.) |
| `fontaine-tui::goal an_empty_goal_is_the_status_and_a_too_long_one_is_refused` | 12.7s | Not a timeout: `ui.send` types `/goal ` plus 4,001 characters as about 4,007 separate key events, each redrawn on the 120×40 test screen. Measured: the refusal appears 13.3s after the keys are queued. |
| `fontaine::claude_subscription a_plan_limit_is_not_retried_and_a_silent_process_is_retried_with_backoff` | 10.2s | The default retry policy (`core/retry.rs:23-31`, 500ms base, doubling, 4 retries) sleeps up to 7.5s between the five attempts of the silent-process half. |

Existing injection precedents: `ServerConfig::pairing_timeout` (`fontaine-remote/src/server.rs:90`,
which loopback tests already shorten), `DriveOptions::answer_grace` and `remote_lookup`
(`fontaine-tui/src/shutdown.rs`), the `FONTAINE_CLAUDE_READ_IDLE_MS` / `FONTAINE_CLAUDE_PROBE_MS`
environment test knobs read through the runtime's `EnvLookup` (`claude_subscription/cli.rs:219-240`,
documented in `tasks/design/testing.md`), and the user-scope `[retry]` config section.

## Design

### 1. Kill grace and settle bound (SDK)

`KILL_GRACE` (30s) and `KILL_SETTLE` (35s) stay as the production defaults in
`fontaine-sdk/src/tools/kills.rs`. They become per-session values carried on the agent tree's
`Limits` (`agents/tree.rs:43`), which every user of them can already reach:

```rust
pub struct Limits {
    ...
    /// How long a killed child's run is graced to settle before it is dropped.
    pub kill_grace: Duration,     // default KILL_GRACE
    /// How long the exit path waits after `kill_all` for killed children to settle.
    pub kill_settle: Duration,    // default KILL_SETTLE
}
```

- `child_runner.rs:1175` uses `tree.limits().kill_grace` (the runner already holds the tree as
  `tree`/`state.agents()`).
- A new `AgentTree::settle_killed(&self)` in `agents/tree/lifecycle.rs` (it reads
  `self.limits.kill_settle`; `lifecycle` is a child module of `tree`, so it sees the private field) replaces the three `settled(KILL_SETTLE)` calls in `run.rs`
  (`:1152`, `:1230`, `:1277`) and the one in `fontaine-tui/src/lib.rs:738`, so no caller passes the
  constant any more. The now-unused imports are dropped: `KILL_GRACE` at
  `fontaine-sdk/src/core/child_runner.rs:20` (the import shrinks to `KillSwitches`), `KILL_SETTLE` at
  `fontaine-sdk/src/run.rs:39` and `KILL_SETTLE` at `fontaine-tui/src/lib.rs:83`.
- `agent_limits` (`core/agent/setup.rs:431`) gains the session's `EnvLookup` and reads one test
  knob, `FONTAINE_KILL_GRACE_MS`, parsed exactly as `Timeouts::from_env` parses its knobs
  (positive integer milliseconds, anything else ignored). When set, `kill_grace` is that value and
  `kill_settle` is `kill_grace + kill_grace / 6`, which is the production ratio (30s → 35s), so the
  settle bound keeps covering the grace plus slack. When unset, both are the constants. The knob
  is not a config key, never appears in the config catalog, and only shortens or lengthens how
  long a killed child is waited for; it cannot change any permission or guardian decision.
- The call site at `setup.rs:462` passes `&setup.env`.

The parallel-agents tests (which drive the real `fontaine -p` binary) set
`FONTAINE_KILL_GRACE_MS=2000` on their sandbox and assert `elapsed < limits + 20s` against the
short grace instead of `KILL_GRACE` (whose import at `fontaine/tests/parallel_agents.rs:10` is dropped); one local `Duration::from_millis(2000)` constant feeds both the env value and the elapsed bound, so they still prove "the run ends at the grace, not at the
stream's 60s end": with a 2s grace the bound is 22s, well under the 60s stream.

The activity test builds its runtime with an env lookup that sets `FONTAINE_KILL_GRACE_MS` to a
short value (e.g. 300ms) through a new small `build_with_scanner`-style helper in
`fontaine-sdk/tests/core_common/runtime.rs` that takes an `EnvLookup` (`runtime(&world)` goes through
`build_scheduling`, which hard-codes `Arc::new(|_| None)`, and `build_with_env` needs a full `Models`). Its assertions (exit code ≠ 0, shutdown snapshot has `running_agents == 0` and `idle`)
are unchanged: the exit path still waits for the settle and only then delivers the snapshot.

A unit test in `setup.rs` pins the parsing: unset → constants; `"2000"` → `Duration::from_secs(2)` / `Duration::from_secs(2) + Duration::from_secs(2) / 6`; `"0"`,
`"abc"` → constants. The existing test `unset_subagent_budgets_leave_the_child_uncapped`
(`setup.rs:1279`, `:1285`) also calls `agent_limits` and passes an empty lookup for the new env arg.

### 2. Remote: connect limit, stream timeout, dial timing

All in `fontaine-remote`, following the `pairing_timeout` precedent (public field with the
production default set by the constructor):

- `AttachOptions::connect_limit: Duration` (default `CONNECT_LIMIT`, set in `AttachOptions::new`).
  `open_link` takes it as a parameter; `send_message` copies `options.connect_limit` into a local
  before `Client::start` (which moves `options` into `AttachOptions { reconnect: false, ..options }`)
  and uses it in the deadline (`client.rs:468`). Existing literals already spread `AttachOptions::new`, so they need no change.
- `ServerConfig::stream_timeout: Duration` (default `STREAM_TIMEOUT`), copied into `Shared` and used
  in `connect()` instead of the constant.
- `ServerConfig::dial: DialTiming` with `attempt`, `first` and `max` (defaults `DIAL_ATTEMPT`,
  `DIAL_FIRST`, `DIAL_MAX`), copied into `Shared` and used by `handshake` and `dial_loop`. The
  exported constants stay: `fontaine-android/src/app.rs` uses them. `DialTiming` is public, so it is
  added to the crate-root `pub use dialer::{…}` line in `fontaine-remote/src/lib.rs` beside them.

Tests:
- `shutdown_says_goodbye_and_a_later_attach_cannot_connect`: the late attach sets
  `connect_limit: Duration::from_secs(2)`. Its assertion already accepts `Connect | Closed |
  Timeout`.
- `a_connection_that_opens_no_stream_is_closed`: its host is built with `stream_timeout` of
  500ms, local to this test (not in the shared `host()`, so other tests keep the production
  value under load). The assertion (the server closes the idle connection within the test's wait)
  is unchanged.
- `a_controller_that_comes_back_on_a_new_port_is_redialed_and_resumes_from_the_ring` (and its
  sibling `an_oversized_stand_in_forgets_…`, which has the same pattern): the host is built with
  a short `DialTiming` (attempt 1s, first 100ms, max 500ms) and the test's outer timeouts are
  derived from those values. The stale-address attempt is still exercised, only shorter; the
  assertion (`seqs == [2,3]`, no snapshot) is unchanged. A 1s attempt is about 10× the measured
  successful loopback handshake, and a timed-out attempt only causes another retry.

### 3. TUI: pairing timeout for remote control

`DriveOptions` gains `remote_pairing_timeout: Duration` (default 60s, the `ServerConfig::new`
value), carried through `drive` into the `App` next to `remote_lookup` and applied in
`start_remote` (`fontaine-tui/src/ui/remote.rs`) to `config.pairing_timeout`.

`a_device_that_left_before_the_answer_is_never_recorded_as_confirmed` runs with
`remote_pairing_timeout` of 3s. Its own comment already accepts either the transport idle timeout
or the pairing timeout, "whichever comes first". The value is
3s rather than sub-second so `wait_for_live_prompt("Pair this device?")` always sees the dialog
before it can expire. On the pairing timeout the server drops the confirm future, its `WakeOnDrop`
guard (`fontaine-tui/src/remote/surface.rs:636-642`) wakes the loop, which sees `reply.is_closed()`
and records `pairing_cancelled` (`ui/remote.rs:849-860`); the server then rejects with
`PairingTimeout`, which records `device_refused` (`surface.rs:822-828`). Nothing records
`pairing_confirmed` or `device_paired`, so the three assertions (`tests/remote.rs:303-305`) hold. The
test's comment mentioning "the 60 s pairing timeout" (`tests/remote.rs:288`) is updated to the new
value.

### 4. TUI goal test: paste instead of typing

In `fontaine-tui/tests/goal.rs`, the too-long goal is entered as
`ui.type_text("/goal "); ui.paste(&"x".repeat(4_001)); ui.press(KeyCode::Enter);` using the
existing `Ui::paste` (one `Input::Paste` into the same input box). The length check runs on the
submitted line, so the assertion is unchanged; a long goal normally arrives as a paste anyway.

### 5. Claude subscription test: short retry backoff

The silent-process half of the test writes a user-scope `[retry]` section
(`base_delay_ms = 1`, `max_delay_secs = 1`) into the sandbox config, as
`fontaine-sdk/tests/turn_recovery.rs` already does. The test's `Claude` helper
(`fontaine/tests/claude_subscription.rs`) gains a way to append extra config. The five-attempt
assertion is unchanged, and backoff is still applied (at most 1, 2, 4, 8ms, with jitter). `FONTAINE_CLAUDE_READ_IDLE_MS`
stays at 300: lower risks a false idle timeout while the double starts under load.

### 6. Evals screen test: loopback listeners that hang up

In `fontaine-evals/tests/screen.rs`, the loopback cases point at listeners the test binds on
`127.0.0.1:0` and `[::1]:0` that accept and immediately drop each connection, instead of port `:1`.
`localhost` and `LocalHost` use the v4 port; to avoid a refused `::1` attempt for `localhost` on
Windows, the test also binds `[::1]` on the same port (retrying with a fresh port only on `AddrInUse`; any other `[::1]` bind error means IPv6 is
unavailable, so the v6 listener is skipped and the existing `http://[::1]:1` URL is kept, which fails
closed at once with no v6 stack). Each run then fails at once with a closed connection; the test still asserts exit ≠ 2 (the
key check passed) and exit == 1 (fail closed). The reqwest client is unchanged.

## Implementation Steps

1. SDK kill timing: `Limits::kill_grace`/`kill_settle`; `agent_limits(config, env)` reading
   `FONTAINE_KILL_GRACE_MS`; `child_runner.rs` and the four `settled(KILL_SETTLE)` call sites use the
   tree's values; unit test for the parsing.
2. Activity test and the two parallel-agents tests use the knob; update their bounds and comments.
3. `fontaine-remote`: `AttachOptions::connect_limit`, `ServerConfig::stream_timeout`,
   `ServerConfig::dial`; update all constructions; update the three loopback tests (and the sibling
   dial test).
4. `fontaine-tui`: `DriveOptions::remote_pairing_timeout`, plumbed to `start_remote`; update the
   remote test.
5. `fontaine-tui` goal test paste; `fontaine` claude-subscription retry config; `fontaine-evals`
   screen listeners.
6. Document `FONTAINE_KILL_GRACE_MS` next to the two `FONTAINE_CLAUDE_*` knobs in
   `tasks/design/testing.md`.
7. Time each of the ten tests with `cargo nextest run` and record the before/after in the PR.

## Files to Modify

- `rust/fontaine-sdk/src/agents/tree.rs`, `rust/fontaine-sdk/src/agents/tree/lifecycle.rs`
- `rust/fontaine-sdk/src/tools/kills.rs` (doc comments only)
- `rust/fontaine-sdk/src/core/agent/setup.rs`, `rust/fontaine-sdk/src/core/child_runner.rs`,
  `rust/fontaine-sdk/src/run.rs`
- `rust/fontaine-sdk/tests/activity.rs`, `rust/fontaine-sdk/tests/core_common/runtime.rs`
- `rust/fontaine/tests/parallel_agents.rs`, `rust/fontaine/tests/claude_subscription.rs`
- `rust/fontaine-remote/src/client.rs`, `server.rs`, `dialer.rs`, `lib.rs`,
  `rust/fontaine-remote/tests/loopback.rs`
- `rust/fontaine-tui/src/shutdown.rs`, `rust/fontaine-tui/src/lib.rs`,
  `rust/fontaine-tui/src/ui/remote.rs`, `rust/fontaine-tui/src/ui/tests.rs` (its full `App` struct
  literal at `:155` gains the new field), `rust/fontaine-tui/tests/remote.rs`,
  `rust/fontaine-tui/tests/goal.rs`
- `rust/fontaine-evals/tests/screen.rs`
- `tasks/design/testing.md`

## Trade-offs

- **Env knob vs. config key for the kill grace.** The parallel-agents tests drive the real binary,
  so the value must cross a process boundary. A config key would be user-visible and need
  catalog, schema and docs entries for a value no user should tune; the existing
  `FONTAINE_CLAUDE_*` knobs set the precedent of a test-only environment knob read through the
  runtime's `EnvLookup`.
- **One knob vs. two for grace and settle.** Deriving the settle bound from the grace at the
  production ratio keeps the invariant "settle covers grace plus slack" true for any test value.
- **Pairing timeout vs. QUIC idle timeout for the TUI remote test.** Shortening the transport idle
  timeout would keep the "transport notices" path but changes keep-alive behaviour on the
  endpoint; the pairing timeout is already an injectable, tested field and the test's assertion
  does not depend on which fires.
- **Shortening timers vs. reordering the redial test.** Publishing the new address before the
  first retry would be a timing race; short dial timing keeps the stale-attempt path deterministic.

## Documentation

- `tasks/design/testing.md`: add `FONTAINE_KILL_GRACE_MS` to the paragraph on environment test knobs.
- No user-facing `docs/` change: no production behaviour or config changes.

## Testing Strategy

- The ten tests above are the coverage; each keeps its assertions and is expected to run in a few
  seconds (Windows evals case confirmed only by the Windows CI job).
- New unit test for `FONTAINE_KILL_GRACE_MS` parsing in `agent_limits`.
- Full `cargo nextest run`, clippy and fmt per AGENTS.md.

## Open Questions

None.
