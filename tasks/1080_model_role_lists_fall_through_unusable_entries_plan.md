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
  for a falling-through error and fills the failure. `turn.rs:1217` and `:1279` assert that a 401
  and `ErrorKind::Auth` do not fall through.
- **Resolution.** `models.rs:826-849` `resolve_with` resolves `main_chain.entries[0]` only.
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
- **Callers of the one-shot path** (`Switcher::run_through`): compaction (`agent/goal.rs:337`, whose
  failures `session.rs:734` marks with `provider_falls_through`; the chain passes the constant
  `|_| true`), advisor (`agent/advisor.rs:85`, through `ChainJob::run` at `agent/goal.rs:124`),
  critique (`fontaine/src/auto_mode.rs:323`) and the setup scan (`project_env.rs:399`); the
  terminal UI's `auto_mode_setup.rs:239` renders the scan's notice and writes its record, it is
  not a chain walk. The three that classify by error pass `turn::error_falls_through`, so widening
  the classifier reaches them at run time; what they announce does not. The notices at
  `auto_mode.rs:332`, `auto_mode.rs:596` and `auto_mode_setup.rs:239`, and the record
  `agent/goal.rs:159` writes, all hard-code the class `"quota"`, and none of them can carry a
  skipped entry's reason (Design 5).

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
`tests/usage_pause_turn.rs:120`). Its three writers change with it: `TurnFailure::new`
(`turn.rs:108`), `drive`'s literal (`turn.rs:790`) and `wait_out_usage_limit`'s
`failure.falls_through = false` (`turn.rs:672`). `run.rs:309`, `child_runner.rs:1323` and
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

`ModelError` gains the distinction between a broken config, an entry the user must set up and an
entry that cannot serve, as variants so every producer must choose one (no regex, no message
sniffing):

```rust
pub enum ModelError {
    /// The config is wrong: a bad reference, an unknown account, an account whose network
    /// settings will not load.
    Config(ConfigError),
    /// The entry cannot serve until the user sets something up: no usable credential, an
    /// `api_key_env` that is unset or empty, an unsigned `SignIn` account, or a client the
    /// account's provider would not connect.
    Setup { message: String },
    /// A listing was refused, failed or timed out.
    Unavailable { message: String, source: Option<Box<ProviderError>> },
    /// The account answered and does not offer (or refuses) this model.
    NotOffered { message: String },
}
```

- `Provider` is renamed `Unavailable`; `list_models` (`models.rs:735-750`) is its only producer
  today.
- `not_offered` / `unknown_model` (`models.rs:682-698`, `:770-775`) produce `NotOffered`. Both are
  text (`unavailable_reason` answers a `String`), so the variant carries no source.
- `resolve_main_model`'s `client_for` failure (`models.rs:768`) produces `Setup`, which is what
  keeps a lone reference's missing credential at exit code 2. The `account_network` failure just
  above it stays `Config`: an unreadable `[accounts.x]` is the user's to fix, and a list must not
  walk past it.
- A `claude-subscription` model the CLI's listing refuses for drawing on paid usage credits
  arrives as `NotOffered` (`not_offered` reads it from `unavailable_reason`,
  `claude_subscription/mod.rs:539-544`, whose text differs from the no-catalog-facts refusal at
  `:628-633` though both are an untyped `Entry::Refused(String)`), so a list skips it exactly as
  its existing walks already skip any entry that does not resolve (`agent/models.rs:431-448` warns
  and continues on any `Err`, `child_runner.rs:1418-1432` does the same), while a request-time
  `ErrorKind::UsageCredits` failure stays fatal.
- `exit_code()` keeps today's codes exactly: `Config`, `Setup` and `NotOffered` 2, `Unavailable`
  1 — a missing credential, an unset `api_key_env`, an unsigned `SignIn` account and a model the
  account does not offer or refuses stay 2; a listing refused, failed or timed out stays 1.
