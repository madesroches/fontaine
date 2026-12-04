# Durable Remote Control for a Project Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/832

## Overview

Make the Android app a stable **controller** that sessions dial, instead of a client that dials a
persistent host. `/remote-control-session` and `/remote-control-project` share one flow:
1. show the QR code;
2. the app pairs through the host-terminal confirmation;
3. the host hands the app a per-binding Ed25519 public key;
4. the session dials the app's permanent node id and proves itself by signing the app's nonce.

`/remote-control-session` keeps the binding in memory for the session. `/remote-control-project`
saves it in user-scope storage under the project's canonical path, so every later interactive session in
that project turns remote control on by itself and keeps dialing the app while the app is open. These
changes follow from that design:
- The host key becomes per remote-control endpoint and in-memory only (`remote_host.key` goes).
- The one-remote-host-per-user lock goes.
- `/remote-control` is renamed with no alias.
- `fontaine attach` becomes ticket-only.

## Current State

All references are to `main` at 4f1d68cb (which includes #833).

**Crate `rust/fontaine-remote`** (iroh 1.4.1, one ALPN `fontaine/attach/1`, `protocol::VERSION = 1`).
- `server.rs`
  - `RemoteServer::start` (`:109`) loads the persistent key through `DeviceStore::host_key()` and
    builds an `Endpoint` (`presets::N0` on the default relay, which publishes the node id to address
    lookup).
  - It accepts devices in `accept_loop` (`:201`).
  - `connect` (`:259`) reads `ClientMsg::Hello`. `Auth::Pair { secret }` goes through
    `Pairing::verify`, then `HostSession::confirm_pairing`, then a `PairedDevices` upsert in the
    store, then `HostMsg::Paired`. `Auth::Resume` requires `store.devices().contains(from)`.
  - Then `Hub::register` and `run` (`:445`). `run` re-checks `revoked()` on every frame and keepalive.
- `client.rs`
  - `Client::start` (`:177`) dials a `Target::{Ticket, Host}`.
  - Its endpoint resolves only and never publishes (`build_endpoint`, `:212`).
  - `attach_with` (`:505`) reconnects with backoff and `Auth::Resume { epoch, last_seq }`.
  - `remember` (`:461`) stores the host in `attach_hosts.json` for ticketless reattach.
- `paired.rs`
  - `DeviceStore` (`host_key`, `devices`, `update`) and `ClientStore` (`device_key`, `hosts`,
    `update_hosts`).
  - `PairedDevices` and `AttachHosts`.
  - `fresh_key()` (`:378`).
- `hub.rs`: the per-session ring, replay and snapshot logic. `inbox.rs`: the one-time ticket secret
  and lockout. `ticket.rs`: ticket v3 and `fontaine://pair/` links.
- No ed25519 code. iroh re-exports `SecretKey::sign`, `PublicKey::verify` (strict) and `Signature`
  from `iroh-base` (ed25519-dalek 3), which this plan reuses.

**Host side `rust/fontaine-tui`**
- `remote/store.rs` `FileStore` keeps these files in the data dir: `remote_host.key`,
  `paired_devices.json`, `attach_device.key`, `attach_hosts.json` and `remote_host.lock`. It uses
  `owner_only::write_atomic` and `file_lock`.
- `remote/mod.rs`
  - `RemoteCommand::{On, Off, Status, Ticket, Control, Devices, Revoke}`, parsed by
    `parse_remote_command`.
  - `DEFAULT_TTL` is 10 minutes.
- `commands.rs:495-510`: the builtins `remote` and `remote-control`. The latter maps to
  `Command::Remote("control …")`.
- `device_allowed()` (`:136-188`) refuses `Remote` to devices.
- `ui/remote.rs`
  - `RemoteState::{Off, Starting, Running}`.
  - `start_remote` (`:267`) takes `remote_host.lock` (`:280`-ish), builds `Hub` and `RemoteSurface`,
    then spawns `RemoteServer::start`.
  - `finish_remote_start` mints the ticket and opens the `TicketPrompt` QR dialog.
  - `sync_remote` (`:446`) sets `app.remote_indicator`, handles `PairingRequest` and applies
    `DeviceInput`.
  - `remote_teardown` and `remote_shutdown`.
  - `revoke_device`.
  - Audit goes through `SessionState::record_remote_event` (`fontaine-sdk/src/core/gate.rs:784`).
- `lib.rs:722`: `if remote { ui.start_remote(..) }`. `remote` is `cli.remote && !resume && !continue && !fork`
  (`fontaine/src/lib.rs:1082`). `--remote --print` is a usage error (`:438`).

**CLI `rust/fontaine`**
- `attach_cmd.rs` covers `fontaine attach <ticket|host>`, `--host-name`, `--message`,
  `--ticket-stdin` and `FONTAINE_TICKET`.
- `run_remote` (`:300`) implements the offline `fontaine remote devices|revoke` against
  `paired_devices.json`.

**Android `rust/fontaine-android`**
- `store.rs` `DirStore` keeps `attach_device.key` (the permanent device key, owner-only) and
  `attach_hosts.json`.
- `app.rs` has `Screen::{Scan, Confirm, Pairing, Session, Error}` and one `Client` at a time.
- `connect_host` reattaches to a stored host.
- `android/mod.rs`
  - The endpoint exists only while a `Client` runs, and `Pause` does not stop it (`:1166`).
  - Pairing goes through `Action::Start(Target::Ticket)`.
- The app has no session list.

**Docs**
- `docs/remote.md:8-10` says "Nothing enables it but you … `--resume` never turns it back on".
- `docs/remote.md:229-231` says "One session at a time is the remote host … `remote_host.lock`".
- `:268` says "The host's endpoint key is persistent".
- `docs/android.md` has "Reattach" and "One session at a time; there is no session list".
- `docs/tui.md:826-827` and `docs/configuration.md:1277` list `/remote on` and `/remote-control`.

**Base**: #833 is merged (issue #831); it added:
- `protocol::SessionIdentity` (computer, root, name, task) in the mirrored status.
- `StoredHost::session` and the `friendly_names` naming rule in `paired.rs`.
- It touches the same remote and Android files, so this work builds on it.

## Design

### 1. Roles and keys

| Party | Key | Lifetime | Listens | Dials |
|---|---|---|---|---|
| Host session | fresh `SecretKey` from `fresh_key()` | in memory, dies with remote control's endpoint | `fontaine/attach/1` (ticket pairing, `fontaine attach`) | the controllers of its bindings, on `fontaine/control/1` |
| Android app | `attach_device.key` (unchanged file) | permanent | `fontaine/control/1`, only while the app is in the foreground | the host from a ticket, on `fontaine/attach/1`, to pair |
| `fontaine attach` | `attach_device.key` | permanent (unchanged) | nothing | the host from a ticket |

- `DeviceStore::host_key` is removed. `RemoteServer::start` takes the key from `ServerConfig`; the
  host fills it with `fresh_key()`.
- The host endpoint keeps `alpns(vec![ALPN])`, which sets only the accepted ALPNs. The dialer passes
  `CONTROL_ALPN` to each `connect`. An incoming `CONTROL_ALPN` connection is refused at the TLS
  handshake.
- `remote_host.lock` and `HOST_LOCK` go. Each session runs its own endpoint and `Hub`, so any number
  of sessions can be remote-controlled at once.

### 2. Bindings

A **binding** joins one host-side signing key to one controller (an app node id).

```rust
// fontaine-remote/src/binding.rs (new)
pub struct BindingId(pub [u8; 16]);            // random, from fresh_key()[..16]; hex in JSON
pub enum BindingScope { Session, Project }
pub struct HostBinding {                       // what the host holds
    pub id: BindingId,
    pub controller: PublicKey,                 // the app's node id, authenticated at pairing
    pub controller_label: String,              // sanitized Hello label
    pub signing_key: SecretKey,                // never logged, audited, or Debug-printed
    pub scope: BindingScope,
    pub created_at: u64,
}
pub struct ControllerBinding {                 // what the app holds: no secret
    pub id: BindingId,
    pub public_key: PublicKey,
    pub host_label: String,                    // the host's computer name, sanitized
    pub project: String,                       // the project folder name, sanitized, for display
    pub project_path: String,                  // the project's canonical path, the replacement key
    pub scope: BindingScope,
    pub created_at: u64,
    pub last_seen: u64,
}
pub fn transcript(nonce: &[u8; 32], controller: &PublicKey, session: &PublicKey, id: &BindingId) -> Vec<u8>;
// = b"fontaine-binding-v1" || nonce || controller bytes || session bytes || id bytes (fixed widths)
pub fn prove(binding: &HostBinding, nonce, session: &PublicKey) -> Signature;
pub fn verify(binding: &ControllerBinding, nonce, controller, session, sig: &Signature) -> bool;
```

- Every field has a fixed width, so the transcript has no length ambiguity.
- `HostBinding`'s `Debug` implementation redacts `signing_key`.
- `verify` uses `PublicKey::verify`, which is `verify_strict`.
- No new crypto dependency is added.
- Binding ids are public, so they are compared normally. The secret comparison already in
  `inbox.rs` stays constant-time.

**Host storage of project bindings.**
- File: `remote_bindings.json` in the user data dir, owner-only, read and written by
  `FileStore` with `file_lock::lock` and `owner_only::write_atomic`.
- Shape: `{ "version": 1, "bindings": [ { "project": "<canonical path>", "id", "controller", "controller_label", "signing_key": "<base32>", "created_at" } ] }`.
- A newer version, or JSON that is not valid, is an error, never an empty list. This matches
  `PairedDevices::parse`.
- There is at most one binding per project. Re-pairing replaces the entry, so its old key is gone.
- The project key is `std::fs::canonicalize(primary_root)`.
- Session bindings live only in `Ui`'s remote state.
- A session holds at most one binding per controller. Pairing a controller that already has a binding
  in this session replaces it and stops the old dialer. Pairing a new project binding also stops this
  session's dialer for the project binding it replaces.
- Controller bindings need address lookup, because the app's endpoint gets a new port on every
  resume and the dialer finds it by node id only. In production that means `[remote] relay =
  "default"` (`presets::N0`); any other value builds the endpoint on `presets::Minimal`, which has
  none. The crate makes the one check, `endpoint.address_lookup()` being non-empty: without it the
  host refuses a controller pairing (section 3) and `start_dialer` returns
  `Err(DialError::NoAddressLookup)` (section 5). Terminal pairing (`fontaine attach`) works either
  way. Tests add an `iroh::address_lookup::MemoryLookup` through `ServerConfig::address_lookup` (a
  test override like `ca_tls`; the TUI harness passes it through `DriveOptions::remote_lookup`) and
  put the test controller's current address in it.

**App storage.**
- File: `controller_bindings.json` in the app's private dir. `write_atomic` writes it with mode
  0600.
- Upsert is by `id`. When a project binding arrives, entries with the same `(host_label, project_path)`
  and `scope = Project` are replaced. The folder name `project` is only for display.
- The `Controller`, which holds the `ControllerStore`, deletes a session binding itself when it reads
  `HostMsg::Bye` on a `fontaine/control/1` link. A lost connection, the app's own `Bye` on Pause and
  the `Bye` that follows `Bound` on the pairing connection leave it in place. `SessionDown` carries no
  reason and is only the UI notification. A session binding is also removed after 7 days without a
  connection.
- The app holds no secret.

### 3. Pairing (both commands)

1. `/remote-control-session [--ttl]` or `/remote-control-project [--ttl]` turns remote control on
   if it is off, with a fresh key, then mints a ticket and shows the QR code. This is the existing
   `finish_remote_start` and `TicketPrompt` path. The pending scope (`Session` or `Project`) is
   remembered with the ticket.
2. The app dials the ticket on `ALPN` with `Hello { auth: Auth::Pair { secret, controller: true } }`.
   `controller` is a new field with `#[serde(default)]`, so an older app or `fontaine attach` reads
   as `false`.
3. The host verifies the secret (which spends it). If `controller` is set and the endpoint has no
   address lookup (section 2), the host replies `Rejected { reason: ControllerNeedsRelay }` with no
   dialog, and `HostSession::refused` shows the notice "a device tried to pair as a controller, but
   controller bindings need `[remote] relay = "default"`". The app shows "this host has the relay
   disabled; controller pairing needs it". Otherwise the host opens the existing confirmation dialog. `HostSession::confirm_pairing`
   gains a `controller: bool` parameter, and `guardian_prompt::pairing` shows the scope text only when
   it is set. The text names the scope: "Pair this device as the controller for this session" or "… for every session in
   `<project>`".
4. When the person answers `y` and `controller` is set:
   - The crate calls the hook `HostSession::bind(controller, label) -> Result<Bind>` with
     `controller = connection.remote_id()`. `Bind` is
     `{ binding: HostBinding, host_label, project, project_path, revoked }`. The TUI implementation supplies the
     scope from its pending ticket scope, mints the `HostBinding` and supplies `revoked`, the
     scope-specific check from section 7.
   - The crate does no file I/O. The TUI's `bind` implementation writes a `Project` binding's entry to
     `remote_bindings.json` and returns `Err` if the write fails; the crate then turns the `Err` into
     `Rejected(Closed)` plus `HostSession::warn`.
   - The crate sends `HostMsg::Bound { id, public_key, host_label, project, project_path, scope }` built from
     the `Bind`, then `Bye`, and closes the pairing connection.
   - After a successful `bind`, `RemoteServer` starts the dialer for that binding itself
     (`start_dialer(binding, revoked)` with the `Bind`'s `revoked`, section 4), replacing any dialer for
     the same controller.
   - Audit rule `binding_created` records the binding id, the controller node and the scope.
5. When `controller` is false (`fontaine attach`), the flow is today's: the device is recorded
   in the session's **in-memory** paired set, gets `Paired` and stays attached on the host-listening
   connection. The host passes `fontaine_remote::MemoryDeviceStore` (in `paired.rs`, with `host_key`
   removed from `DeviceStore`) as the session's in-memory paired set.
6. On `Bound`, the app stores the `ControllerBinding` and waits for the session's incoming
   connection. Its listener is already running because the app is in the foreground.

`HostMsg::Bound` is additive. Ticket v3, `ALPN` and `VERSION = 1` are unchanged. An older app that
pairs is treated as a terminal device, because its `controller` reads as false. A new app pairing
with an older host gets `Paired`; the app treats that as a failed pairing, closes the connection and
shows "this host is too old; update Fontaine".

### 4. Session → controller connection (`fontaine/control/1`)

A new `fontaine-remote/src/dialer.rs` holds `ControllerDialer::start(endpoint, binding, hub, session, relay, revoked)`,
one task per binding; `revoked` is the per-registration revocation closure (section 7). `RemoteServer`
owns the dialers, because it alone holds the endpoint: `start_dialer(HostBinding, revoked)` (the TUI
calls it at bound startup; the server calls it itself after a successful `bind`, passing the `Bind`'s `revoked`, and replaces any dialer
for the same controller), `stop_dialer(&BindingId)` and `dialers() -> Vec<(BindingId, ControllerState)>`
(the status bar and `/remote status` read it). `shutdown` stops all dialers. Each dialer loops:

1. Check `revoked()`; if it is true, stop the dialer and mark the binding `Inert`. Then
   `endpoint.connect(controller, CONTROL_ALPN)`, by node id only. The QUIC handshake proves the peer
   holds the controller key. Each attempt (connect, open_bi and the Hello/Challenge/Proof exchange
   of steps 1-4) runs under a timeout of `DIAL_ATTEMPT` (8 s); a timed-out attempt counts as lost and
   goes to the backoff in step 7.
2. Open a bi stream and write `ControlMsg::Hello { v }`.
3. Read `ControlMsg::Challenge { nonce }`. The nonce is 32 bytes and the read uses
   `FRAME_TIMEOUT`.
4. Write `ControlMsg::Proof { binding: id, signature }`, signed over
   `transcript(nonce, controller, endpoint.id(), id)`.
5. Read one frame from the app, parsed first as `ControlMsg::Rejected`, then as
   `ClientMsg::Hello { auth: Auth::Resume { epoch, last_seq }, label }`.
6. Call `hub.register(controller, label, resume)` and run the shared `run` loop. Revocation is
   re-checked against the binding source (see Revocation), not against `paired_devices`.
7. When the connection is lost or refused, wait with backoff: **1 s, doubling, capped at 8 s**. Then
   go back to step 1.
   - A `Rejected { reason: NotPaired }` from the app means the app forgot the binding. The dialer
     stops, the binding is inert for the rest of this session, and a notice says so: "`<label>` no
     longer knows this binding; run /remote-control-project (or /remote-control-session for a session
     binding) to pair again". The project file is not deleted (see Decisions).
   - After a `Reject(Revoked)` from `serve_device`, check `revoked()` again. If it is true, the dialer
     stops and the binding is `Inert` (`controller_state Inert`, as in the `NotPaired` path).
   - A `Bye` from the app on this link means it went to the background. Backoff resets to 1 s.

Notes on the loop:
- It never blocks the session. It reports through `HostSession` hooks (`attached` and `detached`)
  and a new `controller_state(id, ControllerState::{Waiting, Connected, Inert})` hook. The status bar
  reads that state.
- `server::connect` is split. The post-auth part (`register`, `touch`, `attached`, `run`,
  `detached`) becomes `serve_device(...)`, shared by the listener and the dialer, so the frame and
  keepalive logic exists once.
- The endpoint's address lookup finds the controller by id. A dialer never runs on an endpoint
  without address lookup (section 2).

**The app's side** is a new `fontaine-remote/src/controller.rs` holding
`Controller::start(store: Arc<dyn ControllerStore>, relay) -> Controller`, portable and tested
on the host.
- It builds an endpoint under `device_key()`, picking the preset as `RemoteServer::start` does:
  `presets::N0` only for `RelayMode::Default`, otherwise `presets::Minimal` with that relay mode, so
  nothing publishes unless the relay is the default. It is reachable and publishes its
  node id (default relay only) only while it runs, with `alpns([CONTROL_ALPN])`.
- For each incoming connection it:
  1. accepts the bi stream and reads `ControlMsg::Hello`;
  2. sends `Challenge` with a fresh nonce;
  3. reads `Proof`;
  4. looks up the binding by id and calls `verify` with `remote_id()` as the session key;
  5. on any failure, replies `Rejected { reason: NotPaired }` for an unknown id, or closes silently
     for a bad signature, and never surfaces the session;
  6. on success, sends `Hello { auth: Resume }` with that session's last progress, if the app still
     holds it, then pumps frames like `Client`.
- Events are `ControllerEvent::{SessionUp { session: SessionKey, binding: BindingId, host_label, project }, Session(SessionKey, ClientEvent), SessionDown(SessionKey)}`.
  `SessionKey` is the session's ephemeral node id.
- When `Controller::pair` gets `Paired` (an older host), the pairing fails with "this host is too
  old; update Fontaine".
- Outgoing messages go through `Controller::send(SessionKey, ClientMsg)`.
- `Controller::pair(ticket)` dials the host from the Controller's own endpoint, so the app never runs two
  endpoints under the same device key.
- Dropping the `Controller` sends `Bye` on every link and closes the endpoint.
- The existing `apply` and `pump_frames` code in `client.rs` is reused. It moves into a shared
  `link.rs` that both `Client` and `Controller` use.
- `MAX_CONNECTIONS = 32` applies to the controller listener too.

### 5. Auto-enable in a bound project

- **Where**: `fontaine-tui/src/lib.rs`, next to `if remote { … }`. If the run is interactive (the
  TUI), `FileStore::bindings()` is read. If it has an entry for `canonicalize(primary_root)`, the
  code calls `ui.start_remote_bound(&runtime, binding)`. That path starts the endpoint with no ticket
  and calls `RemoteServer::start_dialer`.
  - If `start_dialer` returns `Err(NoAddressLookup)` (`relay` is not `"default"`), the binding is
    not dialed, the endpoint is shut down again unless `--remote` asked for a ticket, and
    `Approver::warn` says "this project is bound to `<label>`, but controller bindings need
    `[remote] relay = "default"`; remote control stays off".
  - This also applies to `--resume` and `--continue`, because the binding belongs to the project, not
    to a session.
  - `/clear` tears remote control down (`remote_clear` → `remote_teardown`) and sets it `Off`; the endpoint ends, so
    attached terminals and session bindings need a new ticket afterwards. After it
    the session calls `start_remote_bound` again only if the project binding's dialer was running just
    before the clear (not after `/remote off` or `/remote-control-project off`). `/resume` and
    `/branch` end the drive and start a fresh one, whose startup check covers them.
  - In a bound project, `fontaine --remote` starts one endpoint that runs the binding's dialer and
    also mints the ticket (`start_remote_bound` takes an optional ticket TTL), instead of calling
    both `start_remote` and `start_remote_bound`.
  - A headless `-p` run never reaches the TUI and never reads the file.
  - ACP mode never reads it.
  - A subagent has no TUI.
- If the file cannot be read, the session starts without remote control and the error goes through
  `Approver::warn`. This fails closed.
- Audit: `record_remote_event("auto_enabled", "binding <id> controller <node>", Allow)` at enable.
- A transcript notice reads "remote control is on: this project is bound to `<label>`
  (/remote-control-project off removes it)".

**Status bar**: `app.remote_indicator` takes these values.

| Situation | Text |
|---|---|
| On, no binding | `remote: starting`, `remote: ticket live` or `remote: no live ticket` |
| Dialer waiting | `remote: waiting for <label>` |
| Controller connected | `remote: <label>` |
| Project binding inert | `remote: project · <label> unbound` |
| Project binding replaced by a newer pairing | `remote: project · <label> replaced (restart)` |
| Session binding inert | `remote: <label> unbound`, without the `project ·` prefix |
| Project binding active | the text is prefixed `project ·`, e.g. `remote: project · waiting for Pixel 8` |
| Several bindings in one session | each binding's text, joined with ` · ` |
| Terminal devices attached | ` · N device(s)` is appended; the count excludes binding controllers, which `hub().device_count()` would include |

This way remote control is never on silently.

### 6. Commands

| Command | Behavior |
|---|---|
| `/remote-control-session [--ttl]` | Turns on if off, mints a ticket and shows the QR code. A controller that pairs gets a `Session` binding. |
| `/remote-control-project [--ttl]` | The same, with a `Project` binding written for this project. It replaces an existing binding for the project. |
| `/remote-control-project off` | Removes this project's binding from the file, calls `stop_dialer`, closes its connection and records `binding_removed`. Remote control stays on only if something else still uses it: a session binding, an attached terminal or a live ticket. |
| `/remote status` | On or off, the bindings (scope, controller label, state from `dialers()`, short id), attached terminals (the count excludes binding controllers) and the live ticket. |
| `/remote devices` | Lists this session's bindings and attached terminals, plus the user's project bindings (project path, controller label, short id). |
| `/remote revoke <label\|id-prefix\|node-prefix>` | An id prefix removes that one binding. A label or node prefix names a controller: every project binding for that controller node, in every project, is removed from the file, and in this session its session binding is dropped. It also drops a matching attached terminal from the in-memory paired set. Connections in this session close at once (`stop_dialer` for a binding). A label that matches two different controller nodes is an ambiguity error. |
| `/remote ticket [--ttl]` | Re-mints a ticket. The pending scope is `Session`, as for `fontaine --remote`, so a controller that pairs on it gets a session binding; a terminal gets a plain attach. |
| `/remote off` | Turns everything off for this session. Session bindings are dropped. A project binding is kept but its dialer stops for this session, and stays stopped after `/clear`. Nothing turns it back on within the session; restarting the session does (startup auto-enable). |
| `fontaine --remote` | Unchanged meaning: start with remote control on and a ticket shown. It pairs a terminal, or a controller with a session binding. |

- `/remote-control-session`, `/remote-control-project` and `/remote ticket` without a TTL
  take `DEFAULT_TTL`.
- **Removed, with no alias**: `/remote-control`, `/remote control` and `/remote on`. `/remote on`
  is folded into `/remote-control-session`.
- `RemoteCommand` becomes `{ Session(Duration), Project(Duration), ProjectOff, Off, Status, Ticket(Duration), Devices, Revoke(String) }`.
- `Command::Remote` becomes `Remote(Result<RemoteCommand, String>)`, the `Err` carrying the usage or parse
  error text that `remote_command` shows. `RemoteCommand` becomes `pub` and derives `Clone, Debug,
  PartialEq, Eq`, since `Command` is public and derives them. The `remote` builtin parses through
  `parse_remote_command`; `remote-control-session` and `remote-control-project` parse their own
  `[--ttl]` or `off` argument into `RemoteCommand::Session`, `Project` or `ProjectOff`. `remote_command`
  (dispatched at `ui/mod.rs:1733`) takes the parsed value, and `device_allowed` keeps refusing them with
  no new arm.
  `parse_remote_command` has no `session` or `project` verb, so a typed `/remote session|project` is
  refused at parse, consistent with the no-alias rule.

**Offline CLI**:
- `fontaine remote devices` lists the project bindings in `remote_bindings.json`.
- `fontaine remote revoke <project-path|id-prefix|label|node-prefix>`: a project path or id prefix
  removes one binding; a label or node prefix removes every project binding for that controller node,
  in every project.
- A running session in that project re-reads the file on every keepalive tick (section 7) and
  closes the binding's connection.

**Revoking a controller closes its project-binding connections in every running session.** Each
running session re-reads the binding file while its project binding is connected or waiting. That
covers the CLI and another session's `/remote revoke`, without any cross-process signalling. Session
bindings in other running sessions are in memory only and are not reached: one ends when its session
ends, on `/remote off` or `/clear` there, or when the app Forgets it (the app's `NotPaired` makes the
dialer inert).

**Re-pairing a project while other sessions in it run.** Their project binding's id is gone from the
file, so their `revoked()` check makes it inert; no session swaps to the new binding. When a project
binding goes inert, the TUI reads `binding_for(project)`: if it holds a different id, the notice reads
"this project's binding was replaced by a newer pairing; restart the session to use it" and the
status bar shows `replaced (restart)`; otherwise the usual removed or unbound notice shows.

### 7. Revocation checks

The `run` loop's `revoked()` check becomes a closure supplied per registration. The dialer also takes it
(section 4) so a revoked binding stops redialing:
- **listener device**: still present in the session's in-memory paired set;
- **project binding**: `FileStore::bindings()` still has the same id for this project, re-read on
  every frame and keepalive;
- **session binding**: still present in the in-memory set.

A read error counts as revoked, which keeps today's fail-closed rule.

### 8. `fontaine attach` (single-session, ticket only)

- `AttachArgs` keeps `target` (a ticket or link), `--ticket-stdin`, `--message` and `--name`.
  `--host-name` and the label and node-prefix selector are removed. `Target::Host`, `remember` and
  `AttachHosts` are removed from the CLI path.
- Reconnect within the remote-control endpoint's lifetime works as today. The host node id is stable
  for that lifetime, and the host keeps the device in its in-memory paired set. `/clear` and
  `/remote off` end the endpoint: the host says `Bye`, the node id changes, and attached terminals and
  session bindings need a new ticket. Only a project binding comes back (per the `/clear` rule in §5).
- The host still asks for confirmation when a terminal attaches. This is unchanged and
  conservative.
- A stale `attach_hosts.json` is left on disk and ignored.

### 9. Android app

- **Lifecycle**:
  - `Resume` starts a `Controller` (and a camera, on the scan screen).
  - `Pause` drops the `Controller` (and with it any pairing in progress). That is the "only while the app is
    open" rule: no background service and no notification.
- **Screens**:
  - `Scan` gains a **Sessions** list instead of "Paired hosts". The live sessions are grouped by
    project binding as `project · host_label`. A session binding shows `(this session)`.
  - Tapping a session opens `Session` for it.
  - A **Bindings** list (with Forget) deletes a `ControllerBinding`, after which that binding's
    sessions are rejected.
- `App` holds a `Mirror` per live session, keyed by `SessionKey`. The existing transcript, status,
  dialog and agent fields move into `Mirror`. `View` reads the selected one. Events for other
  sessions keep their mirrors current, so switching sessions needs no new protocol.
- The app starts its `Controller` with `RelayMode::Default`; it has no relay setting.
- Pairing goes through `Controller::pair(ticket)` with `controller: true`, from the Controller's endpoint. On `Bound` the app stores the binding, drops the
  pairing connection and shows "Waiting for `<host>` to connect…" until the matching `SessionUp` arrives, or until
  `PAIRING_WINDOW`. `Paired` instead of `Bound` is a failed pairing: "this host is too old; update
  Fontaine".
- `attach_hosts.json` and `connect_host` are removed. `store.rs` gains `ControllerStore`:
  `device_key`, `bindings` and `update_bindings`; `DirStore`'s `ClientStore` shrinks to `device_key`.
- The app builds a `StoredHost` per live session from `SessionUp` plus its `SessionIdentity` and calls
  `friendly_names(&[StoredHost])` (`fontaine-android/src/app.rs:742`) for naming.
- The session list's names come from #833's `SessionIdentity` and `friendly_names`, falling back
  to `host_label` and `project` from `Bound` until the session's first status arrives.

### 10. Security properties kept

Each property, and what keeps it:

- **Only the person at the host terminal creates a binding.** `Command::Remote` is refused to
  devices, the model has no tool, and a headless run has no TUI. The pairing confirmation is
  host-only.
- **A project file cannot create, change or point to a binding.** The file lives only in the user
  data dir and is keyed by the canonical path. No config key reads it, so project scope still only
  tightens.
- **The app holds no secret that could impersonate a host.** It stores public keys only.
- **A fake session cannot reach the app.** Without the signing key it cannot produce a valid
  `Proof`. The nonce stops replay, and binding both node ids into the transcript stops relaying a
  proof to another connection or controller.
- **A fake controller cannot reach the session.** The session dials the stored node id, and QUIC
  authenticates it.
- **The secrets never leave memory except as intended.** The signing key and signatures are never
  logged or audited. The audit log records the binding id and both node ids.
- **Device gating is unchanged.** The device command list, approvals, the AFK rule and the floor and
  guardian gate every call as before.

## Implementation Steps

1. **Base**: `main` at 4f1d68cb (#833 merged); reuse `SessionIdentity` and `friendly_names`.
2. **`fontaine-remote` keys and protocol.**
   - Remove `DeviceStore::host_key` and add `ServerConfig::key`.
   - Add `CONTROL_ALPN = b"fontaine/control/1"`, `ControlMsg::{Hello, Challenge, Proof, Rejected { reason }}`
     (`Rejected` is app→session on the control stream), `ClientMsg::Bye` (app→session; dispatch treats
     it as a clean close), `Auth::Pair { controller }`, `HostMsg::Bound` and
     `Reason::ControllerNeedsRelay`.
   - New `binding.rs`: the types, `transcript`, `prove`, `verify` and JSON parsing for both stores.
3. **Server refactor.**
   - Split `connect` into authentication and `serve_device`.
   - Accept only `ALPN`.
   - Remove `ServerError::Key` and its Display/source arms in `fontaine-remote/src/server.rs`; it is
     unreachable once `DeviceStore::host_key` goes.
   - Take a per-registration revocation closure.
   - Add `ServerConfig::address_lookup: Option<MemoryLookup>` (test override, added to the builder
     like `ca_tls`). A pairing with `controller` on an endpoint whose `address_lookup()` is empty gets
     `Rejected { reason: ControllerNeedsRelay }` and `HostSession::refused`, with no dialog.
   - Pairing with `controller` calls a new `HostSession::bind(controller, label) -> Result<Bind>`
     hook (`Bind { binding: HostBinding, host_label, project, project_path, revoked }`; the TUI supplies the
     scope from its pending ticket scope and the scope-specific `revoked` closure), then the crate sends
     `Bound` and `Bye`.
   - `HostSession::confirm_pairing` gains `controller: bool`; `guardian_prompt::pairing` shows the
     scope text only when set.
   - In-memory paired set for terminal devices: the host passes `fontaine_remote::MemoryDeviceStore`.
4. **`dialer.rs`** (`ControllerDialer`, taking the revocation closure), with the backoff constants `DIAL_FIRST = 1s` and
   `DIAL_MAX = 8s` (the backoff cap) and `DIAL_ATTEMPT = 8s` (the per-attempt timeout), plus the `controller_state` hook. `RemoteServer` owns the dialers: add
   `start_dialer(HostBinding, revoked) -> Result<(), DialError>` (`DialError::NoAddressLookup` when
   the endpoint has none), `stop_dialer(&BindingId)` and
   `dialers() -> Vec<(BindingId, ControllerState)>`; the server starts the dialer itself after a
   successful `bind`, passing the `Bind`'s `revoked` (replacing any dialer for the same controller), and
   `shutdown` stops all.
5. **`link.rs` and `controller.rs`.**
   - Move `apply` and `pump_frames` into `link.rs`.
   - `client.rs`: a `controller` option in `AttachOptions` sent in `Auth::Pair`; `first_reply` accepts
     `Bound`; a `ClientEvent::Bound` carries the `ControllerBinding`; no reconnect after `Bound`;
     a `Client::start_on(endpoint, …)` variant dials from an existing endpoint; `PAIRING_WINDOW` becomes
     `pub` and is re-exported from `fontaine-remote`'s `lib.rs`.
   - Add `Controller` and `ControllerStore`, plus `MemoryControllerStore` for tests.
   - Remove `Target::Host`, `remember` and `AttachHosts`. Keep `StoredHost` and `friendly_names` (the Android
     app uses them). `ClientStore` shrinks to `device_key`.
6. **Host store** (`fontaine-tui/src/remote/store.rs`).
   - Drop `HOST_KEY`, `PAIRED`, `HOSTS` and `HOST_LOCK`; `FileStore` no longer implements `DeviceStore`
     (its paired-list and host-key tests go) and the host uses `MemoryDeviceStore`.
   - Add `BINDINGS = "remote_bindings.json"` with `bindings()`, `update_bindings()` and
     `binding_for(project)`.
7. **TUI** (`remote/mod.rs`, `commands.rs`, `ui/remote.rs`, `remote/surface.rs`, `lib.rs`).
   - New `RemoteCommand` and the builtins `remote-control-session` and `remote-control-project`;
     `Command::Remote` carries `Result<RemoteCommand, String>` and `ui/mod.rs`'s dispatch passes it to
     `remote_command`.
   - Remove `remote-control` and `on`, and update the `remote` builtin's hint (`commands.rs:~499`, lists
     `on [--ttl <dur>]` and `control [--ttl <dur>]`) and description (`:501`, "let paired devices attach
     … with `fontaine attach`").
   - `start_remote` with a fresh key and no lock.
   - Remove the lock-only code in `ui/remote.rs`: the `lock: FileLock` fields in `Running` and
     `RemoteState::Starting`, `STOPPING`, `shut_down_in_background`'s `lock` param,
     `hold_lock_until_start_ends`, the "still shutting down" and "another session is the remote host"
     errors, and `FileStore::host_lock_path` in `remote/store.rs`.
   - `start_remote_bound` (calls `RemoteServer::start_dialer`; on `NoAddressLookup` it warns and
     leaves the binding undialed, section 5); `/remote-control-project off` and revoke
     call `stop_dialer`; the status bar and `/remote status` read `dialers()`.
   - `/remote revoke <label|node-prefix>` removes every project binding for that controller node from
     the file, across projects.
   - On a project binding going inert, compare with `binding_for(project)` and show the "replaced by a
     newer pairing; restart the session" notice and status text when the id differs.
   - `DriveOptions::remote_lookup: Option<MemoryLookup>`, passed to `ServerConfig::address_lookup`
     (tests only; production leaves it `None`).
   - The pending scope on the ticket.
   - `RemoteSurface::bind`.
   - `RemoteSurface` also names controllers from their bindings' `controller_label` (host notices and
     approval attribution otherwise use `store.devices()`, which does not hold controllers).
   - The status-bar texts.
   - Audit rules `binding_created`, `binding_removed`, `auto_enabled`, `controller_connected`,
     `controller_disconnected` and `binding_inert`.
   - Update the pairing dialog text in `guardian_prompt.rs`.
   - Update `/remote devices|revoke`.
   - In `tests/remote.rs` (~:443-447, `a_device_cannot_run_guardian_disable_and_the_refusal_is_audited`),
     replace `/remote-control` with `/remote-control-session` and `/remote-control-project`.
   - Also retarget the other call sites in `tests/remote.rs` to `/remote-control-session`: the `enable()`
     helper (~:25), `remote_control_turns_remote_on_and_a_second_run_revokes_the_earlier_ticket`
     (~:204-240) and `/remote on` at ~:582 and ~:602.
   - Update the `remote/mod.rs` `USAGE`, `show_remote_status`'s "/remote on enables it",
     `mint_remote_ticket`'s "enable it first: /remote on", the `Command::Remote` doc comment
     (`commands.rs:44`) and the `commands.rs` tests (`:1260-1262`, `:1723`) to the new names.
   - Call `start_remote_bound` again after `/clear` only when the project has a
     binding whose dialer was running just before the clear, and make `--remote` in a bound project use the single path.
8. **CLI** (`fontaine/src/cli.rs`, `attach_cmd.rs`).
   - Remove `--host-name` and the host selector.
   - Reword the stale help texts in `cli.rs` for bindings and ticket-only attach: the `Remote(RemoteArgs)`
     doc (~:231), `RemoteAction::Devices` and `RemoteAction::Revoke` docs and `value_name = "DEVICE"`,
     and the `AttachArgs.target` doc and `value_name = "TICKET|HOST"`.
   - `run_remote` works on bindings; `revoke` takes `<project-path|id-prefix|label|node-prefix>`, and
     a controller selector removes all of that node's project bindings.
   - Keep `--remote`.
   - Update the "`--remote` is ignored for a resumed session… `/remote on`" warning at
     `fontaine/src/lib.rs:1001-1004` to name `/remote-control-session` and note that a bound project still
     auto-enables, the comment at `lib.rs:1080-1082` ("--resume never turns it back on"), and the attach doc
     at `cli.rs:229` that mentions `/remote on`.
9. **Android** (`store.rs`, `app.rs`, `ui.rs`, `android/mod.rs`): the lifecycle, the `Mirror` per
   session, and the Sessions and Bindings lists. Pairing uses `controller: true`.
10. **Docs and CHANGELOG** (see Documentation).
11. **Master plan.** Prefix the master-plan Decisions lines this plan reverses with "(Superseded by the
    2026-12-03 (#832) lines …)": ~556 (`### Config`, #664, address-lookup publication under the
    persistent host key), ~925 (`### Guardian`, #664, "the paired NodeId, stored in the user-scope
    `paired_devices.json` and revocable, is the authorization"), ~1434 (#664, `fontaine attach <ticket|host>` / `/remote on`) and ~1437 (#706,
    `/remote-control` maps onto `/remote control`). Add the new address-lookup line (the host key is
    per remote-control endpoint and published while remote control is on; the app publishes its node id only while open) at the end of `### Config`, and the
    rest of this plan's Decisions at the end of `### TUI`, dated, with `(#832)`.

## Files to Modify

- `rust/fontaine-remote/src/{lib.rs, protocol.rs, server.rs, client.rs, paired.rs, session.rs}`
- new `rust/fontaine-remote/src/{binding.rs, dialer.rs, controller.rs, link.rs}`
- `rust/fontaine-remote/tests/loopback.rs`
- `rust/fontaine-tui/src/remote/{mod.rs, store.rs, surface.rs, client_ui.rs}`
- `rust/fontaine-tui/src/{commands.rs, guardian_prompt.rs, lib.rs}` and `src/ui/{mod.rs, remote.rs}`
- `rust/fontaine-tui/tests/remote.rs`
- `rust/fontaine-tui/examples/live_area.rs` (`:10`, rename `/remote-control` in the doc comment)
- `SECURITY.md` (the remote-control in-scope list at `:15-21`)
- `rust/fontaine/src/{cli.rs, attach_cmd.rs, lib.rs}`
- `rust/fontaine-android/src/{store.rs, app.rs, ui.rs, android/mod.rs}`
- `docs/remote.md`, `docs/android.md`, `docs/tui.md`, `docs/configuration.md`, `docs/index.md`, `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (Decisions)

## Decisions

- 2026-12-03: The pairing connection ends after `Bound`; it is not reused as the live link.
- 2026-12-03: The app keeps a per-session `Mirror`; there is no resync message.
- 2026-12-03: Pairing reuses the ticket listener; there is no separate pairing ALPN.
- 2026-12-03: The project binding key is the exact `std::fs::canonicalize(primary_root)`, not
  `main_work_tree_root`, so a worktree or subdirectory session starts unbound. Reason: stricter than the
  memory store's key; the issue requires that the same repo at a new path starts unbound.

- 2026-12-03: Deviation from `docs/remote.md`'s "Nothing enables it but you … `--resume` never
  turns it back on". A project binding in user-scope storage, created only by an interactive
  `/remote-control-project` that the person confirms at the host terminal, turns remote control on
  in every interactive session in that project, `--resume` and `--continue` included. Reason: the
  issue's purpose. The binding is user-scope, so project scope still can only tighten.
- 2026-12-03: `/remote-control` is renamed `/remote-control-session` with no alias, and
  `/remote control` and `/remote on` are removed. This deviates from Claude Code's `/remote-control`
  name. Reason: the session and project scopes are siblings, and the issue decides no alias.
- 2026-12-03: The host key is per remote-control endpoint and in memory only; `remote_host.key`,
  `remote_host.lock`, `paired_devices.json`, `attach_hosts.json`, `fontaine attach <label>` and
  `--host-name` go. Reason: decided by the issue.
- 2026-12-03: `/clear` and `/remote off` end the endpoint, so the next one has a new host key and node id;
  attached terminals and session bindings need a new ticket, and only a project binding comes back.
  Reason: no key retention across teardown keeps the key in-memory and simple.
- 2026-12-03: `fontaine attach` still needs the host-terminal confirmation for every new terminal
  device. Reason: the conservative choice the issue left open.
- 2026-12-03: A project binding that the app no longer knows (`NotPaired` from the controller) becomes
  inert for that session, with a notice. The file is not deleted automatically. Reason: never
  delete user data on a remote signal; the user removes it with `/remote-control-project off` or
  `fontaine remote revoke`.
- AFK: 2026-12-03: Controller bindings need address lookup (`[remote] relay = "default"`): with any other relay a controller pairing is refused at the host with a notice (terminal `fontaine attach` still pairs), a project binding found at startup is not dialed and a warning says why, and `HostBinding.controller_addr` is deleted because the dialer always finds the controller by node id. Reason: the app's endpoint gets a new port on every resume, so a stored address cannot reconnect; one rule replaces a mechanism that could not work.
- AFK: 2026-12-03: Re-pairing a project leaves the project binding in its other running sessions inert (no dialer swapping); their notice and status say the binding was replaced and to restart the session to use the new one. Reason: simplest behavior; restart already picks up the new binding through startup auto-enable, and `/clear` re-enables only a dialer that was running.
- AFK: 2026-12-03: `/remote revoke` and `fontaine remote revoke` with a controller selector (label or node prefix) remove every project binding for that controller node across all projects; every running session honors that through its file re-read. Session bindings in other running sessions are not reached: they end with that session, `/remote off` or `/clear` there, or the app Forgetting the binding. Reason: the issue's "closes its connections to every session" holds for every persisted binding with no cross-process signalling.
- AFK: 2026-12-03: After `/remote off` there is no way back to the project binding within that session; restarting the session brings it back through startup auto-enable. Reason: no extra command or state for a rare case.
- AFK: 2026-12-03: No compatibility path for a new app pairing with an older host: the app treats `Paired` in reply to a controller pairing as a failed pairing with "this host is too old; update Fontaine", and `SessionUp.binding` is not optional. Reason: backward compatibility is not a goal yet; this deletes the binding-less Mirror path.

## Documentation

- `docs/remote.md` (lines `:46` `--host-name`, `:142` lists `/remote-control` among refused commands, `:236`
  `fontaine attach <ticket|host>` and `:285` reattach through stored addresses also change):
  - Rewrite the intro rule as "nothing but you enables it; the one standing switch is a project
    binding you create at the host terminal".
  - Add a "Bind a project" section.
  - Replace the command table.
  - Remove the persistent-key, `remote_host.lock`, "one session at a time" and paired-host reattach
    text.
  - Describe the controller connection, the binding credential and the trust model.
  - Add the status-bar texts and the app's address-lookup publication while it is open.
  - State that controller bindings need `[remote] relay = "default"` (with `disabled` a controller
    pairing is refused and a project binding is not dialed; `fontaine attach` still works).
  - Revoking a controller (`/remote revoke` or `fontaine remote revoke` by label or node prefix)
    removes its project bindings in every project, which every running session honors; session
    bindings in other sessions end with that session, `/remote off`/`/clear` there, or Forget in the
    app.
  - After `/remote off`, restart the session to bring a project binding back; after re-pairing a
    project, restart its other running sessions to use the new binding.
- `docs/remote.md:73-76` ("Pair a phone with a QR code", which mentions `/remote-control` and `/remote on`): rewrite for
  `/remote-control-session` and `/remote-control-project`.
- `docs/android.md`:
  - Pairing now binds; update the pair step at `:26` (it mentions `fontaine --remote`,
    `/remote-control` and `/remote on`).
  - Add the Sessions and Bindings lists.
  - Note that the app is reachable only while open.
  - Pairing with an older Fontaine fails with "this host is too old; update Fontaine".
  - Remove "One session at a time; there is no session list".
  - Remove the Reattach section.
- `docs/index.md` (~:30-32 the `remote.md` description, ~:36 the `android.md` "reattaching"): update to the
  new commands and drop reattaching.
- `docs/tui.md`: replace the `/remote` and `/remote-control` rows with the new commands, and fix
  "the /remote-control ticket" at `:25`.
- `docs/configuration.md:1277`: name the commands that enable remote control, and project
  bindings.
- `docs/configuration.md:1274` (the `relay` row): note that `disabled` turns off controller
  bindings (terminal attach only), and replace "publishes the host's node id and home relay
  URL … so paired devices can find it again" with both sides publishing on the default relay: the host
  its per-endpoint node id while remote control is on (so an id-only ticket resolves), and the app its
  permanent node id while it is open.
- `docs/remote.md:50-59` (the `paired_devices.json` storage paragraph and the owner-only files list):
  replace with `remote_bindings.json` (host) and `controller_bindings.json` (app).
- `docs/remote.md` "Revoking a device" (~:113-116): rewrite for bindings, replacing the offline revoke of
  `paired_devices.json` and the `not_paired` `Resume`.
- `docs/remote.md` "The Android app" (~:104-108): replace "reattaches to a paired host without a new
  ticket" with the session reaching the app through its binding.
- `SECURITY.md`: in the remote-control in-scope list, add a session reaching the app without the
  binding key, and a project binding created or used other than by the host terminal.
- `CHANGELOG.md`: an entry under Unreleased, including the breaking removals.

## Testing Strategy

All of these tests are automated. None of them touches the network beyond loopback and iroh's
in-process test relay.

- **`binding.rs` unit tests**
  - A valid proof verifies.
  - A proof fails verification when any one of these changes: the nonce, the controller id, the
    session id, the binding id, or the key (a re-paired binding).
  - The transcript has fixed-width fields and the domain prefix.
  - `Debug` of a `HostBinding` contains no key bytes.
  - Parsing the JSON of both stores: a newer version or bad JSON is an error.
- **`fontaine-remote/tests/loopback.rs`** (two in-process endpoints)
  - Controller pairing yields `Bound`, then the session dials, and the app sees `SessionUp` and a
    snapshot.
  - An unknown binding id is rejected with `NotPaired`, and the dialer becomes inert.
  - After a host-side revoke, the dialer stops, the binding is `Inert`, and the app sees no new
    `SessionUp`.
  - A bad signature gets no `SessionUp`.
  - A proof replayed on a second connection with a different nonce fails.
  - A controller that drops and comes back is redialed within `DIAL_ATTEMPT + DIAL_MAX`, and resumes from the ring
    (replay, not snapshot). The controller comes back as a new endpoint on a new port, as on a real
    resume; the host finds it by node id through the `MemoryLookup` in `ServerConfig::address_lookup`,
    which the test updates with the new address.
  - On a host without address lookup (`RelayMode::Disabled`, no `address_lookup`), a controller pairing
    gets `Rejected { reason: ControllerNeedsRelay }`, no confirmation is asked and `refused` is called;
    a terminal pairing on the same host still succeeds; `start_dialer` returns
    `Err(DialError::NoAddressLookup)`.
  - A controller pairing that gets `Paired` (a host double that ignores `controller`) fails with the
    "too old" error and emits no `SessionUp`.
  - Two hosts dialing one controller give two independent sessions.
  - An incoming `CONTROL_ALPN` connection at the host is refused.
  - A terminal pairing (`controller: false`) reconnects within the endpoint's lifetime and needs no
    new ticket.
- **`controller.rs` / loopback tests** (`MemoryControllerStore`)
  - A host `Bye` on the control link removes a session binding.
  - The `Bye` after `Bound` on the pairing connection does not.
  - A lost connection does not.
  - A project binding survives a `Bye`.
  - A session binding unseen for 7 days is pruned.
- **`fontaine-tui/tests/remote.rs`**
  - `/remote-control-project` writes `remote_bindings.json`, owner-only, with no secret in the
    audit log or the ledger.
  - `binding_created` is audited.
  - A new `Ui` in the same project auto-enables, audits `auto_enabled` and shows `remote: project ·
    waiting for …`.
  - A `Ui` in an unbound path does not auto-enable. (A `binding_for` unit test in
    `fontaine-tui/src/remote/store.rs` covers another path, a subdirectory and a worktree.)
  - `/remote-control-project off` removes the entry and closes the connection.
  - Controller tests run the `Ui` with `DriveOptions::remote_lookup`; under `DIRECT_ONLY` with no
    lookup, a controller pairing is refused with the relay notice, and a bound project at startup
    warns and does not auto-enable.
  - `/remote revoke <label>` removes that controller's project bindings for two projects from the file.
  - Two `Ui`s in one project: re-pairing in the second makes the first show the "replaced by a newer
    pairing; restart the session" notice and `replaced (restart)` status, not the re-pair text.
  - An offline revoke (editing the file through `FileStore`) closes a connected controller: the
    controller sends a frame (e.g. `Ping`) after the edit to trigger the check, instead of waiting
    15 s.
  - After `/clear` in a bound project whose dialer was running, remote control comes back on.
  - `/remote off` then `/clear` stays off.
  - Rewrite `a_clear_says_goodbye_to_devices_and_keeps_them_paired` (`:564`) to assert that devices get
    `Bye` and a terminal needs a new ticket after `/clear`.
  - `fontaine --remote` in a bound project starts one endpoint, runs the dialer and shows a ticket.
  - Two `Ui` remote hosts at once both start: this replaces
    `another_session_holding_the_host_lock_refuses_remote_on`.
  - `/remote-control` is an unknown command.
  - `/remote on` is refused with the `/remote` usage text.
  - A device's `/remote-control-project` is refused and audited.
  - An unreadable bindings file starts the session without remote control and warns.
- **`fontaine` integration**
  - `fontaine -p` in a bound project does not enable remote control: no endpoint and no
    `auto_enabled` record.
  - `fontaine remote devices|revoke` work on the bindings file.
  - `fontaine attach <label>` is a usage error.
- **`fontaine-android` unit tests**
  - The `ControllerStore` round trip, owner-only.
  - App state: `Bound` stores the binding.
  - `SessionUp` and `SessionDown` update the session list.
  - Events go to the right `Mirror`, and switching changes `View`.
  - Forget removes the binding.
  - The `ui.rs` harness covers the Sessions list.
- Existing tests that depended on `remote_host.key`, `paired_devices.json` or `attach_hosts.json`
  are updated to the new model.

## Manual Verification

These checks need a phone and two real networks, which loopback tests cannot reproduce: NAT, the
relay and address lookup, and the Android lifecycle.

1. `cargo run -p fontaine` in `~/src/fontaine`, then `/remote-control-project`. Scan with the dev APK
   and press `y`. The app shows the session, and the status bar shows `remote: project · Pixel …`.
2. Quit, then start `fontaine` again in the same folder. The status bar shows `remote: project · waiting for …`
   until the app is opened, then connects within about 16 s at worst with no scan.
3. Start a second session in the same project. The app lists both sessions and can switch between
   them.
4. Send the app to the background. Both sessions show `waiting`. Bring the app back and both
   reconnect.
5. `fontaine remote revoke <project>` from a third shell. Both sessions drop the controller.
6. Pair again with `/remote-control-project` in one session. The other shows "replaced by a newer
   pairing; restart the session"; restarting it connects with no scan.
7. With `[remote] relay = "disabled"`, `/remote-control-session` and a scan from the app: the host
   shows the relay notice and the app shows the pairing failure; `fontaine attach` with a ticket still
   pairs.

## Open Questions

None.
