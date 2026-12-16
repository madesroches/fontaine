# Edit Model Roles from the TUI (`/roles`) Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/955

## Overview

Model roles (`[models.roles]`) can be changed today only by hand-editing the user settings file
and restarting. This plan adds a `/roles` screen, also opened from the `/config` `models.roles`
row. It lists the six built-in roles and the user's own roles. On the screen the user can add,
delete and rename a role, and add, remove and reorder a role's entries. Entries are picked from
the model picker, which also offers role names and `$main`.

Every save works in three steps:

1. It is validated the way a config load would validate it.
2. It is written to the user file by the format-preserving editor.
3. It is applied to the running session: the shared chains, the main chain when the session runs
   on the edited role, the agent types, the `advisor` tool, and the role listings in the `agent`
   and `models` tools.

## Current State

- **Roles.** `rust/fontaine-sdk/src/core/model_roles.rs`:
  - `Roles::from_config` (`:37`) folds `[model] model` into `main`, then checks names, empty
    lists, unknown accounts and cycles (naming the path), and flattens nested roles.
  - `Roles::describe` (`:87`) produces the per-role listing.
  - `RoleChains` (`:400`) is a private `Mutex<BTreeMap<String, Arc<ModelChain>>>` that is filled
    lazily. Each `ModelChain` holds its active entry in an `AtomicUsize`.
- **Loading.**
  - `Config.roles: BTreeMap<String, Vec<String>>`, `Config.model` and `main_source: MainSource`
    (`Unset | ModelKeyString | ModelKeyList | Role`) are at `core/config.rs:390-394`.
  - A layer replaces a whole role (`merged.rs:990`).
  - `main_source` (`config/load.rs:643`) refuses `[model] model` and `[models.roles] main` in one
    file.
  - `post_merge_checks` (`load.rs:612-633`) runs `Roles::from_config`, then checks each
    `[agents.types.*] model` that names a role or list.
  - User-file agent files are checked at session build (`agent/setup.rs:321-326`,
    `check_type_roles` `:415`). A project or plugin agent file that names an undefined role only
    warns and runs on the session model (`:356-377`).
  - `Config.sources["models.roles.<name>"]` holds the winning slot for each role, highest slot
    first. `models` is user-or-`--settings` only (`config_scope.rs:187`). `model` and `agents` are
    `user_trust`, so a trusted project-local file may set `[model] model`.
- **Writing.** `rust/fontaine-sdk/src/core/user_config.rs`:
  - `set_value` / `set_values` (`:121`, `:128`): `None` removes a key and prunes the tables the
    removal empties.
  - `set_table` (`:169`).
  - All of them validate only the per-file shape (`validate_settings(.., Column::User)`). That
    covers role names and entry syntax. It does not cover cycles, unknown roles or accounts, or
    agent types.
  - `main_model_shape` (`:80`) tells a `main` role, a `[model] model` list and anything else
    apart.
  - `rename_account` (`:417`) is the precedent for rewriting references inside one `toml_edit`
    document. It also shows the `KeyPath`/`keys_naming` scan (`:263-283`), which matches only
    `<account>/` references.
- **Live session.** `rust/fontaine-sdk/src/core/agent/models.rs`:
  - `account_renamed` (`:767`) rebuilds `Roles`, makes fresh `RoleChains`, installs them with
    `Switcher::set_roles` (`models.rs:1295`) and in `setup.roles` / `setup.role_chains`, and then
    rebuilds the agent types (`move_guardian_and_types`, `:725-761`). When a role changed it also
    calls `self.rebuild()`.
  - Subagents read roles through the switcher (`child_runner.rs:417`, `roles_and_chains`). A
    running child keeps the `ModelChain` Arc it holds.
  - Fixed at build: the `agent` and `models` tools store `roles.describe()` as a `String`
    (`agent/build.rs:354`, `:383`). `advisor_tool` (`build.rs:202`) exists only when the
    `advisor` role is defined.
  - `AgentRuntime::rebuild` (`agent.rs:536`) re-runs `extension_tools`, so a rebuild refreshes
    all three.
  - Compaction, critique, setup and `fallback` look the role up on every use (`role_chain`,
    `:301`).
  - `switch_main_model` / `main_choice_persistence` (`:192`, `:242`) switch the current session,
    and refuse to overwrite a `main` role or a `[model] model` list.
- **Account-side precedent.** `accounts::check_roles_survive` (`core/accounts.rs:394`) and
  `rename` / `Dangling` with `won_outside_user_file` (`:858`) and `user_agent_models` (`:895`).
  No helper finds references to a *role*.
