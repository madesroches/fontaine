# Guardian Model in the Roles Dialog Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1076

## Overview

The guardian's model moves into the roles screen (`/roles`), so one dialog edits every model
assignment a session has: the six built-in roles, your own, and the guardian's single model. The
guardian row is backed by `[guardian] model` (one `<account>/<model>`, never a `[models.roles]`
list), shows the guardian-only states the dialog must keep working (unset → the validated default
or the main model, an unavailable guardian with its reason), refuses the role-only actions, and
saves through the same path `/guardian-model <arg>` saves through today. `/guardian-model` becomes
a shortcut that opens the roles screen on that row, `/config`'s `guardian.model` row opens it
there too, and the guardian's dedicated picker is retired.

## Current State

- **The guardian has its own surfaces.** `/guardian-model [<account>/<model>]`
  (`commands.rs:538`, dispatched at `ui/mod.rs:1359`) opens `Ui::open_guardian_picker`
  (`ui/commands/model.rs:292`, a `ModelPicker` with `PickerPurpose::Guardian`) or pins the guardian
  directly through `AgentRuntime::set_guardian_model` (`core/agent/models.rs:961`). The
  `guardian.model` row of `/config` carries `Edit::Picker(ModelSlot::Guardian)`
  (`core/config_catalog.rs:358-363`), which `Ui::open_config_picker`
  (`ui/commands/config.rs:35`) routes to the same picker. The guardian keeps its own `Recent` list
  in `recent_models.json` (`recent.rs:75`).
- **The roles screen is the other half.** `roles_screen.rs` is a pure state machine over
  `Vec<RoleRow>`; `RoleRow`, `DefinedIn`, `RoleChange`, `roles::rows` and `roles::check` live in
  `core/roles.rs`. The host `ui/roles.rs::save_role` checks the change, writes the user file
  (`user_config::set_role` / `rename_role`) and applies it (`AgentRuntime::roles_changed`). Two
  headings group the list (`built-in`, `yours`), then a `+ add role` pseudo-row; the cursor walks
  rows, then that pseudo-row.
- **How `[guardian] model` is resolved and validated today.** `[guardian] model` must be
  `<account>/<model>` (`core/config/validate.rs:464-470`; a role, `$main`, `$guardian_default` or a
  list is a config error). `Switcher::guardian` → `build_guardian` (`core/models.rs:1060`) parses
  the reference, requires a configured account, checks it against the account's `models` list or
  the main account's listing when either is known, and returns `GuardianModel::Unavailable`
  (never an error) for an account with no credential or a model that cannot generate text. A model
  that does not support tool calls is only discovered at adjudication
  (`guardian/guardian.rs:364`), which fails closed with that explanation. Unset, the guardian is
  the highest-ranked benchmark-validated model an account offers (`GuardianChoice::Default`), else
  the main model (`GuardianChoice::MainFallback`, the warning at `core/models.rs:1009` advises
  `[guardian] model` or `/guardian-model`).
- **Staleness precedent.** `/model` saves `[model] model` without refreshing the merged config, so
  the roles screen reads the file fresh (`user_config::user_main`, `roles::overlaid`). `/guardian-model`
  has the same problem and today no screen reads it back.

## Design

### The row

`roles::rows` keeps returning the built-in roles and the user's. A new pure function builds the
guardian's row, and `RoleRow` gains a kind so the screen can branch without guessing by name:

```rust
// core/roles.rs
pub enum RowKind { Role, Guardian }

pub struct RoleRow {
    pub name: String,
    pub kind: RowKind,
    // ... unchanged fields ...
}

// `[guardian] model`, when the user file holds it.
DefinedIn::GuardianKey          // label: "[guardian] model", read_only() == false

/// The guardian's row. `user_model` is `[guardian] model` as the user file has it, read fresh;
/// a higher scope holding the key wins and makes the row read-only.
pub fn guardian_row(config: &Config, user_model: Option<&str>) -> RoleRow
```

