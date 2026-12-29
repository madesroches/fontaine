# TUI Welcome Screen Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1064

## Overview

A fresh session — and a just-`/clear`ed one — opens on an empty live area over the message box.
The only guidance is the status bar's key hint, which is maintenance information rather than a
welcome. This plan adds a compact, brand-first welcome block as the live area's empty state: the
logo's nib redrawn in text, the name and compiled version, the README's tagline, and five hints
(`/`, `@`, `!`, `/help`, `/resume`) that the status bar does not already teach. It is drawn above
the message box whenever the main conversation's transcript holds nothing but notices, is never
committed to scrollback or carried into exports or resumed sessions, degrades by width and
height, and becomes two plain printed lines in screen-reader mode. The attach surface draws its
own live area through the same `view::draw` (and `Linear`), so an attached device shows the
welcome too; suppressing it on a device would be a separate decision using
`App::attached_device`.

## Current State

- `rust/fontaine-tui/src/view.rs::draw_transcript` (`:700`) renders the live rows of
  `app.shown()` bottom-aligned above the input box: `lines = live_lines_with(...)`, keep the last
  `area.height` rows, and shift the paragraph down by `spare` when nothing has been committed yet.
  `view::height` (`:128`) returns `live + chrome`, capped at the terminal height, and
  `screen.rs::draw_frame` (`:521`) uses it to size the inline viewport. `screen.rs::draw_frame`
  also sizes the commit budget from `held + chrome - terminal_height` (`:510-519`), where `held` is
  the uncommitted live row count.
- `rust/fontaine-tui/src/transcript.rs` holds the shown conversation as `entries: Vec<Entry>`
  (`:124`). `/clear` (`ui/commands/context.rs:21-57`) empties it and pushes one `Entry::Notice`;
  `/rewind` (`ui/commands/rewind.rs:54-66`) empties it and pushes notices too. Startup warnings are
  `Entry::Notice` with `Severity::Warning`. No helper tells whether the transcript holds anything
  besides notices.
- `rust/fontaine-tui/src/theme.rs` defines `Theme` (colour tokens only: `accent`, `heading`, …)
  and `Glyphs` (the `FONTAINE_ASCII_GLYPHS`-selected mark set, `== Glyphs::ASCII` when set).
  `App` carries `theme`, `viewing: Option<String>` and `transcript.glyphs`.
- `rust/fontaine-tui/src/spinner.rs` is the precedent for a pure `App`-derived module drawn by
  `view`: it computes `Vec<Line<'static>>` from `app` with no I/O and no clock.
- `rust/fontaine-tui/src/linear.rs` is the screen-reader renderer: settled entries print as
  labelled lines, `view::overlay` prints dialogs, and `> ` is echoed as the prompt. Its
  `Linear::render` tracks what has been printed with per-surface flags (`mode`, `was_running`,
  `todos_printed`, `viewed`).
- `rust/fontaine-tui/src/commands.rs::BUILTINS` is the sorted table of built-in slash commands;
  `/resume` (`:708`) and `/help` (`:546`) are in it.
- `docs/tui.md` describes the live area and status bar (`:7-23`, `:125-140`);
  `docs/terminal.md` documents ASCII glyphs (`:205`) and screen-reader mode (`:212`).

## Design

### 1. The welcome module

New `rust/fontaine-tui/src/welcome.rs` (declared `mod welcome;` in `lib.rs`), a pure function of
`App` like `spinner.rs` — no entry, no transcript change, no remote-protocol change:

```rust
/// Whether the welcome block belongs on the main conversation's frame.
pub(crate) fn visible(app: &App) -> bool;
/// The welcome rows, at most `height` of them, fitted to `width`.
pub(crate) fn lines(app: &App, width: usize, height: usize) -> Vec<Line<'static>>;
/// The screen-reader text: two lines, no art, no box drawing.
pub(crate) fn plain() -> [String; 2];
```

