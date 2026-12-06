# TUI Dialog Slots Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/844

## Overview

`App` in `rust/fontaine-tui/src/app.rs` (5,737 lines, ~120 fields) holds twelve one-off dialog
slots, each with its own field, its own `*_opened` counter, its own `begin_*` method and its own
branch in every place that asks "is a dialog open?". Adding a dialog means editing about six places,
and those places already disagree with each other. This refactor puts the twelve slots into one
ordered collection with a single `begin`, a single per-kind id store and a single priority iterator.
The routing, drawing and "is open" checks all read from that one place. It then groups three
clusters of loose `App` fields into sub-structs. The routing order, drawing, ids and notifications
stay exactly as they are today. The one exception is the drift fix described under Design.

## Current State

The twelve slots, with their field, counter and `begin_*` method (`app.rs`):

| Kind | Field | Type | Counter | Begin |
|---|---|---|---|---|
| ticket | `ticket_prompt` | `ticket_prompt::TicketPrompt` | `ticket_opened` | `begin_ticket` |
| unavailable guardian | `unavailable` | `denials::UnavailablePrompt` | `unavailable_opened` | `begin_unavailable` |
| usage pause | `usage_pause_prompt` | `usage_prompt::UsagePausePrompt` | `usage_pause_opened` | `begin_usage_pause` |
| MCP server | `server` | `ConfirmPrompt` | `servers_opened` | `begin_server` |
| pairing | `pairing_prompt` | `ConfirmPrompt` | `pairing_opened` | `begin_pairing` |
| guardian off | `guardian_off_prompt` | `ConfirmPrompt` | `guardian_off_opened` | `begin_guardian_off` (builds its own prompt) |
| bug | `bug_prompt` | `bug_prompt::BugPrompt` | `bug_opened` | `begin_bug` |
| afk review | `afk_review_prompt` | `ConfirmPrompt` | `afk_review_opened` | `begin_afk_review` |
| skill trust | `skill_trust_prompt` | `ConfirmPrompt` | `skill_trust_opened` | `begin_skill_trust` |
| plugin | `plugin_prompt` | `ConfirmPrompt` | `plugin_opened` | `begin_plugin_prompt` |
| setup review | `setup_review` | `ConfirmPrompt` | `setup_review_opened` | `begin_setup_review` |
| setup composition | `setup_composition` | `setup_prompt::CompositionPrompt` | `setup_composition_opened` | `begin_setup_composition` |

The rows are in the shared priority order (key routing, drawing and `pending_prompt`). The
approval, question and elicitation counters (`approvals_opened`, `questions_opened`,
`elicitations_opened`) number queues, not slots, and stay as they are.

Places that list the slots one by one:

- Fields at `app.rs:349-438`, initialisers at `:597-643`, counters at `:497-511` / `:671-685`.
- `begin_*` methods, `app.rs:1231-1316`.
- `pending_prompt`, `app.rs:1321-1363`: the `(PromptKind, id)` of the first waiting prompt, in
  the order unavailable … setup composition, then approval, question, elicitation. Ticket is not a
  prompt and has no `PromptKind`.
- `dispatch_input`'s `above_dialog`, `app.rs:1475-1491`: all 12 slots, plus `denied`, `models`,
  `resume`, `rewind` and `config`.
- `overlay_open`, `app.rs:1599-1604`: ticket, then `one_off_other_than_ticket()`, then
  `plugin_prompt` and `setup_composition` added separately.
- `one_off_other_than_ticket`, `app.rs:1614-1632`: ten slots (it leaves out **`plugin_prompt` and
  `setup_composition`**), plus `denied`, the pickers, `config`, `providers`, `agents` and
  `transcript_view`. It feeds `covered_by_other_than_ticket()` and `covered()`.
- `handle_key`, `app.rs:1664-1780`: one `if let` branch per slot, in priority order, with `denied`
  between ticket and unavailable. Each branch maps the prompt's answer to its `Action` variant and
  clears the slot. Unavailable and usage pause leave the slot open (the driver's `finish_*`
  closes it), and bug keeps it open on `BugAnswer::Level`.
- `view::transcript_has_keys`, `view.rs:364-387`, and `view::overlay_in`, `view.rs:412-500`: one
  branch per slot, with the title and body for each.
- `spinner::active`, `spinner.rs:66-71`: unavailable and usage pause only.
- `answer_for_afk`, `deny_pending`, `finish_usage_pause`, `finish_unavailable` and `prune_closed`
  take or inspect the unavailable and usage-pause slots.

Callers outside `app.rs` that read or clear slots directly: `ui/remote.rs` (ticket, pairing),
`ui/commands/{guardian,skills,afk,bug,plugin,auto_mode_setup,model}.rs`, `ui/mcp.rs`, `ui/mod.rs`,
`spinner.rs`, `notify.rs`, `linear.rs`, `screen.rs`, `ui/tests.rs` and
`examples/live_area.rs`.

