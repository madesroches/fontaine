# /accounts Models Editor: Scrolling, Paging and Filter Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/980

## Overview

The `/accounts` models editor cannot be used with a provider that lists hundreds of models
(OpenRouter). Its body ignores `max_rows`, so the overlay pins the view to the bottom of the list
and the selected row scrolls out of sight. It has no PgUp/PgDn/Home/End and no way to narrow the
list. This plan windows the editor around the selection, adds paging keys shared through
`ListCursor`, and adds a type-to-filter query like the model and resume pickers have. The same
windowing and paging go to the map editor (`model_facts`, `wires`, `context_editing`) and the
`Kind` list, and paging goes to the account list and the fields.

## Current State

All in `rust/fontaine-tui/src/accounts_screen.rs` unless noted.

- `ModelsEdit` (~line 293) holds `items: Vec<ModelItem>`, `only`, `selected: ListCursor` (0 and 1
  are the two options, then the items, then "add a name"), `adding: Option<String>`, `note`,
  `error`, `narrows`, `has_listing`.
- `models_body` (~line 510) is called from `body_as` (~line 1950) without `max_rows`. It returns
  the title, an optional note, the two options, every item, the add row and an optional error.
- `view.rs` `draw_overlay` (~line 681) scrolls a body that is too tall to its **tail**
  (`hidden = body.len() - body_area.height`), so the view stays at the bottom whatever the
  selection is. The account list, the fields and the other pickers bound themselves to `max_rows`, so this fallback never fires for them.
- `models_key` (~line 1282): Up/k and Down/j step, `a` opens the name field, Space toggles (options
  set `only`; the add row opens the name field; an item flips `on` and sets `only`), Enter saves
  `Some(checked ids)` when `only` and refuses an empty list, Esc goes back to the list.
- `map_body` (~line 444) and `map_key` (~line 1188): same problem, no `max_rows`, Up/Down only.
- `Screen::Kind` in `body_as` ignores `max_rows`; `kind_key` has Up/Down only.
- `list_body` / `short_list` window with their own start computation (selection at the bottom of
  the window); `detail_body` windows the fields. `list_key` / `fields_key` have Up/Down only.
- `picker.rs`: `ListCursor` (`step` wraps, `window_start`, `pick_key`), free `window_start`,
  `edit_query` (Backspace or a typed char edits the query and resets the cursor to 0), `MAX_ROWS`.
  `model_picker.rs` and `resume_picker.rs` filter with `edit_query` and show the query in the
  footer as `filter: <q>▏`, returning `("filter: ", query)` from `field()`.
- `body_as` stores whether the last draw was wide in `wide: Cell<bool>`; key handlers read it.
- Tests: `open_models` helper and three models-editor tests (~line 3410–3535); `text(d)` renders
  with `body(99, 20, …)`.
- Docs: `docs/tui.md` "The models editor" paragraph (~line 1209) and the `/accounts` key table
  (~line 1160).

## Design

### Paging on `ListCursor` (`picker.rs`)

```rust
/// Moves by `page` rows, clamped to the ends rather than wrapping.
pub(crate) fn page(&mut self, len: usize, page: usize, up: bool)
pub(crate) fn home(&mut self)
pub(crate) fn end(&mut self, len: usize)
/// PgUp/PgDn/Home/End; true when the key was one of them.
pub(crate) fn jump_key(&mut self, key: &KeyEvent, len: usize, page: usize) -> bool
```

An empty list leaves the cursor alone; `page` is at least 1.

The key handlers do not know the window height, so `AccountsScreen` gets `page: Cell<usize>`
next to `wide`, set by `body_as` to the item room of the last draw (the rows left for the
scrolling part once the fixed lines are counted), default `picker::MAX_ROWS`. Every screen that
handles paging reads it. `models_body`, `map_body` and the `Kind` arm return
`(Vec<Line<'static>>, usize)`, the lines and the item room they used, and `body_as` calls
`self.page.set(room)`. The `Screen::List` arm also sets it: `max_rows` minus the notice line for
`list_body` / `short_list`, minus the header line too for `detail_body`.

### Windowing helper

A private helper in `accounts_screen.rs`:

```rust
/// `room` rows of `lines` around `selected`, with "↑ N more" / "↓ N more" dim markers taking
/// a row each when rows are hidden on that side.
fn window(lines: Vec<Line<'static>>, selected: usize, room: usize, dim: Style) -> Vec<Line<'static>>
```

It does not use `picker::window_start`, which centres the selection and knows nothing about
markers; the window's shape is fixed from the selection's position instead, so no re-check is
needed. `selected` is first clamped to `n − 1` (the models editor's add row passes an
out-of-range value). With `n = lines.len()`:

- `n <= room`: all lines, no markers.
- `room == 1`: only the selected row, no markers.
- `room == 2`: the selected row followed by "↓ N more"; "↑ N more" then the selected row when it
  is the last row.
- Top, when `selected < room − 1`: items `0..room − 1`, then "↓ N more".
- Bottom, when `selected >= n − (room − 1)`: "↑ N more", then the last `room − 1` items.
- Middle, `room >= 3`: "↑ N more", then `w = room − 2` items starting at
  `selected.saturating_sub(w / 2).clamp(1, n − w − 1)`, then "↓ N more".

