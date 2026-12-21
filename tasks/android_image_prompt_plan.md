# Android Image Prompt Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1046

## Overview

A device attached over the remote link can only send text. The terminal UI already attaches images
to a message (clipboard paste) and the core sends them as image parts. This plan lets the Android
app pick images from the phone, show them as removable thumbnails in the composer, and send them
with a message; the host receives them, saves them in the session scratch directory, and runs the
message as a prompt with image attachments, exactly as a TUI message with pasted images runs.

## Current State

**Wire** (`rust/fontaine-remote/src/protocol.rs`):
- `ClientMsg::Prompt { message_id, text }` (:179) is text only. `MAX_MESSAGE_BYTES` = 8 KiB (:19),
  `CLIENT_FRAME_CAP` = 64 KiB (:63): the host reads every device frame against that cap
  (`server.rs:578`), and an over-cap frame or an unknown variant closes the connection
  (`Wire::Bad` → `Close::Reject`, `server.rs:702`). `FRAME_TIMEOUT` (10 s) bounds each frame body.
- Device messages are prechecked (`server.rs::precheck`, :594) and handed to
  `HostSession::client_message` (`session.rs:62`), which returns `Handled`; `tell` turns
  `Handled::Rejected` into `HostMsg::PromptRejected { message_id, reason }`.
- Host capabilities reach devices as `Status` flags (`mirror.rs:310`): `lines: bool` gates
  `ClientMsg::Line`, `modes` gates `SetMode`; `Status` is `#[serde(default)]` so an older host decodes
  as "unsupported".
- Base64 is available in `fontaine-remote` through `data-encoding`.

**Host** (`rust/fontaine-tui`):
- `RemoteSurface` (`remote/surface.rs:526`) queues a device prompt as
  `Queued::Message(text)` through `Steering::queue_remote` (cap `MAX_REMOTE_QUEUED` = 16,
  `fontaine-sdk/src/core/steering.rs:24`).
- `Queued` (`steering.rs:29`) has `Message`, `Skill`, `Command`, `Shell`; only `Message` is a
  deliverable head that mid-turn steering flattens into tool-result text (`deliverable_head`,
  :127).
- At idle or end of turn a remote entry becomes `Submission::Remote(RemoteLine)`
  (`ui/turn.rs:88-113`); `RemoteLine::into_submission` maps the entry to a `Submission`.
- `Submission::Attached { text, attachments: Vec<PendingAttachment> }` (`ui/turn.rs:69`) is what a
  TUI message with pasted images becomes; `converse_loop` (:888) shows the user line (prefixed
  `[remote <device>]` when `current_remote` is set), reads each file with `into_attachment` (:175,
  re-checks regular file and `MAX_ATTACHMENT_BYTES` = 5 MiB), shows
  `[image attached: <label> · <size>]` via `transcript.attached`, and runs the turn with the files.
- `PendingAttachment { label, path, media: PendingMedia::Image(ImageMediaType) | Pdf, size }`
  (`input.rs:104`) keeps the bytes on disk until send; clipboard images are saved as
  `scratch/pasted-<millis>.<ext>` after `ImageMediaType::sniff` (`clipboard.rs:262-275`).
- The transcript's attachment line is already mirrored to devices as `mirror::Entry::Attachment`
  (`remote/event.rs:251`) and rendered by the app (`fontaine-android/src/select.rs:155`).
- The host publishes `lines: true` in `remote/event.rs:336`.

**Android** (`rust/fontaine-android`):
- Composer: `ui/overlays.rs:318-361` (slash suggestions, `field_frame`, round "Send" button →
  `Tap::SubmitField`); `state.composer_h` records its height.
- Reducer: `input.rs` (`Tap` :17, `Effect` :64, `Input::tap` submit :158-172, keyboard submit in
  `after_events` :249-278, which submits only a non-empty field).
