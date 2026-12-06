# Expand Affordance Plan (#274)

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/274

## Overview

Every cut card in the transcript ends with a separate `expand: /expand N` row (`expand: /expand
thinking` for reasoning), a row of UI chrome per collapsed call. This plan removes those rows and
the `/expand` command with them, and replaces both with keys. The status line names the expand key
while the latest card is cut. Alt+PgUp opens the Ctrl-O transcript view focused on the latest tool
or reasoning card, shown whole, and walks between cards there. Plain PgUp, which does nothing on
the main screen today, scrolls back into the view. While a `job_output` call waits on a subagent,
its pending card shows a live tail of that agent's transcript, the way a streaming reasoning card
does. The screen-reader renderer keeps the word `cut` on the call's own line, and the card key
prints the latest card whole there.

## Current State

- **Screen renderer.** `tool_lines` (`rust/fontaine-tui/src/transcript.rs:1393`) computes `cut`
  from the folded command (`… (+N rows)`), the output tail (`… N earlier rows`, or a clip with
  nothing skipped) and the diff cap (`diff_rows` returns whether it left lines out,
  `rust/fontaine-tui/src/diff.rs:17`). It pushes `  expand: /expand {ordinal}` when `cut` is set
  (`transcript.rs:1563`). `reasoning_lines` (`transcript.rs:1310`) pushes
  `  expand: /expand thinking` for a settled card cut at `REASONING_ROWS` or clipped (`:1381`).
- **Linear (screen-reader) renderer.** `label` (`rust/fontaine-tui/src/linear.rs:226`) prints
  `expand: /expand thinking` (`:249`) and `expand: /expand {ordinal}` (`:288`). `expanded_card`
  (`:316`) prints a card whole. The `Entry::Expanded` arm (`:292`) and the Ctrl-O print path
  (`:385`) both use it.
- **`/expand`.** `Command::Expand` and its `BUILTINS` row (`rust/fontaine-tui/src/commands.rs:87,
  197, 399`), `ExpandTarget` and `expand_target` (`:1005-1030`). The handler is in
  `rust/fontaine-tui/src/ui/commands/reports.rs:142`, wired in `ui/mod.rs:1656`. It calls
  `Transcript::expand` (`transcript.rs:733`), which pushes an `Entry::Expanded(Box<Entry>)`
  (`:84`). `listed()` (`:786`) filters those out of the transcript view. The ordinal field on
  `Entry::Tool` (`:65`) and its `calls` counter (`:109`) exist for `/expand`. `settle` (`:440`)
  also uses the ordinal to tell a follow-up copy from an unrelated call with a reused provider id.
- **Remote.** `Entry` is the mirror's wire type (`rust/fontaine-tui/src/remote/event.rs:335`);
  `capped` has an `Expanded` arm (`:114`). The Android model maps `"Expanded"` to the inner card
  (`rust/fontaine-android/src/model.rs:133`) and maps any unknown tag to `Entry::Other`.
- **Transcript view.** `TranscriptView` (`rust/fontaine-tui/src/transcript_view.rs`) scrolls the
  cached `verbose_lines` (every card whole) with Up/Down/PgUp/PgDn/Home/End and closes on the
  `transcript` key, Esc or `q`. It has no notion of entries: the cache is a flat `Vec<Line>`.
  `App::toggle_transcript` (`rust/fontaine-tui/src/app.rs:1571`) opens it, or sets
  `transcript_print` in linear mode.
- **Keys.** `TuiAction` (`rust/fontaine-sdk/src/core/keybindings.rs:201`, `ALL` at `:238`,
  `default_keystroke` at `:257`) and the TUI default table (`rust/fontaine-tui/src/keymap.rs:37`).
  Nothing handles PgUp or PgDn on the main screen. Only the approval prompt, the bug prompt and the
  transcript view handle them.
