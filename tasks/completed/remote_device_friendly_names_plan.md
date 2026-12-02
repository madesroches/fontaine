# Remote Device Friendly Names Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/804

## Overview

Host-terminal text about remote devices names them by the raw short node id
(`device a064babf37 detached`), which means nothing to the person at the terminal. Every paired
device has a label it gave itself at pairing ("Pixel 6a"), stored in `paired_devices.json`. This plan
makes the TUI show that label wherever a device is *referred to* (attach/detach notices, the device
approval notice, the `[remote …]` marker on device lines), falling back to the short node id only
when no usable label is known, and qualifying the label with the short id when two paired devices
share it. The audit log, the ledger and model-facing text keep the node id as the identity, and the
pairing moment (confirmation dialog, paired notice) keeps showing the node id, since that is when
the person verifies the device.

## Current State

- Labels are sanitized once, at the handshake: `clean_label` in
  `rust/fontaine-remote/src/server.rs:232` drops control characters, caps at `MAX_LABEL_CHARS`
  (`protocol.rs:14`), trims, and substitutes `"unnamed device"` for an empty result. The pairing
  stores that label in `PairedDevice::label` (`paired.rs:20`); a resume never rewrites it.
- `short_node` (`protocol.rs:22`) and `RemoteSender::short_node` (`fontaine-sdk/src/core/ledger.rs:58`)
  give the first 10 characters of a node id.
- Sites that show a device to the person at the host:
  - `fontaine-tui/src/app.rs:2337` — approval answered by a device:
    `"{tool} {note} (device {short})"`.
  - `fontaine-tui/src/remote/surface.rs:394-441` — `paired`, `attached` (`device {short} ("{label}")
    attached`, with the *hello* label, not the paired one), `detached` (`device {short} detached`).
  - `fontaine-tui/src/transcript.rs:227` (`remote_user`, via `ui/turn.rs:1687` and `:1698`) and
    `fontaine-tui/src/ui/mod.rs:220` (queued input list) — the `[remote {short}]` marker.
  - `fontaine-tui/src/ui/remote.rs` — `/remote devices` listing (`label · short · …`, line 189),
    revoke notice (`revoked {label} ({short})`, line 232), pairing dialog (line 521) and the
    "already left; nothing was paired" notice (line 546).
  - Interrupt, stop-agent, dialog-answer and agent-message events in `ui/remote.rs` write **audit
    records only** (full node id); they produce no host notice today.
- Model-facing: `fontaine-sdk/src/core/steering.rs:514` writes `[Remote message from {short}]` into
  the model's input.
- The surface (`RemoteSurface`) holds no store; `Running` (`ui/remote.rs:33`) holds
  `store: Arc<FileStore>`, built before the surface (`ui/remote.rs:256,287`).

## Design

### Naming rule (in `fontaine-remote`, portable)

Add to `protocol.rs`:

```rust
/// Device-supplied label text made safe to show: control characters gone, at most
/// `MAX_LABEL_CHARS`, trimmed. May be empty.
pub fn sanitize_label(label: &str) -> String
```

`server.rs::clean_label` becomes `sanitize_label` plus its `"unnamed device"` fallback (no
behavior change). The display path re-sanitizes because `paired_devices.json` is a user-editable
file, and a label read back from it is not guaranteed to have passed `clean_label`.

Add to `paired.rs`:

```rust
impl PairedDevices {
    /// How the host refers to a device: its sanitized label; `label · short` when another paired
    /// device has the same sanitized label; the short node id when the device is not paired or its
    /// label sanitizes to nothing.
    pub fn display_name(&self, node: &str) -> String
}
```

Duplicates are compared after sanitizing, so two labels that differ only by control characters
still count as shared. `"unnamed device"` is an ordinary label under this rule (two of them get
the id suffix). The separator `·` matches the `/remote devices` listing.

### Cached names in the TUI

Notices are written from the network tasks (`RemoteSurface`) and from the loop, and the queued-input
list is rebuilt on every refresh, so names come from an in-memory snapshot, not a file read per use:

- `RemoteSurface` gains `store: Arc<dyn DeviceStore>` (passed to `RemoteSurface::new`; tests pass an
  in-memory store) and `paired: Mutex<PairedDevices>` (display state: `lock_recovering` with a one-line
  reason).
- `RemoteSurface::refresh_names(&self)` re-reads the store into the snapshot; a read error keeps the
  previous snapshot (names degrade to short ids at worst; the server already warns on store
  errors). Called at construction, in `attached` (the server has just written the
  store), and by the loop after `/remote revoke`.
- `RemoteSurface::device_name(&self, node) -> String` returns `paired.display_name(node)`.
- A free helper `device_name(remote: &RemoteState, node) -> String` in `ui/remote.rs` returns the
  surface's name when `Starting`/`Running`, else `short_node(node)`. Every TUI site below uses it
  (or the surface method directly), so the fallback lives in one place.

### What changes where

