# Remote Wire Model in fontaine-remote Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/938

## Overview

The device-side remote-control model is defined twice: the host's writer types in `fontaine-tui`
and a hand-written lenient reader copy in `fontaine-android`, kept in step only by a cross-crate
test. The client rules (how events change a local transcript, how a typed line is routed, message
ids, the refusal for older hosts, never sending "always allow") are written twice as well. This
plan moves the wire DTOs and those transport-level client rules into `fontaine-remote`, the
core-free crate both already depend on. `HostMsg::Event` and `ClientEvent::Event` then carry a
typed `RemoteEvent` instead of `serde_json::Value`. Android's copy of `chain` and its owner-only
`write_atomic` and device-key helpers move there too. This is groundwork for #904, which adds
form and panel view models to the same stream.

## Current State

- **Transport.** `fontaine-remote/src/protocol.rs:252` `HostMsg::Event { epoch, seq, event:
  serde_json::Value }`, and `client.rs:146` `ClientEvent::Event` likewise. `hub.rs:270`
  `Hub::publish(event: Value)` replaces an over-cap frame with `json!({"kind":"oversized"})`.
  `link.rs:171` matches that sentinel with `event["kind"] == "oversized"`. Hub and loopback tests
  publish arbitrary JSON (`json!({"n": i})`).
- **Writer types** (`fontaine-tui/src/remote/event.rs`, all `pub(crate)`): `AgentSummary`,
  `SkillSummary`, `Status` (with `Status::of(&App)`), `Dialog`, `RemoteEvent`, `Snapshot`, plus
  `MirrorTracker` (the diff), `capped`/`FIELD_CAP`. The entries are the TUI's own
  `transcript::Entry`/`ToolStatus`/`ToolOutput` (`transcript.rs:30-110`), which are serde
  externally tagged. `Status.todos` is the SDK's `TodoItem`. `Dialog` uses the SDK's
  `DiffPreview` (`core/preview.rs:28-53`) and `ask_user::Question`. `Question`/`QuestionOption`
  are `deny_unknown_fields`; the `DiffPreview` types have no field defaults and `DiffKind` has no
  unknown variant. `Notice` uses `core::notice::Severity`.
- **Reader types** (`fontaine-android/src/model.rs`): a lenient copy. `Entry` is decoded through a
  `Value` so an unknown kind becomes `Entry::Other(kind)`. `ToolStatus` has `Unknown`. `Dialog`
  and `RemoteEvent` have `#[serde(other)] Unknown`. Every struct is `#[serde(default)]`. The
  simplified `Entry` drops `id`, `ordinal`, `diff`, `clipped`, `exit_code`, keeps `output` as
  `Option<String>`, `Notice.warning: bool`, and for streaming reasoning shows `live`.
- **Contract test.** `event.rs` `the_android_mirror_decodes_what_the_host_publishes` serializes host
  output and decodes it with `fontaine_android::model`. It also checks every cycle mode against
  `fontaine_android::app::MODE_LABELS`. `fontaine-tui` dev-depends on `fontaine-android` for this,
  and for `the_device_command_picker_is_exactly_what_the_host_offers`
  (`fontaine_android::commands::DEVICE_COMMANDS`).
- **TUI attach client** (`fontaine-tui/src/remote/client_ui.rs`): `apply_event`/`apply_snapshot`
  (lines 70-136) route events to `Transcript::mirror_set/append/truncate` (`transcript.rs:794-860`)
  by agent. `RemoteClientUi::message_id` (`c-<uuid8>-n`) and `line` (lines 398-458) route a line to
  `Line`, `Slash` or `Prompt` on `lines`, with `OLD_HOST_SHELL` (line 37). `take_answer`
  (lines 327-347) maps an answer to a label and turns `AllowAlways` into `deny`. The attach loop
  (lines 637-648) fails the attach on an event or snapshot it cannot decode.
- **Android** (`fontaine-android/src/app.rs`): `Mirror` (line 153, `impl` at 840) holds
  `entries`/`entries_by_agent`, `apply` (1095-1135) does the same routing over plain `Vec<Entry>`,
  `message_id` (`a-<hex8>-n`, 872), `send_prompt` (881-930) the same routing plus Android-only
  checks (reconnecting, `MAX_MESSAGE_BYTES`, subagent view `MAIN_ONLY`), `OLD_HOST_SHELL` (26),
  `MODE_LABELS`/`mode_label` (30-43), `ALWAYS` (62) used by `answer_approval` (990-1008) and the
  dialog view (1256). An event that does not decode becomes a notice.
