# TUI Action Dispatch Deduplication Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/853

## Overview

The TUI matches on `Action` in five input loops, and each repeats the same "shared" arms; the copies
have drifted. Command dispatch beside them ends in wildcard arms, so a new `Command` variant
compiles without being handled, and "mid-turn" / "device-allowed" facts live in three parallel
lists. This plan collapses the five matches onto one shared helper, makes both command matches
exhaustive, moves the large inline `Goal`/`Init`/`Resume` bodies into `ui/commands/`, and derives
the three command lists from one metadata table.

## Current State

The five `match action` sites (`rust/fontaine-tui/src/ui/`):

| Site | Loop | Mode of the deferrable arms |
|---|---|---|
| `mod.rs` ~1090-1150 | idle loop | runs `PickModel`, `ResumeSession`, `Providers`, `Config`, `OpenPicker` immediately |
| `turn.rs` ~544 (`serve_while`) | serving a future | defers them (`pending_pick`, `pending_resume`, `queue_provider`, `pending_config`) |
| `turn.rs` ~1100 (`serve_modal`) | queued-input replay | takes `&mut AgentRuntime` and `pending`; runs them immediately (refuses `ResumeSession` when non-remote input is pending); handles `Command{Exit}` directly |
| `turn.rs` ~1483 (turn input loop) | a turn is running | takes `&AgentRuntime`; defers them; also handles `Queue`, `EditQueued`, `Command` (via `run_typed_immediate`), `SelectRewind` |
| `providers.rs` ~235 (sign-in loop) | sign-in dialog | defers them; handles `Command{Exit}` and `CancelSignIn` |

Arms common to all five and always run immediately: `Guardian`, `UsagePause`, `KillAgent`,
`MessageAgent`, `KillJob`, `RetryDenied`. Arms common to all five but run immediately in some
loops and deferred in others: `PickModel`, `ResumeSession`, `Providers`, `Config`, `OpenPicker`.
So the shared helper must take the "immediate vs deferred" axis as a parameter, not hard-code it.

Drift to resolve on purpose:

- `RetryDenied`: guarded by `if retry` only in `serve_while` (`retry = !matches!(serve, Serve::Prompts)`); unguarded elsewhere.
- `Command{Exit}`: special-cased only in the replay loop (`serve_modal`) and the sign-in loop; the turn loops route it through `run_typed_immediate` (whose `run_immediate_inner` has a `Command::Exit` arm that quits).
- `CycleMode`: `cycle_mode`'s second parameter is `deferred`. The turn loops pass `true` and `drain_deferred` reviews AFK exits at turn end; the idle, replay and sign-in loops pass `false` and call `review_afk_exits` at once. Intentional.
- `MessageAgent` is formatted differently but is the same call.

Command side (`ui/mod.rs`, `commands.rs`):

- `dispatch_inner` ends in `_ => Continue(Done)`; `run_immediate_inner` ends in `_ => {}`. A new `Command` variant is silently ignored.
- `device_allowed` (`commands.rs:141`) and `runs_mid_turn` (`:201`) are separate `match`/`matches!` lists; `fontaine-android/src/commands.rs` `DEVICE_COMMANDS` (name + hint) is a third, pinned to the host list by a test in `fontaine-tui/src/remote/event.rs:~1052`.
- `Goal`, `Init` and `Resume` bodies are inline in `dispatch_inner`; `ui/commands/` already holds per-topic handler modules (`session.rs`, `guardian.rs`, ...).

## Design

### 1. One shared action handler

Add to `ui/` (new file `ui/actions.rs`):

`serve_while` and the turn loop hold only `&AgentRuntime`; only the immediate paths (`apply_pick`, `provider_request`, `open_config_picker`) need `&mut`. So the helper is split in two:

```rust
/// How the loop treats actions that change the session or the settings.
pub(crate) enum Deferral { Now, Queue }

impl Ui {
    /// Always-run arms plus the `Queue` stores; shared by all five loops.
    /// `retry` gates `RetryDenied`. Returns the action when it is not handled here.
    pub(crate) fn common_action(&mut self, runtime: &AgentRuntime,
        action: Action, deferral: Deferral, retry: bool) -> Option<Action>

    /// The `Now` arms (`PickModel`, `Providers`, `Config`, `OpenPicker`); used by the
    /// idle and replay loops, which hold `&mut AgentRuntime`.
    pub(crate) async fn common_action_now(&mut self, runtime: &mut AgentRuntime,
        action: Action) -> Option<Action>
}
```

