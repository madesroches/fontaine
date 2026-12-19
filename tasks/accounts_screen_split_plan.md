# Accounts Screen TextField and Split Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1008

## Overview

`rust/fontaine-tui/src/accounts_screen.rs` is 4,259 lines: about 2,720 of code and about 1,540 of
inline tests (from :2719). Six key handlers repeat one text-field state machine. This refactor
extracts that state machine into a `TextField` with a `FieldEvent`-returning key handler, splits
the file by flow under `accounts_screen/`, and moves the tests to their own file. Nothing the
user sees changes, and the module's public surface does not change. This was split out of #939.

## Current State

All of these are in `rust/fontaine-tui/src/accounts_screen.rs`:

- The types: `Secret` (:32), `AccountsKey` (:57), `Outcome` (:194), `Confirm` (:234), `TextKind` /
  `TextEdit` (:253–268), `MapTyping` / `MapEdit` (:270–285), `ModelItem` / `ModelsEdit` (:287–342),
  `Screen` (:344, 14 variants), `Focus` (:400) and `AccountsScreen` (:405).
- The free helpers: `stored_key_summary`, `log_out_summary`, `sign_in_failure` (pub, :432–456),
  `identity_other`, `is_text`, `age`, `window` (:459–523), `map_body` (:525) and `models_body`
  (:591).
- One `impl AccountsScreen` block (:724–2717): `new`, the `handle_key` dispatch (:949), the
  per-screen key handlers, `handle_paste` (:1818), `finish` (:1863), `listed` (:1972), `fail`
  (:2048), `body`/`body_as` (:2065, a single ~300-line `match &self.screen`), `wide_body`,
  `short_list`, `detail_body`, `list_body`, `field` (:2631) and `footer` (:2654).
- `#[cfg(test)] mod tests` (:2719–4259).

The six text-field handlers, each with the same core (Backspace pops the input and clears the
error, Enter validates, a typed char is pushed and clears the error):

| Handler | Screen state | Esc | Notes |
|---|---|---|---|
| `edit_key` :1152 | `TextEdit { input, error, kind, .. }` | back to list | `TextKind::Int` accepts digits only; Enter → `submit_edit` |
| `map_key` :1313 | `MapTyping { name, value, on_value }`, the error on `MapEdit` | ends typing | Tab/BackTab swaps name and value; edits whichever is active |
| `rename_key` :1534 | `Screen::Rename { from, input, error }` | back to list | Enter → `name_problem`, then `Confirm::Rename` |
| `name_key` :1612 | `Screen::Name { kind, input, error }` | back to list | Enter → `name_problem`, then `Add` or `BaseUrl` |
| `base_url_key` :1658 | `Screen::BaseUrl { kind, name, input, error }` | back to list | Enter → `Add`, refusing empty when `Required` |
| `secret_key` :1708 | `Screen::Key { account, input, error }` | back to list | Enter → `StoreKey(Secret)` or skip when optional |

The models editor's "add a name" field (`models_key` :1410–1458) follows the same pattern too
(whitespace refused, Esc ends adding), though the issue does not list it.

Readers of these fields outside the handlers: `handle_paste` (:1818), `fail` (:2048), the
`body_as` arms, `field` (:2631) and `footer` (:2654).

Callers outside the module use only the public items: `lib.rs:97`, `app.rs:21` (plus tests at
:2934, :3874, :6389), `setup.rs:34`, `linear.rs:1522`, `ui/accounts.rs:3`, `ui/tests.rs:17`. They
use `AccountsKey`, `AccountsScreen` (its `pub fn`s), `Outcome`, `Secret`, `log_out_summary`,
`sign_in_failure` and `stored_key_summary`.

Precedent: `tasks/completed/tui_split_ui_impl_plan.md` (multiple `impl` blocks across a module
tree, `pub(crate)`/`pub(super)` widening only where a method crosses files, tests in
`tests.rs`) and `tasks/completed/split_builtins_rs_plan.md` (verbatim moves, public paths kept).

#934 (the shared overlay trait, still open) will later rework the `body_as`/`footer`/`field`
surface. This change keeps that surface as it is, so #934 lands on the smaller files.

## Design

### `TextField` and `FieldEvent` (`accounts_screen/text_field.rs`)

