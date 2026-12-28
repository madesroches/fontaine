# Coalesce Consecutive Streamed Reasoning Into One Card Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1057

## Overview

A provider that streams its reasoning as a run of small settled fragments makes the TUI render one
`thinking` card per fragment — a column of headers, each over a few words — instead of one card
that grows. Consecutive reasoning events with nothing between them are one reasoning run and become
one card, for both `ReasoningDelta` and settled `Reasoning` events.

## Current State

- `SessionEvent::ReasoningDelta(String)` is emitted for each `StreamEvent::Reasoning` fragment and
  `SessionEvent::Reasoning(String)` for each `StreamEvent::End { content: Reasoning }` block
  (`rust/fontaine-sdk/src/core/turn.rs:913-924`). rig's protocol has zero or more deltas per block
  then one End carrying that block's text, so a gateway that closes a reasoning block per chunk
  produces a run of `ReasoningDelta(fragment)` / `Reasoning(fragment)` pairs, or a run of
  `Reasoning(fragment)` alone, with no other event between.
- `Transcript::on_event` (`rust/fontaine-tui/src/transcript.rs:662-690`): `ReasoningDelta` appends
  only to a trailing `Entry::Reasoning { streaming: true, .. }` and otherwise pushes a new card;
  `SessionEvent::Reasoning` calls `settle_reasoning`.
- `settle_reasoning` (`transcript.rs:536-586`) finds the latest `Entry::Reasoning` and replaces its
  text only when `ended == false` and it is not committed; otherwise it pushes a **new** settled
  card. Every fragment after the first is therefore its own card.
- `Entry::Reasoning { text, live, streaming, clipped, ended }` (`transcript.rs:86-94`): while
  streaming `text` is the raw buffer and `live = display_text(text)`; once settled `text` is safe
  and `live` is empty. `reasoning_lines` (`transcript.rs:1529`) paints one `thinking` header per
  entry.
- `commit_entries` (`transcript.rs:1017`) and `commit_within` (`transcript.rs:1142`) commit a
  settled reasoning card to scrollback as soon as the live area needs room; anything appended to a
  committed entry is never shown again (scrollback is write-once).
- `keep_reasoning` (`transcript.rs:223`) trims trailing newlines as well as sanitising and clipping.
- The remote mirror (`fontaine-tui/src/remote/event.rs:226-240`, `remote/client_ui.rs:164-172`)
  converts `Entry::Reasoning` field by field; `fontaine-remote/src/mirror.rs` and the Android app
  use their own `mirror::Entry` and are unaffected.

## Design

### One card per reasoning run

A reasoning card is the trailing entry of the live area; every reasoning event appends to it
instead of pushing a new card. Two things make that possible with the existing shape:

1. **Split settled text from the open block.** Add one field to `Entry::Reasoning`:
   `settled: usize`, the byte length of `text` covered by the provider's settled copies.
   `text[..settled]` is settled and safe; `text[settled..]` is the raw deltas of the block being
   streamed. `ended` keeps its meaning recomputed: the card has no open block
   (`settled == text.len()` after a settle; false once a delta arrives after a settle). `settled`
   is always a char boundary: it is only set to `text.len()` after a settle, and appends happen
   after it.

2. **Treat a `Reasoning` event as settling only the open block.** The provider's settled copy
   replaces that block's deltas and appends after the blocks already settled:

   - `ReasoningDelta(delta)`: if the last entry is a `Reasoning` card not yet in scrollback,
     `text.push_str(delta)`, `streaming = true`, `ended = false`; else push a new streaming card
     (`settled = 0`) as today. `refresh_reasoning` then refreshes `live`.

   - `Reasoning(full)`, target in order:
     1. the last entry, when it is a `Reasoning` card and not committed: `text = keep_reasoning(text[..settled] + full)`,
        `settled = text.len()`, `streaming = false`, `ended = true`, `live` cleared,
        `clipped = (settled > 0 && clipped) || cut`. An empty result pops the card when it is the
        last entry.
     2. otherwise the latest `Reasoning` card anywhere with `ended == false` (an unsettled card
        whose End arrived after an assistant entry): the same replacement of its open run, unless
        it is already committed (then ignored, as today — `a_late_settled_reasoning_for_a_card_in_scrollback_is_ignored`).
     3. otherwise push a new settled card (`text = keep_reasoning(full)`, `settled = text.len()`),
        dropping it when blank, as today.

   This handles both trigger shapes: a run of `Reasoning(chunk)` appends (case 1 with an empty open
   run), and a `ReasoningDelta(chunk)` / `Reasoning(chunk)` pair replaces the delta run with the
   chunk rather than appending it twice.

