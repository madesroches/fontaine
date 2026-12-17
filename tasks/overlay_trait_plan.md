# Shared Overlay Trait and Serialisable View Model Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/934

## Overview

Pickers, panels and forms in `fontaine-tui` share no interface and render straight to ratatui
`Line`s, so a paired device only gets what is hand-built for it in `App::device_dialog`. This plan
ships the issue's first two steps and the first slice of the third: make the device projection
exhaustive over `PromptKind`, define one `OverlayWidget` trait with a serialisable `view_model()`,
and move the three pickers (`/model`, `/resume`, `/rewind`) onto it, with the terminal drawing them
from the view model. Mirroring overlays to devices stays with #904/#905; the other widgets move in
later PRs. No user-visible behaviour changes.

## Current State

- **Overlay order** is already one statement: `overlays.rs` `enum Layer` and `App::layers()`
  (:67), read by key and paste routing, drawing and `pending_prompt` (app.rs:1278).
- **Key dispatch**: `App::handle_key` (app.rs:1530) matches `top_layer()` with one arm per layer;
  each arm unwraps its `Option` field and maps a widget-specific key enum (`PickerKey`,
  `ResumeKey`, `RewindKey`, …) to an `Action`.
- **Drawing**: `view.rs` `layer_overlay` (:449) builds an `Overlay { title, body, footer, field,
  … }` per layer, each arm calling the widget's own `footer`, `body_rows` and `body`/`body_as`.
- **Picker signatures differ**:
  - `ModelPicker` (model_picker.rs:88): `body_as(width, max_rows, &Theme, qualified)`,
    `field() -> (&str, String)`, `footer()`. Title depends on `PickerPurpose`.
  - `ResumePicker` (resume_picker.rs:26): `body_as(width, max_rows, plain)`, same `field`/`footer`.
  - `RewindPicker` (rewind.rs:62): `body_as(width, max_rows)`, no `field`; staged
    (`Turns`/`Menu`/`Confirm`), footer text depends on the stage.
  - Shared list helpers live in `picker.rs` (`ListCursor`, `edit_query`, `window_start`,
    `MAX_ROWS`); rewind.rs re-declares `MAX_ROWS = 14`.
- **Device projection**: `App::device_dialog` (app.rs:~2371) maps `pending_prompt()` to
  `remote::Dialog` (`remote/event.rs:278`: `Approval`, `Question`, `HostOnly { what }`). Its match
  ends `_ => Dialog::HostOnly { what: "a prompt" }`, so `Server`, `Bug`, `Skills`, `Plugin`,
  `SetupReview` and `SetupComposition` reach a device as "a prompt", and a new `PromptKind` would
  too without a compiler error. Clients show `HostOnly` as "the host is waiting on {what}"
  (remote/client_ui.rs:295; Android `HostWaiting`).

## Design

### 1. Exhaustive device projection

Replace the `_ =>` arm in `device_dialog` with one arm per `PromptKind`, each with a specific
phrase (the wire stays `HostOnly { what }`, so old clients are unaffected):

| Kind | `what` |
|---|---|
| `Server` | `an MCP server decision` |
| `Bug` | `a bug report confirmation` |
| `Skills` | `a skill trust decision` |
| `Plugin` | `a plugin approval` |
| `SetupReview`, `SetupComposition` | `the auto-mode setup review` |

Existing arms keep their phrases. The phrase lives in a pure `fn host_only_what(PromptKind) ->
&'static str` that `device_dialog` calls, so a unit test can enumerate every `PromptKind` (an
exhaustive `match` in the test's kind list keeps it complete, like the layer-order test) and assert
the phrase is non-empty and never the generic "a prompt" without building a rig.

### 2. `OverlayWidget` trait and view model (new `overlay_view.rs`)

```rust
/// One overlay the human drives from the keyboard.
pub(crate) trait OverlayWidget {
    /// What a key did; the host maps it to an `Action`.
    type Key;
    fn handle_key(&mut self, key: KeyEvent) -> Self::Key;
    /// Everything a renderer needs, free of terminal types.
    fn view_model(&self) -> OverlayView;
}
```

- Each picker's inherent `handle_key` moves into its trait impl.

The view model, `Serialize + Deserialize + Clone + Debug + PartialEq`, tagged for the wire:

```rust
#[serde(tag = "view", rename_all = "snake_case")]
pub(crate) enum OverlayView { List(ListView) }

pub(crate) struct ListView {
    /// The line above the rows.
    pub header: String,
    /// The filter typed so far, when the list has one.
    pub filter: Option<String>,
    pub rows: Vec<ListRow>,
    /// Index into `rows` of the selected row; always an `Item` when set.
    pub selected: Option<usize>,
    /// Shown instead of the rows when there are none.
    pub empty: Option<String>,
    /// Key help, one line.
    pub keys: String,
}

#[serde(tag = "row", rename_all = "snake_case")]
pub(crate) enum ListRow {
    Heading { text: String },
    Item {
        label: String,
        /// The complete row text for linear renderers, when `Some`; each `view_model` builds it
        /// (resume: `{label} ({when}{, branch}, {id})`; model picker: `{reference}{ (current)}` or
        /// `{reference} — unavailable: {reason}`).
        plain: Option<String>,
        /// Appended after two spaces by the styled renderer (a session's age); `render` clips the
        /// label so the row fits.
        trailing: Option<String>,
        marker: Option<String>,
        current: bool,
        dim: bool,
    },
    Note { text: String, dim: bool },
}
```

`OverlayView` has one variant now; panels and forms add theirs when they move (open/closed: a new
view kind is a new variant and a new render arm). Rewind's `Confirm` stage is a `ListView` whose
plan lines are `Note`s and whose options are `Item`s; the "… N more lines" truncation that keeps
the options visible moves into the renderer as a rule on `Note` rows before the first `Item`.

### 3. One terminal renderer for lists

`overlay_view::render(view, width, max_rows, theme, plain) -> (Vec<Line>, Vec<Line>)` returns body
and footer, folding together what each picker draws today:

- header line, `empty` text when `rows` is empty, row windowing with `picker::window_start` and
  `MAX_ROWS`, keeping the selected item's heading in view (today's model-picker rule, now for every
  list), `fit`/`clip` to width, selected row bold+reversed, headings bold in `theme.heading`;
