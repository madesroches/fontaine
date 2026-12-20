# Overlay Trait: Confirmation Dialogs Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/934

## Overview

#934 asks for one overlay trait with a serialisable view model, and for the widgets to move onto
it one at a time. #985 shipped the trait (`OverlayWidget`), the view model (`OverlayView`) and
the three pickers. #1029 moved the panels `/denied` and `/agents`. This plan moves the next
group: the seven y/n confirmations that share `ConfirmPrompt`. They are the MCP server, pairing,
guardian-off, AFK review, skill trust, plugin and auto-mode setup review dialogs. Together they
are seven of the `PromptKind`s that #904 has to mirror to devices. They get a fourth view
variant, `OverlayView::Prompt`, and the terminal draws them from it. There is no user-visible
change. Devices still receive `Dialog::HostOnly` for these kinds, because mirroring them is
#904's work. The question, config, accounts, roles, ticket, bug, usage-pause, unavailable-guardian,
composition and elicitation widgets move in later PRs, so #934 stays open after this one.

## Current State

- **Step 1 of #934 is already done.** `App::device_dialog` (`app.rs` ~2398) calls
  `host_only_what(kind)` (`app.rs` ~2699). That is an exhaustive `match` with one arm per
  `PromptKind` and no wildcard. Its trailing `unreachable!` arm also lists every host-only kind.
  A new `PromptKind` therefore fails to compile until someone decides how devices see it.
- `overlay_view.rs`:
  - `OverlayWidget { type Key; handle_key; view_model }`.
  - `OverlayView::{List, Confirm, Panel}`. `Confirm` is the rewind menu.
  - `render(view, width, max_rows, theme, plain) -> (body, footer)`, plus `field()`,
    `footer_rows()`, and the test helpers `drawn` and `dump`.
- `confirm_prompt.rs`, `ConfirmPrompt` (:21). Its fields are `id`, `opened`, `heading`,
  `blocks: Vec<Block>` (`Block::Text | Block::Bold`), `footer: &'static str` and
  `max_rows: Option<usize>`. Its methods:
  - `handle_key(key) -> Option<bool>` delegates to `handle_key_at(key, now)`, which has a
    400 ms answer grace.
  - `body(width, theme)` draws the heading bold in `theme.heading`, then each block's
    `input::wrap` pieces. `Text` pieces get the default style and `Bold` pieces are bold.
    Once `max_rows` pieces have been shown, the rest are counted, and a dim line
    `"… {hidden} more lines; the whole list is in the transcript above"` follows.
  - `footer()` is the footer text as one dim line.
- Constructors are `server_prompt::new`, `guardian_prompt::{new, pairing, afk_review}`,
  `skill_trust_prompt::{new, new_many}`, `plugin_prompt::new` and `setup_prompt::new`.
  `plugin_prompt`, `skill_trust_prompt::new_many` and `setup_prompt` set `with_max_rows`.
- `view.rs` `layer_overlay`, `Layer::Dialog(kind)` arm (:471): the seven `ConfirmPrompt`
  variants share `(p.body(width, theme), p.footer())`. The overlay gets `kind.title()` and
  `with_instance(dialog.id())`.
- `App::overlay_view(layer)` (`app.rs` :1280) returns `None` for every `Layer::Dialog`.
- `app.rs` key routing for `Layer::Dialog` (:1613) calls `p.handle_key_at(key, now)` per
  variant. `now` is `self.key_now()`, which tests can pin.
- Direct callers of `body`/`footer` on a `ConfirmPrompt` are tests only:
  - `confirm_prompt.rs` tests (:143-218)
  - `plugin_prompt.rs` test helper `text` (:61)
  - `setup_prompt.rs` test (:239)
  - `skill_trust_prompt.rs` test (:259)

## Design

### 1. `OverlayView::Prompt`

