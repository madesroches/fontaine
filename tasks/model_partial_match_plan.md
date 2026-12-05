# /model Partial-Match Names Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/867

## Overview

`/model sonnet` should switch to a sonnet model instead of failing. A name that is not a
reference or role is matched, case-insensitively, as a substring of the models the accounts list;
several matches are ordered by recent use, then deterministically. Without a match the existing
error stays, with close candidates added.

## Current State

- `Ui::model` (`rust/fontaine-tui/src/ui/commands/model.rs`) passes the typed text to
  `AgentRuntime::switch_main_model` (`rust/fontaine-sdk/src/core/agent/models.rs`), which calls
  `Switcher::main_chain` → `ModelSpec::parse` (`rust/fontaine-sdk/src/agents/registry.rs`).
- A text without `/` parses as `ModelSpec::Named` (a role name). `sonnet` therefore fails with an
  unknown-role error unless a role of that name exists.
- Listings come from `AgentRuntime::model_listings(account)` (cached per account, may call the
  network); `AccountListing.models` is `Result<Vec<String>, String>` of bare model ids.
- Recent use lives in the TUI: `RecentModels::list(PickerPurpose::Main)` (`recent.rs`), most
  recent first, capped at 5, recorded by `remember_model` on each successful switch.
- `/model` argument docs: `docs/tui.md` (command table row and "Choosing a model").

## Design

Resolution happens in the TUI before `switch_main_model`, because the recency data and the
listings fetch are TUI-side; the SDK switch path stays unchanged and still receives an exact
reference.

A pure function in a new module `rust/fontaine-tui/src/model_match.rs`:

```
pub enum Match { Ranked(Vec<ModelRef>) /* best first, never empty */, None { close: Vec<ModelRef> } }
pub fn resolve(query: &str, listings: &[AccountListing], recent: &[ModelRef]) -> Match
```

Applies only when the argument is a single entry with NO `/`: no comma, not starting with `$`, not
an exact role name (checked first with `runtime.role_chain(text).is_some()`, i.e.
`AgentRuntime::role_chain` in `rust/fontaine-sdk/src/core/agent/models.rs`, which covers `main`, so roles keep priority). Any text
containing `/` keeps today's path straight into `switch_main_model`, so provider semantics (ollama
`llama3` → `llama3:latest`, derived facts for unlisted ids) are unchanged. Steps:

1. Candidates are every `<account>/<id>` across listings whose `models` is `Ok` (errored accounts
   and refused rows are skipped).
2. Case-insensitive substring match of the query against the model id only (not the account
   name), so `/model claude` does not match every model of that account.
3. Rank: an id equal (case-insensitively) to the query outranks every partial match (`gpt-4`
   beats `gpt-4o`); among exact-id matches, and then among partial ones, recent-list position first
   (lower index wins), then the rest by a numeric-aware natural
   comparison of ids (digit runs compared as numbers), descending, so `opus-4-10` beats
   `opus-4-9`; then account name ascending for a stable tie-break. A dated id versus its undated
   alias is decided by natural order too; this is a known limitation, documented in `docs/tui.md`.
   The natural-compare helper lives in `model_match.rs` (first-party, no new dependency).
4. The best match is switched to. When more than one matched, the success notice appends
   `(matched N models; picked <ref>, others: a, b, c)`, truncated to 3 names, so the choice is
   never silent. The clause is appended to `message` before `finish_switch` or the session-only
   formatting, so it appears in every branch. The saved `[model] model` is the resolved full reference, never the partial.
5. No match: the existing switch error stays, plus `; close: <up to 3 refs>` where close means
   candidates for which `fuzzy(query, reference)` (the scored subsequence match, free fn
   `fuzzy(query, text) -> Option<i32>` in `model_picker.rs`) is `Some`, best score first, up to 3;
   omitted when none. When any account's listing was `Err`, the error also gets
   `; could not list: <accounts>`, since the model may sit on an account that never listed.

`Ui::model` flow: the argument is trimmed first (`switch_main_model` trims), so the qualifying check
and the query passed to `resolve` use the trimmed text. If it qualifies, call `runtime.model_listings(None)` directly (it returns
`Vec<AccountListing>`) and post the "listing models…" notice itself, redraw as `list_groups` does (`self.draw(runtime)`), call `resolve`, then call
`switch_main_model` with the resolved reference. On `Err` it falls back silently to the unmodified
text so today's error appears; `model_listings` fails only when the session has no switcher, in which
`switch_main_model` fails the same way. On `Match::None` the original text goes to `switch_main_model`, and the
close-candidates list is appended to the resulting error. Do not reuse `list_groups` (private-field `Groups`, prints its own
error). `apply_pick` and `pending_pick` also go through `Ui::model`, but with exact references
containing `/`, so they take the unchanged path: no listing fetch, no notice.