- **Choice vocabulary.** The host's labels are `approval::Choice::label`
  (`fontaine-tui/src/approval.rs:40-47`). The device side repeats `"allow session"`
  (`client_ui.rs:265`) and `"always allow"` (Android).
- **Helpers.** `fontaine-android/src/error_chain.rs` is a copy of `fontaine_sdk::error_chain::chain`.
  `fontaine-android/src/store.rs:101-122` `write_atomic` (0600 on Unix, no Windows ACL) and
  `device_key` (124-138). `fontaine-tui/src/remote/store.rs:58-75` `key_at` uses the SDK's
  `owner_only::write_atomic` (Windows DACL, link-aware) and `ensure_dir`.
- **Record.** `tasks/fontaine_harness_plan.md` describes `fontaine-remote` as "core-free, no file
  I/O" (workspace layout, line 237), the dependency note at 257, and the 2026-11-18 (#710)
  decision that the app keeps its own lenient mirror (line 502).

## Design

### 1. The wire model: `fontaine_remote::mirror`

New module `fontaine-remote/src/mirror.rs` (re-exported at the crate root as needed) owns every
type in the event stream and snapshot.

- `Entry`, `ToolStatus`, `ToolOutput`, `Severity`: the full TUI shape, with the same variant and
  field names, so the JSON is byte-identical to what hosts send today. `Entry` gains
  `Other(String)`, a kind this build does not know. `ToolStatus` gains `Unknown`, and `Severity`
  is `#[serde(rename_all = "snake_case")]` like the SDK's and gains `#[serde(other)] Unknown`.
  - `Serialize` is derived (externally tagged), exactly as the TUI's derive serializes now.
  - `Deserialize` for `Entry` and `ToolStatus` is hand-written through `serde_json::Value`, as
    Android does today. An unknown kind is `Other(kind)` and an unknown status is `Unknown`. Every
    missing field takes its default (`""`, `false`, `0`, `None`), and a missing `status` is
    `ToolStatus::Unknown`.
  - A helper `Entry::shown_reasoning(&self) -> Option<&str>` returns `live` while streaming and
    `text` otherwise. This is the rule both renderers follow.
- `DiffPreview`, `DiffLine` (with `old_no`/`new_no`), `DiffKind` (`#[serde(other)] Unknown`),
  `Question` (`multiSelect` rename with the `multi_select` alias), `QuestionOption`, `TodoItem`, and
  `TodoStatus` (`snake_case`, `#[serde(other)] Unknown`). These are lenient copies of the SDK
  shapes: `#[serde(default)]`, with no `deny_unknown_fields`.
- `AgentSummary`, `SkillSummary`, `Status`, `Dialog`, `RemoteEvent`, `Snapshot` move from
  `event.rs`. `Status` is the TUI's superset (`effort`, `afk_stopped`, `guardian_off` included)
  with `#[serde(default)]` on the struct. `Dialog` and `RemoteEvent` keep their tags
  (`dialog`/`kind`, `snake_case`) and gain `#[serde(other)] Unknown`.
  - These types take Android's leniency, so a host that omits a field never forces a reconnect:
    struct-level `#[serde(default)]` (deriving `Default`) on `AgentSummary`, `SkillSummary` and
    `Snapshot`; per-field `#[serde(default)]` on every `Dialog` variant field except `id`; and
    defaults on `RemoteEvent::Append.streaming` and `RemoteEvent::Dialog.dialog`. The writer
    side keeps its `skip_serializing_if` attributes.
- `RemoteEvent::Oversized` serializes as `{"kind":"oversized"}`, the hub's existing stand-in, so
  the sentinel becomes a typed variant.
- `Snapshot::parse(&str)` stays a convenience.

Transport changes:

- `HostMsg::Event { epoch, seq, event: RemoteEvent }`, and
  `ClientEvent::Event { epoch, seq, event: RemoteEvent }`.
- `Hub::publish(&self, event: RemoteEvent)`. The over-cap fallback publishes
  `RemoteEvent::Oversized`.