| Site | Before | After |
|---|---|---|
| Approval notice (`app.rs:2337`) | `shell allowed once (device a064babf37)` | `shell allowed once (Pixel 6a)` |
| Attached (`surface.rs`) | `device a064babf37 ("Pixel 6a") attached` | `Pixel 6a attached` |
| Detached (`surface.rs`) | `device a064babf37 detached` | `Pixel 6a detached` |
| `[remote …]` marker (`transcript.rs`, `ui/mod.rs`) | `[remote a064babf37] hi` | `[remote Pixel 6a] hi` |
| Pairing dialog, `paired` notice, "nothing was paired" notice | node id + label | unchanged |
| `/remote devices` listing, revoke notice (`ui/remote.rs:192`, `:233-234`) | `label · short` / `label (short)` | `sanitize_label(&device.label)` in place of the raw stored label; still label plus short id (the id is how `/remote revoke` selects) |
| Audit records, ledger `RemoteSender`, steering text to the model | full / short node id | unchanged |

`App` has no access to the remote state, so the approval notice gets the name from its caller:
`App::device_answer` and `finish_approval_by` take the display name next to the `RemoteSender`
(`by: Option<(RemoteSender, String)>`, or a separate `name` argument), and `apply_answer` in
`ui/remote.rs` resolves it with `running.surface.device_name(&by.node)` (it receives `running: &Running`
while `self.remote` is borrowed), before `by` moves into `app.device_answer`. `Transcript::remote_user` takes the display name as
`&str` instead of the `RemoteSender`; its two callers in `ui/turn.rs` and the queued list in
`ui/mod.rs` resolve it with `device_name(&self.remote, &from.node)`.

`detached` runs after the device's hub registration is dropped but the paired snapshot still holds
it, so it gets the label; a device detached by `/remote revoke` falls back to its short id once
`refresh_names` has run, which is correct (it is no longer paired).

## Implementation Steps

1. `fontaine-remote/src/protocol.rs`: add `sanitize_label`;
   `server.rs::clean_label` uses it.
2. `fontaine-remote/src/paired.rs`: add `PairedDevices::display_name` with unit tests.
3. `fontaine-tui/src/remote/surface.rs`: add the store, the snapshot, `refresh_names`,
   `device_name`; rewrite the `attached`/`detached` notices; `attached` refreshes first.
   Update the test helper `surface()` to pass an in-memory `DeviceStore`.
4. `fontaine-tui/src/ui/remote.rs`: pass `store.clone()` to `RemoteSurface::new`; add the
   `device_name` helper; `apply_answer` resolves the name via `running.surface.device_name`; the listing and revoke notice render `sanitize_label(&device.label)`; call `surface.refresh_names()` after a
   successful revoke.
5. `fontaine-tui/src/app.rs`: thread the display name through `device_answer` /
   `finish_approval_by` into the notice.
6. `fontaine-tui/src/transcript.rs`, `ui/turn.rs`, `ui/mod.rs`: `remote_user` takes the name; the
   queued list uses it.
7. Docs and CHANGELOG (below), then fmt/clippy/tests.

## Files to Modify

- `rust/fontaine-remote/src/protocol.rs`, `server.rs`, `paired.rs`
- `rust/fontaine-tui/src/remote/surface.rs`
- `rust/fontaine-tui/src/ui/remote.rs`, `ui/mod.rs`, `ui/turn.rs`
- `rust/fontaine-tui/src/app.rs`, `transcript.rs`
- `docs/remote.md`, `CHANGELOG.md`

## Trade-offs

- **Paired label vs. hello label.** The hello label is resent on every attach and can change; the
  paired label is what the person approved at pairing. The issue asks for the paired label, and
  using it means a device cannot rename itself on the host by reattaching under a new name.
- **Snapshot vs. read per use.** Reading `paired_devices.json` on each queued-list refresh is
  needless I/O on a hot path; the paired list only changes on pair, revoke, or an external edit,
  and refreshing on attach covers the external-edit case well enough for display text.
- **Naming rule in `fontaine-remote`.** Puts the rule next to the data and the sanitizer, and keeps
  it reachable from `fontaine-android` without depending on the TUI.
- **Model-facing text stays the node id.** The label is device-chosen text; putting it into the
  model's input would hand a paired device a free-form string inside a harness-authored marker.

## Decisions

## Documentation

- `docs/remote.md`: the prompt bullet says the transcript marks a device line `[remote <node>]`;
  change to the device's paired label (short node id when unknown, `label · id` when two paired
  devices share a label). Add one sentence near the attach/approval text that host notices name
  the device by its paired label while the audit log and ledger keep the node id.
- `CHANGELOG.md`: an entry for #804 under `## [Unreleased]` → `### Changed` → `#### TUI` (create the
  subject section if absent): host notices name a remote device by its paired label.

## Testing Strategy

Unit tests (all reachable with constructed inputs):

- `paired.rs`: `display_name` — unique label; unpaired node → short id; label that sanitizes to
  empty → short id; two devices with the same label → `label · short` for each; labels equal only
  after sanitizing count as shared.
- `protocol.rs`: `sanitize_label` strips control chars, caps at `MAX_LABEL_CHARS`, trims;
  `clean_label` still yields `"unnamed device"` for empty input (existing behavior pinned).
- `surface.rs`: `attached` / `detached` notices use the paired label from the store; a node not in
  the store gets its short id; the audit records keep the full node id (assert both).
- `app.rs`: a device-answered approval notice reads `… allowed once (Pixel 6a)`.
- `transcript.rs`: `remote_user` renders `[remote <name>]`.

No live service is involved; the existing `fontaine-remote/tests/loopback.rs` already covers the
handshake path that calls `paired`/`attached`.

## Open Questions
