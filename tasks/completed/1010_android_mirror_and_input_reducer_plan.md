# Android: Mirror Out of app.rs and a Portable Input Reducer Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1010

## Overview

Two pure refactors of `rust/fontaine-android`, split out of the #939 tracking issue, neither
changing behaviour. First, the per-session `Mirror` and its tests leave the 2,660-line `app.rs`
for their own module, `src/mirror.rs`, so `app.rs` holds only navigation, pairing and the session
list. Second, the portable decisions buried in the Android-only `Activity::handle_tap` and
`Activity::input` (`src/android/mod.rs`) move into a portable reducer, `src/input.rs`. The reducer
returns the keyboard, clipboard, camera and controller work it needs as data (`Effect`), so host
tests on every OS cover the decisions and the `android/` layer only carries the effects out. The
issue allows two PRs; this plan ships both halves in one PR, as two commits, because each is
small and both touch only this crate.

## Current State

### `app.rs`

- `App` (`app.rs:107`) owns the screen, bindings, sessions (`Live`, `:87`, each with a
  `mirror: Mirror`), the idle mirror, pairing state, notices and the clock.
- `Mirror` (`app.rs:133`, `impl` at `:817`) is one session's Android-side state on top of
  `fontaine_remote::mirror::Transcripts`: `viewing`, `status`, `dialog`, `answer_sent`,
  `reconnecting`, `notice: Option<SessionNotice>`, `ids: MessageIds`. Its helpers are
  `SessionNotice` (`:100`), `NOTICE_TTL` (`:53`), `MAIN_ONLY` (`:26`), `rank` and `age` (just after
  the `impl`). `Mirror::view` (`:1130`) builds the `View` the renderer reads.
- `App` reaches into `Mirror`'s private fields directly: `live.mirror.reconnecting = Some(0)` in
  `pause` and on `SessionDown`, `reconnecting = None` and `answer_sent = false` in `session_up`,
  and `s.mirror.status` in `session_names` and `groups` (`SessionState::Connecting` while it is
  `None`). `App` forwards to `Mirror`'s private methods (`send_prompt`, `view_agent`,
  `stop_agent`, `mode_choices`, `set_mode`, `answer_approval`, `answer_question`,
  `on_client_event`, `age_notice`, `view`).
- The `View` types (`View`, `DialogView`, `AgentChip`, `AgentHeader`, `ModeView`, `ModeChoice`,
  `HomeGroup`, `SessionRow`, `SessionState`, `IdleState`, `row_label`, `agent_combo_label`) are
  public in `app.rs` and used by `ui`.
- `#[cfg(test)] pub(crate) mod fixtures` (`app.rs:1249`) builds paired `App`s and is used by
  `app.rs`'s tests and `ui/tests.rs` (`crate::app::fixtures::…`). The inline `mod tests`
  (`app.rs:1349`–`:2660`) mixes App navigation tests with Mirror behaviour tests.

### `android/mod.rs`

`Activity::handle_tap` (`:741`) and `Activity::input` (`:927`) compile only for Android but hold
portable decisions:

- **Paste** (`Tap::PasteField`): reads the clipboard, then on `Screen::Session` inserts at the
  cursor, on `Screen::Scan` replaces the field with the trimmed text, on any other screen does
  nothing; on a change it calls `ime.note_wholesale()`.
- **Submit** (`Tap::SubmitField`): on `Session` → `app.send_prompt(text)`; on `Scan` →
  `app.submit_link(text)`; any other screen returns before touching anything. Otherwise it clears
  the field (`note_wholesale`), hides the keyboard, sets `chrome.sent()` and performs the action.
- **Copy / Cut / CopyBlocks**: write the field selection or the block text to the clipboard; an
  empty text writes nothing; a failed write sets the notice `"cannot copy to the clipboard"`; Cut
  removes the selection and calls `note_wholesale` only after a successful write; CopyBlocks clears the block selection only
  after one.
- **Chrome and keyboard**: `MoveCursor` shows the keyboard; `InsertCommand` replaces the field,
  opens the composer and shows the keyboard; `Compose` likewise without touching the field;
  `ToggleDrawer` toggles and hides the keyboard when it left `Composing`; `ViewAgent` and
  `CloseChrome` dismiss the drawer; `Back` resets the chrome, goes home, refreshes the bindings and
  performs `back_home`'s action.
- **App forwarding**: `ConfirmPairing`, `ForgetBinding`, `Interrupt`, `StopAgent`, `SetMode`,
  `Approval`, `Question` call the `App` and perform the returned `Action`; `OpenScan`,
  `DeclinePairing`, `OpenSession` call the `App`.
