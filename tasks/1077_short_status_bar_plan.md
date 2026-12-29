# Shorten the Default Status Bar Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1077

## Overview

The default status bar is a flat ` · `-joined line of everything the session has, about 209 columns
in a typical session. Two segments spend most of that on something small: the quota's account label
repeats the account the model ref already names, and the remote segment is a 38-column sentence
saying a project binding's phone is not reachable right now. On a terminal narrower than the line,
`statusbar::draw` lets ratatui clip it mid-segment (`ctx 1`, `· 5h 11% (15`), so what survives is
whatever happened to be left of the cut. This plan drops the repeated quota label, collapses the
remote segment to an icon (`⇄`) plus only the words that carry state, and makes the draw drop whole
` · `-delimited groups from the right until the line fits, turning the template order into the
priority ladder the docs already promised.

## Current State

- `quota_segment` (`rust/fontaine-tui/src/statusbar.rs:184-215`) always starts the segment with
  `AccountUsage.label` (the quota source's name: `kimi`, `opencode-go`, `claude`), then appends each
  window (` · 5h 60% (15:00)` …). `quota_runs` (`:324-338`) calls it per `AccountUsage` for the
  role and joins entries with ` · `. `AccountUsage`
  (`rust/fontaine-sdk/src/core/quota.rs:70-78`) carries both `account` (the configured account
  name) and `label`. The session's model ref is `app.session.model`;
  `fontaine_sdk::core::usage_ledger::account_of` splits its `<account>/<model>` prefix.
- `binding_text` (`rust/fontaine-tui/src/ui/remote.rs:264-285`) renders each binding as
  `[project · ]waiting for <label>`, `<label>`, `<label> unbound` or `<label> replaced (restart)`,
  and `indicator_text` (`:1189-1208`) prefixes `remote: `, appends ` · N device(s)` for attached
  terminals, and says `ticket live` / `no live ticket` when there are no bindings. `sync_remote`
  (`:786-797`) stores that string in `App::remote_indicator`
  (`rust/fontaine-tui/src/app.rs:478`), which `snapshot` (`statusbar.rs:450-453`) puts into the
  `remote` segment as one dim run and into `snapshot.remote` (the `{remote}` segment and
  `ctx.remote()`). `RemoteState::Starting` gives `remote: starting`. An attached terminal's own bar
  sets `attached` / `reconnecting…` in `rust/fontaine-tui/src/remote/client_ui.rs:326,777,780`.
- `draw` (`statusbar.rs:554-580`) computes the fixed width of the badges and every non-tail run,
  gives the tail runs (`{command}`, or the command standing in for `{hint}`) a left-cut truncation
  in what remains, and hands the whole span list to `Paragraph`, which clips the row on the right
  mid-segment.
- `docs/tui.md:173` documents segment behavior that does not exist ("On a narrow terminal the
  segments are kept in preference to the key hint, goal, scheduled and agent counts"), `:242`
  describes behavior the change removes ("The row clips on the right when the line is wider"), and
  `docs/remote.md:44-56` tabulates the `remote: …` texts.

## Design

### 1. Quota: no account label the model ref already gives

`quota_segment` takes the model ref's account (`&str`) and leaves the label out when
`usage.label == that account`; the windows and resets are unchanged:

```
kimi · 5h 60% (15:00) · 7d 30% (Sun)        # model ref names another account
opencode-go/deepseek-v4.1-flash · 5h 11% (15:05) · 7d 39% (Sun) · month 32% (Jan 12)
```

- `quota_runs(app, role)` computes `account_of(&app.session.model)` and passes it down.
- The guardian goes through the same comparison, not an exemption: a guardian on the main account
  is not shown at all (`ui/mod.rs:1735-1750`), so its account is never the one the bar's model ref
  names, and its label survives unless the quota source's name happens to equal that account.
  `guardian kimi · 5h 82% (15:00) · …` is unchanged; where the label does drop, the `guardian`
  prefix is the part on its own and joins like any other — `guardian · 5h 82% (15:00) · 7d 30%
  (Sun)`.
- A main quota whose label differs from the model ref's account (an account named `work` with
  provider `kimi`) keeps the label.

### 2. Remote: an icon, and words only while they mean something

`App::remote_indicator` becomes `Option<RemoteIndicator>` in `app.rs`:

```rust
/// The status bar's `remote` segment: what it reads and the role it is drawn in.
pub struct RemoteIndicator { pub text: String, pub role: Role }
```

with `Role::Dim` normally and `Role::Warning` when a binding is broken (`RemoteIndicator::dim` /
`RemoteIndicator::warning`). `snapshot` puts the run with that role into the `remote` segment and
keeps `snapshot.remote` a plain string, so `{remote}` and `ctx.remote()` stay a segment and a string.

`binding_text` and `indicator_text` produce the text, `⇄` (U+21C4) leading it:

| situation | bar text | role |
|---|---|---|
| off | (segment empty) | |
| starting | `⇄` | dim |
| on, a binding waiting for its controller, or no binding and no live ticket | `⇄` | dim |
| a binding connected | `⇄ <label>` | dim |
| a live ticket | `ticket` as a word (`⇄ ticket`, or `⇄ Pixel 6a · ticket` beside bindings) | dim |
| a binding unbound | `⇄ <label> unbound` | warning |
| a binding replaced by a newer pairing | `⇄ <label> restart` | warning |
| several bindings | the words above joined with ` · ` (`⇄ Pixel 6a · Pixel 8`) | warning if any is broken |
| N attached terminals | the words joined with ` · N devices` (`⇄ Pixel 6a · 2 devices`, `⇄ 1 device`) | as above |

- A waiting binding contributes no word — `⇄` is the empty word list; several waiting bindings are
  still just `⇄`. The scope word `project` and the verb `waiting for` are gone, so a label appears
  only when its binding can answer.
- The state-to-word mapping is a pure `binding_word(label, state, inert, replaced) -> Option<(String,
  bool)>`; `binding_text` pairs each bound binding with its dialer state, and `indicator_text` joins
  the binding words, appends `ticket` when a ticket is live, then the terminal count — the ticket is
  a word like any other, so a waiting binding with a live ticket is `⇄ ticket` and a connected one
  with a live ticket is `⇄ Pixel 6a · ticket`. Each is unit-testable without a `Running`.
- The attached terminal's own bar keeps its words `attached` / `reconnecting…` (dim), wrapped in
  `RemoteIndicator`; that is the device's local attachment state, not the host's remote-control
  segment.

### 3. Draw: drop whole ` · ` groups from the right

`draw` splits the runs into groups: a run whose trimmed text is exactly `·` is a separator and
starts the next group — how `ctx.format` emits template separators and how `quota_runs` separates
two accounts. Then:

- Total the non-tail width of every group against the row the badges leave.
- While that total exceeds the row, drop the rightmost group holding no tail run, never group 0 (the
  mode and vim chips): the line stays a prefix of its groups, never a mid-segment cut.
- A group holding a tail run is never dropped; tail runs are then cut from the left to what the
  kept groups and badges leave, exactly as today (`truncate_row`), so a long command line still
  shows its end.
- The default template's priority ladder reads left to right, so groups drop from the right in
  this order: `hint`, `cost`, `context`, `remote`, `goal`, `bug_drafts`, `scheduled`, `jobs`,
  `agents`, `effort`, `quota.guardian`, `quota`, `model`, `location`, with the first group (`mode`
  and `vim`, which the template writes side by side with no ` · ` between them) never dropped. A
  script's own order is its ladder; nothing in the mechanism knows the default template.
- Group 0 wider than the row is clipped by the row as today; the bar never renders empty.
- A segment's own text stays atomic: `kimi · 5h 40%` drops as one group, not window by window,
  because its separators are inside one run.

The issue's example state becomes:

```
 ⏵⏵⏵ AFK mode on · D:\fontaine (1075-upgrade-outdated-w…) · opencode-go/deepseek-v4.1-flash · 5h 11% (15:05) · 7d 39% (Sun) · month 32% (Jan 12) · ⇄ · ctx 1%
```

## Implementation Steps

1. `statusbar.rs`: pass the model ref's account into `quota_segment` (from `account_of` in
   `quota_runs`), build the segment from parts joined with ` · ` with the label only when it
   differs, and update the existing `quota_segment` tests plus add the new cases.
