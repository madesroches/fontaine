# Model Role Lists Fall Through When an Entry Cannot Serve Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1080

## Overview

A `[models.roles]` list is an ordered preference list, but today only a quota-class failure moves
it to its next entry. An entry that cannot serve at all — a refused or missing login, a CLI that
will not run, a listing that fails, a model the account no longer offers — is a hard failure on
every path: session start resolves `entries[0]` and nothing else, a subagent spawn resolves its
list's active entry and nothing else, and a one-shot job treats a start entry that does not
resolve as fatal. A role list `["max/opus", "opencode-go/deepseek-v4.1-flash"]` therefore dies on
`max/opus` while its second entry would have served.

This widens the fall-through contract from "out of quota" to "cannot serve": one classification
shared by the run-time classifier and the resolve path, and a walk of the list wherever an entry is
resolved. A list moves on, says so, settles the chain on the entry that worked and records the
move exactly as a quota fall-through does. A single reference (`--model a/m`, `/model a/m`,
`[guardian] model`) has no next entry and reports the failure as it does today.

## Current State

- **Run time.** `turn.rs:579-635`: `quota_reply`, `provider_falls_through`, `report_falls_through`,
  `falls_through`, `error_falls_through` accept only HTTP 402/429/529, a quota machine code and a
  `claude-subscription` `ErrorKind::Limit`. `TurnFailure` (`turn.rs:86-100`) carries that as
  `falls_through: bool` plus `class: Option<&'static str>`; `drive` (`turn.rs:757-791`) cuts retries
  for a falling-through error and fills the failure. `turn.rs:1213` and `:1279` assert that a 401
  and `ErrorKind::Auth` do not fall through.
- **Resolution.** `models.rs:880-900` `resolve_with` resolves `main_chain.entries[0]` only.
  `models.rs:1185-1215` `Switcher::run_through` maps a start-entry resolve failure to the outer
  (fatal) `Err` and a later entry's to the inner (skipped) one. `models.rs:59-125` `ModelError` has
  two variants: `Config(ConfigError)` for everything the config is blamed for — including a
  missing credential, since `resolve_main_model` wraps `client_for`'s reason in `config_error` —
  and `Provider { message, source }` for a failed listing.
- **The skip loop already exists.** `child_runner.rs:1404` `switch_child` walks an order of
  entries, skips each that does not resolve (warning and noting it), settles the shared chain when
  it may, rebuilds the child's agent and calls `record_model_fall_through`. `agent/models.rs:432`
  `fall_through` does the same for the main chain. Both are reached only when a turn fails with
  `falls_through`.
- **Spawn.** `child_runner.rs:443` `model_for` resolves one entry: `chain.entries[chain.active()]`
  for `ModelSpec::Named` / `ModelSpec::List` (`:489-512`), and `switcher.main(text)` for
  `ModelSpec::Model`.
- **Callers of the one-shot path** (`Switcher::run_through`): compaction (`session.rs:734` marks the
  failure `falls_through`), advisor (`agent/advisor.rs:85`), critique (`fontaine/src/auto_mode.rs:323`),
  the setup scan (`project_env.rs:399`, and the terminal UI's own at
  `fontaine-tui/src/ui/commands/auto_mode_setup.rs:239`), the goal evaluator (`agent/goal.rs:124`).
  All five pass `turn::error_falls_through`, so widening the classifier reaches them at run time;
  what they announce does not. The notices at `auto_mode.rs:332`, `auto_mode.rs:596` and
  `auto_mode_setup.rs:239`, and the record `agent/goal.rs:159` writes, all hard-code the class
  `"quota"`, and none of them can carry a skipped entry's reason (Design 5).

## Design

### 1. One "cannot serve" classification (`core/turn.rs`)

```rust
/// Why a failed request moves a model list to its next entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// The account's quota ran out or the endpoint is overloaded.
    Quota,
    /// This entry cannot serve: the credential was refused, the CLI is signed out or will not
    /// run, or the model is gone.
    Unavailable,
}

impl Unusable {
    /// The words `fall_through_notice` uses after the entry's name.
    pub fn phrase(self) -> &'static str {
        match self {
            Unusable::Quota => "is out of quota",
            Unusable::Unavailable => "is unavailable",
        }
    }
}
```