- Always handled by `common_action`: `Guardian`, `UsagePause`, `KillAgent`, `MessageAgent`, `KillJob`, `RetryDenied`.
- Handled per `Deferral`: `PickModel`, `Providers`, `Config`, `OpenPicker`, `ResumeSession`. Under `Queue`, `common_action` stores into the existing `pending_*` fields (`ResumeSession` included); under `Now` it returns them unchanged and the loop calls `common_action_now`, which runs the same calls the idle/replay loops make today. `ResumeSession` under `Now` is returned to the caller (it can `Break`, and the replay loop must refuse when non-remote input is pending).
- `RetryDenied`: the `retry` guard in `serve_while` is intentional (a prompts-only wait must not retry a denied call mid-flight). It is the `retry: bool` parameter rather than part of `Deferral`, with a comment. When `retry` is false, `common_action` returns `RetryDenied` unchanged, so the caller's ignore list must name it.
- Everything else is returned `Some(action)`; each loop's own `match` then covers only its own arms, and ends in an exhaustive list of the variants it ignores so a new `Action` variant fails to compile. `serve_while` is not exhaustive today (it ends in `_ => {}`); that wildcard becomes an explicit ignore list, including `RetryDenied`.

`CycleMode` stays in each loop: the turn loops call `cycle_mode(.., true)` (deferred; `drain_deferred` reviews AFK exits at turn end) and the others call `cycle_mode(.., false)` then `review_afk_exits`. Each loop keeps a comment saying why.

### 2. Exhaustive command matches

- `dispatch_inner`: remove `_ => Continue(Done)`; the new exhaustive `Done` arm lists only the `runs_mid_turn` variants that have no arm of their own in `dispatch_inner` (`Help`, `Status`, `Theme(_)`, `Todos`, `Transcript`, `Agents`, `Denied`, `Permissions`, `Hooks`, `Plugins`, `Expand(_)`, `Config`, `Recap`, `Cost`, `Vim`, `Keybindings`, `Remote(_)`). `Loop` and `Mcp` already have arms, so listing them would be unreachable patterns that `clippy -D warnings` rejects. `Skills` and `Plugin` have only guarded arms (`if !argument.is_empty()`), so the arm lists `Skills(_) | Plugin(_)` too, with a comment that the `if command.runs_mid_turn()` pre-check handles their bare forms. The pre-check stays.
- `run_immediate_inner`: remove `_ => {}`; list every non-immediate variant explicitly.
- Move the `Goal`, `Init` and `Resume` bodies into `ui/commands/` (`goal` into the existing `ui/goal.rs` or a new `commands/goal.rs`; `init` and `resume` into `commands/session.rs` or `commands/init.rs`), each returning `ControlFlow<(), CommandOutcome>`, so `dispatch_inner` is one-line delegations. Pure move; no behavior change.
- Keep both `Command::Exit` arms: `dispatch_inner`'s (`exit_now`, `app.rs` ~2641) and `run_immediate_inner`'s, which the turn loops reach via `run_typed_immediate` (`queue_during_turn`, `app.rs` ~2656).

### 3. One metadata table per builtin command

Add to `Builtin` (`commands.rs`) the facts that are per-command, not per-argument:

```rust
pub struct Builtin { /* existing */ pub mid_turn: MidTurn, pub device: bool }
```

