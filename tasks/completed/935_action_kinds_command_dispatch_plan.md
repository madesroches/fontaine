# TUI Action Kinds and Command Dispatch Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/935

## Overview

Two hand-sync hazards remain in the TUI after #853. Every input loop names, one by one, the
`Action` variants it ignores, so a new dialog answer needs an edit in five loops. And the
immediate/queued split for slash commands lives in three places: the `BUILTINS` table's `mid_turn`
column, an "already run" arm in `dispatch_inner`, and a reverse arm in `run_immediate_inner`. These
must agree, but the compiler does not check that. This change groups `Action` into kinds so the
loops match on the kind. It also makes the table the one place a command's immediate/queued
classification is decided.

## Current State

### `Action` and the five loops

`Action` (`rust/fontaine-tui/src/app.rs:70-156`) has 38 flat variants. `common_action` and
`common_action_now` (`rust/fontaine-tui/src/ui/actions.rs`) handle the shared arms: the
unavailable-guardian and usage-pause answers, agent/job kills and messages, and the session changes
(queued under `Deferral::Queue`, run under `Deferral::Now`). Each caller then matches the rest
exhaustively, with a long `=> {}` arm naming every variant it ignores:

- `serve_while` — `rust/fontaine-tui/src/ui/turn.rs:571-603`
- the replay loop — `rust/fontaine-tui/src/ui/turn.rs:1153-1184`
- `attempt` (the turn loop) — `rust/fontaine-tui/src/ui/turn.rs:1566-1594`
- the idle loop — `rust/fontaine-tui/src/ui/mod.rs:1142-1168`
- the sign-in loop — `rust/fontaine-tui/src/ui/accounts.rs:350-383`

The dialog answers (`Guardian`, `UsagePause`, `Server`, `Pairing`, `GuardianOff`, `CopyTicket`,
`Bug`, `AfkReview`, `SkillTrust`, `PluginApprove`, `SetupReview`, `SetupComposition`) are produced
in one place, `App::handle_key`'s `Layer::Dialog` and ticket branches (`app.rs:1541-1600`), which
reads #933's `App::top_layer()`. They are consumed either by `common_action` (`Guardian`,
`UsagePause`), by `act_on` (`CopyTicket`, `ui/mod.rs:144-154`), by the wait loops in `ui/commands/afk.rs:148` and
`ui/commands/guardian.rs:64` (`CopyTicket`, read through `dialog_input` rather than `act_on`), by
`dialog_input` (`Pairing`, `ui/remote.rs:1161-1172`), or by the dedicated wait loop of the command that opened the dialog
(`ui/commands/{afk,auto_mode_setup,bug,guardian,plugin,skills}.rs`, `ui/mcp.rs:95`). No input loop
does anything with them; each just lists them.

### Commands

`Command::runs_mid_turn` (`rust/fontaine-tui/src/commands.rs:344`) reads each `BUILTINS` row's
`mid_turn: MidTurn` (`Yes` / `No` / `WhenBare`). `App::queue_during_turn` (`app.rs:2562`) uses it to
run a command at once mid-turn (`Action::Command`) or queue it. Then:

- `dispatch_inner` (`ui/mod.rs:1405`) starts with `if command.runs_mid_turn() { run_immediate }`.
  Its exhaustive match ends with an arm listing the immediate set as "already run", which does
  nothing (`ui/mod.rs:1618-1637`).
- `run_immediate_inner` (`ui/mod.rs:1651`) handles the immediate set. Its exhaustive match ends with
  the reverse list, which also does nothing (`ui/mod.rs:1689-1720`).

If a row moves from `Yes` to `No` and the dispatch arms are not touched, the command silently does
nothing at the idle prompt: it reaches the "already run" arm, which nothing ran. If a row moves from
`No` to `Yes`, the command silently does nothing mid-turn and at idle: it reaches the reverse arm.
`runs_mid_turn_marks_the_immediate_ui_set_and_nothing_else` (`commands.rs:1452`) checks only the
table.

## Design

### 1. `Action` kinds

Three grouped payload enums go in `app.rs` beside `Action`, all `#[derive(Clone, Debug, PartialEq)]`:

