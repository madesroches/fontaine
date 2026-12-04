# Android Home Screen Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/834

## Overview

The Android app opens on a scan screen built for first-time pairing: a heading, a camera card that
fills most of the screen, the paste field, and only then the **Sessions** and **Bindings** lists.
Since project bindings (#832), scanning happens once per project and the everyday reason to open the
app is to pick up a session. This plan splits today's `Screen::Scan` into a **home** screen that
lists each binding with its sessions and their state, and a **scan** view (camera + paste) reached
from a "Connect a new project" button. The camera runs only on the scan view. With nothing paired,
home shows a pairing-first empty state that leads into the scan view. Authorization does not change.

## Current State

- `rust/fontaine-android/src/app.rs`
  - `Screen` (`:64`) is `Scan | Confirm | Pairing | Session | Error`; `App::new` (`:257`) starts on
    `Scan`, and `Scan` is also where `decline_pairing` (`:324`), `forget` (`:340`),
    `back_to_scan` (`:360`) and `pause` (`:371`) return to. `submit_link` (`:292`) accepts a link only
    on `Scan | Confirm | Error`.
  - `App` holds `bindings: Vec<ControllerBinding>` (from the store) and `sessions: Vec<Live>`
    (sessions that dialed in, each with its `binding`, `host_label`, `project`, `scope`, `down` and
    `Mirror`). A `Live` is down after `SessionDown` or `pause`; a `Mirror` with no `status` has had
    no snapshot yet.
  - `View` (`:210`) exposes two flat lists, `sessions: Vec<SessionRow>` (`:154`: key, friendly name,
    `this_session`, `down`) and `bindings: Vec<BindingRow>` (`:165`: id, `"{project} · {host_label}"`,
    `this_session`), built in `App::view` (`:616`). Names come from `session_names` (`:603`) via
    `fontaine_remote::friendly_names`, which gives `computer · folder` and adds the session name or
    task only when two would read the same.
- `rust/fontaine-android/src/ui.rs`
  - `draw` (`:407`) dispatches on the screen; `scan` (`:902`) draws heading, caption,
    `scan_card` (`:997`), the paste field, then the Sessions list (one `secondary_button` per row,
    labelled through `host_label` (`:963`) so a host-supplied `##` cannot cut the label) and the
    Bindings list (a caption plus a one-tap **Forget** button each).
  - `Tap` (`:23`) has `GrantCamera`, `OpenSession`, `ForgetBinding`, `Back`, …
  - The harness tests at the end of the file (`:2470`) draw real ImGui frames headless; four of them
    draw the scan screen (`:3129` – `:3234`).
- `rust/fontaine-android/src/android/mod.rs`
  - `scan` (`:864`) wants the camera whenever `*app.screen() == Screen::Scan`, so the camera runs on
    every launch.
  - `handle_tap` `Tap::Back` (`:855`) calls `back_to_scan`; `perform` falls back to `back_to_scan`
    when the controller cannot start (`:697`). `Tap::SubmitField`/`PasteField` (`:772`, `:782`)
    treat every non-session screen as the link field.
  - `input` (`:927`) handles the system Back key only while the drawer or composer is open; on any
    other screen Back goes to the system, which closes the app.
  - The loop renders every 16 ms while the surface exists (`:1192`) and drains controller events
    each frame, so a session that dials in already appears without a refresh.
  - On `Resume` (`:1214`) the activity starts the controller. A session's dial attempt may already
    be in flight and time out after `DIAL_ATTEMPT` (8 s), then back off up to `DIAL_MAX` (8 s)
    before a new attempt's connect and handshake (`fontaine-remote/src/dialer.rs:19-21`, `:146`,
    `:244`); `fontaine-remote/tests/loopback.rs:904` waits `DIAL_ATTEMPT + DIAL_MAX + 10 s` for it.
- Precedent: `tasks/completed/android_connect_screen_layout_plan.md` (insets, theme, scan card) and
  its mockups; `tasks/completed/832_remote_control_project_plan.md` (bindings, Forget semantics);
  `tasks/completed/android_session_friendly_names_plan.md` (names).
- Docs: `docs/android.md` "Pair", "Sessions and bindings" and "Editing the message field" describe
  the scan screen and its lists; `docs/remote.md` "The Android app" summarizes it.

## Design

### Screens