- **Platform**: `GrantCamera` asks Java for the permission and resets `camera_denied` /
  `permission_stale`; `ToggleWrap` flips `wrap` and saves it in the store.
- **Pinch-start hit test** (`input`, `:950` and `:972`): a pinch may start only on
  `Screen::Session`, with the drawer closed, and with the first finger inside the transcript rect
  drawn last frame (`ui_state.transcript_rect()`, inclusive edges).
- **Back routing** (`input`, `:942`, `:1032`, `:1058`): the route is `back::route(screen, chrome)`,
  taken once per frame before the events; a Back key-down on `CloseChrome` later sets
  `chrome.back()` and hides the keyboard if it was `Composing`, and one on `Home` runs
  `handle_tap(Tap::Back)`. The key-down/key-up pairing is already portable (`back::BackKey`).
- **Keys and submit** (`input`, `:1069`): each pressed key goes through `keys::apply`; a key that
  asks to submit, or an IME submit (`ime_bridge::take`), submits through `Tap::SubmitField` when
  the field is non-empty.
- Order after the event loop: save the text scale if a pinch ended, then Back's chrome close, then
  leaving for home, then the keys, then the submit.

`Tap` itself (`ui/state.rs:13`) lives in `ui`, which is compiled only for Android and tests
(`lib.rs:23`), so a portable reducer cannot name it today. `ui/tests.rs:161` keeps a hand copy of
`handle_tap`'s chrome transitions (`fn mirror`) so the ImGui tests can follow taps.

Portable building blocks already exist: `Field` (`field.rs`), `ImeSync::note_wholesale`
(`ime.rs`), `Chrome` (`chrome.rs`), `back::{route, BackAction}` (`back.rs`), `keys::{apply, Key}`
(`keys.rs`) and `layout::Rect` (`layout.rs:135`).

## Design

### Half 1 — `src/mirror.rs`

Move `Mirror`, `SessionNotice`, `NOTICE_TTL`, `MAIN_ONLY`, `rank`, `age`, `impl Default for
Mirror` and the whole `impl Mirror` (including `view`, `chips`, `header`, `status_chips`) into a new
`pub mod mirror` in `lib.rs`. Item bodies are moved verbatim.

- The `View` types stay in `app.rs`: they are the app's view, built from both `App` and `Mirror`.
  `mirror.rs` imports them from `crate::app` (the two modules reference each other, which is fine
  within a crate).
- Methods `App` calls become `pub(crate)`: `send_prompt`, `view_agent`, `stop_agent`,
  `mode_choices`, `set_mode`, `answer_approval`, `answer_question`, `on_client_event`,
  `age_notice`, `view`. The tests staying in `app.rs` also call `can_answer` (via
  `app.mirror().can_answer()`), so it becomes `pub(crate)` too.
- `NOTICE_TTL` becomes `pub(crate)` in `mirror.rs`; `app.rs`'s tests module imports it for the
  notice-aging tests that stay.
- `App`'s direct field writes become three small `pub(crate)` methods on `Mirror`, so its fields
  stay private to `mirror.rs`:
  - `link_down(&mut self)` — `reconnecting = Some(0)` (used by `pause` and `SessionDown`);
  - `link_up(&mut self)` — `reconnecting = None; answer_sent = false` (used by `session_up`, with
    its comment about the hub replaying only the gap moving onto the method);
  - `status(&self) -> Option<&Status>` — read by `session_names` and `groups`.