```rust
/// A human's answer to a one-off dialog, or a key a dialog turned into a request.
pub enum DialogAnswer {
    Guardian(UnavailableAnswer),
    UsagePause(UsagePauseAnswer),
    Server(bool),
    Pairing(bool),
    GuardianOff(bool),
    /// `c` in the ticket dialog.
    CopyTicket,
    Bug(crate::bug_prompt::BugAnswer),
    AfkReview(bool),
    SkillTrust(bool),
    PluginApprove(bool),
    SetupReview(bool),
    SetupComposition(Option<fontaine_sdk::core::composition_offer::Offer>),
}

/// A change to the session or the settings: run by a loop that holds `&mut AgentRuntime`,
/// stored for `drain_deferred` by one that does not.
pub enum SessionChange {
    PickModel(PickerPurpose, String),
    ResumeSession(String),
    Accounts(AccountsKey),
    Roles(RolesKey),
    Config(ConfigKey),
    OpenPicker(ModelSlot),
    OpenAccounts,
    OpenRoles,
}

/// A request about a running subagent or background job, served by every loop.
pub enum AgentRequest {
    Kill(String),
    Message { id: String, text: String },
    KillJob(String),
}
```

`Action` keeps the loop-control variants (`None`, `Submit`, `AttachClipboard`, `Queue`, `Command`,
`EditQueued`, `Shell`, `CycleMode`, `Interrupt`, `Quit`, `RetryDenied`, `SelectRewind`, `Rewind`,
`OpenRewind`, `CancelWakeup`) and gains `Dialog(DialogAnswer)`, `Session(SessionChange)` and
`Agent(AgentRequest)`, replacing the 23 variants those three absorb. Each variant's doc comment moves
with it.

`RetryDenied` stays a top-level variant. `common_action` gates it on `retry`, and a loop that runs
with `retry` off must choose what to do with it (`serve_while` drops it). `SelectRewind`, `Rewind`
and `OpenRewind` also stay top-level, because the loops treat them differently (idle runs them; the
turn and sign-in loops close the picker).

Consumers:

- `common_action` matches `Action::Dialog(DialogAnswer::Guardian(..) | DialogAnswer::UsagePause(..))`,
  every `AgentRequest` variant (all three always handled), and, under `Deferral::Queue`, every
  `SessionChange` variant, each in its own arm. Under `Deferral::Now` it returns `Session` unchanged, as today.
- `common_action_now` matches every `SessionChange` variant and returns `ResumeSession` explicitly, as today.
- None of these inner matches ends in a catch-all `other =>`: otherwise a new `SessionChange` variant would compile and be silently dropped by the loops' `Action::Session(_)` ignore arm.
- `act_on` matches `Action::Dialog(DialogAnswer::CopyTicket)`, as do the wait loops in
  `ui/commands/afk.rs` and `ui/commands/guardian.rs`; `dialog_input` matches
  `Action::Dialog(DialogAnswer::Pairing(_))`.
- The idle loop and the replay loop keep their explicit `Action::Session(SessionChange::ResumeSession(id))`
  handler arm ahead of the `Action::Session(_)` ignore arm, because `common_action_now` returns it on purpose.
- Each dialog wait loop matches `Action::Dialog(DialogAnswer::X(answer))`.
- `App::handle_key` builds `Action::Dialog(DialogAnswer::X(..))`. Its `map(Action::X)` calls become
  `map(|a| Action::Dialog(DialogAnswer::X(a)))`, or a small `fn dialog(answer: DialogAnswer) -> Action`
  helper if that reads better. The pickers and panels build `Action::Session(..)` and
  `Action::Agent(..)`.
- `ends_sign_in` (`ui/accounts.rs:30`) matches `Action::Session(SessionChange::Accounts(AccountsKey::CancelSignIn))`.
- `remote/client_ui.rs:469-499` already ends in `_ => self.local(HOST_SIDE)` and needs no change.

Each of the five loops keeps an exhaustive match with no wildcard. Its ignore arm names only the
loop-control variants it does not handle, plus the three kinds: `Action::Dialog(_) |
Action::Session(_) | Action::Agent(_)`. A new dialog answer, session change or agent request is
then a new variant of a payload enum and needs no edit in any loop. A new loop-control variant still
fails to compile in every loop until each one decides what to do with it, which is the intended
pressure.

`common_action`'s doc keeps its note that a `RetryDenied` with `retry` off comes back for the caller
to ignore. Its "Everything not handled here is returned" stays true.

### 2. Command dispatch: one classification

The `BUILTINS` row's `mid_turn` column stays the single place a command is classified. It is the
"put the handler kind in each `Builtin` row" option from the issue, and the column already exists.
Both matches stop encoding that classification:

- **`dispatch_inner`**: the arm listing the immediate set stops doing nothing and runs the
  synchronous handler: `Command::Help | … | Command::Plugin(_) => { self.run_immediate(runtime,
  &command); Continue(CommandOutcome::Done) }`. The early `if command.runs_mid_turn()` return is
  removed, so this arm is the only idle path and there is no fast path. Bare `/mcp` is caught by the
  `Command::Mcp(argument)` arm (`mcp_command` turns `""` into `McpRequest::List`), and the `Skills`
  and `Plugin` arms are guarded on a non-empty argument, so their bare forms fall through to the
  immediate arm. A command whose row moves from `Yes` to `No` still runs at idle, and after a turn
  when queued, through the same handler. Moving the row is then a one-place change.