2. `app.rs`: add `RemoteIndicator` and change `App::remote_indicator` to
   `Option<RemoteIndicator>`; `statusbar.rs` `snapshot` writes the run in its role and the plain
   string, and its tests use the new type.
3. `ui/remote.rs`: add `binding_word`, rewrite `binding_text` to return each non-waiting binding's
   word and broken flag, rewrite `indicator_text` to return `(String, bool)`, and have
   `sync_remote` set `RemoteIndicator::warning` / `::dim` (with `Starting` → `⇄`). Assert in a unit
   test that `Span::raw("⇄").width() == 1` (the width the bar budgets with).
4. `remote/client_ui.rs`: wrap `attached` / `reconnecting…` in `RemoteIndicator::dim`.
5. `statusbar.rs`: rewrite `draw`'s width accounting into group elision (a `groups` helper over the
   runs plus the drop loop), keeping the badges and the tail-run truncation. Update the existing
   `the_guardian_segment_follows_the_main_one_before_the_effort` test (`:1048-1060`): its bar is
   about 126 columns, so the `hint` group and the ` · ` that starts it drop, and its assertion has
   to check the line without that trailing separator (or draw it at a width where the hint fits).
6. Update every integration-test assertion that reads the remote segment's status-bar text, in
   `tests/remote.rs` and `tests/remote_binding.rs` — not only the `remote: …` waits: for example
   `remote_binding.rs:392` waits for `replaced (restart)`, which becomes `⇄ Pixel restart`, and
   `:432`'s `!live().contains("remote:")` becomes the absence of `⇄`.
