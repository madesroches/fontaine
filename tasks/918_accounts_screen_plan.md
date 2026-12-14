# In-App Account Management (`/accounts`) Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/918

## Overview

Replace the narrow `/login` provider dialog with an account manager, `/accounts`. It lists every
account and shows the selected one in full: endpoint, credential, models, the keys its kind
accepts, which settings use it, and whether it answers. From there the user can rename an
account, edit its model list and every per-account key the user file may hold, test the
connection, and do what `/login` already does (add, log in, log out, remove).

Every edit goes to the user settings file through the format-preserving editor, is validated like
a config load before it is written, and applies to the running session. `/login`, `/login
<account>` and a new `/logout` stay as shortcuts into the same screen. Today, anything beyond
`kind` and `base_url` means hand-editing TOML, and renaming an account means editing two files
and every model reference by hand.

## Current State

- **The dialog.** `rust/fontaine-tui/src/provider_dialog.rs` holds `ProviderDialog`, a pure state
  machine: keys and host results (`Outcome`) go in, requests (`DialogKey`) come out, and it does
  no I/O. Its screens are `List`, `Kind`, `Name`, `BaseUrl`, `Key`, `Waiting`, `Confirm`,
  `OfferLogin` and `Message`; the list keys are Enter, `a`, `m`, `o` and `d`. Two hosts drive it:
  - `rust/fontaine-tui/src/ui/providers.rs` (`Ui::login`, `provider_request`), in session;
  - `rust/fontaine-tui/src/setup.rs:182,301`, the pre-session screen shown when no main model
    resolves.
  It is drawn by `view.rs` `overlay_in` (`view.rs:396`), and `App::providers` holds it
  (`app.rs:478`).
- **The command.** `rust/fontaine-tui/src/commands.rs` has `Command::Login(String)`, its
  `Builtin` row (`commands.rs:557`, "manage providers, add accounts and sign in",
  `MidTurn::No`), and `device_refused` puts `Login` with the #907 form commands
  (`commands.rs:294`). There is no `/logout`: the master plan's TUI decision of 2026-10-24 says
  the `/login` dialog already logs out.
- **Account operations** live in `rust/fontaine-sdk/src/core/accounts.rs`: `rows`,
  `check_name[_in]`, `build`, `add`, `store_key`, `sign_in`, `external_check`, `log_out`,
  `remove`, and the refusals `check_defined_only_in_user_file` (from `config.shadowed_accounts`)
  and `check_roles_survive`. `add` deletes any credential stored under the new name *before*
  writing the table, so a leftover is never sent to a new endpoint.
- **Settings edits.** `rust/fontaine-sdk/src/core/user_config.rs`:
  - `set_value` / `set_table` take the file lock, edit with `toml_edit`, run
    `validate_settings(.., Column::User)` on the result, and refuse to write a file that would
    not load.
  - `add_account` / `remove_account` touch `[accounts.<name>]`.
  - `model_key_naming` (`user_config.rs:248`) returns the *first* model key in the user file that
    names an account. It looks at `[model] model`, `[guardian] model`, `[guardian.composition]
    model` and `reads.*.model`, `[models.roles].*`, and `[agents.types.*] model`.
- **Credentials.** `rust/fontaine-sdk/src/core/credentials.rs`:
  - `store`, `store_oauth[_locked]` and `remove` do a locked (`credentials.lock`)
    read-modify-write through `owner_only::write_atomic`.
  - There is no rename.
  - OAuth clients share a process-wide `TokenSource` keyed by `(data_dir, account)`
    (`providers/token_source.rs:146`), which writes rotated tokens back under that name.
- **Account shape.** `Account` (`config/settings.rs:156`) has 22 fields.
  `config/validate.rs:126` `check_account` is the one rule set for which kinds accept which keys,
  driven by the `Provider::accepts_*` hooks (`providers/mod.rs:112-195`: `accepts_wires`,
  `accepts_model_facts`, `accepts_prompt_caching`, `accepts_context_editing`, `accepts_quota`,
  `accepts_auth`, `accepts_thinking_off`, `accepts_model_options`, `base_url_policy`,
  `credential`).
- **The live session.** `rust/fontaine-sdk/src/core/agent/models.rs`:
  - `account_added` and `account_removed` (`:526`, `:539`) update `config.accounts` and the
    shared `Switcher`'s copy.
  - `removable` (`:552`) refuses while the main model, the guardian or the composition uses the
    account.
  - `credentials_changed` (`:582`) drops the cached listing, rebuilds the main model when it is on
    the account (`install_main_entry`), and retries the guardian.
  - `model_listings` (`:468`) caches per account. `Switcher::listings` (`models.rs:1237`) returns
    an explicit `models` list *without* a call, except for kinds that `requires_discovery`.
- **`/config`.** `config_catalog.rs:358` lists `accounts` as a read-only `Map` row. The panel
  (`config_panel.rs`) edits only scalar preference keys. The catalog's
  `every_settings_leaf_has_a_row` test (`config_catalog.rs:812`) is the pattern this plan reuses
  for account keys.
- **Docs.**
  - `docs/tui.md:1114` "Managing providers" documents the dialog.
  - `docs/configuration.md:185` documents `[accounts.<name>]` and says "the account setup flow in
    the terminal UI writes only `kind` and `base_url`".
  - `docs/configuration.md:1641` describes the dialog's writes.