- **`run_immediate_inner`**: its reverse arm (`AddDir | Afk | … | Other`) is reached only when the
  table marks a command immediate that has no synchronous handler. The table cannot do that
  correctly: those handlers need `&mut AgentRuntime` or an await, which the mid-turn loops do not
  have. The arm becomes a loud invariant: `unreachable!("/{} is marked to run mid-turn but has no
  synchronous handler", command.name().unwrap_or("?"))`. The `Mcp(_)`, `Skills(_)` and `Plugin(_)`
  arms already handle their bare forms in the immediate match, and their argument forms never reach
  `run_immediate` because `runs_mid_turn` is false for them. So the `WhenBare` rows stay correct.
- **A test pins the remaining dependency**: every row whose command `runs_mid_turn()` has a
  synchronous handler. The test builds each `BUILTINS` row's command with `""` and with `"x"`. For
  every result where `runs_mid_turn()` is true, it calls `run_immediate` on the test `Ui` from
  `ui/tests.rs` (built with the existing `ui()`/`runtime()` helpers; `wake: None` makes the remote
  paths inert, and `user_config: None` is accepted by `open_config`) and expects no panic. A row flipped from `No` to `Yes` without a handler fails this
  test instead of silently doing nothing in the TUI.

## Implementation Steps

1. `app.rs`: add `DialogAnswer`, `SessionChange` and `AgentRequest`; restructure `Action`; update
   `handle_key` and every other constructor in `app.rs` (pickers at ~1620-1730, agents panel ~1755,
   agent list ~1955, `MessageAgent` ~2510) and the `app.rs` tests that compare actions.
2. `ui/actions.rs`: rewrite `common_action` / `common_action_now` over the kinds.
3. `ui/mod.rs`: `act_on` (`CopyTicket`), the idle loop's match (keeping its `ResumeSession` arm), and the command dispatch changes
   (`dispatch_inner` immediate arm runs the handler; `run_immediate_inner` reverse arm becomes
   `unreachable!`).
4. `ui/turn.rs` (three loops; the replay loop keeps its `ResumeSession` arm), `ui/accounts.rs` (sign-in loop and `ends_sign_in`),
   `ui/remote.rs` (`dialog_input`), `ui/mcp.rs`, `ui/commands/{afk,auto_mode_setup,bug,guardian,plugin,skills}.rs`:
   update matches and ignore arms.
5. `ui/tests.rs`: update existing action constructors; add the immediate-handler test
   (`every_command_marked_mid_turn_has_a_synchronous_handler`) (see Design §2). Add a dispatch test that `dispatch_command` on `/todos` toggles the todo list
   exactly once.
6. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test -p fontaine-tui`.

## Files to Modify

- `rust/fontaine-tui/src/app.rs`
- `rust/fontaine-tui/src/ui/actions.rs`
- `rust/fontaine-tui/src/ui/mod.rs`
- `rust/fontaine-tui/src/ui/turn.rs`
- `rust/fontaine-tui/src/ui/accounts.rs`
- `rust/fontaine-tui/src/ui/remote.rs`
- `rust/fontaine-tui/src/ui/mcp.rs`
- `rust/fontaine-tui/src/ui/commands/{afk,auto_mode_setup,bug,guardian,plugin,skills}.rs`
- `rust/fontaine-tui/src/ui/tests.rs`

## Decisions

- 2026-12-16: a typed `DialogAnswer` enum instead of the issue's `DialogAnswer(DialogKind, Answer)`, so each wait loop's match stays compiler-checked.
- 2026-12-16: an extra `AgentRequest` kind beyond the issue's list, since kills and messages are listed in every loop's ignore arm too.
- 2026-12-16: table-driven classification with an `unreachable!` reverse arm in `run_immediate_inner`, instead of merging the two command matches.

## Documentation

None: internal refactor with no user-visible behavior change. `CHANGELOG.md` gets one `Changed` entry when the PR is opened, as for the other internal refactors.

## Testing Strategy

All unit tests in `fontaine-tui`:

- Existing tests stay green after mechanical constructor updates. They cover each dialog's answer
  path, `common_action` queue/now, and `ends_sign_in`.
- New: `every_command_marked_mid_turn_has_a_synchronous_handler`.
- New: a dispatch test that an immediate command dispatched at idle (`dispatch_command`) runs its
  handler exactly once (e.g. `/todos` toggles the todo list once).
- The existing `runs_mid_turn_marks_the_immediate_ui_set_and_nothing_else` stays as the table check.