- `device_allowed()` and `runs_mid_turn()` become lookups: find the `Builtin` for the variant (via a `fn name(&self) -> Option<&'static str>` or a variant→`BUILTINS` index), then read the field. Argument-dependent cases (`Skills`/`Mcp`/`Plugin` run mid-turn only when the argument is empty; `Other` is device-allowed) stay as small explicit rules, `MidTurn::WhenBare`.
- `enum MidTurn { Yes, No, WhenBare }`: `Yes` runs mid-turn, `No` queues like a message, `WhenBare` runs mid-turn only with an empty argument.
- Exhaustiveness on `Command` is kept by a `Command::spec()` match with no wildcard that returns the `Builtin` name (or `None` for `Other`); `BUILTINS` is then tested to contain a row for every named variant. `spec()` returns `"remote"` for `Remote(_)`: the `remote`, `remote-control-project` and `remote-control-session` rows all build `Command::Remote`, so a test asserts those three rows carry identical `mid_turn` and `device`.
- Android's `DEVICE_COMMANDS` is in a core-free crate that must not depend on `fontaine-tui`, so it stays a literal list. It is *checked* against the table by the existing test (`remote/event.rs` ~1052), which today derives the host list from `builtin_menu()` + `device_allowed()` and sorts both sides; it switches its source to the `device` field and keeps failing with the diff. Recorded under Decisions.

## Implementation Steps

1. Baseline: run `cargo test -p fontaine-tui` and note green.
2. Add characterization tests for the drifted arms (see Testing) before moving code, against the current behavior, and record any behavior the issue deems unintended as an explicit change.
3. Add `ui/actions.rs` with `common_action`; convert the five loops one at a time, running the tests after each.
4. Make `dispatch_inner`/`run_immediate_inner` exhaustive; move `Goal`, `Init`, `Resume` bodies into `ui/commands/`.
5. Add `mid_turn`/`device` to `Builtin`, derive `device_allowed`/`runs_mid_turn`, update the Android pinning test.
6. Grep `docs/tui.md` for mid-turn/device wording and confirm it still matches.

## Files to Modify

- `rust/fontaine-tui/src/ui/mod.rs`, `ui/turn.rs`, `ui/providers.rs`, new `ui/actions.rs`
- `rust/fontaine-tui/src/ui/commands/` (new/extended modules for `Goal`, `Init`, `Resume`), `ui/goal.rs`
- `rust/fontaine-tui/src/commands.rs`
- `rust/fontaine-tui/src/remote/event.rs` (pinning test), `rust/fontaine-android/src/commands.rs` (comment only if needed)

## Decisions

- 2026-12-05 AFK: `common_action` is split — a shared `&AgentRuntime` helper for the always-run arms and the `Queue` stores, plus a small `&mut` helper for the `Now` arms — because `serve_while` and the turn loop hold only `&AgentRuntime`.
- 2026-12-05 One `Action` handler with a `Deferral` parameter beats one handler per loop: the loops differ on one axis (run now vs queue) plus a few own arms.
- 2026-12-05 No `trait`/dispatch table for actions: the `match` is the exhaustiveness check we keep.
- 2026-12-05 Android `DEVICE_COMMANDS` stays a literal list, checked against the `device` field by the pinning test: `fontaine-android` is core-free and depends on `fontaine-remote` only, so a build script or macro was rejected.

## Documentation

No user-facing docs change. If `docs/tui.md` describes which commands run mid-turn or from a device, verify it still matches (grep for "mid-turn" and "device"). `CHANGELOG.md` gets one `Changed` entry, as for the other internal refactors.

## Testing Strategy

Behavior-preserving refactor, so existing `fontaine-tui` tests (`ui/tests.rs`, `tests/`, `commands.rs` unit tests) are the primary net; run `cargo test -p fontaine-tui` after each step.

New unit tests:
- `common_action` per `Deferral`: each shared action either runs or is stored in the matching `pending_*` field (`ResumeSession` is returned under `Now`), and an unlisted action is returned unchanged.
- The drifted arms: `RetryDenied` is ignored under a prompts-only wait and runs elsewhere; `Command{Exit}` from the replay (`serve_modal`) and sign-in loops quits, and from the turn loops via `run_typed_immediate`; `CycleMode` reviews AFK exits at once in the non-turn loops and defers them to `drain_deferred` in the turn loops.
- Table: every `Command` variant with a builtin name has a `BUILTINS` row; the three `Remote` rows carry identical `mid_turn`/`device`; the existing Android pinning test (`remote/event.rs` ~1052) compares `DEVICE_COMMANDS` with the `device` rows.

Then the CI core steps from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`. Terminal layout is untouched, so no tmux run is needed.
