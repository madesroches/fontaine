# Android Session Back Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/838

## Overview

Reopened #838: on a device, the back swipe in a session does not return to the home (welcome)
screen. #840 added an in-app leftward swipe on the transcript, but the gesture people make is the
system's: on a gesture-navigation phone, a swipe in from either screen edge is the system Back,
which Android delivers to the app as `KEYCODE_BACK` (button-navigation phones send the same key
from the Back button). On the session screen and on home, Back did nothing at all: the app handed
the key-down to the system but kept every key-up, and the system acts on Back only at a key-up
whose key-down it also got. This plan makes the system Back leave a session for home, as the
drawer's Leave tile does, makes Back on home send the app to the background, and moves the Back
routing into pure, unit-tested code.

## Current State

- `Activity::input` (`rust/fontaine-android/src/android/mod.rs` ~940-1060) handles
  `Keycode::Back` in two cases only:
  - `chrome_open` (`Chrome::handles_back`, `chrome.rs`): the drawer or the composer is open, so
    Back closes it (`Chrome::back`, and the keyboard is hidden when the composer was open).
  - `screen_back`: the screen is `Scan`, `Confirm`, `Pairing` or `Error`, so Back calls
    `handle_tap(Tap::Back)`, which goes home.
  - Any other case returns `InputStatus::Unhandled` for the key-down only. Every key-up, Back's
    included, returns `Handled` before the key code is read. The system's Back fires at the
    key-up and only when it was handed the key-down too, so on `Session` and `Home` the gesture
    shows its feedback and nothing happens.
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

`input` computes `let back_route = back::route(self.app.screen(), self.ui_state.chrome);` once
before the event loop, which replaces `chrome_open` and `screen_back`. A `Keycode::Back` event is
handled before the key-down-only filter, so its key-up is no longer swallowed. On the key-down,
`CloseChrome` sets the existing `back` flag and `Home` sets `leave`. After the loop nothing changes:
the chrome close and `handle_tap(Tap::Back)` already run there.

Both halves of one Back get the same answer through `back::BackKey`, kept on the activity:
`down(action)` records whether the app took the key-down (`CloseChrome` or `Home`), `repeat()`
answers a held key's repeats the same way without acting again, and `up()` returns that record.
The key-up is decided by its key-down, not by the screen at the key-up: a Back that left a session
is on home by its key-up, and handing that key-up to the system would background the app. A Back
the app does not take (`System`, on home) goes to the system whole, which backgrounds the app.

The system Back on a session therefore takes the same `Tap::Back` path as the Leave tile and the
in-app swipe. Nothing new reaches `App` or the host, and the session is not ended or detached.

## Implementation Steps

1. Add `back.rs` with `BackAction`, `route`, `BackKey` and unit tests, and declare
   `pub mod back;` in `lib.rs`.
2. `android/mod.rs`: replace `chrome_open` and `screen_back` with `back::route`, route both halves
   of the Back key through a `BackKey` field, and update the comments there.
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

- **Pair key-up with key-down vs. route the key-up by the screen at the key-up.** By the key-up
  of a Back that left a session the screen is home, so routing it afresh would background the app
  on the same gesture.
- **Handle the Back key vs. opt in to `OnBackInvokedCallback`.** The predictive-back API needs Java
  glue in `FontaineActivity` plus a JNI callback, and it would replace the key path that `Scan`,
  `Confirm`, `Pairing` and `Error` already use. Handling the key covers the button, the edge swipe
  and hardware keys with one change and no new bridge.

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
- Regression pin for Back on home doing nothing: a `System` key-down leaves its key-up to the
  system; a taken key-down takes its key-up and repeats; a key-up follows its own key-down, not
  an earlier one; a key-up with no key-down is left to the system.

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
4. On home, Back: the app goes to the background. Reopen it: home shows.
5. Button navigation (if available): repeat step 1 with the Back button.