```rust
/// What a key did to a text field; the caller decides what Cancel and Submit mean.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum FieldEvent {
    /// Esc.
    Cancel,
    /// Enter.
    Submit,
    /// Backspace, or a typed character the field accepted.
    Edited,
    /// Any other key, or a character the field refused.
    Ignored,
}

/// One line of typed text and the problem shown under it.
#[derive(Default)]
pub(super) struct TextField {
    pub(super) input: String,
    pub(super) error: Option<String>,
}

impl TextField {
    pub(super) fn new(input: impl Into<String>) -> TextField;

    /// Backspace pops and clears the error; a char `accept` takes is pushed and clears the error.
    pub(super) fn key(&mut self, key: &KeyEvent, accept: impl Fn(char) -> bool) -> FieldEvent;

    /// Pushes pasted text and clears the error.
    pub(super) fn paste(&mut self, text: &str);
}

/// The editing core over a bare string, for a field whose error lives elsewhere (the map
/// editor's name and value share the editor's error line).
pub(super) fn edit_text(input: &mut String, key: &KeyEvent, accept: impl Fn(char) -> bool) -> FieldEvent;
```

`edit_text` maps `KeyCode::Esc` → `Cancel`, `KeyCode::Enter` → `Submit`, `KeyCode::Backspace` →
pop then `Edited` (also on an empty input: today's handlers clear the error on Backspace
whether or not anything was popped), `typed_char(key)` (`is_text`) with `accept(c)` true → push
then `Edited`, everything else → `Ignored`. `TextField::key` calls `edit_text` on `self.input`
and clears `self.error` on `Edited`. A refused char leaves the error alone, as `edit_key` does
today for a non-digit in an `Int` field.

The handlers keep their own ordering. Each one either handles a key before calling `key` (Tab in
the map editor), or matches on the returned event:

- `name_key`, `base_url_key`, `secret_key`, `rename_key`, `edit_key`: `Cancel` → `back_to_list`;
  `Submit` → the existing Enter body, unchanged apart from the `field.input`/`field.error` paths; `Edited`/`Ignored` → `AccountsKey::None`. Today
  these check Esc before destructuring the screen; `Cancel` keeps that result.
- `edit_key` passes `|c| !matches!(edit.kind, TextKind::Int { .. }) || c.is_ascii_digit()`
  (the `kind` is `Copy`, so copy it out before the call); the others pass `|_| true`.
- `map_key` (typing): Esc → `edit.typing = None` and Tab/BackTab → swap stay ahead of the call.
  Then `edit_text(active, key, |_| true)` on `typing.name` or `typing.value`, chosen by
  `on_value`. `Edited` → `edit.error = None`; `Submit` → the existing Enter body.
- The models editor's `adding` name: `edit_text(name, key, |c| !c.is_whitespace())`, with
  `Cancel` → `edit.adding = None`, `Edited` → `edit.error = None`, `Submit` → the existing body.
  It stays an `Option<String>` with the error on `ModelsEdit`, the map editor's shape. This is a
  seventh call site; it removes the same duplication at no extra cost.

### State changes

The text-field screens hold a `TextField` in place of `input` + `error`:

```rust
Screen::Name { kind: AccountKind, field: TextField },
Screen::BaseUrl { kind: AccountKind, name: String, field: TextField },
Screen::Key { account: String, field: TextField },
Screen::Rename { from: String, field: TextField },
struct TextEdit { account, key, kind, field: TextField, first }
```

Every reader moves from `input`/`error` to `field.input`/`field.error`: `handle_paste`, `fail`,
the `body_as` arms, `field`, `footer`, `edit_error` and `submit_edit`. `secret_key` keeps
`Secret::new(std::mem::take(&mut field.input))`.

`handle_paste` keeps its exact per-screen behavior. `Key`, `Name`, `BaseUrl` and `Rename` call
`field.paste(single.trim())`. `Edit` checks digits for `Int` and then calls `field.paste`. Map
and models paste push into the string and leave the error alone, as today.

`MapTyping` and the `adding` name of `ModelsEdit` keep plain `String`s, as above.

### Module layout

`accounts_screen.rs` becomes `accounts_screen/mod.rs` plus flow files. `lib.rs:6`
(`pub mod accounts_screen;`) is unchanged. Each flow file has its own
`impl AccountsScreen { … }` block. Methods move verbatim apart from the `TextField` edits and
the arm extraction described below.

