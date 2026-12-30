# Android Picker Pause Keeps the Link, and a Refused Submit Keeps the Draft Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1093

## Overview

On the Android app, opening the phone's image picker cuts the live session's link: the picker is a
separate activity, so the pause tears down the controller, and the return has to wait out the
host's redial backoff. A Send tap during that window is then swallowed with no notice: the image
message stays in the composer like a dead button, and a text-only message is cleared from the
field as if it had been sent. The plan keeps the controller (and with it the endpoint and every
session) alive across the picker pause, makes a refused submit keep its draft and say why, and
replaces the pill's frozen "reconnecting in 0.0s" countdown with a plain "reconnecting" label.

## Current State

- **The picker pause cuts the link.** `MainEvent::Pause` (`rust/fontaine-android/src/android/mod.rs:1281-1284`)
  sets `resumed = false`, drops the camera and calls `Activity::stop_controller`
  (`android/mod.rs:753-756`), which drops the `Controller` and calls `App::pause()`. Dropping the
  `Controller` sends `ClientMsg::Bye` on every live session and closes the endpoint
  (`rust/fontaine-remote/src/controller.rs:307-334`); the host's `serve_device` ends and its
  dialer reports `Waiting` and backs off 1 s doubling to 8 s (`rust/fontaine-remote/src/dialer.rs`).
  `App::pause` (`rust/fontaine-android/src/app.rs:437-459`) marks every session `down` and calls
  `Mirror::link_down()`; its only picker exemption is the screen/selection reset at the end, so
  the image picker (`Effect::PickImages` → `App::picker_opened`, `android/mod.rs:803-810`) still
  cuts the link. On return, `MainEvent::Resume` builds a new endpoint under the same node id while
  the host is parked in its backoff, so the session shows reconnecting for seconds after the
  picker closes.
- **A refused submit is swallowed.** `Mirror::send_prompt` (`rust/fontaine-android/src/mirror.rs:160-168`)
  returns `None` at once while `reconnecting.is_some()`, setting no notice. `Input::tap(Tap::SubmitField)`
  (`rust/fontaine-android/src/input.rs:186-206`) only keeps the draft for a refusal when images are
  attached (`!self.images.is_empty()`); for a text-only refusal it falls through to clearing the
  field, hiding the keyboard and marking the chrome sent. The same fall-through clears the draft
  for every other notice-setting refusal (over the size limit, a refused slash/`!` line in a
  subagent view, a `!` line to an older host).
  `a_refused_image_message_keeps_its_text_and_images` (`input/tests.rs:458-469`) covers the images
  case only.
- **The pill's countdown is frozen.** `Mirror::link_down` sets `reconnecting = Some(0)`
  (`mirror.rs:85-88`) and nothing updates it: `ClientEvent::Reconnecting { after_ms }` is sent by
  the attach client (`rust/fontaine-remote/src/client.rs:377-379`), never by the controller path
  (`rust/fontaine-remote/src/controller.rs:471-473` only sends `SessionUp` / `SessionDown`). The
  pill renders `reconnecting in {ms/1000:.1}s` (`rust/fontaine-android/src/ui/overlays.rs:167-173`),
  so it always reads "reconnecting in 0.0s" while `docs/android.md:125` promises a countdown.

## Design

All three fixes are in `rust/fontaine-android`; no wire, host or remote-crate change.

### 1. The picker pause leaves the controller and the link up

`App::pause` becomes the single place that decides whether a pause drops the link, and reports it:

```rust
/// The app went to the background: its sessions dial a controller that is no longer there.
/// Returns false when the pause changed nothing, because the image picker is open over the
/// session: the controller and its sessions stay up for the session the picker returns to.
/// Their mirrors stay, so the gap a resumed connection replays lands on the transcript.
pub fn pause(&mut self) -> bool {
    if self.picker_open && self.screen == Screen::Session {
        return false;
    }
    // existing body: mark every session down + link_down, clear listening_since/awaiting,
    // drop selected, reset the screen
    true
}
```

