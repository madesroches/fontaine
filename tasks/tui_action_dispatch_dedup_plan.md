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
| `turn.rs` ~1100 (turn input loop) | a turn is running | defers them; also handles `Queue`, `EditQueued`, `Command`, `SelectRewind` |
| `turn.rs` ~1483 (replay/pending loop) | queued-input replay | runs them immediately (refuses `ResumeSession` when non-remote input is pending); handles `Command{Exit}` |
| `providers.rs` ~235 (sign-in loop) | sign-in dialog | defers them; handles `Command{Exit}` and `CancelSignIn` |

Arms common to all five and always run immediately: `Guardian`, `UsagePause`, `KillAgent`,
`MessageAgent`, `KillJob`, `RetryDenied`. Arms common to all five but run immediately in some
loops and deferred in others: `PickModel`, `ResumeSession`, `Providers`, `Config`, `OpenPicker`.
So the shared helper must take the "immediate vs deferred" axis as a parameter, not hard-code it.

Drift to resolve on purpose:

- `RetryDenied`: guarded by `if retry` only in `serve_while` (`retry = !matches!(serve, Serve::Prompts)`); unguarded elsewhere.
- `Command{Exit}`: special-cased only in the replay loop and the sign-in loop; the turn loops route it through `run_typed_immediate` (whose `run_immediate_inner` has a `Command::Exit` arm that quits).
- `CycleMode`: calls `review_afk_exits` after `cycle_mode(.., false)` in the idle, replay and sign-in loops; the turn loops call `cycle_mode(.., true)` without it. (The `bool` is plausibly "turn running"; confirm in `cycle_mode`.)
- `MessageAgent` is formatted differently but is the same call.

Command side (`ui/mod.rs`, `commands.rs`):

- `dispatch_inner` ends in `_ => Continue(Done)`; `run_immediate_inner` ends in `_ => {}`. A new `Command` variant is silently ignored.
- `Command::Exit` in `run_immediate_inner` is reachable only from the turn loops' `run_typed_immediate`, because `runs_mid_turn` excludes `Exit`; `app.rs:2656` special-cases `command == Command::Exit` alongside `runs_mid_turn()`. The `Exit` arm in `dispatch_inner` is live (idle path). So the "dead code" claim in the issue needs verifying against `app.rs:2656` before removing anything.
- `device_allowed` (`commands.rs:141`) and `runs_mid_turn` (`:201`) are separate `match`/`matches!` lists; `fontaine-android/src/commands.rs` `DEVICE_COMMANDS` (name + hint) is a third, pinned to the host list by a test in `fontaine-tui/src/remote/event.rs:~1058`.
- `Goal`, `Init` and `Resume` bodies are inline in `dispatch_inner`; `ui/commands/` already holds per-topic handler modules (`session.rs`, `guardian.rs`, ...).

## Design

### 1. One shared action handler

Add to `ui/` (new file `ui/actions.rs`):

```rust
/// How the loop treats actions that change the session or the settings.
pub(crate) enum Deferral { Now, Queue }

impl Ui {
    /// Handles the actions every input loop treats alike; returns the rest.
    pub(crate) async fn common_action(&mut self, runtime: &mut AgentRuntime,
        action: Action, deferral: Deferral) -> Option<Action>
}
```

- Always handled: `Guardian`, `UsagePause`, `KillAgent`, `MessageAgent`, `KillJob`, `RetryDenied`.
- Handled per `Deferral`: `PickModel`, `Providers`, `Config`, `OpenPicker`, `ResumeSession`. `Now` runs the same call the idle/replay loops make today; `Queue` stores into the existing `pending_*` fields. `ResumeSession` under `Now` returns to the caller (it can `Break`, and the replay loop must refuse when non-remote input is pending), so `ResumeSession` is returned to the caller in `Now` mode and handled only under `Queue`.
- `RetryDenied`: the `retry` guard in `serve_while` is intentional (a prompts-only wait must not retry a denied call mid-flight). Keep it as a `retry: bool` on the helper's argument struct rather than `Deferral`, with a comment.
- Everything else is returned `Some(action)`; each loop's own `match` then covers only its own arms, and ends in an exhaustive list of the variants it ignores so a new `Action` variant still fails to compile.

`CycleMode` stays in each loop (its argument and follow-up differ), but the drift is resolved explicitly: decide per loop whether `review_afk_exits` belongs, and comment where it does not. Each loop keeps the comment "why" for its choice; no silent change.

### 2. Exhaustive command matches

