# Android Session Back Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/838

## Overview

Reopened #838: on a device, the back swipe in a session does not return to the home (welcome)
screen. #840 added an in-app leftward swipe on the transcript, but the gesture people make is the
system's: on a gesture-navigation phone, a swipe in from either screen edge is the system Back,
which Android delivers to the app as `KEYCODE_BACK` (button-navigation phones send the same key
from the Back button). The app hands that key back to the system on the session screen, so the
system sends the whole app to the background instead. This plan makes the system Back leave the
session for home, as the drawer's Leave tile does, and moves the Back routing into a pure function
so it gets unit tests.

## Current State

- `Activity::input` (`rust/fontaine-android/src/android/mod.rs` ~940-1060) handles
  `Keycode::Back` in two cases only:
  - `chrome_open` (`Chrome::handles_back`, `chrome.rs`): the drawer or the composer is open, so
    Back closes it (`Chrome::back`, and the keyboard is hidden when the composer was open).
  - `screen_back`: the screen is `Scan`, `Confirm`, `Pairing` or `Error`, so Back calls
    `handle_tap(Tap::Back)`, which goes home.
  - Any other case returns `InputStatus::Unhandled`, so the system's default runs. On a root
    launcher activity that default moves the task to the background (Android 12+) or finishes it.
    This is right for `Home`. On `Session` it is the bug: the app leaves the screen, `Pause` runs
    `stop_controller` and `App::pause`, and the session is never shown going home.
- `Tap::Back` (`handle_tap`) runs `chrome.left_session()`, `App::back_home()`, `refresh_bindings()`
  and `perform(action)`. From `Session` that clears `selected` and sets `Screen::Home`; the session
  stays live in its card and nothing is sent to the host (`app.rs` tests around `back_home`).
- The decision is inline in the event closure, so no test covers it.
- The manifest targets SDK 34 and does not set `android:enableOnBackInvokedCallback`, so the
  legacy `KEYCODE_BACK` path stays in force (the predictive-back opt-in would stop it).
- `docs/android.md` says: "Back closes the drawer or the composer first. With neither open it does
  what it did before."

## Design

### Portable: `rust/fontaine-android/src/back.rs` (new)

```rust
/// What the system Back (key, button or edge swipe) does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackAction {
    /// Close the drawer or the composer.
    CloseChrome,
    /// Go to the home screen, as the Leave tile and the scan view's Back button do.
    Home,
    /// Left to the system: the app goes to the background.
    System,
}

pub fn route(screen: &Screen, chrome: Chrome) -> BackAction
```

The order is the current one, with `Session` added to the screens that go home:

1. `chrome.handles_back()` → `CloseChrome`. This is tested first, whatever the screen, as today.
2. `Scan | Confirm | Pairing | Session | Error` → `Home`.
3. `Home` → `System`.

The match on `Screen` has no wildcard arm, so a new screen variant must be routed explicitly.

### Android layer: `android/mod.rs`

`input` computes `let back = back::route(self.app.screen(), self.ui_state.chrome);` once before
the event loop, which replaces `chrome_open` and `screen_back`. On a `Keycode::Back` down:
`CloseChrome` sets the existing `back` flag, `Home` sets `leave`, and both return `Handled`;
`System` falls through to the existing `Unhandled` path. After the loop nothing changes: the chrome
close and `handle_tap(Tap::Back)` already run there.

The system Back on a session therefore takes the same `Tap::Back` path as the Leave tile and the
in-app swipe. Nothing new reaches `App` or the host, and the session is not ended or detached.

## Implementation Steps

1. Add `back.rs` with `BackAction`, `route` and unit tests, and declare `pub mod back;` in `lib.rs`.
2. `android/mod.rs`: replace `chrome_open` and `screen_back` with `back::route`, and update the
   comments there.
3. `docs/android.md`: update the Back bullet in "In a session" and the home-screen sentence on
   leaving a session (see Documentation).
4. `CHANGELOG.md` entry (written by the `pr` step).

## Files to Modify

- `rust/fontaine-android/src/back.rs` (new)
- `rust/fontaine-android/src/lib.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `docs/android.md`
- `CHANGELOG.md`

## Trade-offs

- **Handle the Back key vs. opt in to `OnBackInvokedCallback`.** The predictive-back API needs Java
  glue in `FontaineActivity` plus a JNI callback, and it would replace the key path that `Scan`,
  `Confirm`, `Pairing` and `Error` already use. Handling the key covers the button, the edge swipe
  and hardware keys with one change and no new bridge.
- **Keep #840's in-app swipe.** It still serves a swipe that starts away from the edge, and it
  goes through the same `Tap::Back` path, so it does not conflict with this change.
- **A pure routing function vs. editing the inline conditions.** The bug lived in an untested
  inline condition. Moving the decision out makes it a unit-tested regression pin.

## Documentation

`docs/android.md`:

- In "In a session", the Back bullet becomes: "Back closes the drawer or the composer first. With
  neither open it leaves the session, as **Leave** does; on a phone with gesture navigation, the
  back swipe from the screen edge does the same."
- The home-screen sentence on leaving becomes: "Leave a session with the drawer's Leave tile, the
  system Back, or by swiping left on its transcript: ..."

## Testing Strategy

Unit tests in `back.rs` (host, every OS):

- Regression pin for the reopened #838: `route(&Screen::Session, Chrome::Reading) == Home`.
- `Session` with `Composing` or `Drawer` gives `CloseChrome`.
- `Scan`, `Confirm`, `Pairing` and `Error` give `Home` with `Reading`.
- `Home` with `Reading` gives `System`.

That `Tap::Back` from a session keeps it live is already pinned by the `app.rs` `back_home` tests.
The key-to-route glue in `android/mod.rs` is Android-only, and the next on-device Back would show a
break, so it is covered by Manual Verification.

## Manual Verification

On a device paired to a host. These are not automated because `KEYCODE_BACK` delivery from the
system's gesture and button navigation only happens on a device.

1. Gesture navigation: open a session and swipe in from the left screen edge. Home shows and the
   session's row is still **live**. Open it again and swipe in from the right edge: home shows.
2. Open the composer and press or swipe Back: the composer closes and the session stays. Back again:
   home shows.
3. Open the drawer and press Back: the drawer closes. Back again: home shows.
4. On home, Back: the app goes to the background, as before.
5. Button navigation (if available): repeat step 1 with the Back button.
