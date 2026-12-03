# Android Session Friendly Names Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/831

## Overview

The Android app names a session by its host's short node id (`a064babf37`) on the paired-hosts list,
the pairing screens and the drawer's facts line, which says nothing about which machine or project it
is. This plan has the host publish facts about itself only — its computer name, its primary root, its
session name and a task line drawn from the first prompt — in the status it already mirrors to
devices. The app keeps the latest facts beside each paired host and builds the friendly name itself:
`computer · folder`, with the session name or task added when two paired hosts would otherwise read
the same, and a sequence number `#n` when even that does not tell them apart. The host never learns
about other sessions.

## Current State

- A host's identity on the wire is its iroh node id. The endpoint key is per data directory
  (`fontaine-tui/src/remote/store.rs:11`, `remote_host.key`) and one session per data directory is
  the remote host at a time (`HOST_LOCK`, `store.rs:16`; taken in `ui/remote.rs:282`). So on the
  phone, one paired-host entry is one machine/data dir, and whichever session currently hosts there.
- The phone stores paired hosts as `StoredHost { node, label, addr }`
  (`fontaine-remote/src/paired.rs`, `AttachHosts` in `attach_hosts.json`). `remember`
  (`fontaine-remote/src/client.rs:461`) upserts on pairing and on every resume, replacing the whole
  entry and keeping only the old label. The app never passes a `host_label`, so `label` is the
  short node id.
- The app shows hosts as `"{label} ({short})"` on the scan screen (`fontaine-android/src/ui.rs:923`),
  the short id as `App::host` in the drawer facts (`ui.rs:2233`, `app.rs` `View::host`), and the short
  id on the confirm/pairing screens (`ui.rs:446-464`).
- The host's mirrored status is `fontaine-tui/src/remote/event.rs:183` `Status`, built by
  `Status::of(&App)` (`event.rs:213`); the app parses it leniently as
  `fontaine-android/src/model.rs:180` `Status` (`#[serde(default)]`). It carries `cwd` (the shell's
  current directory, which moves with `cd`) but no computer name, primary root, or task.
- Session name: `Record::SessionNamed` (`fontaine-sdk/src/core/ledger.rs:318`), read back only by
  scanning the ledger file (`Session::name`, `session.rs:452`). The first prompt is
  `LedgerView::user_messages[0]`, cleared on `/clear` and trimmed on rewind; `Session::suggested_name`
  (`session.rs:458`) already turns it into a one-line, control-free, 60-char name via `derive_name`.
- The local hostname is read in `fontaine-tui/src/hyperlink.rs:624` (`gethostname` on Unix, `None`
  elsewhere); `fontaine attach` reads `COMPUTERNAME`/`HOSTNAME` for its device label
  (`fontaine/src/attach_cmd.rs:166`).
