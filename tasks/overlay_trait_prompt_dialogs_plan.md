# Overlay Trait: Guardian, Usage and Composition Prompts Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/934

## Overview

#934 asks for one overlay trait with a serialisable view model, and for the widgets to move onto
it one at a time. #985 shipped the trait (`OverlayWidget`), the view model (`OverlayView`), the
exhaustive device projection and the three pickers; #1029 moved the panels `/denied` and `/agents`;
#1041 moved the seven `ConfirmPrompt` confirmations. This plan moves the next group: the three
remaining one-off prompt dialogs that render as a heading over wrapped text with a key footer —
the guardian-unavailable prompt (`UnavailablePrompt`), the spent-usage-window prompt
(`UsagePausePrompt`) and the auto-mode-setup composition offer (`CompositionPrompt`). They are
three of the `PromptKind`s a device still receives as `Dialog::HostOnly`, and the three that need
no new rendering machinery beyond generalising `PromptView`.

There is no user-visible change: the terminal draws exactly today's lines. Devices still receive
`Dialog::HostOnly` for these kinds, because sending a view model to a device is #904's work. The
other widgets (config, accounts, roles, plugins, transcript, `Question`, `Elicitation`, `Approval`,
`Ticket`, `Bug`) stay off the trait, so #934 stays open after this PR and the PR says "Part of
#934".

## Current State

- `overlay_view.rs`:
  - `OverlayWidget { type Key; handle_key; view_model }`.
  - `OverlayView::{List, Confirm, Panel, Prompt}`. `Prompt(PromptView)` carries `heading`,
    `blocks: Vec<PromptBlock { text, bold }>`, `shown_rows: Option<usize>` and `keys: String`.
  - `render(view, width, max_rows, theme, plain) -> (body, footer)`; `OverlayView::field()` returns
    `None` and `footer_rows()` returns `1` for `Prompt`; test helpers `drawn` and `dump`.
- `confirm_prompt.rs`: the only `Prompt` producer. `ConfirmPrompt` implements `OverlayWidget`;
  `view_model()` maps `heading`, `blocks` (`Block::Text | Block::Bold`), `max_rows` and the `footer`
  string into `PromptView`.
- `view.rs` `layer_overlay`, `Layer::Dialog(kind)` arm (:485): when `app.overlay_view(layer)` is
  `Some`, the view is rendered with `overlay_view::render` and the overlay takes `kind.title()` and
  the dialog's id. The leftover per-dialog match draws the rest:
  - `Dialog::Unavailable(p) => (p.body(width, theme), p.footer())` (:495)
  - `Dialog::UsagePause(p)` (:496): `p.body(width, theme, status)` with `status` read from
    `app.session.usage_pause_text`, then `p.footer()`
  - `Dialog::SetupComposition(p) => (p.body(width, theme), p.footer())` (:510)
  - `Dialog::Ticket(p)` and `Dialog::Bug(p)` also draw from their own methods.
- `App::overlay_view(layer)` (app.rs:1314): the `Layer::Dialog(kind)` arm returns `Some` for the
  seven `ConfirmPrompt` variants and `None` for `Ticket`, `Unavailable`, `UsagePause`, `Bug` and
  `SetupComposition`; the outer match ends `_ => None`.
- `denials.rs` `UnavailablePrompt` (:136): `info: GuardianUnavailable { model, reason, tool }`,
  `candidates: Vec<ModelRef>`, `picking`, `selected: ListCursor`, `reply`, `opened`, `id`.
  - `body(width, theme)` (:215): bold heading in `theme.error`
    `"The guardian {model} cannot be used"`, the reason wrapped raw, raw
    ``"It was needed for a `{tool}` call."``, and while picking a bold `"Pick another guardian
    model"` followed by `"{>| } {n}. {candidate}"` per candidate (bold+reversed when selected).
  - `footer()` (:246): one dim line `"up/down or a number, Enter picks · Esc goes back"` while
    picking; otherwise raw lines `"[r] retry the pinned guardian"`, `"[p] pick another validated
    guardian"` (only with candidates), `"[m] switch this session to manual"`,
    `"[n] deny the call"`.