- Row name: **`guardian model`** — no role can have it (`valid_role_name` allows no space), so
  `RolesScreen::new`'s by-name lookup, `add_role`'s `rows.iter().position(|r| r.name == name)` and
  `defined()` need no kind-aware variants and an existing `[models.roles] guardian` role keeps
  working beside it. `/roles guardian model` and the shortcut open it by that name. `add_role`'s
  sort-insert scan considers only `RowKind::Role` rows, so a new role whose name byte-sorts before
  `guardian model` still lands after the guardian row.
- `builtin: false`, `used_for: None`, `when_undefined: Some("the highest-ranked validated guardian
  model your accounts offer, else the main model")`, `used_by`/`fallback_files` empty,
  `session_on: false`, `entries` = the winning `[guardian] model` (the merged value when a higher
  scope sets it, else the fresh user-file value), as `[..]` or empty.
- `defined_in`: a slot other than `User` on `guardian.model` → `Settings` (for `Cli`) or
  `Layer(slot)` (read-only, as a role defined elsewhere is); otherwise the fresh user-file value →
  `GuardianKey`, or `NotDefined` when the file sets none.
- The list groups rows by kind: `Guardian` → heading `session`, `builtin` → `built-in`, else
  `yours`; a heading is printed whenever it differs from the previous row's. The guardian row is
  **first**, so `/roles` opens on it and nothing else moves:

```
 session
 > guardian model   pinned   cloud/judge-b
 built-in
   main             2 entries  a/opus, b/kimi
   critique         not defined
   ...
 yours
   coding           2 entries  b/kimi, a/sonnet
   + add role
```

  State column (`state_text`): on the guardian row only (`RowKind::Guardian`), `GuardianKey` →
  `pinned` and `NotDefined` → `unset`; every role keeps today's text. Preview column: the row's
  `resolved` is set by the host to the **live** guardian's reference, so the list always says
  where the guardian runs.

### Live state the row shows

The host passes the guardian's live state into the screen beside the rows:

```rust
// roles_screen.rs
/// Where the session's guardian runs, and where that came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardianState {
    /// `<account>/<model>` the live guardian runs on.
    pub running: String,
    pub origin: GuardianOrigin,
    /// Why it cannot be asked, when it cannot.
    pub unavailable: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardianOrigin { Pinned, ValidatedDefault, MainFallback }
// labels: "pinned by `[guardian] model`", "$guardian_default",
//         "follows the main model"
```

`RolesScreen::new(rows, target, serving, guardian)` and `RolesOutcome::Rows { rows, serving,
guardian }` carry it. `ui/roles.rs` derives it from the session: `origin` is `Pinned` when the
effective pinned value (the winning `guardian.model`, higher scope included) equals `running` **or**
`runtime.models.guardian_choice == GuardianChoice::Pinned`; else `MainFallback` when the choice is
`GuardianChoice::MainFallback`; else `ValidatedDefault`. The value check also catches
`use_guardian` (a `&self` call that leaves `guardian_choice` stale but persists its pick to
`[guardian] model`). The `Pinned` label names provenance only; whether the settings file holds
the key is the row's `defined_in`/state column. `unavailable` is
`runtime.state.guardian().unavailable_reason()`.

The detail pane for the guardian row renders the generic lines with the guardian's words and adds
the live ones:

```
guardian model
defined in [guardian] model
Not defined: the highest-ranked validated guardian model your accounts offer, else the main model   (when unset)
Model
   1  cloud/judge-b    ● running
    + choose a model
Running      cloud/judge-b · pinned by `[guardian] model`
⚠ unavailable: the guardian's account `work` is not signed in                                 (when it is)
```

- Section heading `Model` instead of `Entries`; the pseudo-row reads `+ choose a model`, with
  `unset: the validated default, else the main model` when the draft is empty. No `Resolves to`,
  `Used by` or `Session` lines for this row.