- `Mirror::new` stays `pub` (it is today).
- Tests: `mirror.rs` ends with `#[cfg(test)] mod tests;` and the Mirror behaviour tests move to
  `src/mirror/tests.rs` (the `ui.rs` + `ui/` layout), using `crate::app::fixtures::*`. The
  fixtures stay in `app.rs` because they build `App`s and `ui/tests.rs` imports them from there.
  Tests that move:
  `the_transcript_follows_the_snapshot_and_its_events`,
  `mode_choices_keep_cycle_order_and_mark_the_current_mode`,
  `set_mode_sends_only_a_listed_different_mode_on_a_connected_session`,
  `an_older_host_shows_the_mode_and_never_receives_a_set_mode`,
  `the_mode_is_not_settable_while_reconnecting`,
  `an_approval_never_offers_always_allow_and_refuses_it`,
  `a_disconnect_mid_approval_sends_no_answer_and_the_snapshot_reopens_it`,
  `a_question_is_answered_with_one_option_and_a_multi_select_is_left_to_the_host`,
  `a_host_only_dialog_says_the_host_is_waiting`, `a_slash_line_is_a_slash_and_other_text_a_prompt`,
  `a_host_that_classifies_lines_gets_every_line_as_a_line`,
  `a_shell_line_to_an_older_host_is_refused_locally`, `message_ids_differ`,
  `a_rejected_prompt_and_host_notices_reach_the_view`,
  `a_host_warning_after_an_answer_reopens_the_dialog`,
  `reconnecting_clears_when_the_link_is_back`,
  `the_bar_lists_main_then_running_then_failed_then_the_rest`,
  `the_bar_is_hidden_while_only_main_exists_or_the_host_is_old`,
  `suggestions_list_on_main_and_are_empty_in_a_subagent_view`,
  `skills_from_a_status_reach_the_view_and_the_suggestions`,
  `viewing_a_subagent_shows_its_transcript_and_sends_to_it`,
  `a_slash_line_in_a_subagent_view_is_refused_locally`,
  `a_shell_line_in_a_subagent_view_is_refused_locally`,
  `stop_names_the_viewed_subagent_and_main_has_none`, `an_unknown_agent_cannot_be_viewed`,
  `agent_tagged_events_build_that_transcript_and_agent_gone_returns_to_main`,
  `a_pending_job_output_tails_the_subagent_it_waits_on`,
  `a_viewed_agent_that_left_the_list_stays_viewable`,
  `the_agent_that_asks_is_badged_and_main_is_when_the_dialog_names_none`,
  `a_new_snapshot_drops_a_view_of_an_agent_the_host_no_longer_has`,
  `a_snapshot_keeps_a_view_of_an_agent_listed_without_a_transcript`,
  `status_chips_and_queued_lines_reach_the_view`.
  The three `agent_combo_label` tests and their `chip` helper stay in `app.rs`, where the
  function lives.
  Tests that stay in `app.rs` because they exercise `App`'s list, naming, clock or screens: the
  pairing/link/screen tests, `session_up_and_down…`, `a_new_session_of_a_binding…`,
  `events_go_to_the_right_mirror…`, `forgetting…`, `a_session_binding…`, the background/resume
  tests, `a_down_session_refuses_input_until_it_is_back`, the naming tests with
  `identity_status`, the notice-aging tests with `info` (they drive `App::tick`), the group/row
  tests, `events_before_the_session_starts_are_ignored`, and `status_event`'s users. A helper
  moves with its users (`with_lines` moves with the tests above that use it); one used on both sides goes into `fixtures`.
  Test bodies are moved verbatim; only `use` lines change.

### Half 2 — `src/input.rs`, the portable reducer

New `pub mod input` in `lib.rs` (portable, compiled everywhere).

**`Tap` moves here** from `ui/state.rs` unchanged; `ui/state.rs` re-exports it
(`pub use crate::input::Tap;`) so `ui` code and `ui/tests.rs` keep compiling unchanged.

```rust
/// What the activity must do for the reducer: work that needs the platform.
#[derive(Debug, PartialEq)]
pub enum Effect {
    ShowKeyboard,
    HideKeyboard,
    /// Read the clipboard and hand its text to `Input::paste`.
    ReadClipboard,
    /// Put `text` on the clipboard, then call `Input::copied(then)` on success or
    /// `Input::copy_failed()` on failure.
    WriteClipboard { text: String, then: AfterCopy },
    /// Ask for the camera permission.
    RequestCamera,
    ClearBlockSelection,
    ToggleWrap,
    RefreshBindings,
    Perform(Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterCopy { Nothing, Cut, ClearBlockSelection }

/// The state the decisions read and change, borrowed from the activity for one call.
pub struct Input<'a> {
    pub app: &'a mut App,
    pub field: &'a mut Field,
    pub ime: &'a mut ImeSync,
    pub chrome: &'a mut Chrome,
}

impl Input<'_> {
    pub fn tap(&mut self, tap: Tap) -> Vec<Effect>;
    pub fn paste(&mut self, text: &str);
    pub fn copied(&mut self, then: AfterCopy) -> Vec<Effect>;
    pub fn copy_failed(&mut self);
    /// After the frame's events: the Back a key-down routed (`None` when none came), the keys
    /// pressed, and whether the IME asked to submit, in that order.
    pub fn after_events(&mut self, back: Option<BackAction>, keys: &[Key], ime_submit: bool)
        -> Vec<Effect>;
}

/// The chrome a tap leaves, before the screen checks `Input::tap` adds (a submit off the
/// session and scan screens changes nothing).
pub fn chrome_after(chrome: Chrome, tap: &Tap) -> Chrome;

/// Whether a touch at `point` may start a pinch.
pub fn pinch_may_start(screen: &Screen, chrome: Chrome, transcript: Option<Rect>,
    point: (f32, f32)) -> bool;
```