- Precedent: `tasks/completed/remote_device_friendly_names_plan.md` (#804) put the display rule
  for device labels in `fontaine-remote` (`PairedDevices::display_name`, `sanitize_label`) and kept
  the node id at the pairing moment.

## Design

### Wire: the host's facts about itself (`fontaine-remote`, portable)

Add to `protocol.rs`:

```rust
/// What a host says about its own session, for a device to name it by. Free text from the host:
/// a device sanitizes it before showing it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionIdentity {
    /// The host's computer name; empty when it cannot be read.
    pub computer: String,
    /// The session's primary root, as an absolute path.
    pub root: String,
    /// The session's name, from `--name` or `/rename`.
    pub name: Option<String>,
    /// A line drawn from the first prompt since the last `/clear`.
    pub task: Option<String>,
}
```

It is one type used by the host to send, the app to read, and the stored host to keep, so the three
cannot drift. It travels as a new field of the mirrored status, `session: Option<SessionIdentity>`
with `#[serde(default)]` on both sides: an older app ignores it, an older host leaves it `None`. No
protocol version bump; this is the same additive pattern as `modes` and `skills`.

### Host (`fontaine-tui`, `fontaine-sdk`)

- `LedgerView` gains `pub session_name: Option<String>`, set by `Record::SessionNamed` in `apply`
  (latest wins, matching `scan_ledger`). This avoids re-reading the ledger file on every draw.
- `Session::current_name(&self) -> Option<String>` reads it from the view. (`Session::name` stays as is
  for its existing callers.)
- Computer name: move `read_hostname` out of `hyperlink.rs` into a small `fontaine-tui/src/host.rs`
  with `pub(crate) fn computer_name() -> Option<&'static str>` (cached in a `LazyLock`). On Unix,
  `gethostname`; on other platforms, the `COMPUTERNAME` environment variable. `hyperlink.rs` calls it
  (unchanged behavior on Unix; on Windows the OSC 8 `file://` host was `None` before and stays `None`:
  `hyperlink` keeps its own `cfg(unix)` gate so this change doesn't alter link output).
- `App` gains `pub session_identity: SessionIdentity`; `UiLoop::draw` (`ui/mod.rs:180`) refreshes it
  next to `set_cwd`: `computer` from `computer_name()`, `root` from `runtime.primary_root()`, `name`
  from `runtime.session.current_name()`, `task` from `runtime.session.suggested_name()`.
  `Status::of` copies it as `session: Some(app.session_identity.clone())`.

### Stored host (`fontaine-remote`)

- `StoredHost` gains `#[serde(default, skip_serializing_if = "Option::is_none")] pub session:
  Option<SessionIdentity>`. Existing `attach_hosts.json` files read unchanged; `PAIRED_VERSION`
  does not change.
- `remember` keeps the stored `session` when it upserts (as it keeps the label), so a resume or a
  re-pair does not wipe it. The keep-label-and-session merge moves out of `client.rs`'s closure into a
  pure `AttachHosts::remember(&mut self, host: StoredHost, keep_label: bool)` in `paired.rs`, which
  `client.rs` calls.
- `AttachHosts::set_session(&mut self, node: &str, session: SessionIdentity) -> bool` sets it on the
  entry for `node` and returns whether anything changed (no entry → false).

### Naming rule (`fontaine-remote/src/paired.rs`, portable, unit-tested)

```rust
/// A name per stored host, in list order, unique across the list.
pub fn friendly_names(hosts: &[StoredHost]) -> Vec<String>
```

1. **Base.** From the host's `session`, each part re-sanitized with `sanitize_label` (the file is
   user-editable and the text is host-supplied):
   - computer: `session.computer`; folder: the last component of `session.root`, split on both `/`
     and `\` so a Windows host's path works on the phone, falling back to the whole root
     (e.g. `/` or `C:\`).
   - `computer · folder`, or whichever one is non-empty.
   - With no `session` or both parts empty: the stored `label` sanitized, else `short_node(node)`.
     This is what an entry paired with an older host shows.
2. **Descriptor.** Hosts whose bases are equal (compared after sanitizing) each get
   `base · descriptor`, where the descriptor is the sanitized `name`, else `task`, cut to 24
   characters with `…`. A host in such a group with no descriptor keeps its bare base.
3. **Sequence number.** Hosts whose names are still equal after step 2 (no descriptor, or the same one)
   get ` #1`, ` #2`, … in list order, which is pairing order and stays stable as entries are
   refreshed in place by `upsert`.

The rule depends only on the stored list, so the scan screen and the drawer always agree.

### App (`fontaine-android`)

- `model.rs` `Status` gains `pub session: Option<SessionIdentity>` (re-exported from
  `fontaine-remote`).
- `App` keeps the full node of the host it is connecting to (`host_node`, set in `confirm_pairing`
  and `connect_host`) and the identity it last asked to store (`remembered:
  Option<SessionIdentity>`); both are cleared in `reset_session`, so a second host with an identical
  identity is still remembered.
- When a snapshot or status event brings a `session` different from `remembered`,
  `on_client_event` returns a new `Action::Remember { node, session }` and updates `remembered`.
  A status event currently returns `None`, so returning one action is enough. The activity's
  `perform` runs `store.update_hosts(|h| h.set_session(..))` and `refresh_hosts()`, logging and
  showing a notice on a store error, as `refresh_hosts` already does. Writing only on change keeps
  the store from being rewritten on every status event.
- Display:
  - Scan screen paired-hosts list: the friendly name instead of `"{label} ({short})"`; `View` gains
    `host_names: Vec<String>`, parallel to `hosts`, computed by `friendly_names(&self.hosts)`. The button label
    becomes `{friendly}##{short}`, so the short id is the ImGui id and two entries never share one.
  - Drawer facts line (`ui.rs:2233`): the friendly name of the connected host, taken from
    `friendly_names(&hosts)` at the index of `host_node`. It is the short id until the first status
    has been stored, and for a host the store does not list.
  - Confirm and pairing screens keep the short node id: that is the moment the person verifies the
    host, and the app has no host facts yet (same choice as #804).
- `View::host` becomes an owned `String` holding the friendly name; `App` computes it in `view()` from
  `self.hosts` and `host_node`. `host_node` replaces `App::host`: the field and its writes in
  `confirm_pairing`, `connect_host` and `reset_session` are dropped.

## Implementation Steps

1. `fontaine-remote/src/protocol.rs`: add `SessionIdentity`; re-export it from `lib.rs`.
2. `fontaine-remote/src/paired.rs`: `StoredHost::session`, `AttachHosts::set_session`,
   `AttachHosts::remember` (the pure merge) and free `friendly_names` with its helpers (folder of a
   root, descriptor cut), with unit tests.
3. `fontaine-remote/src/client.rs`: `remember` calls `AttachHosts::remember`, keeping the stored
   `session`; update the `StoredHost` literals with `session: None`: `fontaine-remote`
   `tests/loopback.rs` (~228; ~514 uses struct update and needs none), `fontaine-tui/src/remote/store.rs`,
   `fontaine-tui/tests/remote.rs` (~614), `fontaine/src/attach_cmd.rs` (test ~448),
   `fontaine-android/src/store.rs`, `app.rs` tests.
4. `fontaine-sdk/src/core/ledger.rs`: `LedgerView::session_name`, set in `apply`;
   `fontaine-sdk/src/core/session.rs`: `Session::current_name`.
5. `fontaine-tui/src/host.rs` (new): `computer_name()`; `hyperlink.rs` uses it.
6. `fontaine-tui`: `App::session_identity`, refreshed in `ui/mod.rs` `draw`; `remote/event.rs`
   `Status::session` filled by `Status::of`; update status literals in tests
   (`remote/client_ui.rs`, `remote/event.rs`).
7. `fontaine-android/src/model.rs`: `Status::session`. `app.rs`: `host_node` (replaces `App::host`, which is dropped with its writes in `confirm_pairing`/`connect_host`/`reset_session`), `remembered` (both cleared in `reset_session`),
   `Action::Remember`, owned friendly `View::host`, `View::host_names`. `android/mod.rs`: `perform` handles `Remember`.
   `ui.rs`: paired-hosts buttons use the friendly names.
8. Docs and CHANGELOG (below); fmt, clippy, tests, the Windows clippy check (the `host.rs` cfg
   split).

## Files to Modify

- `rust/fontaine-remote/src/protocol.rs`, `paired.rs`, `client.rs`, `lib.rs`, `tests/loopback.rs` (test
  literals)
- `rust/fontaine/src/attach_cmd.rs` (test literal), `rust/fontaine-tui/tests/remote.rs` (test literals)
- `rust/fontaine-sdk/src/core/ledger.rs`, `core/session.rs`
- `rust/fontaine-tui/src/host.rs` (new), `lib.rs`, `hyperlink.rs`, `app.rs`, `ui/mod.rs`,
  `remote/event.rs`, `remote/client_ui.rs` (test literals), `remote/store.rs` (test literals)
- `rust/fontaine-android/src/model.rs`, `app.rs`, `ui.rs`, `store.rs` (test literals),
  `android/mod.rs`
- `docs/android.md`, `docs/remote.md`, `CHANGELOG.md`

## Trade-offs

- **Facts in the status vs. a new handshake message.** A host reply to `Hello` would need a protocol
  change on both sides and would go stale after `/rename` or a first prompt; the status is already
  resent on change, read leniently, and extended additively.
- **Primary root vs. `cwd`.** `cwd` follows the shell's `cd`, so the name would change mid-session;
  the primary root is the project the session was started in.
- **Store the facts vs. keep them in memory.** The paired-hosts list is drawn while disconnected, so
  the friendly name has to persist; the stored host is the natural home and already round-trips
  through `ClientStore`.
- **Rule in `fontaine-remote` vs. in the app.** The app owns the decision as the issue asks (the host
  sends only facts), but the rule sits in the portable client-side crate next to `display_name` and
  `sanitize_label`, so it is tested on every OS and `fontaine attach` could reuse it.
- **Sequence number by list order.** Stable across reconnects because `upsert` refreshes in place;
  a session-id-based order would need the host to send its id and would renumber after `/clear`.
- **Task from `suggested_name`.** It already produces a one-line, control-free, bounded string from
  the first prompt; the device already sees the full transcript, so it sees nothing new, but the line, the
  primary root and the computer name are now also kept at rest in the app's `attach_hosts.json`. The
  computer name is new information, sent only to paired devices.

## Decisions

## Documentation

- `docs/android.md`: in **Reattach**, the paired hosts are listed by name: the computer and project
  folder, with the session name or first-prompt line, or a `#n`, added when two would read the same;
  an entry shows its short id until the host has sent its facts once (and stays that way for a host
  that predates this). In **In a session**, the drawer's facts line shows that name in place of the
  host name. Mention that one host entry reflects the session currently hosting on that machine/data
  directory. Say that the host's facts (computer name, project folder path, session name, first-prompt
  line) are kept in the app's paired-hosts file on the phone.
- `docs/remote.md`: in **What a device sees and can do**, the mirrored status also carries the
  host's computer name, the session's primary root, its name and a line from its first prompt, for
  the device to name the session by.
- `CHANGELOG.md`: one entry for #831 under `## [Unreleased]` → `### Added` → `#### Android` (created in
  alphabetical place if absent).