- `link.rs` matches `HostMsg::Event { event: RemoteEvent::Oversized, .. }`.
- Frame decoding cannot regress into dropping the connection on a newer host's event, because
  `RemoteEvent`, `Dialog` and `Entry` all absorb unknown kinds. An event of a known kind can
  still fail to decode (such as `set` without `at`), and that now fails the whole host frame.
  `next_frame` runs on the reader task, which cannot see `progress`, so it returns a distinct
  `Frame::Undecodable(AttachError)` when the `HostMsg` JSON decode fails; I/O losses and bad
  frames (`TooLarge`, `Timeout`) stay `Frame::Lost`. `spawn_reader` treats `Undecodable` as a
  last frame, as it does `Lost`, and `pump_frames` clears `progress.epoch` and
  `progress.last_seq` for that variant only, then returns `Ended::Lost`, as it does for the
  oversized stand-in. `first_reply` in `client.rs` treats it like `Frame::Lost`. I/O losses and
  bad frames keep progress: a replayed frame is never over the cap, because `Hub::publish` swaps
  an over-cap frame for the stand-in, and a timeout is a stall. Android connects through
  `Controller`, whose `run_session` seeds `progress` from the stored resume point and writes it
  back only when `epoch` and `last_seq` are both `Some`. So `run_session` calls
  `inner.resume.forget(&session)` (`ResumePoints::forget` exists) when the link ends with either
  cleared; otherwise the stale entry makes the next handshake send `Auth::Resume` and the hub
  replays the same frame. This also closes the same gap in the existing oversized path.
- The snapshot stays `state: String`, because the host already splits it into parts
  (`split_snapshot`) and the client reassembles them; each client parses the joined text with
  `Snapshot::parse`.

### 2. The client mirror: shared event application

Also in `mirror.rs`:

```rust
/// Where a device keeps the transcripts it mirrors. Positions are the host's.
pub trait TranscriptSink {
    fn set(&mut self, agent: Option<&str>, at: usize, entry: Entry);
    fn append(&mut self, agent: Option<&str>, at: usize, text: &str, streaming: bool);
    /// Whether anything was removed.
    fn truncate(&mut self, agent: Option<&str>, len: usize) -> bool;
    /// The host dropped this agent's transcript; a view on it returns to main.
    fn agent_gone(&mut self, agent: &str);
    /// Drops every agent transcript `keep` refuses (a snapshot replaced the state).
    fn retain_agents(&mut self, keep: &dyn Fn(&str) -> bool);
}

pub enum Applied {
    Transcript,
    /// The main transcript was truncated to zero and entries were cut: the host cleared it.
    Cleared,
    Status(Box<Status>),
    Dialog(Option<Dialog>),
    /// `Unknown` (a newer host) or `Oversized` (never delivered; the link drops the connection).
    Ignored,
}

pub fn apply_event(sink: &mut impl TranscriptSink, event: RemoteEvent) -> Applied;
/// Replaces every transcript with the snapshot's; returns its status and dialog.
pub fn apply_snapshot(sink: &mut impl TranscriptSink, snapshot: Snapshot)
    -> (Option<Status>, Option<Dialog>);
```

`Transcripts { main: Vec<Entry>, agents: BTreeMap<String, Vec<Entry>> }` is the plain model, and
it implements the sink:

- `set` replaces at `at < len`, pushes at `at == len`, and ignores anything further. The
  past-the-end rule belongs to `Transcripts`; the TUI adapter keeps `mirror_set`'s own position
  handling.
- `append` extends an `Assistant` (text).
- `truncate` cuts and reports whether anything went.
- An agent transcript starts empty the first time the host names it.

Android uses `Transcripts` directly. The TUI implements `TranscriptSink` on an adapter over its
`App`, built on the existing `mirror_set/append/truncate`. `agent_gone` also calls
`app.view(None)` when that agent is on screen, and `retain_agents` covers the snapshot's agent
pruning, calling `app.view(None)` too when the agent on screen is dropped.
`client_ui::apply_event(&mut App, RemoteEvent) -> Option<Option<Dialog>>` and
`client_ui::apply_snapshot(&mut App, Snapshot) -> Option<Dialog>` stay as `pub(crate)` wrappers
with today's signatures. Each runs the shared function through the adapter, then maps the result
onto `App`: `Applied::Cleared` sets `app.reprint = true`, `Applied::Status` calls `apply_status`,
and the dialog is returned. The snapshot wrapper sets `app.reprint = true` and applies the
returned status. `RemoteClientUi` and the `event.rs`/`client_ui.rs` tests call these wrappers.