- **TUI.**
  - `accounts_screen.rs` is a pure state machine of about 2,500 lines. It has two panes at 100
    columns or more and a list → detail flow when narrower or in linear mode (`WIDE_MIN`, `:48`).
    Requests go out as `AccountsKey` and results come back as `Outcome`. It handles read-only
    `--settings` rows and confirmations.
  - Its host is `ui/accounts.rs`. Wiring:
    - `Command::Accounts` (`commands.rs:50`, `BUILTINS` `:364`, `device_refused` `:299`);
    - `Action::OpenAccounts` / `ConfigKey::OpenAccounts` (`app.rs:130`, `:1679`,
      `config_panel.rs:25-56`, `:229`);
    - `ui/actions.rs:39-70`, `ui/mod.rs:1497`, `:1744`;
    - `view.rs:375`, `:469`.
  - The `/config` row `row!("models.roles", Map, |c, _| names(c.roles.keys()))`
    (`config_catalog.rs:376`) is read-only. `Edit::OpenAccounts` (`:32-41`) is the hand-off
    precedent.
  - The model picker (`model_picker.rs`) lists only `<account>/<model>`. A pick always goes to
    `/model` or `/guardian-model` (`PickerPurpose { Main, Guardian }`, `:15`), and it cannot hand
    a choice back to another screen.
- **Docs.**
  - `docs/configuration.md:658-702` covers `[models.roles]` (built-in table `:680-688`, rules
    `:690-697`).
  - In `docs/tui.md`, the Settings panel is at `:1045-1121` ("Fourteen rows can be changed",
    `:1079`; table `:1086-1102`), and Managing accounts is at `:1123`.
  - Precedent plans: `tasks/completed/918_accounts_screen_plan.md` and `config_panel_plan.md`.

## Design

### Overview

```
 /roles [role]          /config models.roles row (Edit::OpenRoles)
        └──────────┬──────────┘
            RolesScreen (fontaine-tui, pure state machine)
                   │ RolesKey requests        ▲ RolesOutcome
            ui/roles.rs (in session only)
                   │
   fontaine_sdk::core::roles  ── rows / detail / check / save / rename / references (new)
                   │                          │
          user_config::set_role / rename_role (new)
                   │
   AgentRuntime::roles_changed(RoleChange) (new) → install roles, rebase chains,
                    main chain, agent types, rebuild (advisor tool, role listings)
```

### 1. One change type (`fontaine-sdk/src/core/roles.rs`, new)

```rust
pub enum RoleChange {
    Set { name: String, entries: Vec<String> },   // add or replace a role
    Remove { name: String },
    Rename { from: String, to: String },          // rewrites every user-file reference
}

impl RoleChange {
    /// Applies the change to a merged Config: `config.roles`, and for `main`, `config.model` /
    /// `main_source` as the user file holds it. Pure; no I/O.
    pub fn apply(&self, config: &mut Config);
}
```

`RoleChange::apply` is the single place a change is defined. It is used three times: to validate
the change, to update the runtime's `Config`, and to update the shared `Switcher`'s config copy.
For `main`, `apply` writes `config.model` and `main_source` when the main model comes from
`[model] model` (`ModelKeyString | ModelKeyList`) or from neither key (`Unset`): `ModelKeyString`
for one entry, `ModelKeyList` for more. Otherwise (`Role`) it writes `roles["main"]`. This is the
same rule as `user_config::set_role` (§2). A `Rename` also rewrites the role names in the other
roles' entries, in `config.model` and in `config.agents.types[*].model`, so the check below
sees what `rename_role` leaves in the file.

`apply` keeps `Config.sources` in step, as `rename_in_config` (`accounts.rs:757-769`) does: it
adds, moves or drops the `models.roles.<name>` entry (`Slot::User`) for `Set`, `Rename` and
`Remove`. For `main` written to `[model] model`, it updates `sources["model.model"]` instead,
which is what the loader reads.

**Checking a change** (`roles::check(config, user_main, agent_types, change) -> Result<Roles,
RolesError>`):

Every step works on a clone of the config with the user file's main model overlaid. `/model`
saves `[model] model` to the file but not to `config.model` / `main_source`, so the merged value
can be stale. `user_main` (`UserMain`, read by the host, §5) holds the file's `[model] model`
and `main_model_shape`. Unless the file sets `[models.roles] main` or a layer above the user file
wins `model.model`, the overlay sets `config.model`, `main_source` and `sources["model.model"]`
(`Slot::User`) from the file.

1. Refuse a role that a layer other than the user file wins:
   - `sources["models.roles.<name>"].first()` is `Some(slot)` with `slot` not `Slot::User`, or
     for `main` the winner of `model.model` / `models.roles.main` is such a slot;
   - the refusal reads "defined in --settings; edit it there" or "set by project-local
     settings".
   - A role with no `first()` is not defined; one added in this session has `Slot::User` and
     passes.
2. Refuse a `Remove` or `Rename` of `main`, and a `Rename` to `main`. Without `main` the next
   start exits with code 2 unless `--model` is given, and renaming `main` changes what it
   means.
3. For a `Remove`, run `references` (below) and return `RolesError::Referenced { keys }`
   listing every config entry and every `UserFile` agent file that names the role. This comes
   before the load rules so the screen gets the list, not a single `Invalid`.
4. Refuse a `Rename` whose `to` is already defined, counting `main` from `[model] model`. It
   would overwrite that role, or put a second `main` beside `[model] model`, a load error.