### Writing to scrollback

A trailing `Reasoning` card is not committed by `commit_entries` or `commit_within` until another
entry follows it. As soon as any other entry is pushed (`finish_streaming` runs first), the card
is no longer trailing and commits folded to its first five rows, as it does today. A card left
trailing at exit is written by the screen path's `commit_all`, and printed by `Linear::render` on
its `app.flush` render, so screen-reader mode does not drop it either.

### Clipping, sanitising and trimming

- `keep_reasoning(raw)` becomes `clip_middle(display_text(raw))`: no trailing-newline trim. Joining
  fragments and blocks would otherwise eat newlines between them. Only the three host renderers
  trim (`reasoning_lines`, `linear.rs` `label` and `expanded_card`); the remote mirror and the
  Android app do not, so the trim moves to the mirror boundary (see below).
- `settle_reasoning` sets `clipped = (settled > 0 && clipped) || cut`: a clipped streaming buffer
  that the provider's settled copy replaces has been discarded, so its flag must not survive; the
  flag is kept only for a retained clipped settled prefix.
- `refresh_reasoning`: when `settled == 0` clip the whole buffer as today; when `settled > 0` clip
  only the open suffix (`&text[settled..]`, `clipped |= cut`), so `settled` stays valid. The card
  stays bounded at `OUTPUT_KEEP_BYTES + 2 * OUTPUT_KEEP_BYTES` plus the `live` cache.
- `finish_streaming`'s `Reasoning` arm sanitises and clips the whole card, since a credential can
  straddle the settled/open boundary, and remaps `settled` onto the kept text: a boundary inside
  the cut middle moves to the head, and one past the tail moves by the cut size. When redaction
  changes the settled prefix so `safe` no longer starts with it, the whole redacted card is
  settled (`settled = text.len()`, `ended = true`), so a late settled copy cannot append to text
  whose credential prefix is gone. It does not trim, and pops an empty trailing card as today.

### Remote and Android

No wire change: `mirror::Entry::Reasoning` keeps its fields. `to_wire` already carries text/live/
streaming/clipped/ended; `client_ui.rs` fills `settled` on the rebuilt local entry with
`if streaming { 0 } else { text.len() }` — a mirrored device receives settle-by-entry updates from
the host, never the host's events. The device's transcript gets the same trailing-card commit rule
from the shared `Transcript` code, so a growing card stays in its live area too.

`mirror::Entry::from_value` trims trailing newlines from a `Reasoning` entry's `text` and `live`
as it builds the entry, so both device consumers (the rebuilt local transcript and
`shown_reasoning`) get what the host's own renderers would have shown.

### Rendering

Unchanged: one entry already paints one `thinking` header. A card settled after each fragment
renders folded (first five rows + `… +N rows`) until the next delta arrives, when it renders live
(last five rows) again; the transcript view and linear mode read `text` as before.

## Implementation Steps

1. `rust/fontaine-tui/src/transcript.rs`:
   - Add `settled: usize` to `Entry::Reasoning` with `#[serde(skip)]` (so the host's
     serialization stays byte-identical to the wire form), update the variant doc.
   - `keep_reasoning` drops the trailing-newline trim; `refresh_reasoning` clips only the open
     suffix when `settled > 0`; `finish_streaming` sanitises and clips the whole card and remaps
     `settled`.
   - Rewrite `settle_reasoning` to the three-case target selection above.
   - `ReasoningDelta` arm of `on_event`: append to any trailing, uncommitted `Reasoning` card
     (settled or streaming), setting `settled` untouched, `streaming = true`, `ended = false`.
   - `commit_entries` and `commit_within`: stop before a trailing `Entry::Reasoning`;
     `commit_entries` takes a flush flag that commits such a card too.
   - Bring the doc comments in line with the new behavior: `settle_reasoning` (settles the open
     run and keeps the settled prefix, replacing a trailing settled card as well as an unended
     one), `commit_entries` (commits what has settled, stopping before a trailing reasoning card
     unless flushing), and `commit_within` (a trailing reasoning card stays live whatever the
     budget, streaming or settled).
