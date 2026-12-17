# TUI Helper Deduplication Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/944

## Overview

Several small TUI helpers are written out many times in `fontaine-tui`, and the copies already
behave differently at the edges: clipping text with an ellipsis, moving a wrapping list
selection, opening a prompt that arrived from the core, mirroring session state into `App`, and
numbering dialogs. This plan keeps one copy of each, settles the edge cases once, and groups the
state `Ui` mirrors into `App` so it is replaced whole and never read half-stale. The work is a
behavior-preserving refactor, apart from the clip edge cases and the stale-read fix (`App`
session fields fresh straight after a handler) this plan settles on purpose.

## Current State

### Clip with an ellipsis

Char-count clipping helpers, each `if text.chars().count() <= width { text } else { first
width-1 chars + '…' }`:

- `accounts_screen.rs:604` `clip`, `config_panel.rs:495` `clip`, `roles_screen.rs:130` `clip`
- `rewind.rs:74` `cut`
- `transcript.rs:1310` `pub(crate) truncate`, also used by `reports.rs:704` and
  `statusbar.rs:151,369`
- `todo_panel.rs:22` `clip`: clips the **first line** of the text
- `view.rs:767` `clip`: the only one that handles `width == 0` (returns `""`; the others return
  `"…"`, one column too wide, including the inline copy at `view.rs:55-60`)
- `resume_picker.rs:144-149`: inline copy with `room - 1`
- `agent_list.rs:438-439`: inline head cut that keeps the spend column
- `model_picker.rs:389` and `resume_picker.rs:104`: closures `text.chars().take(width)` with
  **no** ellipsis; likewise `view.rs:256` (the `queued: {first}` row) and `view.rs:671` (the
  slash-menu description, `.take(room)`)

`statusbar.rs:597` `truncate_row` is different on purpose: it measures display width and cuts
from the **left** (keeps the tail of a path). It is not a copy.

### List cursor

`picker.rs` has `step(selected, count, up)` (:12) and `window_start` (:41), used only by
`model_picker.rs` and `resume_picker.rs` (and `window_start` by `roles_screen.rs`). Hand-rolled
`(selected + n - 1) % n` / `(selected + 1) % n` wrapping lives in:

- `config_panel.rs:181-189` (and its own `window_start` at `:459-466`; `rewind.rs:236-242` has
  the same window arithmetic inline)
- `agents_panel.rs:247-252`
- `denials.rs:57-61` (`DeniedList::handle_key`) and `:200-221` (`UnavailablePrompt::pick_key`)
- `usage_prompt.rs:98-119` (`pick_key`, nearly identical to the `denials.rs` one: Esc, ↑/↓/j/k/Tab,
  Enter, 1–9)
- `approval.rs:241-247`
- `question.rs:225-241`
- `accounts_screen.rs:886-890, 917-920, 1254-1257, 1339-1340, 1430-1431`
- `roles_screen.rs:284, 493`
- `elicitation.rs:259` (`rem_euclid` focus) and `:288, 301` (Left over options)
- `rewind.rs:82` its own `step(delta: isize, selected, len)`, called at `:139, 170, 193`

### Prompt handling

`Ui::on_prompt` (`ui/mod.rs:653`) and `Ui::drain_prompts` (`ui/mod.rs:709`) each carry the AFK
pre-filter (`answer_unattended`), the notice plus `remember_warning` block, and the
`UsagePause` dialog construction. They differ in what still opens:

| Prompt | `on_prompt` (a turn is running) | `drain_prompts` (the turn has ended) |
|---|---|---|
| any with a closed reply | dropped | dropped |
| `Notice` | shown | shown |
| `Ask` | opens | opens only for a subagent (`request.agent != ROOT_AGENT`) |
| `Elicit` | opens | opens |
| `Question` | opens | dropped |
| `Unavailable` | opens with `guardian_candidates` | dropped |
| `UsagePaused` | opens with `usage_switch_candidates` | opens with no candidates |

`on_prompt` takes `Option<&AgentRuntime>`; `drain_prompts` takes none. Callers: `ui/turn.rs`,
`ui/accounts.rs`, `ui/goal.rs`, `ui/commands/{auto_mode_setup,context,workspace}.rs`,
`ui/mod.rs:1020`, and `ui/tests.rs`.