`provider_unusable(&ProviderError) -> Option<Unusable>` is the single classifier:

- `Some(Unusable::Quota)` exactly as `provider_falls_through` does today: 402/429/529, a
  `QUOTA_CODES` or window code, or `claude_error(error).kind == Limit`.
- `Some(Unusable::Unavailable)` for HTTP 401, 403 or 404, `ProviderError::InvalidAuthentication`,
  and a `claude-subscription` error whose kind is `Auth`, `NotSignedIn`, `Plan`, `Cli`, `Version`,
  `Environment` or `Catalog`. The `ErrorKind` match is exhaustive, so a new kind must be placed:
  `UsageCredits` (the model bills credits) and `SetupTimeout` (a probe that timed out) stay out,
  as do `Protocol` and `Unsupported`; the first two are a retry or a billing report, the last two
  are adapter bugs that another model would hide.
- `None` for 400/413/422, 5xx, a transport error, a cancelled run and Fontaine's own token or cost
  caps.

`report_unusable(&ErrorReport) -> Option<Unusable>` reads the same statuses and codes off a relayed
report. `unusable(&PromptError) -> Option<Unusable>` dispatches between them. The four existing
predicates (`provider_falls_through`, `report_falls_through`, `falls_through`,
`error_falls_through`) stay, each `..._unusable(...).is_some()`, because the one-shot callers pass
them as `Fn(&E) -> bool` closures.

`TurnFailure.falls_through: bool` becomes `unusable: Option<Unusable>`, with
`pub fn falls_through(&self) -> bool` for its five readers (`run.rs:492`, `child_runner.rs:1218`,
`fontaine-tui/src/ui/turn.rs:1222`, `tests/turn_recovery.rs:500`,
`tests/usage_pause_turn.rs:120`). `run.rs:309`, `child_runner.rs:1323` and
`fontaine-tui/src/ui/turn.rs:1225` pass the `Unusable` on to the notice.
`AgentRuntime::fall_through(class, tried)` (`agent/models.rs:432`) takes it too, as
`fall_through(class, why, tried)`, which updates its eight callers: `run.rs:309`,
`fontaine-tui/src/ui/turn.rs:1225`, `tests/model_roles_runtime.rs:85`, `:97`, `:120`, `:141`,
`:161` and `tests/roles_runtime.rs:168`.

Two things follow with no further code:

- `drive` (`turn.rs:758`) already chooses `policy.for_quota()` on `falls_through`, so a dead
  account is no longer retried with the full backoff before moving on. The doc comment on
  `QUOTA_MAX_RETRIES` in `retry.rs` says "quota-class"; it becomes "a failure a model list moves on
  from".
- Compaction marks its failure `falls_through` from `provider_falls_through`, so an unusable
  compaction entry walks the role like a spent one.

### 2. The resolve-time failure kinds (`core/models.rs`)

`ModelError` gains the distinction between a broken list and an entry that cannot serve, as
variants so every producer must choose one (no regex, no message sniffing):

```rust
pub enum ModelError {
    /// The config is wrong: a bad reference, an unknown account, an account whose network
    /// settings will not load.
    Config(ConfigError),
    /// The entry cannot serve: no usable credential, a listing refused, failed or timed out.
    Unavailable { message: String, source: Option<Box<ProviderError>> },
    /// The account answered and does not offer (or refuses) this model.
    NotOffered { message: String, source: Option<Box<ProviderError>> },
}
```

- `Provider` is renamed `Unavailable`; `list_models` (`models.rs:735-750`) is its only producer
  today.
- `not_offered` / `unknown_model` (`models.rs:669-701`) produce `NotOffered`.
- `resolve_main_model`'s `client_for` failure (`models.rs:768`) produces `Unavailable`. The
  `account_network` failure just above it stays `Config`: an unreadable `[accounts.x]` is the
  user's to fix, and a list must not walk past it.
- `exit_code()` keeps today's codes: `Config` and `NotOffered` 2, `Unavailable` 1.
- `is_not_signed_in()` checks the `source` of both `Unavailable` and `NotOffered`.
- `pub fn unusable(&self) -> bool` — `Unavailable` or `NotOffered`, never `Config`. This is the
  single rule every walk below asks.