- `is_not_signed_in()` checks the `source` of `Unavailable` only: a not-signed-in CLI arrives as a
  `ClaudeError` through `list_models` (`models.rs:739-742`).
- `pub fn unusable(&self) -> bool` — `Setup`, `Unavailable` or `NotOffered`, never `Config`. This
  is the single rule every walk below asks.
- `pub fn class(&self) -> &'static str` names the failure for a notice and the
  `model_fell_through` record: `auth`, `not_signed_in`, `plan`, `cli`, `version`, `environment`
  or `catalog` for those `claude-subscription` kinds; every other kind — `SetupTimeout` and
  `Protocol` included — falls through to `unauthorized` when `is_unauthorized(&source)`, else
  `listing_failed`; and `NotOffered` gives `not_offered`. A `Setup` failure carries no provider
  error, so it too falls to `listing_failed` (see Open Questions).

`fontaine/src/lib.rs:1146` `setup_can_help` gains the new variants: every one means adding an
account, signing in or picking a model could help.

### 3. One walk of the list (`core/models.rs`)

```rust
/// What one entry of a chain resolved to: the client is kept for `resolve_guardian`.
pub struct ChainEntry {
    pub index: usize,
    pub client: Client,
    pub handle: ModelHandle,
    pub listing: Listing,
}

/// Resolves the first entry of `chain` from `start` on that can serve, calling `skipped` for
/// each unusable entry passed over. An error that is not `unusable` — `Config` — from any
/// entry, the start's or a later one's, is returned at once. When nothing can serve, the
/// start entry's failure is returned, so a broken list fails exactly as it does today.
async fn chain_entry(
    config: &Config,
    src: &Sources<'_>,
    env: &SharedEnv,
    chain: &ModelChain,
    start: usize,
    what: &str,
    mut skipped: impl FnMut(&ModelRef, &ModelError),
) -> Result<ChainEntry, ModelError>

impl Switcher {
    /// [`chain_entry`] with the session's config and stored credential sources.
    pub async fn chain_entry(
        &self,
        chain: &ModelChain,
        start: usize,
        what: &str,
        skipped: impl FnMut(&ModelRef, &ModelError),
    ) -> Result<ChainEntry, ModelError>
}
```

The order is `[start]` followed by `chain.fall_through_order(start)`, the order the quota path
already walks. Each candidate goes through `resolve_main_model`, so a skip is a full resolution
(credential, client, listing, model check) and nothing is probed before it is needed.

An error that is not `unusable` is never skipped by the `chain_entry` walks: `resolve_with`,
`model_for` and `install_main_chain` all return it at once, so a list holding an unknown account,
an unreadable `[accounts.x]` or another broken reference stops on it. A later entry's `Config`
error in `Switcher::run_through` stays skipped as it is today.

`skipped` is told which entry the walk passed over and what failed, and it cannot write a
fall-through record itself: the record stores the entry that served as its `to`, which is known
only once the walk returns. A caller that records collects the `(reference, class)` pairs it is
handed and writes them after the return, taking `to` from `ChainEntry.index`.

### 4. Where the walk is used

| Resolver | Today | After |
|---|---|---|
| `resolve_with` (session start, `models.rs:826`) | `entries[0]` only | `chain_entry(config, &stored, &params.env, &main_chain, 0, "model", …)`, then `main_chain.settle(index)`; `resolve_guardian` takes the entry's client. Each skip is a startup `Notice::warning`. Nothing resolving returns the start entry's error, as today. |
| `model_for` (`child_runner.rs:489`, `Named`/`List`) | `chain.entries[chain.active()]` | `chain_entry(&chain, chain.active(), "model", …)`, then `chain.settle(entry.index)` and `ChildList.index` set to `entry.index`; the callback warns and collects each skip's `(reference, class)`, and once the walk returns `model_for` writes `record_model_fall_through(&id, role, from, to, class)` for each, with `to` the chain's entry at `ChainEntry.index` |
| `Switcher::run_through` (`models.rs:1197`) | start entry's resolve error is fatal | `Err(e) if e.unusable()` becomes the inner `Err(unresolved(reference, e))`, which the chain skips and reports through the caller's own `unresolved` closure; a `Config` error on the start entry stays fatal |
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
  time, `ModelError::class()` at resolve time. `FallThrough` (`agent/models.rs:57`) carries the
  `Unusable` alongside it.