### Session state copied on every draw

`Ui::draw` (`ui/mod.rs:182-270`) copies into `App`: `mode`, `guardian_off`, `afk`,
`afk_stopped`, `model`, `effort`, `model_accepts_images`, `queued`, `queued_agent`,
`wakeup_pending`, `usage_pause_text`. Between draws, `change_mode` (`ui/mod.rs:770-771`) and the
AFK review (`ui/commands/afk.rs:133-134`) rewrite `mode` and `afk` by hand, and `/effort`
(`ui/commands/model.rs:174`) rewrites `effort`; nothing else is refreshed, so a handler that
reads `App` before the next draw can see stale values (for example `guardian_off` after a
toggle). An attached device fills the same fields from the host's `Status`
(`remote/client_ui.rs:40-49`), and the host builds `Status` from them (`remote/event.rs:232-251`).

`Ui` (`lib.rs:391`) has about 50 fields; 13 are status-line plumbing: `statusline_task`,
`statusline_tx`, `statusline_rx`, `statusline_result_tx`, `statusline_result_rx`,
`statusline_command`, `statusline_program`, `statusline_default`, `statusline_warned`,
`statusline_running`, `statusline_last_run`, `statusline_dirty`, `statusline_result_redraw`.
They are used in `lib.rs`, `ui/mod.rs` and `ui/tests.rs`.

### Dialog bookkeeping

`dialogs.rs` hand-writes `KINDS = 12`, `DialogKind::ALL`, and the `Dialog::kind()`, `id()` and
`set_id()` matches. Every payload type has an `id: u64` field. `Dialogs::opened` numbers each
kind. `App` keeps three more counters, `approvals_opened`, `questions_opened` and
`elicitations_opened` (`app.rs:513-515`, used at `:1161, 1191, 1203`), which do the same job for
the per-call prompts. Devices and the notifier match ids **within a kind**
(`overlays.rs::prompt_id`), so ids stay per kind.

## Design

### 1. `text::clip`

New module `fontaine-tui/src/text.rs` (`mod text;` in `lib.rs`, `pub(crate)` items):

```rust
/// `text` cut to `width` characters, ending in `…` when it was cut.
pub(crate) fn clip(text: &str, width: usize) -> String
```

Edge cases, settled once:

- `width == 0` → `""` (never wider than asked).
- Text that fits → unchanged.
- Otherwise the first `width - 1` characters plus `…`. So `width == 1` gives `"…"`.
- Width is counted in **characters**, as every copy does today. Display width stays the job of
  `statusbar::truncate_row`, which is not touched.
- `clip` does not look at newlines. `todo_panel` keeps its first-line rule at its call sites by
  passing `first_line`-style input (`text.lines().next().unwrap_or("")`).
- The no-ellipsis cuts (`model_picker`, `resume_picker`, and the `view.rs` queued row and
  slash-menu description) switch to `clip`, so their cut rows now end in `…` like every other
  overlay.
- The tool-card detail in `transcript.rs` (`:1646`, `:1688`) clips to
  `width.saturating_sub(line.chars().count() + 3)`, which can reach 0: it now gives `""` where
  `truncate` gave `"…"`, one of the clip edge cases changed on purpose.

Every copy listed under Current State is deleted and its callers use `text::clip`, including
`transcript::truncate` (callers in `reports.rs`, `statusbar.rs` and `transcript.rs` itself, at
`:1646` and `:1688`, switch) and the inline copies
in `view.rs`, `resume_picker.rs` and `agent_list.rs` (the head cut only; its no-ellipsis
`take(width)` branch for a row the spend alone fills stays). The `view.rs` unit test moves to
`text.rs` and grows the `width == 1` and multi-byte cases.

### 2. `ListCursor`

In `picker.rs`, which already owns list navigation:

```rust
/// A wrapping selection over a list whose length the caller passes on each call, since the
/// lists filter and grow under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ListCursor { selected: usize }

pub(crate) enum Pick { Back, Chosen(usize) }

impl ListCursor {
    pub(crate) fn at(selected: usize) -> ListCursor;
    pub(crate) fn get(self) -> usize;
    pub(crate) fn set(&mut self, selected: usize);
    /// One row up or down, wrapping; an empty list leaves it where it is.
    pub(crate) fn step(&mut self, len: usize, up: bool);
    /// The first of `window` rows to show out of `total`, keeping the selection near the middle.
    pub(crate) fn window_start(self, total: usize, window: usize) -> usize;
    /// The index a `1`–`9` key names, if it is in the list.
    pub(crate) fn digit(c: char, len: usize) -> Option<usize>;
    /// The candidate-list keys: Esc goes back; ↑/k and ↓/j/Tab move; Enter or a digit chooses.
    pub(crate) fn pick_key(&mut self, key: &KeyEvent, len: usize) -> Option<Pick>;
}
```

- `picker::edit_query(query, selected, key)` takes `&mut ListCursor` in place of `&mut usize` and
  calls `set(0)` when the query changes; `model_picker` and `resume_picker` pass their cursor.
- The free `picker::step` is removed; `picker::window_start` stays as the primitive the method
  calls. `roles_screen` and `model_picker` (`:458`) keep calling it with a rendered row index
  (headings count as rows), not a selection index; only `resume_picker` and `config_panel` use
  the method.
- Each listed site stores a `ListCursor` in place of its `selected: usize` (struct fields and the
  `rewind` stage variants alike) and calls `step`; the reads become `.get()`.
- `config_panel.rs` and `rewind.rs` (`:236-242`) drop their inline window arithmetic for
  `ListCursor::window_start`.
- `denials.rs` and `usage_prompt.rs` replace their `pick_key` with `ListCursor::pick_key`, mapping
  `Pick::Back` to `picking = false` and `Pick::Chosen(i)` to the `Pick(candidates[i])` answer.
- `question.rs` uses `ListCursor::digit` for its `1`–`9` row jump.
- `rewind.rs` drops its own `step`; Up/Down map to `step(len, up)`.
- `elicitation.rs`: the Left-over-options cursors use `step`. The `focus` move at `:259`
  uses `step` (its only callers pass ±1).
- Each site keeps its own key set (for example `approval.rs` has no Tab-up, `config_panel.rs`
  has no j/k); only the arithmetic is shared. The `n > 0` guards that exist today stay, or go
  where `step` now covers the empty list.

### 3. One `open_prompt`

```rust
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptPhase {
    /// A turn is running: every open prompt still belongs to a live call.
    InTurn,
    /// The turn has ended: only what outlives it opens.
    AfterTurn,
}

fn open_prompt(&mut self, runtime: Option<&AgentRuntime>, prompt: Prompt, phase: PromptPhase)
```

`open_prompt` holds the AFK pre-filter, the closed-reply drop, the notice block and a single
`UsagePause` construction; the phase decides the rows of the table above that differ. The
candidates come from `runtime` when given (none in `AfterTurn`, which passes `None`).
`on_prompt(runtime, prompt)` becomes `self.open_prompt(runtime, prompt, PromptPhase::InTurn)` and
`drain_prompts` loops `try_recv` into `open_prompt(None, prompt, PromptPhase::AfterTurn)`; both
stay as thin wrappers so no caller changes. The behavior in the table is preserved row for row.

### 4. `SessionSnapshot` and the status-line struct

In `app.rs`:

```rust
/// What the surface shows of the session, refreshed whole from the runtime (or, on a device,
/// from the host's status) so no field is newer than another.
#[derive(Clone, Debug)]
pub struct SessionSnapshot {
    pub mode: PermissionMode,
    pub guardian_off: bool,
    pub afk: bool,
    pub afk_stopped: bool,
    pub model: String,
    pub effort: Option<Effort>,
    pub model_accepts_images: bool,
    pub queued: Vec<String>,
    pub queued_agent: Vec<String>,
    pub wakeup_pending: bool,
    pub usage_pause_text: Option<String>,
}
```

`App` gains `pub session: SessionSnapshot` and loses the eleven loose fields; readers become
`app.session.mode` and so on. `App::new`, which already takes `mode` and `model`, builds the
snapshot from those arguments.