## Testing Strategy

Unit tests, all reachable with constructed inputs:

- `paired.rs` `friendly_names` (free fn): unique `computer · folder`; folder from a Unix path, a Windows path,
  a trailing separator, and a bare root; no session → sanitized label → short id; same base with
  different names → `· name`; same base, no name, different tasks → `· task` (cut with `…`); same
  base and same descriptor → `#1`/`#2` in list order; mixed (two collide, a third unique stays bare); a colliding host with no descriptor keeps its bare base while the other gets `· descriptor`;
  control characters in host-supplied text are stripped and equal-after-sanitizing counts as a
  collision.
- `paired.rs` `set_session`: changed → true, same → false, unknown node → false; `attach_hosts.json`
  without `session` parses; a stored host without one serializes without the key.
- `paired.rs` `AttachHosts::remember`: a resume keeps the stored `session`, and the label when
  `keep_label` is set; a new node is appended.
- `ledger.rs`: `session_name` follows the latest `SessionNamed`, including after reopening a
  persisted ledger.
- `fontaine-tui` `remote/event.rs`: `Status::of` carries `app.session_identity`; a status JSON without
  `session` still deserializes (old host for `fontaine attach`).
- `fontaine-android` `model.rs`: a status without `session` parses as `None`; with one parses it.
  `app.rs`: a first status with `session` yields `Action::Remember` with the full node; the same
  identity again yields none; a changed one yields another; after `reset_session` and a switch to
  another host, the same identity again still yields `Action::Remember`; `View::host` is the friendly name once
  `set_hosts` holds the stored session, and the short id before.
- `fontaine-android` `ui.rs` (Harness): a `View` with two hosts whose friendly names differ only by
  descriptor/`#n` draws both `##<short>` controls, and tapping one yields `Tap::ConnectHost(<full node>)`.
- `host.rs`: `computer_name` is not unit-tested beyond "does not panic"; it reads the OS.

## Manual Verification

On a phone with the dev APK (only the store write in `android/mod.rs` `perform`, the Android-only
layer, and the live end-to-end flow need a device):

1. Pair with `fontaine --remote` started in `~/src/fontaine`; open the drawer → facts read
   `<hostname> · fontaine · <model> · <branch>`.
2. Leave; the scan screen lists `<hostname> · fontaine`.
3. With a second data directory (`FONTAINE_DATA_DIR=…`) start another host in the same folder,
   `/rename docs pass`, pair → the renamed entry shows `· docs pass`; the other shows `· <task>` if it
   was prompted, else its bare base.