- The entry note is `● running` (not `● serving`) when it equals `guardian.running`.
- The read-only warning reuses `read_only_text`, which already names the scope.

### Editing the guardian row

The existing draft machinery (`Focus::Entries`, `Draft`, discard confirmation) is reused; `Draft`
gains `kind: RowKind` so `finish` and the key handlers branch without re-reading the row.

| Key | On the guardian row |
|---|---|
| Tab, →, Enter | Opens its draft (`entries` = the pinned model or empty) |
| `a`, Enter on `+ choose a model` | `RolesKey::PickGuardian` → the host opens the model picker above the screen |
| Enter (on the entry) | `RolesKey::SaveGuardian(draft.entries.first().cloned())` when the draft differs, else `nothing changed` |
| Del, `x` | Removes the entry; saving that empty draft **unsets** `[guardian] model` |
| Shift-↑↓, `K`, `J` | Refused: status ``the guardian takes one model`` |
| Esc | Back, asking to discard a changed draft |

- A pick **replaces** the single entry (`RolesOutcome::Picked`); picking the entry already in the
  draft says `` `x` is already the guardian's model ``.
- `r` (rename) and `d` (delete) on the guardian row in the list are refused with a notice, as a
  built-in role's are: `` `guardian model` is not a role: it cannot be renamed `` / ``… cannot be
  deleted; clear its model on the row to go back to the default ``.
- A read-only row (a higher scope holds `guardian.model`) refuses `a` and save with the existing
  `read_only_text` in `draft.status`, as a read-only role does.

### Saving

`RolesKey::SaveGuardian(Option<String>)` reaches `Ui::roles_request`, which calls a new host
method that mirrors `guardian_model()`'s save path and the SDK gains one method:

```rust
// core/agent/models.rs
/// Pins the guardian to `model` and saves it as `[guardian] model`, or removes the key when
/// `None` so the guardian returns to the validated default, else the main model. An account
/// with no credential gives an unavailable guardian rather than an error.
pub async fn set_guardian_choice(&mut self, model: Option<&str>) -> Result<Switched, RuntimeError>

/// The `Some` form of `set_guardian_choice`, kept for SDK callers.
pub async fn set_guardian_model(&mut self, text: &str) -> Result<Switched, RuntimeError> {
    self.set_guardian_choice(Some(text)).await
}
```

- `Some(text)`: `guardian_for(text)` (unchanged: parse, account, offer check with the existing
  error texts), `install_guardian`, `models.guardian = Some(model)`, `guardian_choice = Pinned`,
  persist with `user_config::set_guardian_model`.
- `None`: resolve the default through the switcher — `guardian_default(main_ref, &listing)` →
  `(GuardianModel::Ready(handle), GuardianChoice::Default)`, else
  `(GuardianModel::Ready(main.guardian_scoped()), GuardianChoice::MainFallback)` — install it, set
  `models.guardian = Some(model)` and `guardian_choice` to that choice, then persist
  `user_config::clear_guardian_model(path)` (new: `set_value(path, &["guardian", "model"], None)`).
- A resolution error returns before anything is installed or written; a failed write goes into
  `Switched.persist_error`, as `set_guardian_model` does.
- The host then: emits the same notices `/guardian-model` emits today (`guardian is now <ref>
  (saved to your settings…)` / `removed `[guardian] model`…; the guardian runs on <ref>`, the
  overriding-scope clause, `guardian is now <ref>, but it is unavailable: <reason>`, the model's
  `facts_notice`), refreshes the rows and answers `RolesOutcome::Saved { name: "guardian model" }`.
  It also records the saved reference with `remember_model` (which becomes `pub(crate)`: today it
  is private to `ui/commands/model.rs`) under the guardian entry purpose, so the guardian's `Recent`
  group still learns from the dialog. `recent.rs::record`'s skip stays
  `RoleEntry`-only. A failure answers `RolesOutcome::Failed`, which the screen shows in
  `draft.status`.

