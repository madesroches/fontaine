# Resume Shows the Transcript Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/893

## Overview

Resuming a session (`--continue`, `--resume`, `--fork-session`, `/resume`, `/branch`) starts the
TUI with an empty transcript and a one-line "continuing session …" note: the model has the earlier
conversation, the person does not. Claude Code redraws the earlier conversation on resume. This
plan replays the session's main conversation log into the TUI transcript at startup, before the
existing note, so user prompts, assistant replies and tool cards appear as they did live (minus
reasoning and diffs, which the log does not keep).

## Current State

- `fontaine_tui::drive` (`rust/fontaine-tui/src/lib.rs` ~505–780) builds the `Ui`, pushes startup
  notices, then, for `SessionOrigin::Continued { source, how, .. }` (`lib.rs` ~695), pushes the note
  `continuing session {source} ({how}) in {mode} mode, with no grants carried over`. A `/resume` or
  `/branch` ends one `drive` and the caller starts another on the target session, so every resume
  path goes through this one spot.
- `runtime.record_session_start()` (called early in `drive`; `fontaine-sdk/src/core/agent.rs` ~930)
  already folds a turn left unsettled by a dead process into the log (`keep_unsettled_turn(
  Unsettled::SessionEnded, …)`), followed by the marker message
  `Unsettled::SessionEnded.marker()` (`core/turn_recovery.rs` ~105). An Esc interrupt leaves
  `Unsettled::User.marker()` (`[Request interrupted by user]`), an AFK stop `Unsettled::AfkStop`'s.
- The main conversation is the rig-memory log `CONVERSATION_LOG` in the session store.
  `fontaine_sdk::core::export` already reads it (`load_conversation`) and renders it for `/export`
  (`render_messages_from`, ~281): it skips system messages and reasoning, labels a compaction
  summary (author `summary_author()` on an entry the `COMPACTED` aside points at), and heads a user
  message whose author is not the plain user as `Note from {author.label()}`. `typed_by_user`
  (~466) is the same "did the person type this" test, separately written.
- `Transcript` (`fontaine-tui/src/transcript.rs`) builds its entries from live `SessionEvent`s in
  `on_event` (~482): `ToolCall { id, tool, args }` makes a pending card with the next ordinal,
  `ToolResult { id, tool, success, text }` settles it and keeps the output via `keep_output`,
  `Assistant(full)` adds a settled reply. `user`, `push_notice` and `interrupt_pending` cover the
  rest. Nothing builds entries from a stored conversation today.
- Remote mirroring (`remote/event.rs`, `MirrorTracker::diff`) publishes whatever is in
  `app.transcript`, and a device's first `Snapshot` carries all of it, so entries placed in the
  transcript before the remote endpoint starts reach attached devices without further work.
- Subagent views (`app.agent_views`) are filled from live agent events only.
- `docs/tui.md` "Resuming" (~740): "The transcript starts empty with a note saying which session
  continues".

## Design

### SDK: one classifier for who wrote a message (`core/export.rs`)

Extract the authorship test `render_messages_from` and `typed_by_user` each hold into one public
function, so the export and the replay agree on what a message is:

```rust
/// Who a user-role entry of the conversation is from, as a reader should see it.
pub enum Speaker {
    /// The person typed it (or it carries only tool results).
    User,
    /// The summary that replaced the messages a compaction took out.
    CompactionSummary,
    /// A note from another writer: an agent, a plugin, a titled author.
    Note(String),
}

/// The ids of the entries that are compaction summaries.
pub fn compaction_summaries(conversation: &Conversation) -> Vec<EntryId>;

pub fn speaker(entry: &EntryRef<'_>, summaries: &[EntryId]) -> Speaker;
```

`render_messages_from` and `typed_by_user` are rewritten on top of it with no output change (the
existing export tests pin that).

### TUI: `Transcript::replay` (`transcript.rs`)

```rust
/// Most user turns of an earlier conversation a resumed session shows.
pub const REPLAY_TURNS: usize = 50;

impl Transcript {
    /// Adds the conversation a resumed session continues, its last `REPLAY_TURNS` turns, as
    /// the entries it would have made live.
    pub fn replay(&mut self, conversation: &Conversation);
}
```

Walk `conversation.entries()` from the start of the last `REPLAY_TURNS` turns (a turn starts at
an entry `typed_by_user`, as `render_tail` counts them; reuse that index computation, exposed from
`export` as `pub fn tail_start(conversation, turns) -> Option<usize>`). When earlier turns were
cut, first push an info notice `N earlier turns not shown; /export writes the whole conversation`.
Per entry:

- `Message::System` → nothing.
- `Message::User`, by `speaker`:
  - `User`: each `Text` part → `self.user(text)`, except a text that equals one of the three
    `Unsettled::marker()` strings, which becomes an info notice (`turn interrupted`,
    `turn stopped by the AFK temperature ceiling`, `the session ended before this turn finished`)
    after `interrupt_pending()`. Each `ToolResult` part → `on_event(SessionEvent::ToolResult { id:
    call id, tool: name, success: !is_error, text })`, with `text` the joined text parts (a JSON
    part as its string form). Non-text, non-result parts (images, files) → one
    `attached`-style marker line per message counting them, as the export's
    `[N attachments omitted]` does — `Entry::Attachment(format!("[{n} attachment(s)]"))`.
  - `CompactionSummary`: info notice `the conversation before this point was compacted into a
    summary`; the summary text itself is not shown (it is model-facing and long; `/export` has it).
  - `Note(label)`: info notice `note from {label}` with the text's first line as its hint.
- `Message::Assistant`: `Text` → `on_event(SessionEvent::Assistant(text))`; `ToolCall` →
  `on_event(SessionEvent::ToolCall { id, tool, args: Value::Object(arguments) })`; reasoning and
  other parts skipped.
