# Plugins Screen Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1069

## Overview

`/plugins` becomes a full-screen dialog, in the shape of `/accounts` and `/roles`, that views and
manages what is installed: each installed plugin with its pin, enabled state, auto-update, held or
staged revision and component counts; each registered marketplace with its url, pin and the
plugins it offers (installed ones marked, the rest installable from here); and each plugin's
skills with the trust recorded for them, which can be granted and re-trusted through the existing
trust dialog and revoked through the screen's own `y`/`n` confirmation. Every action drives the
same code path and the same install, update and trust-grant dialogs as the `/plugin` and `/skills
trust` text commands, which keep working unchanged; uninstall, marketplace removal and trust
revocation, for which the text commands confirm nothing, ask the screen's own `y`/`n` confirmation
(bare `/plugin` keeps printing the text report, so devices and scripts lose nothing).

## Current State

- **`/plugins` is a text report.** `Command::Plugins` (`rust/fontaine-tui/src/commands.rs:648`) is
  `MidTurn::Yes` and dispatched through `run_immediate_inner` (`ui/mod.rs:1596`) to `Ui::plugins`
  (`ui/commands/reports.rs`), which prints `reports::plugins` (`reports.rs:425`): one line per
  installed plugin with its loaded component counts. It shows no marketplaces, no
  `held_pin`/`staged_pin`/`auto_update`, and nothing about skill trust.
- **Management is text-only.** `/plugin` (`ui/commands/plugin.rs:126`) parses `install`,
  `uninstall`, `update`, `enable`, `disable`, `marketplace add|list|update|remove`. Each mutating
  arm checks `plugins_idle` (`plugin.rs:97`) and runs its operation; `/plugin` bare lists like
  `/plugins`.
- **The confirmation dialogs already exist and are drawn above whatever is open**:
  `confirm_plugin` (`plugin.rs:206` → `plugin_prompt.rs`, `Dialog::Plugin`, `Action::Dialog(
  DialogAnswer::PluginApprove)`) and `ask_skill_trust` (`plugin.rs:238` → `skill_trust_prompt.rs`,
  `Dialog::SkillTrust`, `DialogAnswer::SkillTrust`). `/skills trust` (`ui/commands/skills.rs`)
  resolves targets through `skill_trust::trust_targets` (`skill_trust.rs:194`), filters the
  already-trusted, shows the same prompt and records with `skill_trust::trust` + `runtime.state.
  record_skill_trust`. The CLI's `fontaine plugin trust|untrust` exposes revocation
  (`skill_trust::untrust`, `skill_trust.rs:350`) but the TUI has no revocation command.
- **Core operations** live in `fontaine-sdk/src/core/plugin_ops.rs`: `prepare_install` :739,
  `commit_install` :806, `uninstall` :860, `prepare_update` :942, `commit_update` :1018,
  `add_marketplace` :1078, `update_marketplace_named` :1264, `remove_marketplace` :1333,
  `set_enabled` :1356, `read_catalog` :283. The per-entry auto-update toggles are still in the bin
  crate (`rust/fontaine/src/plugin.rs` `set_marketplace_auto_update` :446,
  `set_plugin_auto_update` :463, both `opt_out`: `yes` → `None`, `no` → `Some(false)`), which
  `fontaine-tui` cannot call.
- **State the dialog must show** is already in the session: `plugins::Registry` (plugin entries
  with `enabled`, `approved`, `held_pin`, `staged_pin`, `auto_update`, and marketplace entries with
  `auto_update` and `staged_pin` — `core/plugins/registry.rs:27,30`), `Config.hooks`,
  `Config.mcp_servers`/`mcp_origins`, `Extensions` (`skills`, `agent_types`, `output_styles`,
  `trusted`, and the `Extensions::trust_state` method, `extensions.rs:113-115`), and the global
  default `config.plugins.auto_update` (`core/config/merged.rs:222`). `plugin_auto_update.rs`
  stages validated revisions in the background and records a `held_pin` when the executable
  surface changed; its notices already point at `/plugin update <name>` and `/reload-plugins`.
- **Full-screen dialog precedent.** `roles_screen.rs` (state machine) + `ui/roles.rs` (host) and
  `accounts_screen/` + `ui/accounts.rs`. Wiring a screen touches: `App` fields (`app.rs:497-500`),
  `Layer` (`overlays.rs`), key routing (`app.rs:1809-1837`), paste (`app.rs:1429-1435`), drawing
  (`view.rs:536-559`), `SessionChange` + queueing (`ui/actions.rs:40-55`, `ui/mod.rs:1665-1680`) and
  the `common_action_now` arm that runs the request (`ui/actions.rs:63-85`), command dispatch
  (`ui/mod.rs:1405-1412`), `lib.rs` module list. A modal `Dialog` ranks above all
  of them in `App::layers` (`overlays.rs:71-95`), and `overlay_in` (`view.rs:369`) renders only
  `app.top_layer()`, so a dialog takes the plugins screen's place rather than drawing over it: the
  screen survives in state and returns unchanged when the dialog closes, as with accounts and roles
  today.