`visible(app)` is `app.viewing.is_none() && app.shown().is_pristine()` (main conversation only; a
viewed subagent's transcript never gets it).

`transcript.rs` gains:

```rust
/// No entry except notices: nothing has happened in this conversation yet.
pub(crate) fn is_pristine(&self) -> bool {
    self.entries.iter().all(|e| matches!(e, Entry::Notice { .. }))
}
```

Empty and notices-only are pristine; the first `User`, `Assistant`, `Tool`, `Reasoning`,
`Attachment`, `Error` or `Shell` entry ends it. It is a read of `entries` only — nothing is
committed or marked.

### 2. The nib

An 11-row, 17-column block, each row already carrying the 2-space left margin, the rows used for
text right-padded to 17 so the text column starts at column 19:

Unicode (`!app.transcript.glyphs == Glyphs::ASCII`):

```text
  ╭─────────────╮
  │     >_      │
  │      ●      │
  │      │      │
   ╲     │     ╱
    ╲    │    ╱
     ╲   │   ╱
      ╲  │  ╱
       ╲ │ ╱
        ╲│╱
         ∨
```

ASCII (`app.transcript.glyphs == Glyphs::ASCII`):

```text
  +-------------+
  |     >_      |
  |      o      |
  |      |      |
   \     |     /
    \    |    /
     \   |   /
      \  |  /
       \ | /
        \|/
         v
```

Both are `const [&str; 11]` tables in `welcome.rs`; `─`, `│` and `●` are glyphs the TUI
already uses, while the rounded corners, the diagonals and the `∨` tip are new. The block is 17
columns wide including its indent and 11 rows tall.

### 3. Tiers

Tiers are computed from the width and the rows the welcome is given — the transcript area's
`Rect`, less the live rows above it (the input box, status line and any queued/spinner rows are
already taken out).

| transcript area | rows | what is drawn |
|---|---|---|
| `width >= 64 && height >= 13` | 11 | nib + name/version (row 2) + tagline (row 3) + hints on rows 5-7 in two columns, or rows 5-9 in one column |
| `width 45..=63`, or `height 11..=12` | 11 | nib + name/version (row 2) + single-column hints on rows 4-8; tagline dropped |
| `width < 45`, or `height < 11` | 4 | no art: `  fontaine  v0.3.0`, tagline, a blank row, one hint line |

A row's plain text is clipped with `text::clip` to `width` before it is split into the accent key
span and the dim description span, and if the tier's rows exceed `height` the
bottom `height` rows are kept (so a 1-2 row area still shows the compact hint line rather than
nothing).

The two-column hint layout needs `19 + key_column(9) + 17 + gap(6) + key_column(9) + 16 = 76`
columns; the issue's `width >= 64` threshold is narrower than that, so the full tier uses two
columns only when the widest two-column row fits (`width >= 19 + widest_row`) and otherwise lays
the same five hints out in the single-column block on rows 5-9, keeping the tagline.

- **Full, two columns** (80x24 frame above the input): hints on rows 5, 6, 7 — column one `/`,
  `@`, `!`; column two `/help`, `/resume`.
- **Full or narrow, one column**: the five hints on consecutive rows in the same order as the
  two-column layout's rows: `/`, `@`, `!`, `/help`, `/resume`.
- **Compact hint line**: `/ commands · @ files · ! shell · /help everything · /resume sessions`
  (keys in `accent`, the rest dim, clauses that name a missing builtin dropped).

### 4. Text and hints

- **Name**: `fontaine` — `Modifier::BOLD`, default foreground.
- **Version**: `v` + `env!("CARGO_PKG_VERSION")` (the workspace version, `0.3.0` today), on the
  same row after two spaces — `Modifier::DIM`.
- **Tagline**: `A coding agent you can walk away from.` (the README line) — `Modifier::DIM`.
- **Hints**, with these descriptions (the status bar already covers mode,
  directory/branch, model, context, cost and its own idle hint), listed in the single-column
  order the two-column layout's rows also follow:

  | key | description |
  |---|---|
  | `/` | `commands & skills` |
  | `@` | `files & resources` |
  | `!` | `shell` |
  | `/help` | `everything` |
  | `/resume` | `earlier sessions` |

  Key (`/`, `@`, `!`, `/help`, `/resume`) in `theme.accent`; description in `Modifier::DIM`. A row
  is key left-padded to the key column (longest shown key + 2, 9 today) then description. A hint
  that names a command (`/resume`, `/help`) is dropped when that name is not in
  `commands::BUILTINS`; `/`, `@` and `!` (input prefixes, not commands) always show. Keep the
  table as a small module const and filter through a helper that takes the predicate, so the
  drop-out is unit-testable without editing `BUILTINS`.
- **Nib**: every art glyph in `theme.accent`. Legibility on a real terminal is Manual
  Verification step 2.
- No second border, no cwd/branch, model, mode or guardian, no rotating copy.

Every colour is a `Theme` token and emphasis is `BOLD`/`DIM`, so all six presets and `NO_COLOR`
keep working with no RGB constants in `welcome.rs`.

### 5. Drawing it in the live area

`view::draw_transcript` (`:700`):

```rust
let live = app.shown().live_lines_with(columns, &app.theme, &|e| app.live_tail(e, columns));
let mut lines = live;
if welcome::visible(app) {
    let room = usize::from(area.height).saturating_sub(lines.len());
    lines.extend(welcome::lines(app, columns, room));
}
```

- The welcome goes **after** the live rows, so a `/clear` notice, a `/rewind` notice or startup
  warnings sit above the welcome, closest to the input box being the welcome (the issue's
  `/clear` frame).
- Notices are never displaced: the welcome only gets the room the live rows leave.
- The existing bottom-align logic is unchanged: with nothing committed, `spare` shifts the whole
  block down onto the input box.
- The rows are not entries: they are recomputed per frame and vanish the moment the transcript
  stops being pristine.
- `view::height` (`:128`) includes the welcome rows so the viewport reserves space for them (a
  `/rewind` that empties a scrolled conversation must still have height for the welcome):

  ```rust
  let chrome_rows = chrome(app, width, max_height);
  let live = ... // existing live row count
  let extra = if welcome::visible(app) {
      let available = usize::from(max_height).saturating_sub(chrome_rows);
      welcome::lines(app, usize::from(width).max(1), available.saturating_sub(live)).len()
  } else { 0 };
  (live + chrome_rows + extra).min(usize::from(max_height) as usize)
  ```

  `screen.rs::draw_frame`'s `held`/`over` commit budget (`:510-519`) stays as it is: the welcome
  is chrome-like and must never push transcript rows into scrollback. Because `view::height`
  caps at the terminal height, the viewport still fills the screen and the welcome degrades by
  tier instead of scrolling anything.

### 6. Screen-reader mode (`linear.rs`)

`Linear` gains `welcome_printed: bool` (starts `false`). In `Linear::render`:

- If `app.viewing.is_none() && app.shown().is_pristine() && !self.welcome_printed`, append
  `welcome::plain()` to `lines`, after the settled entries printed this frame (so a `/clear`
  notice reads first) and before overlays, and set the flag.
- If `!app.transcript.is_pristine()`, clear the flag so the next fresh conversation (after
  `/clear` or a `/rewind` that empties the conversation) prints it again.

`welcome::plain()` returns the two plain lines:

```text
Fontaine 0.3.0. A coding agent you can walk away from. Type a task, or / for commands,
@ for files, ! for shell, /help for everything.
```

That text is an example: the first line formats the version from `env!("CARGO_PKG_VERSION")`.
No box drawing, no art, no colour. `/resume` is left out of the screen-reader line, as the issue
specifies.

### 7. What does not change

- No `Entry` variant, so `/export`, resumed transcripts, `transcript_print` and the remote
  mirror never see it. The attach surface is separate: `remote/client_ui.rs::run_attached`
  renders the device's live area through the same `view::draw`, and its linear branch shares
  `Linear`, so an attached device draws the welcome too; suppressing it on a device would be a
  separate decision using `App::attached_device`.
- `/clear`'s notice text (`ui/commands/context.rs:44`) is untouched.
- `transcript.rs`'s commit paths, `screen.rs`'s commit budget and the spinner/status bar are
  untouched.

## Implementation Steps

1. **`welcome.rs` + module wiring** — new `rust/fontaine-tui/src/welcome.rs` with the two art
   tables, the hint table and filter, the tier logic, `visible`, `lines`, `plain`, and inline
   `#[cfg(test)] mod tests`; add `mod welcome;` in `lib.rs`.
2. **`transcript.rs`** — add `pub(crate) fn is_pristine(&self) -> bool`.
3. **`view.rs`** — `draw_transcript` appends the welcome after the live rows with the room left;
   `height` counts the welcome rows against the space left after chrome and live rows.
4. **`linear.rs`** — the `welcome_printed` flag, its print and its reset.
5. **Tests** (below), including updating the existing tests the new frame breaks: the linear
   first-render test (`linear::the_first_render_shows_a_bare_prompt`); the `view.rs` tests that
   assert `height == chrome` on a pristine app, which now counts the welcome rows
   (`view.rs::the_spinner_row_sits_above_the_box_and_counts_in_the_chrome`,
   `the_budget_stays_exact_with_the_spinner_and_an_expanded_todo_list`,
   `a_long_list_is_windowed_to_eight_rows_around_the_selection`); the screen tests that render a
   pristine app
   (`screen/tests.rs::startup_takes_the_whole_screen_and_keeps_earlier_output_in_history`,
   `first_entries_sit_directly_above_the_input`,
   `held_warnings_stay_anchored_while_a_reply_streams_across_the_boundary`);
   `tests/tui.rs::startup_warnings_open_the_conversation_as_warning_entries`; and any `tests/*.rs`
   integration assertion that matches the first frame or the linear output verbatim.
6. **Docs** — `docs/tui.md` and `docs/terminal.md`, as listed under Documentation.

## Files to Modify

- `rust/fontaine-tui/src/welcome.rs` (new)
- `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/src/transcript.rs`
- `rust/fontaine-tui/src/view.rs`
- `rust/fontaine-tui/src/view.rs` tests (in-file)
- `rust/fontaine-tui/src/linear.rs`
- `rust/fontaine-tui/src/screen/tests.rs`
- `rust/fontaine-tui/src/linear.rs` tests (in-file)
- `rust/fontaine-tui/tests/*.rs` (only the assertions the first frame breaks)
- `docs/tui.md`
- `docs/terminal.md`
- `CHANGELOG.md` (done by the `pr` step)

## Trade-offs

- **A rendered function of `App` vs. a transcript entry**: no `Entry` variant means the welcome
  cannot leak into scrollback, `/export`, resumed sessions or the remote mirror, and it needs no
  clearing logic — but it also means every render computes it (cheap: ≤ 11 short lines) and
  visibility has to be derived from the transcript (`is_pristine`).
- **Name in `welcome.rs` vs. a `Transcript` glyph set**: the nib's ASCII variant follows the same
  `FONTAINE_ASCII_GLYPHS` flag through `app.transcript.glyphs`, but the 11-row art does not belong
  in `Glyphs` (which is single marks and a spinner); comparing against `Glyphs::ASCII` keeps
  `Glyphs` small.
- **Welcome below the notices, not above**: the issue's sketch says "prepend", but its `/clear`
  frame and its "they print above the welcome" rule put notices first; the block sits closest to
  the input.
- **Welcome rows counted in `view::height`**: without it, a `/rewind` on a scrolled conversation
  would leave a zero-row transcript area and silently drop the welcome the issue says returns.
- **No contextual line** (`no CLAUDE.md yet`, earlier-session count, `not a git repository`): the
  issue lists it as optional; it needs state `App` does not carry (file existence, a session
  listing read at startup) and would make the welcome grow with conditions. Kept out; the
  codebase confirms `App` carries neither fact — `init_target` runs only on demand from `/init`,
  and there is no session listing.
- **No HTML mockups**: the issue already fixes the exact text frame at each tier; a browser
  mockup of an ASCII block adds nothing to the decision.

## Decisions

- 2026-01-01: Two-column hints draw only when the whole two-column block fits beside the nib;
  between 64 and 75 columns the full tier stacks the hints in one column and keeps the tagline.
- 2026-12-29: The nib uses `theme.accent` because `theme.heading` is value-identical to the
  warning colour in every preset.

## Documentation

`docs/tui.md`:

- The intro describing the live area (`:7-23`): revise the two clauses that put a short transcript
  on the rows directly above the input box and leave rows "empty between the transcript's last row
  and the input box" (`:15-16`, `:19`) so the welcome block sits directly above the input box with
  anything else above it; and add a sentence that a fresh or cleared conversation shows the
  welcome block above the message box until the first message, tool call or error.
- A short `## The welcome screen` section (after the intro or before `## Status bar`): what it
  shows (nib, name, version, tagline, the five hints), when it shows (main conversation, nothing
  but notices; after `/clear` below its notice; warnings above it; gone on the first entry;
  never committed to scrollback, `/export` or a resumed session), the size tiers (full, narrow,
  compact), the ASCII variant under `FONTAINE_ASCII_GLYPHS`, and that screen-reader mode prints
  two plain lines once per fresh conversation.

`docs/terminal.md`:

- `## ASCII glyphs` (`:205`): the nib's ASCII form (`+`, `|`, `o`, `v`) follows the same flag.
- `## Screen-reader mode` (`:212`): the table gains a row for the welcome lines, printed once per
  fresh conversation (reset when the transcript gains an entry, so `/clear` prints it again).

## Testing Strategy

All of this is pure formatting and state logic; every check is a unit test in `fontaine-tui`
(`welcome.rs`, `transcript.rs`, `view.rs` / `screen/tests.rs`, `linear.rs`). No live API, no new
integration tier.

`rust/fontaine-tui/src/welcome.rs` tests:

- Tiers: `lines(&app, 80, 20)` has 11 rows, begins with the Unicode nib's top row, contains
  `fontaine` + `v{version}`, the tagline and both hint columns on rows 5-7; `lines(&app, 56, 14)`
  has the nib and name/version, no tagline, and the five hints one per row; `lines(&app, 80, 8)`
  and `lines(&app, 40, 20)` are the 4-row compact block with the single hint line.
- Full tier at 64..75 wide stacks the hints in one column and still shows the tagline; at 76+ the
  two-column row with `/resume  earlier sessions` is whole.
- Clipping: a narrow compact line never exceeds the requested width; a 2-row height keeps only
  the bottom rows.
- `app.transcript.glyphs = Glyphs::ASCII` swaps the nib for the ASCII rows (`+`, `|`, `o`, `v`,
  no `╭`, `●` or `∨`).
- Styles: the nib's spans use `theme.accent`; the name is `BOLD`; version, tagline and hint
  descriptions are `DIM`; hint keys use `theme.accent`.
- Version is `env!("CARGO_PKG_VERSION")`.
- The hint filter drops `/resume` and `/help` when the predicate says they are missing, and the
  compact line and both column layouts omit them accordingly.
- `plain()` is exactly the two screen-reader lines, the first carrying
  `env!("CARGO_PKG_VERSION")`.

`rust/fontaine-tui/src/transcript.rs` tests:

- Empty and notices-only (info and warning) transcripts are pristine; each of `user`,
  `assistant`, `tool`, `reasoning`, `attachment`, `error`, `shell` makes it non-pristine; `clear`
  returns it to pristine.

`rust/fontaine-tui/src/screen/tests.rs`:

- A fresh app at 80x26 draws the full welcome in the live area with the nib and `fontaine  v0.3.0`
  directly above the input box, and the scrollback stays empty across renders.
- A `/clear`-shaped state (`clear()` + the clear notice) draws the notice row above the welcome
  row.
- A pristine transcript with a warning draws the warning above the welcome.
- After a `user` entry the welcome is gone; switching to a viewed agent hides it even when the
  main transcript is pristine; `/rewind`-like `clear()` + notice on a scrolled conversation brings
  it back inside the live area rather than in scrollback.
- `view::height` for a fresh app equals chrome + welcome rows (and stays capped at the terminal
  height); `transcript.commit()` on a pristine transcript returns no welcome rows.

`rust/fontaine-tui/src/linear.rs` tests:

- The first render prints the two plain lines once, followed by `> `; the next render is empty.
- A user entry then `clear()` + a notice prints the notice line, then the welcome lines again.
- Viewing an agent does not print the welcome, and returning to a pristine main conversation does
  not reprint it if it was already printed (flag kept while viewed).

Existing tests to update: `linear::the_first_render_shows_a_bare_prompt`;
`screen/tests.rs::startup_takes_the_whole_screen_and_keeps_earlier_output_in_history`,
`first_entries_sit_directly_above_the_input` and
`held_warnings_stay_anchored_while_a_reply_streams_across_the_boundary` (all render a pristine
app, which now has the welcome above the input);
`tests/tui.rs::startup_warnings_open_the_conversation_as_warning_entries` (a warnings-only
transcript now carries the welcome below the warnings); the `view.rs` tests asserting
`height == chrome` on a pristine app — `the_spinner_row_sits_above_the_box_and_counts_in_the_chrome`,
`the_budget_stays_exact_with_the_spinner_and_an_expanded_todo_list` and
`a_long_list_is_windowed_to_eight_rows_around_the_selection` — whose height now counts the welcome
rows; any `tests/*.rs` assertion that matches the first frame or the linear output verbatim.

## Manual Verification

1. `cargo run -p fontaine` in an 80x24 terminal: the nib, `fontaine  v0.3.0`, the tagline and two
   hint columns sit directly above the message box; send a message and watch the block disappear;
   `/clear` then shows the clear notice above the welcome again. (A visual look at the framed
   layout; the rows themselves are covered by the `TestBackend` tests.)
2. Resize to 56x24 (narrow: nib, no tagline, one hint column), 80x12 (compact: three text rows),
   and 34x24 (compact); restart with `FONTAINE_ASCII_GLYPHS=1` and confirm the ASCII nib; restart
   with `NO_COLOR=1` and confirm only bold/dim emphasis remains. (Eyeballing terminal width/colour
   rendering; the tier selection and glyph set are unit-tested, the legibility on a real terminal
   is not.)
3. `cargo run -p fontaine -- --ax-screen-reader`: the two plain welcome lines print once at
   startup and again after `/clear`, never in the art form. (Confirms the linear surface in a
   real terminal; the flag logic is unit-tested.)

## Open Questions

- **`/help` description** *(needs user decision)*: should the `/help` hint read `everything` or
  `all commands & keys`? The code fixes what `/help` prints (`list the commands and skills`), but
  neither candidate string is canonical: `everything` is vaguer than the documented behaviour and
  `all commands & keys` drops skills, so the code cannot settle the copy.
