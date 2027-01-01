# Welcome Screen Update Offer Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1140

## Overview

Today the terminal UI shows the compiled version on the welcome block and nothing else about
updates: a newer build is installed silently by the background pass and announced on the *next*
launch, and the only way to ask for one is `fontaine update` in a shell. This plan adds an
`/update [--rollback]` built-in that runs the same verified update on demand from inside the TUI,
and a welcome row that shows what the updater knows: a newer build is published, an install is in
flight, the new build is on disk and a restart will run it, or (on Windows) it is staged and
installs when Fontaine quits. So that "an update is available" can be said without installing it, a
new user-scope `[updates] check` key separates the daily look-up from the automatic install.

## Current State

### The welcome block (`rust/fontaine-tui/src/welcome.rs`)

- `visible(app)` (`:148`) is `app.viewing.is_none() && app.shown().is_pristine()`;
  `lines(app, width, height)` (`:153`) is a pure function of `App` — no clock, no I/O, recomputed
  per frame, never an entry (so it never reaches scrollback, `/export` or a resumed session).
- `block()` picks a `Tier` from the frame's size and a `Slots { tagline, hints, two_columns }`
  (`:135-147`) saying which nib rows carry text. `NIB_ROWS = 11`, `NAME_ROW = 2`,
  `TEXT_COLUMN = 19`. Full keeps the tagline on row 3 with hints from row 5, so **row 4 is free in
  both full layouts**; `NARROW` has no tagline and hints from row 4, so **row 3 is free**;
  `COMPACT_ROWS = 4` is the name, the tagline, a blank row and one hint line.
- `reserved(width, available)` (`:166`) returns `Tier::gate()` — 13 for full, 11 for narrow, 4 for
  compact — and `view::height` reserves it. `lines()` keeps the bottom `height` rows.
- `nib_rows()` (`:257`) fills a row from a `Vec<Piece>` of `(text, Style)`: the accent nib row
  padded to `TEXT_COLUMN`, then the row's pieces, clipped by `line()` (`:352`). Hints are drawn by
  `hint_pieces()` (`:305`): the key in `theme.accent` left-aligned in `key_column(shown)` (9 today,
  `/resume` + 2), then the description dimmed.
- Screen reader: `plain()` (`:169`) returns exactly two lines, printed once per fresh conversation
  by `linear.rs:496-500` under a `welcome_printed` flag that resets when the transcript gains an
  entry.

### The updater (`rust/fontaine/src/update/`)

- Channel is derived from the install receipt (`receipt::locate`, `receipt.rs:129`), never config;
  an update never switches channels or downgrades.
- `prepare(client, params, opts)` (`mod.rs:371`) locates the receipt, reads the release pointer
  (`release_index::latest`) and, when the offered build is newer, downloads the archive and its
  `.minisig`, verifies it against the channel's key and `check_binding`, and returns
  `Prepare::Ready`. `PrepareOpts.candidate` holds the release tag as soon as the pointer answers.
- `install(prepared)` (`mod.rs:453`) takes the receipt lock and replaces the binary (Unix: atomic
  replace keeping `<exe>.prev`; Windows: the old binary renamed aside).
- `update(client, params)` (`mod.rs:530`) is `prepare` + `install` — what `fontaine update` runs
  (`run` at `:613` builds the client, `Params`, a current-thread runtime and prints one line).
- `Outcome::{Updated, UpToDate}` reports `updated to dev.5 (0.1.0-dev.5+bbbbbbb)`,
  `updated to 0.2.0` or `already up to date (X, dev channel)`; `UpdateError` has four kinds with
  `exit_code()` 3/4/5/1, and `upgrade_hint(channel)` (`:88`) is the installer text for an install
  that cannot update itself.
- `rollback(receipt_path, current_exe, data_dir)` (`mod.rs:553`) restores `<exe>.prev`, writes
  `update-skip` and reports `Rollback::{Restored, NothingToRestore}`; refused on Windows.
- The background pass: `auto::should_start(headless, auto_update, receipt_path, current_exe)`
  (`auto.rs:37`), then `auto::spawn` (`:542`) runs `Pass::run` (`:328`) on its own thread:
  `clean_work_dirs` → (`Mode::Stage`) `hand_off_waiting_stage` → the 24 h `update.stamp` throttle →
  `update.lock` → write the stamp → `prepare` → **always applies**: `install_now` (install +
  `update-applied.json` marker + an `updates.jsonl` line) or `stage` (`helper::stage` +
  `helper::launch`, the detached Windows helper). `Mode::native()` is `Stage` on Windows and
  `Install` elsewhere. There is **no check-only path**, and no availability is ever persisted.
- Failures are logged and shown once per `(candidate, kind)` through `update-state.json`.
- `Mode::Stage` exists because a running `fontaine.exe` cannot be replaced (`helper.rs:1-3`); the
  helper polls until no Fontaine process runs from the install, re-verifies and swaps.