- `usage_prompt.rs` `UsagePausePrompt` (:31): `info: PauseInfo`, `candidates: Vec<ModelRef>`,
  `picking`, `selected: ListCursor`, `reply`, `opened`, `id`.
  - `body(width, theme, status)` (:117): bold heading in `theme.error`
    `"The {account} usage window is spent"`, raw `"It serves the {role} model."`, the `status` line
    wrapped raw, raw `"Nothing runs while it is paused; pending calls wait and are checked again
    afterwards."`, and while picking a bold `"Switch to another model"` followed by the same
    numbered candidates as above.
  - `footer()` (:152): the same picking line as `UnavailablePrompt`; otherwise raw
    `"[r] resume now"`, `"[s] switch to another account"` (only with candidates),
    `"[c] cancel the run"`.
  - `status` is not the prompt's: `App::session.usage_pause_text` (`app.rs:574`) is filled by
    `ui/mod.rs` `session_snapshot` (:231) and reassigned in `ui::refresh_session` (:241) every tick.
- `setup_prompt.rs` `CompositionPrompt` (:43): `candidates`, `stage: Posture | Account | Confirm`,
  `posture`, `account`, `opened`, `id`.
  - `body(width, theme)` (:123): the stage's title in bold `theme.heading`
    (`"Set up the guardian's allow screen?"`, `"Which model runs the screen?"`,
    `"Write this composition?"`), then the stage's text entries, each wrapped raw.
  - `footer()` (:157): one dim line, `"1 or 2 chooses · Esc skips"`, `"the number chooses · Esc
    skips"` or `"y writes it · n skips"`.
- Direct callers of the three widgets' `body`/`footer`: `view.rs` and each module's own tests.

## Design

### 1. `PromptView` generalises (`overlay_view.rs`)

```rust
pub(crate) struct PromptView {
    pub heading: String,
    /// The heading's colour: the heading colour, or the error colour for a prompt reporting
    /// something broken (the guardian cannot be used, the usage window is spent).
    pub tone: PromptTone,
    /// Unwrapped: wrapping depends on the renderer's width.
    pub blocks: Vec<PromptBlock>,
    /// Wrapped rows of `blocks` shown before the rest is counted into a pointer line.
    pub shown_rows: Option<usize>,
    /// Numbered choices drawn under the blocks while the prompt offers some.
    pub options: Vec<String>,
    /// Index into `options` of the highlighted one.
    pub selected: Option<usize>,
    /// Key help and notices, one line each: a prompt's non-picking footer is several raw lines.
    pub keys: Vec<PromptKeyLine>,
}

#[serde(rename_all = "snake_case")]
pub(crate) enum PromptTone { Heading, Error }

pub(crate) struct PromptKeyLine { pub text: String, pub dim: bool }
```

All three new or changed types keep `Clone, Debug, PartialEq, Serialize, Deserialize`, like the
rest of the view model. `PromptView` has no wire consumers yet, so `keys` changes type outright
with no serde compatibility shim.

`render_prompt` draws, in order:

1. the heading bold in `theme.heading` (`PromptTone::Heading`) or `theme.error` (`PromptTone::Error`);
2. each `blocks` entry's `input::wrap` pieces, bold when the block is bold — unchanged, including
   `shown_rows` and the dim `"… {hidden} more lines; the whole list is in the transcript above"`
   pointer line;
3. each option as `"{>| } {n}. {option}"`, `n` from 1, bold+reversed for `selected == Some(i)` and
   the default style otherwise. Options are not wrapped, matching today's drawing;
4. each `keys` line: dim when `dim`, raw otherwise.