- **Device matrix** (`commands.rs:262-315`, `commands/device_tests.rs`): `/plugins` and bare
  `/plugin` are allowed on a device today; `/plugin <subcommand>` and `/skills trust` are refused
  as `NotMirrored` (#907).
- Docs: `docs/plugins.md` "In the terminal UI" (:141), `docs/tui.md` command rows (:868-869, :875)
  and the "Managing accounts" / "Managing model roles" sections (:1142, :1298).

## Design

### 1. Rows: one builder for the screen and the report (`core/plugin_rows.rs`)

A new `fontaine-sdk/src/core/plugin_rows.rs`, pure (no IO), returning what both the screen and
`reports::plugins` show, so the session-side component counting `reports::plugins` does exists
once; `fontaine/src/plugin.rs::component_counts` reads the checkout through
`plugins::build_plugin`, counts more (and returns `None` when it cannot), so it stays as it is:

```rust
pub struct PluginData {
    pub plugins: Vec<PluginRow>,
    pub marketplaces: Vec<MarketplaceRow>,
    pub trust_warning: Option<String>,     // unreadable skill-trust.toml, once
}

pub struct PluginRow {
    pub name: String, pub marketplace: String, pub source: String, pub pin: String,
    pub enabled: bool,
    pub auto_update: AutoUpdate,           // On | OffOptOut | OffGlobal
    pub held_pin: Option<String>, pub staged_pin: Option<String>,
    pub counts: ComponentCounts,           // skills, agents, styles, hooks, servers
    pub skills: Vec<PluginSkillRow>,       // loaded skills only (a disabled plugin has none)
}

pub struct PluginSkillRow {
    pub name: String, pub description: String,
    pub trust: TrustState,                 // from the record just read off disk
    pub in_session: TrustState,            // what the running session honours
    pub trustable: bool,                   // declares allowed-tools or ${VAR} entries; display marker only
}

pub struct MarketplaceRow {
    pub name: String, pub url: String, pub pin: String,
    pub auto_update: AutoUpdate,
    pub staged_pin: Option<String>,
    pub offered: Option<Vec<OfferedPlugin>>,  // None when the catalog could not be read
    pub catalog_error: Option<String>,
    pub installed: Vec<String>,            // installed plugin names from this marketplace
}

pub struct OfferedPlugin { pub name: String, pub installed: bool }

pub enum AutoUpdate { On, OffOptOut, OffGlobal }
```

`#[allow(clippy::too_many_arguments)]` — nine inputs, one from each surface the host already
holds — `rows(&Registry, &Extensions, &Hooks, &BTreeMap<String, McpServer>, &BTreeMap<String,
Origin>, &TrustedSkills /* fresh record */, Option<String> /* the unreadable trust-record warning */,
bool /* global */, &BTreeMap<String, Result<Catalog, String>>)`
does the work; the host reads `skill_trust::load(config_dir)` and each marketplace's catalog
through `plugin_ops::read_catalog(marketplace_dir(config_dir, name))` (the same reads and the same
warnings `marketplace_list` already does) and passes the results in, so the builder stays pure and
testable. `reports::plugins` is rewritten to format only the plugin rows of `PluginData` with its
current line format unchanged, passing no fresh trust-record or catalog reads (empty maps), so bare
`/plugin` stays the cheap registry-only read it is today and keeps printing it.

Trust state is read from the record for the dialog (that is what the user is managing), and
`in_session` marks where the session still honours the opposite: granting shows `trusted (reload
to apply)`, revoking shows `untrusted (reload to apply)` until `r` or the next session start.

### 2. The screen: `rust/fontaine-tui/src/plugins_screen.rs`

A pure state machine like `roles_screen.rs` (keys and outcomes in, requests out; no file, network
or session access). One grouped list on the left — heading `installed` (every plugin, then `+ add
marketplace`), heading `marketplaces` (every marketplace) — and the selected entry in full on the
right, from 100 columns (`WIDE_MIN`); narrower and in screen-reader mode the list alone, Enter
opens the entry, Esc goes back. `PluginsScreen::new(data)`, `handle_key`, `handle_paste`,
`finish(outcome)`, `body_as(width, max_rows, theme, linear)`, `field()`, `footer()` mirror the
accounts/roles screens.

Detail, plugin row: name · marketplace · enabled/disabled; source; pin; update line (`up to date`
| `staged <pin>` | `held <pin>` | both, with no key hints: `r` and `u` are bound in the list only,
so each state's footer names only the keys that state binds); auto-update shown
with its source (`on`, `off (opt-out)`, `off ([plugins] auto_update)`); component counts; then the
plugin's skills, selectable: trust mark (`● trusted`, `● changed (re-trust)`, `○ untrusted`, with
`(reload to apply)` when `trust != in_session`), name, and trustable marker.

Detail, marketplace row: name; url; pin; update line (`up to date` / `staged <pin>`); auto-update;
installed plugins from it; `Offers` — every catalog plugin selectable, installed ones marked
`installed`, the rest `Enter install`; a catalog that could not be read shows its error line
instead.

Detail, `+ add marketplace`: nothing; Enter opens the add form.

When `PluginData.trust_warning` is set — the trust record could not be read, so every skill shows
untrusted — the screen shows it once under the list in the warn colour, on the notice line, until
an action's `Notice` replaces it; the host also warns the transcript with the same text (§3).

Requests and outcomes:

```rust
pub enum PluginsKey {
    None, Close,
    ToggleEnabled { plugin: String, enabled: bool },
    Update { only: Option<String> },              // None = every plugin
    Uninstall(String),
    Install(String),                              // "<name>@<marketplace>"
    MarketplaceUpdate(Option<String>),
    MarketplaceRemove(String),
    MarketplaceAdd { source: String, name: Option<String> },
    SetAutoUpdate { target: AutoTarget, on: bool }, // Plugin(String) | Marketplace(String)
    Reload,
    Trust(String),                                // "<plugin>:<skill>" or "<plugin>:*", as /skills trust takes it
    Untrust(String),                              // skill name to revoke
}

pub enum Outcome {
    Rows(PluginData),                             // refresh; keeps selection by name and focus
    Notice { text: String, failed: bool },        // the line under the list; failures in the warn colour
}
```

A failed `Notice` (`failed: true`) that arrives while the add-marketplace form is open sets that
field's error and keeps the form, as `AccountsScreen::fail` does.

Keys:

| Where | Key | Request |
|---|---|---|
| List | ↑↓ PgUp/PgDn `k`/`j` | move |
| List | Tab, →, Enter (narrow), Enter on a row in wide too | enter the detail (focus moves to the right pane, or opens the detail screen when narrow) |
| List | Esc | Close |
| List, plugin row | `e` | ToggleEnabled (flip) |
| List, plugin row | `u` | Update { only: Some(name) } |
| List | `U` | Update { only: None } |
| List, plugin row | `x` | confirm `Uninstall plugin \`name\`?`, then Uninstall |
| List, marketplace row | `u`, `a`, `x` | MarketplaceUpdate(Some(name)), SetAutoUpdate, confirm then MarketplaceRemove |
| List, `+ add marketplace` | Enter | `Name { source }` text screen → `Name { name, optional }` → MarketplaceAdd |
| List | `a` | SetAutoUpdate on the selected plugin or marketplace (flip the override); on an `off ([plugins] auto_update)` row, a notice that `[plugins] auto_update = false` governs |
| List | `r` | Reload |
| Detail (plugin) | ↑↓ | move between skills |
| Detail (plugin), skill row | `t` | Trust("<skill name>") — mirrors `/skills trust`, not gated on `trustable` |
| Detail (plugin, enabled) | `T` | Trust("<plugin>:*") (a disabled plugin's detail binds no `T`) |
| Detail (plugin), skill row | `x` | confirm `Revoke the trust of \`name\`?`, then Untrust(name); bound on every skill row, including one with no trust record |
| Detail (marketplace) | ↑↓ PgUp/PgDn | move between offered plugins |
| Detail (marketplace), offered row | Enter, `i` | Install("<name>@<marketplace>") on a row not installed; a notice on one already installed |
| Detail | Esc | back to the list |

The `U` (`Update { only: None }`) notice is the per-plugin outcome lines — `plugin \`{name}\` moved
to <pin>`, `plugin \`{name}\` is already up to date (<pin>)`, `update of \`{name}\` cancelled`, or
`/plugin update {name}: <error>` — one per plugin in order, joined into the single notice, with
`failed: true` when any plugin failed or the registry could not be read, and `failed: false`
otherwise; with no plugins installed it is `no plugins are installed`.

Every request sets `busy` (keys ignored except Esc, as accounts/roles); `Outcome::Notice` clears
it and `Outcome::Rows` on its own does not, as with accounts and roles. The host delivers one
`Rows` refresh plus the request's final `Notice` when the shared body returns, so the screen
stays busy until that `Notice` clears it. The confirmations for uninstall, marketplace remove and
trust revoke are the screen's own two-line `y`/`n` prompt; install, update and trust *grants* are
the existing `plugin_prompt` and `skill_trust_prompt` dialogs, opened by the host in place of the
screen, which returns unchanged when the dialog closes.

### 3. The host: `rust/fontaine-tui/src/ui/plugins.rs`

- `open_plugins(runtime)`: reads `Registry`, the fresh trust record (a warning from
  `skill_trust::load` is warned to the transcript with `transcript.warning(message, None)`, as
  `/plugin install` does, and carried in `PluginData.trust_warning` for the screen), the catalogs
  (each failure warned to the transcript and carried in the row), builds `PluginData`, sets
  `app.plugins = Some(PluginsScreen::new(data))`. A registry that cannot be read is reported
  through the transcript as `cannot read the plugin registry: <chain>` and no screen opens, as
  `open_roles` does.
- `plugins_request(runtime, request)`: a loop like `accounts_request`. Each mutating request except
  `Trust` and `Untrust` first calls `plugins_idle(runtime, "/plugins")`, refactored to return the
  refusal text while still printing it to the transcript as it does today; when subagents are live
  the action is refused and the host passes that same string to the screen's notice (viewing still
  works). Trust grants and revocations change nothing loaded until a reload, so they are not
  guarded, as `/skills trust` is not. `plugins_idle` runs when a request arrives, never while a
  dialog is open. Each shared body keeps its own reload decision exactly as today — install,
  update, uninstall and toggle reload; marketplace, auto-update and trust operations do not — and
  the host reloads only for `Reload`, the one request with no shared body: `reload_plugins`
  returns the `ReloadReport` that `reload_extensions` returns instead of discarding it — the type
  is `pub` in `core/agent/reload.rs:170` but `core/agent.rs:102` re-exports only `STALE_NOTE`, so
  it is re-exported there too — and that arm words its notice from that report, `report.lines`
  joined for the text and `report.failed` for `failed`, since `finish_report`
  (`core/agent/reload.rs:602-613`) already sent those lines to the transcript and a refused reload
  returns before it with `report.failed = true` and its reason in `report.lines` (`refuse_reload`,
  `:357-364`); when subagents are live the notice is instead the `plugins_idle` refusal text with
  `failed: true`. The notice is delivered together with the `Rows` rebuild from a fresh registry
  read, which clears `busy`.
- **One implementation per operation.** The bodies in `ui/commands/plugin.rs` are refactored so the
  text commands and the dialog call the same method: `plugin_install` (:265), `plugin_update`
  (:393), `plugin_uninstall` (:505), `plugin_toggle` (:542), `marketplace_add` (:569),
  `marketplace_update` (:640), `marketplace_remove` (:674). Each writes every line it reports to
  the transcript inline, through the same `transcript.notice` / `transcript.error` it uses today
  and in the order it does today — the warnings, the approval summary, the "already up to date"
  and "cancelled" notices, the "moved to" lines and the errors — and returns only its outcome
  notice (the text plus `failed`, for the screen) and, where it opens a dialog, the quit signal
  `confirm_plugin` / `ask_skill_trust` raise today. No body returns a line list and the command
  handlers print nothing extra; they turn the quit signal into `ControlFlow::Break(())`, and the
  dialog host shows the returned notice on the screen.
  `confirm_plugin` (:206) and `ask_skill_trust` (:238) are reused unchanged. A reused dialog
  answering `Action::Quit` makes the host latch `request_quit`, as the accounts
  sign-in flow does: a request handled from `drain_deferred` has no `ControlFlow` to break.
  `plugins_idle` (:97), `apply_plugin_changes` (:109), every shared operation body (`plugin_install`,
  `plugin_update`, `plugin_uninstall`, `plugin_toggle`, `marketplace_add`, `marketplace_update`,
  `marketplace_remove`) and the extracted trust method become `pub(crate)` for the host.
- **Trust.** The `/skills trust` resolution, prompt and record flow in `ui/commands/skills.rs` is
  extracted into a method taking the target string and the `TrustedSkills` record whose untrusted
  skills it selects, writing its lines to the transcript inline as today (the multi-skill
  `describe_many` summary, before the dialog) and returning only its outcome notice plus the quit
  signal, as the other shared bodies do (so `PluginsKey::Trust` can hand the screen its
  `Outcome::Notice`); `/skills trust` and `PluginsKey::Trust` both call it, `/skills trust` passing
  `&extensions.trusted` and `PluginsKey::Trust` re-reading `skill_trust::load(runtime.config_dir())`
  when the request arrives — nothing retains the record `open_plugins` read, and the session's
  `runtime.extensions().trusted` is the stale snapshot — warning the transcript when that load
  carries a warning and passing the record it returned, so `t`/`T` grants whatever the row shows as
  untrusted or stale. `PluginsKey::Untrust(name)` calls
  `skill_trust::untrust(config_dir, &[name])`; when the returned missing list contains `name`, it
  warns, reports a no-record notice for `name` and records nothing; on `Err`, it warns the
  transcript with `chain(&e)`, delivers `Outcome::Notice { text, failed: true }` carrying that
  text, records no `untrust` ledger entry and shows no revoked notice; otherwise it records the
  removal and reports "revoked the trust of `name`; it takes effect after /reload-plugins or from
  the next session start".
- `Close` clears `app.plugins`.

### 4. Commands, devices and the text forms (`commands.rs`, `ui/mod.rs`)

- `Command::Plugins` (`commands.rs:648`) becomes `MidTurn::No` (a dialog takes the keyboard, so it
  opens only between turns, as `/accounts` and `/roles` do) and is dispatched with
  `Continue(CommandOutcome::AwaitingModal)` after `open_plugins`. It leaves `run_immediate_inner`
  (`ui/mod.rs:1596` keeps only `Command::Plugin(_) => self.plugins(runtime)`, the bare-`/plugin`
  report) and the immediate list at `ui/mod.rs:1536`. The `BUILTINS` entries for `plugins`
  (`commands.rs:649-654`: its `description` names the dialog, its `hint` stays `None`) and `plugin`
  (:641-647: the description keeps the bare form printing the list and points at `/plugins` for the
  screen), and `Command::Plugins`'s doc comment (:68), are reworded to describe the dialog.
- `Command::Plugins.device_refused()` becomes `NotMirrored { what: "is a form or flow a device
  cannot show yet", issue: 907 }`, joining `Accounts`/`Roles`, and the `plugins` entry is removed
  from `DEVICE_COMMANDS` (`rust/fontaine-android/src/commands.rs`) so the Android picker stops
  offering it. The host↔device parity test
  `the_device_command_picker_is_exactly_what_the_host_offers`
  (`rust/fontaine-tui/src/remote/event.rs:1131-1144`, comparing `DEVICE_COMMANDS` with the host's
  `device_offered` rows) passes unchanged once that entry is gone. Bare `/plugin` and `/skills`
  stay allowed on a device and unchanged.
- `/plugin <subcommand>` and `/skills trust` keep their parsing, their output and their guards, and
  the marketplace commands now also record their changes through the shared body (§5). No
  new text subcommand is added; the dialog gains no capability the text commands lack except the
  per-entry auto-update flip (core `set_*_auto_update` below) and revocation, which the CLI
  already has.

### 5. Records and audit

Every change the dialog makes is recorded as the text commands record theirs, through the shared
methods: install/update/uninstall/enable/disable use `runtime.state.record_plugin_change`
(`gate.rs:1045`), trust grants use `record_skill_trust` (`gate.rs:820`). The `reload` record is not
a shared TUI body: the SDK's `AgentRuntime::finish_report` (`core/agent/reload.rs:602-608`)
already writes it when the reload report has lines. Marketplace changes are
recorded by neither path today (`/plugin marketplace add|update|remove` run them without a
record, `plugin.rs:569`, `:640`, `:674`) and auto-update flips by no path at all, so both are
recorded now through `record_plugin_change` with op `marketplace-add`, `marketplace-update`,
`marketplace-remove`, `auto-update`; trust revocation with op `untrust` and the skill name in the
`plugin` field. `Record::PluginChange` (`ledger.rs:156`) keeps its shape (no schema change); its
doc comment and the `gate.rs` wording list the ops. Recording a marketplace change supersedes the
master plan's 2026-11-09 (#559) line that `Record::PluginChange` is not recorded for one; the
superseding line is named under Documentation.

### 6. Core op additions (`core/plugin_ops.rs`)

`set_plugin_auto_update(config_dir, name, on: bool, global: bool) -> Result<AutoUpdate>` and
`set_marketplace_auto_update(config_dir, name, on: bool, global: bool) -> Result<AutoUpdate>` are
moved from `fontaine/src/plugin.rs` into `plugin_ops`, under the registry lock and with the
registry validation the other setters have: `on` clears the override (`None`), `off` writes
`Some(false)`, an unknown name is an error naming it ("no plugin named `x` is installed"). Each
returns the entry's resulting effective state (`On`, `OffOptOut` or `OffGlobal`), computed from the
override it wrote and the `global` the caller passed: the registry stores only the opt-out and the
global `[plugins] auto_update` lives in the user config, which `plugin_ops` does not read (as
`rows` takes it as a `bool`). The callers pass it — the dialog host from
`runtime.config.plugins.auto_update`, the CLI from its loaded config — so each words its notice
from the returned state rather than from the requested setting. The CLI's `set_plugin_auto_update` /
`set_marketplace_auto_update` become thin printers in `fontaine/src/plugin.rs`, the same way
`set_enabled` already is.

The `fontaine plugin` CLI loads no config today: `plugin::run(args: &PluginArgs, host: &Host)`
(`fontaine/src/plugin.rs:31`) is called from `lib.rs:445-446` before the session config load and
receives no `Cli`. So `plugin::run` takes `cli: &Cli` (its call site passes `&cli`) and the two
auto-update arms load the merged config with `config::load(&load_params(cli, host, &dirs))`, as
`mcp_cmd.rs:114` does, passing `config.plugins.auto_update`; a config that fails to load fails that
command with its error chain and `EXIT_CONFIG` rather than assuming the global is on.

## Mockups

- `tasks/1069_plugins_screen_mockups/option-a-two-pane.html` — the chosen layout: one grouped list
  (installed plugins, `+ add marketplace`, marketplaces) with the selection in full on the right,
  the five states that matter (browsing with staged and held markers, skill detail focus, a
  marketplace's offered plugins, the approval dialog, the narrow/linear flow); the approval-dialog
  state is illustrative only, since the dialog replaces the screen while it is open.
- `tasks/1069_plugins_screen_mockups/option-b-tabs.html` — the alternative: tabs for Plugins,
  Marketplaces and Skills, each a full-width list.

The key table in §2 is the contract; the mockups' footers and row key hints are illustrative
wherever they differ from it.

## Implementation Steps

1. **Core rows.** Add `core/plugin_rows.rs` (`PluginData`, `PluginRow`, `PluginSkillRow`,
   `MarketplaceRow`, `OfferedPlugin`, `AutoUpdate`, `ComponentCounts`, `rows`), declare it in
   `core.rs`, unit-test it. Rewrite `reports::plugins` onto it with the same output.
2. **Core auto-update setters.** Move the two setters from `fontaine/src/plugin.rs` into
   `plugin_ops` as `set_plugin_auto_update` / `set_marketplace_auto_update`, each taking the
   caller's `global: bool` and returning the resulting `AutoUpdate`; `plugin::run` gains `cli:
   &Cli` (and its call site in `lib.rs` passes it), the two auto-update arms load the merged config
   through `load_params` as `mcp_cmd` does and pass `config.plugins.auto_update`, a load failure
   failing that command with its chain and `EXIT_CONFIG`, and the CLI prints its line from the
   returned state; delete the now-unused `lock_registry`, `read_under_lock`, `write_under_lock`,
   `opt_out` and `toggle_word` helpers and the `Registry` import from `plugin.rs`; unit tests for
   both semantics, the returned state for either `global`, and the unknown-name error.
3. **Shared command bodies.** Refactor `ui/commands/plugin.rs` so each operation writes its lines
   to the transcript inline and returns its outcome notice plus the quit signal, its command arm
   breaks on quit, and marketplace/auto-update changes record a `PluginChange`;
   extract the `/skills trust` flow from `ui/commands/skills.rs` into a method both the command
   and the host call. Keep every existing message and test green.
4. **The screen.** Add `plugins_screen.rs` (state machine, rendering, footer, field echo, tests)
   and `pub mod plugins_screen` in `lib.rs`.
5. **Host and wiring.** Add `ui/plugins.rs`; `App.plugins`, `SessionChange::Plugins(PluginsKey)` +
   `pending_plugins` queue (its initializer in the exhaustive `Ui { … }` literal in `ui/tests.rs`
   and its clear in `request_quit`, as `pending_accounts`/`pending_roles` have), `Layer::Plugins`
   in `overlays.rs` (not a prompt), key and paste routing in `app.rs`, the `view.rs` arm
   (`Overlay::new("plugins", ...)`, `field()`), the `common_action_now` arm
   (`SessionChange::Plugins(request) => self.plugins_request(runtime, request).await`) beside the
   queueing arm in `ui/actions.rs`, `drain_deferred` and `run_immediate_inner` in `ui/mod.rs`.
   `reload_plugins` returns its `ReloadReport` instead of `()`, and `core/agent.rs` re-exports
   `ReloadReport` beside `STALE_NOTE`, so the `Reload` arm can word its notice from the report
   (§3). Move the `marketplace()` fixture from `tests/plugins_live.rs` into `tests/common/mod.rs`
   as `pub`, so `tests/plugins_screen.rs` can share it; `install_pair_untrusted` stays in
   `plugins_live.rs`, where its four callers drive the text command.
6. **Commands and devices.** `/plugins` opens the dialog (`MidTurn::No`, `AwaitingModal`,
   `device_refused` → #907); drop the `plugins` entry from `DEVICE_COMMANDS`
   (`rust/fontaine-android/src/commands.rs`), which the parity test
   `the_device_command_picker_is_exactly_what_the_host_offers`
   (`rust/fontaine-tui/src/remote/event.rs:1131-1144`) then passes as it is; reword the `plugins`
   and `plugin` `BUILTINS` entries and `Command::Plugins`'s doc comment; update
   `commands/tests.rs`, `commands/device_tests.rs` and the layer matrix tests in `app/tests.rs`.
7. **Docs and master plan.** `docs/plugins.md`, `docs/tui.md`, the master plan's Decisions; the
   `CHANGELOG.md` bullet is the `pr` stage's step.

## Files to Modify

- `rust/fontaine-sdk/src/core/plugin_rows.rs` (new), `core.rs`, `core/agent.rs`,
  `core/plugin_ops.rs`, `core/ledger.rs` (doc comment), `core/gate.rs`, `core/plugin_ops/tests.rs`
- `rust/fontaine/src/plugin.rs`, `rust/fontaine/src/lib.rs`
- `rust/fontaine-tui/src/plugins_screen.rs` (new), `ui/plugins.rs` (new), `lib.rs`, `app.rs`,
  `overlays.rs`, `view.rs`, `commands.rs`, `commands/tests.rs`, `commands/device_tests.rs`,
  `ui/mod.rs`, `ui/actions.rs`, `ui/commands/plugin.rs`, `ui/commands/skills.rs`,
  `ui/commands/reports.rs`, `reports.rs`, `ui/tests.rs`, `app/tests.rs`
- `rust/fontaine-tui/tests/plugins_screen.rs` (new), `tests/plugins_live.rs`,
  `tests/common/mod.rs`
- `rust/fontaine-android/src/commands.rs` (`DEVICE_COMMANDS` drops `plugins`; the parity test in
  `rust/fontaine-tui/src/remote/event.rs` passes unchanged)
- `docs/plugins.md`, `docs/tui.md`, `docs/architecture.md`, `docs/extensions.md`,
  `docs/configuration.md`, `docs/hooks.md`, `docs/mcp.md`, `docs/remote.md`,
  `research/research-claude-code-parity.md`, `tasks/fontaine_harness_plan.md` (Decisions),
  `CHANGELOG.md`

## Decisions

- The two-pane grouped list is chosen over three tabs: it follows `/accounts` and `/roles`.
- Install, update and trust grants reuse `Dialog::Plugin` / `Dialog::SkillTrust` above the
  screen rather than new inline dialogs: one implementation of the security-relevant approval.
- `/plugins` is device-refused (#907); bare `/plugin` stays the text fallback on a device.
- Trust changes apply at the next reload, not immediately: the row reads `(reload to apply)`, as
  `/skills trust` and the CLI's `untrust` do.
- `set_*_auto_update` move into core: one locked, validated write path shared with the CLI.
- `a` on an `off ([plugins] auto_update)` row stays bound and emits a non-failed notice that
  `[plugins] auto_update = false` governs (no request, no `busy`, no ledger record); no per-entry
  force-on override is added, since the registry holds only the opt-out.
- Auto-update toggle notices are worded from the resulting effective state, so one never reads
  `on` while `[plugins] auto_update = false` blocks the entry.
- A disabled plugin has no skill rows in the dialog (only enabled plugins are loaded), so its
  recorded skill trust is reached by enabling it first or through `fontaine plugin untrust`.

## Documentation

- `docs/plugins.md` "In the terminal UI" (:141): `/plugins` opens the dialog; the key table and
  what each action does (install/update through the same approval dialog, uninstall and marketplace
  removal confirmed, auto-update flip, reload); `/plugin <subcommand>` kept for scripting and
  scripts; `/plugin` bare still prints the list. Note that trust changes show `(reload to apply)`
  until `r` or the next session. Also correct `:144` ("`/plugin` alone lists them, as `/plugins`
  does") and `:357-358` ("The terminal UI lists installed plugins with `/plugins`, manages them with
  `/plugin`"), both untrue once `/plugins` is the dialog. The writers it names are incomplete:
  the auto-update opt-out paragraph (:251-253), `:103-104` and `docs/configuration.md:1366-1370`
  gain the dialog's `a` key, and "Trusting a skill" (:276-282) gains the dialog's `t`/`T` grants
  and `x` revocation.
- `docs/tui.md`: the command rows for `/plugins` (:869) and `/plugin` (:868 — bare lists, argument
  forms unchanged, `/plugins` opens the screen); a new `## Managing plugins` section after
  "Managing model roles" with the layout, the key table and the remote-device note, like the
  accounts and roles sections; the `/skills` row (:875) points at the dialog's `t`/`T`/`x` for
  plugin skills; the queued-dialog enumeration (:644) gains `/plugins`; the notice paragraph (:99)
  names the dialog's `t`/`T` beside `/skills trust <name>` and its `u` beside `/plugin update
  <name>` for a held revision.
- `docs/architecture.md` (:32): the `fontaine-tui` row names the plugins screen
  (`plugins_screen`, opened by `/plugins`) beside the accounts and roles screens, and the
  `fontaine-sdk::core` row (:29) names `plugin_rows` (the plugin and marketplace rows behind the
  `/plugins` screen and its report).
- `commands.rs`: the `BUILTINS` `plugins` and `plugin` `description` fields and `Command::Plugins`'s
  doc comment describe the dialog (§4); both `hint` fields are unchanged.
- `docs/plugins.md` "Commands" (:110-113) names the `/plugins` dialog beside `/plugin`, and the
  install/update paragraph (:132) names the dialog's `Enter` on an offered plugin beside the
  `/plugin` confirmation.
- `docs/hooks.md` (:469-470): the live plugin-hook paragraph names the dialog's `e`, `u` and `r`
  keys beside `/plugin install`, `/plugin update`, `/plugin enable` and `/reload-plugins`.
- `docs/mcp.md` (:79-81): the live plugin-server paragraph names the dialog's `e` and `u` keys and
  `r` beside `/plugin install`, `/plugin enable`, `/plugin disable`, `/plugin uninstall`,
  `/plugin update` and `/reload-plugins`.
- `docs/extensions.md` "Trusted skills" (:203-222): the writers include the `/plugins` dialog's
  `t`/`T` grants and `x` revocation beside `/skills trust` and the CLI.
- `docs/configuration.md`: the `plugins.toml` row (:31) gains `/plugin` and the `/plugins` dialog
  among its writers; the `skill-trust.toml` row (:32, "Written by `fontaine plugin trust` and
  `/skills trust`") and "Skill trust" (:1548-1549) gain the dialog's `t`/`T` grants and `x`
  revocation.
- `docs/remote.md` (:310): `/plugins` joins the #907 "A form or flow" row, with `/accounts` and
  `/roles`.
- `tasks/fontaine_harness_plan.md` `## Decisions`, `### Extensibility`: dated lines that `/plugins`
  is now the in-app dialog and bare `/plugin` remains the text listing (superseding the earlier
  "bare `/plugin` lists like `/plugins`" line and the 2026-10-28 "read-only `/plugins`; no
  interactive marketplace browser in v1" clause), that `/plugins` joins the device-refused forms
  (#907), and one superseding the 2026-11-09 (#559) "`Record::PluginChange` is not recorded since a
  marketplace loads nothing executable": marketplace add/update/remove and the per-entry
  auto-update flips are recorded as `Record::PluginChange` (ops `marketplace-add`,
  `marketplace-update`, `marketplace-remove`, `auto-update`); reason: a registered marketplace's
  offered set and an auto-update opt-out are durable state changes a running session acts on, and
  the dialog's actions must reach the ledger as the text commands' do.
- `research/research-claude-code-parity.md:342`: the Plugins row drops "read-only `/plugins`" and
  the "Claude Code's is an interactive manager" contrast, now that `/plugins` is the interactive
  manager.
- No new docs page; `docs/SUMMARY.md` and `docs/index.md` are unchanged.

## Testing Strategy

Unit tests (constructed inputs, no network, no live APIs):

- `core/plugin_rows::rows`: per-plugin skill/agent/style/hook/server counts (plugin-scoped and
  prefix-filtered, as `reports::plugins` counts them today); `held_pin`/`staged_pin` surface;
  auto-update effective state for global on/off × override absent/`Some(false)`; trust `trusted`/
  `stale`/`untrusted` from the fresh record, `in_session` differing from it for a pending
  grant/revoke; disabled plugin has no skills; catalog offered list marks installed plugins and an
  unreadable catalog becomes `catalog_error`; `reports::plugins` output unchanged for the existing
  fixtures.
- `plugin_ops::set_plugin_auto_update` / `set_marketplace_auto_update`: `on` → `None`, `off` →
  `Some(false)`, unknown name → error naming it, a registry that fails validation is not
  overwritten, `off` returns `OffOptOut` whatever `global` is, and a cleared override returns
  `On` with `global = true` and `OffGlobal` with `global = false`.
- `plugins_screen` (pure state machine, like `roles_screen`'s and `accounts_screen`'s tests): each
  key on each row kind emits the expected `PluginsKey` (including `e` flipping to the opposite of
  the row's state, `U` sending `Update { only: None }`, `t`/`T`/`x` on the selected skill,
  Enter on an offered plugin sending `Install("<name>@<marketplace>")` and on an installed one
  sending nothing); `busy` ignores keys except Esc, a `Notice` clears it and a lone `Rows` leaves
  it set; uninstall/remove/revoke ask `y`/`n` and `n` emits nothing; the add-marketplace form
  requires a source, accepts an empty name, and surfaces a failed add on the field; `body_as` at
  120 and 80 columns and `linear: true` shows the plugin detail (pin, staged/held, auto-update with
  its source, counts, trust marks with `(reload to apply)`), the marketplace detail (`Offers` with
  install markers), the confirm lines and the notice in the warn colour.
- `commands`: `/plugins` parses to `Command::Plugins`, `mid_turn` is `No` (the `BUILTINS` walk
  pins it against the immediate list), `device_refused` is `NotMirrored` #907, and bare `/plugin`
  keeps printing the report; the layer matrix tests in `app/tests.rs` gain `Layer::Plugins`.

Integration, `rust/fontaine-tui/tests/plugins_screen.rs` through the `World` harness and the local
marketplace fixture shared from `tests/common` (scratch config dirs, no live APIs):

- opening `/plugins` shows the installed plugin and its skills; `e` disables it in the registry
  and unloads it from the session, `e` again brings it back;
- installing `tools@local` from the marketplace detail opens the approval dialog in place of the
  screen (`Install plugin `tools``), then the allowed-tools question (`tools:status`), approves,
  the marketplace detail shows again with `tools` marked installed, and the plugin's skill is live
  without restarting;
- an update whose executable surface changed opens `Update plugin`, `n` leaves the pin and `y`
  moves it; an update that changes nothing executable applies without a dialog;
- trusting a skill of `pair` (installed from the detail with both trust questions declined) shows
  the trust dialog, writes `skill-trust.toml`, marks the row `(reload to apply)` until `r`, after
  which the session honours its `allowed-tools` on the next request; revoking removes the record
  and records the `untrust` ledger entry; revoking a skill with no trust record shows the
  no-record notice and revoking with a corrupt `skill-trust.toml` shows the failed notice carrying
  the error chain, and neither writes an `untrust` ledger entry;
- flipping auto-update writes the override and the detail reads `off (opt-out)`; with
  `[plugins] auto_update = false` in the user file a cleared override still reads `off ([plugins]
  auto_update)`, `a` on that row shows the notice and leaves the registry unchanged, and the flip's
  notice never reads `on`;
- adding a marketplace through the two prompts registers it (and a bad source stays in the form
  with the error); removing one asks first, and is refused with a notice while a plugin is
  installed from it;
- `r` applies a revision written as `staged_pin` plus a `.staged-<name>` directory, moving the
  plugin's pin, as `/reload-plugins` does; the notice is the reload report's lines (a no-op
  reload's is `plugins and skills are already up to date`), and a refused reload shows the notice
  with `failed: true` and the report's reason as its text;
- with a subagent still running a mutating key is refused with the shared message while the screen
  itself opens; the session ledger holds the `PluginChange` records of the actions taken.

Headless `-p` is untouched (no dialog path); the existing plugin integration tests stay green.

## Manual Verification

1. In a real tmux at 120×40 and at 80×24, run `cargo run -p fontaine`, then `/plugins`.
   - Expected: two panes at 120 columns. At 80 columns, the list alone, and Enter opens the detail.
   - Esc closes the screen and neither layout leaves stray rows in scrollback.
   - Why not automated: `AGENTS.md` requires layout bugs to be reproduced in tmux, and scrollback
     is not visible in `TestBackend`.

## Open Questions

None.