5. For a `Rename`, return `RolesError::Referenced { keys }` (with "edit them by hand first")
   naming the keys `rename_role` cannot rewrite:
   - any key naming `from` that is won outside the user file, decided by
     `won_outside_user_file` (private in `accounts.rs`, made `pub(crate)`) from
     `Config.sources`: a `models.roles.*` entry, `model.model` or `agents.types.*.model` whose
     first slot is not `Slot::User`. `apply` rewrites names in every merged layer but
     `rename_role` rewrites only the user file, so the next load would fail on the old name;
   - any `UserFile` agent file naming `from` (markdown, never rewritten), as
     `accounts::rename_with` does for user-file agents (`accounts.rs:946-959`).
6. Apply the change to the overlaid clone.
7. Run `check_roles(&config)`, extracted from `post_merge_checks` (`load.rs:623-633`) so that
   load and the editor share one rule set. It runs `Roles::from_config`, then the
   `[agents.types.*] model` check.
8. Call `roles.entries_of` on the model of each raw user-file agent type from
   `runtime.extensions().agent_types`, since a `UserFile` agent naming an undefined role stops
   the next start (only a `Set` can reach this, as `Remove` and `Rename` are caught by steps 3
   and 5). A failure maps to `ConfigError::model(...)`, as `post_merge_checks` does, so
   it lands in `RolesError::Invalid`. `runtime.agent_types()` is not used: it drops shadowed
   types and clears roles that are undefined.
9. Refuse the removal of any role the running session's main chain is on
   (`models.main_chain.role`), with "the session runs on `<role>`; switch with `/model`
   first". The runtime adds this test (`AgentRuntime::check_role_change`), because the pure
   check has no session.

The result is the validated `Roles`, which the save installs, so validation runs once.

**References** (`roles::references(config, agent_types, name) -> References`): this is the new
reverse lookup the issue asks for. It returns:

- `config.roles` entries naming the role (or `$main` / `main` for `main`), each with the slot it
  comes from;
- `[model] model` entries naming it, with their slot;
- `[agents.types.*] model` entries naming it, with their slot;
- agent files naming it, with their `TypeOrigin`, read from `runtime.extensions().agent_types`
  (the raw types, as `ui/accounts.rs:728` does), not the built `agent_types()`.

It uses `ModelSpec::parse` / `from_entries` with `Named` / `List` matching, never text matching.
The detail pane's "Used by" line comes from it, and so do these rules:

- **Remove** is refused as in `roles::check` step 3. Project and plugin agent files that name
  it do not block. The confirmation names them and says they will run on the session model,
  which is their documented fallback (`setup.rs:356-377`).
- **Rename** rewrites the user-file references (§2) and is refused as in `roles::check` step 5.
  Project and plugin agent files are warned about, as for Remove.
- Renaming a role *to* a built-in name (for example `advisor`) is allowed, since it is just
  defining that role. The confirmation says what defining it does.

`RolesError` (`NotInUserFile { by }`, `Referenced { keys }`, `Invalid(ConfigError)`,
`Io { context, source }`) keeps causes as `source()`. The screen dispatches only on
`Referenced`, to draw the list. The rest render through `error_chain::chain`.

**Rows and detail** (`roles::rows(config, user_main, agent_types, main_chain_role) ->
Vec<RoleRow>`, with the same overlay, the raw agent types and the role the main chain is on, if
any, so the `main` row shows what the file holds):

- The six built-in names come first, always listed, in the order of the documented table. Each
  carries its "used for" text and its "when not defined" text, taken from one
  `BUILTIN_ROLES: &[(&str, &str, &str)]` table next to the `*_ROLE` constants in
  `model_roles.rs`.
- The user's roles follow, sorted.
- Each row carries its raw entries (as written: `sonnet`, `$main`, `a/m`), its resolved models
  (the flattened list), `defined_in` (user file, `--settings`, project-local for `main`, or not
  defined), and its used by (the `References`).

### 2. Writing (`fontaine-sdk/src/core/user_config.rs`)

```rust
/// Sets role `name` to `entries`, or removes it with `None`, in the user file. `main` goes to the
/// key the file already uses.
pub fn set_role(path: &Path, name: &str, entries: Option<&[String]>) -> io::Result<()>;
/// Renames role `from` to `to` and rewrites every user-file reference to it: other roles'
/// entries, `[model] model` and `[agents.types.*] model`, keeping comments and layout. Returns the rewritten keys.
pub fn rename_role(path: &Path, from: &str, to: &str) -> io::Result<Vec<String>>;
```

- **The key for `main`.** `main_model_shape` picks it:
  - for `Role`, write `models.roles.main`;
  - otherwise write `[model] model`: a string for one entry, an array for more.

  This never writes a second key next to the existing one, which would be a load error. When
  neither key is set, it writes `[model] model`, the key `/model` writes, so a later `/model` can
  still save a single choice.
- **Other roles** are written under `["models", "roles", name]` through `set_values`, which
  prunes an emptied `[models.roles]` table on the last removal.
- **`rename_role`** works like `rename_account`. It moves the key and keeps its decor. It walks
  `[models.roles].*`, `[model] model` and `[agents.types.*] model` (string or array) and rewrites only an entry
  equal to `from`. It validates the whole document once, then writes atomically once.