- **Precedent:** `tasks/completed/tui_provider_dialog_plan.md` (#140) and
  `tasks/completed/config_panel_plan.md`.

## Design

### Overview

```
 /accounts  /login [acct]  /logout [acct]  /model "manage accounts…"  /config accounts row
      └───────────────┬──────────────┘
                AccountsScreen  (fontaine-tui, pure state machine, replaces ProviderDialog)
                      │ AccountsKey requests            ▲ Outcome results
             ┌────────┴────────────┐
   ui/accounts.rs (in session)   setup.rs (pre-session, no live effects)
             │                         │
   fontaine_sdk::core::accounts  ── edit / rename / set_models / probe (new)
             │            │                    │
       user_config   credentials        account_fields (new: per-kind key table)
             │
   AgentRuntime::account_changed / account_renamed (new) → rebuild main, retry guardian
```

The state-machine and host split stays as it is: `ProviderDialog` is renamed to `AccountsScreen`
and grows. It is not a second widget next to it. One screen means one place for the
credential-safety rules.

### 1. The per-kind key table (`fontaine-sdk/src/core/account_fields.rs`, new)

This table drives the detail pane, the editors and the validation, in the style of
`config_catalog.rs`:

```rust
pub enum FieldEdit {
    Choice(fn() -> Vec<ChoiceValue>),   // bools, cache_ttl, auth, quota; a None entry removes the key
    Text { validate: fn(&str) -> Result<(), String> },          // base_url, proxies, api_key_env
    Path,                                                      // ca_bundle, client_*, cli_path, claude_config_dir
    PositiveInt { min: u32 },                                  // context_tokens (2048)
    Models,                                                    // the checklist editor (§4)
    Map { value: MapValue },                                   // model_facts (catalog id), wires (wire name)
    Table,                                                     // context_editing: sub-rows, written with set_table
}

pub struct FieldRow {
    pub key: &'static str,                     // as in [accounts.<name>]
    pub group: Group,                          // Endpoint, Credential, Models, Behavior, Network
    pub applies: fn(&dyn Provider) -> bool,    // accepts_* hooks plus the kind's own validate refusals
    pub edit: FieldEdit,
    pub effective: fn(&Account, AccountKind) -> String,  // value or "<kind default> (default)"
    pub rebuilds_clients: bool,                // endpoint, auth, network, caching: rebuild live clients
}
pub static FIELDS: &[FieldRow] = &[ … ];
```

- `kind` has no row; it is read-only: remove and add clears the credential, a kind change would not.
- `applies` is a predicate over `Provider` that mirrors both the `accepts_*` hooks `check_account`
  calls and the refusals of each kind's own `Provider::validate`. `models` is never gated
  (`validate.rs:126-224`). `api_key_env`, `base_url` and the network keys are refused in the
  per-kind `validate` (`claude_subscription/mod.rs:321-351`, `opencode_go.rs:74`). `cli_path` and
  `claude_config_dir` apply when `credential()` is `ExternalCli`.
- Value-dependent validity stays in the editors and in `check_account`: `base_url` required for
  `openai-compatible` and `databricks`, `databricks` bare origin, `context_tokens >= 2048`,
  absolute paths, `model_facts` ids in the catalog, `client_cert` and `client_key` together.
- Two tests pin the table:
  - every `Account` field except `kind` has exactly one row (read from `Account`'s
    `schemars` schema, as `every_settings_leaf_has_a_row` reads `Settings`);
  - for every kind, starting from a valid base account of that kind, setting a per-kind sample
    value for each row (`client_cert` and `client_key` as a pair) passes `check_account` and the
    kind's `validate` exactly when `applies` is true.

### 2. SDK operations (`fontaine-sdk/src/core/accounts.rs`, extended)

```rust
/// Sets or removes one key of [accounts.<name>] in the user file, and returns the account as the
/// file now defines it.
pub fn set_field(user_file: &Path, data_dir: &Path, name: &str, key: &str,
                 value: Option<toml_edit::Value>, config: &Config) -> Result<Account, AccountsError>;
pub fn set_table(user_file: &Path, name: &str, key: &str, table: Table, config: &Config)
                 -> Result<Account, AccountsError>;          // context_editing, model_facts, wires
pub fn set_models(user_file: &Path, name: &str, models: Option<Vec<String>>, config: &Config)
                 -> Result<Account, AccountsError>;          // None removes the key: discover
pub fn rename(user_file: &Path, data_dir: &Path, from: &str, to: &str, config: &Config,
              user_agents: &[(PathBuf, String)] /* user-file agent types: (file, model) */)
                 -> Result<Renamed, AccountsError>;
/// Renames an account inside a Config: accounts, roles, model, guardian.model, composition
/// models and agents.types[*].model. Pure; no I/O.
pub fn rename_in_config(config: &mut Config, from: &str, to: &str);
pub struct Renamed { pub account: Account, pub rewritten: Vec<String> /* keys rewritten */,
                     pub old_entry_kept: Option<ConfigError> /* step 4 failed */ }
```

**Every write follows the same steps:**

1. Refuse an account defined outside the user file: shadowed (`check_defined_only_in_user_file`)
   or with no `[accounts.<name>]` table in the user file itself, which is an account defined only
   in `--settings`. The test reads the file, not `Config.sources`, which is built once at load and
   misses accounts the session added or renamed.
2. Refuse a key where `applies` is false.
3. Write through `user_config::set_value` / `set_table`, under `["accounts", name, key]`.
   These already take the lock, run `validate_settings(Column::User)` on the whole document, and
   refuse a file that would not load.
4. Re-read `[accounts.<name>]` from the user file and deserialize it into the returned `Account`.
   The file is the one source of truth for the live install. The account is not patched in
   memory.

**Changing `base_url` drops the stored credential first** (`credentials::remove`), then writes,
in the order `add` uses:

- Before the removal, `set_field` applies the change to a copy of the account and runs
  `check_account` and the kind's `validate` on it, so a refused `base_url` never deletes the key
  (`user_config::set_value` validates only after the credential is gone).

- A crash between the two steps leaves an account with no key. It never leaves a key on an
  endpoint it was not stored for.
- An unchanged value (after trimming) is a no-op and keeps the key.
- `set_field` does this itself, so no host can forget it.
- The screen asks for confirmation before sending the request (§5).

Changing `api_key_env`, `auth` or a network key keeps the stored credential: the credential goes
to the same host.

**`rename`, in this order:**

1. Refuse when:
   - `to` fails `check_name` (the dialog's stricter name rule);
   - `from` is shadowed (defined in another layer) or has no `[accounts.from]` table in the user
     file;
   - the credentials file already holds an entry under `to`;
   - a model key outside the user file still names `from`: for each model key whose merged value
     names `from` and that the user file itself does not hold (read from the file, since
     `Config.sources` is stale for keys the session wrote), report it `Dangling`
     (`--settings` or a project-local file may set `model.model`, `guardian.model` and
     `agents.types.*.model`, and `--settings` also `models.roles.*`; composition keys are
     user-file only). The error lists those keys;
   - a user-file agent type names `from` in `user_agents`: report it `Dangling`, naming the file to
     edit by hand. Agent types live in `Extensions` (`TypeOrigin::UserFile`), not in `Config`, so
     the caller passes `user_agents`: the in-session host builds it from `runtime.extensions`; the
     setup host, which loads no extensions, calls `extensions::load` (with the config's MCP server
     names and no plugins) and keeps the `UserFile` types, and a load error refuses the rename.
2. Under `credentials.lock`, copy `from`'s entry (API key or OAuth pair) to `to`. Nothing stored
   means nothing to copy.
3. Rename in the user file with `user_config::rename_account(path, from, to)` (new), all in one
   `toml_edit` document:
   - move `[accounts.from]` to `[accounts.to]`, keeping its decor and position;
   - rewrite every `from/<model>` value that `model_keys_naming` (below) finds;
   - validate the whole document, then do one atomic write.

   If this step fails, best-effort remove the `to` copy from step 2 before returning the error, so
   a retry is not refused `NameTaken`.
4. Remove `from`'s credential entry. If that fails, `rename` still returns `Ok(Renamed)` with the
   error in `old_entry_kept`, since the settings are already renamed: the host installs the rename
   (`account_renamed`) and words the warning itself ("renamed; the old name's stored copy could
   not be removed"), not `AccountsError::CredentialKept` (its text says the account "was
   removed"). That outcome is safe: the old name is no longer an account, and `add` clears a
   leftover before reuse.

A crash after step 2, or a step 3 failure whose cleanup cannot run, leaves an extra copy under an
unused name (`add` clears it before reuse). A crash after step 3 leaves the same. Neither leaves an account without its key.

There is no alias and the history is not rewritten. A resumed session's main model comes from the
rewritten settings; a revived subagent on the old name fails as for a removed account
(`revive_failed`, `spawn.rs:876`).

**Finding the model keys.** `model_key_naming` becomes `model_keys_naming` and returns
`Vec<KeyPath>`: each match with its path and, for a list, the index. `KeyPath` holds the display
key (such as `[models.roles] coding`), the TOML path segments and an optional list index. `remove` keeps its current
behavior by taking the first match. The rewrite edits only the matched strings, so comments and
layout survive.

**`probe`** asks the account for its models, ignoring the `models` list:

```rust
pub async fn probe(&self /* Switcher */, name: &str, timeout: Duration) -> Probe;
pub enum Probe { Listed(Listing), Unauthorized, Failed(String), TimedOut }
```

- It is the same `client.list()` that `listings_within` makes, with the explicit-list shortcut
  skipped.
- The models editor fills its checklist from it, and the `t` key calls it.
- It uses only the account's own client, credential and network settings, the rule the quota
  call follows.
- The `Switcher` cannot reach `AgentRuntime.listings`, and a TUI host can reach neither it nor
  `AgentRuntime::switcher()` (`pub(super)`). So `AgentRuntime` gains a public
  `probe_account(&mut self, name, timeout) -> Result<Probe, RuntimeError>` next to
  `model_listings` (`agent/models.rs`): it runs `Switcher::probe` and drops the account's cached
  listing (`listings.retain(|l| l.account != name)`, as `credentials_changed` does); the next
  `/model` refills it, so an unfiltered probe never leaks models into `/model`. The in-session
  host calls it; the setup host, which has no runtime and already builds its own `Switcher`
  (`setup.rs:825`), calls `Switcher::probe` directly.

**Removing a credential forgets its OAuth source.** `credentials::remove` also evicts the
`(data_dir, name)` entry from the process-wide `TokenSource` registry (a new
`token_source::forget`). Otherwise `TokenSource::shared` would hand a later account under that
name (a rename target, an `add`, a `base_url` change) the old source and its cached access token,
sent to the new account's endpoint. Clients already holding the old `Arc` keep it until rebuilt.

### 3. Live session (`fontaine-sdk/src/core/agent/models.rs`)

```rust
/// Installs the account as the user file now defines it, and rebuilds the live clients on it.
pub async fn account_changed(&mut self, name: &str, account: Account) -> CredentialEffect;
/// Moves every live reference from `from` to `to` and rebuilds the clients on the account.
pub async fn account_renamed(&mut self, from: &str, to: &str, account: Account) -> CredentialEffect;
/// Whether the change may be saved: the main model and the guardian must still resolve on it.
pub fn check_edit(&self, name: &str, after: &Account) -> Result<(), AccountsError>;
```

**`account_changed`:**

- Replaces `config.accounts[name]` and the `Switcher`'s copy, as `account_added` does.
- Then runs the body of `credentials_changed`: drop the cached listing, rebuild the main model
  when it is on the account, retry the guardian. That body is extracted as
  `rebuild_on(name)`, so both callers share it.
- `rebuild_on` also rebuilds and reinstalls the guardian composition (`build_composition`,
  `state.set_composition`) when `config.guardian.composition.models()` names the account, since
  that stage is built once at startup and would otherwise keep the old reader.

**`account_renamed`** first applies `accounts::rename_in_config` to `self.config` and, under the
write lock, to the shared `Switcher`'s own config copy (as `account_added` does), before it
installs roles or rebuilds anything: `install_main_entry` and `guardian_for` resolve through
`self.switcher()`, whose config is separate. It rewrites the in-memory references to the new name in:

- `config.accounts`, `config.roles`, `config.model`, `config.guardian.model`, the composition
  models and `config.agents.types[*].model`;
- the model roles, which cannot be edited in place (`Switcher.roles` is a private `Arc<Roles>`
  built once in `Switcher::new`, and `RoleChains` caches each `ModelChain` behind an `Arc`). It
  builds `Roles::from_config` from the renamed config with a fresh `RoleChains` and installs
  them through a new `Switcher` setter (`models.rs`), then in `self.setup.roles` and
  `self.setup.role_chains`. The subagent runner's `ChildContext` (`child_runner.rs`) stops
  holding its own `roles` / `chains` copies and reads them through its `switcher`, so a
  subagent on a role resolves on the new name;
- `models.main_chain`, replaced by a new `ModelChain` from the new roles, and the shared
  `MainModel`;
- `models.main.reference`.

When the guardian is on `from`, it rebuilds the guardian with `guardian_for(to/<model>)`, calls
`install_guardian`, sets `self.models.guardian` and keeps `guardian_choice`, saving nothing, as
`set_guardian_model` does. `rebuild_on` matches the guardian label against the account name and
would skip it, and `retry_guardian` would then fail "unknown account" without `install_guardian`.

It drops the `from` listing from `AgentRuntime.listings` (`listings.retain(|l| l.account != from)`)
and rebuilds the agent types from the renamed config, as `reload.rs:594` does
(`self.agent_types.set(..)`), so `/model` and the types no longer offer `from/<model>`.

It then calls `rebuild_on(to)`, which rebuilds the agent only when the main model is on the
account. When any role was rewritten it also calls `self.rebuild()` after installing the fresh
roles, since `advisor_tool` (`agent/build.rs:202-206`) captures the advisor role's `ModelChain`
and the system prompt's roles text is fixed at build; otherwise an advisor role naming `from`
would keep a chain on a gone account while the main model is elsewhere. The rebuild is required, not cosmetic: an OAuth client keeps the
`TokenSource` registered under the old name, and a refresh would write the rotated pair back under
that name, orphaning the new name's copy. Clients on the new name register a new source, and the
old name's registry entry is evicted when step 4 removes its credential.

**`check_edit`** runs before any write that changes the account's clients (`rebuilds_clients`, a
narrowed `models` list, a rename). It refuses when:

- the edit narrows `models` and drops the live main model, a model of the main chain, the
  guardian, a composition model or a role entry (reported like `InUse` / `InSettings`);
- any background subagent is running (`state.agents().running_ids()` is non-empty): the screen
  opens only between turns, but a background agent's client would keep the old endpoint or name
  until it ends. Shell jobs and monitors hold no model client and do not count. The refusal reads
  "wait for N running agents".

**A main model that no longer builds** after an endpoint or auth change is not refused up front,
because the user may be fixing a broken endpoint. It is reported through
`CredentialEffect.main_error`, the existing text "keeps the credential it started with until you
switch models or restart".

**A guardian that cannot be built** becomes `Unavailable`, which fails closed. The screen shows it
as a warning line, through the same `guardian_ready` path `/login` reports today.

### 4. The screen (`fontaine-tui/src/accounts_screen.rs`, renamed from `provider_dialog.rs`)

Wide layout (width ≥ 100), drawn in the existing overlay area:

```
 accounts ─────────────────────────────┬───────────────────────────────────────────────
    claude   CLI login                 │ work · anthropic                    user file
    go       signed in                 │ Endpoint
    local    no key needed             │   base_url    https://api.anthropic.com (default)
  > work     key stored                │   auth        x-api-key (default)
    + add account                      │ Credential    key stored
                                       │ Models        3 listed: claude-opus-5-5, claude-so…
                                       │ Behavior
                                       │   prompt_caching  on (default)   cache_ttl  5m
                                       │   context_editing off
                                       │ Network       from [network]
                                       │ Used by       [model] model, [models.roles] coding
                                       │ Status        ✓ 11 models · 2m ago
 ──────────────────────────────────────┴───────────────────────────────────────────────
  ↑↓ account · Tab fields · Enter log in · l log in · o log out · r rename · e models
  t test · m pick model · a add · d remove · Esc close
```

In the wide layout the list shows name and state only. The kind heads the detail pane, which keeps
the list within 39 columns, as `option-a-two-pane.html` draws it.

The first version covers every key group, including the `Map` and `Table` editors.

**Narrow layout** (width < 100): the list alone, with the kind column. Enter (or `→`) opens the detail as its own screen,
`l` logs in, and Esc goes back. **Screen-reader (linear) mode** uses the narrow flow, with the selected row and
the focused field announced through the existing `OverlayEcho` / `is_field_line` path.

**Keys:**

- **Moving and editing.** `Tab` / `Shift-Tab` move focus between the list and the detail fields.
  On a field, Enter opens that field's editor, selected by its `FieldEdit`. The editors reuse the
  `config_panel` behavior: `Choice` cycles, `PositiveInt` opens a digits field, `Text` and `Path`
  open a one-line field with paste handling, and `Map` and `Table` open a small key-to-value list.
  `Del` on a field removes the key (back to its default) after a confirmation, when the key
  is set.
- **Account actions.**
  - `l` logs in; `o` logs out; `a` adds; `d` removes; `m` picks a model. These are the existing
    screens and requests, moved unchanged.
  - `r` renames: a `Name` screen pre-filled with the current name, checked live with
    `check_name_in`, then a confirmation that names the keys to be rewritten and says "the stored
    credential moves with it".
  - `e` opens the models editor.
  - `t` tests the connection.
- **On the list,** in the wide layout Enter still logs in. `/login` users keep their muscle
  memory, and Enter on `+ add account` still adds. In the narrow and linear layouts Enter (or `→`)
  opens the detail and `l` logs in.

**The models editor:**

```
 models · work (anthropic) ──────────────────────────────────────
  ( ) every model the provider lists        removes `models`
  (•) only these
      [x] claude-opus-5-5
      [x] claude-sonnet-5-5
      [ ] claude-haiku-5-5
      [x] prod-opus                          not in the listing
      + add a name…
 ────────────────────────────────────────────────────────────────
  Space toggle · a add a name · Enter save · Esc cancel
```

- **The list.** It is the union of the `probe` listing and the current `models` entries, sorted.
  An entry the listing lacks is kept and marked "not in the listing" (a Foundry deployment, a
  `model_facts` alias). A probe failure opens the editor anyway, with the current list and the
  failure on one line.
- **Toggling** to "every model" removes the key. A `claude-subscription` account labels the
  options "every model the CLI offers" and "narrow to these", since its list only narrows.
- **Saving.** `check_edit` runs first (§3). Saving an empty "only these" is refused: an empty
  list loads but offers nothing.

**Requests and outcomes.** `DialogKey` becomes `AccountsKey` (it carries `toml_edit::Value` and
`Table`, so it gets a hand-written `PartialEq` comparing rendered values, as `ConfigKey` does,
`config_panel.rs:33-34`) and gains:

- `SetField { account, key, value: Option<Value> }`
- `SetTable { account, key, table }`
- `SetModels { account, models: Option<Vec<String>> }`
- `Rename { from, to }`
- `Probe(account)`
- `OpenModels(account)`

`Outcome` gains `Detail(AccountDetail)`, `Listed { account, probe }` and
`Renamed { from, to }`. `AccountDetail` is built host-side (by `accounts::detail`, new): the
`FIELDS` rows with their effective values, where the account comes from (`user file`, or
`--settings` when shadowed or when the user file has no `[accounts.<name>]` table; read-only), `used_by` from `model_keys_naming` plus the live session's main and
guardian, and the last probe result. The state machine still does no I/O.

**A read-only account** (shadowed or `--settings`) shows its detail with every field dimmed and
the footer "defined in --settings; edit it there". Log in, log out and test still work.

**The setup host** (`setup.rs`) gets every request. Renames and edits write the files as in
session, with no `AgentRuntime` effects. Each success re-resolves the main model, as the screen
already does after an add or log-in. `setup.rs` keeps its own `self.config` and
`self.model_override`: it applies the same `Config` rewrite as `account_renamed`
(`accounts::rename_in_config`, one shared function, not duplicated), plus `model_override`, and installs the returned `Account` into
`self.config.accounts` after every edit, before re-resolving.

### 5. Entry points and commands (`fontaine-tui/src/commands.rs`, `ui/`)

- **`/accounts [account]`** (new `Command::Accounts`, `MidTurn::No`) opens the screen, on the
  named account's detail when one is given.
- **`/login [account]`** opens the same screen and starts the log-in, as today.
- **`/logout [account]`** (new) opens the screen at the log-out confirmation. With no argument it
  opens the list like bare `/accounts`, where `o` logs out the chosen account.
- **`/model`** gets a last row in the picker, `manage accounts…`, that opens `/accounts`.
- **`/config`'s** `accounts` row becomes `Edit::OpenAccounts`, a new unit `Edit` variant next to
  `Picker` in `fontaine-sdk` (`config_catalog.rs:32-39`), mapped by `config_panel` to opening
  `/accounts`, as `Picker(ModelSlot)` is mapped (`config_panel.rs:223`). Enter on it opens
  `/accounts`.
- **`device_refused`:** `Accounts` and `Logout` join `Login` in the #907 arm, "is a form or flow a
  device cannot show yet". No new remote surface.
- **`ui/providers.rs` → `ui/accounts.rs`:** the host gains handlers for the new requests. Each
  one calls the SDK operation, then `runtime.account_changed` / `account_renamed`, then posts a
  transcript notice. The notices:
  - "renamed account `work` to `anthropic` (2 settings rewritten; the stored key moved)";
  - "`work`: base_url saved; the stored key was removed, log in again";
  - with `CredentialEffect` text appended as `credential_effects` does now.

  The rename handler also rewrites `from/…` entries in `RecentModels` (`recent.rs`, new
  `rename_account(from, to)`, saved like `record`), since `ModelPicker::recent_rows` skips
  entries whose account has no group.

### Security

- **Edits never widen what a project file can do.** Writes go only to the user file, the only
  writable scope where `[accounts]` is legal (besides `--settings`), and the screen never writes
  `--settings` or project files.
- **A credential only ever reaches the endpoint it was stored for.** Changing `base_url` deletes
  the credential before the write. A rename moves it only to a name with no existing entry.
  `kind` is not editable.
- **Secrets stay hidden.** The secret field is unchanged: a `Secret` with a redacted `Debug`,
  masked rendering, and a key that never reaches the transcript. `probe` and the detail pane
  never render a key, only its state.
- **The guardian stays fail-closed.** A guardian whose account edit breaks it fails closed
  (`Unavailable`). Nothing here touches the floor or the guardian's decision path.

## Mockups

These are self-contained HTML files in `tasks/918_accounts_screen_mockups/`, drawn in the
`dark-ansi` palette with the overlay's real border, title and footer conventions.

- **`option-a-two-pane.html`:** the layout in §4. The account list is on the left and the
  selected account's fields are on the right; Tab moves focus into the fields. Frames cover:
  - browsing;
  - field focus;
  - editing `base_url`, with the warning that the key will be dropped;
  - the result after saving, with its transcript lines;
  - a failed test;
  - a read-only `--settings` account;
  - the 80-column list → detail fallback.
- **`option-b-expanding-rows.html`:** the rejected alternative (see Decisions).
- **`flows-models-rename.html`:** what both options share:
  - the models editor (live listing, names the listing lacks, refusing to drop a model in use, a
    failed listing, `claude-subscription`);
  - rename (live name check, the confirmation listing everything that moves, the refusal when
    `--settings` names the account);
  - the refusal while background agents run.

## Implementation Steps

**Phase A — SDK**

1. `user_config.rs`:
   - `model_key_naming` → `model_keys_naming` (all matches, with list indices); `remove` uses the
     first one;
   - add `rename_account(path, from, to)` (table move plus reference rewrite, validated, one
     write).
2. `credentials.rs`: add `copy_entry_locked(data_dir, from, to, &Lock)`, which refuses when `to`
   exists; `remove` also calls `token_source::forget(data_dir, name)` (new, in
   `providers/token_source.rs`).
3. `account_fields.rs` (new) with `FIELDS` and its two coverage tests. Export it from
   `core.rs`.
4. `accounts.rs`:
   - add `set_field`, `set_table`, `set_models`, `rename` (taking the user-file agent types as
     `user_agents`), `rename_in_config`, `detail` and `AccountDetail`;
   - add `AccountsError::NameTaken` and `AccountsError::Dangling { keys: Vec<String> }` (the
     screen dispatches on both).
5. `models.rs`: add `Switcher::probe` and `Probe`, sharing the per-account listing body with
   `listings_within`. `agent/models.rs`: add `AgentRuntime::probe_account` (probe, then drop the
   account's cached listing).
6. `agent/models.rs`:
   - extract `rebuild_on` from `credentials_changed`;
   - add `account_changed`, `account_renamed` (calling `accounts::rename_in_config`, and
     `self.rebuild()` when a role was rewritten) and `check_edit`.
   - `account_renamed` also installs fresh roles: a `Switcher` setter in `models.rs`, a new
     `ModelChain` and `MainModel` swap, `setup.roles` / `setup.role_chains`, and `ChildContext`
     reading roles and chains through its switcher in `child_runner.rs` (`model_roles.rs` only
     if `RoleChains` needs a constructor).

**Phase B — TUI**

7. Rename `provider_dialog.rs` → `accounts_screen.rs` and `ProviderDialog` → `AccountsScreen`;
   update `lib.rs` (`pub mod provider_dialog` `:34`, `use` `:95`), `app.rs`, `view.rs`,
   `linear.rs`, `setup.rs`, `ui/providers.rs` and `ui/tests.rs`. A mechanical commit on its own. The overlay title
   (`view.rs:474`) becomes `accounts`.
8. Add the detail pane, field focus, field editors, the rename flow, the models editor, the probe
   and the wide and narrow layouts to `AccountsScreen`.
9. `ui/providers.rs` → `ui/accounts.rs`: handlers for the new requests and the live effects;
   `Probe` goes through `runtime.probe_account`.
10. `setup.rs`: route the new requests with no runtime effects; on rename, load the user-file agent
    types itself (`extensions::load`) for `accounts::rename`, apply `accounts::rename_in_config`
    to `self.config` (`model_override` is rewritten setup-locally) and install the returned
    `Account` after every edit.
11. `commands.rs`: add `Accounts` and `Logout` (parse, `BUILTINS`, `name`, `device_refused`; the
    last two matches are exhaustive), and the `dispatch_inner` / `run_immediate_inner` arms in
    `ui/mod.rs` (as `Login`, returning `AwaitingModal`). Keep `the_table_is_sorted_by_name` (`:1532`) green:
    `accounts` sorts before `add-dir`, `logout` between `login` and `loop`. Add `/accounts` and
    `/logout` to the hand-written list in `the_device_gate_classifies_every_command_form`
    (`:1910`). Update `/login`'s description to "log in to an account (opens /accounts)".
12. `model_picker.rs` / `ui/commands/model.rs`: the `manage accounts…` row.
13. `config_catalog.rs` / `config_panel.rs`: `Edit::OpenAccounts` on the `accounts` row. Add a `row!` arm for an editable `Shape::Map` row (the editable arm of
    the `row!` macro at `config_catalog.rs:247-265` hard-codes `Shape::Scalar`; the accounts row
    is at `:358`). Wire the dispatch the way `ConfigKey::OpenPicker` → `Action::OpenPicker`
    (`app.rs:128`, `:1669`) → `ui/mod.rs:1735` is: a `ConfigKey` variant, an `Action` variant
    (`app.rs`) and a `ui/mod.rs` dispatch arm that open `/accounts`; the exhaustive `ConfigKey`
    match in `ui/commands/config.rs:49` gains the new variant. Update `editable_rows_are_exactly_the_preference_set` (`:995-1018`) to add `"accounts"`.

**Phase C — Docs and plan**

14. Docs (see Documentation).
15. Master plan Decisions (see Decisions), and a CHANGELOG entry.

## Files to Modify

- `rust/fontaine-sdk/src/core/accounts.rs`
- `rust/fontaine-sdk/src/core/account_fields.rs` (new)
- `rust/fontaine-sdk/src/core/user_config.rs`
- `rust/fontaine-sdk/src/core/credentials.rs`, `core/providers/token_source.rs`
- `rust/fontaine-sdk/src/core/models.rs`
- `rust/fontaine-sdk/src/core/agent/models.rs`
- `rust/fontaine-sdk/src/core/child_runner.rs`, `core/model_roles.rs`, `core/agent/setup.rs`
- `rust/fontaine-sdk/src/core/config_catalog.rs`
- `rust/fontaine-sdk/src/core.rs`
- `rust/fontaine-tui/src/provider_dialog.rs` → `accounts_screen.rs`
- `rust/fontaine-tui/src/ui/providers.rs` → `ui/accounts.rs`
- `rust/fontaine-tui/src/setup.rs`
- `rust/fontaine-tui/src/lib.rs`, `app.rs`, `view.rs`, `linear.rs`, `ui/mod.rs`, `ui/tests.rs`
- `rust/fontaine-tui/src/commands.rs`
- `rust/fontaine-tui/src/config_panel.rs`, `ui/commands/config.rs`
- `rust/fontaine-tui/src/model_picker.rs`, `ui/commands/model.rs`, `recent.rs`
- `rust/fontaine-tui/tests/providers.rs` → `tests/accounts.rs`
- `rust/fontaine-tui/tests/setup.rs` (the overlay title assertion, `providers:` → `accounts:`)
- `docs/tui.md`, `docs/configuration.md`, `docs/providers.md`, `docs/remote.md`,
  `docs/architecture.md`, `docs/terminal.md`, `docs/index.md`, `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (Decisions)

## Decisions

Settled for this plan:

- 2026-12-14 (user): the layout is option A, two panes with a list → detail fallback under 100
  columns and in screen-reader mode; option B, expanding rows, is not built.
- No CLI (`fontaine accounts …`): the master plan's 2026-10-24 provider decision rules out a
  command-line credential path.
- AFK: a failed step-4 removal of `from`'s credential returns `Ok(Renamed)` with `old_entry_kept: Option<ConfigError>`, not `Err(CredentialKept)` — the settings are already renamed, so the host must still install the rename and words the warning itself.
- AFK: the in-session probe goes through a new public `AgentRuntime::probe_account` (probe, then drop the account's cached listing); the setup host calls `Switcher::probe` on the `Switcher` it already builds — `listings` is private and `switcher()` is `pub(super)`, so a TUI host can reach neither.
- AFK: the `/config` accounts row uses a unit variant `Edit::OpenAccounts`, with no target enum — one value needs no enum.
- AFK: `credentials::remove` evicts the `(data_dir, name)` `TokenSource` registry entry (new `token_source::forget`), with a test — one choke point covers rename, `base_url` changes, `remove`, log-out and `add` reusing a name, so a new account never inherits an old cached access token.

Lines to add to `tasks/fontaine_harness_plan.md` `## Decisions` (dated at merge):

- **Providers.** In-app account editing writes only the user file. Changing an account's
  `base_url` deletes its stored credential before the write. A rename copies the credential to
  the new name under `credentials.lock`, refuses when the new name already has an entry, and
  then removes the old entry. Reason: a credential only ever reaches the endpoint it was stored
  for (#918).
- **Providers.** A rename rebuilds every live client on the account instead of aliasing the old
  name. Reason: the shared OAuth `TokenSource` is keyed by account name (#918).
- **Providers.** Another running session still on the old name may refresh and rotate the moved
  OAuth token (`token_source.rs:146-160`, `:261`), leaving `to` signed out; the user logs in
  again. Accepted (#918).
- **TUI.** In-app account editing via `/accounts` supersedes the account part of the 2026-10-25
  `/config` read-only decision (the `accounts` row opens `/accounts`). Reason: the screen
  validates every edit like a config load and writes only the user file (#918).
- **TUI.** `/accounts` replaces the `/login` dialog, and `/logout` is added as a shortcut into it.
  This supersedes the 2026-10-24 line "`/logout` is not implemented, because the `/login` dialog
  already logs out". Claude Code has `/logout`, and it has no multi-account manager to compare
  `/accounts` with (#918).

## Documentation

- **`docs/tui.md`:**
  - "Managing providers" becomes "Managing accounts" (the links to `tui.md#managing-providers`
    at `configuration.md:1637` and `tui.md:841` follow the new anchor; the mentions at `:627` and
    `:1030` say the accounts screen): the two layouts, the keys, the field
    editors, rename, the models editor, test, read-only accounts;
  - `/login` and `/logout` described as shortcuts;
  - the slash-command table gains `/accounts` and `/logout`;
  - "Choosing a model" (`:990-1006`) gains a bullet for the picker's last row, `manage
    accounts…`, which opens `/accounts`;
  - "Settings panel" (`:1077-1080`): the row count ("Thirteen rows can be changed") gains the
    `accounts` row, the read-only sentence that says account keys take a deliberate
    settings-file edit goes, and the editable-keys table gains `accounts`.
- **`docs/configuration.md`:**
  - replace "the account setup flow … writes only `kind` and `base_url`" (`:213-215`, below the
    `[accounts.<name>]` key table) with what
    `/accounts` writes and that `kind` and accounts defined in `--settings` stay hand-edited;
  - the Credentials section (`:1637-1641`) gains rename and the `base_url` rule.
- **`docs/providers.md`:** where it says "Key from `api_key_env` or `/login`" (`:42`, `:79`, `:93`)
  and "sign in with `/login <account>`" (`:146`), add "Add the account, edit its keys and sign in
  from `/accounts`."
- **`docs/architecture.md`:** `:29` describes the accounts module as "the account operations
  behind the provider dialog"; it says "the accounts screen" and mentions edit, rename, probe and
  the `account_fields` key table. `:32` names the `provider_dialog` module; it becomes
  `accounts_screen`, opened by `/accounts`.
- **`docs/terminal.md`:** `:253` "a field of the provider dialog" becomes "the accounts screen".
- **`docs/index.md`:** the command summary (`:46`) gains `/accounts` and `/logout`.
- **`docs/remote.md`:** add `/accounts` and `/logout` to the #907 "form or flow" row of the
  refused-commands table (`:309`).
- **`CHANGELOG.md`:** an entry.

## Testing Strategy

All unit and integration tests run with no live provider: `wiremock` for listings and
`rig_core::test_utils` models.

**Unit tests, SDK:**

- `user_config::rename_account`:
  - moves the table with its comments and position;
  - rewrites every reference shape: `[model] model` string and list, `[guardian] model`,
    composition `model` and `reads`, `[models.roles]` lists, `[agents.types.*] model`;
  - leaves an unrelated `other/work-x` value alone;
  - refuses a file that would not validate, and then writes nothing.
- `model_keys_naming` returns every match; `remove` still refuses on the first.
- `RecentModels::rename_account` rewrites `from/…` entries of both lists and keeps the rest.
- `credentials::copy_entry_locked`:
  - copies API-key and OAuth entries;
  - refuses an existing target;
  - leaves the file untouched on a parse error.
- `credentials::remove` evicts the registry entry: register an OAuth `TokenSource` under
  `(data_dir, name)`, remove the credential, then `TokenSource::shared` for that name with other
  tokens returns a new source serving the new tokens, not the old cached access token.
- `accounts::rename`:
  - name rule, `NameTaken` when the credentials file has the target, `Dangling` when a
    `--settings` role, a project-local `model` or a `user_agents` entry names the old account,
    shadowed refused, `from` with no table in the user file refused;
  - `rename_in_config` rewrites every reference shape (accounts, roles, model, `guardian.model`,
    composition models, `agents.types[*].model`) and leaves `other/…` values alone;
  - **write ordering:** with the settings write made to fail (`#[cfg(unix)]`: a read-only parent directory, since the
    atomic write replaces a read-only file), the
    credential exists only under `from` (the `to` copy is cleaned up, so a retry is not
    `NameTaken`) and the settings are unchanged; with the final credential
    removal made to fail, the result is `Ok(Renamed)` with `old_entry_kept` set, and the settings
    are renamed. This is a
    silent-failure class (a lost key), so it is pinned automatically.
- `accounts::set_field`:
  - changing `base_url` removes the credential and the file holds the new URL;
  - a removal failure aborts before the write, and the key stays on the old URL;
  - an invalid `base_url` is refused and the credential is kept;
  - an unchanged `base_url` keeps the credential;
  - `api_key_env` and network keys keep it;
  - a key where `applies` is false is refused;
  - the returned `Account` equals the user file's table.
- `account_fields`: the two coverage tests (every field has a row; `applies` agrees with
  `check_account` for every kind).
- `Switcher::probe` against `wiremock`: listed, 401 → `Unauthorized`, timeout, explicit `models`
  ignored. `AgentRuntime::probe_account` drops the account's cached listing.
- `AgentRuntime`:
  - `account_renamed` moves `models.main.reference`, `main_chain`, roles and the guardian label,
    rebuilds the main model on the new name, drops the `from` listing and rebuilds the agent
    types, including `agents.types[*].model` (no `from/…` model left in either), and a subagent on
    a role resolves to the new name;
  - `account_renamed` updates the shared `Switcher`'s config copy: the guardian and the main
    model rebuild on `to` and succeed;
  - `account_renamed` with the advisor role on the renamed account and the main model on another
    account: the rebuilt advisor resolves to the new name;
  - `account_changed` / `account_renamed` rebuild and reinstall the guardian composition when a
    composition reader uses the account;
  - for an OAuth account, the rebuilt client's `TokenSource` is the one registered under the new
    name (the OAuth hazard, pinned);
  - `check_edit` refuses a `models` narrowing that drops the main model, the guardian or a role
    entry, and refuses any edit while a background agent runs (not for a shell job alone).

**Unit tests, TUI** (`accounts_screen.rs`, the pure state machine as the provider dialog is tested
today):

- the key flows emit the right requests (field focus, each editor kind, rename with its
  confirmation, models toggling and the empty-list refusal, `Del` resets);
- read-only accounts emit no edit requests;
- the narrow and wide renders at fixed widths;
- `parse_command` for `/accounts`, `/logout` and `/login`;
- `device_refused` for the new commands.

**Integration tests** (`fontaine-tui/tests/accounts.rs`, the `ui.send` harness of today's
`tests/providers.rs`): a session on a wiremock `openai-compatible` account, then:

- rename it, and check that the next turn goes out (the live rebuild) and that the user file and
  `credentials.toml` hold the new name;
- edit `base_url`, and check that `credentials.toml` has no entry for the account and the next
  request reaches the new `base_url`'s wiremock without an `Authorization` header
  (`openai-compatible` takes an optional key);
- narrow `models` through the editor, and check that `/model` lists only those;
- rename an `opencode-go` account whose stored tokens have `extra["server"]` pointing at
  wiremock (`GoRefresher` uses it, `opencode_go.rs:250-268`) and an expired `expires_at`, run a
  turn, and check that `credentials.toml` holds the rotated pair under `to` only.

These need the real host wiring between the screen, the SDK and the runtime, which no unit test
spans.

## Manual Verification

1. In a real tmux at 120×40 and at 80×24, run `cargo run -p fontaine`, then `/accounts`.
   - Expected: the wide layout with two panes at 120 columns. At 80 columns, the list alone, and
     Enter opens the detail.
   - Neither layout leaves stray rows in scrollback when the overlay closes.
   - Why not automated: `AGENTS.md` requires terminal layout bugs to be reproduced in tmux, and
     scrollback behaviour is not visible in `TestBackend`.
