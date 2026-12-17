# TUI Overlay Precedence Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/933

## Overview

#844 gave the one-off dialogs one ordered collection (`dialogs.rs`). The rest of the overlays
(denied list, pickers, panels, screens, the per-call prompts and the transcript view) are still
separate fields on `App`, and their precedence is written out by hand in key routing, paste routing,
drawing, the `covered*` checks, `pending_prompt` and `transcript_has_keys`. This change adds one
ordered enumeration of the open overlays, `App::layers()`. Every one of those places reads it. It
also replaces `Overlay::needs_answer`'s title-string match with the overlay's `Option<PromptKind>`.

## Current State

The precedence order today, which `handle_key` (`rust/fontaine-tui/src/app.rs:1543-1774`) and
`view::overlay_in` (`rust/fontaine-tui/src/view.rs:397-560`) each write out by hand:

1. ticket dialog (`dialogs`, `DialogKind::Ticket`)
2. `denied`
3. the other dialogs, in `DialogKind` order (`dialogs.front()`)
4. `models`, 5. `resume`, 6. `rewind`, 7. `config`, 8. `accounts`, 9. `roles`, 10. `agents`
11. `approval`, 12. `questions.front()`, 13. `elicitations.front()`
14. `transcript_view`

After these come the history search, the `@` completion list and the `/` menu. They are input
helpers, not overlays: `covered()` does not count them. They stay out of scope.

The places that repeat all or part of that order:

- `handle_key` (`app.rs:1543-1774`): one `if let` per layer in order. Approval is the exception.
  Questions and elicitations route only when `approval.is_none()`. The approval's own keys are taken
  later (`app.rs:1866`), after the global arms (Esc interrupt, Ctrl+T, …), which must still see
  keys while an approval is up.
- `dispatch_input` paste (`app.rs:1379-1430`): `above_dialog` (dialogs, denied, models, resume,
  rewind, config), then accounts, roles, then the per-call prompts. Only an elicitation takes
  the paste, and only when no approval, question or `agents` panel is above it.
- `covered`, `overlay_open`, `covered_by_other_than_ticket`, `one_off_other_than_ticket`
  (`app.rs:1510-1543`).
- `pending_prompt` (`app.rs:1257-1274`): dialogs with a `PromptKind`, then approval, question,
  elicitation.
- `view::transcript_has_keys` (`view.rs:367-380`): open and every other layer closed.
- `view::overlay_in`, whose doc comment (`view.rs:382-389`) claims the order matches
  `handle_key`. Only review enforces that claim.
- `Overlay::needs_answer` (`view.rs:347-362`) matches titles. Linear mode uses it to ring the bell
  when an overlay opens (`linear.rs:495`). It leaves out `pairing`, `afk` and `plugins`, which are
  `PromptKind`s (`notify.rs`), so those three never ring in linear mode. Renaming a title would
  silently drop a kind as well.

**Paste drift claimed in the issue.** The issue says `above_dialog` misses `agents` and
`transcript_view` "although both take keys before the accounts screen". In the code both rank
*below* accounts and roles (`handle_key` routes accounts and roles first, and
`transcript_has_keys` requires both closed). So today's paste chain gives the paste to the same
layer the keys go to. The rewrite keeps that behaviour and removes the hand-kept copy.

## Design

### New module `rust/fontaine-tui/src/overlays.rs`

```rust
/// An open overlay: what sits above the message box and has the keyboard while it is on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layer {
    Dialog(DialogKind),
    Denied,
    Models,
    Resume,
    Rewind,
    Config,
    Accounts,
    Roles,
    Agents,
    Approval,
    Question,
    Elicitation,
    Transcript,
}

impl Layer {
    /// The prompt kind it waits on the human as; `None` for a panel or the ticket.
    pub(crate) fn prompt_kind(self) -> Option<PromptKind>;
    /// One of the per-call prompts: an approval, a question or an MCP request for input.
    pub(crate) fn per_call(self) -> bool;
}

impl App {
    /// The open overlays, top first. The one statement of overlay precedence: key and paste
    /// routing, drawing, the "covered" checks and the pending prompt all read it.
    pub(crate) fn layers(&self) -> impl Iterator<Item = Layer> + '_;
    pub(crate) fn top_layer(&self) -> Option<Layer>;
}
```