The rest of the body is unchanged: only the existing early `return` at `app.rs:446-448` is
replaced by this function-level check; `self.selected = None` below it stays in the body that runs
when the pause is real.

The activity stops the controller only when `App::pause` says the link went down. `App::pause`
runs on every `Pause` event even when no controller exists (a resume whose `Controller::start`
failed leaves `controller == None` while the user can still open a down session), and the
picker-closes-after-the-pause case is settled once per loop iteration while a kept controller
exists:

```rust
/// How long leaving the app from the image picker may keep the controller and its sessions up:
/// long enough to browse the picker and return, short enough that the link still stops when the
/// app is abandoned from the picker.
const PICKER_PAUSE_HOLD: Duration = Duration::from_secs(60);

/// The activity is paused: drops the controller, which says goodbye to every session, and
/// marks the sessions down so they redial when the app is back. A pause the image picker
/// holds back leaves the controller and its sessions up, bounded by `PICKER_PAUSE_HOLD`.
fn pause_link(&mut self) {
    if self.app.pause() {
        self.controller = None;
        self.pause_held_since = None;
    } else {
        self.pause_held_since = Some(Instant::now());
    }
}

/// The pause that kept the controller went on to outlive the image picker: stop it now that
/// the picker has closed, or once the hold ran out while it is still open, keeping the
/// selection so the images it picks still land in the session.
fn settle_pause(&mut self) {
    if self.resumed || self.controller.is_none() {
        return;
    }
    if self.app.pause() {
        self.controller = None;
        self.pause_held_since = None;
        return;
    }
    if self
        .pause_held_since
        .is_some_and(|since| since.elapsed() >= PICKER_PAUSE_HOLD)
    {
        self.app.link_down();
        self.controller = None;
        self.pause_held_since = None;
    }
}
```

- `MainEvent::Pause` (`android/mod.rs:1281-1284`) keeps `resumed = false` and `drop_camera()` and
  calls `pause_link` in place of `stop_controller`. With the picker open over a session
  `App::pause` changes nothing and returns false, so the controller stays; otherwise the
  controller drops. `controller.is_none()` does not skip `App::pause`, so a pause with no
  controller still marks sessions down and resets the screen and selection.
- `settle_pause` is called in the event loop right after `app.poll_events` and before
  `activity.frame()`. Its `controller.is_none()` guard keeps it to the deferred case: it never
  runs `App::pause` a second time after the link went down. If the picker still holds the pause
  after `PICKER_PAUSE_HOLD` (60 s), it calls `App::link_down()` and drops the controller, so a
  link abandoned from the picker still stops while the selection stays for the picked images.
- `MainEvent::Resume` keeps its body and clears `pause_held_since = None`. With the controller
  kept, `start_controller` returns at its `self.controller.is_some()` guard, so no endpoint is
  rebuilt and no address republished; the picker's result (`image_bridge::Event::Failed("")` →
  `drain_images` → `App::picker_closed`, `android/mod.rs:1105-1111`) clears `picker_open`, and the
  next background pause stops the link as before.
- The edge where the picker closes after the user has already left the app is covered by the
  per-iteration `settle_pause`: once `picker_open` is false the still-paused activity stops the
  controller on the next frame, and if the picker never returns, the hold does. `Activity`
  carries `pause_held_since: Option<Instant>` to time that hold.

### 2. A refused submit keeps the draft and says why

Add one constant beside the other refusal texts in `mirror.rs`:

```rust
/// What a device says to a send tapped while the link is down.
pub const LINK_DOWN: &str = "reconnecting, try again in a moment";
```

`Mirror::send_prompt` refuses a typed line or images while reconnecting with a notice instead of
a bare `None`:

```rust
let text = text.trim();
if images.is_empty() && text.is_empty() {
    return None;
}
if self.reconnecting {
    self.set_notice(LINK_DOWN.to_string());
    return None;
}
```

