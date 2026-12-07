# Resume Shows the Transcript Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/893

## Overview

Resuming a session (`--continue`, `--resume`, `--fork-session`, `/resume`, `/branch`) starts the
TUI with an empty transcript and a one-line "continuing session …" note: the model has the earlier
conversation, the person does not. Claude Code redraws the earlier conversation on resume. This
plan replays the session's main conversation log into the TUI transcript at startup, before the
existing note, so user prompts, assistant replies and tool cards appear as they did live (minus
diff previews, which the log does not keep).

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
pub fn compaction_summaries(conversation: &Conversation) -> Vec<MessageId>;

pub fn speaker(entry: &EntryRef<'_>, summaries: &[MessageId]) -> Speaker;
```

`render_messages_from` and `typed_by_user` are rewritten on top of it with no output change (the
existing export tests pin that). `typed_by_user` keeps its signature and calls `speaker(entry, &[])`
(it has no `Conversation`; `summary_author()` is a plugin author, so it still returns false for a
summary).

The one home of the turn-start test, used by both `tail_start` and `Transcript::replay` so they
cannot drift:

```rust
/// What the first text part of a `Speaker::User` entry is, as a reader should see it.
pub enum UserText {
    /// The person's prompt, leading notes stripped. `note` is the first line of a TUI harness
    /// note (`!` output, denied-call approval) that preceded it. The only turn start.
    Prompt { text: String, note: Option<String> },
    /// A stop-hook continuation: nothing left after stripping.
    StopHook,
    Retry,
    Unsettled(Unsettled),
    /// Any other `[Harness note` message; its first line.
    HarnessNote(String),
}

/// `typed` is the ledger's `LedgerView::user_messages`, used only to find the typed text
/// behind a TUI harness note.
pub fn user_text(text: &str, typed: &[String]) -> UserText;
```

### TUI: `Transcript::replay` (`transcript.rs`)

```rust
/// Most user turns of an earlier conversation a resumed session shows.
pub const REPLAY_TURNS: usize = 50;

impl Transcript {
    /// Adds the conversation a resumed session continues, its last `REPLAY_TURNS` turns, as
    /// the entries it would have made live.
    pub fn replay(&mut self, conversation: &Conversation, typed: &[String]);
}
```

Walk `conversation.entries()`. A turn starts at an entry replay would show as a user line (`Speaker::User`
whose first text part `user_text` classifies as `Prompt`); `typed_by_user` also counts harness notes and markers, so `tail_start` uses this narrower test. Count the
turns with a new `pub fn tail_start(conversation,
turns, typed) -> Option<(usize, usize)>` in `export` (`render_tail` is left as is): the start index of the last `turns` turns and the number of
earlier turns cut, `None` when nothing is cut. Start at entry 0 when no turns are cut (so a
compaction summary spliced at the front of the log is not skipped), and at the tail start only
when earlier turns are dropped; then first push an info notice `N earlier turns not shown;
/export writes the whole conversation`.
Per entry:

- `Message::System` → nothing.
- `Message::User`, by `speaker`:
  - `User`: only the first `Text` part is considered; later `Text` parts (the `[attachment: … not sent …]`
    notes) are dropped. (a) Strip, repeatedly and in any order until neither matches at the front (session-start hook notes, the
    stale-plugin note and prompt-submit hook notes arrive interleaved, joined by blank lines), leading
    `[Hook context from …]` notes, each cut at the `]` that is
    followed by a blank line or by the end of the text (so a multi-reason stop note, whose reasons are joined
    by blank lines, is removed whole), and stale-plugin notes (a paragraph ending with `STALE_NOTE`,
    made `pub` in `core/agent/reload.rs` and re-exported as `core::agent::STALE_NOTE`, the path the stripper
    uses); then strip a trailing `"\n\n"` + `SELF_PACED_NOTE` (a `/loop` prompt). (b) Classify the remainder: empty → info notice `a stop hook asked the
    agent to keep working` (as live); exactly `RETRY_NOTE` → info notice `retrying after a failed model call`;
    exactly an `Unsettled::marker()` → its notice (`interrupted`; `stopped: the AFK temperature ceiling was
    reached, so the turn was cut short`; `the session ended before this turn finished`) after
    `interrupt_pending()`; starts with one of the two notes the TUI prepends to a typed prompt (`[Harness note,
    not the user's words: the user ran this command in their own shell.` or `… the user reviewed your denied `)
    → the prompt is the longest `typed` entry `T` (non-empty) with remainder ending in `"\n\n" + T`: info notice
    `harness note` (first line as hint), then `self.user(T)`; with no match, the notice only; any other start with
    `[Harness note` (scheduled-task prompt, agent or job notification, goal
    continuation or check-in) → one info notice `harness note`, the first line as its hint; anything else → the
    person's prompt, `self.user(remainder)`. Only the two `self.user` cases are turn starts for `tail_start`;
    `user_text` returns exactly this classification (`Prompt` for both). A new `pub`
    `is_harness_text` (`core/goal.rs`: `is_harness_note`, text starting with `[Harness note`, or text exactly equal to an `Unsettled::marker()`), with a sibling
    that strips the notes, implements this. Each `ToolResult` part → `on_event(SessionEvent::ToolResult { id:
    call id, tool: name, success: !is_error, text })`, with `text` from `tool_text`
    (`core/turn.rs`, made `pub`) as the live event builds it. Non-text, non-result parts (images, files) → one
    `attached`-style marker line per message counting them, as the export's
    `[N attachments omitted]` does — `Entry::Attachment` with `[1 attachment]` / `[{n} attachments]`.
  - `CompactionSummary`: info notice `the conversation before this point was compacted into a
    summary`; the summary text itself is not shown (it is model-facing and long; `/export` has it).
  - `Note(label)`: info notice `note from {label}` with the text's first line as its hint.
- `Message::Assistant`: `Text` → `on_event(SessionEvent::Assistant(text))`; `ToolCall` →
  `on_event(SessionEvent::ToolCall { id, tool, args: Value::Object(arguments) })`; `Reasoning` →
  `on_event(SessionEvent::Reasoning(text))`, so `show_reasoning` applies as live; other parts
  skipped.
- After the last entry, `interrupt_pending()` marks any call that never got a result.

`keep_output` returns `None` for `read` and `todo_write`, so
replayed cards for them show no output block, as live. Nothing is written to the ledger or
history.

### Wiring (`lib.rs` `drive`)

Right after the `Ui` is built and its transcript configured (glyphs, `show_reasoning`), and before
the startup notices, for a `SessionOrigin::Continued` origin:

```rust
match fontaine_sdk::core::export::load_conversation(&runtime.session).await {
    Ok(conversation) => {
        let typed = runtime.session.ledger.view().user_messages.clone();
        ui.app.transcript.replay(&conversation, &typed)
    }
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
- Diff previews: the log does not keep diffs.
- Steered mid-turn user messages: the log appends them to a tool result, so they replay only inside that
  tool card's output, and not at all on `read`/`todo_write` cards.
- Expanded prompts (skills, MCP prompts, `/init`, `/goal`, a `/loop` first iteration): the log holds
  the expanded text, so they replay as that text, not as the `/name args` shown live.

## Implementation Steps

1. `fontaine-sdk/src/core/export.rs`: add `Speaker`, `speaker`, `compaction_summaries`,
   `UserText`, `user_text`, `tail_start`; re-export `STALE_NOTE` in `core/agent.rs`; add `core/goal.rs` `pub` `is_harness_text` (`is_harness_note`, a `[Harness note` prefix, or an exact `Unsettled::marker()`), a note stripper, and make
   `core/turn.rs` `tool_text` `pub`; rewrite `render_messages_from` and `typed_by_user` on them. Unit
   tests for `speaker` (user, summary, agent note, plugin note) and `user_text` (each variant).
2. `fontaine-tui/src/transcript.rs`: `REPLAY_TURNS`, `Transcript::replay` as above, with unit
   tests (see Testing Strategy).
3. `fontaine-tui/src/lib.rs`: load and replay in `drive` for a continued origin; warn on a load
   failure.
4. `fontaine-tui/tests/common/mod.rs`: a `World` builder that sets `origin` to `Continued` and
   seeds the session's main conversation; integration tests in `tests/sessions.rs`.
5. Docs: `docs/tui.md` Resuming paragraph; `CHANGELOG.md` `[Unreleased]` entry; the master plan
   Decisions entry in `tasks/fontaine_harness_plan.md` (sessions subsection).

## Files to Modify

- `rust/fontaine-sdk/src/core/export.rs`, `rust/fontaine-sdk/src/core/agent.rs`
- `rust/fontaine-sdk/src/core/goal.rs`, `rust/fontaine-sdk/src/core/turn.rs`,
  `rust/fontaine-sdk/src/core/agent/reload.rs`
- `rust/fontaine-tui/src/transcript.rs`
- `rust/fontaine-tui/src/lib.rs`
- `rust/fontaine-tui/tests/common/mod.rs`, `rust/fontaine-tui/tests/sessions.rs`
- `docs/tui.md`, `CHANGELOG.md`, `tasks/fontaine_harness_plan.md`

## Decisions

- 2026-12-06: replay goes through `Transcript::on_event`, not a separate renderer, so cards,
  redaction, capping and `/expand` ordinals match live.
- 2026-12-06: the source is the rig conversation log, not the ledger, since the log is what the
  model continues from.
- 2026-12-06: replay shows the last 50 turns with an `/export` pointer, to keep startup and
  scrollback bounded.
- 2026-12-06: a compaction summary shows as a one-line notice; its text is model-facing and long.
- 2026-12-06: a stop-hook continuation replays as the live notice, not as the person's message,
  since its text is a harness note with no prompt.
- 2026-12-06: harness-authored `[Harness note …]` user messages replay as a notice, not as the
  person's words; leading hook notes are stripped first.
- 2026-12-06: replay uses a new `is_harness_text` so `is_harness_note` and `last_user_text` are unchanged.
- 2026-12-06: `is_harness_text` also matches each `Unsettled::marker()` text, so `tail_start` and replay agree on what a turn start is.
- 2026-12-06: leading hook and stale-plugin notes are stripped in any order, since `take_hook_context` returns them in insertion order.
- 2026-12-06: a hook note is cut at the first `]` followed by a blank line or the end of the text; hook text that itself contains `]` plus a blank line is cut early and the rest replays as the person's words, since the note has no length or delimiter to find its end by (replay-only display, no effect on the model's context).
- AFK: 2026-12-06: a user message that starts with a TUI-prepended harness note (`!` output, denied-call approval) replays as a `harness note` notice plus the longest ledger `user_messages` entry it ends with (after a blank line), or the notice alone when none matches, since the `!` note has no end marker and text rules alone would either show harness text as the person's words or lose them; the ledger is read only for this match, the log stays the source.
- AFK: 2026-12-06: expanded prompts (skills, MCP prompts, `/init`, `/goal`, a `/loop` first iteration) replay as their expanded text, out of scope, since only skill expansions have a recognisable opening and shortening some but not others would be inconsistent; a follow-up can add recognition.
- AFK: 2026-12-06: the turn-start test lives in one public SDK classifier, `export::user_text` returning `UserText`, used by both `tail_start` and `Transcript::replay`, so the turn count and the replay cannot drift.

## Documentation

- `docs/tui.md` "Resuming": the transcript now shows the earlier conversation (its last 50 turns,
  with a note when earlier ones are cut), compaction appears as a notice, an interrupted turn is
  marked, then the "continuing session" note. Remote devices see the same history. Steered
  mid-turn messages show only inside their tool card's output (not on `read`/`todo_write` cards).
  Skills, MCP prompts, `/init`, `/goal` and `/loop` show as the prompt they expanded to, not the
  command typed.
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
- `RETRY_NOTE` becomes a notice, not a user message.
- A stop-hook continuation (user text that is only a `[Hook context from stop, …]` note) becomes
  the `a stop hook asked the agent to keep working` notice, not a user message.
- A two-reason stop-hook note (reasons joined by a blank line) becomes that one notice, with no
  leftover fragment as a user message.
- A scheduled-task prompt and an agent notification (`[Harness note …]` user messages) each become
  a `harness note` notice, not a user message nor a turn.
- A prompt behind a `!` shell note whose output holds blank lines, and one behind a denied-call
  note, with the typed text in `typed`: a `harness note` notice then the typed text as a user line,
  one turn. The same message with no matching `typed` entry: the notice only, no user line, no turn.
- `tail_start` and `replay` agree on the turn count for a log mixing every `UserText` variant.
- A prompt with a leading stale-plugin note (`{names}: {STALE_NOTE}`) shows only the prompt, as a turn start.
- A prompt with leading notes in mixed order (hook note, stale-plugin note, hook note) shows only the prompt.
- A hook note whose text contains `]` followed by a blank line (`see [docs]\n\nmore`) is cut at that first `]\n\n`; the remainder shows as the prompt text (pins the accepted limitation).
- The `Unsettled` marker after an interrupted turn does not count as a turn of its own (the interrupted prompt does).
- A `/loop` prompt with a trailing `SELF_PACED_NOTE` shows only the prompt.
- A prompt with a leading hook-context note shows only the prompt, as a turn start; a trailing
  `[attachment: … not sent …]` text part is dropped.
- A log that starts with a compaction summary and has fewer than `REPLAY_TURNS` turns still shows
  the compaction notice.
- `Reasoning` parts replay as `Reasoning` events.
- More than `REPLAY_TURNS` turns: only the last ones plus the "earlier turns not shown" notice.
- A credential in a tool result is redacted (pins that replay goes through `display_text`).
- `export.rs`: the existing export tests stay green unchanged; new `speaker` tests.

Integration (`fontaine-tui/tests/sessions.rs`, the `World` harness on a test terminal):
- A continued session whose log holds a prompt, a shell call and a reply shows all three on
  screen before the `continuing session` note.

## Manual Verification

1. `cargo run -p fontaine`, run a prompt that calls a tool, quit, then `cargo run -p fontaine --
   --continue`: the earlier prompt, tool card and reply appear above the "continuing session"
   note. Real terminal scrollback behaviour of a large startup commit is easiest to judge by eye.