### The TUI side and the seam to the shell

- `commands::BUILTINS` (`commands.rs:365`) is sorted; `Command::name()` and
  `Command::device_refused()` are exhaustive with no wildcard arm, so a new command must fill in a
  row and both classifications. `MidTurn::Yes` rows must have a synchronous handler in
  `ui/mod.rs::run_immediate_inner` (`:1585`) — a UI test walks every row.
- Dispatch: `Ui::dispatch_inner` (`ui/mod.rs:1318`) → per-topic files under `ui/commands/`.
  `/plugin` (`ui/commands/plugin.rs:76-93`) is the precedent for off-thread work
  (`tokio::task::spawn_blocking`) and for reporting through `self.app.transcript.notice/error`.
- The shell hands the TUI: `Notices { startup, feed }` (`fontaine-tui/src/lib.rs:186`) with
  `notice_feed()` for notices produced on another thread/process, `set_build_info`, and the
  closures in `DriveOptions` (`shutdown.rs:29-72`, `Default` for tests): `clipboard`, `suspend`,
  `render`, `wake`. `drive` (`lib.rs:494`) destructures them into `Ui`'s fields.
- `Ui::draw` (`ui/mod.rs:246`) refreshes everything the renderers read from the runtime and from
  out-of-band state (`usage`, `usage_as_of`, `bug_drafts`, `spinner_frame`) so `App` stays pure.
- `App` (`app.rs:422-537`) has no update state today.
- The shell starts the pass in `lib.rs::start_self_update` (`:1045`), called once per process at
  `:674` next to `fontaine_tui::notice_feed()`; the notice sender it uses outlives a `/resume`
  chain. `fontaine_tui::run` has one call site (`lib.rs:1284`), inside `run_interactive`, which runs
  once per session of the chain.
- The updater lives in the **bin** crate only (`fontaine-tui` cannot import it) and needs
  `minisign-verify`, `lzma-rs`, `tar`, `zip`, `tempfile` and `reqwest`, none of which
  `fontaine-tui` depends on.
- `fontaine-tui` never spawns its own executable; the one "run work off the UI thread and report
  later" pattern is a named `std::thread` with a `Notice` sender (`auto::spawn`,
  `plugin_auto_update::spawn`).
- Docs: `docs/tui.md` "## The welcome screen" (`:112`) and the commands table (`:879`);
  `docs/installing.md` "## Updating" (`:177`) and "### Automatic updates" (`:220`);
  `docs/configuration.md` `[updates]` (`:1470`) and its scope-table row (`:153`);
  `docs/terminal.md` screen-reader mode; `docs/remote.md`.

## Design

### 1. What the user sees

One row in the welcome block, from `App::update`:

| state | welcome row |
|---|---|
| `Idle` (nothing known, nothing newer, or not self-updatable) | none — the block is exactly as it is today |
| `Available { version }` | `/update` (accent) + key-column padding + `install v0.4.1` (dim) |
| `Updating` | `updating…` (dim) |
| `Installed { version }` | `updated to v0.4.1 · restart to use it` (dim) |
| `Staged { version }` | `v0.4.1 staged · installs when you quit` (dim) |

`version` is a display label the updater formats — `dev.5` or `v0.4.1` — so no renderer parses a
version string. The `Installed` row's label is that `short_version` label and carries the `v` of a
release; the notice `/update` sends keeps the CLI's `Outcome::report()` spelling (`updated to
0.4.1`, no `v`). Placement (no tier gains a row, so `reserved()` and every height gate are
unchanged):

- **Full**: row 4, the free nib row between the tagline (3) and the hints (5), starting at
  `TEXT_COLUMN` and padded like a hint key so `install …` lines up with the descriptions below.
  The tagline stays.
- **Narrow**: row 3, the row the tagline would have used (narrow draws no tagline).
- **Compact**: row 1, the tagline's row; the tagline is dropped while there is an update row, and
  the row keeps the 2-space indent the name and tagline carry.

A `Staged` or `Installed` row is news for the rest of the process, and it is shown for the rest of
the process — a `/clear` does not clear it — until a successful `/update --rollback` returns the
row to `Idle`.

### 2. The state and the handle (`rust/fontaine-tui/src/updates.rs`, new)

```rust
/// What the updater last learned about this install, as the welcome block shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateState { #[default] Idle, Available { version: String }, Updating,
                       Installed { version: String }, Staged { version: String } }

impl UpdateState {
    /// The screen-reader sentence, `None` when there is nothing to say.
    pub(crate) fn plain(&self) -> Option<String>;
}

/// The updater the shell hands the terminal UI: the state it publishes and the job `/update`
/// starts. Cloning shares both.
#[derive(Clone)]
pub struct Updater {
    state: tokio::sync::watch::Sender<UpdateState>,
    job: std::sync::Arc<dyn Fn(bool, UpdateState) + Send + Sync>,
}