`layers()` chains three parts: the ticket if it is open, `Denied` if open, the other open dialogs
from `dialogs.open()`, and then a fixed array of `(Layer, bool)` for `Models` … `Transcript`,
filtered on the flag. The order is written once, here. `prompt_kind` is
`DialogKind::prompt_kind` for `Dialog(k)`, the matching `PromptKind` for the three per-call
layers, and `None` for the rest. `Layer` is exhaustive with no wildcard arm, so adding an overlay
forces a decision at every `match`.

### Readers switched over (`app.rs`, `view.rs`)

- `covered()` = `self.layers().next().is_some()`.
- `covered_by_other_than_ticket()` = `self.layers().any(|l| l != Layer::Dialog(DialogKind::Ticket))`.
- `overlay_open()` = `self.layers().any(|l| !l.per_call())`. This keeps its documented meaning:
  any one-off overlay, the transcript view included, even when a per-call prompt sits above it.
- `one_off_other_than_ticket` is removed.
- `pending_prompt()` = the first layer with a `prompt_kind`, paired with that layer's id (dialog
  id, `approval.id`, `questions.front().id`, `elicitations.front().id()`). A private
  `App::prompt_id(Layer) -> Option<u64>` supplies the id. Panels have no prompt kind, so a prompt
  under a panel still counts, as today.
- `view::transcript_has_keys(app)` = `app.top_layer() == Some(Layer::Transcript)`.
- `handle_key`: the `Interrupt` arm keeps calling `transcript_has_keys`. The chain of `if let`
  blocks from the ticket to the elicitation becomes one `match self.top_layer()`. Each arm holds
  today's body unchanged. `Some(Layer::Approval) | None` falls through to the global arms and the
  later `approval_key`, as now. Inside an arm the field is reached with
  `let Some(x) = &mut self.models else { unreachable!(…) }` (or `expect`), since `top_layer`
  said it is open. The ticket arm and the `Dialog(_)` arm keep their existing bodies, with
  `front_mut()` for the non-ticket dialogs.
- Paste: `match self.top_layer()`. `Accounts` and `Roles` call `handle_paste`. `Elicitation`
  pastes into `elicitations.front_mut()`. Every other `Some(_)` drops the paste. `None` runs
  today's search / dropped-PDF / insert body. As shown under Current State, this matches today's
  routing.
- `view::overlay_in`: one `match app.top_layer()`, one arm per layer with today's body-building
  code. The arm for `None` falls through to the search, completion and `/` menu code below. The
  doc comment is rewritten to point at `App::layers` instead of listing the order.

### `needs_answer` → `prompt`

`Overlay` gains `pub prompt: Option<PromptKind>`, which `overlay_in` sets from
`top_layer().and_then(Layer::prompt_kind)`. `Overlay::new` defaults it to `None`, and the search,
completion and menu overlays leave it unset. `needs_answer()` becomes `self.prompt.is_some()`.
The title list is deleted.

**Behaviour change:** in linear mode, the pairing, AFK-review and plugin dialogs now ring the bell
when they open, as every other prompt kind does. The full-screen renderer is unaffected because it
signals through `pending_prompt` and the `Notifier`. That path already covered all three.

### `App` fields

The per-overlay `Option` fields stay. Deriving the order from them is enough to give one source of
truth, and moving ~350 field accesses across `ui/commands/*` into a stack is churn the precedence
fix does not need. The issue's "App shrinks" bullet is conditional on those fields going away, so
it does not apply here (see Decisions).

## Implementation Steps