The per-file shape validation still runs inside these writers. The semantic check (§1) runs
before them, on the merged config with the user file's main model overlaid.

### 3. Live session (`fontaine-sdk/src/core/agent/models.rs`)

```rust
/// Whether the change may be saved in this session: `roles::check`, plus the session's own
/// refusals (removing the role the main chain is on).
pub fn check_role_change(&self, user_main: &UserMain, change: &RoleChange)
    -> Result<Roles, RolesError>;
/// Brings the session in line with a saved role change.
pub async fn roles_changed(&mut self, change: &RoleChange, roles: Roles) -> RolesEffect;

pub struct RolesEffect {
    pub main_switched: Option<ModelRef>,   // the main chain moved and its serving entry changed
    pub main_error: Option<String>,
    pub guardian_followed: bool,           // a main-fallback guardian moved with the main chain
    pub advisor: Option<bool>,             // the advisor tool appeared (true) or went (false)
    pub running_subagents: usize,          // children that keep the list they started with
}
```

**Shared step, extracted from `account_renamed`:**
`install_roles(&mut self, roles: Roles, chains: RoleChains)` installs the chains in the
`Switcher` and in `setup.roles` / `setup.role_chains`. `account_renamed` calls it in place of
its inline block, passing `RoleChains::default()`; `roles_changed` passes `rebased(..)`.

**`roles_changed`, in order:**

1. `change.apply(&mut self.config)`. The same change goes to the shared `Switcher`'s config copy
   under its write lock, as `account_renamed` does.
2. `install_roles(roles, chains)`. The new chains are rebased (below), so a role whose serving
   entry survives the edit stays on it.
3. **The main chain.** When `models.main_chain.role` is `Some(r)` and the new flattened list for
   `r` differs from `main_chain.entries`, or `r` was renamed, a new chain is built for `r` (for
   a rename, for the new name):
   - If the serving reference is still in the list, the chain is installed settled on that entry
     and the handle is kept, with no client rebuild. `self.models.main_chain` is set, and the
     new chain is written into the shared `MainModel` behind `self.main` as `account_renamed`
     does, so subagents on `$main` read the edited list.
   - Otherwise `install_main_chain(r)` moves to the first entry and rebuilds the agent. The new
     reference is reported in `main_switched`.

   An inline `--model a/b,c/d` chain (`role: None`) is left alone.
4. Rebuild the agent types (`rebuild_agent_types`, extracted from `move_guardian_and_types` and
   shared with it).
5. Call `self.rebuild()`, unless step 3 already rebuilt. This re-runs `extension_tools`, which
   adds or drops the `advisor` tool and re-snapshots the role listings of the `agent` and
   `models` tools. `advisor` is set when the role went from defined to undefined, or the
   reverse.
6. Set `running_subagents` from `state.agents().running_ids()`.

A guardian on the main-model fallback follows the main chain, as on `/model`, because
`install_main_chain` re-installs it (`install_handle`); `guardian_followed` reports it. A pinned
or validated guardian and the composition are untouched: roles never apply to them.

**Rebased chains** (`model_roles.rs`):
`RoleChains::rebased(&self, roles: &Roles, change: &RoleChange) -> RoleChains` copies, for each
role chain the old set has created, the active reference into the new chain at that reference's
new index, when the new list still has it. For a `Rename`, the chain under `from` carries over
to `to`; `roles_changed` passes the change. `account_renamed` keeps
`RoleChains::default()`: a rename changes every reference on the account, so nothing carries
over.

**Running subagents** keep the `ModelChain` they started with, as they already do on an account
rename. A save is not refused while they run. Unlike an account edit, the old list still names
live clients on valid endpoints.

### 4. The screen (`fontaine-tui/src/roles_screen.rs`, new)

This is a pure state machine in the shape of `AccountsScreen`: keys and `RolesOutcome` go in,
`RolesKey` comes out, and it does no I/O. Mockup option A shows the layout: the role list on the
left (33 columns) and the selected role on the right, at `WIDE_MIN` (100) columns or more. In
narrow and linear mode it is a list → detail flow, with the selected row and the focused entry
announced through the existing `OverlayEcho` / `field()` path.

**The list.**

- Two headings, `built-in` and `yours`.
- Each row shows the name and its entry count, "not defined", or the layer that owns it
  (`--settings`, project-local).
- The last row is `+ add role`.

**The detail.**

- A header line: the name, the built-in's "used for", and where it is defined (`[model] model`,
  `[models.roles] main`, user file, `--settings`).
- The entries, numbered, with a role entry annotated with what it splices and the serving entry
  marked when the session's main chain is on the role.
- `Resolves to`: the flattened list.
- `Used by`: the references.
- For an undefined built-in, its "when not defined" text and `+ add entry` (defines the role).

**Keys.**

- **List focus:**
  - ↑↓ moves between roles;
  - Tab / → / Enter (narrow) focuses the entries;
  - `a` adds a role: a name field checked live with `valid_role_name`, rejecting a name already
    defined;
  - `r` renames a user role (built-in roles are not renamable): a name field checked live like
    `a`, rejecting a name already defined or `main`, then a confirmation listing the keys to
    rewrite;
  - `d` deletes a role, with a confirmation naming what will fall back;
  - Esc closes the screen.