impl Updater {
    pub fn new(state: tokio::sync::watch::Sender<UpdateState>,
               job: impl Fn(bool, UpdateState) + Send + Sync + 'static) -> Updater;
    /// What the welcome shows; read each draw, never blocks.
    pub fn state(&self) -> UpdateState;
    /// Replaces the state unguarded, for the `/update` job and the shell.
    pub fn publish(&self, state: UpdateState);
    /// The background pass's publish. An `Available` is dropped while the state is `Updating`,
    /// `Installed` or `Staged`: a check already in flight when `/update` published `Updating`
    /// must not flip the row back to `/update install …` mid-download, or over a finished row,
    /// and let a second `/update` through. Every other state replaces the state as `publish`
    /// does.
    pub fn publish_pass(&self, state: UpdateState);
    /// A receiver for the loop to poll, so a publish from another thread wakes the idle and
    /// mid-turn waits and the next frame shows it with no key press.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<UpdateState>;
    /// `/update`: publishes `Updating` and starts the job with `true` for `--rollback` and with
    /// the state `Updating` replaced, so the job can republish it when it has nothing newer to
    /// say. `false` when the state is already `Updating`, which nothing else can clear.
    pub fn start(&self, rollback: bool) -> bool;
}
```

A `watch` channel rather than a mutex: `borrow()` is synchronous (the same shape as `quota_rx` and
`afk_stops` on `Ui`), a publish never blocks the thread doing the work, and there is no lock to
poison. `publish_pass`'s guard is a `send_if_modified` on the sender, so its read and its write
are one step and a concurrent publish from the `/update` job cannot slip between them. `job`
returns at once — the shell starts its own thread, as `auto::spawn` does for the
background pass — so the `/update` handler stays synchronous.

Wiring:

- `App::update: UpdateState` (default `Idle`).
- `DriveOptions::update: Option<Updater>` (`None` in `Default`, so tests and headless runs are
  unaffected) → `Ui::update`.
- `fontaine_tui::run` gains an `updates: Option<Updater>` parameter (one call site).
- `Ui::draw` sets `self.app.update = self.update.as_ref().map_or(UpdateState::Idle, Updater::state)`
  next to `sync_usage`.
- `Ui` holds the receiver `update_rx: Option<watch::Receiver<UpdateState>>` (`Updater::subscribe`
  in `drive`), and the idle `select!` (`ui/mod.rs:948`) and the mid-turn one (`ui/turn.rs:1517`)
  each gain an `Ok(()) = update_rx.changed()` arm beside `afk_stops.changed()` — pending when
  there is no updater — so a state published on the updater's thread redraws the frame and the
  linear output with no input event.

### 3. `/update` in the TUI

- `commands.rs`: `Command::Update(Result<UpdateCommand, String>)` beside `Command::Remote(..)`,
  carrying `pub struct UpdateCommand { pub rollback: bool }` parsed by `pub fn
  parse_update_command(argument: &str) -> Result<UpdateCommand, String>` (bare, `--rollback`,
  anything else is the usage line).
  `name()` → `"update"`; `device_refused()` → `HostOnly("a device never replaces the host's own
  binary")`; `main_only()` → false (it is host-scoped, not conversation-scoped).
- A `BUILTINS` row between `transcript` and `vim`:
  `hint: Some("[--rollback]")`, description `install the newest build on this install's channel`,
  `mid_turn: MidTurn::Yes` — the handler only touches UI state and spawns the shell's work.
- `ui/commands/update.rs` (new): `fn update_command(&mut self, parsed: Result<UpdateCommand,
  String>)`:
  - `Err(usage)` → `self.app.transcript.notice(usage)`;
  - `Ok(_)` with no updater → `self.app.transcript.notice("/update is not available in this
    terminal session")`;
  - `Ok(command)` → `self.update.start(command.rollback)`: `false` → `/update` notice `an update
    is already running`; `true` → for the plain form only, `self.app.transcript.notice("checking
    for a newer build…")`. The result arrives as a notice on the existing feed, so nothing here
    waits.
- `ui/mod.rs`: `Command::Update(_)` joins the immediate group (`:1538`) and gets a
  `run_immediate_inner` arm (`:1585`).
- `/help` and the `/` menu pick the row up from `BUILTINS` with no change; a device's picker drops
  it because `device_offered` reads `device_refused` (no Android change).

### 4. The updater's side

**A check that installs nothing** (`update/mod.rs`):

```rust
/// What a check-only answer found.
#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    UpToDate { channel: Channel, version: String },
    /// `tag` is the release tag (`dev-5`, `v0.4.1`); `version` is the label to show (`dev.5`).
    Available { channel: Channel, tag: String, version: String },
}

/// The pointer's answer for this install, without downloading anything. `skip` is the
/// `update-skip` record the background pass reads, so a build the user rolled back from answers
/// `UpToDate` as `prepare` does.
pub async fn check(
    client: &reqwest::Client,
    params: &Params<'_>,
    skip: Option<&Build>,
) -> Result<Check, UpdateError>;

/// The label a build is shown by: `dev.5` for a dev build, `v0.4.1` for a release one.
pub fn short_version(channel: Channel, text: &str) -> String;
```

`check` is `receipt::locate` → `release_index::installed_build` → `release_index::latest` →
`compare`, `UpToDate` when the pointer is no newer or names `skip`, and nothing else.
`short_version` reads `0.1.0-dev.5+bbbbbbb` and the tag `dev-5` as
`dev.5`, adds the `v` a release version lacks, and returns anything it cannot parse unchanged.

**Applying now, staging on Windows** (`update/mod.rs`):

```rust
/// What a manual update did.
#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    Outcome(Outcome),
    /// Staged for the helper, which swaps it in once no Fontaine runs from the install.
    Staged { version: String },
}

/// `prepare` and then apply: replace the binary, or (`stage`) stage the archive and start the
/// helper — what Windows needs while a session runs. Ignores `update-skip` and writes no stamp,
/// no log line and no marker, exactly as `fontaine update` does.
pub async fn apply_now(
    client: &reqwest::Client,
    params: &Params<'_>,
    data_dir: &Path,
    stage: bool,
    launcher: &dyn Fn(&helper::HelperArgs) -> std::io::Result<()>,
) -> Result<Applied, UpdateError>;
```

The launcher is a parameter so the stage branch is testable on every OS (`update_auto.rs` already
injects one for the pass); production passes `helper::launch`, and `stage` is `cfg!(windows)`.

**The pass learns to check and to report** (`update/auto.rs`):

- `Mode` gains `Check`. `Pass::run` after the stamp and the lock, for `Mode::Check`: `super::check`
  with the same `read_skip` record the pass builds `PrepareOpts` from → publish `Available` (or
  nothing) → log `"available"` / `"up-to-date"` / `"network-error"`, record no failure at all
  (`check` answers only `NotSelfUpdatable`, which stays silent as the pass's own arm does today,
  and `Network`), and return **without downloading**. The trailing `match self.mode` gains a
  `Mode::Check` arm that applies nothing. `Mode::native()` is unchanged.
- `Pass` gains `progress: Option<&'a dyn Fn(UpdateState)>`; it publishes `Available` from a check,
  `Installed` from any `Ok(Outcome::Updated { .. })` `install_now` gets, with or without
  `receipt_warning` — the binary did change, as `/update`'s rule below says — and `Staged` from
  `stage` when the helper launched. `auto::spawn` takes the mode and a
  `Box<dyn Fn(UpdateState) + Send + Sync>` — built from `Updater::publish_pass`, so a check's
  `Available` cannot land over a running or finished `/update` — and hands `Some(&*sink)` to the
  pass.
- `should_start(headless, check, receipt_path, current_exe)` — `auto_update` leaves the signature
  and becomes the choice of mode in the caller.

**The shell's `/update`** (`rust/fontaine/src/update/tui.rs`, new):

```rust
/// The updater the terminal UI offers as `/update` and on the welcome block, with the state the
/// shell's own threads publish into. `receipt_path` and `current_exe` are what the shell captured
/// at startup, each `None` when it captured none: a swap renames the running binary, after which
/// `current_exe()` names a `<path> (deleted)` file `receipt::locate` refuses, so a second
/// `/update` or a `/update --rollback` in the same process must not ask the OS for it again. The
/// updater is built with whatever startup captured; the job is where a missing one becomes the
/// warning below.
pub fn updater(state: watch::Sender<UpdateState>, config: &Config, dirs: &Dirs,
               receipt_path: Option<&Path>, current_exe: Option<&Path>,
               notices: &UnboundedSender<Notice>) -> fontaine_tui::Updater;

/// The notice a manual update reports: `updated to dev.5 (…) — restart to use it`,
/// `already up to date (0.3.0, dev channel)`, `v0.4.1 staged — it installs when you quit
/// Fontaine`, or a warning carrying the `UpdateError` chain, with `upgrade_hint` as its hint when
/// the install cannot update itself. A set `receipt_warning` makes it a `Notice::warning` whose
/// headline is the success line and whose hint is the CLI's `the binary was replaced but the
/// install receipt was not updated: {why}`.
pub fn report(result: Result<Applied, UpdateError>) -> Notice;

/// The same for `--rollback`: `rolled back from X to Y (dev channel)`, or the reason nothing was
/// restored; a set `receipt_warning` adds the CLI's `the binary was restored but the install
/// receipt was not updated: {why}` as the warning's hint.
pub fn report_rollback(result: Result<Rollback, UpdateError>) -> Notice;
```

The job thread builds the client and `Params` from the captured config and environment plus the
startup-captured `receipt_path` and `current_exe` (the `update::run` prelude, lifted into a shared
`fn session(config, receipt_path, current_exe)` the CLI and the job both call — `host` supplied
only the receipt path — the CLI resolving the two per run, the job never doing so), runs
`apply_now(..., cfg!(windows), &helper::launch)` or `rollback(receipt_path, current_exe,
&dirs.data)` on a current-thread runtime, publishes into the watch and sends `report(...)`
(`report_rollback(...)` for `--rollback`) on the notice sender. On Windows it refuses `--rollback`
before calling `rollback`, with the refusal text `run_rollback` prints lifted beside `session`.
What it publishes, per outcome:

- `Applied::Outcome(Outcome::Updated { .. })` → `Installed { version }`, whether or not
  `receipt_warning` is set — the binary did change;
- `Applied::Staged { version }` → `Staged { version }`;
- `Rollback::Restored { .. }` → `Idle`, whether or not `receipt_warning` is set;
- an `UpToDate` answer, a failed `apply_now`, a failed `rollback`, or `NothingToRestore` → the
  state `Updating` replaced, unchanged, so a `Staged` or `Installed` row a second `/update` meets
  in the same process stays standing (§1).

A job that cannot get as far as `apply_now`/`rollback` — the thread cannot be spawned, the
runtime cannot be built, `config.loaded_network(None)` or `build_client` fails, or no receipt path
or `current_exe` was captured at startup — republishes the state `Updating` replaced and sends a
`Notice::warning` carrying the error chain, as `auto::spawn` and `update::run` do today, so
`Updating` is never left standing.

`lib.rs::start_self_update` becomes
`fn start_self_update(...) -> Option<fontaine_tui::Updater>`: `None` only for a headless run,
otherwise the updater always exists (so `/update` works with `[updates] check = false` too), built
with the receipt path and `current_exe` the function already captured, each `None` when it got
none, and the pass starts only when `should_start` says so, with `Mode::native()` when
`auto_update` is on and `Mode::Check` otherwise. `update::auto::startup_notices` runs for every
interactive launch, outside the `should_start` gate, so a swap that completed while
`check = false` is still announced by its `update-applied.json` marker and a pending
`update-state.json` failure still reaches the user. The updater travels in `SessionStart` →
`run_interactive` → `fontaine_tui::run`, so one state survives a `/resume` chain.

### 5. `[updates] check`

- `rust/fontaine-sdk/src/core/config/settings.rs`: `UpdatesSection { auto_update, check }`.
- `merged.rs`: `Updates { auto_update: bool, check: bool }`, both `true`, with a `check` merge
  beside `auto_update`'s (`s.updates.as_ref().and_then(|c| c.check)`).
- `config_scope.rs`: `Rule::user_only("updates.check", UPDATES_CHECK)`, a reason constant of its
  own, since `check` replaces nothing: the passive startup look-up contacts the release pointer,
  so only the user file sets it.
- `config_catalog.rs`: a row beside `updates.auto_update`.
- Meaning: `check` runs the daily background pass; `auto_update` installs what it finds. So
  `check = true, auto_update = false` reports an available build on the welcome and leaves
  `/update` to you, and `check = false` turns off every passive look-up and the automatic install
  together (`fontaine update` and `/update` still work).

### 6. The welcome block draws it

`welcome.rs`: `Slots` gains `update: usize` — 4 for both full layouts, 3 for `NARROW`; the compact
tier takes no `Slots`, its tagline row is reused — and `nib_rows` fills that row from
`fn update_pieces(app: &App, keys: usize, accent: Style, dim: Style) -> Option<Vec<Piece>>`:
`Available` reuses the hint shape (`/update` accent, padded to `keys`, `install {version}` dim),
the other states are a single dim run. `compact_rows` puts the same pieces where the tagline goes
and drops the tagline when they exist. Everything still goes through `line()`, so a row that does
not fit is clipped with `…` and never exceeds the width: in the narrow tier only `Installed` and
`Staged` (56 and 57 columns, 19 of them the nib column) clip, `Available` being 42 there, which
clips only in a compact frame below 25 columns. `reserved()` is untouched.

### 7. Screen reader

`updates::plain()` per state:

| state | sentence |
|---|---|
| `Available { version }` | `Fontaine {version} is available. Type /update to install it.` |
| `Updating` | `Updating Fontaine.` |
| `Installed { version }` | `Fontaine updated to {version}. Restart Fontaine to use it.` |
| `Staged { version }` | `Fontaine {version} staged. It installs when you quit Fontaine.` |

`Linear` (`linear.rs`) gains `update_printed: UpdateState` (default `Idle`) and, right after the
welcome block, prints the sentence whenever `app.update` differs from what it last printed — so a
sentence still arrives when the state lands after the welcome was printed, as it does on a fresh
conversation when the daily check answers a second in; the publish wakes the loop (§2), so it
needs no key press. `welcome::plain()` stays the two lines it is.

### 8. What does not change

- No new file, no new stamp and no new persisted availability: the state is in-process, and the
  next launch's `update-applied.json` marker still announces an automatic install. The one new log
  line is the `available` outcome a check-only background pass writes to `updates.jsonl`; the
  manual `/update` writes none.
- A manual `/update` writes none of these itself, exactly as `fontaine update` does: no marker, no
  `updates.jsonl` line and no `update-state.json` entry. On Windows the staged helper writes
  `updates.jsonl` and `update-applied.json` when it swaps, so the next launch announces the update,
  as it does for a staged background update. `/update --rollback` still writes `update-skip`, which
  is what rollback means.
- Headless runs (`-p`, `fontaine send`, ACP) have no welcome, no updater and never update.
- An attached device gets no updater: the mirror carries no update state, so its welcome has no
  update row, and `/update` is refused on it.

## Implementation Steps

1. **`fontaine-tui/src/updates.rs`** — `UpdateState`, `plain()`, `Updater`; `mod updates;` and the
   re-exports in `lib.rs`.
2. **`fontaine-tui` wiring** — `App::update` and its default in `App::new`; `DriveOptions::update`
   and its `Default`; `drive`'s destructure, `Ui::update` and `Ui::update_rx` (and the two `Ui`
   literals that enumerate every field: `lib.rs` and `ui/tests.rs`); `Ui::draw`'s refresh; the
   `update_rx` arm in the idle and mid-turn `select!`s; `run`'s new parameter.
3. **`welcome.rs`** — `Slots::update`, `update_pieces`, the full/narrow row and the compact swap.
4. **`linear.rs`** — the `update_printed` flag and the sentence.
5. **`commands.rs`** — `UpdateCommand`, `parse_update_command`, `Command::Update`, `name()`,
   `device_refused()`, the `BUILTINS` row.
6. **`ui/commands/update.rs`** + `ui/mod.rs` — the handler, the immediate group arm and the
   `run_immediate_inner` arm; `ui/commands/mod.rs` declares the module.
7. **`update/mod.rs`** — `Check`, `check`, `short_version`, `Applied`, `apply_now`; lift the
   `run` prelude (network, client, receipt path, params) into a helper that takes the receipt path
   and `current_exe` from its caller, which the CLI and the TUI job share.
8. **`update/auto.rs`** — `Mode::Check`, the check branch, `Pass.progress` and its three
   publications, `should_start`'s new parameter, `spawn`'s mode and sink.
9. **`fontaine-sdk` config** — `UpdatesSection.check`, `Updates.check` and its `merged.rs` merge,
   the scope rule, the catalog row.
10. **`update/tui.rs`** (new) — `updater`, the job thread, `report`, `report_rollback`; `lib.rs` —
    `start_self_update` returns `Option<Updater>`, `startup_notices` moved ahead of the
    `should_start` gate, `SessionStart`/`run_interactive`/`fontaine_tui::run` carry it.
11. **Docs and the master plan** — as listed under Documentation, including a dated line at the end
    of `### Build and release` in `tasks/fontaine_harness_plan.md`'s `## Decisions` that amends the
    2026-11-15 (#175) "`auto_update` opts out" line — `auto_update` now means "install it" and
    `check` is what turns the passive look-up off — and records the welcome row.
12. **Tests** — as listed under Testing Strategy.

## Files to Modify

- `rust/fontaine-tui/src/updates.rs` (new)
- `rust/fontaine-tui/src/lib.rs`, `app.rs`, `shutdown.rs`, `welcome.rs`, `linear.rs`, `commands.rs`,
  `ui/mod.rs`, `ui/tests.rs`, `ui/commands/mod.rs`, `ui/commands/update.rs` (new)
- `rust/fontaine-tui/tests/*.rs` (the new `/update` test file; no other test changes)
- `rust/fontaine/src/update/mod.rs`, `auto.rs`, `tui.rs` (new)
- `rust/fontaine/src/lib.rs`
- `rust/fontaine/tests/update_cmd.rs`, `update_auto.rs`
- `rust/fontaine-sdk/src/core/config/settings.rs`, `config/merged.rs`, `config_scope.rs`,
  `config_catalog.rs`
- `rust/fontaine-sdk/tests/config.rs`
- `docs/tui.md`, `docs/installing.md`, `docs/configuration.md`, `docs/terminal.md`, `docs/remote.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (`## Decisions`, `### Build and release`)

## Decisions

- 2026-12-30: The welcome row takes the full tier's free row above the hints and the tagline's row
  in the narrow and compact tiers, so no tier's gate height or `reserved()` changes; growing
  `reserved()` would move the viewport height in every update state and break the height tests.
- 2026-12-30: A manual `/update` writes no `updates.jsonl` line, matching `fontaine update`; on
  Windows only the staged helper writes one when it swaps.
- 2026-12-30: A new user-scope `[updates] check` key separates the passive look-up from the
  install rather than redefining `auto_update = false`, which would take away the only way to keep
  Fontaine off the network at startup; `auto_update` now means exactly "install it".
- 2026-12-30: The updater stays in the bin crate behind an `Updater` handle passed through `run`,
  like `clipboard` and `suspend` in `DriveOptions`; moving it into `fontaine-sdk` would pull
  `minisign-verify`, `tar`, `zip`, `lzma-rs` and `reqwest` into its semver-stable surface.
- 2026-12-30: Update state is in-process only; persisting the newest known build would add a
  data-dir file with its own staleness rules and a second source for what the next launch's
  `update-applied.json` marker already announces.
- 2026-12-30: `Updater` publishes through a `watch` channel rather than a mutex locked in the
  render pass, which carries a poison question; `borrow()` reads synchronously and matches
  `quota_rx` and `afk_stops`.
- 2026-12-30: The `/update` job reports through the existing notice feed from its own thread
  rather than returning a value to the awaiting handler, which would freeze the screen for the
  length of a download.
- 2026-12-30: `/update` runs `apply_now`, staging through the helper on Windows, rather than
  spawning its own executable: a running `fontaine.exe` cannot be replaced, and `fontaine-tui`
  never spawns its own executable.
- AFK: `/update` does not offer to quit after a Windows stage; the row and the notice already say
  it installs when you quit, and a confirmation that ends the session is a separate flow outside
  this issue's scope.
- AFK: The background pass publishes only through `Updater::publish_pass`, which drops an `Available`
  while the state is `Updating`, `Installed` or `Staged`, so a check already in flight can neither
  flip the row back mid-download nor let a second `/update` through, and `Updater::start` needs no
  second flag.
- Implementation: `start_self_update` keeps the startup capture and delegates to a new
  `start_update(config, dirs, receipt_path, current_exe, notices)`, because the unit test the plan
  asks for needs a receipt install that is not the running test binary: `std::env::current_exe()`
  names that binary, which no temporary receipt can describe.
- Implementation: `Applied::Staged.version` is the `short_version` display label built in
  `apply_now`, so the staged notice (`v0.4.1 staged — …`) and the welcome row's `Staged` state both
  show the same label without the shell re-deriving it.
- Implementation: `update::session` returns a new `SessionError` (network settings or client build)
  that the CLI prints and exits `EXIT_CONFIG` on and the job turns into a warning; `run` resolves
  the receipt path and running executable before loading the network settings, so an install it
  cannot locate exits 3 before a broken `[network]` section exits 2. `prepare` and `check` share a
  private `installed(params)` helper, and `run`, `run_rollback` and the job share
  `unknown_install()`.

## Documentation

- `CHANGELOG.md`: an `[Unreleased]` entry for `/update [--rollback]`, the welcome update row and
  `[updates] check`.
- `docs/tui.md`: the welcome section (`:112`) gains the update row, when each state is shown, and
  that a device has none; the commands table (`:879`) gains an `/update [--rollback]` row.
- `docs/installing.md`: "Updating" (`:177`) names `/update` and its wording in the TUI, including
  the Windows "staged — installs when you quit"; "Automatic updates" (`:220`) separates the check
  from the install and describes the welcome row.
- `docs/configuration.md`: the scope-table row (`:153`) and the `[updates]` section (`:1470`) gain
  `check`, and `auto_update`'s text no longer says the check is off with it.
- `docs/terminal.md`: the screen-reader table gains the update sentence, printed when the state
  changes.
- `docs/remote.md`: a device shows no update row and cannot run `/update`.
- `docs/index.md`: the terminal-UI bullet in "Use it" names `/update` beside the other built-ins.
- `tasks/fontaine_harness_plan.md`: a dated line at the end of `### Build and release` in
  `## Decisions` amending the 2026-11-15 (#175) "`auto_update` opts out" line — `auto_update` now
  means "install it" and `check` is what turns the passive look-up off — and recording the welcome
  row.

## Testing Strategy

Everything is reachable by unit or integration tests against fakes; no live network.

`rust/fontaine-tui` unit tests:

- `welcome.rs`: with `Available { version: "v0.4.1" }`, the full tier (80x20) keeps the tagline on
  row 3 and draws `/update` + `install v0.4.1` on row 4 within the width; narrow (56x14) draws it
  on row 3 with the five hints still on rows 4-8; compact (80x8) puts it on row 1 and drops the
  tagline; `Idle` leaves every row exactly as today (no row naming `/update`); each of `Updating`,
  `Installed`, `Staged` draws its own text; `/update` is styled `theme.accent` and the rest `DIM`;
  at 45 columns the `Installed` and `Staged` rows are clipped with `…` and never exceed the width,
  while the 42-column `Available` row is drawn whole there and clips only in a compact frame below
  25 columns; with a viewed agent or after an entry there is no row.
- `updates.rs`: `plain()` for each state and `None` for `Idle`; `publish_pass` drops an
  `Available` while the state is `Updating`, `Installed` or `Staged` and passes every other
  publish through.
- `linear.rs`: the sentence prints once when the state becomes non-`Idle` after the welcome was
  already printed, not again on the next render, and the new sentence when the state changes.
- `commands.rs`: `/update` and `/update --rollback` parse, `/update x` is the usage error,
  `device_refused` is `HostOnly` for both forms, and the row is `MidTurn::Yes` (the existing
  sorted/round-trip/menu tests cover the table).

`rust/fontaine-tui/tests/update_command.rs` (new; the existing rig with `DriveOptions::update`):

- `/update` prints `checking for a newer build…`, the job runs once with `rollback == false`, the
  state becomes `Updating` and then what the job publishes, and the notice the job sends through
  the feed appears in the transcript; a second `/update` while `Updating` prints `an update is
  already running` and does not run the job again.
- `/update --rollback` runs the job with `rollback == true` and prints no `checking…` notice.
- `/update x` prints the usage line and never runs the job; without an updater, `/update` prints
  the not-available notice.
- a state published on the updater's watch from another thread — no key press, no other event —
  reaches the rendered frame, and the published notice lands in the transcript.

`rust/fontaine` tests:

- `tests/update_cmd.rs`: `check` reports `Available { tag: "dev-5", version: "dev.5" }` for a newer
  published build with **no archive request** (`downloads()` is 0), `UpToDate` for the same build,
  for a build named in `update-skip`, `NotSelfUpdatable` without a receipt and `Network` for a
  failing pointer; `apply_now` with `stage = false` replaces the binary and reports
  `Applied::Outcome(Updated …)`, and with `stage = true` stages the archive for a recording launcher
  without touching the binary, and reports an `Install` error when the launcher fails.
- `lib.rs` unit test: `start_self_update` with `[updates] check = false` on a receipt install still
  sends the startup notices a completed swap's marker and a pending failure produce, and starts no
  pass.
- `tests/update_auto.rs`: a `Mode::Check` pass against a newer build downloads nothing, logs
  `available` and publishes `Available`; against the same build it logs `up-to-date` and publishes
  nothing; a `Mode::Install` pass publishes `Installed` and a `Mode::Stage` pass publishes `Staged`;
  `should_start` refuses when `check` is false.
- `update/mod.rs` unit tests: `short_version` for `0.1.0-dev.5+bbbbbbb`, `dev-5`, `0.2.0`, `v0.2.0`
  and text it cannot parse.
- `update/tui.rs` unit tests: `report` for each outcome and error (the installed and staged
  wordings, `already up to date`, the chain, and `upgrade_hint` as the hint for
  `NotSelfUpdatable`), a set `receipt_warning` on `Updated` and on `Restored` becoming a warning
  with the CLI's receipt text as its hint, and `report_rollback` for restored and
  nothing-to-restore.
- `fontaine-sdk` config tests: `updates.check` defaults to `true`, merges from the user file, and
  is refused in a project file and from `--settings` beside the existing `updates.auto_update`
  case.

## Manual Verification

1. From an install a real installer made, set `[updates] auto_update = false` and
   `[updates] check = true` in the user settings, then start the installed binary the receipt names
   — `<prefix>/bin/fontaine`, not `cargo run`, whose `rust/target/release/fontaine` no receipt
   describes: the welcome shows `/update  install vX.Y.Z` within a second; type `/update`, watch
   `updating…` replace it, then the notice `updated to X.Y.Z — restart to use it`; quit and start
   again and the welcome has no update row and `fontaine --version` reports the new build. (Needs a
   published release and a real installer install; the pointer, the download and the swap are
   covered by wiremock tests, the published release is not.)
2. The same on Windows: the welcome and the notice say `staged — it installs when you quit`, and
   the new build is in place after the last Fontaine process from the install exits. (Needs a
   Windows install; the stage branch is unit-tested with an injected launcher, the helper's real
   poll-and-swap is not.)
3. `fontaine attach` from a phone or another terminal: the device's welcome shows no update row
   and `/update` is refused with the host-only text. (Cross-machine; the refusal is unit-tested,
   the device's rendering is not.)
4. In an 80x24 terminal with an update available, resize through 64x24, 56x24 and 34x24 and
   confirm the update row moves from row 4 to row 3 to the compact tagline row and stays legible,
   once with `FONTAINE_ASCII_GLYPHS=1` and once with `NO_COLOR=1`. (Eyeballing real terminal
   rendering; tiers, styles and clipping are unit-tested.)
5. With the screen reader on, confirm the update sentence is spoken when the daily check answers
   and again when `/update` finishes. (The renderer's output is unit-tested; that a screen reader
   speaks it once per change is not.)