| File | Contents |
|---|---|
| `mod.rs` | module doc; `mod` declarations; `Secret`, `AccountsKey` (+ its `PartialEq`/`Eq`), `Outcome`, `Confirm`, `Screen`, `Focus`, `AccountsScreen`; the pub helpers `stored_key_summary`, `log_out_summary`, `sign_in_failure`; shared private helpers `window` (tests use it too), `WIDE_MIN`, `LIST_COLUMNS`; `new`, `row`, `selected_account`, `selected_detail`, `show_account`, `start_log_out`, `unknown`, `read_only`, `enter_fields`, `account_action`, `back_to_list`, `request`, `handle_key`, `list_key`, `confirm_key`, `handle_paste`, `finish`, `wanted_detail`, `fail`, `body`, `body_as` (now a dispatch to the per-flow body methods; the `List`, `Confirm`, `Message`, `Map` and `Models` arms stay inline; the last two call `edit::map_body` and `models::models_body`, made `pub(super)`), `field`, `footer`; `#[cfg(test)] mod tests;` |
| `text_field.rs` | `TextField`, `FieldEvent`, `edit_text`, `is_text`, and their unit tests |
| `list.rs` | the list and detail rendering: `age`, `wide_body`, `short_list`, `detail_body`, `list_body` |
| `add.rs` | the add flow: `start_add`, `kind_key`, `name_problem`, `name_key`, `base_url_key`, and the `Kind`/`Name`/`BaseUrl` body arms as `add_body` |
| `edit.rs` | field editing: `TextKind`, `TextEdit`, `MapTyping`, `MapEdit` (all fields `pub(super)`: a test builds `Screen::Map(MapEdit { … })` and reads `edit.selected`); `identity_other`, `fields_key`, `focused_field`, `reset_field`, `edit_field`, `edit_key`, `scalar_of`, `edit_error`, `submit_edit`, `map_key`, `rename_key`, `map_body`, and the `Edit`/`Rename` body arms as `edit_body`/`rename_body` |
| `models.rs` | `ModelItem`, `ModelsEdit` (+ impl), `open_models`, `models_key`, `listed`, `models_body`, the `Probing` body arm as `probing_body` |
| `sign_in.rs` | `login`, `key_is_optional`, `cancel_sign_in`, `secret_key`, `offer_login_key`, and the `Key`/`Waiting`/`OfferLogin` body arms as `sign_in_body` |
| `tests.rs` | the existing `mod tests` body, verbatim apart from imports |

Body extraction: each moved `body_as` arm becomes a method on `AccountsScreen` with signature
`fn <flow>_body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>>`.
When the method covers several screens, it matches `&self.screen` and returns an empty `Vec` for
screens it does not own. Only `Kind` sets `self.page` inside moved code; `Map` and `Models` keep setting it in
their inline arms. The styles (`bold`, `dim`, `warn`) and the `line` closure are rebuilt in
each method; that is three lines, cheaper than a shared struct. The match arm bodies are not
otherwise changed.

Visibility is the narrowest that compiles. Fields and types in `mod.rs` are visible to the child modules
without change. A method or free fn defined in a child file and called from another file
(including `tests.rs`) becomes `pub(super)`; anything used only in its own file stays private.
The tests call private methods such as `selected_account`; any that move to a child file and are
called from `tests.rs` become `pub(super)`, since `tests` is a child of `accounts_screen`, a
sibling of the flow modules. Types moved into a child file and used elsewhere (`TextKind`,
`TextEdit`, `MapEdit`, `MapTyping`, `ModelsEdit`, `ModelItem`) are `pub(super)` with
`pub(super)` fields as needed, and `mod.rs` imports them with `use edit::{…}` /
`use models::{…}`. Nothing becomes `pub` that was not `pub`, and the public paths
`crate::accounts_screen::{AccountsKey, AccountsScreen, Outcome, Secret, log_out_summary,
sign_in_failure, stored_key_summary}` stay as they are, so no caller outside the module changes.

Each file carries only the `use` lines it needs (clippy `-D warnings` rejects unused imports).

## Implementation Steps

1. **TextField.** Create `accounts_screen/` by `git mv rust/fontaine-tui/src/accounts_screen.rs
   rust/fontaine-tui/src/accounts_screen/mod.rs`, so history follows the bulk of the file. Add
   `text_field.rs` with `TextField`, `FieldEvent`, `edit_text` and their unit tests; declare
   `mod text_field;` in `mod.rs`.
2. **Adopt it.** Switch `Screen::{Name, BaseUrl, Key, Rename}` and `TextEdit` to a `field:
   TextField`. Rewrite `edit_key`, `map_key` (typing branch), `rename_key`, `name_key`,
   `base_url_key`, `secret_key` and the models `adding` branch to match on `FieldEvent`. Update
   `handle_paste`, `fail`, `body_as`, `field`, `footer`, `login`, `account_action` (the
   `Rename` constructor), `kind_key`, `name_key`, `edit_field` and `submit_edit` (the
   `TextEdit`/`Screen` constructors). Run
   `cargo nextest run -p fontaine-tui` while the code is still in one file.