Out of scope: `/guardian-model` (separate issue if wanted), the `--model` flag and settings
(exact references only), the Claude-compat `set_model` control request.

## Implementation Steps

1. Add `model_match.rs` with `resolve`, ranking and the unit tests below; export in `lib.rs`.
2. Make `fuzzy` in `model_picker.rs` `pub(crate)`.
3. Change `Ui::model` in `ui/commands/model.rs` to run the resolution, extend the success notice,
   and append close candidates to the failure.
4. Edit the `/model` builtin hint in `commands.rs` to `[account/model|name|role]`.
5. Add the `tests/tui.rs` integration tests: `/model son` switches to the resolved model (notice names
   it, saved key is the full reference); a no-match query shows the error with close candidates; a role
   name is not intercepted; and the `Ui::model` wiring cases: no fetch and no "listing models…" notice for a `/`-containing
   reference (which covers `apply_pick`/`pending_pick` picks), and an account whose listing is `Err` adds
   `could not list: <account>` to the no-match error.
6. Docs and Decisions.

## Files to Modify

- `rust/fontaine-tui/src/model_match.rs` (new), `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/src/model_picker.rs` (`fuzzy` to `pub(crate)`)
- `rust/fontaine-tui/src/commands.rs` (the `/model` builtin hint at ~line 450, `[account/model]`,
  becomes `[account/model|name|role]`; the `/guardian-model` hint near line 387 is out of scope)
- `rust/fontaine-tui/src/ui/commands/model.rs`
- `docs/tui.md` (the `/model` row ~line 836, and the "Choosing a model" filter paragraph ~line 988,
  which describes the picker's subsequence matching; add the separate substring rule for the
  argument), `CHANGELOG.md`, `tasks/fontaine_harness_plan.md` (Decisions)

## Trade-offs

- Resolving in the SDK (`ModelSpec`) would also serve `--model` and agent files, but it would make
  startup resolution depend on a network listing and would put recency, a TUI store, into the SDK.
- Exact-only aliases (`sonnet` → fixed id) is Claude Code's approach but needs a per-provider
  alias table that goes stale; substring matching over live listings needs none.

## Decisions

- Claude Code resolves the `sonnet`/`opus`/`haiku` aliases to the latest model of that family,
  with no recency input. Fontaine instead ranks by recent use, then newest id, as the issue asks;
  it also matches any substring, not only family names. Record in the master plan's Decisions.
- A role name wins over a partial match, so existing configurations keep their meaning.
- AFK: `resolve` only sees queries without `/`, so an exact `<account>/<id>` reference is never produced; the real exact case is a query equal to a listed id, which outranks every partial match (then recency, natural order, account name) instead of an unreachable `Exact` variant.
- AFK: with no recent match, the naturally greatest id is "newest" rather than listing candidates
  and asking, because slash commands have no clarification prompt; the notice names the
  alternatives.
- AFK: no-slash queries match the model id only, so an account name never selects a model; use the
  picker or account/model for that.
- AFK: a no-match error names accounts whose listing failed (`could not list: ...`) instead of reading as "no such model", so a failure the user would care about is not swallowed.
- When copying these Decisions lines to the master plan, date them (2026-12-04).

## Documentation

`docs/tui.md`: the `/model` row and "Choosing a model" describe partial matching, the ranking and
the notice. `CHANGELOG.md` entry.

## Testing Strategy

Unit tests for `resolve` (constructed `AccountListing`s and recents): exact id outranks longer partial ids (`gpt-4` vs `gpt-4o`, even when the partial is more recent);
unique substring; case-insensitivity; recency beats id order; id-descending fallback; account tie-break;
errored account skipped; refused rows ignored; no match gives close candidates; empty listings;
ranking with `4-9` vs `4-10`.
Fixtures: `tests/tui.rs` `World::with_config` with `[accounts.x] models=[...]`.
A `fontaine-tui` integration test in `tests/tui.rs` style: `/model son` against a fixture listing
switches to the resolved model, the notice names it and the saved key is the full reference; a
no-match query shows the error with close candidates; a role name is not intercepted (a role name
beats a partial match); a `/`-containing reference gives no fetch and no "listing models…" notice;
an account whose listing is `Err` adds `could not list: <account>` to the no-match error.

## Open Questions

None.