`Input::tap(Tap::SubmitField)` stops clearing the draft on any session-screen refusal. A submit
that had something to send and got `None` back returns before touching the field, the keyboard or
the chrome; an empty (or whitespace-only) draft keeps the old close-the-composer path:

```rust
Screen::Session => {
    let action = self.app.send_prompt(&text, self.images);
    // A refusal keeps the draft, text and images alike; its notice says why.
    if action.is_none() && (!text.trim().is_empty() || !self.images.is_empty()) {
        return effects;
    }
    action
}
```

This replaces the `!self.images.is_empty()` early return below the `match`. The image refusals
behave as before; the text-only refusals (reconnecting, over the size limit, a slash/`!` line
in a subagent view, a `!` line to an old host) now keep their text and the composer, and the scan
screen's submit is untouched.

### 3. The pill says "reconnecting"

`Mirror.reconnecting` becomes a `bool` (no caller it serves has a countdown): `link_down` sets
`true`, `link_up` and `ClientEvent::Connected` set `false`, and `ClientEvent::Reconnecting { .. }`
ignores `after_ms` and sets `true` plus `images_unanswered()`. `View.reconnecting_in_ms` becomes
`View.reconnecting: bool`, and the pill's first branch renders the plain amber label
`"reconnecting"`.

## Implementation Steps

1. `rust/fontaine-android/src/app.rs`
   - `App::pause` returns `bool` as in Design 1.
   - Tests: update `a_pause_with_the_picker_open_keeps_the_session_on_screen` into a test that
     also asserts `pause()`'s result and the link state; update `a_down_session_refuses_input_until_it_is_back`
     to the boolean view field and the notice.
2. `rust/fontaine-android/src/android/mod.rs`
   - `MainEvent::Pause`: call `pause_link()` in place of `stop_controller()`.
   - Replace `stop_controller` with `pause_link` (`App::pause`, and drop the controller when it
     returns true) and `settle_pause` (the same, gated on a kept controller and a paused
     activity); call `settle_pause` between `poll_events` and `activity.frame()` in the loop
     (`android/mod.rs:1271-1305`).
3. `rust/fontaine-android/src/mirror.rs`
   - Add `LINK_DOWN`; set it in `send_prompt`'s reconnecting refusal.
   - `reconnecting: bool`; update `link_down`, `link_up`, `on_client_event`, `set_mode`,
     `can_answer`, `view`.
   - `View` field `reconnecting: bool` (in `app.rs`, beside the other `View` fields).
4. `rust/fontaine-android/src/input.rs`
   - `Tap::SubmitField` session arm as in Design 2.
5. `rust/fontaine-android/src/ui/overlays.rs`
   - Pill renders `"reconnecting"` on `view.reconnecting`.
6. Tests below in `app.rs`, `mirror/tests.rs`, `input/tests.rs`; update the existing
   `reconnecting_in_ms` assertions.
7. `docs/android.md` — the pill sentence, the "reachable only while open" paragraph (the picker
   pause keeps the link) and the composer/attaching-images text (a submit while the link is down
   keeps the draft with a notice).
8. `CHANGELOG.md` — `[Unreleased]` → `### Fixed` entry for #1093 (done by the `pr` step).

## Files to Modify

- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `rust/fontaine-android/src/mirror.rs`
- `rust/fontaine-android/src/input.rs`
- `rust/fontaine-android/src/ui/overlays.rs`
- `rust/fontaine-android/src/input/tests.rs`
- `rust/fontaine-android/src/mirror/tests.rs`
- `docs/android.md`
- `CHANGELOG.md`

## Trade-offs

- **Keep the controller across the picker pause** vs. **shortening the host dialer's backoff on
  resume**: the picker pause no longer cuts the link, so there is nothing to recover from; the
  host dialer keeps its 1–8 s backoff for a genuine backgrounding, which is the documented
  behaviour ("Close the app and its sessions wait again"), and the camera-permission dialog pauses
  the scan screen where no session is on screen.