- A one-shot job's move reaches the caller that announces it on `Through`, which gains
  `moved: Option<Moved>` for `Moved { why: Unusable, class: &'static str }`. `ModelChain::run_through`,
  `Switcher::run_through` and `ChainJob::run` take one more closure,
  `moved: impl Fn(&E) -> Option<Moved>`, asked only about an error `falls_through` accepted, so the
  four `Fn(&E) -> bool` predicates stay as they are; it classifies a run-time failure through
  `turn::error_moved(&(dyn Error + 'static)) -> Option<Moved>`, which walks `source()` as
  `error_falls_through` does (`error_falls_through(e)` becomes `error_moved(e).is_some()`).
  `Switcher::run_through` captures the `ModelError::class()` of the entry its `Through` names as
  `from` — always the chain's start entry — when the `resolve` closure it hands
  `ModelChain::run_through` skipped that entry as `unusable()`, and sets `moved` on the `Through`
  that call returns to `Moved { why: Unusable::Unavailable, class }` only when it captured one and
  `Through::moved` is `None`, so a run-time move, which names the entry the job actually left,
  wins; a later entry's skip neither supplies nor overwrites it (a later entry's `Config` skip
  carries no class), and a start entry skipped for another reason leaves the move unclassified.
  `error_moved` is reserved for run-time failures.
  Each announcer then reads `Moved` instead of a literal: `agent/goal.rs:159` (`FallThrough` gains
  the `Unusable`), `fontaine/src/auto_mode.rs:332` and `:596` (`ScanRun` gains `moved`), and
  `fontaine-tui/src/ui/commands/auto_mode_setup.rs:239`. `CompactResult` carries no class, so
  compaction's `moved` closure is `|_| None`; a run-time move it cannot classify stays `quota`.
- A resolve-time skip at session start is a `Notice::warning` (no session state exists yet);
  everywhere else it is `Approver::warn`, as a quota skip is. Both render in the existing
  `{subject}: skipping {reference}: {ModelError}` shape, the `skipped` callback already holding the
  failure; `fall_through_notice` stays for the move to the entry that served.
- The status bar already shows the model actually serving.

### 6. What does not change

- Unknown accounts, unknown roles and cycles stay load errors (exit 2) — `Roles::from_config`.
- The guardian never falls through, and no config value turns the walk off.

## Implementation Steps

1. `core/turn.rs`: add `Unusable`, `Moved`, `provider_unusable`, `report_unusable`, `unusable`,
   `error_moved`; turn the four predicates into wrappers; change `TurnFailure` to
   `unusable: Option<Unusable>` with `falls_through()`, and update its five readers (`run.rs:492`,
   `child_runner.rs:1218`, `fontaine-tui/src/ui/turn.rs:1222`, `tests/turn_recovery.rs:500`,
   `tests/usage_pause_turn.rs:120`) and its three writers (`turn.rs:108`, `:672`, `:790`). Update
   the doc comments that call a move quota-only: `retry.rs`'s `QUOTA_MAX_RETRIES`, `turn.rs:626`
   (`falls_through`), `session.rs:122` (`CompactResult::Failed`), `gate.rs:850-851` and
   `ledger.rs:364-365` (`model_fell_through`).
2. `core/models.rs`: `ModelError::{Setup, Unavailable, NotOffered}` with `unusable()`, `class()`,
   `is_not_signed_in()` covering `Unavailable`; the free `chain_entry` (mirroring
   `resolve_main_model`) and its thin `Switcher::chain_entry` wrapper, whose `skipped` callback
   only reports what it is handed.