- footer: `filter: {filter}▏` when `filter` is `Some`, then `keys` dimmed;
- `plain` (linear renderers) uses `Item.plain` as the row text when `Some`.

`view.rs` gets one arm body shared by `Layer::Models | Resume | Rewind`: fetch the widget as
`&dyn OverlayWidget`-like access (a small `App::list_overlay(layer) -> Option<OverlayView>` helper,
since the trait is not object-safe), compute `body_rows` from the footer length, render.
The `Models` and `Resume` arms take the field from `ListView.filter` as `("filter: ",
filter)`. Titles stay static per layer (`"model"`/`"guardian model"`/`"role entry"` from
`PickerPurpose` as today, `"resume"`, `"rewind"`), so `ListView.title` is dropped. The pickers' `body`,
`body_as`, `footer` and `field` methods are deleted; their row-building moves into `view_model()`,
and `setup.rs`'s model screen (`picker: Option<ModelPicker>`, its `body`/`footer`/`field` calls) and
the `linear.rs` test calling `picker.body(80, 14, &theme)` move onto
`overlay_view::render(picker.view_model(), …)`.

**Fidelity constraint**: the rendered text of every picker, styled and plain, is unchanged. The
existing widget tests that assert body text (model_picker.rs, resume_picker.rs, rewind.rs tests)
and the TUI integration tests stay green, rewritten only to call through `render(view_model())`.

### 4. App key dispatch

The three picker arms in `App::handle_key` keep their `Key`→`Action` mapping but call
`OverlayWidget::handle_key`. The paste routing in `dispatch_input` is untouched.

## Implementation Steps

1. `app.rs`: `host_only_what` exhaustive `PromptKind` match with the phrases above, called by
   `device_dialog`; unit test over every kind.
2. New `fontaine-tui/src/overlay_view.rs`: `OverlayWidget`, `OverlayView`, `ListView`, `ListRow`,
   `render`. Declare `mod overlay_view;` in `lib.rs`. Unit tests for `render` (windowing,
   heading kept in view, empty text, filter footer, plain vs styled, Confirm truncation) and a serde
   round-trip of a `ListView`.
3. `resume_picker.rs`: implement the trait; `view_model()` replaces `body_as`/`footer`; tests moved
   onto `render(view_model())`.
4. `model_picker.rs`: same; title from `PickerPurpose`; `qualified` maps to `plain`.
5. `rewind.rs`: same across the three stages; drop its local `MAX_ROWS` for `picker::MAX_ROWS`.
6. `view.rs`: one shared arm for the three picker layers via `render`; `app.rs` picker key arms go
   through the trait; `setup.rs` model screen and the `linear.rs` test move onto
   `render(view_model())`.
7. Checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test -p
   fontaine-tui`.

## Files to Modify

- `rust/fontaine-tui/src/overlay_view.rs` (new)
- `rust/fontaine-tui/src/lib.rs` (`mod overlay_view;`)
- `rust/fontaine-tui/src/app.rs` (`device_dialog`, picker key arms)
- `rust/fontaine-tui/src/view.rs` (picker layer arms)
- `rust/fontaine-tui/src/model_picker.rs`, `resume_picker.rs`, `rewind.rs`
- `rust/fontaine-tui/src/setup.rs` (model screen), `rust/fontaine-tui/src/linear.rs` (picker test)

## Decisions

- 2026-12-17: `Key` is a per-widget associated type; the trait is not object-safe, so `view.rs`
  reaches widgets by layer.
- 2026-12-17: Pickers move first; panels and forms follow in later PRs with their own view variants.
- 2026-12-17: View models are not sent to devices yet; that is #904/#905.
- 2026-12-17: The renderer owns windowing, so the view model is free of terminal size.

## Documentation

None: internal refactor with no user-visible change. The device "waiting on" phrases for the six
newly named kinds are not documented anywhere today (checked `docs/` for "waiting on").

## Testing Strategy

- Unit: exhaustive `host_only_what` test; `render` tests listed in step 2; serde round-trip.
- Unit: existing picker tests kept as the fidelity guard, now through `render(view_model())`.
- Existing app.rs layer-order and paste tests, and `fontaine-tui/tests/{rewind,sessions,…}`
  integration tests, unchanged and green.

## Open Questions

- Rewind's `Confirm` stage (rewind.rs:248-268) truncates only the head (header, "conversation goes
  back" line, plan lines); the dim `SHELL_CAVEAT` sits in the tail and always shows, and `room =
  max_rows - tail.len()` counts the header and is not clamped to `MAX_ROWS`. A "rule on `Note` rows
  before the first `Item`" would truncate the caveat, and windowing every list at `MAX_ROWS` would cut
  a long plan to 14. Apply the fix of having `ListView` mark always-kept `Note`s and unwindowed lists
  (Confirm), with truncation counting the header line as rewind.rs:258-264 does?