3. **Move the tests.** Move the `mod tests` body to `accounts_screen/tests.rs`, leaving
   `#[cfg(test)] mod tests;` in `mod.rs`.
4. **Split by flow.** Move items to `list.rs`, `add.rs`, `edit.rs`, `models.rs`, `sign_in.rs`
   per the table. Extract the moved `body_as` arms into the per-flow body methods and leave
   `body_as` as the dispatch. Widen visibility only where the compiler requires it.
5. **Checks.** From `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo nextest run -p fontaine-tui`, `IMGUI_SYS_SKIP_CC=1 cargo clippy -p fontaine-tui
   --all-targets --target x86_64-pc-windows-gnu -- -D warnings`, and
   `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p fontaine-tui`.

## Files to Modify

- `rust/fontaine-tui/src/accounts_screen.rs` → `rust/fontaine-tui/src/accounts_screen/mod.rs`
- New: `rust/fontaine-tui/src/accounts_screen/{text_field,list,add,edit,models,sign_in,tests}.rs`
- `CHANGELOG.md`: a `### Changed` line for #1008

No Rust file outside `accounts_screen/` changes.

## Trade-offs

- **A free `edit_text` beside `TextField`** rather than forcing the map editor's two strings and
  the models `adding` name into `TextField`s. Those fields share one error line owned by the
  editor. Giving each its own `error` would mean either a second error slot that is never set,
  or moving the error and changing where the map editor draws it (a behavior change). Both shapes
  use the same core, so the state machine exists once.
- **`FieldEvent` returned, not callbacks.** Each handler's Enter logic needs `&mut self` (it
  calls `request`, `back_to_list`, `name_problem`). A closure passed into `TextField::key` would
  fight the borrow on `self.screen`. Returning the event and matching after the borrow ends
  avoids that.
- **Esc is part of the field's events** rather than kept in each handler's preamble. All six
  handle it, though not the same way (back to the list, or end typing), so it is reported and
  the caller chooses.
- **One `tests.rs`, not a test file per flow.** The issue asks to move the tests out. Splitting
  them across the flows too would double the diff for no gain in coverage, and the tests share
  ~15 fixtures (`dialog`, `press`, `type_text`, `open_models`, `on_work_detail`, …).
- **Flow files rather than one file per `Screen` variant.** That matches the issue (add, edit,
  models, sign-in) and keeps each file's helper types beside the handlers that use them.

## Decisions

- Implementation: the sign-in and probing body methods take only the arguments they use (`sign_in_body(width, theme)`, `probing_body(width)`), not the uniform `(width, max_rows, theme)` signature, to avoid unused-parameter warnings.
- Implementation: `is_text` is dropped; `text_field.rs` calls `typed_char` directly, since `is_text` was only a one-line alias used by the handlers that now go through `edit_text`.
- Implementation: the `Kind` body arm moved into `add_body` with the `Name` and `BaseUrl` arms, and `identity_other` stays private in `edit.rs` because only `edit.rs` calls it.

## Documentation

A `### Changed` line in `CHANGELOG.md` for #1008. No user-facing behavior changes, and `docs/architecture.md:32` names the module
`accounts_screen`, which stays the module's name.

## Testing Strategy

- The existing 58 `accounts_screen` tests move unchanged apart from imports. They pin every
  handler's behavior (validation, Esc, paste, the add/rename/edit/models/sign-in flows, AltGr input
  at `an_altgr_character_reaches_a_text_field`), so a green run shows no behavior change.
- New unit tests in `text_field.rs` for the extracted core, one per event:
  - Esc → `Cancel`, Enter → `Submit`, input untouched for both;
  - Backspace pops and clears the error, and also clears it on an empty input;
  - an accepted char is pushed and clears the error;
  - a char the `accept` filter refuses → `Ignored`, with the input and the error unchanged;
  - a Ctrl-modified letter → `Ignored` (it goes through `typed_char`, not raw `KeyCode::Char`);
  - `paste` appends and clears the error;
  - `edit_text` on a bare string returns the same events.
- The callers outside the module (`app.rs`, `setup.rs`, `linear.rs`, `ui/tests.rs`) compile
  unchanged and their tests stay green, which shows the public surface is the same.

## Open Questions

None.