Invariants: the output never exceeds `room`; the selected row is always present; for `room >= 3`
a marker is shown if and only if rows are hidden on that side, with the exact hidden count (for
`room <= 2` rows above the selection may be hidden unmarked).

### Models editor

New fields on `ModelsEdit`:

- `query: String`, the filter.
- `checked_only: Option<HashSet<String>>`, toggled by Tab, to review the current selection:
  `Some` holds a snapshot of the ids of the items checked when Tab turned the view on, `None`
  shows every item. The snapshot is taken only on that Tab and dropped on the next one; Space,
  typing a filter and Backspace never refresh it, so a model unchecked in this view stays
  visible (as `[ ]`) and a second Space re-checks it. A name added by hand is inserted into the
  snapshot so it is in view.

The visible rows are computed by one method, used by both the body and the keys:

```rust
/// Indices into `items` that the filter and `checked_only` keep, in order.
fn matches(&self) -> Vec<usize>
```

It matches case-insensitively on substrings of the model id and, when `checked_only` is `Some`,
keeps only ids in the snapshot (the filter narrows within it), whatever their current `on`. The selection indexes the visible
rows: 0 and 1 are the options, then `2 + k` is `items[matches[k]]`, then the add row.

**Body** (`models_body` takes `max_rows`):

```
models · openrouter                      12 of 342   (title; "· checked only" appended when on)
the listing failed: …                                 (note, if any)
  ( ) every model the provider lists   removes `models`
> (•) only these
      ↑ 40 more
      [x] anthropic/claude-opus-5-5
      …                                               (windowed items)
      ↓ 290 more
      + add "foo"…   /  + add a name…                 (add row, fixed)
an error line                                          (if any, fixed)
```