```
Screen::Home ──"Connect a new project"/"Scan a QR code"──▶ Screen::Scan
     ▲  ▲                                                     │ link read
     │  └──────────── Back (button or system key) ────────────┤
     │                                                         ▼
     │                                              Screen::Confirm ── Cancel ──▶ link origin (Back ──▶ Home)
     │                                                         │ Pair
     │                                                         ▼
     ├──── Cancel / Back ───────────────────────────── Screen::Pairing ── session dials ──▶ Session
     ├──── Back ────────────────────────────────────── Screen::Error
     └──── Leave / pause / forget ──────────────────── Screen::Session
         tap a session row ───────────────────────────────────────────────────────────────▲
```

- `Screen` gains `Home`, which `App::new` starts on. `Scan` keeps its name and now means only the
  camera-and-paste view.
- `App::open_scan()` moves `Home → Scan`. `App::back_home()` replaces `back_to_scan`: same body,
  ends on `Home`, still returns `Action::CancelPairing` when leaving `Pairing`. Every former "go to
  Scan" in `forget` and `pause` goes to `Home`; `pause` also moves `Pairing`, `Session` and `Error` to
  `Home`; `Scan` and `Confirm` stay put (so the camera permission dialog, which pauses the
  activity, returns to the scan view).
- `submit_link` also accepts `Home`, so a link from the system camera (intent) at launch still
  reaches the confirmation. `App` gains `link_origin: Screen` (`Home` or `Scan`), set by
  `submit_link` to `Scan` when the link was submitted on `Scan` and to `Home` when it was submitted
  on `Home` or `Error` (neither draws the field, so the link came from an intent); a link submitted
  on `Confirm` keeps the origin already set. `decline_pairing` and a bad link return to
  `link_origin` (a bad link with the notice), so Cancel or a bad link from an external link never
  opens the camera view the person did not ask for.
- `back_home` is also what the system Back key does on `Scan`, `Confirm`, `Pairing` and `Error`
  (see Activity). On `Home` and `Session` Back keeps today's behaviour (system / chrome first).

### Home model (portable, `app.rs`)

`View` drops `sessions` and `bindings` for one list:

```rust
pub struct HomeGroup {
    /// `None` for sessions whose binding the store does not hold yet (the pairing race).
    pub binding: Option<BindingId>,
    /// `computer · folder` from the binding, else from the first session's host and project.
    pub title: String,
    pub this_session: bool,
    pub sessions: Vec<SessionRow>,
    /// Why there is no row; `None` while `sessions` is non-empty.
    pub idle: Option<IdleState>,
}

pub struct SessionRow {
    pub key: SessionKey,
    /// The friendly name, unique across the app, as the drawer shows it.
    pub name: String,
    /// The part of `name` after the group title, or "Session" when nothing is left.
    pub label: String,
    pub state: SessionState,
}

pub enum SessionState { Connecting, Live, Reconnecting }
pub enum IdleState { Waiting, NoSession }
```

- **Grouping**: one group per stored binding, in store order; then one group per binding id that
  only live sessions name, in the order they came up. Sessions keep their arrival order inside a
  group. Order never depends on state, so a row does not move under a finger as sessions connect.
- **Title**: `"{host_label} · {project}"`, matching the `computer · folder` base of the friendly
  names (the binding label today reads `project · host_label`; it is turned around to match).
