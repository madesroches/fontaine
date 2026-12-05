# Auto-mode Fact Expiry Opt-in Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/863

## Overview

A `public` repository-visibility fact recorded by `fontaine auto-mode setup` stops counting after
30 days, and every `auto` session after that warns to rerun setup. Make that expiry off by default
and keep it as a user-scope opt-in, `[auto_mode] fact_expiry_days` (unset by default).

## Current State

- `rust/fontaine-sdk/src/core/project_env.rs`: `PUBLIC_EXPIRY_DAYS = 30`; `public_expired`
  (an unparseable date counts as expired); `expire` / `expire_now` downgrade `Public` to
  `Visibility::Expired(day)`; `setup_notice` warns when `public_expired` and a remote is `Public`.
- Callers: `core/agent.rs` `project_environment_at_start` (calls `setup_notice` and `expire`) and
  `setup_notice_on_auto` (`setup_notice` only); `fontaine/src/auto_mode.rs` `config` action
  (`expire_now`).
- Config: `AutoModeSection` (`core/config.rs` ~1189) / `AutoMode` (~2677, `Default`) / merge (~3471);
  catalog row in `core/config_catalog.rs` (~569); scope rule `Rule::user_trust("auto_mode.setup_reminder", TIGHTEN)`
  in `core/config_scope.rs` (~242) plus its test (~684).
- Tests: `project_env/tests.rs` (`public_expires_after_thirty_days_and_nothing_else_does`,
  `an_unparseable_date_counts_as_expired`, `the_setup_notice_matrix`), `fontaine-sdk/tests/project_environment.rs`
  (40-day and 29-day records), `fontaine/tests/auto_mode_setup.rs` (project-scope rejection).
- Docs: `docs/guardian.md` "Expiry" and "The startup warning"; `docs/configuration.md` `[auto_mode]` table
  (~1116) and the scope table (~136); `docs/headless.md` ~263 mentions the warning.
- Remote changes are already handled: `filter_to_remotes` drops the facts of any remote whose URL is no
  longer in the repository, and `setup_notice` warns for a remote with no record.

## Design

- `AutoModeSection.fact_expiry_days: Option<u32>`; `AutoMode.fact_expiry_days: Option<u32>`, default
  `None`; merge as a scalar override like `setup_reminder`. Reject 0 at config load with `must be greater than zero`, as
  `guardian.timeout_secs` does.
- Scope: `Rule::user_trust("auto_mode.fact_expiry_days", ...)`, user scopes only. Project scope can only
  tighten; setting an expiry tightens (more `Expired` facts), but the issue asks for user scope only and
  it matches `setup_reminder`, so use the same rule and `TIGHTEN` message style.
- `project_env.rs`: drop the `PUBLIC_EXPIRY_DAYS` constant. `public_expired(record, now, days: Option<u32>)`
  returns `false` for `None`. `expire(record, now, days)` and `expire_now(record, days)` take the window.
  `setup_notice` already receives `&AutoMode`; it passes `auto_mode.fact_expiry_days`. The notice text
  uses the configured number of days.
- Callers pass `config.auto_mode.fact_expiry_days`; `auto_mode.rs` `config` passes
  `config.auto_mode.fact_expiry_days` to `expire_now`. The key is shown via the `config_catalog` row only.
- With `None` an unparseable `discovered_at` no longer downgrades anything (no age to judge). With
  `Some(n)` the existing "unparseable counts as expired" behavior stays.
- Missing record and missing-remote warnings are unchanged.

## Implementation Steps

1. Config: add the field to `AutoModeSection`, `AutoMode` (+ `Default`), the merge, validation of 0, the
   catalog row (`opt`-style, shows "unset"), and the scope rule (+ project-scope rejection test).
2. `project_env.rs`: thread `Option<u32>` through `public_expired`, `expire`, `expire_now`, `setup_notice`;
   remove `PUBLIC_EXPIRY_DAYS`; update the notice text.
3. Update callers in `core/agent.rs` and `fontaine/src/auto_mode.rs`; check `rg PUBLIC_EXPIRY_DAYS` and any
   JSON schema / config reference generated from `AutoModeSection` (regenerate if checked in).
4. Tests (below), docs, `CHANGELOG.md`, plan `## Decisions` in `tasks/fontaine_harness_plan.md`: append a dated line at the end of the Guardian
   subsection that supersedes the existing 2026-10-30 line (~886, "A `public` visibility expires after 30
   days ...") with opt-in `[auto_mode] fact_expiry_days`, default none, and mark/edit line 886 so the two
   do not conflict.

## Files to Modify

- `rust/fontaine-sdk/src/core/{config.rs,config_catalog.rs,config_scope.rs,agent.rs,project_env.rs,project_env/tests.rs}`
- `rust/fontaine-sdk/tests/project_environment.rs`, `rust/fontaine/src/auto_mode.rs`, `rust/fontaine/tests/auto_mode_setup.rs`
- `docs/guardian.md`, `docs/configuration.md`, `docs/headless.md` (if it describes expiry), `CHANGELOG.md`,
  `tasks/fontaine_harness_plan.md`, `tasks/design/config.md` (annotated TOML example with
  `setup_reminder = true` ~112: add a `fact_expiry_days` line; scope table row
  `[auto_mode] environment, allow, setup_reminder` ~192: add the key)

## Trade-offs

- Mitigating a repo made private later by re-checking visibility via `gh` at session start was rejected:
  it adds network I/O and a `gh` dependency to every `auto` start for a rare case, and the issue's point
  is to remove recurring friction. The opt-in setting is the escape hatch for users who want it.
- A boolean opt-in with a fixed 30 days was rejected in favor of a number of days, per the issue.

## Decisions

- 2026-12-04: Not expiring `public` is accepted: a repository later made private keeps its recorded
  `public` fact until setup is rerun or `fact_expiry_days` is set. Remote URL changes already drop the
  facts (`filter_to_remotes`), so no extra opportunistic re-check is added. Recorded as a deviation in
  the master plan's Guardian decisions (a new dated line that supersedes the 2026-10-30 one, which is
  marked so they do not conflict).

## Documentation

- `docs/guardian.md`: rewrite "Expiry" (no expiry by default; opt in with `fact_expiry_days`, state the
  stale-private-repo risk) and "The startup warning" (age only warns when the window is set).
- `docs/configuration.md`: add the `fact_expiry_days` row to the `[auto_mode]` table and the scope table.
- `docs/headless.md`: adjust only if it refers to expiry.
- `tasks/design/config.md`: add a `fact_expiry_days` line to the annotated `[auto_mode]` TOML example and
  the key to the `[auto_mode] environment, allow, setup_reminder` scope-table row.
- `CHANGELOG.md`: note the behavior change.

## Testing Strategy

Unit tests only (pure logic and config parsing):
- `project_env/tests.rs`: replace the thirty-day test: `None` never expires an old `Public`; `Some(30)`
  expires after 30 days and not before, private is never touched; unparseable date: `None` keeps `Public`,
  `Some` expires; `the_setup_notice_matrix` age case: no notice with `None`, notice with `Some(30)` naming
  the configured days; missing record / missing remote notices unchanged.
- `tests/project_environment.rs`: the 40-day record stays `Public` by default and is `Expired` with
  `fact_expiry_days = 30` in the user file; the 29-day case stays.
- Config: parse, default `None`, project-scope rejection, zero rejected, catalog row.

## Open Questions

None.
