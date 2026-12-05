# /model Partial-Match Names Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/867

## Overview

`/model sonnet` should switch to a sonnet model instead of failing. A name that is not an exact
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
pub enum Match { Exact(ModelRef), Partial(Vec<ModelRef>) /* ranked */, None { close: Vec<ModelRef> } }
pub fn resolve(query: &str, listings: &[AccountListing], recent: &[ModelRef]) -> Match
```

Applies only when the argument is a single entry: no comma, not starting with `$`, and not an
exact role name (`runtime` roles are checked first, so roles keep priority). Steps:

1. Candidates are every `<account>/<id>` across listings whose `models` is `Ok` (errored accounts
   and refused rows are skipped).
2. Case-insensitive substring match of the query against the full reference
   (`claude/sonnet-4-5` matches `claude/son` as well as `sonnet`). A query containing `/` is
   matched the same way, so `claude/son` works and an exact full reference is `Exact`.
3. Rank: recent-list position first (lower index wins), then the rest by id descending
   (lexicographic, which prefers the newest dated or versioned id for typical naming), then
   account name ascending for a stable tie-break.
4. The best match is switched to. When more than one matched, the success notice appends
   `(matched N models; picked <ref>, others: a, b, c)`, truncated to 3 names, so the choice is
   never silent. The saved `[model] model` is the resolved full reference, never the partial.
5. No match: the existing switch error stays, plus `; close: <up to 3 refs>` where close means
   candidates sharing the longest common subsequence prefix with the query (same fuzzy filter the
   picker uses — reuse it from `model_picker.rs`); omitted when none.

`Ui::model` flow: if the text qualifies, `list_groups`-style fetch via `runtime.model_listings(None)`
(the "listing models…" notice is shown), call `resolve`, then call `switch_main_model` with the
resolved reference. A listings failure falls back to the unmodified text so today's error appears.
`apply_pick` is unaffected (picks are exact references).

Out of scope: `/guardian-model` (separate issue if wanted), the `--model` flag and settings
(exact references only), the Claude-compat `set_model` control request.

## Implementation Steps

1. Add `model_match.rs` with `resolve`, ranking and the unit tests below; export in `lib.rs`.
2. Expose the picker's fuzzy filter for reuse (`model_picker.rs`) if it is not already a free function.
3. Change `Ui::model` in `ui/commands/model.rs` to run the resolution, extend the success notice,
   and append close candidates to the failure.
4. Docs and Decisions.

## Files to Modify

- `rust/fontaine-tui/src/model_match.rs` (new), `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/src/model_picker.rs` (if the fuzzy helper needs `pub(crate)`)
- `rust/fontaine-tui/src/ui/commands/model.rs`
- `docs/tui.md`, `CHANGELOG.md`, `tasks/fontaine_harness_plan.md` (Decisions)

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
- AFK: with no recent match, the lexicographically greatest id is "newest" rather than listing
  candidates and asking, because the command must work non-interactively; the notice names the
  alternatives.

## Documentation

`docs/tui.md`: the `/model` row and "Choosing a model" describe partial matching, the ranking and
the notice. `CHANGELOG.md` entry.

## Testing Strategy

Unit tests for `resolve` (constructed `AccountListing`s and recents): exact reference; unique
substring; case-insensitivity; recency beats id order; id-descending fallback; account tie-break;
errored account skipped; refused rows ignored; no match gives close candidates; empty listings.
A `fontaine-tui` integration test in `tests/tui.rs` style: `/model son` against a fixture listing
switches to the resolved model, the notice names it and the saved key is the full reference; a
no-match query shows the error with close candidates; a role name is not intercepted.

## Open Questions

None.
