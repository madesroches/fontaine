# Overlay Trait: Panels Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/934

## Overview

#934 asks for one overlay trait with a serialisable view model, and for the widgets to move onto
it one at a time. #985 shipped the trait (`OverlayWidget`), the view model (`OverlayView`), the
exhaustive device projection and the three pickers (see
`tasks/completed/overlay_trait_plan.md`). This plan moves the next group, the two read-only
**panels** `/denied` (`DeniedList`) and `/agents` (`AgentsPanel`). They are the panels #906
mirrors first. They get a third view variant, `OverlayView::Panel`, and the terminal draws them
from it. No user-visible change. The remaining widgets (config, accounts, roles, the confirm
dialogs, question, elicitation) move in later PRs, so #934 stays open after this one.

## Current State

- `overlay_view.rs`: `OverlayWidget { type Key; handle_key; view_model }`, `OverlayView::{List,
  Confirm}`, and `render(view, width, max_rows, theme, plain) -> (body, footer)`. `OverlayView`
  has `field()` and `footer_rows()`.
- `App::list_overlay(layer)` (app.rs:1280) returns the view model for `Models`, `Resume` and
  `Rewind`, and `None` for every other layer (`_ => None`).
- `view.rs` `layer_overlay` (:450): one shared arm for the three pickers (:501). `Layer::Denied`
  (:471) and `Layer::Agents` (:558) still call `body(width, theme)` and `footer()` directly. They
  are not windowed: `draw_overlay` (:667) shows the tail of an over-long body.
- `denials.rs` `DeniedList` (:30): inherent `handle_key -> DeniedKey` (:51), `body(width, theme)`
  (:72) and `footer()` (:111). The body has an empty text (dim) or a bold `theme.heading` title.
  Each entry has a head line `"{>| } {n}. {tool} [{rule}]{ (approved once)}"` (wrapped;
  bold+reversed when selected), then `"    {summary}"` (wrapped, raw) and
  `"    {explanation}"` (wrapped, dim).
- `agents_panel.rs` `AgentsPanel` (:83): inherent `handle_key -> PanelKey` (:245),
  `body(width, theme)` (:279) and `footer()` (:391). Its sections are:
  - **Subagents** (heading). Each row's head is `"{marker} {indent}{name} ({id}) {type} {model}
    {status}"`, drawn by `agent_list::wrapped_dimming_id` so the `({id})` tag is dim inside the
    row style. Under it come dim, wrapped spend and `stopped:` lines.
  - **Background jobs** (heading). Selectable rows, with a dim command line under each.
  - **`Board of {name}`** headings, one per board. Their task rows are not selectable: a line
    showing the title with its control characters replaced by spaces, and a dim `owner:` line.

  The selection runs through the agents and then the jobs.
- `app.rs` key arms: `Layer::Denied` (:1598) and `Layer::Agents` (:1814) call the inherent
  `handle_key` and map the key enum to an `Action`.

## Design

### 1. `OverlayView::Panel`

```rust
pub(crate) enum OverlayView { List(ListView), Confirm(ConfirmView), Panel(PanelView) }

/// A read-only panel: sections of wrapped entries, some selectable, not windowed.
pub(crate) struct PanelView {
    pub rows: Vec<PanelLine>,
    /// Index into `rows` of the selected entry; always an `Entry` when set.
    pub selected: Option<usize>,
    /// Drawn dim, alone, when `rows` is empty.
    pub empty: Option<String>,
    /// Key help, one line.
    pub keys: String,
}

#[serde(tag = "line", rename_all = "snake_case")]
pub(crate) enum PanelLine {
    Heading { text: String },
    /// A selectable entry: a head line, then its detail lines.
    Entry {
        /// The head without its selection marker; the renderer prefixes `"> "` or `"  "`.
        head: String,
        /// A substring of `head` drawn dim inside the row style (an agent's `(id)`).
        dim_tag: Option<String>,
        details: Vec<PanelText>,
    },
    /// A line that is not selectable (a board task).
    Text(PanelText),
}

pub(crate) struct PanelText { pub text: String, pub dim: bool }
```

All four types derive `Clone, Debug, PartialEq, Serialize, Deserialize`, like the existing views.
`field()` returns `None` and `footer_rows()` returns 1 for `Panel`.

### 2. Rendering (`render_panel`)