`OverlayView::footer_rows()` returns `keys.len()` for `Prompt` (today's `1` is the one-key case).
`OverlayView::field()` keeps returning `None` for `Prompt`.

### 2. `ConfirmPrompt` follows the new shape

`ConfirmPrompt::view_model()` builds `PromptView { heading, tone: PromptTone::Heading, blocks,
shown_rows: max_rows, options: Vec::new(), selected: None, keys: vec![PromptKeyLine { text:
footer.to_string(), dim: true }] }`. Its drawing is unchanged.

### 3. The three widgets

Each implements `OverlayWidget`, with `type Key` equal to what its inherent `handle_key` returns:
`Option<UnavailableAnswer>`, `Option<UsagePauseAnswer>`, `Option<Option<Offer>>`. The inherent
`handle_key` moves into the impl and keeps delegating to `handle_key_at(key, Instant::now())`;
`handle_key_at` stays inherent because the app passes its pinned clock. `view_model()` builds the
`PromptView`; the inherent `body` and `footer` are deleted.

- **`UnavailablePrompt`** (`denials.rs`): tone `Error`; heading
  `"The guardian {model} cannot be used"`; blocks: the reason (raw), ``"It was needed for a
  `{tool}` call."`` (raw), and while picking `"Pick another guardian model"` (bold); `options` and
  `selected` are the candidates and `self.selected.get()` while picking, empty and `None`
  otherwise; `keys` is the picking line (dim) or the `[r]/[p]/[m]/[n]` lines (raw).
- **`UsagePausePrompt`** (`usage_prompt.rs`): the live countdown line joins the prompt, because the
  view model must be buildable from the widget alone. Add a private `status: String` field and
  `pub fn set_status(&mut self, status: &str)`. `view_model()` is `UnavailablePrompt`'s shape with
  tone `Error`, heading `"The {account} usage window is spent"`, blocks `"It serves the {role}
  model."`, the status line, `"Nothing runs while it is paused; pending calls wait and are checked
  again afterwards."` (raw) and `"Switch to another model"` (bold) while picking; `keys` is the
  picking line (dim) or the `[r]/[s]/[c]` lines (raw).
- **`CompositionPrompt`** (`setup_prompt.rs`): tone `Heading`; heading and blocks are the stage's
  title and its text entries, one block per entry, all raw; no options; `keys` is the stage's one
  dim line.

### 4. Keeping the usage line current

`App::sync_usage_pause(&mut self)` copies `self.session.usage_pause_text` into the open
`Dialog::UsagePause` prompt through `set_status` (no dialog or no text is a no-op; the prompt is
opened with an empty status). `ui::refresh_session` calls it right after reassigning
`self.app.session`, which is the one place the snapshot is refreshed each tick.

### 5. App and view

- `App::overlay_view(layer)`: the `Layer::Dialog(kind)` arm returns `Some(p.view_model())` for
  `Unavailable`, `UsagePause` and `SetupComposition` too, and names `Ticket` and `Bug` as the only
  dialogs with no view model, in the same explicit match.
- `view.rs` `Layer::Dialog(kind)` arm: the shared `app.overlay_view(layer)` path already renders
  any dialog that has a view, so the leftover per-dialog match's `Unavailable`, `UsagePause` (and
  its `app.session.usage_pause_text` read) and `SetupComposition` arms become `unreachable!` arms,
  like the confirmations. `Ticket` and `Bug` keep their own drawing.
- `app.rs` key routing is unchanged.

## Implementation Steps

1. **Fidelity guard first.** Add `overlay_view::dump` tests to each of `denials.rs`,
   `usage_prompt.rs` and `setup_prompt.rs` written against the current `body()`/`footer()`, so the
   lines and styles the renderer must reproduce are pinned before anything moves:
   - `UnavailablePrompt`: not picking at width 80; picking with two candidates and the second
     selected.
   - `UsagePausePrompt`: not picking with a status line long enough to wrap at the test width; the
     same prompt picking with a selected candidate; a pause with no candidates (no `[s]` line).
   - `CompositionPrompt`: each of the three stages, the account stage with two candidates.
2. `overlay_view.rs`: add `PromptTone` and `PromptKeyLine`, the new `PromptView` fields, the
   option and key drawing in `render_prompt`, `footer_rows() == keys.len()`. Unit tests: an `Error`
   tone heading, options with and without a selection, a multi-line raw keys footer, a serde round
   trip of a `Prompt` with options and two key lines that checks `"view":"prompt"`.
3. `confirm_prompt.rs`: `view_model()` builds the new shape. Its existing tests must pass
   unchanged.
4. `usage_prompt.rs`: `status` field, `set_status`, `impl OverlayWidget`, `view_model()`; delete
   `body`/`footer`. Move its tests onto `render(&p.view_model(), …)` with the expected output
   unchanged.
5. `denials.rs` and `setup_prompt.rs`: `impl OverlayWidget`, `view_model()`; delete `body`/`footer`;
   move their tests onto the renderer the same way. In `denials.rs` this is `UnavailablePrompt`
   only — `DeniedList` is already on the trait.
6. `app.rs`: add the three `overlay_view` arms, narrow the no-view list to `Ticket` and `Bug`, add
   `sync_usage_pause`. `ui/mod.rs`: call it from `refresh_session`.
7. `view.rs`: turn the three leftover dialog arms into `unreachable!` arms, dropping the
   `usage_pause_text` read.