Add `#[derive(Debug, PartialEq)]` to `Action`; its payloads (`ClientMsg`, `Ticket`, `BindingId`)
already derive both.

Each `Tap` arm of `Input::tap` reproduces `handle_tap` exactly, with the platform calls replaced
by effects in the same order (e.g. `Back` → chrome via `chrome_after`, `app.back_home()`, then
`[RefreshBindings, Perform(action)]`; `SubmitField` on Session/Scan → clear field + note
wholesale, `HideKeyboard` always on Session/Scan, followed by `Perform(action)` only for `Some(action)`, chrome `sent()`). A
`Perform` is emitted only for `Some(action)`. The one exception to "exactly": `tap(PasteField)`
emits `ReadClipboard` only on `Screen::Session` and `Screen::Scan` and returns no effects
elsewhere. `paste` holds the per-screen rule and re-checks the
screen so `paste` is safe to call on its own. `copy_failed` sets the
`"cannot copy to the clipboard"` notice. `after_events` holds the post-loop order of `input`:
Back's chrome close (with `HideKeyboard` when it was `Composing`), then `Home` as `tap(Tap::Back)`,
then `keys::apply` for each key, then a submit through `tap(Tap::SubmitField)` when anything asked
and the field is non-empty. The pinch-end text-scale save stays in the activity before calling
`after_events`, preserving the order.

The activity side shrinks to:

```rust
fn input_mut(&mut self) -> Input<'_> { /* split borrows of app, field, ime, ui_state.chrome */ }
fn run(&mut self, effects: Vec<Effect>) { for e in effects { self.effect(e) } }
fn effect(&mut self, effect: Effect) {
    match effect {
        ShowKeyboard => ime_bridge::show(..), HideKeyboard => ime_bridge::hide(..),
        ReadClipboard => if let Some(t) = jni_bridge::clipboard_text(..) { self.input_mut().paste(&t) },
        WriteClipboard { text, then } => if jni_bridge::set_clipboard_text(.., &text).is_some()
            { let e = self.input_mut().copied(then); self.run(e) } else { self.input_mut().copy_failed() },
        RequestCamera => { request_camera; camera_denied = false; permission_stale = true }
        ClearBlockSelection => self.ui_state.clear_block_selection(),
        ToggleWrap => { flip; store.set_wrap; report on error }
        RefreshBindings => self.refresh_bindings(),
        Perform(action) => self.perform(Some(action)),
    }
}
```

`handle_tap(tap)` becomes `let e = self.input_mut().tap(tap); self.run(e);`. In `input`, the
`may_start` computation calls `input::pinch_may_start(self.app.screen(), self.ui_state.chrome,
self.ui_state.transcript_rect(), (x, y))`; the per-batch `back`/`leave` flags become one
`Option<BackAction>` recorded at the routed key-down; `pressed` and `submitted` are handed to
`after_events`. `write_clipboard`, `write_clipboard_text` and `clear_field` go away.
`ui/tests.rs`'s hand-copied `fn mirror` is replaced by `input::chrome_after`, so the ImGui tests
follow the real transitions.

## Implementation Steps

Commit 1 — Mirror:

1. Create `rust/fontaine-android/src/mirror.rs` with the moved items; add `pub mod mirror;` to
   `lib.rs` (alphabetical).
2. Add `link_down`, `link_up`, `status`; make the forwarded methods `pub(crate)`; replace `App`'s
   field accesses.
3. Create `src/mirror/tests.rs` with the listed tests; trim `app.rs`'s imports and tests.
4. `cargo fmt`, `cargo clippy -p fontaine-android --all-targets -- -D warnings`,
   `cargo nextest run -p fontaine-android`; confirm the test count is unchanged.

Commit 2 — input reducer:

5. Create `src/input.rs` with `Tap` (moved), `Effect`, `AfterCopy`, `Input`, `chrome_after`,
   `pinch_may_start`, and its tests (inline `#[cfg(test)] mod tests` is fine for a new module of
   this size; use `src/input/tests.rs` if they exceed ~300 lines). Add `pub mod input;`.
