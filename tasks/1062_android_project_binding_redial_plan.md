# Android Project Binding Redial Keeps the Selected Session Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1062

## Overview

In the Android app, a project binding with several live host sessions loses the selected session
whenever the activity pauses (a real pause, or the image picker) and the siblings redial in an
order that puts another session first: the first sibling's `SessionUp` ends the selected session's
row and clears the selection while leaving the app on the session screen, so the screen renders the
empty idle mirror and a message with images is refused with "the host's fontaine cannot receive
images" — a host that does take images. No binding can be dialed under a second session key, so
this plan deletes the sibling-supersede rule from `App::session_up` outright and makes the images
refusal say "not connected yet" instead of blaming the host.

## Current State

- `App::pause` (`rust/fontaine-android/src/app.rs:433-457`) marks every session `down`, stamps
  `down_since` and calls `mirror.link_down()`, then returns early when
  `picker_open && screen == Screen::Session`, so the activity pause for the image picker keeps both
  the session screen and `selected`.
- `App::session_up` (`app.rs:553-604`) computes

  ```rust
  let stale: Vec<SessionKey> = self.sessions.iter()
      .filter(|s| s.binding == binding && s.down && s.key != key)
  ```

  ends those sessions through `end_sessions`, records them in `superseded` (the activity forgets
  their resume points, `rust/fontaine-android/src/android/mod.rs:875`), and clears `self.selected`
  when the selected key was one of them — without touching `self.screen`.
- No binding can be dialed under a second session key. A `SessionKey` is the dialing host
  session's ephemeral endpoint node id (`rust/fontaine-remote/src/controller.rs:117-119`, taken
  from `connection.remote_id()` at `:356`), the host session's endpoint key is fresh per process
  and stable for its life (`rust/fontaine-remote/src/server.rs:110`), and the controller accepts a
  stored binding only when its proof verifies against that node id (`controller.rs:420-421`,
  `binding.rs:155-171`). A `BindingScope::Session` binding is minted with a fresh random
  `BindingId` and signing key per pairing, lives in that session's memory
  (`rust/fontaine-tui/src/remote/surface.rs:781-799`, revoked by `session_ids`), and is deleted
  from the app when the host says goodbye (`controller.rs:516-523`). A `BindingScope::Session`
  binding therefore never makes `stale` non-empty; the supersede rule fires only for a
  `BindingScope::Project` binding, the one dialed by more than one live session: it is stored on
  the host and shared by **every** live session of the project, so after any pause all of its
  sessions are `down` at once, and whichever host session redials first supersedes all its
  siblings, including the one on screen. `superseded`, `App::take_superseded` and the activity's
  `resume.forget` loop exist solely for that rule.
- With `selected` cleared and `screen` still `Screen::Session`, `App::mirror()` / `mirror_mut()`
  (`app.rs:660-675`) fall back to `App::idle`, a `Mirror` with `status: None` and no transcript.
- `Mirror::images_allowed()` (`rust/fontaine-android/src/mirror.rs:108-110`) is therefore false,
  and `Mirror::send_prompt` (`mirror.rs:142-166`) takes the "not allowed and empty text" branch,
  which reports `IMAGES_OLD_HOST` (`mirror.rs:26`) — "the host's fontaine cannot receive images" —
  for a host whose status said `images: true`.
- `Tap::SubmitField` (`rust/fontaine-android/src/input.rs:186-206`) keeps the text and the images
  when `send_prompt` returns `None`, so the composer stays in that state until the person leaves
  the session.
- Nothing else needs a new mechanism for a project session that really ended while the app was
  away: `App::groups` (`app.rs:755-831`) already hides a down row once it has been down for
  `IDLE_CUTOFF` since the later of `down_since` and `listening_since`, and shows it again in place
  if it redials.

## Design

No wire, host or controller change: both fixes are in `rust/fontaine-android`.

### 1. The sibling-supersede rule is deleted

`App::session_up` drops the whole supersede block:

```rust
// delete this block
// A host session that ended while the app was away never said goodbye: its row stays
// down, and the binding's next session comes up under a new key.
let before = self.sessions.len();
let stale: Vec<SessionKey> = self
    .sessions
    .iter()
    .filter(|s| s.binding == binding && s.down && s.key != key)
    .map(|s| s.key)
    .collect();
self.end_sessions(|s| stale.contains(&s.key));
if self.sessions.len() != before && self.selected.is_some_and(|k| stale.contains(&k)) {
    self.selected = None;
}
self.superseded.extend(stale);
```

The rule fires only for a `BindingScope::Project` binding shared by several live sessions: after a
pause it drops the sibling rows and clears `selected` while leaving `Screen::Session` in place.
A project session that ended while the app was away keeps its row until the idle cutoff hides it,
as `docs/android.md` already describes, and a project session that is merely reconnecting keeps
its row and its mirror, including its transcript. A picker-style pause already keeps
`Screen::Session` and `selected`, so the session the person left keeps its mirror when its
siblings redial.

The code that exists only for the rule goes with the block: the `superseded` field on `App` and
its initializer in `App::new`, `App::take_superseded`, the `take_superseded`/`resume.forget` loop
in `rust/fontaine-android/src/android/mod.rs` (`resume` itself stays, the controller is handed it),
and the `a_new_session_of_a_binding_drops_its_down_rows` test, which asserts the removed rule.

### 2. The images refusal names the state

Add one constant and one helper:

```rust
/// What a device says when the session has not reported its status yet: the host may well
/// take images, so this must not read as a host that cannot.
pub const IMAGES_NOT_READY: &str = "wait for the session to connect before sending images";

/// Why the host cannot be sent images now; `None` when it can.
fn images_refusal(&self) -> Option<&'static str> {
    if self.viewing.is_some() {
        Some(IMAGES_MAIN_ONLY)
    } else if self.status.is_none() {
        Some(IMAGES_NOT_READY)
    } else if !self.status.as_ref().is_some_and(|s| s.images) {
        Some(IMAGES_OLD_HOST)
    } else {
        None
    }
}
```

`send_prompt` uses it in place of its two-branch `if self.viewing.is_some()` choice.
`send_images` has one caller, guarded by `images_allowed()` — exactly `viewing.is_none() &&
status.images` — so its `IMAGES_OLD_HOST` and `IMAGES_MAIN_ONLY` arms are unreachable and are
deleted; the in-flight notice, the command-line refusal and the size limit stay.
`images_allowed()` keeps its meaning — a status with `images` and the main conversation — so the
attach button's visibility does not change.

## Implementation Steps

1. `rust/fontaine-android/src/app.rs`
   - `session_up`: delete the supersede block quoted in Design item 1.
   - Delete the `superseded` field with its doc comment, its `App::new` initializer, and
     `App::take_superseded`.
   - Delete the `a_new_session_of_a_binding_drops_its_down_rows` test.
2. `rust/fontaine-android/src/android/mod.rs`
   - `drain_controller`: delete the `for key in self.app.take_superseded() { self.resume.forget(&key); }`
     loop.
3. `rust/fontaine-android/src/mirror.rs`
   - Add `IMAGES_NOT_READY`; add `Mirror::images_refusal()` and use it in `send_prompt`'s
     `!images.is_empty()` branch.
   - `send_images`: delete the `IMAGES_OLD_HOST` and `IMAGES_MAIN_ONLY` arms, keeping the in-flight
     notice, the command-line refusal and the size limit.
4. Tests (below) in `app.rs`, `mirror/tests.rs`, and `input/tests.rs`; in `mirror/tests.rs`,
   `refusals_keep_the_images_unlocked`'s "No capability" block moves to `IMAGES_NOT_READY` and a
   block with a status without `images` keeps `IMAGES_OLD_HOST`.
5. `docs/android.md`: the **Attaching images** section notes that a session with no status yet is
   told to wait for it to connect rather than that the host cannot take images; the **Sessions and
   bindings** section keeps its 26-second row statement (now the only cleanup for a project
   binding's ended session).
6. `CHANGELOG.md`: an `[Unreleased]` → `### Fixed` entry for #1062 (done by the `pr` step).

## Files to Modify

- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `rust/fontaine-android/src/mirror.rs`
- `rust/fontaine-android/src/mirror/tests.rs`
- `rust/fontaine-android/src/input/tests.rs`
- `docs/android.md`
- `CHANGELOG.md`

## Trade-offs

- **A "not connected" refusal on an empty message (chosen)** vs. **sending the text alone**: the
  text is empty by definition in that branch, so there is nothing to send; the person needs to know
  the images are still attached and why they did not go.
- **A separate `IMAGES_NOT_READY`** vs. **one message for both cases**: an old host and a session
  that has not reported yet are different situations, and only one of them is the person's to act
  on.

## Documentation

- `docs/android.md` — the images section gains the "not connected yet" refusal; nothing else in it
  becomes untrue.

## Testing Strategy

All host-side unit tests in `cargo test -p fontaine-android` (the app's state machine, mirrors and
taps are host-testable by design):

- **Regression for #1062** (`app.rs`): a project binding with two sessions that each reported
  `images: true`; open one, `picker_opened()`, `pause()`, `resume(t)`; the sibling's `SessionUp`
  arrives before the selected one's, in **both** orders. After both redials the selected key is
  unchanged, the screen is still `Screen::Session`, both rows are in the group and neither is
  reconnecting, and `app.send_prompt("look", &mut one_image())` returns an
  image message (`Action::SendAll`) rather than a notice.
- **The refusal text distinguishes states** (`mirror/tests.rs`): images with empty text and no
  status yet give `IMAGES_NOT_READY`; a status without `images` gives `IMAGES_OLD_HOST`;
  `images_allowed()` stays false in both, and the images stay attached and unlocked.
- **Through the reducer** (`input/tests.rs`): a project binding, two sessions, an attached image, a
  picker-style pause, a sibling redial, then `Tap::SubmitField` with text performs the image
  message instead of keeping the images.
- Manual: none required beyond the above — the failing sequence is entirely inside `App` and
  `Input`, and the device adds only the activity's pause/resume calls that the tests make directly.

## Open Questions

- Deleting the supersede rule leaves a project binding's session that ended while the app was away
  in `App::sessions` for the activity's lifetime: `App::groups` only hides its row, so the session
  keeps its whole `Mirror` transcript, its `friendly_names` slot (an invisible row sharing a
  visible row's base name flips `shared` and labels the visible one `#2` with no `#1` on screen)
  and its `ResumePoints` entry, since the removed `resume.forget` loop was the only `forget`
  besides `run_session`'s own cleanup. Whether to reap a down row once it has been down past
  `IDLE_CUTOFF`, beside where `groups` hides it, or to accept the retained hidden row as a cost is
  for the user to decide.