- After the last entry, `interrupt_pending()` marks any call that never got a result.

Driving the same `on_event` path the live turn uses keeps cards, summaries, redaction
(`display_text`), output capping and ordinals (`/expand N` works on replayed calls) identical to
live without a second rendering path. Nothing is written to the ledger or history.

### Wiring (`lib.rs` `drive`)

Right after the `Ui` is built and its transcript configured (glyphs, `show_reasoning`), and before
the startup notices, for a `SessionOrigin::Continued` origin:

```rust
match fontaine_sdk::core::export::load_conversation(&runtime.session).await {
    Ok(conversation) => ui.app.transcript.replay(&conversation),
    Err(e) => ui.app.transcript.warning(
        "the earlier conversation could not be shown",
        Some(chain(&e)),
    ),
}
```

`record_session_start` has run by then, so a turn the dead process left is already folded in with
its marker. The existing "continuing session …" note stays where it is and now follows the
history. A fresh session is untouched.

```
drive ─▶ record_session_start (folds unsettled turn) ─▶ build Ui
      ─▶ [Continued] load main log ─▶ Transcript::replay ─▶ startup notices ─▶ "continuing…" note
```

### What is out of scope

- Subagent views: the main transcript only; `/agents` and `/export` still reach subagent work.
- Reasoning and diff previews: the log does not keep diffs, and reasoning is not shown by
  `/export` either.

## Implementation Steps

1. `fontaine-sdk/src/core/export.rs`: add `Speaker`, `speaker`, `compaction_summaries`,
   `tail_start`; rewrite `render_messages_from`, `typed_by_user` and `render_tail` on them. Unit
   tests for `speaker` (user, summary, agent note, plugin note).
2. `fontaine-tui/src/transcript.rs`: `REPLAY_TURNS`, `Transcript::replay` as above, with unit
   tests (see Testing Strategy).
3. `fontaine-tui/src/lib.rs`: load and replay in `drive` for a continued origin; warn on a load
   failure.
4. `fontaine-tui/tests/common/mod.rs`: a `World` builder that sets `origin` to `Continued` and
   seeds the session's main conversation; integration tests in `tests/sessions.rs`.
5. Docs: `docs/tui.md` Resuming paragraph.

## Files to Modify

- `rust/fontaine-sdk/src/core/export.rs`
- `rust/fontaine-tui/src/transcript.rs`
- `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/tests/common/mod.rs`, `rust/fontaine-tui/tests/sessions.rs`
- `docs/tui.md`

## Trade-offs

- **Replay through `on_event` vs. a dedicated renderer from the log.** A dedicated renderer could
  show more (e.g. the summary) but would duplicate card building, redaction and capping; the
  event path guarantees replayed cards match live ones and keeps `/expand` ordinals consistent.
- **Read the rig log vs. rebuild from ledger records.** The ledger has user messages but not
  every assistant reply or tool result in display form; the log is what the model continues from,
  so showing it shows exactly what the model knows (compaction and `/clear` included).
- **Tail of 50 turns vs. everything.** Every replayed line is written into terminal scrollback at
  startup; an unbounded replay of a week-long session would make startup slow and flood
  scrollback. 50 turns covers ordinary sessions entirely, and the cut is announced with a pointer
  to `/export`.
- **Compaction summary as a one-line notice vs. its full text.** The summary is written for the
  model and can be long; the notice says history was compacted, and `/export` shows the text.

## Decisions

## Documentation

- `docs/tui.md` "Resuming": the transcript now shows the earlier conversation (its last 50 turns,
  with a note when earlier ones are cut), compaction appears as a notice, an interrupted turn is
  marked, then the "continuing session" note. Remote devices see the same history.
- Master plan `## Decisions` (sessions subsection): resume replays only the last 50 turns, with a
  notice pointing to `/export` (deviation from Claude Code, which redraws everything).

## Testing Strategy

Unit (`transcript.rs`, building `Conversation`s like `export.rs`'s `sample()`):
- A user prompt, an assistant text with a tool call, its result and a final reply replay as
  `User`, `Assistant`, a `Tool` card with status `Done`, output kept, ordinal 1, and `Assistant`.
- An error result → `Failed(first line)`; a call with no result → `Interrupted`.
- Each `Unsettled` marker text becomes its notice, not a user message.
- A compaction summary becomes the compaction notice; its text is absent.
- An agent-authored note becomes `note from agent …`.
- More than `REPLAY_TURNS` turns: only the last ones plus the "earlier turns not shown" notice.
- A credential in a tool result is redacted (pins that replay goes through `display_text`).
- `export.rs`: the existing export tests stay green unchanged; new `speaker` tests.

Integration (`fontaine-tui/tests/sessions.rs`, the `World` harness on a test terminal):
- A continued session whose log holds a prompt, a shell call and a reply shows all three on
  screen before the `continuing session` note.
- A fresh session shows no replay.
- A remote device test (`remote/event.rs` tests) is not needed: the mirror publishes the
  transcript as is; one assertion in the integration test that `MirrorTracker` snapshot holds the
  replayed entries is enough if the harness exposes it cheaply, otherwise skip.

## Manual Verification

1. `cargo run -p fontaine`, run a prompt that calls a tool, quit, then `cargo run -p fontaine --
   --continue`: the earlier prompt, tool card and reply appear above the "continuing session"
   note. Real terminal scrollback behaviour of a large startup commit is easiest to judge by eye.

## Open Questions

- Should replayed tool cards for `read`/`todo_write` behave exactly as live (no output block)? The
  plan assumes yes, since it reuses `keep_output`.