3. `core/model_roles.rs`: `fall_through_notice` takes `Unusable`; `Through` gains `moved` and
   `ModelChain::run_through` the `moved` closure, which its three unit tests (`model_roles.rs:720`,
   `:747`, `:767`) pass as `|_| None`.
4. `core/models.rs::resolve_with`: walk and settle the main chain, collect skips into `notices`,
   keep the entry's client for `resolve_guardian`, and replace its `models.rs:840-841` comment
   that only a runtime quota failure moves on.
5. `core/models.rs::Switcher::run_through`: skip an unusable start entry; take the `moved` closure,
   capture in the `resolve` closure the `ModelError::class()` of the start entry only when it is
   the entry skipped as `unusable()` (the entry `Through::from` names), and set `Through::moved`
   from it only when it is `None`, leaving a start entry that carried no class unclassified and
   `error_moved` for run-time failures; its doc comment (`models.rs:1177-1181`) no longer says a
   start entry that does not resolve returns its failure at once, and its tests at
   `tests/model_roles_runtime.rs:184` and `:201` pass `|_| None`.
6. `core/child_runner.rs`: `model_for` walks `Named`/`List`, settles the shared chain and sets
   `ChildList.index` on the entry that served, warning as it collects and writing the records
   once the walk returns; `fall_through_child` passes the failure's `Unusable` to its
   `fall_through_notice` call, the existing `failure.class.unwrap_or("quota")` fallbacks staying,
   and its doc comment (`child_runner.rs:1294`) no longer says the child's model ran out of
   quota.
7. `core/agent/models.rs`: `fall_through` takes the `Unusable`; `FallThrough` and
   `announce_fall_through` carry it; `install_main_chain` walks and settles; `run.rs:309`,
   `fontaine-tui/src/ui/turn.rs:1225`, `tests/model_roles_runtime.rs` and
   `tests/roles_runtime.rs:168` pass it; the doc comments of `FellThrough` (`agent/models.rs:131`)
   and `fall_through` (`:427-431`) no longer say the model ran out of quota.
8. The one-shot announcers: `core/agent/goal.rs` `ChainJob::run` takes the `moved` closure and
   builds its `FallThrough` from `Through::moved` (compaction passes `|_| None`), and its doc
   comment (`goal.rs:115-119`) no longer says a failing active entry ends the job without walking
   the list; the compaction path's warning (`goal.rs:277`) says the model could not serve
   rather than that it ran out of quota; `core/agent/advisor.rs`,
   `core/project_env.rs`'s `propose_on_chain` and `fontaine/src/auto_mode.rs:304`'s
   `critique_on_chain` pass `|e| turn::error_moved(e)`, `ScanRun`
   gaining `moved`; `fontaine/src/auto_mode.rs:332` and `:596` and
   `fontaine-tui/src/ui/commands/auto_mode_setup.rs:239` render their notices and records from it.
9. `fontaine/src/lib.rs` `setup_can_help`.
10. Docs (below), then the tests (below).
11. One dated line at the end of `### Providers` in `tasks/fontaine_harness_plan.md`, superseding
    the 2026-11-08 "only on a 402, 429 or 529 or a `claude-subscription` plan limit" line: a list
    now also moves on when an entry cannot serve, and the classes that never move on.

## Files to Modify

- `rust/fontaine-sdk/src/core/turn.rs`
- `rust/fontaine-sdk/src/core/models.rs`
- `rust/fontaine-sdk/src/core/model_roles.rs`
- `rust/fontaine-sdk/src/core/retry.rs`, `rust/fontaine-sdk/src/core/session.rs`,
  `rust/fontaine-sdk/src/core/gate.rs`, `rust/fontaine-sdk/src/core/ledger.rs` (comment only)