1. Add `rust/fontaine-tui/src/overlays.rs` (`Layer`, `prompt_kind`, `per_call`, `App::layers`,
   `App::top_layer`, private `App::prompt_id`) and register `mod overlays;` in `lib.rs`.
2. `app.rs`: rewrite `covered`, `covered_by_other_than_ticket`, `overlay_open` and
   `pending_prompt`. Delete `one_off_other_than_ticket`. Convert the `handle_key` overlay chain
   and the paste branch in `dispatch_input` to `match self.top_layer()`.
3. `view.rs`: `transcript_has_keys` via `top_layer`. Convert `overlay_in` to a `match` on
   `top_layer()`. Add `Overlay::prompt` and set it. Make `needs_answer` read it. Fix the doc
   comment.
4. Tests (below).
5. From `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test -p fontaine-tui`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`,
   `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`.

## Files to Modify

- New: `rust/fontaine-tui/src/overlays.rs`
- `rust/fontaine-tui/src/{lib,app,view}.rs`
- Tests in `rust/fontaine-tui/src/{app,view,linear}.rs` as needed

## Trade-offs

- **A method deriving the order vs. a stack that owns the overlays.** A stack (`Vec<Overlay>`
  holding the pickers, panels and prompts) would delete the fields, but every opener and closer in
  `ui/commands/*`, `ui/accounts.rs`, `ui/roles.rs`, `setup.rs` and the tests would change. Several
  layers also outlive their slot in non-stack ways: the roles screen stays open under the model
  picker, and the per-call prompts are queues. `layers()` gives the single answer to "what is
  open, and on top" that #904–#906 need, with no change to who owns what.
- **`match top_layer()` vs. a trait per overlay.** Each layer's key handling maps to different
  `Action`s and touches different `App` state, as in the `Dialogs` precedent. An exhaustive
  `match` keeps that mapping local and compiler-checked.

## Decisions

## Documentation

None. The change is internal to `fontaine-tui`. `CHANGELOG.md` gets an entry when the PR is
opened, noting the linear-mode bell for pairing, AFK review and plugin dialogs.

## Testing Strategy

Unit tests in `fontaine-tui`. All existing routing, overlay, paste and notification tests must
pass unchanged.

- **`overlays.rs`, `layers_list_every_open_overlay_in_one_order`:** open every layer (ticket, a
  denied list, two other dialogs, each picker and panel, an approval, a question, an elicitation
  and the transcript view). Assert that `layers()` yields the full expected sequence. Then close the
  top layer repeatedly. At each step assert that `view::overlay(...)`'s title belongs to
  `top_layer()`, that `pending_prompt()` names the first layer in `layers()` with a prompt kind,
  and that `transcript_has_keys` is true exactly when the transcript is on top. This pins the
  shared order that each hand-written chain used to repeat.
- **Key routing follows `top_layer`:** with one panel open over an approval (for example
  `agents`), and with the transcript view open over nothing, pressing Esc closes the top layer
  only. The existing `handle_key` tests cover the per-layer bodies.
- **Paste follows `top_layer`:** with the accounts screen open under the model picker, a paste is
  dropped. With only the elicitation form open, it lands in the focused field. With the `agents`
  panel over an elicitation, it is dropped.
- **`needs_answer` regression (the issue's bug):** for every `DialogKind` with a `prompt_kind`, and
  for an approval, a question and an elicitation, the drawn overlay's `needs_answer()` is true and
  `overlay.prompt` equals the layer's kind. For the ticket and each panel it is false. The
  pairing, AFK-review and plugin cases pin the three kinds the title list missed. A `linear.rs`
  test checks that opening a pairing dialog rings the bell.
- **`covered*` / `overlay_open`:** with only an approval open, `covered()` is true and
  `overlay_open()` is false. With only the transcript view open, both are true. With only the
  ticket open, `covered()` is true and `covered_by_other_than_ticket()` is false.