The title, note, two options, add row and error are fixed; only the items are windowed, with
`room = max_rows.saturating_sub(fixed).max(1)` (`body_rows` in `view.rs` can hand over a
`max_rows` as small as 1, and a body squeezed below its fixed lines may exceed `max_rows`). With no match the item part is one dim line,
`no model matches "<q>"`. The add row reads `+ add "<q>"…` when the query is non-empty and is not
already the id of an item, else `+ add a name…`. The items are windowed around
`selected.saturating_sub(2)` (the helper clamps the add row's out-of-range value), so
the options show the top of the list and the add row the end.

**Footer**: two lines, as in the model picker: `filter: <q>▏`, then
`type to filter · ↑↓ PgUp/PgDn select · Space toggle · Tab checked only · Ctrl-A add · Enter save · Esc clear/cancel`.
The name-entry footer is unchanged. `field()` returns `("filter: ", query)` when not adding, so a
renderer that echoes typing shows the filter.

**Keys** (`models_key`, when not adding), following the preferred option in the issue — typing
filters straight away and the actions move off letters:

| Key | Action |
|---|---|
| Up, Down | Step, wrapping (`ListCursor::step`). `j`/`k` are no longer bound: they type. |
| PgUp, PgDn, Home, End | `ListCursor::jump_key` with `page`. |
| Space | As today on the visible row; on the add row it opens the name field, pre-filled with the query only when the add row offers it (query non-empty and not an existing id), else empty. |
| Enter on the add row | Opens the name field, pre-filled the same way (as Space and Ctrl-A do). |
| Ctrl-A | Opens the name field, pre-filled the same way. `a` no longer adds: it types. |
| Tab | Toggles `checked_only`. |
| Backspace / typed char | `picker::edit_query`; then the selection goes to the first match (2) if any, else to the add row. Space is never typed into the query (ids hold no whitespace). |
| Esc | Clears a non-empty query (selection to the first match); on an empty query, back to the list. |
| Enter elsewhere | Saves the full set of `items` with `on`, hidden or not — unchanged. |

Toggling `checked_only` also resets the selection to the first match. A name added by hand clears
the query so the new, checked item is in view, and the selection moves to it.

### Map editor

`map_body` takes `max_rows`; the pairs are windowed with the helper (title and hint line fixed
above, the typing lines and error fixed below). `map_key` gets `jump_key` with `page`. Letters stay
bound here (`a`, `e`, `x`): the maps are short and have no filter.

### Kind list, account list and fields

- The `Kind` body windows its rows with the helper; `kind_key` gets `jump_key`.
- `list_key` and `fields_key` get `jump_key` (the list's length is `rows.len() + 1`, the fields'
  `detail.fields.len()`), with the same `wanted_detail()` return as Up/Down on the list.
- `list_body` and `short_list` keep their own start computation: they already keep the selection
  in view and an existing test pins their layout (`a_long_list_keeps_the_selection_in_view`).

## Implementation Steps

1. `picker.rs`: add `page`, `home`, `end`, `jump_key` to `ListCursor`, with unit tests (clamping,
   empty list, each key, non-paging key returns false).
2. `accounts_screen.rs`: add the `page: Cell<usize>` field and the `window` helper.
3. Models editor: add `query` and `checked_only`, `matches()`, rewrite `models_body` with
   `max_rows` and the window, update `models_key`, `footer`, `field`, and set `page` in `body_as`.
   Update the existing models tests for the new keys (`a` → Ctrl-A in
   `a_failed_listing_still_opens_the_editor_…`).
4. Map editor: `map_body` with `max_rows` and the window; `jump_key` in `map_key`.
5. Kind list windowing and `jump_key`; `jump_key` in `list_key` and `fields_key`; update the
   `/accounts` footers to mention PgUp/PgDn where they list movement keys.
6. Tests (see Testing Strategy).
7. Docs: `docs/tui.md`.
8. `CHANGELOG.md`: an `[Unreleased]` → `Fixed` entry citing #980.

## Files to Modify

- `rust/fontaine-tui/src/picker.rs`
- `rust/fontaine-tui/src/accounts_screen.rs`
- `docs/tui.md`
- `CHANGELOG.md`

## Trade-offs

- **Fixing `draw_overlay` instead.** Making the overlay scroll to the selection would need it to
  know which line is selected; the account list, fields and pickers already bound themselves to
  `max_rows`, the contract the editor now follows.

## Decisions

- 2026-12-17: Enter on the models editor's `+ add` row opens the name field (as every other `+ add` row in the TUI does); Enter elsewhere saves.
- AFK: 2026-12-17: With `checked_only` on, the shown rows are a snapshot of the checked ids taken when Tab turns the view on, so a model unchecked with Space stays visible until the next Tab and a second Space undoes it instead of unchecking a different model.

## Documentation

`docs/tui.md`:
- "The models editor" paragraph: typing filters (case-insensitive substring of the id), "N of M"
  in the title, Space toggles the selected match, Tab shows only the checked models, Esc clears
  the filter before it closes, checked models the filter hides stay checked and are saved,
  Ctrl-A or the `+ add` row adds a name (pre-filled with the filter), PgUp/PgDn/Home/End move by a
  page or to an end.
- The `/accounts` key table: add PgUp, PgDn, Home, End.
- The wide `/accounts` list footer reproduced in the mockup (~line 1149): update it to match the new footer.

## Testing Strategy

Unit tests in `accounts_screen.rs` (render through `body_as` with a chosen `max_rows`) and
`picker.rs`:

- `ListCursor::page`/`home`/`end`/`jump_key`: clamping at both ends, empty list, page of 1.
- A models editor with 200 items and `max_rows = 10`: the body is at most 10 lines; after
  stepping Down past the window, after PgDn, and after End, the selected (reversed) row is in the
  body; Home brings back the first item; the "↑/↓ N more" markers show the hidden counts.
- Filtering: typing narrows the rows to the case-insensitive substring matches, the title shows
  "N of M", and the selection is on the first match; Space toggles that match; Backspace widens;
  Esc clears the query and a second Esc leaves the editor.
- Hidden checked items: check `a`, filter to `b`, check `b`, Enter saves `["a", "b", …]`.
- No match: the body says `no model matches`, the add row offers the query, Space and Enter on it
  open the name field pre-filled (Enter does not save); Enter in the field adds it checked and
  clears the query.
- `checked_only`: Tab shows only the checked items; Tab again shows all. With it on, Space
  unchecks the selected item, which stays visible with the cursor on it; a second Space
  re-checks it; typing a filter narrows within the snapshot; after Tab off and on, the unchecked
  item is gone.
- `a`, `j`, `k` type into the filter; Ctrl-A opens the name field. When the query equals an
  existing id the add row reads `+ add a name…` and the field opens empty.
- Windowing over `n = 200` lines for `room` in {1, 2, 4, 10} and selections 0, `room − 2`,
  `room − 1`, mid, `n − room`, `n − 1`: the output is at most `room`, the selected row is in it,
  and for `room >= 3` each marker is present exactly when rows are hidden on that side, with the
  exact hidden count (e.g. selection 5 of 200 at room 10 shows items 0–8 and "↓ 191 more", no "↑").
- Map editor with 50 pairs and `max_rows = 8`: the selected pair stays in view after End and
  PgUp.
- Kind list with a small `max_rows`: the selected kind is in view after End.
- List and fields: PgDn/End move the selection (clamped) and the list request for the detail is
  returned as with Down.
- The 200-item `body_as` unit test above is the one that pins #980.

## Manual Verification

The issue asks for a reproduction in real tmux with an OpenRouter-sized listing, since the overlay
scroll fallback is what hid the selection:

1. `cargo build -p fontaine` (from `rust/`).
2. `env -u TMUX tmux -L repro -f /dev/null new-session -d -s repro -x 100 -y 20 target/debug/fontaine`
   with an OpenRouter account configured; then `env -u TMUX tmux -L repro send-keys -t repro …` for
   `/accounts` Enter, select the account, `e`.
3. Send Down 30 times, PgDn, End; after each `env -u TMUX tmux -L repro capture-pane -p -t repro` shows the reversed row
   and the "N more" markers. Type `opus`: the list narrows and the title shows "N of M".

This needs a live OpenRouter key, so it is not automated (no live API in tests).