- **Row label**: `row_label(title, name)` strips a leading `"{title} · "`; a name equal to the title
  gives `"Session"`; a name with another base (the host's status names a different computer) is
  kept whole. `name` stays the friendly name so the drawer and the docs keep one naming rule.
- **Session state**: `Reconnecting` when `down`; otherwise `Connecting` until the mirror has a
  status, then `Live`.
- **Stale down rows**: a host session that ended while the app was away never sends Bye and never
  comes back. `Live` gains `down_since: Option<Instant>`, set to `last_tick` by `SessionDown` and
  `pause` and cleared by `SessionUp`. `view()` leaves out a down row once `IDLE_CUTOFF` has elapsed
  since the later of `down_since` and `listening_since` (a missing one counts as zero elapsed, as
  below), so a group whose only rows are stale falls to `NoSession`. The row is hidden, not removed:
  the `Live` and its mirror stay, so a session that dials in later reappears in its place, and
  `Bye` and `session_up`'s stale sweep still remove it as today.
- **Idle state** of a group with no session: `Waiting` while less than `IDLE_CUTOFF` has passed
  since the controller started listening, else `NoSession`. `IDLE_CUTOFF` is a new `app.rs` const,
  `DIAL_ATTEMPT + DIAL_MAX + 10 s` (26 s): an attempt in flight at resume may time out, back off and
  dial again, and the 10 s margin for that last connect and handshake matches the loopback test's.
  A running session should have dialed by then, though a slow network can still exceed it. `App` gains
  `listening_since: Option<Instant>`, set by a new `App::resume(now)` that the activity calls when
  the controller starts, cleared by `pause`; `view()` reads it against a `now` the activity passes
  through `App::tick` (already called every frame, `mod.rs:1076`), stored as `last_tick`, so `view`
  stays pure and tests drive time explicitly. A missing `last_tick`, or one earlier than
  `listening_since`, counts as zero elapsed (`last_tick.map_or(ZERO, |t| t.saturating_duration_since(since))`),
  so a group is `Waiting` until the first tick after `resume`.
- `View::is_empty_home()` is true when there are no groups: the renderer draws the empty state.
- Tests that read `view.sessions` / `view.bindings` move to a small `View::session_rows()` iterator
  over all groups (test helper, `#[cfg(test)]`); `this_session` assertions move to
  `HomeGroup::this_session` and `down` assertions to `state == SessionState::Reconnecting`.

### Manage mode

A **Manage** button in the home title bar toggles `UiState::managing`; in that
mode each group with a binding shows **Forget** in its header (replacing the scope tag), a caption
explains that Forget rejects the binding's sessions until the next pairing, and the button reads
**Done**. `managing` resets when the screen leaves `Home`. Forget keeps today's semantics
(`App::forget` → `Action::Forget`, the host notices); nothing about revocation changes.

### Rendering (`ui.rs`)

- `home(view, frame, state, taps)`:
  - Non-empty: title row ("Sessions" heading, Manage/Done small button at the right), then one
    bordered child per group (`igBeginChild` with `ImGuiChildFlags_Borders |
    ImGuiChildFlags_AutoResizeY`, the scan card's border colour): the title in BRIGHT (slightly larger, like `heading`), the scope tag
    (`project` / `this session only`) or Forget, then one full-width row per session drawn like
    `pill_body`: an `igInvisibleButton` with id `##{short}` (the text is drawn on the draw list, so a `##` in the
    name cannot cut it) which calls `record_item_rect(&short)` so the harness finds it,
    then on the draw list the state dot (`ImDrawList_AddCircleFilled`, like `scanning_label`), the
    left-aligned row label and the right-aligned state word. An idle group draws its dot and "Waiting for the session to
    connect…" or "No session running. Start fontaine in this folder." (session-scope: "…Run
    `/remote-control-session` again to pair."). The groups scroll in a child region; **Connect a new
    project** (`secondary_button`) is pinned below it.
  - Empty: the pairing-first layout of the mockup — heading "Connect to a Fontaine host", the three
    numbered steps naming `/remote-control-project` and `/remote-control-session`, and a primary
    **Scan a QR code** button.
  - Both emit the new `Tap::OpenScan`.
- `scan(...)`: today's function minus the two lists, with heading "Connect a new project" and a
  **Back** button at the top that emits `Tap::Back`.
- Dot colours: live green (the scanning dot's), connecting/reconnecting/waiting amber pulsing,
  no-session grey. The state word is always drawn, so colour is never the only signal.
- `Tap` gains `OpenScan`. Manage/Done flips `UiState::managing` directly in `home()`, like
  `todos_open`, and emits no `Tap`.

### Activity (`android/mod.rs`)

- `scan()`: `want_camera` is unchanged in form; since `Screen::Scan` is no longer the start screen
  the camera now starts only after `OpenScan`. Leaving `Scan` drops it as today.
- `Tap::OpenScan` → `app.open_scan()`. `Tap::Back` → `app.back_home()`. The controller-start
  fallback in `perform` (`:697`) uses `back_home` too.
- `start_controller` calls `app.resume(Instant::now())` on success.
- `Tap::SubmitField` / `PasteField`: the link branch applies on `Scan` only (the field is drawn
  nowhere else outside a session); `Home` ignores them.
- System Back (`input`): when no chrome is open and the screen is `Scan`, `Confirm`, `Pairing` or
  `Error`, consume the key and run the `Tap::Back` path. On `Home` it stays the system's.

## Mockups

- `tasks/completed/android_home_screen_mockups/option-a-grouped-by-project.html` — **chosen**: one bordered
  card per binding with its sessions as one-tap rows; populated, manage mode, empty state and the
  scan view.
- `tasks/completed/android_home_screen_mockups/option-b-flat-session-list.html` — sessions first as a flat
  two-line list, bound projects as a second compact list.

## Implementation Steps

1. **State machine** (`app.rs`)
   - Add `Screen::Home`; start there; add `open_scan`, rename `back_to_scan` → `back_home`, retarget
     `forget`/`pause`; let `submit_link` accept `Home`; add `link_origin` for `decline_pairing` and
     the bad-link branch.
   - Add `resume(now)`, `listening_since`, `last_tick` (set in `tick`), `IDLE_CUTOFF`, and
     `Live::down_since` for hiding stale down rows.
   - Replace `View::sessions`/`bindings` and `BindingRow` with `groups: Vec<HomeGroup>`; add
     `SessionState`, `IdleState`, `row_label`, the grouping in `App::view`, and the test-only
     `session_rows()`.
   - Update existing tests (`Screen::Scan` → `Screen::Home` where they mean "home", `back_to_scan` →
     `back_home`, list reads through `session_rows()`), and add the new tests below.
2. **Renderer** (`ui.rs`)
   - Add `Tap::OpenScan`, `UiState::managing` (flipped directly by `home()`); reset it off `Home`.
   - Add `home` (non-empty and empty) and the state dot helper; strip the lists from `scan`, add its
     Back button and new heading; dispatch `Screen::Home` in `draw`.
   - Move the four scan-screen harness tests to home and add the new ones below.
3. **Activity** (`android/mod.rs`): handle `OpenScan`, `back_home`, `resume`, the field taps on
   `Scan` only, and the system Back key on `Scan`, `Confirm`, `Pairing` and `Error`.
4. **Docs**: see Documentation.
5. Run from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test -p fontaine-android`, and
   `cargo ndk -t arm64-v8a --platform 26 clippy -p fontaine-android --all-targets -- -D warnings`
   (the `android.yml` step that compiles `android/`).

## Files to Modify

- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/ui.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `docs/android.md`
- `docs/remote.md` (one sentence in "The Android app")
- `CHANGELOG.md`

## Decisions

- 2026-12-04: user chose mockup option A (one card per binding) over option B (flat session list).
- 2026-12-04: nothing paired shows a pairing-first empty state with a button rather than starting on the scan view, so the start screen has one meaning.
- 2026-12-04: Forget sits behind Manage rather than inline, so a stray tap on the everyday screen cannot delete a binding.
- 2026-12-04: groups and rows keep store/arrival order rather than sorting live-first, so rows do not move under a finger.
- 2026-12-04: the row label is the friendly name minus the group title, not a new descriptor API in `fontaine-remote`, so there is one naming rule.
- 2026-12-04: the idle "waiting" state is time-based (the dial window since listening started), as the app cannot ask the host.
- AFK: 2026-12-04: the idle cutoff is `IDLE_CUTOFF = DIAL_ATTEMPT + DIAL_MAX + 10 s` (26 s), not `DIAL_MAX + DIAL_ATTEMPT` (16 s), because an attempt in flight at resume can time out, back off and dial again; the margin matches `fontaine-remote/tests/loopback.rs`, and the plan no longer claims the cutoff is exact.
- AFK: 2026-12-04: Cancel on the confirmation and a bad link return to the screen the link was submitted from (`link_origin`: `Scan` from the scan view, `Home` from home or an error screen), rather than always to `Scan`, so an external link never opens the camera the person did not ask for while scanning keeps its current behaviour.
- AFK: 2026-12-04: a down row is hidden from the view once `IDLE_CUTOFF` has passed since the later of its `down_since` and `listening_since`, so a host session that ended while the app was away stops reading "Reconnecting" and its card falls to `NoSession`; the `Live` is kept (not removed, no new state) so a late redial reappears in place.

## Documentation

- `docs/android.md`
  - "Pair": step 2 becomes "Open the app and tap **Connect a new project** (or **Scan a QR code** on
    first launch), then point the camera…"; the scan-screen paragraph says the camera runs only on
    that view, and Back returns home.
  - "Sessions and bindings": rewrite the two list paragraphs as the home screen: one card per
    binding with its sessions, the four states (live, connecting, reconnecting; waiting / no session
    running for a card with none), the row label rule, Manage → Forget, and that new sessions appear
    on their own.
  - "Editing the message field": "the scan screen's paste field" wording stays valid; check it reads
    right after the split.
  - "In a session": Leave returns to the home screen; reword the drawer line (~106) that says it
    holds "the session's name as the sessions list shows it" to say the drawer shows the session's
    full friendly name.
- `docs/remote.md` "The Android app": "the app lists each bound project with its sessions" in place
  of the scan-screen lists.
- `CHANGELOG.md`: one Unreleased line.

## Testing Strategy

All logic sits in the portable `app.rs` and the headless ImGui harness in `ui.rs`; both run under
`cargo test -p fontaine-android` on every OS.

`app.rs` unit tests:

- A new app starts on `Home`; `open_scan` → `Scan`; `back_home` from `Scan`, `Confirm`, `Error` and
  `Session` → `Home`, and from `Pairing` also returns `CancelPairing`.
- `pause` from `Error`, `Session` and `Pairing` lands on `Home`; from `Scan` and `Confirm` the screen
  is unchanged.
- A link submitted on `Home` reaches `Confirm`; a bad link on `Scan` stays on `Scan` with the notice;
  `decline_pairing` after a link from `Scan` returns to `Scan`. A link on `Home` → Cancel → `Home`;
  a bad link on `Home` → `Home` with the notice; a link on `Error` → Cancel → `Home`.
- Grouping: two project bindings and a session binding with sessions spread across them give groups
  in store order with each session under its binding; a session whose binding is unknown gets its own
  trailing group titled from its host and project; forgetting a binding removes its group and rows.
- Session state: up with no status → `Connecting`; after a status → `Live`; `SessionDown` or `pause`
  → `Reconnecting`; up again → `Live`.
- Idle state: a binding with no session is `Waiting` just after `resume(t)` and still at
  `tick(t + DIAL_MAX + DIAL_ATTEMPT)`, and `NoSession` once `tick(t + IDLE_CUTOFF)` ran; after
  `pause` (no listening) it is `NoSession`.
- Stale rows: a session up, then `pause`, `resume(t)`: its row is `Reconnecting` until
  `tick(t + IDLE_CUTOFF)`, after which the row is gone and the group is `NoSession`; the same session
  coming up again restores its row as `Live`. A `SessionDown` long after `resume` keeps its row
  `Reconnecting` until `IDLE_CUTOFF` past that tick.
- `row_label`: a name with the title and a descriptor gives the descriptor; a name equal to the title
  gives "Session"; a name with another base is kept whole; a `#n` suffix survives.
- A session that dials in while on `Home` adds its row and leaves the screen on `Home` (the existing
  `session_up_and_down_update_the_session_list`, retargeted).

`ui.rs` harness tests:

- Empty home draws "Scan a QR code" and tapping it yields `[Tap::OpenScan]`; no "Allow camera" is
  drawn on home.
- Populated home: each session row is found under its short-id item key (recorded by
  `record_item_rect`) and tapping it yields `OpenSession(key)`
  (the two existing session-list tests, moved); a name holding `##` is still drawn whole.
- Forget is not drawn until Manage is tapped; after it, tapping a binding's Forget yields
  `ForgetBinding(id)` (the existing bindings test, extended); Done hides it again.
- The scan view draws "Allow camera" with the camera off and a Back button yielding `Tap::Back` (the
  existing drawer-leave test now lands on home, then opens the scan view).
- An idle group draws its waiting / no-session line.

The activity glue (`android/mod.rs`) only maps taps and the Back key to these methods; it is
compiled by the NDK clippy job and checked by hand below.

## Manual Verification

On a phone with the dev APK (`rust/fontaine-android/build-apk.sh`), because the camera lifecycle and
the system Back key only exist on a device:

1. Fresh install, open the app → the empty home state shows, the camera permission is not requested
   and no camera indicator appears in the status bar. Tap **Scan a QR code** → the scan view starts
   the camera; press the system Back key → home, camera indicator gone.
2. On a host, `/remote-control-project`, pair → the session opens; Leave → home shows the project card
   with the session **live**.
3. Start a second `fontaine` in that folder while home is on screen → its row appears, amber
   "connecting" then green "live", without touching the screen.
4. Put the app in the background and reopen it → home, rows "reconnecting" then "live"; a project with
   nothing running reads "Waiting…" for about 26 s, then "No session running". Quit a host session
   while the app is in the background, then reopen it → its row reads "reconnecting" for about 26 s,
   then goes, and its card reads "No session running" if it had no other session.
5. **Manage** → **Forget** a project → its card goes and the host status bar reports the revocation.

## Open Questions

- None blocking. The mockup labels ("Sessions", "Connect a new project", "Scan a QR code", the
  idle-line wording) are proposals; adjust in review if you want different words.