- When `rows` is empty, draw `empty` as one dim, unwrapped line (today's text), and nothing else.
- `Heading`: bold `theme.heading`, unwrapped (as today).
- `Entry` head:
  - Format it as `"{marker} {head}"`, with marker `>` when selected and a space otherwise.
  - The style is bold+reversed when selected, `Style::default()` otherwise.
  - With a `dim_tag`, draw it through `agent_list::wrapped_dimming_id(text, tag, width, style)`.
    The tag is matched as given, so `head` must contain it (agents pass `"({id})"`, and
    `wrapped_dimming_id` currently builds the `({id})` itself; see step 3). Without one, draw
    each `input::wrap` piece styled.
- Entry `details` and `Text` lines: each `input::wrap` piece, dim or raw.
- `max_rows` is ignored for `Panel`, which keeps today's unwindowed drawing. `plain` is ignored
  too, because neither panel has a linear form today.
- Footer: `keys`, dim.

This is the text and styling that `DeniedList::body` and `AgentsPanel::body` draw today, line for
line. The indent of an agent at depth > 1 is part of `head`. Detail lines carry their own leading
spaces in `text`.

### 3. Widgets

- `DeniedList` and `AgentsPanel` implement `OverlayWidget`. Their inherent `handle_key` moves into
  the impl (`Key = DeniedKey` / `PanelKey`). `view_model()` builds the `PanelView`. Their
  `body`/`footer` methods are deleted.
- `AgentsPanel::view_model()` replaces control characters in a board task title with spaces
  before building the `Text` line, as `body` does today, so no escape sequence reaches the view
  model.
- `wrapped_dimming_id(head, id, …)` currently formats `({id})` itself. Change its parameter to
  the tag (`tag: &str`, matched verbatim). Its only other caller, the `agent_list.rs` test
  `a_wrap_inside_the_id_tag_dims_both_halves`, now passes `"(agent-3)"`. The panel then passes `dim_tag` through unchanged. This is a rename of
  what the argument means, not a behaviour change.

### 4. App and view

- Rename `App::list_overlay` to `App::overlay_view` and give it arms for `Layer::Denied` and
  `Layer::Agents`. `view.rs` folds `Layer::Denied` and `Layer::Agents` into the shared picker
  arm, with the titles `"denied"` and `"agents"`.
- The `app.rs` key arms for `Denied` and `Agents` keep their `Key`→`Action` mapping and call
  `OverlayWidget::handle_key`.

## Implementation Steps

1. **Fidelity guard first.** In `denials.rs` and `agents_panel.rs` tests, add one exact-output
   test per panel, written against the current `body()`/`footer()`. Each compares every line's
   text and its own `style`, and each span's content and style (modifiers and fg). The fixtures:
   - denied: two entries, one retried, with the second selected; and the empty list.
   - agents: a nested agent with a stopped reason and `writing`, a job with an owner, and a
     two-board section; the selection on a job, and a second selection state on the same
     fixture with the nested agent selected (its `dim_tag` row's line style and span styles);
     a fully empty panel; and a boards-only panel
     (boards shown with the "Esc closes" footer). One board fixture has a task title with an
     escape sequence (`"write the\x1b[31m printer"`); the test asserts its exact sanitised text.
   - the selected-denied and selected-nested-agent fixtures are also rendered at a narrow width
     where the head wraps, with the agent's `(id)` tag split across the cut.

   Commit nothing yet; the tests are retargeted in step 4.
2. `overlay_view.rs`: add `PanelView`, `PanelLine` and `PanelText`, the `Panel` arm of
   `render`, `field` and `footer_rows`, unit tests for `render_panel` (empty text, heading style,
   selected marker and reversed style, dim tag span, detail wrapping at a narrow width, a wrapped
   marked head with a `dim_tag`) and a
   serde round trip of a `Panel`.
3. `agent_list.rs`: `wrapped_dimming_id` takes the tag verbatim; update its test caller.
4. `denials.rs`, `agents_panel.rs`: `impl OverlayWidget`, `view_model()`, delete
   `body`/`footer`. Move the existing tests and the step-1 fidelity tests onto
   `render(&w.view_model(), …)` and `OverlayWidget::handle_key`, with the expected output
   unchanged.
5. `app.rs`: `list_overlay` → `overlay_view` with the two new arms; the `Denied`/`Agents` key arms
   go through the trait. The `overlay_view` doc comment becomes "the overlay `layer` names".
   `app/tests.rs` and `notify.rs` callers compile unchanged (they only
   construct the widgets); fix any that call the deleted methods.
6. `view.rs`: fold the two layers into the shared arm; its `.expect` message becomes "an overlay
   with a view model is the top layer, so it is open".

   Steps 2–6 land in one commit: step 2's new types are unused until step 4 (clippy
   `-D warnings` fails on them alone), and deleting `body`/`footer` in step 4 breaks `view.rs`
   until step 6.
7. Checks from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo nextest run -p fontaine-tui`.

## Files to Modify

- `rust/fontaine-tui/src/overlay_view.rs`
- `rust/fontaine-tui/src/denials.rs`, `rust/fontaine-tui/src/agents_panel.rs`
- `rust/fontaine-tui/src/agent_list.rs` (`wrapped_dimming_id`)
- `rust/fontaine-tui/src/app.rs` (`overlay_view`, two key arms)
- `rust/fontaine-tui/src/view.rs` (shared arm)

## Decisions

- 2026-12-19: This PR moves `/denied` and `/agents` only; config, accounts, roles, the confirm
  dialogs, question and elicitation follow in later PRs, so #934 stays open.
- 2026-12-19: The trait's `kind`, `id`, `handle_paste` and `field` from the issue are not added
  yet. No migrated widget takes paste or has an id. `field` already lives on `OverlayView`. They
  land with the first prompt or form that needs them, so no unused trait method ships.
- 2026-12-19: Panels stay unwindowed and ignore `plain`, as today; windowing them is a behaviour
  change outside this refactor.
- 2026-12-19: Panels get their own `Panel` variant rather than panel-only `ListView` fields.
- 2026-12-19: The renderer adds the selection marker, so `head` carries none and a device
  renderer can show selection its own way.

## Documentation

None. This is an internal refactor with no user-visible change.

## Testing Strategy

- Unit, in `overlay_view.rs`: the `render_panel` cases and the serde round trip from step 2.
- Unit, the fidelity guard: the exact text, line-style and span-style tests of step 1 are written against today's
  `body()` and must pass unchanged through `render(view_model())`. They are what proves no
  visible change.
- The existing key tests in `denials.rs` and `agents_panel.rs`, and the layer-order, paste and
  overlay tests in `app/tests.rs`, stay green.
