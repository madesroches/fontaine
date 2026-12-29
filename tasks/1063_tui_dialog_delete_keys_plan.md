# Consistent Delete Keys Across the TUI Dialogs Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1063

## Overview

The three editing dialogs — `/accounts` (list, fields pane, map editor, models editor), `/roles`
(list and entries draft), and the models editor's filter — use different keys for the same
gestures: `Del` resets a field, removes a map pair and removes a role entry, but does nothing in
the models editor, where a model added by hand stays in the visible list (only Space can uncheck
it); `x` removes rows in the accounts map editor and roles entries but is filter text in the
models editor and the model picker; `d` deletes the account or role only on the lists, yet in
the accounts screen it also fires while a field has focus; the three draft editors disagree
on the save key and on whether leaving a dirty draft asks first; `Delete` does nothing in the
accounts and roles dialog text fields; and the roles screen lacks the paging keys the
accounts screen has. This plan gives the dialogs one key model — `Del` removes the
selected draft row (never an entity), `d` deletes the account or role from its list only, `x`
aliases `Del` where no filter owns letters, `Enter` saves every draft, `Esc` on a dirty draft
asks — turns the accounts and roles dialog text fields into one shared field with a caret so
`Delete`, Left, Right, Home and End work, and brings the roles screen up to the accounts
screen's navigation keys. Footers and `docs/tui.md` advertise what actually works.

## Current State

Delete-family bindings as implemented today:

| Dialog / pane | Gesture | Key(s) | Confirm? | Where |
|---|---|---|---|---|
| Accounts list | remove account | `d` | y/n | `rust/fontaine-tui/src/accounts_screen/mod.rs:545`, `edit.rs:137` (fields pane reaches it too) |
| Accounts fields pane | reset key to default | `Del` | y/n | `rust/fontaine-tui/src/accounts_screen/edit.rs:138` |
| Accounts map editor | remove selected pair | `x` or `Del` | no | `edit.rs:478` |
| Accounts models editor | none | — | — | `models.rs:277-320` (Space toggles, Enter saves; `Del` and `x` fall through to `picker::edit_query`) |
| Roles list | delete role | `d` | y/n | `rust/fontaine-tui/src/roles_screen.rs:293` |
| Roles entries draft | remove selected entry | `Del` or `x` | no | `roles_screen.rs:491` |
| Model picker | none (a chooser) | — | — | `rust/fontaine-tui/src/model_picker.rs:350-370` |

The inconsistencies, each verified in the code:

1. `Del` means three things (reset a key, remove a map pair, remove a role entry) and nothing in
   the models editor; the accounts list, roles list and model picker ignore it.
2. The models editor has no delete at all: with "every model" chosen the checkboxes are ignored
   (`models.rs:293-306`), and a name added with Ctrl-A stays in the visible list forever (only
   Space can uncheck it).
3. `x` is overloaded: remove in the map editor and roles entries, filter text in the models editor
   and the model picker. The map footer advertises `x remove`, the roles entries footer
   (`roles_screen.rs:1088`) advertises only `Del remove` while `x` works there too.
4. `d` deletes the account while the fields pane has focus (`edit.rs:137` forwards every letter to
   `account_action`), and is unbound in the nested editors.
5. Esc on an unsaved draft asks to discard in the roles entries (`roles_screen.rs:236-241`) but
   drops the draft silently in the accounts map (`edit.rs:458`) and models (`models.rs:262-265`)
   editors.
6. Enter saves the map and models editors (`edit.rs:483`, `models.rs:294`); `s` saves the roles
   entries draft (`roles_screen.rs:501`).
7. Forward `Delete` is dead in every dialog text field: the accounts fields go through
   `edit_text`, which handles Backspace only
   (`rust/fontaine-tui/src/accounts_screen/text_field.rs:55-69`), while the roles
   (`roles_screen.rs:359-411`), plugins (`plugins_screen.rs:458-505`) and config
   (`config_panel.rs:267-303`) fields repeat its Backspace-only handling inline; the main input
   supports `Delete` (`rust/fontaine-tui/src/input.rs:443`). The fields are append-only with the
   caret always at the end, so `Delete` has nothing to delete until they get a caret.