```rust
pub(crate) enum OverlayView { List(ListView), Confirm(ConfirmView), Panel(PanelView), Prompt(PromptView) }

/// A question answered by a key: a heading over wrapped text, cut after a row budget.
pub(crate) struct PromptView {
    pub heading: String,
    pub blocks: Vec<PromptBlock>,
    /// Wrapped rows of `blocks` shown before the rest is counted into a pointer line.
    pub shown_rows: Option<usize>,
    /// Key help, one line.
    pub keys: String,
}

pub(crate) struct PromptBlock { pub text: String, pub bold: bool }
```

Both types derive `Clone, Debug, PartialEq, Serialize, Deserialize`, like the other views.
`field()` returns `None` and `footer_rows()` returns 1 for `Prompt`. The blocks are unwrapped
text: wrapping depends on the renderer's width, so the budget travels as a number, not as
pre-cut lines. A device can then wrap at its own width.

### 2. Rendering (`render_prompt`)

The renderer draws exactly what `ConfirmPrompt::body`/`footer` draw today, line for line:

- The heading is bold in `theme.heading`, unwrapped.
- Each block's `input::wrap(text, width)` pieces are styled `Style::default()`, or bold when
  `bold` is set.
- A piece is shown while `shown_rows.is_none_or(|max| shown < max)`, and counted as hidden
  otherwise.
- When `hidden > 0`, the dim line
  `"… {hidden} more lines; the whole list is in the transcript above"` follows.
- The footer is `keys`, dim.
- `max_rows` and `plain` are ignored, matching today's unwindowed drawing. The screen-reader
  renderer already reads the same lines.

### 3. Widget

`ConfirmPrompt` implements `OverlayWidget` with `Key = Option<bool>`. The inherent `handle_key`
moves into the impl, still delegating to `handle_key_at(key, Instant::now())`.
`handle_key_at` stays inherent, because the app passes its pinned clock. `view_model()` maps
`heading`, `blocks` (`Block::Text` gives `bold: false` and `Block::Bold` gives `bold: true`),
`max_rows` and `footer` into a `PromptView`. The inherent `body` and `footer` are deleted. The
public `Block` enum stays as the constructors' input.

### 4. App and view

- `App::overlay_view` gets an arm for `Layer::Dialog(kind)` that returns the view model when
  the open dialog in that slot is one of the seven `ConfirmPrompt` variants, and `None`
  otherwise. Name the seven variants explicitly in a `match` on `Dialog`, with no wildcard,
  so that a dialog added later must choose an arm.
- In `view.rs`, the `Dialog` arm's seven `ConfirmPrompt` variants draw through
  `overlay_view::render(&p.view_model(), width, rows, theme, linear)`. `rows` comes from
  `body_rows(app, width, height, 1)`; `render_prompt` ignores it. The arm keeps
  `kind.title()` and `with_instance`. The other dialogs are unchanged.
- The `app.rs` key routing is unchanged, since `handle_key_at` stays inherent.

## Implementation Steps

1. **Fidelity guard first.** In `confirm_prompt.rs` tests, add exact-output tests written
   against the current `body()`/`footer()`. They use `overlay_view::dump`, which pins every
   line's and span's text and style. The fixtures:
   - a prompt with `Text`, an empty `Text` and a `Bold` block at width 80;
   - the same prompt at width 6, so the blocks wrap;
   - a `with_max_rows(2)` prompt whose blocks wrap to more than 2 pieces at the test width, so
     the dim pointer line shows;
   - each real constructor rendered at width 80 and compared in full: `server_prompt::new`,
     `guardian_prompt::{new, pairing, afk_review}`, `plugin_prompt::new` with a 30-line
     summary, which hits the cut, and `setup_prompt::new`.
2. `overlay_view.rs`:
   - Add `PromptView` and `PromptBlock`, the `Prompt` arm of `render`, `field` and
     `footer_rows`.
   - Add unit tests for `render_prompt`: heading style, bold and plain pieces, wrapping at a
     narrow width, the cut and the pointer line, no pointer line when nothing is hidden, and
     `max_rows` ignored.
   - Add a serde round trip of a `Prompt` that checks `"view":"prompt"`.