2. `rust/fontaine-tui/src/remote/client_ui.rs`: set `settled` when rebuilding `Local::Reasoning`.
   `rust/fontaine-tui/src/remote/event.rs`: `to_wire`'s `Host::Reasoning` destructure ignores the
   new `settled` field (no wire change), and the `E::Reasoning` test literal gains `settled: 0`
   (what `from_wire` rebuilds for a streaming card).
   `rust/fontaine-remote/src/mirror.rs`: `Entry::from_value` trims trailing newlines from a
   `Reasoning` entry's `text` and `live`, and the `Entry::Reasoning` doc says the entry's text is
   the settled reasoning rather than a raw buffer.
   `rust/fontaine-tui/src/linear.rs`: `Linear::render` passes `app.flush` to `commit_entries`, so
   screen-reader mode prints a card still trailing at exit.
3. `rust/fontaine-tui/src/transcript/tests.rs`: new tests (below) and adjust the existing tests
   that commit a freshly settled trailing card (`a_streaming_card_shows_its_last_five_rows_and_a_settled_one_its_first_five`,
   `a_short_settled_card_has_no_footer`, `an_over_budget_live_area_does_not_commit_a_streaming_reasoning_card`):
   close the card with a following entry where they mean "the card committed".
   `rust/fontaine-tui/src/linear.rs` `reasoning_prints_once_settled_folded_with_a_count_of_the_rest`:
   close the card before the render that expects the printed `thinking:` block, and add a test
   that a trailing settled card is printed on the `app.flush` render. `rust/fontaine-tui/src/screen/tests.rs`:
   new harness test (below). `rust/fontaine-tui/examples/live_area.rs`: a `reasoning` mode that
   streams fragmented reasoning (a `ReasoningDelta`/`Reasoning` pair per fragment, a render
   between each) then a reply, described in the file's doc comment, for the manual check below.
   `rust/fontaine-remote/src/mirror.rs`: decode assertion (below).
4. Docs and changelog (below).
5. `tasks/fontaine_harness_plan.md`: append this plan's dated `## Decisions` lines at the end of
   the `## Decisions` → `### TUI` subsection.

## Files to Modify

- `rust/fontaine-tui/src/transcript.rs`
- `rust/fontaine-tui/src/transcript/tests.rs`
- `rust/fontaine-tui/src/linear.rs`
- `rust/fontaine-tui/src/screen/tests.rs`
- `rust/fontaine-tui/examples/live_area.rs`
- `rust/fontaine-tui/src/remote/client_ui.rs`
- `rust/fontaine-tui/src/remote/event.rs`
- `rust/fontaine-remote/src/mirror.rs`
- `docs/tui.md`, `docs/terminal.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md`

## Decisions