### The pickers, the commands, the config panel

- **Picker.** `PickerPurpose::Guardian` is replaced by `PickerPurpose::GuardianEntry`: a draft
  entry, like `RoleEntry`. `app.rs:1756`'s `Pick(PickerPurpose::RoleEntry, entry)` arm takes both
  entry purposes and hands the pick to the roles screen under the picker; `apply_pick`
  (`ui/commands/model.rs:324`) has an empty `PickerPurpose::RoleEntry => {}` arm (`:326`), which
  takes `GuardianEntry` too. `recent.rs` maps `GuardianEntry` to the
  guardian's list — the guardian keeps its own `Recent` group, shown in this picker and written by
  the dialog's save (see Saving) and by the unavailable-guardian and usage-pause picks.
  `model_picker.rs::typed_row` applies to both entry purposes (so a deployment name can be typed),
  the `keys` footer says
  `Enter use as the guardian`, and `with_roles` is never called for the guardian (a role,
  `$main` and `$guardian_default` are not valid there). The picker's `current` is the live
  guardian's reference. The picker's header is
  `the guardian's model · running <ref>`; it has no `manage accounts…` row, as `RoleEntry` has
  none, since `/accounts` would drop the draft. `view.rs:523`'s title becomes
  `PickerPurpose::GuardianEntry => "guardian model"`.