3. `confirm_prompt.rs`: `impl OverlayWidget`, `view_model()`, and delete `body`/`footer`. Move
   the existing tests and the step-1 fidelity tests onto
   `overlay_view::render(&p.view_model(), …)`, with the expected output unchanged. Update the
   test callers in `plugin_prompt.rs`, `setup_prompt.rs` and `skill_trust_prompt.rs` the same
   way.
4. `app.rs`: add the `Layer::Dialog` arm of `overlay_view`. Add an `app/tests.rs` test: for
   each of the seven confirmation kinds opened in an app, `overlay_view(Layer::Dialog(kind))`
   is a `Prompt` whose heading is the dialog's, and it is `None` for `Unavailable`.
5. `view.rs`: route the seven variants through `render` as in Design §4.

   Steps 2–5 land in one commit. Step 2's new types are unused until step 3, which makes
   clippy `-D warnings` fail on them alone, and deleting `body` in step 3 breaks `view.rs`
   until step 5.
6. Checks from `rust/`: `cargo fmt --check`, `cargo clippy -p fontaine-tui --all-targets -- -D
   warnings`, `cargo nextest run -p fontaine-tui`.

## Files to Modify

- `rust/fontaine-tui/src/overlay_view.rs`
- `rust/fontaine-tui/src/confirm_prompt.rs`
- `rust/fontaine-tui/src/plugin_prompt.rs`, `setup_prompt.rs`, `skill_trust_prompt.rs` (tests
  only)
- `rust/fontaine-tui/src/app.rs` (`overlay_view`), `rust/fontaine-tui/src/app/tests.rs`
- `rust/fontaine-tui/src/view.rs` (the `Dialog` arm)

## Trade-offs

- **A new `Prompt` variant rather than reusing `Panel` or `Confirm`.** `PanelView` has no row
  budget and no bold text. `ConfirmView` is rewind's option menu and is clipped rather than
  wrapped. Bending either one to fit would add fields only this widget uses, which is the
  reason #1029 gave `Panel` its own variant.
- **`ConfirmPrompt` only, not the other dialogs.** Bug, usage pause, unavailable guardian,
  composition and ticket each have their own state (scrolling, a model list, a QR grid) and
  their own view shape. One shared type covering seven prompt kinds is the largest coherent
  slice that adds a single view variant.

## Decisions

- 2026-12-20: Step 1 of #934, the exhaustive device projection, is already met by
  `host_only_what`, so this PR does not touch it.
- 2026-12-20: This PR moves the seven `ConfirmPrompt` dialogs only. The other dialogs, question,
  config, accounts, roles and elicitation follow later, so #934 stays open ("Part of #934").
- 2026-12-20: Devices keep receiving `HostOnly` for these kinds. Sending them the `PromptView`
  and accepting an answer is #904's work.
- 2026-12-20: As in #1029, the trait's `kind`, `id`, `handle_paste` and `field` are not added;
  a y/n confirmation takes no paste and no typed field.
- 2026-12-20: `handle_key_at` stays inherent beside the trait's `handle_key`. The app routes
  keys with its pinned clock, and the trait method uses the wall clock.

## Documentation

None. This is an internal refactor with no user-visible change.

## Testing Strategy

- Unit, in `overlay_view.rs`: the `render_prompt` cases and the serde round trip from step 2.
- Unit, the fidelity guard from step 1. These exact `dump` tests are written against today's
  `body()`/`footer()` and must pass unchanged through `render(view_model())`. They are what
  proves there is no visible change.
- Unit, in `app/tests.rs`: the `overlay_view` dialog arm from step 4.
- The existing key tests in `confirm_prompt.rs`, the dialog tests in `app/tests.rs` (including
  `a_one_off_confirmation_stays_open_on_keys_it_does_not_answer`), and the `linear.rs` and
  `screen/tests.rs` dialog tests stay green.