7. `tests/common/mod.rs`: re-point `Ui::idle()` off the idle-hint text — `shift+tab mode ·` sits
   in the `hint` group, which the elision drops where the row overflows — onto the harness's own
   parked-loop counter, the `parks` cell `Ui::quiesce()` reads. The default harness row is 77
   columns plus the location (`dir_label` caps it at 40), so with a short temp path it fits the
   120-column `TestBackend` and the marker survives; a routed world's `mock/…` model ref (up to
   `mock/gpt-4o-mini`, seven columns over `test/mock`) on a platform whose temp path fills the cap
   takes it to 121–124 columns, and there the whole `hint` group goes. The gate is the park
   itself: `idle()` sends the same `Input::Resize` wake `quiesce()` does and returns once `parks`
   has advanced past the count it read at the call. The idle loop parks on every pass with no
   buffered input, before its `select`, so a prompt or picker the loop itself opens — an approval,
   a question, an elicitation, a dialog, a picker — is served between passes and still lets `parks`
   advance; only a turn awaited inside `serve_while` (and a modal screen served by `serve_modal`
   inside it) never reaches that point, so a running turn keeps `idle()` waiting. Nothing on the row
   is matched, so no elision can satisfy the wait early and no set of mode labels has to be kept in
   step with `statusbar::mode_label`; `idle()`'s doc comment states the gate and `quiesce()`'s
   caveats: a call made while a turn is open — or a modal screen inside it, served by `serve_modal`
   — never returns (use `wait_for*` / `wait_until*` there), and the `Resize` wake clears `refusal`
   and `attach_notice`. Its `idle()` call sites (`tests/rewind.rs`, `tests/sessions.rs` and the
   rest of the routed suite) then need no edit; update the waits and assertions that read hint
   text itself: the `shift+tab mode` reads in `tests/tui.rs`, including the
   `!live.contains("shift+tab mode ·")` running-turn waits (`:1328`, `:1866`, `:1952`), which become
   a positive check for the `Working…` row; the `shift+tab mode · /add-dir` waits in
   `tests/hooks.rs` and `tests/statusline.rs` (`:25`, `:72`), which move to `Ui::idle()`, keeping
   `tests/statusline.rs`'s two `!contains` assertions as a check that the idle hint itself is gone
   (`!screen.contains("/add-dir")`), which stays meaningful on the default harness where the hint
   fits; the model assertion at `tests/tui.rs:555`, whose `· other/second ·` bar is exactly 120
   columns and would itself drop the `hint` group on a platform whose temp path fills the 40-column
   location cap, which becomes a check on `· other/second` without the trailing separator; and the
   viewed-agent bar checks, whose `viewing …` text sits in the elided `hint` group —
   `tests/agents.rs:133`, `:195` and the 80-column `src/view.rs:1180` — which assert on the
   input-border title plus the bar's kept `ctx` group, or draw at a width where the hint fits; and
   the guardian-off `wait_until` workaround in `tests/remote.rs:829-832`, whose "Not `idle()`"
   comment (`:827-828`) names the hint marker the new gate no longer reads, which becomes
   `ui.idle()` and loses the comment.
8. Docs and changelog (below).

## Files to Modify