- **Entries focus:** this edits a *draft*.
  - ↑↓ moves between entries;
  - Shift-↑↓ (and `K`/`J`) moves the entry;
  - `a` or Enter on `+ add entry` opens the picker;
  - Del removes the entry;
  - `s` saves;
  - Esc goes back, and asks "discard changes to `coding`?" when the draft differs.
  - Saving an empty draft is refused. Deleting is the explicit `d`.
- **Read-only roles** draw dimmed, with "defined in --settings; edit it there". Only navigation
  works.

**The picker as a sub-picker.**

- `PickerPurpose` gains a unit variant `RoleEntry`, so it keeps `Copy`. The roles host opens the
  picker with it, above the roles screen, which stays open.
- `ModelPicker::with_roles(roles: Vec<(String, String)>)` adds a `Roles` group first. The host
  passes the list already filtered: `$main` when `main` is defined and is not the role being
  edited, then every role except the one being edited, each labelled with its flattened list.
  Cycles are not pre-filtered: the save's check names the cycle.
- `ui/roles.rs` opens the picker itself with `PickerPurpose::RoleEntry` and `with_roles`, not
  through `open_model_picker`, which hard-codes `Main`. It reuses `list_groups`
  (`ui/commands/model.rs`) for the account groups and does not call `with_manage_accounts`,
  whose row would open `/accounts` over the unsaved draft.
- When the filter text parses as `<account>/<model>` of a configured account that is not listed
  (an account whose listing failed, or a deployment name), an "add `<text>` as typed" row is
  offered, as the accounts models editor's "add a name" is.
- `PickerKey::Pick(RoleEntry, entry)` is routed in the `app.rs` `PickerKey::Pick` branch
  (where other picks become `Action::PickModel`) to the roles screen as
  `RolesOutcome::Picked(entry)`, which appends the entry to the draft. A duplicate is refused
  inline. `apply_pick` never sees this purpose.

**Requests and outcomes:**

```rust
pub enum RolesKey { None, Close, LoadRows, PickEntry { role: String },
                    Save(RoleChange) }
pub enum RolesOutcome { Rows(Vec<RoleRow>), Picked(String), Saved { name: String },
                        Failed(String), Referenced { keys: Vec<String> } }
```

### 5. Host and entry points (`fontaine-tui`)

**`ui/roles.rs`** (new) works like `ui/accounts.rs`:

- The entry picker is opened here (see "The picker as a sub-picker"): `RoleEntry`,
  `with_roles`, `list_groups`, no `with_manage_accounts`.
- `open_roles(runtime, target)` builds the rows from `roles::rows` with `runtime.config`,
  `user_config::user_main(path)`, the raw agent types from `runtime.extensions().agent_types`,
  and the main chain's role.
- `Save(change)` runs these steps:
  1. `user_config::user_main(path)`, refusing the save on a read error, then
     `runtime.check_role_change(&user_main, change)`;
  2. for a `Remove`, `user_config::role_keys_naming(path, name)` (`[model] model`,
     `[models.roles].*`, `[agents.types.*] model`), refusing with `Referenced` when it finds
     keys: a second look at the file itself. A `Rename` needs no scan, since `rename_role`
     rewrites these keys;
  3. `user_config::set_role` / `rename_role` on the user file;
  4. `runtime.roles_changed`;
  5. a transcript notice, then fresh rows.

  A write failure stops before step 4, so the session never runs a change the file does not
  hold.
- **Notices:**
  - "saved role `coding` to `<path>` (3 entries); applied to this session";
  - "renamed role `coding` to `code` (2 settings rewritten)";
  - "deleted role `advisor`; the advisor tool is off".
  - `RolesEffect` adds lines: "the session moved to `x/y`", "the guardian follows the main
    model" (`guardian_followed`), "1 running subagent keeps the list it started with", and
    `main_error` as a warning.

**Wiring**, following the `/accounts` path:

- `Command::Roles(String)` (`commands.rs`), `/roles [role]`, `MidTurn::No`, in `BUILTINS`
  between `rewind` and the next name. `ui/mod.rs` dispatches it with an arm that returns
  `AwaitingModal`, like `Command::Accounts` (`ui/mod.rs:1497`), and adds it to the exhaustive
  defer list (`ui/mod.rs:1706`). The exhaustive matches in `name`, `device_refused` (the
  #907 "form or flow" arm) and the hand-written list in
  `the_device_gate_classifies_every_command_form` all gain it.
- `App::roles: Option<RolesScreen>`, key routing after `accounts` (`app.rs`); `view.rs`
  `transcript_has_keys` and `overlay_in` (title `roles`). `self.roles.is_some()` joins
  `App::one_off_other_than_ticket` (`app.rs:1521`), which drives `overlay_open()` / `covered()`
  (scrollback purge, keyboard coverage). A `RolesScreen::handle_paste` route goes in the
  `app.rs` paste branch (`:1373-1413`, `above_dialog`), since the `a` / `r` name fields take
  paste.
- `pending_roles: VecDeque<RolesKey>` in `lib.rs` beside `pending_accounts` (`lib.rs:426`),
  cleared at `ui/mod.rs:118` and drained in `drain_deferred` (`ui/mod.rs:1751`) like
  `pending_accounts`.
- `Action::Roles(RolesKey)` and `Action::OpenRoles`, added to the exhaustive `Action` lists in
  `ui/mod.rs`, `ui/turn.rs` and `ui/accounts.rs`. `ui/actions.rs` handles queue and run-now.
- `/config`:
  - `Edit::OpenRoles` (`config_catalog.rs`). The `models.roles` row becomes
    `row!("models.roles", Map, …, Edit::OpenRoles, Live)`, which uses the `Map` editable arm
    the accounts row added.
  - `ConfigKey::OpenRoles` (`config_panel.rs`, its `PartialEq`, `enter()`), the `app.rs`
    mapping, the `ui/commands/config.rs` match, and `ui/mod.rs` `drain_deferred`.
  - `editable_rows_are_exactly_the_preference_set` gains `"models.roles"`.
- **The pre-session setup screen** does not get `/roles`. It exists to make a main model
  resolve, which `/accounts` and the picker already do.

### Security

- Writes go only to the user file. `[models.roles]` is user-or-`--settings` only, the screen
  never writes `--settings` or a project file, and a role another layer wins is read-only. A role
  entry names an account the user already configured (entries come from the picker, which offers only configured accounts, and the check refuses
  unknown accounts in other roles), so no edit can point a model at a new endpoint.
- A pinned or validated guardian and its composition are untouched: roles never apply to them,
  and `roles_changed` neither rebuilds nor re-pins them. A guardian on the main-model fallback
  follows the main chain, as on `/model`.
- `/roles` is refused on a remote device (#907 arm), like `/accounts`.

## Mockups

Self-contained HTML in `tasks/completed/955_roles_screen_mockups/`, in the `dark-ansi` palette of the #918
mockups:

- **`option-a-standalone-roles.html`** — the proposed design. Frames:
  - browsing;
  - editing a draft (reordered, one entry added);
  - the picker with its `Roles` group;
  - the notices after a save;
  - refusals (a cycle, a delete of a referenced role, a `--settings` role);
  - an undefined built-in;
  - the 80-column flow.
- **`option-b-accounts-tab.html`** — roles as a tab of `/accounts`. It keeps one place for models
  and the accounts behind them. Not chosen (see Decisions).

## Implementation Steps

**Phase A — SDK**

1. `config/load.rs`: extract `check_roles(config) -> Result<Roles, ConfigError>` from
   `post_merge_checks` and call it there. `accounts.rs`: make `won_outside_user_file`
   `pub(crate)` for `roles::check`.
2. `model_roles.rs`: add `BUILTIN_ROLES` (name, used for, when not defined) and
   `RoleChains::rebased`.
3. `user_config.rs`: add `set_role`, `rename_role`, `role_keys_naming` and
   `user_main(path) -> io::Result<UserMain>` (the file's `[model] model` value and
   `main_model_shape`). The host reads `user_main` before every check and refuses the save on a
   read error. It calls `role_keys_naming` before writing a `Remove` and refuses with
   `Referenced` when it finds keys.
4. `roles.rs` (new, exported from `core.rs`): `RoleChange` and `apply`, `check`, `references`,
   `rows`, `RoleRow`, `RolesError`.
5. `agent/models.rs`:
   - extract `install_roles` and `rebuild_agent_types` from `account_renamed` /
     `move_guardian_and_types`;
   - add `check_role_change`, `roles_changed` and `RolesEffect`.
6. `config_catalog.rs`: `Edit::OpenRoles` on the `models.roles` row (the SDK part of the
   `/config` hand-off).

**Phase B — TUI**

7. `roles_screen.rs` (new): the state machine, both layouts, the draft, confirmations and
   rendering.
8. `model_picker.rs`: `PickerPurpose::RoleEntry` (a unit variant),
   `with_roles`, the "add as typed" row. `ui/roles.rs` opens it with `list_groups` (made
   `pub(crate)` in `ui/commands/model.rs`) and without `with_manage_accounts` (step 9). Add the
   arms the new variant needs to the exhaustive matches in `recent.rs` (`list_mut`/`list`: a
   `RoleEntry` picker shows the `Main` recent list and never records into it), `view.rs`
   (picker title) and `apply_pick` (`ui/commands/model.rs`). Route `RoleEntry` picks in the `app.rs`
   `PickerKey::Pick` branch.
9. `ui/roles.rs` (new): the host and its notices.
10. `commands.rs`, `app.rs`, `view.rs`, `ui/mod.rs`, `ui/actions.rs`, `ui/turn.rs`,
    `ui/accounts.rs`, `lib.rs`: the `/roles` command and the `Action` / `ConfigKey` wiring,
    including `pending_roles`, `one_off_other_than_ticket` and the paste route. `ui/tests.rs`
    gets the `pending_roles` initializer in its field-by-field `Ui { … }`.
11. `config_panel.rs`, `ui/commands/config.rs`: `ConfigKey::OpenRoles` for the `models.roles`
    row.

**Phase C — Docs and plan**

12. Docs (see Documentation), a CHANGELOG entry, and the master plan Decisions lines.

## Files to Modify

- `rust/fontaine-sdk/src/core/roles.rs` (new), `core.rs`
- `rust/fontaine-sdk/src/core/model_roles.rs`
- `rust/fontaine-sdk/src/core/user_config.rs`
- `rust/fontaine-sdk/src/core/config/load.rs`
- `rust/fontaine-sdk/src/core/agent/models.rs`
- `rust/fontaine-sdk/src/core/accounts.rs` (`won_outside_user_file` becomes `pub(crate)`)
- `rust/fontaine-sdk/src/core/config_catalog.rs`
- `rust/fontaine-tui/src/roles_screen.rs` (new), `ui/roles.rs` (new), `lib.rs`
- `rust/fontaine-tui/src/model_picker.rs`, `recent.rs`, `ui/commands/model.rs`
- `rust/fontaine-tui/src/commands.rs`, `app.rs`, `view.rs`, `ui/mod.rs`, `ui/actions.rs`,
  `ui/turn.rs`, `ui/accounts.rs`, `ui/tests.rs`
- `rust/fontaine-tui/src/config_panel.rs`, `ui/commands/config.rs`
- `rust/fontaine-tui/tests/roles.rs` (new)
- `docs/tui.md`, `docs/configuration.md`, `docs/remote.md`, `docs/index.md`,
  `docs/architecture.md`, `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (Decisions)

## Trade-offs

- **A draft with explicit save vs. saving every keystroke.** A role mid-edit is often invalid,
  for example after the last entry is removed before a new one is added, or between the two
  moves of a reorder. Saving each step would refuse those steps or apply transient states to the
  session.
- **Rebased chains vs. fresh chains.** Fresh chains are simpler, but any save would move every
  role back to its first entry, which may be the entry a quota error just left. Rebasing is
  about 20 lines and needs no new state.
- **Picker with a `Roles` group vs. a free-text entry field.** The picker already knows the
  accounts and their listings and has fuzzy filtering. One group plus the "add as typed" row
  covers role names, `$main` and unlisted models without a second input widget.

## Decisions

Settled for this plan:

- 2026-12-15 (user): role edits apply to the running session at save (the issue's first "to
  decide").
- 2026-12-15 (user): editing `main`, or a role the session's main chain is on, switches the current session's main
  chain. It stays on the serving entry when that entry survives the edit, and moves to the first
  entry otherwise. An inline `--model` list is never moved. This matches `/model`, which also
  changes the current session (the issue's second "to decide").
- 2026-12-15 (user): `/roles` is a standalone screen, option A (the issue's third "to decide");
  option B, a tab of `/accounts`, is not built.
- `main` is written to the key the user file already uses. When neither is set it is written as
  `[model] model`, so `/model` keeps saving single choices.
- `main` can be neither deleted nor renamed. The role the session runs on cannot be deleted.
- The pre-session setup screen does not get `/roles`.
- AFK: every check and the `main` row overlay the user file's own `[model] model` (read per save,
  a read error refuses it), since `/model` leaves the merged value stale; `/model` is unchanged.

Lines to add to `tasks/fontaine_harness_plan.md` `## Decisions` (dated at merge):

- **TUI.** `/roles` edits `[models.roles]` and supersedes the roles part of the 2026-10-25
  `/config` read-only decision (the `models.roles` row opens `/roles`). Reason: each save is
  validated like a config load and written only to the user file (#955).
- **Config.** A saved role edit applies to the running session: shared chains keep their
  serving entry when it survives, the main chain follows an edited role it is on, and running
  subagents keep the list they started with. Claude Code has only fixed aliases and `/model`, so
  there is no counterpart to copy; this follows `/model`'s switch-the-current-session behaviour
  (#955).

## Documentation

- **`docs/tui.md`:**
  - a new "Managing model roles" section after "Managing accounts": the layouts, keys, the
    draft and save, the picker's `Roles` group, what a save changes in the session, read-only
    roles, and the delete and rename refusals;
  - `/roles` in the slash-command table and in the list of queued commands that open a picker or
    dialog (`/model`, `/resume`, `/rewind`, `/login`, `/accounts`);
  - "Settings panel": the editable-row count and table gain `models.roles`.
- **`docs/configuration.md`** `[models.roles]` (`:658`): a line saying roles can be edited
  with `/roles`, and which key `main` is written to.
- **`docs/remote.md`:** `/roles` joins the #907 "form or flow" row of the refused-commands table.
- **`docs/index.md`:** the command summary gains `/roles`.
- **`docs/architecture.md`:** the `roles` module and the `roles_screen` module.
- **`CHANGELOG.md`:** an entry.

## Testing Strategy

No test touches a live provider. Endpoints are `wiremock`, and models come from
`rig_core::test_utils`.

**Unit tests, SDK:**

- `user_config::set_role`:
  - `main` goes to `[models.roles] main` when the file uses it, to `[model] model` otherwise
    (string for one entry, array for more), and never to both, and the written file passes
    `Config::load`;
  - removing the last role prunes `[models.roles]`;
  - comments survive.
- `user_config::rename_role`:
  - rewrites role entries, `[model] model` and `[agents.types.*] model` (string and array);
  - leaves `a/coding` and `codingx` alone;
  - keeps decor;
  - writes nothing on a validation failure.
- `user_config::role_keys_naming` finds `[model] model`, `[models.roles].*` and
  `[agents.types.*] model` keys, and no substring match.
- `roles::check`:
  - refuses a cycle (naming the path), an unknown role or account, an empty list, an
    `[agents.types.*] model` that would dangle, a `UserFile` agent type that would dangle, a
    `--settings` role, a project-local `[model] model`, removing or renaming `main`, renaming to
    `main`, renaming onto an already-defined role, and a `Rename` of a role named in
    `--settings` or a project-local `[agents.types]` (`Referenced { keys }`);
  - a `Remove` of a role named by another role, `[model] model`, an `[agents.types.*] model` or
    a `UserFile` agent file returns `Referenced { keys }` listing all of them, not `Invalid`;
  - a `Rename` of a role named by a `UserFile` agent file returns `Referenced { keys }`;
  - passes a rename of a role named by a user-file `[agents.types.*] model`.
- `roles::references`:
  - finds role entries, `$main`, `[model] model` entries, agent-type models (`Named` and `List`) and agent files by
    origin;
  - never matches by substring.
- `RoleChange::apply`: for each `MainSource`, `main` lands in the field the file uses, and the
  resulting config passes `check_roles`.
- `RoleChains::rebased`: the serving reference keeps its position across a reorder, a removed
  serving entry restarts at 0, a role never created stays absent, and a renamed role's chain
  keeps its serving entry under the new name.
- `AgentRuntime::roles_changed`:
  - defining `advisor` adds the `advisor` tool, and removing it drops the tool (registry tool
    names);
  - the `agent` tool's parameters and the `models` tool's report list the new role text;
  - editing `main` while the session is on it, with the serving entry kept, keeps the handle,
    and a new child on `$main` sees the edited list;
    with it removed, switches to the first entry and reports `main_switched`;
  - an inline `--model` chain is untouched;
  - a pinned or validated guardian's label and the composition are unchanged, and a guardian on
    the main-model fallback follows the main chain (`guardian_followed`);
  - renaming the role the main chain is on relabels `main_chain.role` and keeps the serving
    entry;
  - the agent types are rebuilt against the new roles;
  - a running child's chain Arc is unchanged and `running_subagents` counts it.
- `check_role_change` refuses deleting the role the main chain is on.
- `config_catalog.rs`: `editable_rows_are_exactly_the_preference_set` gains `"models.roles"`.

**Unit tests, TUI** (`roles_screen.rs`, the `accounts_screen.rs` helper style):

- the key flows emit the right requests: add (live name check), rename with its confirmation,
  delete with its confirmation, reorder, remove entry, save, the discard prompt, and the
  empty-draft refusal;
- `Picked` appends to the draft, and a duplicate is refused;
- the host (`ui/roles.rs`): the picker it opens has a `Roles` group that omits the edited role
  (and `$main` when editing `main`), and a `Remove` of a role that only the user file's
  `[model] model` names (the merged config does not) is refused with `Referenced`, before
  writing;
- the host: after `/model coding` saves `[model] model = "coding"`, a `Set` of
  `coding = ["$main", "x/y"]` is refused as a cycle and the file is unchanged;
- read-only roles emit no `Save`;
- `Referenced` draws the list;
- narrow and wide renders at fixed widths, and the built-ins' "not defined" text;
- `model_picker`: `$main` appears only when `main` is passed in the roles, the "add as typed" row appears only for a configured account, and `RoleEntry` picks
  never reach `apply_pick`;
- `app.rs`: a `RoleEntry` pick with the roles screen open appends to the draft and leaves
  `app.roles` open;
- `parse_command` and `device_refused` for `/roles`, and the `ConfigKey::OpenRoles` mapping.

**Integration tests** (`fontaine-tui/tests/roles.rs`, the `World::routed` / `ui.send` harness of
`tests/accounts.rs`). These cover the wiring from screen to SDK to runtime to the next request,
which no unit test spans:

- In a session on the wiremock account, `/roles` → add `advisor` = `mock/scripted` → save. The
  user file holds `[models.roles] advisor`, and the next turn's request body (captured by
  wiremock) lists the `advisor` tool. Delete it, and the next request does not.
- `/config` → Enter on `models.roles` opens `/roles`.

## Manual Verification

1. In a real tmux at 120×40 and at 80×24, run `cargo run -p fontaine`, then `/roles`.
   - Expected: two panes at 120 columns. At 80 columns, the list alone, with Enter opening the
     role.
   - Closing leaves no stray rows in scrollback.
   - Why not automated: `AGENTS.md` requires layout bugs to be reproduced in tmux, and scrollback
     is not visible in `TestBackend`.