- `Mirror::send_prompt` (`mirror.rs:101-133`) trims, enforces 8 KiB, routes through
  `device::route_line` and returns one `Action::Send(ClientMsg)`.
- Java: one `FontaineActivity extends NativeActivity` (`java/dev/fontaine/remote/`), no AndroidX,
  no `onActivityResult`. Java → Rust calls go through `#[no_mangle]` JNI functions that store into a
  static pending slot drained each frame (`android/ime_bridge.rs`); `build-apk.sh` checks the JNI
  exports with `llvm-nm`.
- Textures: `DrawList::add_image_quad` (`ui/imgui.rs:439`); the camera preview uploads a `GL_R8`
  texture (`android/mod.rs:323-412`) and is dropped with the surface.
- No Rust image decode crate is in the lockfile.
- An activity `Pause` stops the controller (`android/mod.rs:1119`); `Resume` restarts it.

## Design

### Wire protocol (`fontaine-remote`)

Images travel as chunks that each fit the existing 64 KiB device frame cap, so the host's
read-before-allocate bound is unchanged, followed by the message that names them.

New constants in `protocol.rs`:

```rust
/// Largest image a device may send, in bytes: what a provider accepts in one part.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// Most images one message may carry.
pub const MAX_IMAGES: usize = 4;
/// Raw bytes in one `ImagePart`: base64 plus the JSON envelope stays under `CLIENT_FRAME_CAP`.
pub const IMAGE_CHUNK_BYTES: usize = 32 * 1024;
```

New `ClientMsg` variants (flat, `snake_case` tags as the others):

```rust
/// One slice of one image of the message `message_id`, in order.
ImagePart { message_id: String, image: u8, offset: u32, total: u32, data: String /* base64 */ },
/// A plain message carrying the images its parts uploaded. Like `Prompt`, the text is never
/// read as a command; it may be empty.
ImagePrompt { message_id: String, text: String, images: u8 },
```

`Status` gains a plain `pub images: bool` field (the struct is already `#[serde(default)]`) — "the host takes `ImagePart`/`ImagePrompt`".
A device sends the new variants only when it is set, because an older host closes the connection
on an unknown variant (the `lines` precedent).

Helper in `fontaine-remote::device`, used by the app and tests:

```rust
/// The frames that send `text` with `images`: every part in order, then the prompt.
pub fn image_prompt(message_id: String, text: &str, images: &[Vec<u8>]) -> Vec<ClientMsg>
```

### Host assembly (`fontaine-remote/src/server.rs`)