### 3. The client rules: `fontaine_remote::device`

New module `fontaine-remote/src/device.rs`:

- `ALLOW_ONCE`, `ALLOW_SESSION`, `ALWAYS_ALLOW`, `DENY`: the approval labels. The host's
  `approval::Choice::label` uses them, and so does the host's device-answer check, which matches
  through `Choice::label`. Both sides name the same strings.
- `OLD_HOST_SHELL` is the refusal text.
- `MODE_LABELS` and `mode_label(name)` hold the device labels for the host's settings names. A name
  the table does not hold shows as itself. They move from Android.
- `MessageIds::new(prefix)` produces `<prefix>-<hex8>-<n>`, with the tag from `fresh_key()`. The TUI
  uses prefix `c` and Android uses `a`, as today. `MessageIds::next()`.
- `route_line(text: &str, lines: bool, id: String) -> Option<ClientMsg>` takes a trimmed,
  non-empty line:
  - a `!` line to a host without `lines` is `None`, the old-host shell refusal, which each caller
    shows as `device::OLD_HOST_SHELL`;
  - a host with `lines` gets `Line`;
  - otherwise a `/` line is `Slash` and anything else is `Prompt`.
- `approval_answer(id, choice, feedback, offered: &[String]) -> Option<ClientMsg>` returns `None`
  for `ALWAYS_ALLOW` (any case) or a choice the dialog did not offer. Blank feedback becomes `None`.
- `device_choices(choices) -> impl Iterator<Item = &str>` returns the offered labels without
  `ALWAYS_ALLOW`.

Each UI keeps its own local commands and rendering:

- **TUI:** `/detach`, `/vim`, `/copy`, `HOST_SIDE`, the Shift+Tab `next_mode`, and the
  question-answer rules.
- **Android:** the size limit, `MAIN_ONLY` for a subagent view, and the reconnecting gate.

### 4. Helpers

- `fontaine_remote::error_chain::chain`, moved from Android with its tests. Android imports it.
  The SDK keeps its own: `fontaine-remote` does not depend on the SDK, and the SDK does not depend
  on `fontaine-remote`.
- `fontaine_remote::fs`:
  - `write_atomic_owner_only(path, bytes)`, Android's `write_atomic` unchanged. It is owner-only
    on Unix only (0600); a caller that needs a Windows ACL passes its own writer, as the TUI
    does. Its doc comment must say so.
  - `device_key_at(path, write: impl FnOnce(&Path, &[u8]) -> io::Result<()>) -> io::Result<[u8; 32]>`:
    it reads the key and creates a fresh one through `write` only when the read fails with
    `NotFound`, as Android's store does today. A file of the wrong length is `InvalidData`, never
    a new identity.
  - Android passes `write_atomic_owner_only`. The TUI keeps the SDK's `owner_only::write_atomic`
    (Windows DACL) and its own `ensure_dir`, and passes them as `write`. The rule moves; the
    platform-specific write stays where it is stronger.
  - The crate still does no file I/O of its own. These act only on a path a caller hands them.

### 5. The TUI host and attach client

- `remote/event.rs` keeps `MirrorTracker`, `Status::of` (it becomes a free function
  `status_of(&App) -> Status`, because `Status` is now foreign), `summarize_agents`, and the
  capping.
- It gains `to_wire(&transcript::Entry) -> mirror::Entry` and the SDK-to-wire conversions for
  `DiffPreview`, `Question` and `TodoItem`.
- The tracker compares and stores wire entries, so it is unchanged apart from types. Its `Append`
  check matches `mirror::Entry::Assistant`.