- **`/guardian-model`.** A shortcut: no argument → `open_roles(runtime, Some("guardian model"))`;
  an argument → an error notice saying the command opens the roles dialog on the guardian and takes
  no model there. Its `Builtin` description becomes `open the roles dialog on the guardian's model`
  and its `device_refused` arm joins the `Command::Roles(_)` arm (`commands.rs:305`:
  `is a form or flow a device cannot show yet`, #907), so its refusal moves from #905 to #907 and
  its text with it. `Ui::guardian_model` and `Ui::open_guardian_picker`
  (`ui/commands/model.rs:232,292`) are removed; the `GuardianModel` command variant stays. Its
  `Builtin`'s `hint` becomes `None`, as `guardian-enable`/`guardian-disable` have.
- **`/config`.** `guardian.model` becomes `Edit::OpenRoles(Some("guardian model"))`
  (`Edit::OpenRoles` takes an `Option<&'static str>`; `models.roles` passes `None`), which flows
  through `ConfigKey::OpenRoles(Option<&'static str>)` → `SessionChange::OpenRoles(Option<&'static str>)`
  (the queue arm is `push_back(ConfigKey::OpenRoles(target))`) → `Ui::open_roles`. With the
  guardian's picker gone, `ModelSlot` has one variant and is deleted:
  `Edit::Picker(ModelSlot)` becomes `Edit::Picker` (the main model's picker),
  `ConfigKey::OpenPicker`/`SessionChange::OpenPicker` lose their payload and `open_config_picker`
  just opens the main picker. `Running.guardian_model` stays for the row's effective value.
- **Advice strings.** `core/models.rs:1009`'s hint and its readers
  (`rust/fontaine-sdk/tests/models.rs:480`, `core/agent.rs`/`accounts.rs` module comments), and
  `ui/mod.rs:808`'s `fix it with /guardian-model` advice, say
  `set `[guardian] model`, or pick one in the roles dialog (/roles)` instead of `/guardian-model`.
  `core/models.rs:533`'s `GuardianChoice::Pinned` doc comment (`` `[guardian] model` or
  `/guardian-model` named it ``) rewords to name the roles dialog instead, since the command no
  longer takes a model. Five doc comments that still describe the guardian's own picker reword to
  drop it: `core/config_catalog.rs:37` (`Edit::Picker` now opens only the main model's picker),
  `core/agent/models.rs:492` and `core/models.rs:1233` (`/model` and the roles dialog's guardian
  picker), `model_picker.rs:1` (the module doc) and `app.rs:513` (`App::models`).
  `transcript/tests.rs`'s fixture hardcodes its own hint and pins nothing from the SDK; refreshing
  its text to match is optional.

## Implementation Steps

1. **SDK: the row.** `core/roles.rs`: add `RowKind`, `RoleRow.kind`, `DefinedIn::GuardianKey`
   (label and `read_only`), `roles::guardian_row`; set `kind: RowKind::Role` in `rows()`'s `row`
   closure. `core/user_config.rs`: add `user_guardian_model(path) -> io::Result<Option<String>>`
   and `clear_guardian_model(path) -> io::Result<bool>`.
2. **SDK: the setter.** `core/agent/models.rs`: add `set_guardian_choice`, make
   `set_guardian_model` delegate. Update the hint at `core/models.rs:1009`, the
   `GuardianChoice::Pinned` doc comment at `:533`, the `Switcher` doc comment at `:1233` and the
   `model_listings` doc comment at `core/agent/models.rs:492`.
3. **TUI screen.** `roles_screen.rs`: `GuardianState`/`GuardianOrigin`, `GuardianState` in
   `new`/`Rows`, `RolesKey::{PickGuardian, SaveGuardian}`, `Draft.kind`, the guardian branch in
   `list_key`/`start_rename`/`start_delete`/`entries_key`/`pick_entry`/`save`/`finish`,
   `add_role`'s sort-insert scan filtered to `RowKind::Role` rows,
   the group-heading logic in `list` (the `yours` heading is still printed above `+ add role` when
   the user has no roles of their own), the guardian's `detail` and `state_text`/`footer` wording;
   `kind: RowKind::Role` in the `RoleRow` literals at `:406` (`add_role`) and `:1172`, and
   `RolesOutcome::Rows` at `:1560`.
4. **TUI host.** `ui/roles.rs`: build the guardian row plus the fresh user-file value in
   `role_rows`, derive `GuardianState`, add `pick_guardian_entry` (beside `pick_role_entry`) and
   `RolesKey::PickGuardian` → it, and
   `RolesKey::SaveGuardian` → `set_guardian_choice` + notices + `remember_model` + refresh;
   `RolesOutcome::Rows` at `:112` gains the
   guardian state, the `RoleRow` literal at `:260` gains `kind: RowKind::Role`; `entry_roles`
   filters to `RowKind::Role` rows so the guardian row never enters the role-entry picker's roles
   group. `model_picker.rs`: `GuardianEntry`, typed row and footer, the module doc at `:1`, the
   `PickerPurpose::Guardian` test at `:743`; `recent.rs`; `view.rs:522`.
5. **TUI commands and config.** `ui/mod.rs:1359` dispatch, `ui/mod.rs:1676-1678` (`drain_deferred`
   forwards `ConfigKey::OpenRoles(target)`'s target to `open_roles`),
   `commands.rs` description and device refusal (the `Command::Roles(_)` arm at `:305`),
   `ui/commands/model.rs` (remove `guardian_model`/`open_guardian_picker`, `apply_pick`'s empty
   `RoleEntry` arm at `:326`, `remember_model` to `pub(crate)`), `core/config_catalog.rs`
   (`Edit::OpenRoles(Option<..>)`, `Edit::Picker` without `ModelSlot` and its doc comment at
   `:37`, the `guardian.model` row),
   `config_panel.rs`, `ui/commands/config.rs`, `ui/actions.rs`, `app.rs`
   (`SessionChange::OpenRoles(Option<&'static str>)`, `SessionChange::OpenPicker`, the
   `App::models` doc comment at `:513`),
   `app/tests.rs:144`'s `RoleRow` literal and `ui/tests.rs:1443-1494`'s `ModelSlot` /
   `ConfigKey::OpenPicker` assertions.
6. **Tests** (see below), then `docs/` (see below).

## Files to Modify

- `rust/fontaine-sdk/src/core/roles.rs`, `core/user_config.rs`, `core/agent/models.rs`,
  `core/models.rs`, `core/config_catalog.rs`, `core/agent.rs` (comment), `core/accounts.rs`
  (comment).
- `rust/fontaine-tui/src/roles_screen.rs`, `ui/roles.rs`, `model_picker.rs`, `recent.rs`,
  `view.rs`, `app.rs`, `overlays.rs` (only if `Layer::Roles` changes), `commands.rs`, `ui/mod.rs`,
  `ui/actions.rs`, `ui/commands/model.rs`, `ui/commands/config.rs`, `config_panel.rs`,
  `app/tests.rs`, `commands/tests.rs`, `commands/device_tests.rs`, `ui/tests.rs`,
  `transcript/tests.rs`.
- `rust/fontaine-tui/tests/roles.rs`, `tests/tui.rs`.
- `rust/fontaine-sdk/tests/models.rs`, `tests/roles_runtime.rs`, maybe `tests/config.rs`.
- `docs/tui.md`, `docs/guardian.md`, `docs/configuration.md`, `docs/remote.md`,
  `docs/claude-subscription.md`, `docs/index.md`; `tasks/fontaine_harness_plan.md` (Decisions);
  `CHANGELOG.md` (by the `pr` stage).

## Trade-offs

- **The guardian's row is in the roles screen rather than a row of the config panel.** The issue
  asks for one place to edit every model assignment; the config panel's plain rows stay read-only
  for guardian keys, as they are for its other permission-affecting rows, and `guardian.model`
  hands over to the screen.
- **`/guardian-model` kept as a shortcut instead of removed.** The command stays discoverable in
  the slash menu and in muscle memory, and the diff stays in the picker and the dialog; the
  argument form goes, since it would otherwise be a second way to set the same key.
- **Reordering is refused rather than hidden.** A one-entry list has nothing to reorder, and the
  notice is cheaper to explain than a key that silently does nothing.

## Documentation

- `docs/tui.md`: the `/roles [<role>]` and `/guardian-model` rows of the slash table
  (`:883`, `:904`); the model picker's `Recent` sentence (`:1067`) and the two `/guardian-model`
  paragraphs (`:1105`, `:1109`); the settings-panel table row for `guardian.model` (`:1171`);
  "Managing model roles" (`:1357` onwards): the `session` group, the row's states (pinned, unset →
  `$guardian_default` or the main model, unavailable with its reason, read-only when a higher scope
  holds the key), its keys, and what a save writes and does to the session.
- `docs/guardian.md`: "Choosing the guardian model" — how to change it now (`:900`) and the
  after-change notice (`:924`).
- `docs/configuration.md`: the no-guardian warning's advice (`:354`), which command writes
  `[guardian] model` (`:920`), and the `recent_models.json` row (`:50`), reworded to name the roles
  dialog (with the unavailable-guardian and usage-pause picks) as what fills the guardian's list.
- `docs/remote.md`: the device-refusal table — the `/model, /guardian-model` row (`:313`) keeps
  only `/model` under #905, and `/guardian-model` moves to the #907 "form or flow" row (`:316`).
- `docs/index.md` (`:46`) and `docs/claude-subscription.md` (`:96`), which mention
  `/guardian-model`, follow the shortcut and the new notice text.
- `tasks/fontaine_harness_plan.md` (`## Decisions`): in `### Guardian`, a dated line that the
  guardian's model is picked in the roles dialog and its dedicated picker and `ModelSlot` are
  retired; in `### TUI`, dated lines that `/roles` edits `[guardian] model` beside
  `[models.roles]`, that `/guardian-model` is a shortcut opening the roles dialog on the guardian
  row and takes no model argument, and that its device refusal moves from #905 to #907. They
  supersede the `[models.roles]`-only clause of `:1533` (2026-12-15, #955), the `/guardian-model`
  clause of `:1388` (2026-10-21, user) and the "`/guardian-model` stays refused until #905" clause
  of `:1530` (2026-12-08, #903), and amend `:1202` (2026-11-08, #515), whose surface list names
  `/guardian-model` where the roles dialog's guardian picker now sits.

## Testing Strategy

Unit tests, the tier for all of this: the row, the states, the refused keys and the save request
are reachable by calling `roles::guardian_row` and `RolesScreen` with constructed inputs.

- `core/roles.rs`: `guardian_row` for unset, user-file pinned, `--settings` and a project-local
  scope; `DefinedIn::GuardianKey`'s label and `read_only`; the existing `rows` tests keep their
  order (the guardian row is not in `rows`).
- `roles_screen.rs`: the `session` heading at wide and narrow widths and the row's state/preview
  text; the `yours` heading above `+ add role` when the user has no roles of their own; `unset` vs
  `pinned`; the detail's `Running` line for each origin and the `⚠ unavailable:` line; `r` and `d`
  refused; reorder refused; adding a role named before `guardian model` leaves the guardian row
  first; a pick replaces the single entry; Del then Enter asks for
  `SaveGuardian(None)`; an unchanged draft does not save; a read-only row refuses `a` and save.
- `ui/roles.rs`: the guardian state derived from the session (pinned, default, main fallback,
  unavailable) — the pure parts of that helper.
- `fontaine-tui/tests/roles.rs` (the whole interface, `wiremock`): open `/roles`, Tab onto the
  guardian row, `a`, pick a model from the picker, Enter → the notice, `[guardian] model` in the
  user file, and the guardian running on it (`/status`); then Del + Enter → the key is gone from the
  file and the notice names what the guardian runs on now. Update the existing tests' cursor counts.
- `fontaine-tui/tests/tui.rs`: `guardian_model_pins_the_guardian_and_saves_the_choice`,
  `guardian_model_lists_accounts_without_a_models_setting` and
  `picking_the_current_guardian_saves_it` (`:711`, `:1531`, `:743`) rewritten against
  the dialog and the shortcut; a test that `/guardian-model a/b` is refused with the pointer.
- `fontaine-sdk/tests/roles_runtime.rs`: `set_guardian_choice(None)` removes the key and installs
  the validated default (or the main fallback), and `Some(bad-reference)` / `Some(unknown account)`
  / `Some(model the account does not offer)` leave the file and the session untouched.
- `fontaine-sdk/tests/models.rs`: `:480`'s hint assertion follows the new advice.
- `config_panel.rs`: `guardian.model` asks for `ConfigKey::OpenRoles(Some("guardian model"))`
  (`:743-746`), `model.model` for `ConfigKey::OpenPicker` (`:726-741`).

## Open Questions

- **Whether to give the emptied guardian draft a reachable save binding.** The plan unsets
  `[guardian] model` by saving the empty draft, but in `roles_screen.rs::entries_key` the only
  save is `KeyCode::Enter => self.save()`, shadowed by the earlier
  `KeyCode::Enter if draft.selected.get() == draft.entries.len() => self.pick_entry()` arm
  (`:489-492`); the `_ if removing` arm (`:493-501`) clamps `selected` to the empty list's 0 and
  `ListCursor` cannot move off index 0, so `RolesKey::SaveGuardian(None)` has no producer as
  written. Choice: apply the fix — define Enter on the empty draft's `+ choose a model` row as the
  unset save (reword the `a`, `Enter on + choose a model` key row and the footer) or add a distinct
  key named in the table, rewrite the two test lines (`roles_screen.rs`'s "Del then Enter asks for
  `SaveGuardian(None)`" and `fontaine-tui/tests/roles.rs`'s "Del + Enter → the key is gone"), and
  note that `save()`'s "a role names at least one model" guard does not apply to the guardian row —
  or leave the plan's key table and tests as they are.