- `pub fn class(&self) -> &'static str` names the failure for a notice and the
  `model_fell_through` record: the `claude-subscription` kind's code (`auth`, `not_signed_in`,
  `plan`, `cli`, `version`, `environment`, `catalog`), else `unauthorized` when
  `is_unauthorized(&source)`, else `listing_failed`, and `not_offered` for `NotOffered`. This
  needs `ErrorKind::code(self) -> &'static str` in `providers/claude_subscription/mod.rs`, beside
  the enum.

`fontaine/src/lib.rs:1146` `setup_can_help` gains the new variants: all three mean adding an
account, signing in or picking a model could help.

### 3. One walk of the list (`core/models.rs`)

```rust
/// What one entry of a chain resolved to.
pub struct ChainEntry {
    pub index: usize,
    pub handle: ModelHandle,
    pub listing: Listing,
}

impl Switcher {
    /// Resolves the first entry of `chain` from `start` on that can serve, calling `skipped` for
    /// each unusable entry passed over. A start entry's error that is not `unusable` is returned
    /// at once; a later entry's is a skip. When nothing can serve, the start entry's failure is
    /// returned, so a broken list fails exactly as it does today.
    pub async fn chain_entry(
        &self,
        chain: &ModelChain,
        start: usize,
        what: &str,
        mut skipped: impl FnMut(&ModelRef, &ModelError),
    ) -> Result<ChainEntry, ModelError>
}
```

The order is `[start]` followed by `chain.fall_through_order(start)`, the order the quota path
already walks. Each candidate goes through `resolve_main_model`, so a skip is a full resolution
(credential, client, listing, model check) and nothing is probed before it is needed.

`skipped` is told which entry the walk passed over and what failed, and it cannot write a
fall-through record itself: the record stores the entry that served as its `to`, which is known
only once the walk returns. A caller that records collects the `(reference, class)` pairs it is
handed and writes them after the return, taking `to` from `ChainEntry.index`.

### 4. Where the walk is used

| Resolver | Today | After |
|---|---|---|
| `resolve_with` (session start, `models.rs:880`) | `entries[0]` only | `chain_entry(&main_chain, 0, "model", …)`, then `main_chain.settle(index)`. Each skip is a startup `Notice::warning`. Nothing resolving returns the start entry's error, as today. |
| `model_for` (`child_runner.rs:489`, `Named`/`List`) | `chain.entries[chain.active()]` | `chain_entry(&chain, chain.active(), "model", …)` with `settle` via `list`; the callback warns and collects each skip's `(reference, class)`, and once the walk returns `model_for` writes `record_model_fall_through(&id, role, from, to, class)` for each, with `to` the chain's entry at `ChainEntry.index` |
| `Switcher::run_through` (`models.rs:1197`) | start entry's resolve error is fatal | `Err(e) if e.unusable()` becomes the inner `Err(unresolved(reference, e))`, which the chain skips and reports through the caller's own `unresolved` closure; a `Config` error stays fatal |
| `install_main_chain` (`/model`, `agent/models.rs:367`) | `entries[0]` only | `chain_entry(&list, 0, "model", …)`, `list.settle(index)`, each skip warned |

Every other resolution stays single-entry, and that is the whole of "explicit choices stay loud":
`--model a/m`, `/model a/m`, a per-call `agent` `model`, `ModelSpec::Model` and
`[guardian] model` are chains of one entry, and a chain of one has nothing to skip to.
`build_guardian` never uses a chain and is untouched.

`model_for` warns through `self.approver` as it collects and writes the records from
`self.state` after the walk; the record is `Record::ModelFellThrough`, which is self-contained (it
names the agent, role, from, to and class), so it reads correctly whether it lands before or after
the spawn record.

### 5. Notices and records

`fall_through_notice(subject, from, to, class, why: Unusable)` renders
`{subject}: {from} {why.phrase()} ({class}); continuing on {to}`:
`main: max/opus is unavailable (auth); continuing on opencode-go/deepseek-v4.1-flash`.

- `class` stays what the `model_fell_through` record has always carried: `TurnFailure::class` at run
  time, `ModelError::class()` at resolve time. `FallThrough` (`agent/models.rs:57`) and
  `SwitchRequest` (`child_runner.rs:1391`) carry the `Unusable` alongside it.