- `rust/fontaine-sdk/src/core/child_runner.rs`
- `rust/fontaine-sdk/src/core/agent/models.rs`
- `rust/fontaine-sdk/src/core/agent/goal.rs`, `rust/fontaine-sdk/src/core/agent/advisor.rs`,
  `rust/fontaine-sdk/src/core/project_env.rs`
- `rust/fontaine-sdk/src/run.rs`
- `rust/fontaine/src/lib.rs`, `rust/fontaine/src/auto_mode.rs`
- `rust/fontaine-tui/src/ui/turn.rs`, `rust/fontaine-tui/src/ui/commands/auto_mode_setup.rs`
- `docs/configuration.md`, `docs/agents.md`, `docs/tui.md`, `docs/headless.md`, `docs/tools.md`,
  `docs/guardian.md`, `docs/architecture.md`, `docs/claude-subscription.md`
- `tasks/fontaine_harness_plan.md` (one Decisions line)
- Tests: `rust/fontaine-sdk/src/core/turn.rs`, `rust/fontaine-sdk/src/core/model_roles.rs`,
  `rust/fontaine-sdk/tests/model_roles_runtime.rs`, `rust/fontaine-sdk/tests/turn_recovery.rs`,
  `rust/fontaine-sdk/tests/usage_pause_turn.rs`, `rust/fontaine-sdk/tests/roles_runtime.rs`,
  `rust/fontaine-sdk/tests/claude_subscription.rs`, `rust/fontaine/tests/model_roles.rs`

## Decisions

- `error_moved` classifies run-time failures only: a resolve-time skip's `ModelError` is consumed
  by `unresolved` before `Through` exists.
- 2026-12-29: A run-time move the one-shot job cannot classify — compaction's, whose
  `CompactResult` carries no class — keeps the class `"quota"` and the phrase "is out of quota",
  though the entry it left may not have been out of quota.
- 2026-12-29: A resolve-time move's class is the one of the entry the notice and the
  `model_fell_through` record name as `from`, the list's start entry; a later skip's class would
  be attributed to `from`. A start entry skipped for another reason leaves the move unclassified.

## Documentation

- `docs/configuration.md` §"Falling through to the next entry": the opening sentence and the error
  list (add the unusable classes; say what still never moves on: 400/413/422, 5xx, transport,
  Fontaine's own budgets), a bullet for the resolve-time walk with its warning, and the closing
  "Falling through reacts to what happens at run time … never silently skipped" paragraph
  rewritten: a list skips an entry that cannot serve; an unknown account, unknown role or cycle is
  still a load error; a lone reference still reports the failure. Its §"Where a credential comes
  from" bullets (an unset or empty `api_key_env`, an account with no key, an unsigned
  `opencode-go` account) and its §"Model discovery" statements — a credit-billed
  `claude-subscription` model, "a model the account does not offer is a configuration error (exit
  code 2)", "a listing call that fails, whether by a transport error, a non-2xx status or a
  401/403, is a run failure (exit code 1)", and the `claude-subscription` paragraph's missing or
  outdated CLI, wrong login and conflicting environment variable run failures (exit code 1) — plus
  the §"Worked examples" `[accounts.claude]` line "a headless run exits 1 and names the
  command": each states an exit code that now holds only when no entry of the list can serve,
  since a list skips such an entry. Its §"Model discovery" sentence that a listing is asked for
  "only for the account that `[model] model` or `--model` names" is rewritten: a list's entries
  are each listed as the walk reaches them.
- `docs/agents.md` §"Roles and model lists": a spawn on a role starts at the role's current entry
  and skips entries that cannot serve, settling the role on the entry that worked, and the
  paragraph's "when the entry in use runs out of quota and a subagent moves to the next one"
  becomes a move whenever the entry cannot serve, at spawn as at run time.
