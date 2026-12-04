# Android Stray Notice After a Mode Switch Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/839

## Overview

In the Android remote-control app, switching the permission mode leaves a text box at the top of
the session screen that never goes away. The box is the session's host-notice line: the host
broadcasts an AFK on/off notice whenever AFK turns on or off, the app stores it in the session's
mirror, and nothing but sending a prompt ever clears it. This plan makes the session's notices
transient, so a notice shows for a few seconds and then disappears, and a mode switch leaves no
leftover box.

## Current State

- Host side, `rust/fontaine-tui/src/ui/remote.rs:1011` `publish_remote`: when `app.afk` differs
  from `running.mirror.afk_told`, it calls `hub.notice(Level::Info, AFK_ON_NOTICE | AFK_OFF_NOTICE)`
  for every attached device (`remote.rs:106-107`). A device's mode pick goes through
  `apply_device_mode` (`remote.rs:915`), so picking AFK, or leaving it, from the drawer triggers
  it. A refused pick sends a `Level::Warning` notice to that device (`refuse`, `remote.rs:922`).
- App side, `rust/fontaine-android/src/app.rs:1010` `Mirror::on_client_event`:
  `ClientEvent::Notice` sets `self.notice = Some(text)` (warnings prefixed `host: `). The only
  places that clear `Mirror::notice` are `send_prompt` (`app.rs:847`). Other mirror notices
  (`PromptRejected`, an unreadable snapshot or event, the over-limit and main-only refusals of
  `send_prompt`) are just as sticky.
- `Mirror::view` (`app.rs:1238`) shows `app_notice.or(self.notice)`; `ui.rs:2222` `overlays`
  draws it with `notice_line` (`ui.rs:2322`): a fitted, 90%-opaque window hung under the status
  pill at the top of the screen, with `NoInputs`, so it cannot even be tapped away.
- The terminal attach client shows the same notice in its status bar and clears it on the next
  input (`fontaine-tui/src/app.rs:1459`), so it never lingers there.
- `App::tick(now)` (`app.rs:483`) runs every frame (`android/mod.rs:1097`) and records
  `last_tick`, so `view` stays pure; time-based state already lives on the `App`.
- `docs/android.md:121` says "A host notice appears as a short line under it."

## Design

Session notices become timed: each lasts `NOTICE_TTL` (6 s) from the first tick that sees it.

- `Mirror::notice: Option<String>` becomes `Option<SessionNotice>`:

  ```rust
  struct SessionNotice {
      text: String,
      /// The first tick after it was set; `None` until then, since the mirror has no clock.
      since: Option<Instant>,
  }
  ```

  Every place that sets a notice goes through one `Mirror::set_notice(text)` helper, which
  stores it with `since: None`, so a new notice (even the same text again) restarts its
  time. `send_prompt`'s clearing stays.
- `App::tick(now)` walks every live session's mirror and the idle mirror (one helper,
  `Mirror::age_notice(now)`): it stamps `since = Some(now)` where it is `None`, and clears the
  notice once `now - since >= NOTICE_TTL`. Stamping on the first tick instead of when the notice
  arrives keeps the mirror clock-free and means a notice that arrives while the app is in the
  background is not lost before it is ever drawn. That holds only if `tick` does not run while the app
  is backgrounded; the implementer checks that.
- `Mirror::view` exposes `notice.text`; `View::notice`'s type is unchanged, so `ui.rs` needs no
  change.
- `App::notice` (the app-level notice: bindings, controller start, clipboard, text size) is out
  of scope: it is not what the issue reports, and on home it is an inline line that the screen
  change already replaces.

No host or protocol change: the AFK notices remain the way the host tells a device about AFK,
and the terminal attach client's behaviour is unchanged.

## Implementation Steps

1. `rust/fontaine-android/src/app.rs`
   - Add `NOTICE_TTL: Duration = Duration::from_secs(6)` next to the other timing constants, with
     a one-line *why* comment.
   - Add `SessionNotice`, `Mirror::set_notice`, `Mirror::age_notice(now)`; switch every
     `self.notice = Some(..)` inside `impl Mirror` to `set_notice`.
   - Call `age_notice(now)` for every mirror in `App::tick`.
   - `Mirror::view`: `app_notice.or(self.notice.as_ref().map(|n| n.text.as_str()))`.
2. Tests (below).
3. `docs/android.md`: the status pill bullet says a host notice shows as a short line under the
   pill for a few seconds, then goes away.

## Files to Modify

- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/ui.rs` (tests only)
- `docs/android.md`

## Trade-offs

- **Timed notices (chosen)** vs. **clearing the notice when the mode changes**: clearing on a
  status mode change would hide the AFK notice on the very frame it arrives (the status update and the
  notice land together), so the notice would never be read. Every other sticky session notice would
  also stay a stray box.
- **Timed** vs. **tap to dismiss**: a tap target over the transcript's top competes with the pill
  and the transcript's own gestures, and still leaves the box up until the user acts. The issue
  asks that it not be there.
- **Timed** vs. **dropping the AFK notice on Android**: the pill already shows the mode, but the
  notice also says that approvals are answered on the host and that nothing will ask the device,
  which the pill does not say. Matching on its text would be fragile, too.
- **Stamp on first tick** vs. **a clock passed into `on_client_event`**: the mirror's event path
  is clock-free and its tests build events directly; one stamping point in `tick` keeps it so.

## Testing Strategy

Unit tests in `app.rs` (constructed events and explicit `Instant`s, no device needed):

- **Regression for #839**: a paired session in manual with the four modes; the host's status moves
  to `afk` and an `Info` notice with the AFK-on text arrives; after `tick(t)` the view shows it;
  after `tick(t + NOTICE_TTL)` `view().notice` is `None`. Repeat leaving AFK.
- A notice is not aged before its first tick: an event at any time, `tick(t)`, still shown at
  `t + NOTICE_TTL - 1s`, gone at `t + NOTICE_TTL`.
- A second notice restarts the time (set at `t`, replaced at `t + 5s`, still shown at
  `t + 5s + NOTICE_TTL - 1s`).
- A `Warning` notice and a `PromptRejected` expire the same way; the existing
  `a_rejected_prompt_and_host_notices_reach_the_view` keeps passing.
- `App::notice` (`set_notice` on the app) is not aged: still shown after `NOTICE_TTL`.

ImGui harness test in `ui.rs`: with a view carrying a notice, the `notice` window is drawn; with
the same app after `tick` past `NOTICE_TTL`, a fresh frame draws no `notice` window (check
Dear ImGui's window list, or record the window the way `record_item_rect` records items). This pins
that the box itself is gone, not just the model field.

## Manual Verification

On a device paired with a running session (`fontaine`, then `/remote`, scan with the app): open the
drawer, pick **AFK**, close the drawer. The AFK notice shows under the pill, then disappears within
about six seconds. Pick **manual**: the AFK-off notice does the same. This needs a real phone and
host; the unit and harness tests cover the logic.