- `capped` works on the wire entry.
- `client_ui.rs` adds `from_wire(mirror::Entry) -> transcript::Entry` and wire-to-SDK conversions:
  - `Other(kind)` becomes a warning `Notice` that names the kind, in the host's position, so later
    positions still line up.
  - `ToolStatus::Unknown` becomes `Interrupted`.
  - `Severity::Unknown` becomes `Info`.
  - `DiffKind::Unknown` becomes `Context`.
  - `TodoStatus::Unknown` becomes `Pending`.
  - `Dialog::Unknown` is treated like `HostOnly { what: "a prompt" }`.
- It uses `apply_event`/`apply_snapshot`, `MessageIds`, `route_line` and `approval_answer`.
  `AllowAlways` and `AllowUpdated` still fall back to sending `deny`, as today.
  `offered` is the `choices` of `self.shown`'s `Dialog::Approval`, and a `None` from
  `approval_answer` reopens the dialog, as an unsent pick does today.
- The sink adapter stays private to `client_ui.rs`; the `event.rs` tests that drive the apply
  functions keep calling the `client_ui` wrappers (see §2).
- The attach loop stops failing on an event it cannot decode: `ClientEvent::Event` is typed, and
  an undecodable host frame ends the link as `Lost` (see §1). The snapshot path still fails the
  attach when `Snapshot::parse` errors.
- `ui/remote.rs:1013` publishes each owned event.
- `remote/mod.rs` re-exports `AgentSummary`, `SkillSummary` and `Dialog` from
  `fontaine_remote::mirror` for `App`'s fields, `commands::skill_summaries` and `app.rs`.

### 6. Android

- `model.rs` is deleted. Imports move to `fontaine_remote::mirror`, and `model.rs`'s
  lenient-decoding tests move to `fontaine-remote`.
- `Mirror`:
  - holds `transcripts: Transcripts`, `status`, `dialog` and `ids: MessageIds`;
  - `apply` becomes `apply_event` plus handling of `Applied::Status`/`Dialog`;
  - snapshot handling uses `apply_snapshot`;
  - `Mirror::apply` takes the `AgentGone` agent's name before calling `apply_event` and clears
    `viewing` afterwards when it matches;
  - `send_prompt` keeps its Android-only checks and then calls `route_line` (or builds
    `AgentMessage` for a subagent view);
  - `answer_approval` calls `approval_answer`, and the dialog view uses `device_choices`.
- Renderers adapt to the full entry:
  - `output.as_ref().map(|o| o.text.as_str())`;
  - `severity == Severity::Warning` for `warning`;
  - `shown_reasoning()` for reasoning;
  - `TodoStatus` for the todo glyphs in `ui/overlays.rs`.
- `error_chain.rs` is deleted; `fontaine_remote::error_chain::chain` replaces it. `store.rs` uses
  `fontaine_remote::fs`.

## Implementation Steps

1. **fontaine-remote wire model.** Add `mirror.rs` with the DTOs, the lenient `Deserialize`s,
   `Transcripts`, `TranscriptSink`, `apply_event`, `apply_snapshot` and `Applied`. Type
   `HostMsg::Event`, `ClientEvent::Event` and `Hub::publish`, and add `RemoteEvent::Oversized`.
   Update `link.rs`, `hub.rs` tests and `tests/loopback.rs` to publish real events (for example
   `RemoteEvent::Truncate { len: n, agent: None }`). Move Android's `model.rs` tests here; the
   moved todo assertion becomes `TodoStatus::InProgress`. In `link.rs`, add `Frame::Undecodable` for a failed
   `HostMsg` decode: `spawn_reader` ends on it, `pump_frames` clears `progress.epoch` and
   `progress.last_seq` for it only and returns `Ended::Lost`. In `client.rs`, `first_reply`
   treats it like `Frame::Lost`. In
   `fontaine-remote/src/controller.rs`, `run_session` forgets the session's resume point when
   the link ends with `epoch` or `last_seq` cleared.
2. **fontaine-remote rules and helpers.** Add `device.rs`, `error_chain.rs` and `fs.rs` with
   tests. Add `tempfile` as a dev-dependency. Re-export from `lib.rs`.
3. **TUI host.** In `remote/event.rs`, delete the moved types and add `to_wire`, `status_of` and
   the SDK conversions. Update `MirrorTracker`, `capped`, `ui/remote.rs`, `app.rs`
   (`device_dialog`, `agent_summaries`, `device_skills`), `approval.rs` (`Choice::label` from the
   constants), `commands.rs` and `remote/mod.rs`.