In `ui/mod.rs`, `fn session_snapshot(&self, runtime: &AgentRuntime) -> SessionSnapshot` builds
the whole value (the queued-line labels need `self.remote`, so it is a `Ui` method), and
`fn refresh_session(&mut self, runtime)` assigns it. `draw` calls `refresh_session` in place of
the field copies, after `self.sync_remote(runtime)` where `queued` is built today, since the
queued-line labels read `self.remote`; `sync_remote` reads `afk` (`ui/remote.rs:1000-1004`) from
the runtime (`runtime.state.afk_on()`) rather than `App`, so it does not see a stale value.
`change_mode`, the AFK review in `ui/commands/afk.rs`, `/effort` in
`ui/commands/model.rs`, and `guardian_disable` / `guardian_enable` in
`ui/commands/guardian.rs` call it in place of their hand writes (or, for the guardian pair, after
`set_guardian_off`), so a handler sees fresh state
straight after a change. On a device, `apply_status` starts from `app.session.clone()`, overwrites the fields `Status`
carries and assigns it once (leaving `queued_agent`, `model_accepts_images`, `wakeup_pending` and `usage_pause_text` at the
values the device already has, since `Status` does not carry them).

In `lib.rs`, the 13 `statusline_*` fields move into one `struct StatusLineRunner` (new file
`fontaine-tui/src/ui/statusline.rs`, re-using the field names without the prefix), held as
`Ui::statusline`. Methods that touch only those fields move into `impl StatusLineRunner`; the
ones that also need `App` or the runtime stay on `Ui` and reach the fields through
`self.statusline`. `StatuslineTrigger` moves with it; its imports in `ui/mod.rs` and `ui/tests.rs` are updated, and
the SDK import at `ui/mod.rs:41` is renamed (`use fontaine_sdk::core::statusline as
sdk_statusline`) so it does not clash with the new `statusline` module.

### 5. Dialog bookkeeping

A `macro_rules! dialogs { $( $variant:ident($payload:ty) => $title:expr, $prompt:expr ),* }`
in `dialogs.rs` generates `DialogKind`, `Dialog`, `KINDS`, `DialogKind::ALL`, `title()`,
`prompt_kind()`, `Dialog::kind()`, `Dialog::id()` and `Dialog::set_id()` from one list, in the
current order (the order is the priority order). `DialogKind` is emitted with
`#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]`. Every payload has an
`id: u64` field, so `id()` and `set_id()` expand to `p.id`.

One counter set: `Dialogs` extends its per-kind `opened` counters with three per-call ones
(approval, question, elicitation) and exposes
`pub(crate) fn next_id(&mut self, layer: Layer) -> u64`, which matches on `Layer::Dialog(kind)`,
`Layer::Approval`, `Layer::Question` and `Layer::Elicitation`. `Dialogs::begin` draws from it with
`Layer::Dialog(kind)`, and `App::begin_approval_with`, `begin_question_with` and
`begin_elicitation` draw from it through `self.dialogs.next_id(layer)`. The three `App` counters
go. Ids stay per kind and start at 1.

## Implementation Steps

1. **Clip**: add `text.rs` with `clip` and its tests; switch every copy and inline variant listed
   above; delete the copies and `transcript::truncate`.
2. **List cursor**: add `ListCursor` and `Pick` to `picker.rs` with tests; migrate
   `model_picker`, `resume_picker` (and `edit_query`), then each hand-rolled site; delete `picker::step`,
   `rewind::step` and the two `pick_key` bodies.
3. **Prompts**: add `PromptPhase` and `open_prompt` in `ui/mod.rs`; reduce `on_prompt` and
   `drain_prompts` to wrappers.
4. **Dialogs**: write the macro and `Dialogs::next_id` over the extended counters; drop the three
   `App` counters.
5. **Session snapshot**: add `SessionSnapshot`, `session_snapshot` and `refresh_session`; rename
   the readers; switch `change_mode`, `afk.rs`, `model.rs`, `guardian.rs` and `apply_status`.
6. **Status line**: move the 13 fields and their self-contained methods into
   `ui/statusline.rs`; rename the SDK `statusline` import and fix the `StatuslineTrigger` imports.
7. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test -p fontaine-tui`
   after each step; commit per step.

## Files to Modify

- New: `rust/fontaine-tui/src/text.rs`, `rust/fontaine-tui/src/ui/statusline.rs`
- `rust/fontaine-tui/src/lib.rs`, `app.rs`, `dialogs.rs`, `picker.rs`
- Clip sites: `accounts_screen.rs`, `config_panel.rs`, `roles_screen.rs`, `rewind.rs`,
  `transcript.rs`, `reports.rs`, `statusbar.rs`, `todo_panel.rs`, `view.rs`, `resume_picker.rs`,
  `model_picker.rs`, `agent_list.rs`
- Cursor sites: `agents_panel.rs`, `denials.rs`, `usage_prompt.rs`, `approval.rs`,
  `question.rs`, `elicitation.rs`, plus the clip files above that also hold cursors
- Prompt/session: `ui/mod.rs`, `ui/commands/afk.rs`, `ui/commands/model.rs`, `ui/commands/guardian.rs`, `ui/remote.rs`,
  `remote/client_ui.rs`, `remote/event.rs`, `linear.rs`, `spinner.rs`, `ui/tests.rs`
- `CHANGELOG.md`

## Trade-offs

- **`macro_rules!` over `strum`**: `strum` is only a transitive dependency today; a direct one
  brings a proc-macro and still cannot generate `id()`/`set_id()` over the payloads. The macro
  covers all of it in one place.
- **Per-kind ids over one global counter**: a single counter across kinds is simpler, but devices
  and the notifier match an id within its kind and the dialog tests pin per-kind numbering; one
  set of counters in `Dialogs` removes the duplicated bookkeeping without renumbering.
- **`ListCursor` keeps each site's key set**: one shared key map would be smaller but would change
  keys users rely on (for example Tab in `approval.rs`, j/k inside the question's free-text row).
  Only the candidate pickers, whose keys are already identical, share `pick_key`.
- **Char-count clip**: switching every overlay to display width would fix CJK overflow, but it is
  a behavior change across every screen with its own risks; it stays out of a dedup change.
- **Wrappers kept for `on_prompt`/`drain_prompts`**: renaming every caller would touch the same
  lines as the open action-regrouping change in `ui/turn.rs` for no gain.

## Decisions

## Documentation

None: no user-facing behavior changes apart from `…` at the end of a cut row in the `/model` and
`/resume` pickers, the queued row and the slash menu, which needs no doc.
`CHANGELOG.md` gets an entry.

## Testing Strategy

- `text::clip`: unit tests for fits, cut, `width == 0`, `width == 1`, and multi-byte text.
- `ListCursor`: `stepping_wraps_and_an_empty_list_stays_put` is rewritten against
  `ListCursor::step`; unit tests for wrap both ways, empty list, `window_start` (the existing
  `picker.rs` cases), `digit` in and out of range, and `pick_key` for each key it handles plus an
  ignored key.
- Existing tests of every migrated widget (`denials`, `usage_prompt`, `approval`, `question`,
  `rewind`, `config_panel`, `accounts_screen`, `roles_screen`, `agents_panel`, `model_picker`,
  `resume_picker`, `todo_panel`, `view`) stay green, with only the mechanical `app.<field>` →
  `app.session.<field>` renames.
- `open_prompt`: a table test in `ui/tests.rs` that feeds each `Prompt` variant through both
  phases and checks what opened, pinning the table above (the existing `on_prompt` /
  `drain_prompts` tests stay).
- `SessionSnapshot`: a `ui/tests.rs` test that changes the mode through `change_mode` and toggles
  the guardian escape hatch through `/guardian-disable` and `/guardian-enable`, then checks `ui.app.session` before any draw — this
  is the stale-read bug the snapshot exists to remove.
- `Dialogs`: the existing per-kind id tests stay; add one for `next_id` on the per-call layers,
  and keep `all_lists_every_kind_in_declaration_order`. The existing `app.rs` overlay-precedence
  test stays green unchanged.
- Remote: the existing `remote/client_ui.rs` and `remote/event.rs` status round-trip tests stay
  green.

## Open Questions