- `dispatch_inner`: remove `_ => Continue(Done)`; list the `runs_mid_turn` variants and `Loop` explicitly in one arm that returns `Done`. The pre-check `if command.runs_mid_turn()` stays (it handles the argument-dependent `Skills`/`Mcp`/`Plugin` forms).
- `run_immediate_inner`: remove `_ => {}`; list every non-immediate variant explicitly.
- Move the `Goal`, `Init` and `Resume` bodies into `ui/commands/` (`goal` into the existing `ui/goal.rs` or a new `commands/goal.rs`; `init` and `resume` into `commands/session.rs` or `commands/init.rs`), each returning `ControlFlow<(), CommandOutcome>`, so `dispatch_inner` is one-line delegations. Pure move; no behavior change.
- Verify the "Exit is dead code" claim: if the turn loops genuinely reach `run_immediate_inner`'s `Exit` arm via `run_typed_immediate`, keep it and say why; otherwise delete.

### 3. One metadata table per builtin command

Add to `Builtin` (`commands.rs`) the facts that are per-command, not per-argument:

```rust
pub struct Builtin { /* existing */ pub mid_turn: MidTurn, pub device: bool }
```

- `device_allowed()` and `runs_mid_turn()` become lookups: find the `Builtin` for the variant (via a `fn name(&self) -> Option<&'static str>` or a variant→`BUILTINS` index), then read the field. Argument-dependent cases (`Skills`/`Mcp`/`Plugin` run mid-turn only when the argument is empty; `Other` is device-allowed) stay as small explicit rules, `MidTurn::WhenBare`.
- Exhaustiveness on `Command` is kept by a `Command::spec()` match with no wildcard that returns the `Builtin` name (or `None` for `Other`); `BUILTINS` is then tested to contain a row for every named variant.
- Android's `DEVICE_COMMANDS` is in a core-free crate that must not depend on `fontaine-tui`, so it stays a literal list. It is *checked* against the table by the existing test, extended so the test derives the expected list from `BUILTINS` (`device == true`, in picker order) and fails with the diff. The table cannot be the source of the Android list; this is recorded under Decisions.

## Implementation Steps

1. Baseline: run `cargo test -p fontaine-tui` and note green.
2. Add characterization tests for the drifted arms (see Testing) before moving code, against the current behavior, and record any behavior the issue deems unintended as an explicit change.
3. Add `ui/actions.rs` with `common_action`; convert the five loops one at a time, running the tests after each.
4. Make `dispatch_inner`/`run_immediate_inner` exhaustive; move `Goal`, `Init`, `Resume` bodies into `ui/commands/`.
5. Add `mid_turn`/`device` to `Builtin`, derive `device_allowed`/`runs_mid_turn`, update the Android pinning test.
6. Docs/changelog.

## Files to Modify

- `rust/fontaine-tui/src/ui/mod.rs`, `ui/turn.rs`, `ui/providers.rs`, new `ui/actions.rs`
- `rust/fontaine-tui/src/ui/commands/` (new/extended modules for `Goal`, `Init`, `Resume`), `ui/goal.rs`
- `rust/fontaine-tui/src/commands.rs`
- `rust/fontaine-tui/src/remote/event.rs` (pinning test), `rust/fontaine-android/src/commands.rs` (comment only if needed)
- `CHANGELOG.md`

## Trade-offs

- A single `Action` handler with a `Deferral` parameter beats one handler per loop: the five loops differ on exactly one axis (run now vs queue) plus a few own arms.
- A `trait`/dispatch table for actions was rejected: the match is the exhaustiveness check we want to keep.
- Generating Android's `DEVICE_COMMANDS` from the table (build script or macro) was rejected: `fontaine-android` is core-free and depends on `fontaine-remote` only; a derived-and-tested list is enough.

## Decisions

(None yet.)

## Documentation

No user-facing docs change. If `docs/` describes which commands run mid-turn or from a device, verify it still matches (grep `docs/` for "mid-turn" and "device"). `CHANGELOG.md` gets an internal-refactor line only if the project lists such changes.

## Testing Strategy

Behavior-preserving refactor, so existing `fontaine-tui` tests (`ui/tests.rs`, `tests/`, `commands.rs` unit tests) are the primary net; run `cargo test -p fontaine-tui` after each step.

New unit tests:
- `common_action` per `Deferral`: each shared action either runs or is stored in the matching `pending_*` field, and an unlisted action is returned unchanged.
- The drifted arms: `RetryDenied` is ignored under a prompts-only wait and runs elsewhere; `Command{Exit}` from the replay and sign-in loops quits; `CycleMode` calls `review_afk_exits` where decided.
- Table: every `Command` variant with a builtin name has a `BUILTINS` row; `runs_mid_turn`/`device_allowed` results equal the old lists for every builtin (pin the full set once before refactor, then keep as the assertion); Android `DEVICE_COMMANDS` equals the `device` rows by name and order.

Then the CI core steps from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`. Terminal layout is untouched, so no tmux run is needed.

## Open Questions

- Should `CycleMode` in the turn loops also call `review_afk_exits`? Decide per loop from `cycle_mode`'s second argument and `review_afk_exits`'s contract; keep any difference with a comment.
- Is `Command::Exit` in `run_immediate_inner` dead? Verify against `app.rs:2656` and the turn loops.