- `rust/fontaine-tui/src/statusbar.rs`
- `rust/fontaine-tui/src/app.rs`
- `rust/fontaine-tui/src/ui/remote.rs`
- `rust/fontaine-tui/src/remote/client_ui.rs`
- `rust/fontaine-tui/tests/remote.rs`
- `rust/fontaine-tui/tests/remote_binding.rs`
- `rust/fontaine-tui/tests/common/mod.rs`
- `rust/fontaine-tui/tests/tui.rs`
- `rust/fontaine-tui/tests/hooks.rs`
- `rust/fontaine-tui/tests/statusline.rs`
- `rust/fontaine-tui/tests/agents.rs`
- `rust/fontaine-tui/src/view.rs`
- `docs/tui.md`, `docs/remote.md`, `CHANGELOG.md`

## Trade-offs

- **Drop trailing ` · ` groups in `draw` (chosen)** vs **thresholding segments inside the default
  script**: the script cannot see the terminal width, and only `draw` knows the row; doing it in the
  draw also serves user scripts and the two badges without changing the script surface.
- **Separator runs as group boundaries (chosen)** vs **splitting the text at every ` · `**: a
  segment's own text keeps its internal separators atomic, and the boundaries are exactly the
  template's separators plus the separator `quota_runs` writes between accounts.
- **Comparing the quota label to the model ref's account (chosen)** vs **to
  `AccountUsage.account`**: identical for the main role, but the rule is about what the bar already
  shows, which is the model ref.
- **No HTML mockups**: the issue's table and result line fix the exact text; the change is one row
  of plain text and an arrow, which the `TestBackend` tests render.

## Documentation

- `docs/tui.md` — Status bar: the quota examples and the rule that the account label is left out
  when it names the account in the model ref; replace the narrow-terminal sentence with the group
  elision rule and the default ladder. The `/remote` row of the command table: the new texts. Status
  line script section: the row no longer clips mid-segment — whole ` · ` groups drop from the right
  first, the template order is the ladder, and `{command}` / the command standing in for `{hint}` is
  still cut from the left.
- `docs/remote.md` — the status bar table becomes the icon table (`⇄`, `⇄ <label>`, `⇄ ticket`,
  `⇄ <label> unbound`, `⇄ <label> restart`, `⇄ Pixel 6a · Pixel 8`, `⇄ Pixel 6a · 2 devices`), with
  broken states in the warning colour and what `project`/`waiting for` used to say; and the prose at
  `:168` that quotes `replaced (restart)` as the status text for a session whose project binding was
  replaced now says `⇄ <label> restart`.
- `CHANGELOG.md` — a `Changed` entry under `[Unreleased]`, naming #1077.

## Testing Strategy

Unit tests in `rust/fontaine-tui` (`cargo nextest run -p fontaine-tui`):

- `statusbar.rs` quota: the label is dropped when it equals the model ref's account and kept when
  it differs; the guardian keeps its label unless it equals the model ref's account; every window
  and reset time stays; a bar-level test shows the dropped label beside the model ref.
- `ui/remote.rs`: `binding_word` for every state (waiting → nothing, connected → label,
  inert/unbound → `<label> unbound` + broken, replaced → `<label> restart` + broken) and
  `indicator_text` for the empty, ticket, device-count, several-binding, words-plus-ticket
  (`⇄ Pixel 6a · ticket`) and broken combinations; the icon measures one column.
- `statusbar.rs` draw: a scripted line of groups at decreasing widths renders whole-group prefixes;
  the default bar drops `hint`, `cost`, `context`, `remote`, … in that order; group 0 is never
  dropped; a tail `{command}` run is still left-cut in what the kept groups leave; every width from
  1 to the full line for an app with no tail run yields a prefix of the full line (no mid-segment
  clip, no partial glyph).
- `snapshot`: the `remote` segment carries the warning role for a broken indicator and dim
  otherwise; `snapshot.remote` is the short text.

Integration tests (headless-driven TUI, `rust/fontaine-tui/tests`):

- `remote.rs`: a live ticket shows `⇄ ticket`; an attached terminal with no binding shows
  `⇄ 1 device`; two devices `⇄ 2 devices`; after `/clear` the remote segment is still shown.
- `remote_binding.rs`: a waiting project binding shows bare `⇄` (no label); a connected one shows
  `⇄ Pixel`; a replaced binding shows `⇄ Pixel restart`; `/remote-control-project off` removes the
  segment; a session in an unbound path shows no `⇄` (`:215`). These drive the real dialers, so they
  reach `binding_text` and `sync_remote`, which no unit test can.
- The harness moves with them: `Ui::idle()` gates on the idle loop's own parked pass, so the
  existing routed tests, which all wait on it, are the check that a dropped hint no longer stalls
  them on a long-temp-path world.

Manual verification: none needed — every state above is drawn through `TestBackend` or the
integration harness.

## Open Questions

None.