**The drift.** `covered()` is false while the plugin or setup-composition dialog is open, though
every other check counts them. `plugin_prompt` (#555) and `setup_composition` (#376) were added to
`above_dialog`, `pending_prompt`, `handle_key` and the view, but never to the list that became
`one_off_other_than_ticket`. When #745 introduced `overlay_open`, it patched the two in by hand.
The effect is that, while either dialog is open:
- `refresh_completion` may open the `@` list behind it;
- `slash_menu` and `ghost_allowed` may answer as if the input were free;
- `ui/remote.rs:861-867` may open a pairing confirmation on top of it, against its own comment
  ("only when nothing else holds the keyboard").

Key routing hides most of this, because the dialog's branch runs first, but the remote pairing case
is a real hole.

Loose field clusters the issue names:

- Status-bar figures, `app.rs:400-430`: `running_agents`, `background_shells`,
  `background_monitors`, `scheduled`, `goal`, `statusline`, `context`, `command_line`,
  `recent_verdicts`, `cwd`, `session_identity`, `branch`, `home`, `head_cache`.
- Suggestion state, `app.rs:455-475`: `suggestion`, `suggestion_rest`, `unused_suggestions`,
  `backed_off_turns`, `automatic_next`, `automatic_turn`, `pending_suggestion`,
  `suggestion_due`, `last_turn_finished`, `completed_turns`.
- Slash menu and `@` completion, `app.rs:477-494` with `menu` at `:386`: `menu`, `menu_prompts`,
  `hidden_prompt_notices`, `slash_selected`, `slash_dismissed`, `completion`, `dismissed`,
  `files`, `mcp_mentions`.

## Design

### New module `rust/fontaine-tui/src/dialogs.rs`

```rust
/// The one-off dialogs, in priority order: the order keys are routed in, overlays drawn in and
/// prompts signalled in. Reordering the variants reorders all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DialogKind {
    Ticket, Unavailable, UsagePause, Server, Pairing, GuardianOff,
    Bug, AfkReview, SkillTrust, Plugin, SetupReview, SetupComposition,
}

impl DialogKind {
    pub const ALL: [DialogKind; 12] = [/* in declaration order */];
    /// The prompt kind it notifies and is reported to devices as; `None` for the ticket.
    pub(crate) fn prompt_kind(self) -> Option<PromptKind>;
    /// The overlay title the view draws.
    pub(crate) fn title(self) -> &'static str;
}

pub enum Dialog {
    Ticket(TicketPrompt),
    Unavailable(UnavailablePrompt),
    UsagePause(UsagePausePrompt),
    Server(ConfirmPrompt),
    Pairing(ConfirmPrompt),
    GuardianOff(ConfirmPrompt),
    Bug(BugPrompt),
    AfkReview(ConfirmPrompt),
    SkillTrust(ConfirmPrompt),
    Plugin(ConfirmPrompt),
    SetupReview(ConfirmPrompt),
    SetupComposition(CompositionPrompt),
}

impl Dialog {
    pub fn kind(&self) -> DialogKind;
    pub fn id(&self) -> u64;
    fn set_id(&mut self, id: u64);
}

#[derive(Default)]
pub struct Dialogs {
    slots: [Option<Dialog>; 12],   // indexed by `kind as usize`
    opened: [u64; 12],             // per-kind id counters
}

impl Dialogs {
    /// Opens `dialog` in its kind's slot, replacing any open one, with the next id of its kind.
    pub fn begin(&mut self, dialog: Dialog);
    pub fn get(&self, kind: DialogKind) -> Option<&Dialog>;
    pub fn get_mut(&mut self, kind: DialogKind) -> Option<&mut Dialog>;
    pub fn is_open(&self, kind: DialogKind) -> bool;
    pub fn close(&mut self, kind: DialogKind) -> Option<Dialog>;
    /// The open dialogs, highest priority first.
    pub fn open(&self) -> impl Iterator<Item = &Dialog>;
    pub fn front(&self) -> Option<&Dialog>;
    pub fn front_mut(&mut self) -> Option<&mut Dialog>;
    pub fn any_open(&self) -> bool;
}
```

Each prompt type keeps its `id` field (`pub` or `pub(crate)`); `Dialog::id`/`set_id` forward to it, so the prompt
modules do not change. Callers that need a typed prompt match on the variant, for example
`if let Some(Dialog::Bug(p)) = app.dialogs.get_mut(DialogKind::Bug)`. There are no per-kind
accessor methods, since those would bring back the per-kind boilerplate.

### `App` changes

- Remove the 12 slot fields and their 12 counters. Add `pub dialogs: Dialogs`.
- Remove the 12 `begin_*` methods. Callers use `app.dialogs.begin(Dialog::Server(prompt))`.
  `begin_guardian_off()` becomes `dialogs.begin(Dialog::GuardianOff(guardian_prompt::new()))`
  at its one production call site (`ui/commands/guardian.rs`) and three test call sites
  (`notify.rs`, `linear.rs`, `app.rs`).
- `pending_prompt`: `self.dialogs.open().find_map(|d| Some((d.kind().prompt_kind()?, d.id())))`,
  then approval, question, elicitation as now.
- The three "is open" checks all derive from `dialogs`:
  - `above_dialog` = `self.dialogs.any_open() || denied || models || resume || rewind || config`.
  - `one_off_other_than_ticket` = `self.dialogs.open().any(|d| d.kind() != DialogKind::Ticket) ||`
    the non-slot overlays it lists today.
  - `overlay_open` = `self.dialogs.any_open() || self.one_off_other_than_ticket()`. The separate
    `plugin_prompt`/`setup_composition` terms go away.
  - The non-slot overlays (`denied`, the pickers, `config`, `providers`, `agents`,
    `transcript_view`) are not dialogs with ids and stay outside `Dialogs`. Each check keeps
    exactly the set of them it has today.
- `handle_key`: keep the ticket branch first, through `get_mut(Ticket)`, then the `denied`
  branch, then one `if let Some(dialog) = self.dialogs.front_mut()` with a `match` that maps
  each variant's answer to its `Action` and returns a `close: bool`. The ticket cannot be the front
  dialog here because its branch returned earlier. When `close` is true, the slot is closed after
  the match. The per-variant keep-open rules are unchanged: unavailable and usage pause never close
  here, and bug stays open on `Level`.
- `answer_for_afk`, `deny_pending`, `finish_*` and `prune_closed` use
  `dialogs.close(kind)` / `get(kind)`.

### View

- `transcript_has_keys`: the 12 `is_none()` terms become `!app.dialogs.any_open()`.
- `overlay_in`: keep the ticket branch (it sizes its body from `terminal_height`), then `denied`,
  then one branch on `app.dialogs.front()`. That branch builds `Overlay::new(kind.title(), body,
  footer).with_instance(id)`, matching the variant only for the body call. The usage pause body
  takes `usage_pause_text`; the others take `(width, theme)`. The struct-update form and
  `Overlay::with_instance` (`view.rs`) give the same `Overlay`.

### Drift fix (the one behaviour change)

Because all three checks now derive from one list, `covered()` becomes true while the plugin or
setup-composition dialog is open, as it already is for the other ten. This fixes the remote
pairing hole and the completion/menu cases described in Current State. Two other `covered()`
consumers change with it: `view::draw_input` now dims the input box while either dialog is open, and
the Ctrl+C `!self.covered() && self.close_palette()` check now behaves as under the other ten.

### Sub-structs (`app.rs`)

Each is a plain `#[derive(Default)]` struct with the same field names and visibility, so a call
site changes from `app.x` to `app.group.x`:

- `pub status: StatusFigures`: the status-bar cluster listed above.
- `pub suggest: SuggestionState`: the suggestion cluster listed above.
- `pub slash: SlashState`: the menu and completion cluster listed above.

`App`'s methods stay on `App`. The only field `App::new` sets to a non-default value is `menu`;
`App::new` sets it as `SlashState { menu: builtin_menu(), ..Default::default() }`. Private fields stay private: the sub-structs
live in `app.rs`, so `App`'s methods can still reach them.

## Implementation Steps

1. **Dialogs module.** Add `dialogs.rs` (registered `pub mod dialogs;` in `lib.rs`, since
   `examples/live_area.rs` opens dialogs) with `DialogKind`, `Dialog` and `Dialogs`, plus its unit
   tests.
2. **App switch-over.** In `app.rs`, replace the fields, counters, `begin_*` methods,
   `pending_prompt`, the three checks, `handle_key`'s slot branches and the AFK/deny/finish/prune
   helpers as in Design.
3. **View and spinner.** Switch `view.rs` (`transcript_has_keys`, `overlay_in`) and
   `spinner.rs::active` over.
4. **Callers.** Update `ui/remote.rs`, `ui/mcp.rs`, `ui/mod.rs`,
   `ui/commands/{guardian,skills,afk,bug,plugin,auto_mode_setup,model}.rs`, `notify.rs`,
   `denials.rs`/`usage_prompt.rs` (doc comments naming `App::begin_*`), and
   `examples/live_area.rs`.
5. **Tests.** Update the tests in `app.rs`, `linear.rs`, `screen.rs`, `notify.rs`, `spinner.rs` and
   `ui/tests.rs` to the new access paths, without changing any assertion. Add the drift regression
   test (Testing Strategy).
6. **Sub-structs.** Add `StatusFigures`, `SuggestionState` and `SlashState`, and move the fields.
   Update every access in `fontaine-tui` (`statusbar.rs`, `remote/event.rs`,
   `remote/client_ui.rs`, `ui/mod.rs`, `ui/turn.rs`, `ui/commands/plugin.rs`, `view.rs`,
   `linear.rs`, tests), including `fontaine-tui/src/lib.rs` (`ui.app.menu`).
7. **Checks.** From `rust/`, run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test -p fontaine-tui -p fontaine`,
   `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`, and
   `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`.

## Files to Modify

- New: `rust/fontaine-tui/src/dialogs.rs`
- `rust/fontaine-tui/src/{lib,app,view,spinner,notify,denials,usage_prompt,linear,screen,statusbar}.rs`
- `rust/fontaine-tui/src/remote/{event,client_ui}.rs`
- `rust/fontaine-tui/src/ui/{mod,mcp,remote,turn,tests}.rs`
- `rust/fontaine-tui/src/ui/commands/{guardian,skills,afk,bug,plugin,auto_mode_setup,model}.rs`
- `rust/fontaine-tui/examples/live_area.rs`

## Trade-offs

- **Enum of variants vs. a trait object list.** A `Box<dyn DialogPrompt>` list would make
  `handle_key` and the view fully generic, but every answer maps to a different `Action` and four
  prompt types have different body signatures. The trait would end up carrying an `Action` factory
  and a body adapter per type. A closed enum keeps that mapping as one `match` per site, which the
  compiler checks for exhaustiveness. That is the property that stops the drift from coming back.
- **Fixed slot array vs. an ordered `Vec`.** Each kind holds at most one dialog, and `begin`
  replaces the open one, so an array indexed by kind encodes both the ordering and the
  one-per-kind rule with no sorting.
- **Ticket and `denied` routing.** The ticket is in the list because it is a slot with an id, which
  is what the issue counts. `denied` is a non-answer list with no id and stays outside, so the
  ticket's key and view branches stay explicit to keep `denied` at its current rank.
- **Sub-structs in `app.rs` vs. their own module.** They are plain data with `App` methods acting
  on them. Splitting `App`'s methods across modules is a larger move that the issue does not ask
  for.

## Decisions

- AFK: Id counters stay per kind (`opened: [u64; 12]`) instead of the issue's "one shared id
  counter". A shared counter renumbers dialogs: `notify.rs`'s `each_begin_gives_its_kind_and_id`
  expects `(Unavailable, 1)` after a guardian-off dialog was opened. The issue requires the tests
  to stay green unchanged, and per-kind ids are what devices and the notifier already match on.
- AFK: "Tests stay green unchanged" is read as "no test assertion changes". Tests that set or
  read a removed field (`app.unavailable = Some(..)`, `app.pairing_prompt.as_ref().unwrap().id`)
  are rewritten mechanically to `app.dialogs`. Keeping the old fields only for tests would defeat
  the refactor.
- AFK: The `covered()` drift for plugin/setup-composition is fixed rather than encoded as a
  per-kind exception. The issue asks for one iterator that all three checks use, and a per-kind
  "does not cover" flag would preserve an accidental omission that contradicts
  `ui/remote.rs`'s stated rule. This is the one behaviour change, and a regression test pins it.

## Documentation

None. The change is internal to `fontaine-tui`, and no page under `docs/` describes `App`'s
fields or the dialog plumbing. `CHANGELOG.md` gets an entry when the PR is opened.

## Testing Strategy

- **Existing suites** (`cargo test -p fontaine-tui -p fontaine`) are the main guard: key routing,
  overlay drawing, notifications, device answers, AFK answering and the remote pairing paths are
  already covered, and their assertions must pass unchanged.
- **New unit tests in `dialogs.rs`:**
  - `begin` gives per-kind ids: two `Server` dialogs get 1 and 2, and a later `Pairing` gets 1.
  - `begin` on an open kind replaces it.
  - `open()` yields kinds in `DialogKind` order whatever order they were opened in.
  - `front`/`close`/`any_open` agree.
  - `DialogKind::ALL` lists every variant in declaration order (a test indexes each variant's
    discriminant against its position).
- **New regression test in `app.rs`** for the drift: with only the plugin dialog open,
  `covered()` and `covered_by_other_than_ticket()` are true; the same holds for setup composition.
  It pins the one behaviour change.
- **Priority order test in `app.rs`:** open every slot dialog. Then close the front one repeatedly
  and assert that `pending_prompt` and `view::overlay`'s title step through the same sequence as
  `DialogKind::ALL` (ticket aside for `pending_prompt`). This pins the shared order that the
  previous hand-written chains each repeated.