- `docs/tui.md`: the `/model` row's "switches the live session to that model (the role's first
  entry)" and the roles screen's "moves to the first entry otherwise" both become the first entry
  that can serve. §"When no model is ready at startup" qualifies its list (an unknown account, a
  missing credential, a provider that refuses the model listing) for a model list, whose entries
  that cannot serve no longer stop the resolve.
- `docs/headless.md`: the fall-through paragraph gains the unavailable case and a signed-out
  account that is skipped, and its warning example's class word becomes `provider_response`; the
  `claude-subscription` paragraph says a run on such an account exits 1 before any turn only when
  no entry of its list can serve, and that a credit-billed model at startup exits 2 only then too.
- `docs/tools.md` (advisor role), `docs/guardian.md` (critique role), `docs/architecture.md` (the
  `model_fell_through` event): "runs out of quota" becomes "cannot serve".
- `docs/claude-subscription.md`: the headless startup paragraph ("A headless run never offers
  anything: it exits 1 before any turn …") and the Failures rows for a CLI that is missing,
  too old or not signed in, a wrong plan or a conflicting variable, and for a credit-billed model
  at startup, gain the qualifier their neighbouring rows already carry — the stated exit 1 or 2
  holds when no entry of the list can serve; a `Protocol` failure still stops the run.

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

Unit (`models.rs`): `ModelError::unusable()` and `class()` and the exit codes for the four
variants — 2 for `Config`, `Setup` and `NotOffered`, 1 for `Unavailable`; a `Config` error is
never unusable. The existing exit-code pins stay green unchanged:
`rust/fontaine-sdk/tests/accounts.rs` (no credential, an unset or empty `api_key_env`, an account
with no stored key, an unknown account, an unknown model and a refused model: 2; a listing that
cannot connect: 1) and `rust/fontaine-sdk/tests/opencode_go.rs` (an `opencode-go` account that
never signed in: 2).

Integration, `rust/fontaine-sdk/tests/model_roles_runtime.rs` (wiremock, no live call):

- A main list whose first entry's account has no credential starts on the second entry: `main` is
  entry 2, the chain's active entry is 1, a startup warning names entry 1 and why, and the second
  account's mock got the request.
- A main list whose first entry names a model its account does not offer starts on the second.
- `[model] model = ["nope/y", "free/m1"]` fails at startup with the unknown account's error and
  exit code 2, and `free/m1`'s mock gets nothing. A `[models.roles]` list cannot pin this: an
  unknown account there is a load error.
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

- **Should `ModelError::class()` name a class for a `Setup` failure?** `client_for`
  (`models.rs:564-602`) returns `Result<Client, String>`, so the `Setup` that `resolve_main_model`
  produces carries no provider error; `class()` falls through to `listing_failed` though no
  listing ran, and a key-based account without its credential (`max/opus` on `Required` or
  `SignIn`, an unset `api_key_env`) is warned and recorded as `unavailable (listing_failed)`.
  A `claude-subscription` account with no login is not that case: `client_for` succeeds
  (`ExternalCli` needs no stored credential) and the check fails inside `list_models` as a
  `ClaudeError` of kind `NotSignedIn`, so `Unavailable` with a source gives it the class
  `not_signed_in`. Whether to add a class word for `Setup` — the codebase has none today — as a
  `class()` case, or to give `Setup` a source `class()` can read, is the choice to make.
- **Should the walk get an overall time bound?** Each entry's listing is bounded by
  `RESOLVE_LISTING_TIMEOUT` (240 s) and the walk resolves every candidate through
  `resolve_main_model`, so a list of accounts whose listings hang can hold `fontaine` startup,
  `fontaine -p`, a subagent spawn and `/model` for N × 240 s (today only entry 0 is resolved, one
  240 s worst case), while the picker commands already bound a whole `models::resolve` to
  `LISTING_TIMEOUT` (10 s) (`models_cmd.rs:57-66`, `doctor_cmd.rs:342-351`). Whether to apply such
  an overall bound to the walk, and where, is the choice to make.