- A one-shot job's move reaches the caller that announces it on `Through`, which gains
  `moved: Option<Moved>` for `Moved { why: Unusable, class: &'static str }`. `Switcher::run_through`
  fills it from the skipped entry's `ModelError` (`Unusable::Unavailable`, its `class()`) or, on a
  run-time failure, from `turn::error_moved(&(dyn Error + 'static)) -> Option<Moved>`, which walks
  `source()` as `error_falls_through` does (`error_falls_through(e)` becomes
  `error_moved(e).is_some()`). `ModelChain::run_through`, `Switcher::run_through` and
  `ChainJob::run` take one more closure, `moved: impl Fn(&E) -> Option<Moved>`, asked only about an
  error `falls_through` accepted, so the four `Fn(&E) -> bool` predicates stay as they are. Each
  announcer then reads `Moved` instead of a literal: `agent/goal.rs:159` (`FallThrough` gains the
  `Unusable`), `fontaine/src/auto_mode.rs:332` and `:596` (`ScanRun` gains `moved`), and
  `fontaine-tui/src/ui/commands/auto_mode_setup.rs:239`. `CompactResult` carries no class, so
  compaction's closure is `|_| None` and its move stays `quota`.
- A resolve-time skip at session start is a `Notice::warning` (no session state exists yet);
  everywhere else it is `Approver::warn`, as a quota skip is.
- The status bar already shows the model actually serving.

### 6. What does not change

- Unknown accounts, unknown roles and cycles stay load errors (exit 2) — `Roles::from_config`,
  and `ModelError::Config` from a `[model] model` naming an unknown account stays fatal to the
  walk.
- A single-entry selection errors naming the reason, with today's exit code.
- The guardian never falls through, and no config value turns the walk off.

## Implementation Steps

1. `core/turn.rs`: add `Unusable`, `Moved`, `provider_unusable`, `report_unusable`, `unusable`,
   `error_moved`; turn the four predicates into wrappers; change `TurnFailure` to
   `unusable: Option<Unusable>` with `falls_through()`, and update its five readers (`run.rs:492`,
   `child_runner.rs:1218`, `fontaine-tui/src/ui/turn.rs:1222`, `tests/turn_recovery.rs:500`,
   `tests/usage_pause_turn.rs:120`); add `ErrorKind::code` in
   `providers/claude_subscription/mod.rs`. Fix `retry.rs`'s doc comment.
2. `core/models.rs`: `ModelError::{Unavailable, NotOffered}` with `unusable()`, `class()`,
   `is_not_signed_in()` covering both; `Switcher::chain_entry`, whose `skipped` callback only
   reports what it is handed.
3. `core/model_roles.rs`: `fall_through_notice` takes `Unusable`; `Through` gains `moved` and
   `ModelChain::run_through` the `moved` closure.
4. `core/models.rs::resolve_with`: walk and settle the main chain, collect skips into `notices`.
5. `core/models.rs::Switcher::run_through`: skip an unusable start entry; take the `moved` closure
   and fill `Through::moved` from the skip or from the run-time failure.
6. `core/child_runner.rs`: `model_for` walks `Named`/`List`, warning as it collects and writing the
   records once the walk returns; `fall_through_child` and `fall_back_child` pass the failure's
   `Unusable` and drop their hard-coded `"quota"`.
7. `core/agent/models.rs`: `fall_through` takes the `Unusable`; `FallThrough` and
   `announce_fall_through` carry it; `install_main_chain` walks and settles; `run.rs:309`,
   `fontaine-tui/src/ui/turn.rs:1225`, `tests/model_roles_runtime.rs` and
   `tests/roles_runtime.rs:168` pass it.
8. The one-shot announcers: `core/agent/goal.rs` `ChainJob::run` takes the `moved` closure and
   builds its `FallThrough` from `Through::moved` (compaction passes `|_| None`);
   `core/agent/advisor.rs` and `core/project_env.rs`'s `propose_on_chain` pass
   `|e| turn::error_moved(e)`, `ScanRun` gaining `moved`; `fontaine/src/auto_mode.rs:332` and
   `:596` and `fontaine-tui/src/ui/commands/auto_mode_setup.rs:239` render their notices and
   records from it.
