# Android Project Binding Redial Keeps the Selected Session Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1062

## Overview

In the Android app, a project binding with several live host sessions loses the selected session
whenever the activity pauses (a real pause, or the image picker) and the siblings redial in an
order that puts another session first: the first sibling's `SessionUp` ends the selected session's
row and clears the selection while leaving the app on the session screen, so the screen renders the
empty idle mirror and a message with images is refused with "the host's fontaine cannot receive
images" — a host that does take images. This plan limits the sibling-supersede rule to
session-scoped bindings, keeps the session screen and its selection consistent, and makes the
images refusal say "not connected yet" instead of blaming the host.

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
- That rule is only true of a session binding. A `BindingScope::Session` binding is minted for one
  host session, lives in that session's memory (`rust/fontaine-tui/src/remote/surface.rs:790-799`,
  revoked by `session_ids`), and is dialed by that session alone. A `BindingScope::Project` binding
  is stored on the host and dialed by **every** live session of the project, so after any pause all
  of its sessions are `down` at once: whichever host session redials first supersedes all its
  siblings, including the one on screen.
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
  away: `App::groups` (`app.rs:770-800`) already hides a down row once it has been down for
  `IDLE_CUTOFF` since the later of `down_since` and `listening_since`, and shows it again in place
  if it redials.

## Design

No wire, host or controller change: all three fixes are in `rust/fontaine-android`.

### 1. Sibling sessions are superseded on a session binding only

In `session_up`, compute `stale` only when the binding's scope is `BindingScope::Session`:

```rust
// A session binding belongs to one host session, so a different key under it is the
// restarted session replacing the old one. A project binding is shared by every live
// session of the project: its down siblings are redialing, not gone.
let stale: Vec<SessionKey> = if scope == BindingScope::Session {
    self.sessions
        .iter()
        .filter(|s| s.binding == binding && s.down && s.key != key)
        .map(|s| s.key)
        .collect()
} else {
    Vec::new()
};
```

Everything downstream (`end_sessions`, `superseded`, the activity's `resume.forget`) stays as it
is and becomes a no-op for project bindings. A project session that ended while the app was away
keeps its row until the idle cutoff hides it, as `docs/android.md` already describes, and a
project session that is merely reconnecting keeps its row and its mirror, including its
transcript.

### 2. The session screen never outlives its selection

When `session_up` clears `selected` because the selected key was superseded, it leaves the session
screen too:

```rust
if self.selected.is_some_and(|k| stale.contains(&k)) {
    self.selected = None;
    self.screen = Screen::Home;
}
```

That restores the invariant the rest of the app assumes — `Screen::Session` implies a selected
live session — so `App::mirror()` can no longer hand the idle mirror to a session screen
(`images_allowed()`, the transcript, `answer_approval`, `send_prompt` all then read the real
session). The supersede branch at this point can only be reached through a session binding, whose
old session is gone and whose new session is the replacement the person will see on home.

### 3. The images refusal names the state

Add one constant and one helper that both refusal sites share:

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

`send_prompt` uses it in place of its two-branch `if self.viewing.is_some()` choice, and
`send_images` replaces its own capability/viewing checks with it (the command-line check and the
size limit stay). `images_allowed()` keeps its meaning — a status with `images` and the main
conversation — so the attach button's visibility does not change.

## Implementation Steps

1. `rust/fontaine-android/src/app.rs`
   - `session_up`: limit `stale` to `BindingScope::Session` and set `self.screen = Screen::Home`
     alongside clearing `selected`, with the two *why* comments above.
2. `rust/fontaine-android/src/mirror.rs`
   - Add `IMAGES_NOT_READY`; add `Mirror::images_refusal()` and use it in `send_prompt` (the
     `!images.is_empty()` branch) and in `send_images`.
3. Tests (below) in `app.rs`, `mirror/tests.rs`, and `input/tests.rs`.
4. `docs/android.md`: the **Attaching images** section notes that a session with no status yet is
   told to wait for it to connect rather than that the host cannot take images; the **Sessions and
   bindings** section keeps its 26-second row statement (now the only cleanup for a project
   binding's ended session).
5. `CHANGELOG.md`: an `[Unreleased]` → `### Fixed` entry for #1062 (done by the `pr` step).

## Files to Modify

- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/mirror.rs`
- `rust/fontaine-android/src/mirror/tests.rs`
- `rust/fontaine-android/src/input/tests.rs`
- `docs/android.md`
- `CHANGELOG.md`

## Trade-offs

- **Limit the supersede rule to session bindings (chosen)** vs. **supersede only sessions that had
  been down since before this resume**: a project session that died between two resumes would
  still be dropped by a sibling dialing in first a second later, and the rule would need a stored
  "was already down" bit to get right. Scope is the fact the rule was really about, and it is
  already on the `Live`.
- **A superseded selection returns to home (chosen)** vs. **re-selecting the new key and staying on
  the screen**: staying would silently swap the person onto a different session's empty transcript
  (their old one ended). Home shows the binding's new session as a row, where it can be opened
  deliberately.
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
  reconnecting, nothing was superseded, and `app.send_prompt("look", &mut one_image())` returns an
  image message (`Action::SendAll`) rather than a notice.
- **A session binding still supersedes** (`app.rs`): retarget the existing
  `a_new_session_of_a_binding_drops_its_down_rows` to a `BindingScope::Session` binding, and add a
  test that when the superseded key was selected and on screen (picker-style pause), the app
  leaves `Screen::Session` for `Screen::Home` with no selection and the new session listed.
- **The refusal text distinguishes states** (`mirror/tests.rs`): images with empty text and no
  status yet give `IMAGES_NOT_READY`; a status without `images` gives `IMAGES_OLD_HOST`;
  `images_allowed()` stays false in both, and the images stay attached and unlocked.
- **Through the reducer** (`input/tests.rs`): a project binding, two sessions, an attached image, a
  picker-style pause, a sibling redial, then `Tap::SubmitField` with text performs the image
  message instead of keeping the images.
- Manual: none required beyond the above — the failing sequence is entirely inside `App` and
  `Input`, and the device adds only the activity's pause/resume calls that the tests make directly.