8. `app/tests.rs`: extend `the_seven_confirmations_have_a_prompt_view_and_the_other_dialogs_none`
   to cover the three new views (distinct headings, `Error` tone for the guardian and usage
   prompts) and assert `None` for `Ticket` and `Bug` only.
   `an_open_usage_pause_prompt_owns_the_keys_so_typing_never_reaches_the_message_box` (:2087) sets
   `app.session.usage_pause_text` but only asserts the overlay's title, so once `view.rs` stops
   reading `usage_pause_text` that assignment is dead; call `sync_usage_pause` before
   `view::overlay` there and assert the rendered overlay's body contains the status text, so the
   `refresh_session` → `sync_usage_pause` → `set_status` wiring is covered.
9. Checks from `rust/`: `cargo fmt --check`, `cargo clippy -p fontaine-tui --all-targets -- -D
   warnings`, `cargo nextest run -p fontaine-tui`.

Steps 2–8 land together: the new `PromptView` fields make `confirm_prompt.rs` and the three tests
fail to compile until step 3, and deleting `body` breaks `view.rs` until step 7.

## Files to Modify

- `rust/fontaine-tui/src/overlay_view.rs`
- `rust/fontaine-tui/src/confirm_prompt.rs`
- `rust/fontaine-tui/src/denials.rs`
- `rust/fontaine-tui/src/usage_prompt.rs`
- `rust/fontaine-tui/src/setup_prompt.rs`
- `rust/fontaine-tui/src/app.rs`
- `rust/fontaine-tui/src/ui/mod.rs`
- `rust/fontaine-tui/src/view.rs`
- `rust/fontaine-tui/src/app/tests.rs`
- `CHANGELOG.md`

## Trade-offs

- **Options inside `PromptView`, not a `ListView`.** The pick phase of the guardian and usage
  prompts is a heading and an explanation followed by numbered choices; splitting it into a
  separate `List` overlay would put one prompt in two view variants and make the device's job
  (one dialog, one answer) harder. A small `options`/`selected` pair keeps it one view.
- **The live usage line moves into the prompt.** Reading `app.session.usage_pause_text` in
  `view.rs` made the drawing depend on app state the widget cannot see, which a device or a test
  building a view model could not reproduce. Syncing it from the snapshot at the one place the
  snapshot is refreshed keeps the prompt self-contained.
- **`PromptTone` rather than a colour in the view model.** Two tones (heading, error) are the only
  ones any prompt uses; a ratatui colour would put a terminal type in the wire model and a theme
  colour into serialised data.

## Decisions

## Documentation

`docs/` needs no change: no user-visible behaviour changes, and devices still receive
`Dialog::HostOnly` for these kinds. `CHANGELOG.md` gets one entry under `## [Unreleased]` →
`### Changed` → `#### TUI`:

- The guardian-unavailable, spent-usage-window and auto-mode-setup prompts are drawn from the
  overlay trait and its serialisable view model; their text is unchanged (#934).

## Testing Strategy

- Automated, unit tier: the fidelity `dump` tests from step 1 run against `overlay_view::render`
  after the move, so every line and span style is pinned; the `render_prompt` unit tests and the
  serde round trip cover the new `tone`, `options` and `keys` fields; the `app/tests.rs` test keeps
  the dialog-to-view-model list exhaustive over `DialogKind`, and the usage prompt test covers the
  status line reaching the rendered body through `sync_usage_pause`.
- The existing `cargo nextest run -p fontaine-tui` suite covers key handling, which is unchanged
  apart from moving into the trait impl.

## Open Questions

- Wrapping of the fixed prompt lines: after the move every `PromptBlock` goes through `input::wrap`,
  but several lines the two prompts draw today are unwrapped (`"It serves the {role} model."`,
  `"Nothing runs while it is paused; pending calls wait and are checked again afterwards."`,
  `"Switch to another model"`, ``"It was needed for a `{tool}` call."``,
  `"Pick another guardian model"`), and `draw_overlay` draws an unwrapped `Paragraph`, so the
  85-character sentence that is one clipped row at width 80 today becomes two rows. Whether to add
  a per-block no-wrap field or variant and a `render_prompt` branch that keeps those lines
  unwrapped, or to accept the wrapping change and update the Overview and steps 1 and 4 with the
  new expected output and a decision line: the plan currently assumes wrapping, and which of the
  two renderings is wanted is a visible change the code cannot settle.