- 2026-12-28: (#1057) Coalesce consecutive reasoning in the transcript, not in the event stream
  (`turn.rs` is unchanged); reason: the fragment-per-End shape comes from the gateway through rig,
  and the transcript must render consecutive reasoning sensibly whatever a provider does.
- 2026-12-28: (#1057) A trailing reasoning card is never committed to scrollback, only once another
  entry follows it; reason: scrollback is write-once, so an early commit would hide or split later
  fragments.
- 2026-12-28: (#1057) `settled` is a byte offset into `text` rather than a separate pending
  string; reason: rendering, linear mode, the transcript view and the remote mirror keep reading
  one string.
- 2026-12-28: (#1057) The trailing-newline trim of reasoning text lives at the mirror boundary
  (`mirror::Entry::from_value`), not on the wire or in the Android app; reason: the wire and both
  device consumers pass reasoning text verbatim, so a trailing newline would land in the
  clipboard and render blank rows.
- 2026-12-28: (#1057) Supersedes the archived `model_reasoning_card_plan.md` behaviour:
  `Reasoning(full)` now coalesces into the trailing card instead of being ignored, and a settled
  card commits only once it is no longer trailing.
- 2026-12-28: AFK: (#1057) The gateway's reasoning-block-per-chunk shape is not reported upstream
  (rig or `opencode-go`) and no follow-up issue is filed; reason: the rendering fix stands alone,
  an external report is a maintainer action, and no repo policy requires either.
- 2026-12-28: AFK: (#1057) Declined the `clipped` split into prefix and open-suffix flags: keep
  `clipped = (settled > 0 && clipped) || cut` with the one bool; reason: the issue is about
  coalesced cards, the one-bool formula preserves today's behavior for a single-block card
  (`settled == 0`), and the alternative of not flagging a clipped suffix would lose the flag for
  a streaming-only card whose buffer was clipped.
- 2026-12-28: (#1057) `finish_streaming` redacts and clips the whole reasoning card and remaps
  `settled` onto the kept text, settling the whole card when the redaction changes its prefix;
  reason: a credential can straddle the settled/open boundary, and clipping the open suffix alone
  could cut a token the redactor no longer recognises or leave a boundary a late settled copy
  re-exposes.

## Documentation

- `docs/tui.md` "Model reasoning": consecutive reasoning from one model call with no other entry
  between stays one card, so a provider that streams reasoning as many small fragments does not
  produce one `thinking` header per fragment; a settled card stays folded in the live area while
  it is the last entry and is written to scrollback once a following entry arrives, or at exit if
  it is still the last entry. Adjust the general scrollback sentence (~line 37) accordingly.
- `docs/terminal.md` reasoning row (~line 237): one `thinking: <first line>` block per reasoning
  run, printed folded once a following entry arrives, or at exit if it is still the last entry.
- `CHANGELOG.md` Unreleased → Fixed: streamed reasoning fragments render as one `thinking` card
  (#1057).

## Testing Strategy

Transcript unit tests in `rust/fontaine-tui/src/transcript/tests.rs`:

- a run of `Reasoning(chunk)` events with no other entry between stays one card with the chunks
  joined, and a following assistant entry commits it as one `thinking` block (the issue's case);
- alternating `ReasoningDelta(chunk)` / `Reasoning(chunk)` stays one card and its text is the
  chunks once, not duplicated;
- multi-block coalescing: settled blocks then an open delta run then its End keeps the settled
  prefix and replaces only the open run;
- a trailing settled reasoning card is not committed by `commit` or `commit_within` until another
  entry follows, then commits folded (`… +N rows` as before);
- late `Reasoning(full)` after an assistant entry still settles the earlier unended card (existing
  test `a_late_settled_reasoning_replaces_the_earlier_card_and_stays_one`);
- tool calls and assistant text still separate reasoning runs into separate cards (existing
  `interleaved_reasoning_and_tool_calls_stay_separate_cards`);
- coalesced fragments past the bound stay clipped and bounded, redacting before cutting, and a
  settled copy that replaces a clipped streaming buffer under the bound clears `clipped` (extend
  the existing streaming memory test).

In `rust/fontaine-tui/src/linear.rs`: a trailing settled reasoning card is printed by
`Linear::render` on the `app.flush` render, and not on the render before it.

Screen harness test in `rust/fontaine-tui/src/screen/tests.rs` (the vt100 `emulated::Harness`),
`coalesced_reasoning_commits_once_across_the_scrollback_boundary`, patterned on
`held_warnings_stay_anchored_while_a_reply_streams_across_the_boundary`: sixty notices, a run of
`ReasoningDelta`/`Reasoning` fragments with a render between each, then an `AssistantDelta`;
`scrollback() + real()` holds `thinking` once with the folded card body and the reply.

`rust/fontaine-remote/src/mirror.rs`: a decode assertion that a `Reasoning` entry with trailing
newlines in `text` and `live` decodes trimmed, surfaced through `shown_reasoning`.

## Manual Verification

The vt100 harness models the screen, not the terminal, and this plan changes what reaches
scrollback, so check the terminal once by hand (per `tasks/design/testing.md`):

1. `cargo build -p fontaine-tui --example live_area` (from `rust/`).
2. `env -u TMUX tmux -L repro -f /dev/null new-session -d -s repro -x 80 -y 12
   'target/debug/examples/live_area reasoning; sleep 30'`
3. After `DONE`, `env -u TMUX tmux -L repro capture-pane -p -t repro -S - -E -`: one folded
   `thinking:` block with its `… +N rows` footer and the reply, each once, and no stale or
   duplicated live rows.