- **Pending calls.** A pending card is its `•` row with `…` and no body (`transcript.rs:1420`). The
  summary shows JSON for tools without a `SUMMARY_KEYS` argument (`:142`), so `job_output` reads
  `job_output {"id":"plan-review-r1"}`. A subagent's events already reach
  `App::agent_views[id].transcript` while it runs (`ui/turn.rs:1776`). The attach client gets the
  same mirror (2026-11-23 #746 decision). `App::agent_summaries` holds every tree agent with its
  `name` and `id`; the host fills it, but `client_ui::apply_status`
  (`rust/fontaine-tui/src/remote/client_ui.rs:37`) ignores `Status.agents`, so on a device it
  stays empty.
- **Status line.** `statusbar::snapshot` (`rust/fontaine-tui/src/statusbar.rs:354`) fills named
  segments. The default Rune template is
  `rust/fontaine-sdk/src/core/statusline/default.rn`, and the segment list is documented in
  `docs/tui.md:201`.

## Design

### 1. No affordance rows in the transcript

- `tool_lines` and `reasoning_lines` keep computing `cut`, but return it (`-> bool`) instead of
  pushing a row. The existing markers stay: `… (+N rows)`, `… N earlier rows` and
  `… N more changed lines`. A clip with nothing skipped already sets `cut` and still prints no
  marker. That is acceptable, because the view shows the clip notice.
- A settled reasoning card cut at `REASONING_ROWS` gets no marker today besides the hint. It now
  ends with a dim italic `  … +N rows` row in the hint's place, so the card keeps the same height
  and a reader still sees that it was folded. A clip-only cut gets no row.
- A new `pub(crate) fn card_cut(entry: &Entry, width: usize, glyphs: Glyphs, theme: &Theme) -> bool`
  returns that bool by running the folded renderer into a scratch buffer. It is used only for the latest card,
  so the cost is one card's render per status refresh.

### 2. `/expand` removed

These are deleted: `Command::Expand`, its `BUILTINS` row and name mapping, `ExpandTarget`,
`expand_target`, `Ui::expand`, `Transcript::expand`, `Entry::Expanded` and every match arm on it
(`entry_lines`, `listed`, `linear::label`, `remote::event::capped`, the Android model), and the
`live_area` example's expand step. `/expand` then becomes an unknown command, with the usual
"unknown command" handling.

The `ordinal` field and the `calls` counter stay. `settle` needs them to match a follow-up to its
original, and the field is on the wire. Their doc comments change from "what `/expand` takes" to
that purpose.

### 3. Status-line `expand` segment

- `Transcript::latest_card(&self) -> Option<(usize, &Entry)>` returns the last `Tool` or settled
  `Reasoning` entry in `listed()` with its card number (its position among those entries in
  `listed()` order), skipping reasoning while `show_reasoning` is off. A follow-up copy and its
  original hold the same state, so either one serves.
- `App` gains `columns: usize`, written by `Screen::render` from the frame width; linear mode
  leaves it at 0, which disables the segment.
- `statusbar::snapshot` puts a new `expand` segment: dim `<keys> expand`, where `<keys>` is the
  `card_previous` binding through the existing `binding` helper. It shows only when
  `app.shown().latest_card()` is `card_cut` at `app.columns` (passing `app.theme`). It is empty when the action is
  unbound and in linear mode.
- `"expand"` is added to `SEGMENTS` (`rust/fontaine-sdk/src/core/statusline/snapshot.rs`), which
  `StatuslineSnapshot::segment` and the default-script check read.
- `default.rn` gains `{expand}` before `{hint}`. It is listed with the other segments in
  `docs/tui.md`, and custom scripts can place it.

### 4. Card navigation in the transcript view (keys F and G)

New global actions in `TuiAction` (`as_str`, `ALL`, `default_keystroke`), and the TUI default
table:

| Action | Default | Main screen | Transcript view |
|---|---|---|---|
| `card_previous` | `alt+pageup` | Open the view focused on the latest card | Focus the previous card |
| `card_next` | `alt+pagedown` | — | Focus the next card |
| `scroll_back` | `pageup` | Open the view one page above the end | — (plain PgUp keeps scrolling) |

Inside the view, `[` and `]` do what `card_previous` and `card_next` do. Some terminals keep
Alt+PgUp for themselves, so the view needs keys that always arrive. Enter and Space fold or unfold
the focused card.

**Cards in the view.** `verbose_lines` becomes
`verbose_render(&self, width, theme, folded: &HashSet<usize>) -> VerboseRender`, which returns
`{ lines, cards: Vec<CardSpan { card: usize, start: usize, len: usize }> }`. `card` is the card
number: the position among the `Tool` and shown `Reasoning` entries in `listed()` order. It is not
an `entries` index, which `recommit` shifts when it drops follow-up copies on a reprint. `cards`
holds one span per such entry. A folded card renders with the folded form
(`full = false`); every other card renders whole, as today. The linear renderer and the cache key
keep using the lines; the cache key gains a `folded` generation counter.

**`TranscriptView` state.** It gains these fields:

- `focus: Option<usize>`, a card number. `/clear` empties the transcript, so the view clamps
  `focus` and drops `folded` numbers at or above the new card count.
- `folded: HashSet<usize>`, empty at open, so every card starts whole as the view shows them today.
- `close_at_bottom: bool`, set by `page_back()`.

`TranscriptView::focus_latest(card: usize)` and `TranscriptView::page_back()` are constructors
alongside `new()`. Since `window(&self)` cannot write the plain `scroll`, they set a pending request
in a `Cell`, like `follow`: page up from the end, or reveal the focused card. `window` resolves it
against the fresh render into a `Cell`-backed `scroll`. `handle_key` gains these arms:

- **`card_previous`, `card_next`, `[`, `]`.** Move the focus to the previous or next span. With no
  focus they start from the last span. The window then scrolls so the focused card's first row is
  on screen, and its whole span too when it fits. Moving focus to a card above the tail stops
  following, and focusing the last card while it fits resumes following, through the existing
  `scroll_to`.
- **Enter, Space.** Toggle `focus` in `folded`, then keep the card's first row where it was.
- **PgDn.** When `close_at_bottom` is set and the view is already at the bottom, close it. A
  view opened another way keeps today's PgDn.

The existing `KeyCode::PageUp/PageDown` arms ignore modifiers, so `handle_key` checks
`mapped == Some(CardPrevious | CardNext)` before `match key.code`, as `Transcript` already is;
otherwise Alt+PgUp would page instead of moving focus.

`window` takes the spans from the render. A focused card's first row is drawn `REVERSED`, the
selection convention in `theme.rs`. The footer becomes
`↑↓ PgUp/PgDn scroll · <card keys> card · enter fold · esc close`, with the keys taken from the
keymap.

**`App` wiring.** In the global key dispatch, next to the `Transcript` arm (`app.rs:1938`), and
under the same guards (no approval or question up, not typing a reason, agents panel closed):

- `card_previous` with no view open: `latest_card()` gives `(card, _)` and
  `transcript_view = Some(TranscriptView::focus_latest(card))`. When there is no card, it does
  nothing and sets `attach_notice` to `no tool call or reasoning yet`, which shows until the next
  input or the start or end of a turn (`handle_input`, `run_turn` and `settle_turn` clear it),
  whether or not a turn runs (`App::refusal` shows only while running). The doc comment on
  `attach_notice` (`app.rs:296`) is updated to cover this use. In linear mode, which
  has no status bar, it writes that text as a transcript notice instead.
- `scroll_back` with no view open: `TranscriptView::page_back()`. The first `window` call resolves
  the pending request to `scroll = max_scroll - page`.
- Linear mode: `card_previous` sets a new `card_print` flag. The linear renderer then prints
  the `latest_card()` entry through `expanded_card`, which replaces the screen reader's `/expand`.
  `scroll_back` does nothing there, as Ctrl-O opens no view.

`card_next` on the main screen does nothing.

### 5. Live tail for a pending `job_output` (H)

- `summarize` and `call_text` special-case `job_output` and `job_cancel`, as they do `todo_write`,
  and use their `id` argument, so they read `job_output plan-review-r1` instead of JSON.
  `SUMMARY_KEYS` is unchanged, so `board_update` and other tools with an `id` argument keep their
  summaries.
- `Glyphs` gains `live_gutter`: `┊ `, with ASCII `: `.
- `App::live_tail(&self, entry: &Entry, width: usize) -> Option<Vec<Line<'static>>>` returns
  `Some` for a `Tool` entry that is `Pending`, has `tool == "job_output"`, and whose `call` (the
  bare id) does not start with `job-` (the SDK's `is_subagent_ref` rule). The id is resolved to an
  `agent_views` key: directly, or through the `agent_summaries` entry whose `name` matches (its
  `id`). On a device, `apply_status` stores `status.agents` into `app.agent_summaries`, the same
  `AgentSummary` type. The result is the last `REASONING_ROWS` rows of that agent's transcript,
  rendered at `width - 4`. `App::live_tail` calls
  `Transcript::tail_rows(width, theme, rows) -> Vec<Line>` in `transcript.rs`, which walks entries
  from the end with the private `entry_lines` until enough rows exist, so a long agent transcript
  costs only its tail. Each row is dim behind `  {live_gutter}`. An agent with no transcript yet yields
  `None`, which leaves today's bare pending row.
- `Transcript::live_lines_with(width, theme, tail: &dyn Fn(&Entry) -> Option<Vec<Line>>)` appends
  the tail after a pending card's row. `live_lines` becomes `live_lines_with(.., &|_| None)`. Three
  callers pass `|e| app.live_tail(e, width)`: `view::draw_transcript`, the `held` measurement in
  `Screen::render` (`screen.rs:508`, so the commit budget counts the tail rows) and
  `view::height`'s transcript rows (`view.rs:130`). `commit_within` and `commit` never add a tail:
  a card released to scrollback while pending is written as its bare row, as today, and the
  settled card that follows is folded like any other. `commit_within` subtracts only the bare row,
  so it over-commits by the tail's rows (see Decisions).

### 6. Screen reader (I)

- The `expand:` lines in `linear::label` are deleted. A tool line whose card is cut gains
  ` · cut` after its status: `tool: shell cargo test — done · cut`. "Cut" covers the same
  conditions as today's hint: a multi-line call, a shown diff, or skipped or clipped output.
- A cut reasoning card ends with `… N more lines` in place of the hint, only when rows were
  skipped (`skipped > 0`); a clip-only card prints no marker line, as in the screen renderer.
- The Ctrl-O print path (`linear.rs:385`) is unchanged, and `card_print` (section 4) reuses
  `expanded_card`.

## Mockups

`tasks/expand_affordance_mockups/` (open `index.html`):

- `option-0-today.html`: today's layout, with the rows this removes highlighted.
- `option-a-header-tag.html` … `option-e-gutter-ordinals.html`: alternative transcript treatments
  (header ordinal, hint on the cut marker, status-line hint, end-of-row cell, ordinal gutter).
- `option-f-transcript-view-nav.html`: card focus, fold and the key table in the Ctrl-O view.
- `option-g-pgup-entry.html`: PgUp opening the view one page up.
- `option-h-live-tail.html`: the pending `job_output` card today, while it waits, and once settled.
- `option-i-screen-reader.html`: the linear renderer before and after.
- `recommended.html`: the chosen combination, C + F + G + H + I without `/expand`.

## Implementation Steps

1. **SDK keys.** Add `CardPrevious`, `CardNext` and `ScrollBack` to `TuiAction`, with `as_str`
   names `card_previous`, `card_next`, `scroll_back`, `ALL` growing to 16, and defaults
   `alt+pageup`, `alt+pagedown`, `pageup`. Update the SDK keybinding tests.
2. **TUI default table.** Add the three defaults to `rust/fontaine-tui/src/keymap.rs`, and the
   bound keys to `/help`'s `keys_line` (`reports.rs:58`) as `<keys> cards`, which lists the
   `card_previous` and `card_next` bindings and goes right after the `transcript` part of the line.
3. **Folded renderers.** `tool_lines` and `reasoning_lines` return `cut` and stop pushing hint
   rows. Add the reasoning `… +N rows` marker, `card_cut` and `latest_card`
   (`transcript.rs`).
4. **Remove `/expand`.** Make the deletions listed in Design section 2 in `commands.rs`,
   `ui/commands/reports.rs`, `ui/mod.rs`, `transcript.rs`, `linear.rs`, `remote/event.rs`,
   `fontaine-android/src/model.rs` and `examples/live_area.rs`, and update the `ordinal` doc
   comments.
5. **Linear renderer.** Add ` · cut` on the call line and `… N more lines` for reasoning, and print
   the latest card on `card_print` (`linear.rs`, `app.rs`).
6. **Verbose render with spans.** Add `verbose_render`, which takes `folded` and returns the card
   spans. Keep a thin `verbose_lines` wrapper for the linear and test callers.
7. **`TranscriptView`.** Add focus, fold, the opener, the new constructors and key arms, the focus
   highlight in `window`, and the footer (`transcript_view.rs`).
8. **`App` dispatch.** Handle `card_previous` and `scroll_back` from the main screen under the
   `Transcript` guards, and `card_print` in linear mode (`app.rs`).
9. **Status segment.** Add `App::columns`, set it in `Screen::render`, add the `expand` segment in
   `statusbar.rs`, register `"expand"` in `SEGMENTS` (`snapshot.rs`), and add `{expand}` to
   `default.rn`.
10. **Live tail.** Add the `job_output`/`job_cancel` special case in `summarize` and `call_text`,
    `Glyphs::live_gutter`, `live_lines_with`, `Transcript::tail_rows`, `App::live_tail`, and the three call sites (`view.rs`, `screen.rs`).
    Make `apply_status` store `status.agents` into `app.agent_summaries` (`remote/client_ui.rs`).
11. **Docs and plan.** Update the pages listed under Documentation, add the Decisions lines to the
    master plan, add a CHANGELOG entry, and move this plan to `tasks/completed/`.

## Files to Modify

- `rust/fontaine-sdk/src/core/keybindings.rs`
- `rust/fontaine-sdk/src/core/statusline/default.rn`
- `rust/fontaine-sdk/src/core/statusline/snapshot.rs`
- `rust/fontaine-tui/src/keymap.rs`
- `rust/fontaine-tui/src/reports.rs`
- `rust/fontaine-tui/src/transcript.rs`
- `rust/fontaine-tui/src/transcript_view.rs`
- `rust/fontaine-tui/src/linear.rs`
- `rust/fontaine-tui/src/app.rs`
- `rust/fontaine-tui/src/view.rs`
- `rust/fontaine-tui/src/screen.rs`
- `rust/fontaine-tui/src/statusbar.rs`
- `rust/fontaine-tui/src/theme.rs`
- `rust/fontaine-tui/src/commands.rs`
- `rust/fontaine-tui/src/ui/commands/reports.rs`
- `rust/fontaine-tui/src/ui/mod.rs`
- `rust/fontaine-tui/src/ui/tests.rs`
- `rust/fontaine-tui/src/remote/event.rs`
- `rust/fontaine-tui/src/remote/client_ui.rs`
- `rust/fontaine-tui/examples/live_area.rs`
- `rust/fontaine-android/src/model.rs`
- `docs/tui.md`, `docs/terminal.md`, `docs/configuration.md`, `docs/index.md`
- `CHANGELOG.md`, `tasks/fontaine_harness_plan.md`

## Trade-offs

- **Alt as the card modifier.** Many terminals take Shift+PgUp/PgDn for their own scrollback, and
  Ctrl+PgUp/PgDn switches tabs in GNOME Terminal and others. Alt reaches the app in more terminals
  than either, and all three actions can be rebound.
- **Live tail only for `job_output` on a subagent (H).** That transcript already exists in memory.
  A shell or background-job tail would need a new progress event from the SDK tools, which is its
  own change.

## Decisions

- 2026-12-06 (user): Chosen combination C + F + G + H + I, as shown in `recommended.html`.
- 2026-12-06 (user): `/expand` is removed outright and is not kept as an alias.
- 2026-12-06: Removing `Entry::Expanded` means a device on this build cannot decode a snapshot
  from an older host whose transcript holds an `/expand` card, and the attach fails with
  `undecodable snapshot`. This is accepted because no release has shipped. The Android parser
  maps unknown tags to `Other` and is unaffected.
- 2026-12-06: `commit_within` over-commits by the tail rows of a pending `job_output` card it
  releases to scrollback, because it subtracts only the bare row. This is accepted as small.
- 2026-12-06: Master-plan TUI lines to add: `/expand` is removed and supersedes the 2026-10-26
  `/expand` lines; the transcript carries no expand text, unlike Claude Code's inline
  `(ctrl+o to expand)`, by owner decision on #274; `card_previous`, `card_next` and `scroll_back`
  default to Alt+PgUp, Alt+PgDn and PgUp; a pending `job_output` on a subagent shows that agent's
  live tail.
- 2026-12-06: AFK: `{expand}` goes before `{hint}` in the default status line, not after it as the
  mockup shows, because the idle hint is drawn whole and anything after it is clipped on terminals
  under about 120 columns.

## Documentation

- **`docs/tui.md`.**
  - The card paragraph (lines 51-59) loses the `expand:` row and `/expand`, and points to the
    status segment and Alt+PgUp.
  - The model-reasoning paragraph (64-70) describes the `… +N rows` marker and drops
    `/expand thinking`.
  - The `/expand` row of the commands table (~819) is deleted.
  - Line 1461 ("`/expand` and `/copy` act on the transcript on screen") drops `/expand`, and the
    Ctrl-O linear print at 1281 reads "in full" instead of "in their `/expand` form".
  - The keys table (~352) gains Alt+PgUp, Alt+PgDn and PgUp.
  - The transcript view section (1252+) describes card focus, fold, `[` and `]`, and PgDn closing
    a view opened by PgUp.
  - The status-line segment list (201) and the default template (176) gain `expand`.
  - A pending `job_output` live tail is described next to the card paragraph.
- **`docs/terminal.md`.** The linear table rows for `thinking:` and `tool:` (230-235) describe
  ` · cut`, the reasoning marker and the card key printing the latest card, and the
  `no transcript` row (235) reads "in full" instead of "the whole form `/expand` prints". A note covers
  terminals that intercept Alt+PgUp (use `[` and `]` in the view, or rebind).
- **`docs/configuration.md`.** The `[keybindings]` action table gains the three actions; the
  `show_reasoning` row (1460) drops `/expand thinking`.
- **`docs/index.md`.** `/expand` is dropped from the command list.
- **`CHANGELOG.md`.** One Unreleased entry: `/expand` and the `expand:` rows are removed, and the
  card keys and the live tail are added.

## Testing Strategy

All checks are unit tests in `fontaine-tui` and `fontaine-sdk`; nothing needs a live service.

- **Transcript (`transcript.rs`).** Update the tests that assert `expand: /expand 1`
  (`a_long_command_folds_to_three_rows…`, `output_shows_its_last_ten_rows…`,
  `output_over_the_cap…`, `a_long_diff_folds…`, the reasoning-fold tests at ~2954) to expect no
  hint row. A cut reasoning card ends with `  … +N rows`. Add:
  - `card_cut` is true for each cut kind (folded command, skipped output, clip only, diff over
    the cap) and false for a card that fits.
  - `latest_card` skips hidden reasoning and returns the newest card.
  - `verbose_render` spans cover exactly each card's rows, and a folded card renders as its folded
    form.
  - Update `verbose_lines_do_not_repeat_an_expanded_card_or_a_follow_up`: drop the expand step and
    keep the follow-up assertion.
  - Delete the `/expand` tests (`expand_prints_the_whole_call…`,
    `expand_prefers_the_settled_follow_up…`, `bare_expand_still_means…`,
    `expand_thinking_prints…`). Keep the ordinal-outlives-`/clear` assertion as a `settle` test.
- **Live tail (`transcript.rs` / `app.rs`).**
  - `live_lines_with` puts a tail after a pending card only.
  - On a device, after `apply_status` with `Status.agents` set, `App::live_tail` resolves an agent
    by name (`remote/client_ui.rs`).
  - `App::live_tail` resolves an agent by id and by name, ignores `job-` ids and settled calls,
    and returns at most `REASONING_ROWS` rows from the end of a long transcript.
  - The tail never reaches `commit` or `commit_within` output, which pins that it stays out of
    scrollback.
  - The `screen.rs` budget test: a pending `job_output` with a tail on a short screen keeps every
    line exactly once (extends `shrinking_and_committing_in_one_render…`).
- **Summary.** `job_output {"id":"x"}` summarizes to `job_output x`, and `board_update` keeps its
  JSON summary.
- **Transcript view (`transcript_view.rs`).**
  - `focus_latest` scrolls the last card into view.
  - The card keys and `[`/`]` move focus and clamp at the ends.
  - Enter folds and unfolds and keeps the card's first row in place.
  - Focusing up stops following, and focusing the last card resumes it.
  - PgDn at the bottom closes a `page_back` view but not a `new` one.
  - Alt+PgUp moves focus and does not page.
  - The focused header row is `REVERSED`.
- **App (`app.rs`).**
  - Alt+PgUp on the main screen opens a focused view; with no card it opens nothing and shows
    `no tool call or reasoning yet` until the next input or the start or end of a turn, whether
    or not a turn runs (in linear mode as a transcript notice).
  - PgUp opens a view one page up.
  - Both are ignored under an approval or question, as Ctrl-O is.
  - Rebinding `card_previous` moves the behavior.
  - In linear mode Alt+PgUp sets `card_print` and opens no view.
- **Linear (`linear.rs`).**
  - `a_call_with_long_output_prints_its_last_lines…` expects ` · cut` on the call line and no
    `expand:` line.
  - `reasoning_prints_once_settled_folded…` expects `… N more lines`.
  - The Ctrl-O print test (~680) drops its `expand` call.
  - A new test checks that `card_print` prints the latest card in the `expanded_card` form.
- **Status line (`statusbar.rs`).** The `expand` segment is present for a cut latest card, empty
  for a card that fits, when `card_previous` is unbound, and at `columns == 0`. The `populated()`
  fixture gets a cut latest card and nonzero `columns`, so the every-segment-non-empty test holds.
  The default-template tests are updated. The default program rendered at 100 columns with the
  idle hint keeps the `expand` segment visible.
- **Commands (`commands.rs`, `ui/tests.rs`).** `/expand` parses as unknown. Delete the
  `expand_target` test and remove `/expand` from the immediate-set and menu tests, and from the
  `!parsed("/expand").device_allowed()` list in `device_tests`. Delete the three `ui/tests.rs`
  expand tests, but keep the `/copy` half of `expand_and_copy_act_on_the_transcript_on_screen`, and
  keep the second half of `expand_thinking_acts_on_the_reasoning_and_view_transcripts_honor_show_reasoning`
  (agent views inherit `show_reasoning = false`) as its own test,
  `view_transcripts_honor_show_reasoning`.
- **Keys line (`reports.rs`).** Update `the_keys_line_renders_the_effective_bindings` for the new
  `cards` part.
- **Remote (`remote/event.rs`).** Mirror round-trips still pass. In `fontaine-android`, delete the
  `"Expanded"` case of `the_entry_kinds_the_host_added_decode_to_their_own_rows` (`model.rs`).
- **SDK keybindings.** The new actions parse by name, `ALL` has 16 entries, and the defaults
  resolve.

## Manual Verification

Terminals differ on whether Alt+PgUp reaches the app, and that cannot be unit-tested. Check it in
the terminals the docs name, inside tmux and outside it:

1. `cargo run -p fontaine`, then ask for `run cargo test -p fontaine-tui`. Expected: the cut
   output card has no `expand:` row, and the status line shows `alt+pageup expand`.
2. Press Alt+PgUp. Expected: the transcript view opens with the shell card focused (reversed
   header) and shown whole. Alt+PgDn, `[` and `]` move between cards, and Enter folds the focused
   card.
3. Esc, then PgUp. Expected: the view opens one page up. PgDn back to the bottom, then PgDn once
   more, closes it.
4. Ask for a subagent, then `job_output` on it. Expected: the pending card shows up to five dim
   rows behind `┊` that update as the agent works; the settled card folds with no tail.
5. Repeat 1–3 inside tmux, per `tasks/design/testing.md` "Reproducing terminal layout bugs".
   Expected: the live-area height and scrollback stay correct while the tail grows and shrinks.

## Open Questions

None.