4. **TUI attach client.** In `remote/client_ui.rs`, add `from_wire`, the `App` sink adapter, the
   `apply_*` wrappers over the shared functions, `MessageIds`, `route_line` and `approval_answer`. Drop the local
   `OLD_HOST_SHELL`. Update `rust/fontaine-tui/tests/remote.rs`: `dialog_of` and the truncate check
   become `RemoteEvent::Dialog { dialog: Some(..) }` / `RemoteEvent::Truncate { len: 0, .. }`
   patterns. Remove `uuid.workspace = true` from `rust/fontaine-tui/Cargo.toml`: its only use,
   the session tag in `client_ui.rs`, is replaced by `MessageIds`.
   `remote/store.rs` uses `fs::device_key_at` with `owner_only::write_atomic`. `install` and
   `take_answer` use `device::ALLOW_SESSION`/`ALLOW_ONCE`/`DENY` instead of string literals.
5. **Android.** Delete `model.rs` and `error_chain.rs`. Update `app.rs`, `live.rs`, `select.rs`,
   `commands.rs`, `ui/*`, `android/*` and `store.rs` as described in Design §6, and adapt the
   tests and fixtures (`fixtures::event` decodes its JSON into a `RemoteEvent`).
6. **Tests across crates.** Replace `the_android_mirror_decodes_what_the_host_publishes` with the
   wire-compat and coverage tests below. Keep the `fontaine-android` dev-dependency only for the
   command-picker test.
7. **Record and docs.** See Documentation.

## Files to Modify

- `rust/fontaine-remote/src/{mirror.rs (new), device.rs (new), error_chain.rs (new), fs.rs (new), lib.rs, protocol.rs, client.rs, controller.rs, hub.rs, link.rs}`,
  `rust/fontaine-remote/tests/loopback.rs`, `rust/fontaine-remote/Cargo.toml`
- `rust/fontaine-tui/src/remote/{event.rs, client_ui.rs, mod.rs, store.rs}`, `src/ui/remote.rs`,
  `src/app.rs`, `src/approval.rs`, `src/commands.rs`, `tests/remote.rs`, `rust/fontaine-tui/Cargo.toml` (remove `uuid`)
- `rust/fontaine-android/src/{model.rs (deleted), error_chain.rs (deleted), lib.rs, app.rs, live.rs, select.rs, commands.rs, store.rs, ui/*.rs, android/*.rs}`
- `tasks/fontaine_harness_plan.md`, `docs/remote.md` where it describes this, `CHANGELOG.md`

## Trade-offs

- **The full shape, rather than Android's reduced one.** The TUI client rebuilds its transcript
  from the wire, so dropping `ordinal`, `diff` or `clipped` would break its rendering parity.
  Android ignores what it does not draw.
- **Hand-written `Deserialize` for `Entry`/`ToolStatus`.** An externally tagged enum cannot absorb
  an unknown variant that carries data with `#[serde(other)]`.
- **A `TranscriptSink` trait, rather than making the TUI keep a plain `Transcripts` beside its
  `Transcript`.** A second copy would double the memory and the places where the two could
  diverge. The TUI's transcript has follow-up bookkeeping that a plain vector cannot express.

## Decisions

- AFK: `fontaine-remote` keeps "no file I/O of its own". The new `fs` helpers act only on a path a
  caller hands them, and the plan's workspace-layout line is amended to say so. Reason: the issue
  asks for the helpers there, and this is the reading that keeps the crate's stated boundary.
- AFK: The TUI attach client becomes lenient like Android. An unknown entry kind becomes a warning
  notice at the host's position, an unknown event is ignored, and an unknown dialog waits on the
  host. Before, it failed the whole attach. Reason: the issue asks for one lenient model, and a
  typed `HostMsg::Event` that failed on an unknown kind would drop the connection for both clients.
- AFK: An undecodable host frame clears the resume point, so the reconnect gets a snapshot instead
  of replaying the frame forever; Android's per-event "update skipped" notice gives way to that
  resync.
- AFK: Only a host frame whose JSON fails to decode (`Frame::Undecodable`) clears the resume
  point; I/O losses, stalls and over-cap frames keep it. Reason: the narrowest signal that ends the
  replay loop without turning every network blip into a full snapshot.