- **A bool `reconnecting`** vs. **a countdown the app cannot know**: the controller side never
  receives `ClientEvent::Reconnecting`, so any number shown would be invented. A plain label is
  truthful; the existing attach-client event keeps its field in the shared `ClientEvent` enum.
- **Keep the draft on every refused session submit** vs. **only the reconnecting refusal**: every
  refusal already sets a notice saying what to fix; clearing the field on a notice the person can
  act on ("that message is over the 8 KiB limit") throws away their text for no reason.

## Decisions

- AFK: 2026-12-29: Run `App::pause()` from the `Pause` event via `pause_link()` and keep the per-frame `settle_pause()` only for a kept controller after the picker closes, so every pause still marks sessions down and resets the screen even when `Controller::start` failed and no controller exists.
- 2026-12-29: Bound the picker-held pause to 60 s (`PICKER_PAUSE_HOLD`) with `Activity.pause_held_since`, after which `settle_pause` calls `App::link_down()` and drops the controller, because abandoning the app from the picker must still stop the link even if the picker never closes.

## Documentation

- `docs/android.md`: the status pill's reconnect text becomes "reconnecting"; the reachability
  paragraph notes the image picker's pause keeps the link; the composer and **Attaching images**
  sections note that a submit while the link is down keeps its draft (text and images) with a
  notice.

## Testing Strategy

Host-side unit tests in `cargo test -p fontaine-android` (state machine, mirror and reducer are
host-testable by design):

- **A picker pause does not stop the controller** (`app.rs`): `paired()`, a status so the row is
  live, `picker_opened()`; `pause()` returns false, the session stays selected on screen, the
  view is not reconnecting, the row is not reconnecting, and no images outcome is produced; after
  `picker_closed()`, `pause()` returns true, the screen goes home, and the row is reconnecting.
- **An image message in the post-pause redial window keeps its draft and says so**
  (`input/tests.rs`): images host, an attached image and text "look", `app.pause()`, reopen the
  session, `Tap::SubmitField`; no effects, field still "look", one image still attached and
  unlocked, the notice is `LINK_DOWN`, the chrome stays composing. Then `SessionUp` and a second
  `Tap::SubmitField` sends the image message and clears the field.
- **A text-only message in that window keeps its text** (`input/tests.rs`): same flow with no
  images; field keeps "hello", no effects, notice `LINK_DOWN`.
- **Other refusals keep the draft too** (`input/tests.rs`): an over-limit message keeps its text
  with the limit notice.
- **An empty or whitespace-only draft still closes the composer** (`input/tests.rs`): a session on
  the composer with a whitespace-only field and no images, `Tap::SubmitField`; one
  `Effect::HideKeyboard` and nothing else, the field is cleared, the chrome reads Reading and no
  notice is set.
- **The mirror refuses with the notice** (`mirror/tests.rs`): `Reconnecting` then `send_prompt`
  returns none and sets `LINK_DOWN`; `Connected` then sends again.
- **Existing boolean updates**: `a_disconnect_mid_approval_sends_no_answer_and_the_snapshot_reopens_it`,
  `reconnecting_clears_when_the_link_is_back` and `a_down_session_refuses_input_until_it_is_back`
  move from `reconnecting_in_ms` assertions to `view.reconnecting`.

## Manual Verification

1. `cargo ndk -t arm64-v8a --platform 26 clippy -p fontaine-android --all-targets -- -D warnings`
   (or `fontaine-android/build-apk.sh <out.apk> --debug-sign` with the local SDK): compiles the
   android-only layer that host tests cannot compile. Expected: clean clippy run.
2. On a phone paired to a desktop session, open the session, type a message, tap `+`, pick an
   image, return: the pill never shows reconnecting and the host log shows no detach; tap Send
   once and the message with its image goes out. Not automated because the picker pause, resume
   and the real activity lifecycle only exist on a device; the state-machine half of the same
   sequence is covered by the tests above.