9. `fontaine/src/lib.rs` `setup_can_help`.
10. Docs (below), then the tests (below).
11. One dated line at the end of `### Providers` in `tasks/fontaine_harness_plan.md`, superseding
    the 2026-11-08 "only on a 402, 429 or 529 or a `claude-subscription` plan limit" line: a list
    now also moves on when an entry cannot serve, and the classes that never move on.

## Files to Modify

- `rust/fontaine-sdk/src/core/turn.rs`
- `rust/fontaine-sdk/src/core/models.rs`
- `rust/fontaine-sdk/src/core/model_roles.rs`
- `rust/fontaine-sdk/src/core/retry.rs` (comment only)
- `rust/fontaine-sdk/src/core/child_runner.rs`
- `rust/fontaine-sdk/src/core/agent/models.rs`
- `rust/fontaine-sdk/src/core/agent/goal.rs`, `rust/fontaine-sdk/src/core/agent/advisor.rs`,
  `rust/fontaine-sdk/src/core/project_env.rs`
- `rust/fontaine-sdk/src/run.rs`
- `rust/fontaine-sdk/src/core/providers/claude_subscription/mod.rs`
- `rust/fontaine/src/lib.rs`, `rust/fontaine/src/auto_mode.rs`
- `rust/fontaine-tui/src/ui/turn.rs`, `rust/fontaine-tui/src/ui/commands/auto_mode_setup.rs`
- `docs/configuration.md`, `docs/agents.md`, `docs/headless.md`, `docs/tools.md`,
  `docs/guardian.md`, `docs/architecture.md`, `docs/claude-subscription.md`
- `tasks/fontaine_harness_plan.md` (one Decisions line)
- Tests: `rust/fontaine-sdk/src/core/turn.rs`, `rust/fontaine-sdk/src/core/model_roles.rs`,
  `rust/fontaine-sdk/tests/model_roles_runtime.rs`, `rust/fontaine-sdk/tests/turn_recovery.rs`,
  `rust/fontaine-sdk/tests/usage_pause_turn.rs`, `rust/fontaine-sdk/tests/roles_runtime.rs`,
  `rust/fontaine-sdk/tests/claude_subscription.rs`, `rust/fontaine/tests/model_roles.rs`

## Trade-offs

- **Widen the existing classifier rather than add a second "unavailable" path.** One function
  decides, so the run-time and resolve-time answers cannot drift, and the five one-shot callers
  take the wider classification without a path of their own.
- **Skip in a list, never in a lone reference.** The alternative — a config switch to enable
  skipping — would make the same broken entry loud or quiet by configuration. The list itself is
  the user's statement that a second choice is acceptable.