8. `KeyCode::Char('x')` in both remove arms (`edit.rs:478`, `roles_screen.rs:491`) ignores
   modifiers, so Ctrl-X and Alt-X remove a row; the letter shortcuts in both screens match the bare
   `Char` too.
9. The roles screen never calls `jump_key` (no PgUp, PgDn, Home or End anywhere), while the
   accounts list, fields, kind list, map and models panes support all of them. The accounts fields
   pane's `BackTab` arm (`edit.rs:132`) is unreachable in-session: `shift+tab` is the global
   `cycle_mode` binding, which `App::handle_key` returns before any screen sees the key, so the
   arm fires only in the pre-session setup flow (`setup.rs:469`).

## Design

### 1. The key model

| Where | Selected row is | `Del` | `x` | `d` |
|---|---|---|---|---|
| Accounts list | an account | — | — | remove the account (confirm y/n) |
| Accounts fields pane | a settings key | reset the key to its default (confirm y/n) | — | — |
| Accounts map editor | a name/value pair | remove the pair | remove the pair | — |
| Accounts models editor | a model | remove the model | filter text | filter text |
| Roles list | a role | — | — | delete the role (confirm y/n) |
| Roles entries draft | an entry | remove the entry | remove the entry | — |
| Model picker | a model | — (nothing to remove) | filter text | filter text |

Three rules cover every cell:

- **`Del` removes the selected draft row**, never an entity. On the fields pane the row *is* a
  settings key, so `Del` resets it — the same thing it has always done there, after a
  confirmation because it writes the settings file. Every other `Del` edits a draft that `Enter`
  saves, so none of them asks.
- **`d` deletes the whole account or role, and only from the list.** The fields pane no longer
  forwards `d` (`edit.rs:137`): `d` joins `j` and `k` in the chars the pane consumes without
  acting. The nested editors never see it. In the models editor `d` is filter text, along with
  every other letter.
- **`x` is a synonym for `Del` only where no filter owns letters**: the accounts map editor and
  the roles entries draft. The models editor and model picker give the filter every letter.

The guarded letter actions in the accounts and roles screens — the account actions, add, remove,
delete and rename, and the confirm `y`/`n` — match `typed_char(&key) == Some(c)` (modifier-free,
AltGr as on the input), so Ctrl-X, Alt-X and Ctrl-D no longer act as the bare letter. `j`/`k`
navigation stays as it is, matching `key.code` with no modifier check.

### 2. Accounts screen

`fields_key` (`edit.rs:124-143`): the catch-all arm becomes
`KeyCode::Char(c) if !matches!(c, 'd' | 'j' | 'k') && typed_char(&key) == Some(c)`.

`map_key` (`edit.rs:403-497`):

- `KeyCode::Delete` and `KeyCode::Char('x') if typed_char(&key) == Some('x')` both remove the
  selected pair (an empty map keeps doing nothing), keeping the existing clamp of `selected`.
- `MapEdit` gains `original: Vec<(String, String)>` (the pairs it opened with, set where
  `edit_field` builds it at `edit.rs:239`) and `discard_ask: bool`. A `dirty()` method compares
  `pairs != original`.
- Esc with `typing` active still cancels typing. Esc on a clean draft goes straight back. Esc on a
  dirty draft sets `discard_ask` instead of leaving; while it is set, `y` goes back to the list,
  `n` or Esc clears it and keeps editing, and any other key is ignored (so a stray letter cannot
  open the typing prompt behind the question). `map_body` draws one warning line,
  `discard unsaved changes? y discard · n keep editing`, counted in its `fixed` total
  (`+ usize::from(edit.discard_ask)`) so the body stays within `max_rows`, and the footer shows
  `y discard · n/Esc keep editing`.
- The map footer becomes `↑↓ PgUp/PgDn select · a add · e edit · Del/x remove · Enter save · Esc
  back (asks to discard)`.

`edit.rs`'s `a` and `e`/Space arms gain the `typed_char` guard.

### 3. Models editor