6. Re-export `Tap` from `ui/state.rs`; replace `ui/tests.rs`'s `fn mirror` with `chrome_after`.
7. Rewrite `handle_tap` and the decision parts of `input` in `android/mod.rs` as above.
8. Checks: as step 4, plus the Android compile check, `cargo ndk -t arm64-v8a --platform 26
   clippy -p fontaine-android --all-targets -- -D warnings` (CI's line; if no Android toolchain is
   available locally, the PR's CI Android job is the check).
9. Update the workspace-layout line for `fontaine-android` in `tasks/fontaine_harness_plan.md`
   (`:238`) to list the portable `mirror` and `input` modules.

## Files to Modify

- `rust/fontaine-android/src/lib.rs`
- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/mirror.rs` (new)
- `rust/fontaine-android/src/mirror/tests.rs` (new)
- `rust/fontaine-android/src/input.rs` (new)
- `rust/fontaine-android/src/ui/state.rs`
- `rust/fontaine-android/src/ui/tests.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `tasks/fontaine_harness_plan.md` (layout line)

## Trade-offs

- **`Mirror` into `fontaine-remote`** (the #939 alternative): rejected; #938 already moved the
  shared apply logic there, and what is left is Android-only UI state (notice timing, viewing,
  answer debouncing) tied to `View`.
- **Effects as data vs. a `Platform` trait the reducer calls**: the issue asks for data, and data
  keeps the tests free of a mock. The cost is the two-step clipboard calls (`ReadClipboard` →
  `paste`, `WriteClipboard` → `copied`/`copy_failed`), since the reducer cannot await a platform
  result.
- **Borrowed `Input<'a>` vs. moving `field`/`ime` into an owned struct**: borrowing changes no
  ownership in `Activity` and leaves `chrome` inside `UiState` where the renderer reads it.

## Decisions

- 2026-12-19: `Input::tap(Tap::PasteField)` emits `ReadClipboard` only on `Screen::Session` and
  `Screen::Scan` (today `handle_tap` reads the clipboard on any screen); users cannot see the
  difference because the paste control is drawn only on field screens.

## Documentation

No user-facing behaviour changes, so `docs/` is untouched. The master plan's workspace-layout
line for `fontaine-android` gains the new portable modules.

## Testing Strategy

- **Half 1**: the moved tests are the coverage; the crate's test count must match before and
  after (`cargo nextest run -p fontaine-android`).
- **Half 2**, unit tests in `input.rs` on host, one per decision:
  - paste: Session inserts at the cursor; Scan replaces with the trimmed text; Home/Confirm/
    Pairing/Error yield no `ReadClipboard` and leave the field; `paste` on a non-field screen
    does nothing;
  - submit: Session with text → `Perform(Send(..))`, field cleared, chrome `Reading`,
    `HideKeyboard`; Scan with a ticket link → screen `Confirm`, effects exactly `[HideKeyboard]`; other screens → no
    effects, field and chrome unchanged; an empty field via keys/IME does not submit;
  - copy/cut/copy-blocks: empty selection → no effect; non-empty → `WriteClipboard` with the
    right `then`; `copied(Cut)` removes the selection; `copied(ClearBlockSelection)` →
    `ClearBlockSelection`; `copy_failed` sets the notice;
  - chrome/keyboard: `ToggleDrawer` from `Composing` hides the keyboard, from `Reading` does not;
    `InsertCommand` fills the field, composes, shows the keyboard; `MoveCursor` shows it;
  - `Back` tap: chrome reset, home, `[RefreshBindings, Perform(CancelPairing)]` from a pairing
    and `[RefreshBindings]` from a session;
  - `after_events`: `CloseChrome` from `Composing` → `Reading` + `HideKeyboard`; from `Drawer`
    → no `HideKeyboard`; `Home` leaves the session; `System`/`None` change nothing; keys then
    Enter submit; the IME submit flag submits;
  - `pinch_may_start`: inside, on each edge (inclusive), outside, no rect, drawer open, off the
    session screen.
  Tests build state with `app::fixtures` (`paired()`, `ticket()`).
- The existing `ui/tests.rs` ImGui tests keep passing with `chrome_after` in place of the copy.
- **Android compile**: `android/mod.rs` is not built on host. Build it with CI's line
  (`.github/workflows/android.yml:40`) when the target and NDK are installed:
  `cargo ndk -t arm64-v8a --platform 26 clippy -p fontaine-android --all-targets -- -D warnings`. If no Android toolchain is available locally, the PR's CI Android job
  is the check, and the PR says so.

## Manual Verification

Optional, on a device with the APK from the PR's CI: paste a link on the scan screen, send a
prompt, copy a transcript block, pinch the transcript, and press Back from the drawer, composer
and session. Not automated because it needs a phone; the decisions themselves are unit-tested.