- **`NotOffered` separate from `Unavailable`.** Both skip, but a wrong model id keeps exit code 2
  (a config problem) while a dead credential keeps 1 (the run's problem), which is what scripts
  already see today.
- **No eager probing.** An entry is resolved when it is needed, so a five-entry list does not turn
  startup into five listings.

## Decisions

- A `claude-subscription` `UsageCredits` failure and `SetupTimeout` do not move a list on: the
  first is a billing report the user must act on, the second a probe that timed out and may
  succeed on retry.

## Documentation

- `docs/configuration.md` §"Falling through to the next entry": the opening sentence and the error
  list (add the unusable classes; say what still never moves on: 400/413/422, 5xx, transport,
  Fontaine's own budgets), a bullet for the resolve-time walk with its warning, and the closing
  "Falling through reacts to what happens at run time … never silently skipped" paragraph
  rewritten: a list skips an entry that cannot serve; an unknown account, unknown role or cycle is
  still a load error; a lone reference still reports the failure. The warning example's class word
  is the record's own (`provider_response` for a 429).
- `docs/agents.md` §"Roles and model lists": a spawn on a role starts at the role's current entry
  and skips entries that cannot serve, settling the role on the entry that worked.
- `docs/headless.md`: the fall-through paragraph gains the unavailable case and a signed-out
  account that is skipped; the `claude-subscription` paragraph says a run on such an account exits
  1 before any turn only when no entry of its list can serve.
- `docs/tools.md` (advisor role), `docs/guardian.md` (critique role), `docs/architecture.md` (the
  `model_fell_through` event): "runs out of quota" becomes "cannot serve".
- `docs/claude-subscription.md`: the headless startup paragraph ("A headless run never offers
  anything: it exits 1 before any turn …") and the Failures row for a CLI that is missing,
  too old or not signed in, a wrong plan or a conflicting variable gain the qualifier their two
  neighbouring rows already carry — that holds when no entry of the list can serve; a `Protocol`
  failure still stops the run.

## Testing Strategy

Unit (`turn.rs`):

- Which statuses are `Quota`, which `Unavailable`, which neither: 402/429/529 quota;
  401/403/404 and `InvalidAuthentication` unavailable; 400/413/422 and 500/503 neither. Both the
  provider and the relayed-report form.
- An unusable `claude-subscription` kind returns `Unavailable` for `Auth`, `NotSignedIn`, `Plan`,
  `Cli`, `Version`, `Environment`, `Catalog`; `Limit` stays `Quota`; `Protocol`, `Unsupported`,
  `UsageCredits` and `SetupTimeout` return none. The two existing assertions that a 401 and
  `ErrorKind::Auth` do not fall through are replaced by these.
- `fall_through_notice` renders both phrases (a pure function, in `model_roles.rs`).

Unit (`models.rs`): `ModelError::unusable()` and `class()` and the exit codes for the three
variants; a `Config` error is never unusable.

Integration, `rust/fontaine-sdk/tests/model_roles_runtime.rs` (wiremock, no live call):

- A main list whose first entry's account has no credential starts on the second entry: `main` is
  entry 2, the chain's active entry is 1, a startup warning names entry 1 and why, and the second
  account's mock got the request.
- A main list whose first entry names a model its account does not offer starts on the second.
- A main list whose first entry names an unknown account fails with that entry's error and exit
  code 2, and the second entry's mock gets nothing.
- A main list whose first entry's listing answers 401 starts on the second.
- An advisor consult — `ChainJob::run`, the layer that renders the notice over a `Through` that
  only reports the move — on a list whose start entry has no credential serves the second entry
  and warns `advisor: … is unavailable (…); continuing on …` — the case that is fatal today.
- A negative pair: a list whose first entry answers 400, and one that answers 500, fail the turn
  and never reach the second entry.

Integration, `rust/fontaine/tests/model_roles.rs` (the existing `Endpoint` harness):

- A main list whose first entry answers 401 to the turn falls through and the turn completes on
  the second message, as the 429 test does; likewise 403 and 404. The warning says "is
  unavailable".
- A subagent spawned on a role whose first entry has no credential runs on the second entry, the
  role's shared chain settles there, and the ledger and the audit log carry the
  `model_fell_through` record naming the role and both entries.
- An `agent` call naming a list walks it; one naming a single dead reference still returns the
  tool error.

Integration, `rust/fontaine-sdk/tests/claude_subscription.rs` (the portable CLI double, never the
real binary):

- A role list `["claude/sonnet", "ok/m1"]` where the double reports nobody signed in (`auth:
  {"loggedIn": false}`) resolves to `ok/m1` at startup with a warning naming the claude account,
  and the double received no query frame. This is the bug from the issue, pinned.

## Manual Verification

None: every behavior above is reachable from a test with a constructed config, so none of it is
left to hand checking.

## Open Questions

- **Does a `claude-subscription` model the listing refuses for drawing on paid usage credits skip
  its list, or stop it?** The listing refuses it as a `Refused` row
  (`providers/claude_subscription/mod.rs:600-605`, surfaced by `not_offered` at `models.rs:770`),
  which Design 2 makes `NotOffered` — `unusable()`, so the walk skips it — while the Decisions line
  above keeps a run-time `ErrorKind::UsageCredits` failure from moving a list on, as a billing
  report the user must act on. The same billing fact arrives by two paths, and
  `unavailable_reason` returns the same `String` reason for a credit refusal as for a model with
  no catalog facts, so which of them should stay fatal is a product choice the code cannot settle.
- **Should `ModelError::class()` name a class for an entry with no usable credential or
  connection?** `client_for` (`models.rs:564-602`) returns `Result<Client, String>`, so the
  `Unavailable` that `resolve_main_model`'s failure carries has `source: None`; `class()` falls
  through to `listing_failed` though no listing ran, and the issue's headline case (`max/opus` with
  a missing credential) is warned and recorded as `unavailable (listing_failed)`. Whether to add a
  class word for it — the codebase has none today — as a `class()` case, or to give that
  `Unavailable` a source `class()` can read, is the choice to make.