- AFK: The TUI keeps sending `deny` for an answer it cannot map (`AllowAlways`/`AllowUpdated`).
  Android keeps sending nothing for an un-offered choice. Only the "never send always allow" check
  and the label strings are shared, which is the conservative reading that changes neither
  client's visible behavior.
- Implementation: `ClientEvent`, the link's `Frame` and `mirror::Applied` carry `#[allow(clippy::large_enum_variant)]` with a reason, because the typed `RemoteEvent`/`Dialog` makes one variant large and boxing would change every pattern the plan specifies.
- Implementation: `device_choices` takes `&[String]` rather than a generic iterator, and `route_line` returns `None` only for a `!` line to a host without `lines`; the Android `send_prompt` draws its message id before that refusal, which burns one id and changes nothing visible.
- Implementation: the Windows cross-check clippy could not run here (no `x86_64-w64-mingw32-gcc` for `aws-lc-sys`), and the whole-workspace `cargo test` exceeds the 10-minute tool limit in one call, so the unchanged crates were run in a chunk that stopped at the limit with 60 test binaries green and none failing; `fontaine-remote`, `fontaine-tui`, `fontaine-android` and `fontaine --test remote_cmd` ran to completion.

## Documentation

- `tasks/fontaine_harness_plan.md`:
  - Amend the workspace-layout lines for `fontaine-remote` (it owns the device wire model and
    client rules, and does no file I/O of its own) and `fontaine-android` (no `model` module).
  - Amend the dependency note: `fontaine-tui` dev-depends on `fontaine-android` only for the
    command-picker test.
  - Add a dated Decisions line at the end of the `### TUI` subsection of `## Decisions`, where the
    later remote wire decisions sit, that supersedes the 2026-11-18 (#710) lenient-mirror line:
    "the wire DTOs live in `fontaine-remote::mirror`; both clients use them."
  - Prefix the 2026-11-18 (#710) lenient-mirror line in `### Build and release` with
    "(Superseded by the <landing date> (#938) line in `### TUI`.)".
  - Annotate the 2026-12-06 (#274) Decisions line about the `undecodable snapshot` when an older
    build reads an `/expand` card (around line 1491) with "(No longer applies since <landing date>
    (#938): an unknown entry kind decodes as `Other`.)".
- `rust/fontaine-remote/src/lib.rs` crate doc (says the host does all file I/O itself): reword like
  the workspace-layout line (no file I/O of its own; the `fs` helpers act only on a path the
  caller hands them) and say the crate owns the device wire model and client rules.
- `CHANGELOG.md`, `[Unreleased]` → `### Changed`, citing #938: an attached terminal shows an
  unknown entry kind from a newer host as a notice instead of failing the attach, and the device
  wire model moved into `fontaine-remote`.
- `docs/android.md:215` stays true. `docs/remote.md`: one sentence in its Limits section that
  an attached terminal shows an entry kind from a newer host as a notice instead of disconnecting.

## Testing Strategy

All unit tests run against constructed values, with no network.

- **fontaine-remote `mirror`** (moved from Android `model.rs`, plus new):
  - an unknown entry kind becomes `Other` while the rest decode;
  - unknown events and dialogs become `Unknown`;
  - an unknown tool status becomes `Unknown`, and an unknown diff or todo kind becomes `Unknown`;
  - an unknown severity becomes `Unknown`;
  - missing fields default (a tool without `call`, a status without `modes`, `skills`, `session`,
    `lines` or `agents`, a snapshot without `agent_entries`);
  - `{"kind":"oversized"}` round-trips as `Oversized`;
  - `Transcripts` under `apply_event`:
    - set in range, at the end, and past the end (ignored);
    - append to assistant;
    - `truncate` reports a cut, and a main truncate to zero that cut entries is `Cleared`, while
      an agent's or an empty one is not;
    - `agent_gone`;
    - an agent transcript is created on first mention;
  - `apply_snapshot` drops agents absent from the snapshot.
- **fontaine-remote `device`:**
  - `route_line`: a `!` line without `lines` is `None` (the `OLD_HOST_SHELL` refusal); with `lines`,
    every line is `Line`; without it, `/x` is `Slash` and text is `Prompt`;
  - `approval_answer` refuses `always allow` in any case and un-offered choices, and blank feedback
    becomes `None`;
  - `device_choices` filters `always allow`;
  - two `MessageIds` ids differ, and they carry their prefix;
  - `mode_label` of an unknown name is the name itself.
- **fontaine-remote `fs`/`error_chain`:** Android's three device-key tests stay in
  `rust/fontaine-android/src/store.rs`, where they now run through `fs::device_key_at`. New
  `fs.rs` tests cover only what Android does not: `write` is not called when the file exists or
  has the wrong length, and a read error other than `NotFound` is returned as is.
  `chain`'s tests move.
- **fontaine-remote transport:** the `link.rs` keepalive test and the hub tests use typed events.
  A new `link.rs` unit test first delivers a valid event (so `progress.epoch` and `last_seq`
  are `Some`), then a frame holding a malformed `set` event (no `at`), and checks that the pump
  ends as `Lost` with both fields `None`. A companion check closes the stream (an ordinary I/O
  loss) and asserts `progress` keeps both fields.
  A new loopback test in `rust/fontaine-remote/tests/loopback.rs`, modelled on
  `a_controller_that_comes_back_on_a_new_port_is_redialed_and_resumes_from_the_ring`:
  1. bind, then send a snapshot and publish event 1;
  2. drop the first controller, so the shared `ResumePoints` stores `(epoch, 1)`;
  3. start a second controller on the same `ResumePoints`;
  4. publish a `RemoteEvent::Set` whose text exceeds `HOST_FRAME_CAP`, so the hub sends the
     `Oversized` stand-in, which ends the link with cleared progress;
  5. after the host's dialer redials, call `serve_snapshot(&host, ..)`, then assert the
     controller receives a `ClientEvent::Snapshot`. Without `forget` it would replay the
     stand-in forever.
  A new hub test publishes a `RemoteEvent::Set` whose entry text exceeds
  `HOST_FRAME_CAP` and checks that the published frame decodes to `RemoteEvent::Oversized`.
  `tests/loopback.rs` keeps its sequence and replay checks with typed
  events.
- **fontaine-tui:**
  - **Wire compatibility** (new; silent-failure class: an older peer would mis-decode). For one
    entry of every `transcript::Entry` variant, and every `ToolStatus`,
    `serde_json::to_value(&entry) == serde_json::to_value(to_wire(&entry))`. The same holds per SDK
    type: `to_value(&sdk_preview) == to_value(to_wire(&sdk_preview))` for a preview covering every
    `DiffKind` and `old_no`/`new_no`, and likewise for `Question`/`QuestionOption` (including
    `multiSelect`) and for `TodoItem` with every `TodoStatus`. This replaces the cross-crate contract and pins byte compatibility with builds on
    either side of this change.
  - **Lossless round trip:** `from_wire(to_wire(e)) == e` for every variant.
  - The existing `a_device_built_only_from_events_renders_the_host_transcript`, agent, snapshot,
    clear and status tests keep calling the `client_ui::apply_*` wrappers and asserting on
    `app.reprint` and the applied status.
  - `rust/fontaine-tui/tests/remote.rs` matches `RemoteEvent::Dialog { dialog: Some(..) }` and
    `RemoteEvent::Truncate { len: 0, .. }` instead of indexing the event as JSON.
  - The mode-label check moves to `fontaine_remote::device::mode_label`: every `cycle_modes()`
    name has an entry in `MODE_LABELS`.
  - `client_ui` tests: an `Other` entry lands as a notice at its position and a later `Set` still
    addresses the right entry; an `Unknown` dialog shows the host-waiting line; a snapshot that
    drops the viewed agent returns the view to main. The existing line-routing and approval
    tests keep passing.
  - `approval.rs`: `Choice::label` equals the `device` constants.
- **fontaine-android:** the existing `app.rs`, `live.rs`, `select.rs` and `ui/tests.rs` tests,
  adapted to the full entry shape. They are the coverage for Android's use of the shared rules
  (`message_ids_differ`, old-host shell refusal, always-allow refusal, agent routing).
- **Workspace gates:**
  - from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
    `cargo test`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`;
  - the Windows cross-check
    `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`,
    because `fs.rs` has `cfg(unix)` code.

## Open Questions

None. The decisions above settle the choices that the issue leaves open.