`ModelsEdit` gains `original: Vec<(String, bool)>` (each item's id and checked state at open),
`original_only: bool` and `discard_ask: bool`; `dirty()` compares the items and `only` against
them. They are captured where `listed` builds the editor (`models.rs:389`).

**`Del` on a model row** (`models_key`, `models.rs:215-327`). Only a row in the `shown` range
(selection `2..shown.len() + 2`) is removable; on the two option rows and the add row `Del` does
nothing. On a model row:

1. If `only` is false — "every model" is in effect, so every item is offered — mark every item
   checked first. Deleting one row under "every model" then means "only these, all but the one
   removed" instead of flipping to an empty checked list that Enter would refuse.
2. Set `only = true` (as toggling a model on and adding a name already do) and remove the item.
3. Keep the selection at the same position, clamped to `shown.len() + 2` (so deleting the last
   match lands on the add row), and clear `error`.

When `only` is already true, deleting its last checked model leaves `only = true` with nothing
checked; that is Enter's existing `an empty list offers no model` refusal, and Space on "every
model" or re-checking a row recovers from it.

**Esc** keeps its filter-first order: a non-empty filter clears on the first Esc; the next Esc
asks to discard when the draft is dirty and leaves when it is clean. While `discard_ask` is set,
`y` leaves, `n`/Esc keeps editing, and any other key is ignored. `models_body` draws the same
warning line as the map editor, counted in its `fixed` total the same way; the footer's second
line is `type to filter · ↑↓ PgUp/PgDn select · Space toggle · Del remove · Tab checked only ·
Ctrl-A add · Enter save · Esc clear/back`, replaced by `y discard · n/Esc keep editing` while
asking.

### 4. Roles screen

- **Enter saves the entries draft**: `entries_key` maps `KeyCode::Enter` to `pick_entry` on the
  `+ add entry` row (as today) and to `save()` on an entry row; the `s` arm is deleted. An empty
  draft has no entry row, so it can only be saved with at least one entry; `save()` keeps its
  empty-list refusal as a guard, and no key reaches it, so it is kept untested.
- **`Del` / `x`** (`roles_screen.rs:491`): `x` gains the `typed_char` guard. The rest of the
  letter arms (`a`, `K`, `J`, the list's `a`/`r`/`d`, confirm `y`/`n`) too.
- **Paging**: `RolesScreen` gains `page: std::cell::Cell<usize>` (default `picker::MAX_ROWS`), set
  in `body_as` to the `room` the focused pane last drew, exactly as `AccountsScreen::page` is.
  `list_key` calls `self.selected.jump_key(&key, total, self.page.get())` and `entries_key` calls
  `draft.selected.jump_key(&key, total, self.page.get())` before their match blocks.
- Footers: the list `↑↓ PgUp/PgDn role · Tab entries · a add role · r rename · d delete · Esc
  close` (and the narrow `↑↓ PgUp/PgDn role · Enter open · …`); the entries
  `↑↓ PgUp/PgDn entry · Shift-↑↓ move · a add entry · Del/x remove · Enter save · Esc back (asks to
  discard)`; the read-only entries `↑↓ PgUp/PgDn entry · Esc back` (`roles_screen.rs:1086`).

### 5. The accounts and roles dialog text fields get a caret

Move `rust/fontaine-tui/src/accounts_screen/text_field.rs` to `rust/fontaine-tui/src/text_field.rs`
(the module is crate-private: `mod text_field;` in `lib.rs`) so the roles screen shares it. The
`/plugins` and `/config` text fields keep their own Backspace-only handling and are out of scope.
`TextField` gains `pub(crate) cursor: usize`, a **char index** (never a byte offset, so AltGr and
multi-byte text stay safe), starting at the end of the initial value so typing into a prefilled
field still appends.

`edit_text(input: &mut String, cursor: &mut usize, key, accept)` becomes the one-line editor for
the accounts and roles dialog fields:

- `Left`/`Right`/`Home`/`End` move `cursor` (clamped to the char count) and return `Ignored`, so a
  moved caret does not clear an error.
- `Backspace` deletes the char before the caret (no-op at 0); `Delete` deletes the char at the
  caret (no-op at the end). Both return `Edited` even when nothing was deleted, as Backspace does
  today, so the error line clears.
- A typed character `accept` takes is inserted at the caret and the caret advances; paste inserts
  at the caret the same way (`TextField::paste`).
- `Esc` and `Enter` keep returning `Cancel` and `Submit`.

`TextField::new(text)` puts the caret at the end; `TextField::default()` at 0.

A `caret(text, at) -> String` helper clamps `at` to `text.chars().count()` and inserts `▏` at
that char index, and each accounts and roles render site draws through it instead of appending
`▏`:

- `accounts_screen/edit.rs` `edit_body` (`:535`) and `rename_body` (`:577`), `map_body`'s typing
  block (`:97-113`) — only the active line, the value line when `typing.on_value` and the name
  line otherwise, with the inactive line drawn as plain text;
- `accounts_screen/add.rs` name (`:151`) and base URL (`:168`);
- `accounts_screen/sign_in.rs` the masked key (`:125`): `caret(&"•".repeat(n), cursor)`;
- `accounts_screen/models.rs` the adding name (`:182`);
- `roles_screen.rs` the name screen (`:708`).

For the fields that hold a bare `String` today — `MapTyping.name`/`value` and
`ModelsEdit.adding` — the cursor lives with the text as `TextField` values: `MapTyping { name:
TextField, value: TextField, … }` and `ModelsEdit.adding: Option<TextField>`. `roles_screen`'s
`Screen::Name` becomes `{ purpose, field: TextField }` with its error in `field.error`. The
`field()` echo interface (`accounts_screen/mod.rs:1000`, `roles_screen.rs` `field()`) and the
`handle_paste` paths read `.input` and paste through `TextField::paste`.

`linear::is_field_line` (`rust/fontaine-tui/src/linear.rs:183`) currently hides the field line
from the screen-reader output only when it starts with the bare prefix or ends in `▏`. A caret
mid-line ends the line with ordinary text, so the check takes the typed text too and hides a
line that starts with the bare prefix, or that carries the caret inside the text the field
holds — the ones a plain `starts_with` misses are the masked key line, which has no label in
the body, the map editor's `> name: …` and the models editor's `      name: …`. Matching the
glyph anywhere in the line instead hid every body line that carries it, a diff preview of this
very file among them. `echo_diff_after` already redraws the whole line when an edit is not an
append or an end-deletion, so mid-line edits stay correct in screen-reader mode.

## Implementation Steps

1. **Shared text field** — move `accounts_screen/text_field.rs` to `src/text_field.rs`, add
   `cursor`, `caret`, the Left/Right/Home/End/Delete keys and paste-at-caret; declare
   `mod text_field;` in `lib.rs`; update the imports in `accounts_screen/{mod,edit,models,add,
   sign_in}.rs`; fix `linear::is_field_line`; update and extend the module's own tests.
2. **Accounts screen** — `fields_key` stops routing `d`; `list_key`, `confirm_key`,
   `offer_login_key`, `fields_key` and `map_key`'s letter arms guard with `typed_char`; `map_key`
   gains the `x` guard, `Delete`, `discard_ask`; `MapEdit` gains `original` and `discard_ask`;
   `map_body` draws the discard line, counted in `fixed`; the map footer says `Del/x remove` and
   `Esc back (asks to discard)`; render `MapTyping`'s active line through `caret`, the inactive
   line as plain text.
3. **Models editor** — `ModelsEdit` gains `original`/`original_only`/`discard_ask`, `adding`
   becomes `Option<TextField>`; `models_key` gains `Del`, the discard question and the letter
   guards (the `KeyCode::Char('a') if ctrl` Ctrl-A arm already requires its modifier and stays as
   it is); `models_body` draws the discard line, counted in `fixed`, and the caret; the footer
   advertises `Del remove`.
4. **Roles screen** — `Screen::Name` holds a `TextField`; `list_key` jumps pages and guards its
   letters; `entries_key` jumps pages, saves on Enter, drops `s`, guards `x`; the
   `page` cell; the footers; the caret render.
5. **Accounts render sites** — `edit_body`, `rename_body`, `add_body`, `sign_in_body` draw through
   `caret`; `handle_paste` pastes through the fields.
6. **Tests** (below), including updating the existing tests the behavior change breaks: the
   models-typing test that assumed Esc leaves a dirty draft
   (`accounts_screen/tests.rs` `typing_filters_the_models_and_esc_clears_before_it_leaves`), the
   `MapEdit` literal in `the_map_editor_keeps_the_selected_pair_in_view`, and the roles tests
   that save with `s` or match `Screen::Name { error, .. }` (`roles_screen.rs` tests); the four
   tests outside them that press `s` on the entries pane (`tests/roles.rs:81`, `:133`,
   `:231` and `src/app/tests.rs:179`, which also asserts `RolesKey::Save`) switch to `Enter`
   because their selection is already on an entry row. In
   `a_duplicate_pick_is_refused_and_an_empty_or_unchanged_draft_does_not_save` only the
   unchanged-draft half moves from `s` to Enter; the empty-draft half (two `Delete`s then `s`)
   goes with the `s` key, since Enter on the add row it lands on opens the picker. The key loop in
   `a_role_another_layer_defines_is_read_only_and_never_saves` (`roles_screen.rs:1486`) gains
   `KeyCode::Enter` so the read-only `save()` refusal stays covered once `s` is gone.
7. **Docs** — `docs/tui.md` and the `roles_screen.rs` module doc, as listed under Documentation.

## Files to Modify

- `rust/fontaine-tui/src/text_field.rs` (moved from `accounts_screen/text_field.rs`)
- `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/src/accounts_screen/mod.rs`
- `rust/fontaine-tui/src/accounts_screen/edit.rs`
- `rust/fontaine-tui/src/accounts_screen/models.rs`
- `rust/fontaine-tui/src/accounts_screen/add.rs`
- `rust/fontaine-tui/src/accounts_screen/sign_in.rs`
- `rust/fontaine-tui/src/accounts_screen/tests.rs`
- `rust/fontaine-tui/src/roles_screen.rs`
- `rust/fontaine-tui/tests/roles.rs`
- `rust/fontaine-tui/src/app/tests.rs`
- `rust/fontaine-tui/src/linear.rs`
- `docs/tui.md`
- `CHANGELOG.md` (done by the `pr` step)

## Trade-offs

- **Enter as the one save key** vs. `s` everywhere: in the models editor the filter owns every
  letter, so no letter key can be the save key there; Enter is the only key that works in all
  three draft editors. The roles entries draft loses its `s` (and, with it, any way to reach the
  "empty draft" refusal — an empty draft has only the add row, and Enter there opens the picker).
- **`Del` removes draft rows, `d` removes entities** vs. letting `Del` delete the account or role
  on the list too: one key for "take this row out of what I am editing" and one for "remove this
  account/role from my settings", neither of which fires in the other's place. `x` stays an alias
  only where it cannot be filter text.
- **Asking before discarding in the accounts editors** vs. dropping the question from the roles
  screen too: the roles confirmation protects a draft that took several picks to build, and
  extending the protection is the change that loses nobody's work.
- **Giving the dialog text fields a caret** vs. leaving `Delete` unbound: forward Delete is
  meaningless with the caret fixed at the end, so the fields learn Left, Right, Home and End with
  it. The caret glyph is drawn where the caret is, which the screen-reader field-line check has
  to keep recognizing.
- **Guarding every letter shortcut in the two screens** vs. only the two `x` arms the issue names:
  Ctrl-D on the accounts or roles list opens the delete confirmation today for the same reason
  Ctrl-X removed a row, and the guard is one condition per arm.

## Documentation

`docs/tui.md`:

- **Managing accounts**, the key table (~`:1184-1200`): `d` is "Remove the account, after a
  confirmation; on the list only"; `Del` is "Remove the selected row: reset a set key on a field,
  remove the selected pair in the map editor, remove the selected model in the models editor";
  note `x` removes in the map editor, that the models editor's filter owns the letters (`d`, `x`)
  and that Enter saves and Esc asks to discard a changed draft. The `Tab, Shift-Tab` row
  (`:1189`) loses `Shift-Tab`, leaving `| Tab | Move between the list and the detail's fields. |`.
- **Editing a field** (~`:1204`): one sentence that every accounts and roles dialog text field
  takes Left, Right, Home and End to move the caret and Backspace and Delete to delete around
  it, typing and paste insert at the caret.
- **The models editor** (~`:1231-1243`): `Del` removes the selected model (a hand-added name is
  taken back out; under "every model" the rest become the checked list); Enter saves; Esc clears
  the filter, then asks before discarding a changed selection.
- **Managing model roles**, the key table (~`:1300-1320`): `Entries | Enter | Saves the role`
  replaces `s`; `Entries | Del, x | Removes the entry`; `PgUp, PgDn, Home, End` rows for the list
  and the entries; the prose "nothing is written until `s`" becomes
  "until Enter", and the empty-draft sentence says an empty draft cannot be saved, delete the role
  instead.
- The accounts list `PgUp, PgDn, Home, End` row (~`:1188`) stays as it is.

`rust/fontaine-tui/src/roles_screen.rs` module doc (~`:1-4`): the draft is saved with `Enter`,
not `s`.

## Testing Strategy

All of this is state-machine behavior; every check below is a unit test in `fontaine-tui`.

`rust/fontaine-tui/src/text_field.rs`:

- Left/Right/Home/End move the caret and leave the text and the error alone; typing and paste
  insert at the caret; Backspace and Delete delete around it; Delete at the end and Backspace at
  the start are no-ops that still return `Edited`; `caret("abc", 1)` is `"a▏bc"`, an index past
  the end clamps to the end, and a multi-byte and AltGr character is deleted whole.

`rust/fontaine-tui/src/accounts_screen/tests.rs`:

- `d` does nothing while the fields pane has focus (no confirmation, still on the fields); `d` on
  the list still asks (existing test); in the map editor `d` does nothing.
- `Del` in the models editor removes the selected row: a hand-added name disappears and Enter
  saves without it; under "every model" the remaining models become the checked list; on the
  option rows and the add row it does nothing.
- `x` removes a map pair, and Ctrl-X and Alt-X do not; Ctrl-D on the list does not open the remove
  confirmation.
- Esc on a dirty map draft and a dirty models draft asks; `n` keeps editing, `y` leaves; Esc on a
  clean draft leaves without asking; a non-empty models filter still clears first; Enter still
  saves both drafts; while asking, the rendered body stays within `max_rows`.
- `Delete` and Left/Right in the name, value, rename, edit, add-name and masked sign-in key
  fields: the value changes at the caret, and the rendered line carries the caret where it sits.

`rust/fontaine-tui/src/roles_screen.rs` tests:

- Enter saves on an entry row and opens the picker on the add row; `s` no longer saves; the
  empty-draft half of `a_duplicate_pick_is_refused_and_an_empty_or_unchanged_draft_does_not_save`
  is deleted with `s`, and the empty-list refusal in `save()` is kept untested.
- `Del` and `x` remove an entry; Ctrl-X does not; Ctrl-D on the list does not start a delete.
- PgUp/PgDn/Home/End move the selection in both the list and the entries.
- The name field takes Delete and the caret keys; the existing discard-confirm test stays green.
- `a_role_another_layer_defines_is_read_only_and_never_saves` presses `KeyCode::Enter` in its key
  loop too, so the read-only `save()` refusal is still exercised after `s` stops saving.
- The four `s` saves in `rust/fontaine-tui/tests/roles.rs` (`:81`, `:133`, `:231`) and
  `rust/fontaine-tui/src/app/tests.rs` (`:179`) press `Enter` instead, as their selection is
  already on an entry row.

`rust/fontaine-tui/src/linear.rs`: an extended `typing_in_a_provider_field_echoes_only_the_new_characters`
or a sibling test asserting the field line is still hidden when the caret sits mid-line, and that
a mid-line edit rewrites the line rather than backspacing.

Manual: none — the dialogs are pure state machines driven by `handle_key`, and the rendering
checks are string assertions over `body`.