The per-connection `run` loop owns one `Upload` (at most one message's images in flight per
connection). `run` handles `ImagePart`/`ImagePrompt` itself before calling `dispatch` (whose `_ => {}`
arm and `precheck`'s `_ => None` would otherwise let them through); `RemoteSurface::client_message`,
which has no wildcard, lists them with `Hello`/`Ping`/`Bye` as unreachable/silent:

```rust
struct Upload { message_id: String, images: Vec<Vec<u8>>, totals: Vec<usize>, failed: Option<Reason> }
```

`ImagePart` rules (checked in `run`, not in `HostSession`):
- a valid id (non-empty, ≤ `MAX_MESSAGE_ID_BYTES`) else `Malformed`;
- a part for a new `message_id` replaces any open upload (a device that gave up on one);
- `image` must be the current image (continuing) or the next one at `offset == 0`, and
  `< MAX_IMAGES`; `offset` must equal the bytes received so far; `0 < total ≤ MAX_IMAGE_BYTES`
  and constant for that image; `data` must decode, be non-empty, at most `IMAGE_CHUNK_BYTES`, and
  not run past `total`. Any violation: `TooLarge` for the size rules, `Malformed` for the rest.
- The first failure is told once as `PromptRejected { message_id, reason }` and recorded in
  `failed`; later parts of that message are dropped silently, and its `ImagePrompt` gets no second
  reply.

`ImagePrompt` rules: id valid; `text.len() ≤ MAX_MESSAGE_BYTES`; `1 ≤ images ≤ MAX_IMAGES`; an
upload with that id exists, has exactly `images` images and each is complete; otherwise
`Malformed`. On success the upload is taken and passed to a new `HostSession` method:

```rust
/// A message with images from a device. Each image is the bytes as uploaded, unchecked.
fn image_prompt(&self, from: &Sender, label: &str, message_id: String, text: String,
                images: Vec<Vec<u8>>) -> Handled {
    // Default for a host that does not advertise `Status::images`.
    Handled::Rejected { message_id, reason: Reason::Malformed }
}
```

Parts on a dropped or paused connection are discarded with no reply: the upload dies with that
connection's `run`, and leftover parts never reach a new connection. The device learns of it from
its own link drop and keeps the images (Android app, below).

Memory: one connection buffers at most `MAX_IMAGES × MAX_IMAGE_BYTES` (20 MiB); the host writes
images to disk before queueing, so queued messages hold paths only.

### Queue entry (`fontaine-sdk/src/core/steering.rs`)

```rust
/// A file a queued message carries, saved where the host can read it at send time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedFile { pub label: String, pub path: PathBuf, pub mime: String, pub size: u64 }

pub enum Queued { …, Attached { text: String, files: Vec<QueuedFile> } }
```

`mime` is a `String` because `ImageMediaType` is not `Eq`. `raw()` returns `text` (history and input
restore). A new `Queued::display(&self) -> String` returns the text, plus ` [N image(s)]` for
`Attached` (just the suffix when the text is empty); `queued_entries()` fills `QueuedLine.raw` from
`display()` for the queue list (`ui/mod.rs:207-218`), and `take_announcement` quotes `display()`
instead of `raw()`. `deliverable_head` stays `Message`-only, so steering never flattens an
image message into tool-result text: it waits for the turn to end, as a TUI message with chips
does today. Every exhaustive `match` on `Queued` gets the new arm. The one in `remote/client_ui.rs`
(the attach client's own `Action::Queue` → line to send) is unreachable: the attach client refuses
attachments like its `Action::Submit` arm (`client_ui.rs:612-614`) and never maps `Attached` to a
text-only line.

### Host session (`fontaine-tui`)

- `RemoteSurface::image_prompt` reads the scratch directory from `self.state.scratch`
  (`SessionState`, `Option<PathBuf>`): closed surface → the existing notice; no scratch dir → `Handled::Notice` warning
  ("this session has no scratch directory for images"); each image is sniffed with
  `ImageMediaType::sniff` (PNG, JPEG, GIF, WebP) — none → `Rejected { Malformed }`; each is
  written as `scratch/remote-<millis>-<n>.<ext>` (write failure → `Notice` warning naming it,
  files already written are removed); then `queue_line` with
  `Queued::Attached { text, files }`; `queue_line` takes the byte size (text plus images) from its
  caller instead of `entry.raw().len()`, and `what` is e.g. "message with 2 images", so the audit
  line reads `message with 2 images <id> (<bytes> bytes) from <device> queued`.
  `InboxFull` deletes the files it wrote. Files of remote entries dropped without running
  (`drop_remote_entries`, `remote_clear`, `EndOfTurn::Closed`) stay in scratch until the session
  ends, when the scratch directory is removed.
- `RemoteLine::into_submission` maps `Queued::Attached` to `Submission::Attached`, converting each
  `QueuedFile` to `PendingAttachment` (`ImageMediaType::from_mime_type` returns `Option`; `None` is an
  invariant violation, since the host wrote the MIME from the sniff, so `expect`). The rest of the path
  (user line with the `[remote …]` prefix, `into_attachment` re-check, `[image attached: …]` line
  mirrored to the device, ledger labels, model without image support → the core's text note) is
  unchanged.
- `remote/event.rs` publishes `images: true`.

### Android app

**Picking (Java, `FontaineActivity`).** `pickImages(int max)` posts to the UI thread and starts:
`MediaStore.ACTION_PICK_IMAGES` when available (API 33+, or 30+ with the SDK-extension backport),
with `EXTRA_PICK_IMAGES_MAX` only when `max > 1` (Android returns `RESULT_CANCELED` for a max of 1;
without the extra the picker is single-select), else `ACTION_GET_CONTENT` with `image/*` and
`EXTRA_ALLOW_MULTIPLE` only when `max > 1`.
No AndroidX and no storage permission. `onActivityResult` hands the URIs to a worker thread that,
per image: decodes (`ImageDecoder` on API 28+, which applies EXIF orientation; `BitmapFactory` with
`inSampleSize` plus `ExifInterface` rotation below), scales so the long edge is at most 1568 px,
flattens alpha onto white, encodes JPEG quality 85 (dropping quality to stay under
`MAX_IMAGE_BYTES`), builds an RGBA thumbnail with a 160 px long edge, then calls
`static native void nativeImagePicked(byte[] jpeg, int w, int h, byte[] rgba)`, or
`nativeImageFailed(String why)` for an image it cannot read. The display name from
the content resolver, falling back to `image-<n>.jpg`, only names an unreadable image in the
Java-side `nativeImageFailed` text. If the launch itself throws (no activity
handles the intent), `pickImages` reports it through `nativeImageFailed`. Both natives join the `llvm-nm` export list
in `build-apk.sh`.

**Bridge (`android/image_bridge.rs`).** Like `ime_bridge`: `Effect::PickImages` calls
`FontaineActivity.pickImages(max)` through `jni_bridge::with_activity`; the JNI functions push into a static
pending queue; the activity drains it each frame into `Input::images_picked` / a notice; reset at
`android_main` start.

**Portable state and reducer.**
- `src/composer_images.rs` (portable, host-tested):
  `struct Picked { id: u64, jpeg: Vec<u8>, thumb: Thumb }`,
  `struct Thumb { w: u32, h: u32, rgba: Vec<u8> }`, and `ComposerImages` (add with the
  `MAX_IMAGES` cap — extras are dropped with a notice; remove by id; clear), plus
  `sending: Option<String>`, the text of the message whose images are on their way. While it is
  set, add, remove and an image send are refused, and the chips draw dimmed.
- `Tap::PickImages` → `Effect::PickImages { max: MAX_IMAGES - count }`; `Tap::RemoveImage(id)`.
- Submit (button and keyboard): allowed with an empty field when images are attached.
- `Input` gains `images: &'a mut ComposerImages`, borrowed like `field` (owned by the Activity, and by
  the test `Rig` in `input/tests.rs`). `FrameParams` (`android/mod.rs`) carries the images for `Frame.images`.
- `Mirror::send_prompt` and `App::send_prompt` take `&mut ComposerImages` and, when they return
  `Action::SendAll`, set its `sending` to the sent text instead of clearing it. They keep returning `Option<Action>`, which
  is `Action::SendAll(Vec<ClientMsg>)` for an image message (a new `perform` arm in
  `android/mod.rs`); the empty-text early return applies only when there are no images. With images: refused with a notice
  when the host lacks `status.images` ("the host's fontaine cannot receive images"), when a subagent
  is on screen ("images can only be sent to the main conversation"), and for a `/` or `!` line
  ("images are sent with a message, not a command"); the images stay in the composer on refusal.
  Otherwise it builds `device::image_prompt`, records its `message_id` as the mirror's
  `images_in_flight: Option<String>`, and marks the images `sending`.
- **Images leave the composer only on `Accepted`.** The mirror settles `images_in_flight` into
  `ImageOutcome::{Delivered, Kept}`. `Accepted` with that id gives `Delivered`. `PromptRejected`
  with that id (its notice as today) gives `Kept`. So does the end of the link without a reply:
  `Reconnecting`, `link_down` (pause, `SessionDown`) or the session's end, with the notice "the
  images may not have reached the host; check the transcript before sending again". A reply for any
  other id changes nothing. The Activity drains `App::take_image_outcome()` each frame, as it
  drains `take_superseded`. `Delivered` clears the images. `Kept` clears `sending` and puts its text
  back in the field when the field is empty, so the person can remove an image or resend. A drop after
  the host queued the message but before `Accepted` arrived can lead to a resend that duplicates it;
  the notice and the mirrored `[image attached: …]` line let the person see that. A host that never
  answers on a live link leaves the images locked until the link or session ends. There is no
  timer, because host replies are immediate (`tell` runs in the connection loop).
- The attach button and chips show only on the session screen while the host advertises
  `images` and the main conversation is on screen.

**UI (`ui/overlays.rs` composer).** A round attach button left of the field (disabled at
`MAX_IMAGES`), and a row of 48 dp thumbnail chips above the field, each with an "×" tap target;
`composer_h` includes the row. `Frame` gains `images: Vec<ThumbView { id, texture }>`.

**Textures (`android/mod.rs`).** A `Thumbs` type maps image id → `GL_RGBA8` texture, uploaded
from `Thumb.rgba` when first seen, deleted when its image leaves the composer, and dropped with
the surface (re-uploaded from the retained RGBA after `InitWindow`), before `gl` drops.

**Activity pause.** Opening the picker pauses the activity, which stops the controller as today.
`App::pause` (`app.rs:421-440`) would clear `selected` and move `Screen::Session` to `Screen::Home`,
so a "picker open" flag, an `App` field read by `App::pause`, exempts the pause from that reset
(like the camera-permission exemption for the scan/confirm screens). An `App` method sets it when
`Activity::effect` runs `Effect::PickImages` (`android/mod.rs:670`); it is cleared on the picker
result or resume, and when the launch fails: a failed JNI call in `Effect::PickImages` clears it, and
a launch failure reported through `nativeImageFailed` clears it and shows the notice. `ComposerImages` lives in the Activity next to `field`, not in `App`, so text and images are still there and the link
reconnects on resume.

## Implementation Steps

1. **Protocol**: constants, `ImagePart`, `ImagePrompt`, `Status.images`, `device::image_prompt`,
   round-trip tests (`protocol.rs`, `mirror.rs`, `device.rs`).
2. **Server**: `Upload` state and the rules above in `server.rs::run`/`dispatch`;
   `HostSession::image_prompt` default; loopback tests (`tests/loopback.rs`, whose `Session`
   overrides `image_prompt`).
3. **SDK**: `QueuedFile`, `Queued::Attached`, arms in every `Queued` match (`steering.rs`;
   `fontaine-tui` `ui/turn.rs` `group`, `remote/client_ui.rs`, surface), steering tests.
4. **Host TUI**: `image_prompt` impl (scratch from `self.state.scratch`), `into_submission` mapping,
   `images: true` in the status; tests.
5. **Android portable**: `composer_images.rs`, `Tap`/`Effect` additions, submit rules,
   `Mirror::send_prompt` image path, `images_in_flight` / `ImageOutcome` / `App::take_image_outcome`,
   `Action::SendAll`, UI chips/button + `Frame.images`; tests.
6. **Android platform**: Java picker + decode/encode + natives, `image_bridge.rs`, `Effect::PickImages`
   calling `FontaineActivity.pickImages(max)` through `jni_bridge::with_activity` (as `showKeyboard`
   in `ime_bridge.rs:109-114`), `Thumbs` textures, `build-apk.sh` export list.
7. **Docs and decisions** (below).

## Files to Modify

- `rust/fontaine-remote/src/{protocol.rs,mirror.rs,device.rs,server.rs,session.rs}`,
  `rust/fontaine-remote/tests/loopback.rs`
- `rust/fontaine-sdk/src/core/steering.rs`
- `rust/fontaine-tui/src/remote/{surface.rs,event.rs,client_ui.rs}`, `src/ui/{mod.rs,turn.rs}`
- `rust/fontaine-android/src/{composer_images.rs (new),input.rs,app.rs,mirror.rs,lib.rs}`,
  `src/ui/{overlays.rs,state.rs,tests.rs}`, `src/input/tests.rs`, `src/mirror/tests.rs`
- `rust/fontaine-android/src/android/{mod.rs,jni_bridge.rs,image_bridge.rs (new)}`
- `rust/fontaine-android/java/dev/fontaine/remote/FontaineActivity.java`,
  `rust/fontaine-android/build-apk.sh`
- `docs/android.md`, `docs/remote.md`, `tasks/fontaine_harness_plan.md` (Decisions)

## Trade-offs

- **Chunks vs one large frame.** Raising `CLIENT_FRAME_CAP` for one variant would mean the host
  allocates up to ~7 MiB before it knows what the frame is, and a 5 MiB body over a relay can
  exceed the 10 s body timeout. 32 KiB parts keep both bounds as they are, at the cost of upload
  state in the server loop.
- **New variants vs a field on `Prompt`/`Line`.** A `#[serde(default)]` field would be silently
  dropped by an older host, losing the images with an "accepted" reply; new variants gated by
  `Status.images` fail loudly instead, and keep `Prompt`'s "never a command" semantics explicit.
- **Decode in Java vs a Rust image crate.** Android's decoders handle HEIC, EXIF orientation and
  every format the gallery holds, with no new pinned dependency; the portable part only handles
  bytes, limits and RGBA thumbnails.
- **Re-encode to JPEG.** Phone photos are far over the cap and over what models use (~1568 px);
  one format keeps the host check simple. Screenshots lose a little sharpness at quality 85.
- **Images on disk at the host.** 16 queued messages × 4 × 5 MiB in memory would be 320 MiB; the
  scratch directory is where the TUI already keeps pasted images.
- **Picker only, no camera capture.** `ACTION_IMAGE_CAPTURE` needs a `FileProvider` (AndroidX) or a
  hand-written content provider; the NDK camera gives only grayscale luma. Left as a follow-up.

## Documentation

- `docs/android.md` — "In a session": attaching images (picker, up to 4, thumbnails, removal,
  sent with a message not a command, main conversation only, needs a host with image support,
  resized to 1568 px JPEG on the phone).
- Correct statements the feature makes wrong: `docs/remote.md:314-315` (image paste is host-side, "no
  host file or image path from a device"), `docs/remote.md:454` ("attachments and clipboard images are
  host-side"), `docs/remote.md:364` (queue limit 16 × 8 KiB, no image messages), `docs/android.md:205-206`
  (the app sends the same messages as `fontaine attach`, which has no image path), `docs/remote.md:176-178`
  (the app "sends the same prompts, slash lines, approval and question answers, interrupts and mode
  changes as `fontaine attach`").
- `docs/remote.md` — the image messages, their limits (4 images, 5 MiB each, 32 KiB parts),
  the `images` capability, and that images are saved in the session scratch directory.
- `tasks/fontaine_harness_plan.md` `## Decisions` — dated lines (end of the right subsections):
  chunked image upload gated by `Status.images` (`### TUI`); Java-side decode and JPEG
  re-encode with no Rust image crate, and the platform picker without AndroidX with camera capture
  deferred (`### Build and release`).

## Testing Strategy

Unit and integration tests, all offline:

- **Protocol**: exact-JSON round trips of `ImagePart` and `ImagePrompt`; a `Status` without
  `images` parses as `false`; `device::image_prompt` splits a 70 KiB image into 3 parts with
  correct offsets/totals and every encoded frame under `CLIENT_FRAME_CAP`.
- **Server (loopback)**: a multi-image upload reaches `HostSession::image_prompt` with the exact
  bytes; rejections each tested — out-of-order offset, skipped image index, `total` over
  `MAX_IMAGE_BYTES` (`TooLarge`), chunk over `IMAGE_CHUNK_BYTES`, bad base64, `ImagePrompt` with a
  missing/incomplete image or a wrong count, more than `MAX_IMAGES`; a failed upload replies once
  and the connection stays open; a new message id replaces an open upload; the default trait
  method rejects.
- **SDK steering**: `Queued::Attached` is never steered into a running turn and blocks the
  messages behind it like a command; `raw()` is its text; `display()` is the text plus
  ` [N image(s)]` (just the suffix for empty text), and `take_announcement` quotes it.
- **Host TUI**: `image_prompt` writes sniffed files to scratch and queues `Queued::Attached` with
  the right MIME types; an unknown format is rejected and writes nothing; no scratch dir gives the
  notice; `InboxFull` removes the written files; `into_submission` yields
  `Submission::Attached` (a unit test: `Queued::Attached` → `Submission::Attached` with the right
  media types), plus at most a `converse_loop` test asserting only the `[remote …]` and
  `[image attached: …]` transcript lines (the image part itself is covered by existing tests);
  status publishes `images: true`.
- **Android portable**: reducer — pick adds chips up to `MAX_IMAGES` (extras dropped with a
  notice), remove by id, `Tap::PickImages` yields `Effect::PickImages { max }`, submit with empty
  text and images sends, without images it doesn't; mirror — image send produces parts then
  `ImagePrompt` and marks the images `sending` (a second image send, add and remove are refused);
  `Accepted` for that id gives `Delivered` and the images clear, an `Accepted` for another id does
  nothing; `PromptRejected` for that id, `Reconnecting`, `link_down` and the session's end each
  give `Kept`: the images stay, `sending` clears, the text returns to an empty field, and the
  not-delivered notice shows for the link cases; refusals (no capability, agent view, `/`/`!` line) keep the
  images; UI harness — attach button and chips appear only with the capability, tapping "×" yields
  `Tap::RemoveImage`, tapping attach yields `Tap::PickImages`, chips raise `composer_h`; app — a
  pause with the picker open keeps `Screen::Session` and `selected`.

## Manual Verification

The Java picker, decode and GL texture upload run only on a device (no Android emulator in CI):

1. `cd rust/fontaine-android && ./build-apk.sh fontaine.apk --debug-sign` and install on a phone (API 33+ and, if available,
   one below 33); expected: build passes its `llvm-nm` export check.
2. Start `cargo run -p fontaine`, `/remote`, pair the phone, open the session.
3. Tap the attach button; pick two photos; expected: two thumbnails, correctly oriented.
4. Remove one with "×", type "what is in this picture?", send; expected: the host transcript shows
   `[remote <phone>] what is in this picture?` and `[image attached: … · N KB]`, and the model
   describes the photo; the phone mirrors both lines.

## Decisions

- 2026-12-20: the queue display and `take_announcement` show an image message as its text plus
  ` [N image(s)]` (just the suffix for empty text), via `Queued::display()`.
- AFK: 2026-12-20: the composer keeps sent images (locked) until `Accepted` for that `message_id`
  clears them. `PromptRejected`, a link drop, a pause or the session's end without a reply
  unlocks them (the link cases with a "may not have reached the host" notice), with no timer — so a dropped upload
  never silently loses what the person picked, and only the link events the app already receives
  are reused.
- Implementation: 2026-12-20: the upload rules live in a private `fontaine-remote/src/upload.rs` used by `server.rs::run`, so they are unit-testable without a connection; behavior is as designed.
- Implementation: 2026-12-20: `View.images_allowed` (capability and main conversation) drives the attach button and chips; a refused image send keeps the field text with the images, and `Mirror::ended` lets `App` report `Kept` when a session ends without a reply.
- Implementation: 2026-12-20: where images are not taken (a subagent view, or a host without image support) the text is sent alone and the images stay attached for the main conversation; the refusal notice is shown only for an images-only send.
