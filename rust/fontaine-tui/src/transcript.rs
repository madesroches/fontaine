//! The conversation as shown: user messages, streaming assistant text, a card per tool call
//! with its outcome, and notices.

use fontaine_sdk::core::audit::Decision;
use fontaine_sdk::core::export::{
    Speaker, UserText, compaction_summaries, speaker, tail_start, user_text,
};
use fontaine_sdk::core::notice::{Kind, Notice, Severity};
use fontaine_sdk::core::preview::{DiffPreview, arg_rows, clip_bounds, clip_middle, display_text};
use fontaine_sdk::core::turn::{SessionEvent, tool_text};
use fontaine_sdk::core::turn_recovery::Unsettled;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use rig_core::conversation::Conversation;
use rig_core::message::{AssistantContent, Message, UserContent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

use crate::diff::diff_rows;
use crate::hyperlink::Kinds;
use crate::input::wrap;
use crate::markdown::{self, chunk_spans, link_spans, link_wrap, link_wrap_open};
use crate::text::clip;
use crate::theme::{Glyphs, Theme};

type Cells = Vec<Span<'static>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolStatus {
    Pending,
    Done,
    Failed(String),
    Denied(String),
    Interrupted,
}

/// Most bytes of one call's result a transcript keeps, so a huge `cat` cannot grow memory.
pub const OUTPUT_KEEP_BYTES: usize = 64 * 1024;
/// Notice texts shared by the live turn and the replay of a resumed session.
pub(crate) const STOP_HOOK_NOTICE: &str = "a stop hook asked the agent to keep working";
pub(crate) const AFK_STOPPED_NOTICE: &str =
    "stopped: the AFK temperature ceiling was reached, so the turn was cut short";
/// Wrapped rows of a call a card shows before folding the rest.
const CALL_ROWS: usize = 3;
/// Wrapped rows of output a card shows, the last ones.
pub(crate) const OUTPUT_ROWS: usize = 10;
/// Wrapped rows of reasoning a card shows: the last ones while it streams, the first ones once
/// it has folded.
pub(crate) const REASONING_ROWS: usize = 5;
/// Lines of a diff a card shows.
const DIFF_ROWS: usize = 20;
/// Most user turns of an earlier conversation a resumed session shows.
pub const REPLAY_TURNS: usize = 50;

/// What a tool call returned, safe to paint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub text: String,
    /// Only the head and the tail of the result were kept.
    pub clipped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)] // moved whole between the transcript and its copies
pub enum Entry {
    User(String),
    Assistant {
        text: String,
        streaming: bool,
    },
    Tool {
        id: String,
        tool: String,
        summary: String,
        status: ToolStatus,
        /// Counts the session's calls from 1, so a settled follow-up (which keeps the ordinal of
        /// the row it follows) is told apart from an unrelated call that reuses a provider id.
        ordinal: usize,
        /// The whole call: every line of the command, path or URL.
        call: String,
        /// The call's other arguments: one `key: value` row per argument the call line does not show,
        /// made safe and capped at `ARG_KEEP_BYTES`; empty when the call line shows them all.
        #[serde(default)]
        args: String,
        output: Option<ToolOutput>,
        diff: Option<DiffPreview>,
    },
    /// The model's reasoning: one card for a run of consecutive reasoning, however many blocks
    /// the provider settled it in. `text[..settled]` is the provider's settled copy and safe;
    /// `text[settled..]` is the raw deltas of the block still open. While `streaming`, `text` is
    /// the buffer and `live` its safe form, refreshed when the buffer grows; once settled `text`
    /// is safe and `live` is empty.
    Reasoning {
        text: String,
        live: String,
        streaming: bool,
        /// Only the head and the tail of the reasoning were kept.
        clipped: bool,
        /// The card has no open block: the provider's settled copy covers all of `text`.
        ended: bool,
        /// Bytes of `text` the provider's settled copies cover, always a char boundary.
        #[serde(skip)]
        settled: usize,
    },
    Notice {
        severity: Severity,
        headline: String,
        hint: Option<String>,
    },
    /// A one-line marker naming an inline file a user message carried, under the user's line.
    Attachment(String),
    Error(String),
    /// A `!` command the human ran. `output` already ends with the line saying how it ended.
    Shell {
        command: String,
        output: String,
        exit_code: Option<i32>,
    },
}

#[derive(Clone, Debug)]
pub struct Transcript {
    pub entries: Vec<Entry>,
    /// Entries fully written to scrollback.
    committed: usize,
    /// Chars of `entries[committed]`'s text already written, when it is a streaming reply.
    committed_chars: usize,
    /// Whether rows were written above the live area since the last reprint. `clear` and
    /// `mirror_cut` zero the commit cursor while those rows still sit there, so the cursor cannot
    /// answer this.
    wrote_above: bool,
    /// Calls seen this session; `/clear` does not reset it, so an ordinal never names two calls
    /// and a reused provider call id cannot reach a call from before the clear.
    calls: usize,
    /// Entries that `/clear` removed before they reached scrollback, with the chars of each
    /// already written. The screen writes them out before anything newer so the conversation
    /// that was on display is not lost from the terminal.
    retired: Vec<(Entry, usize)>,
    /// Entries that only repeat a call whose pending row was already in scrollback when it
    /// settled; the original holds the outcome too, so a reprint drops them.
    follow_ups: Vec<usize>,
    /// The follow-ups a mirroring device added itself (ascending, also in `follow_ups`): the host
    /// addresses entries without them.
    mirror_local: Vec<usize>,
    pub glyphs: Glyphs,
    /// Whether the model's reasoning is shown; both reasoning events are ignored otherwise.
    pub show_reasoning: bool,
    /// Bumped by every change to `entries`, so a cache of rendered lines can tell when it is
    /// stale without comparing entries.
    changes: u64,
}

impl Default for Transcript {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            committed: 0,
            committed_chars: 0,
            wrote_above: false,
            calls: 0,
            retired: Vec::new(),
            follow_ups: Vec::new(),
            mirror_local: Vec::new(),
            glyphs: Glyphs::default(),
            show_reasoning: true,
            changes: 0,
        }
    }
}

const SUMMARY_KEYS: &[&str] = &["command", "path", "file_path", "url", "pattern", "query"];

fn summarize(tool: &str, args: &Value) -> String {
    if tool == "todo_write"
        && let Some(items) = args.get("todos").and_then(Value::as_array)
    {
        let done = items
            .iter()
            .filter(|item| item.get("status").and_then(Value::as_str) == Some("completed"))
            .count();
        return format!("{} tasks, {done} done", items.len());
    }
    if let Some(id) = job_id(tool, args) {
        return first_line(id);
    }
    let named = SUMMARY_KEYS
        .iter()
        .find_map(|key| args.get(*key).and_then(Value::as_str));
    let text = named.map_or_else(|| args.to_string(), str::to_string);
    first_line(&text)
}

/// The job or agent a `job_output` or `job_cancel` call names; a `job_output` with no `id`
/// lists jobs and keeps the JSON summary.
fn job_id<'a>(tool: &str, args: &'a Value) -> Option<&'a str> {
    if !matches!(tool, "job_output" | "job_cancel") {
        return None;
    }
    args.get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
}

/// The call whole, where `summarize` keeps its first line.
fn call_text(tool: &str, args: &Value) -> String {
    if tool == "todo_write" && args.get("todos").and_then(Value::as_array).is_some() {
        return summarize(tool, args);
    }
    if let Some(id) = job_id(tool, args) {
        return display_text(id.trim());
    }
    let named = SUMMARY_KEYS
        .iter()
        .find_map(|key| args.get(*key).and_then(Value::as_str));
    let text = named.map_or_else(|| args.to_string(), str::to_string);
    display_text(text.trim())
}

/// The result of a call as the card keeps it: capped, then made safe to paint. Calls whose
/// result is not worth a block get none.
fn keep_output(tool: &str, text: &str) -> Option<ToolOutput> {
    if matches!(tool, "todo_write" | "read") || text.trim().is_empty() {
        return None;
    }
    // Redact before clipping: a cut through a credential would leave a prefix the redactor
    // no longer recognises.
    let safe = display_text(text.trim_end_matches('\n'));
    let (text, clipped) = clip_middle(safe, OUTPUT_KEEP_BYTES);
    Some(ToolOutput { text, clipped })
}

/// Reasoning as the card keeps it: made safe, then capped like tool output. Fragments and
/// blocks are joined, so trailing newlines stay: the renderers trim what they show.
fn keep_reasoning(raw: &str) -> (String, bool) {
    clip_middle(display_text(raw), OUTPUT_KEEP_BYTES)
}

/// The argument keys `call_text` already prints in the call line; `None` when the call line is
/// the whole argument object, so nothing is hidden, and empty when the call line shows counts
/// derived from an argument (`todo_write`) whose value is not shown verbatim.
fn shown_keys(tool: &str, args: &Value) -> Option<Vec<&'static str>> {
    if tool == "todo_write" && args.get("todos").and_then(Value::as_array).is_some() {
        return Some(Vec::new());
    }
    if job_id(tool, args).is_some() {
        return Some(vec!["id"]);
    }
    for key in SUMMARY_KEYS {
        if args.get(*key).and_then(Value::as_str).is_some() {
            return Some(vec![*key]);
        }
    }
    None
}

fn keep_args(tool: &str, args: &Value) -> String {
    shown_keys(tool, args).map_or_else(String::new, |keys| arg_rows(args, &keys))
}

pub(crate) fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").trim().to_string()
}

impl Transcript {
    /// Adds the conversation a resumed session continues, its last `REPLAY_TURNS` turns, as
    /// the entries it would have made live. `typed` is the ledger's typed prompts, which find
    /// the person's words behind a harness note the TUI prepended.
    pub fn replay(&mut self, conversation: &Conversation, typed: &[String]) {
        let from = match tail_start(conversation, REPLAY_TURNS, typed) {
            Some((start, cut)) => {
                let turns = if cut == 1 { "turn" } else { "turns" };
                self.notice(format!(
                    "{cut} earlier {turns} not shown; /export writes the whole conversation"
                ));
                start
            }
            None => 0,
        };
        let summaries = compaction_summaries(conversation);
        for entry in conversation.entries().skip(from) {
            match entry.message {
                Message::System { .. } => {}
                Message::User { content } => match speaker(&entry, &summaries) {
                    Speaker::User => self.replay_user(content, typed),
                    Speaker::CompactionSummary => {
                        self.notice(
                            "the conversation before this point was compacted into a summary",
                        );
                    }
                    Speaker::Note(label) => {
                        let first = content.iter().find_map(|part| match part {
                            UserContent::Text(text) => Some(first_line(&text.text)),
                            _ => None,
                        });
                        let headline = match first {
                            Some(first) => {
                                format!("note from {label}: {}", display_text(&first))
                            }
                            None => format!("note from {label}"),
                        };
                        self.push_notice(Notice {
                            severity: Severity::Info,
                            headline,
                            hint: None,
                            kind: Kind::General,
                        });
                    }
                },
                Message::Assistant(message) => {
                    for part in &message.content {
                        match part {
                            AssistantContent::Text(text) => {
                                self.on_event(SessionEvent::Assistant(text.text.clone()));
                            }
                            AssistantContent::ToolCall(call) => {
                                self.on_event(SessionEvent::ToolCall {
                                    id: call.id.to_string(),
                                    tool: call.function.name.to_string(),
                                    args: Value::Object(call.function.arguments.clone()),
                                });
                            }
                            AssistantContent::Reasoning(reasoning) => {
                                self.on_event(SessionEvent::Reasoning(reasoning.text.clone()));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        self.interrupt_pending();
    }

    fn replay_user(&mut self, content: &[UserContent], typed: &[String]) {
        let mut seen_text = false;
        let mut attachments = 0usize;
        for part in content {
            match part {
                // Later text parts are the `[attachment: … not sent …]` notes.
                UserContent::Text(text) if !seen_text => {
                    seen_text = true;
                    self.replay_text(&text.text, typed);
                }
                UserContent::Text(_) => {}
                UserContent::ToolResult(result) => {
                    self.on_event(SessionEvent::ToolResult {
                        id: result.call.to_string(),
                        tool: result.name.to_string(),
                        success: !result.is_error,
                        text: tool_text(&result.content),
                    });
                }
                _ => attachments += 1,
            }
        }
        if attachments > 0 {
            self.touch();
            self.finish_streaming();
            self.entries.push(Entry::Attachment(if attachments == 1 {
                "[1 attachment]".to_string()
            } else {
                format!("[{attachments} attachments]")
            }));
        }
    }

    fn replay_text(&mut self, text: &str, typed: &[String]) {
        match user_text(text, typed) {
            UserText::Prompt { text, note } => {
                if let Some(note) = note {
                    self.harness_note(note);
                }
                self.user(text);
            }
            UserText::StopHook => self.notice(STOP_HOOK_NOTICE),
            UserText::Retry => self.notice("retrying after a failed model call"),
            UserText::Unsettled(cause) => {
                self.interrupt_pending();
                self.notice(match cause {
                    Unsettled::User => "interrupted",
                    Unsettled::AfkStop => AFK_STOPPED_NOTICE,
                    Unsettled::SessionEnded => "the session ended before this turn finished",
                });
            }
            UserText::HarnessNote(first) => self.harness_note(first),
        }
    }

    fn harness_note(&mut self, first_line: String) {
        self.push_notice(Notice {
            severity: Severity::Info,
            headline: format!("harness note: {}", display_text(&first_line)),
            hint: None,
            kind: Kind::General,
        });
    }

    pub fn user(&mut self, text: String) {
        self.touch();
        self.finish_streaming();
        self.entries.push(Entry::User(text));
    }

    /// A message that arrived through the remote inbox, marked with the sender's display name.
    pub fn remote_user(&mut self, text: String, from: &str) {
        self.user(format!("[remote {from}] {text}"));
    }

    /// The one-line marker under a user message that carried an inline file.
    pub fn attached(&mut self, kind: &str, label: &str, size: u64) {
        self.touch();
        self.finish_streaming();
        self.entries.push(Entry::Attachment(format!(
            "[{kind} attached: {label} · {}]",
            fontaine_sdk::tools::notebook::human_size(size)
        )));
    }

    /// Empties the transcript. Without a reprint (as in `/rewind`) what was already written stays
    /// in the terminal's scrollback and what was held back moves to `retired` for the screen to
    /// write; a reprint (as `/clear` does) drops both.
    pub fn clear(&mut self) {
        self.touch();
        let skip = self.committed_chars;
        let held = self.entries.drain(self.committed..);
        for (i, entry) in held.enumerate() {
            self.retired.push((entry, if i == 0 { skip } else { 0 }));
        }
        self.entries.clear();
        self.follow_ups.clear();
        self.mirror_local.clear();
        self.committed = 0;
        self.committed_chars = 0;
    }

    /// Makes the next render write the whole transcript into scrollback again, for a screen
    /// that was erased. Rows `/clear` retired are gone with the erased screen, and a call's
    /// follow-up line is dropped, since its original now settles in place.
    pub fn recommit(&mut self) {
        self.touch();
        let mut at = 0;
        let follow_ups = std::mem::take(&mut self.follow_ups);
        self.entries.retain(|_| {
            let keep = !follow_ups.contains(&at);
            at += 1;
            keep
        });
        self.mirror_local.clear();
        self.retired.clear();
        self.committed = 0;
        self.committed_chars = 0;
        self.wrote_above = false;
    }

    /// Whether rows were written above the live area since the last reprint, which then sit
    /// directly above the rows still held.
    pub fn has_committed(&self) -> bool {
        self.wrote_above
    }

    /// No entry except notices: nothing has happened in this conversation yet.
    pub(crate) fn is_pristine(&self) -> bool {
        self.entries
            .iter()
            .all(|entry| matches!(entry, Entry::Notice { .. }))
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        self.push_notice(Notice::info(text));
    }

    pub fn warning(&mut self, headline: impl Into<String>, hint: Option<String>) {
        self.push_notice(Notice::warning(headline, hint));
    }

    pub fn push_notice(&mut self, notice: Notice) {
        self.touch();
        self.finish_streaming();
        self.entries.push(Entry::Notice {
            severity: notice.severity,
            headline: notice.headline,
            hint: notice.hint,
        });
    }

    pub fn shell(&mut self, command: String, output: String, exit_code: Option<i32>) {
        self.touch();
        self.finish_streaming();
        self.entries.push(Entry::Shell {
            command,
            output,
            exit_code,
        });
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.touch();
        self.finish_streaming();
        self.entries.push(Entry::Error(text.into()));
    }

    /// Marks `entries` as changed, for the cache of rendered lines. `pub(crate)` for the one
    /// caller that moves entries between transcripts directly.
    pub(crate) fn touch(&mut self) {
        self.changes += 1;
    }

    /// How many times `entries` has changed.
    pub(crate) fn changes(&self) -> u64 {
        self.changes
    }

    fn finish_streaming(&mut self) {
        self.touch();
        match self.entries.last_mut() {
            Some(Entry::Assistant { streaming, .. }) => *streaming = false,
            Some(Entry::Reasoning {
                text,
                live,
                streaming: streaming @ true,
                clipped,
                ended,
                settled,
            }) => {
                let prefix = display_text(&text[..*settled]);
                let safe = display_text(text);
                // Redaction can reach back into the settled prefix, leaving no safe boundary to
                // split on; the whole redacted card is settled so a late copy cannot undo it.
                let redacted = !safe.starts_with(&prefix);
                let mut split = if redacted { safe.len() } else { prefix.len() };
                let (kept, cut) = match clip_bounds(&safe, OUTPUT_KEEP_BYTES) {
                    Some((head, tail)) => {
                        split = if split <= head {
                            split
                        } else if split >= tail {
                            split - tail + head + 1
                        } else {
                            head
                        };
                        (format!("{}\n{}", &safe[..head], &safe[tail..]), true)
                    }
                    None => (safe, false),
                };
                *clipped |= cut;
                *text = kept;
                *settled = split;
                *ended |= redacted;
                live.clear();
                *streaming = false;
                if text.trim().is_empty() {
                    self.entries.pop();
                }
            }
            _ => {}
        }
    }

    /// Bounds the streaming reasoning buffer and refreshes its safe form. Past twice the kept
    /// size the open block is made safe and clipped for good, so memory stays bounded while it
    /// grows; the settled prefix is already safe and already bounded.
    fn refresh_reasoning(&mut self) {
        self.touch();
        let Some(Entry::Reasoning {
            text,
            live,
            clipped,
            settled,
            ..
        }) = self.entries.last_mut()
        else {
            return;
        };
        let open = &text[*settled..];
        if open.len() > 2 * OUTPUT_KEEP_BYTES {
            let (kept, cut) = keep_reasoning(open);
            *clipped |= cut;
            text.truncate(*settled);
            text.push_str(&kept);
        }
        *live = display_text(text);
    }

    /// The provider's settled copy of the open block. It replaces that block's deltas and
    /// follows the card's settled prefix, so a run of blocks stays one card. The last entry is
    /// offered it first, then the latest card whose End has not arrived, and with neither the
    /// copy is a card of its own, as for a provider that sends no deltas.
    fn settle_reasoning(&mut self, full: String) {
        self.touch();
        let trailing = self.entries.len().checked_sub(1);
        if let Some(i) = trailing
            && matches!(self.entries[i], Entry::Reasoning { .. })
            && i >= self.committed
        {
            self.settle_card(i, &full, true);
            return;
        }
        let latest = self
            .entries
            .iter()
            .rposition(|e| matches!(e, Entry::Reasoning { .. }));
        if let Some(i) = latest
            && let Entry::Reasoning { ended: false, .. } = &self.entries[i]
        {
            if i < self.committed {
                return;
            }
            self.settle_card(i, &full, false);
            return;
        }
        let (kept, cut) = keep_reasoning(&full);
        if kept.trim().is_empty() {
            return;
        }
        let settled = kept.len();
        self.finish_streaming();
        self.entries.push(Entry::Reasoning {
            text: kept,
            live: String::new(),
            streaming: false,
            clipped: cut,
            ended: true,
            settled,
        });
    }

    /// Replaces card `i`'s open block with the provider's settled `full`, keeping the card's
    /// settled prefix. `trailing` says the card is the last entry, so an empty result pops it.
    fn settle_card(&mut self, i: usize, full: &str, trailing: bool) {
        let Entry::Reasoning {
            text,
            live,
            streaming,
            clipped,
            ended,
            settled,
        } = &mut self.entries[i]
        else {
            return;
        };
        let prefix = &text[..*settled];
        let (kept, cut) = keep_reasoning(&format!("{prefix}{full}"));
        // A clipped streaming buffer the provider's copy replaces is gone, so its flag goes too;
        // a clipped settled prefix that is still there keeps it.
        *clipped = (*settled > 0 && *clipped) || cut;
        *text = kept;
        *settled = text.len();
        *ended = true;
        *streaming = false;
        live.clear();
        if trailing && text.trim().is_empty() {
            self.entries.pop();
        }
    }

    fn find_tool(&self, id: &str, tool: &str) -> Option<usize> {
        let by_id = self
            .entries
            .iter()
            .rposition(|e| matches!(e, Entry::Tool { id: i, .. } if i == id));
        by_id.or_else(|| {
            self.entries.iter().rposition(|e| {
                matches!(e, Entry::Tool { tool: t, status: ToolStatus::Pending, .. } if t == tool)
            })
        })
    }

    fn set_status(&mut self, at: Option<usize>, new: ToolStatus) {
        if let Some(i) = at
            && let Entry::Tool { status, .. } = &self.entries[i]
            && !matches!(status, ToolStatus::Denied(_))
        {
            self.settle(i, new);
        }
    }

    /// Records `new` on call `i`. A call already written to scrollback as pending can no longer
    /// be redrawn there, so its outcome is appended as a follow-up line, which later lookups by
    /// id find first.
    fn settle(&mut self, i: usize, new: ToolStatus) {
        self.touch();
        let Entry::Tool {
            status,
            id,
            ordinal,
            ..
        } = &mut self.entries[i]
        else {
            return;
        };
        let written = i < self.committed && *status == ToolStatus::Pending;
        *status = new.clone();
        // The row in scrollback and its follow-up are one call; whichever a later event reaches
        // first, the original must end up holding the final state.
        let id = id.clone();
        let ordinal = *ordinal;
        if !id.is_empty() {
            for entry in &mut self.entries {
                // A reused provider call id must not reach an unrelated call; the follow-up
                // is a clone and shares the ordinal.
                if let Entry::Tool {
                    id: other,
                    status,
                    ordinal: other_ordinal,
                    ..
                } = entry
                    && *other == id
                    && *other_ordinal == ordinal
                {
                    *status = new.clone();
                }
            }
        }
        if written {
            let follow_up = self.entries[i].clone();
            self.finish_streaming();
            self.follow_ups.push(self.entries.len());
            self.entries.push(follow_up);
        }
    }

    pub fn on_event(&mut self, event: SessionEvent) {
        // `settle` counts the changes a denial makes itself.
        if !matches!(
            event,
            SessionEvent::Usage { .. } | SessionEvent::Decision(_)
        ) {
            self.touch();
        }
        match event {
            SessionEvent::ReasoningDelta(delta) => {
                if !self.show_reasoning {
                    return;
                }
                let uncommitted = self
                    .entries
                    .len()
                    .checked_sub(1)
                    .is_some_and(|i| i >= self.committed);
                if uncommitted
                    && let Some(Entry::Reasoning {
                        text,
                        streaming,
                        ended,
                        ..
                    }) = self.entries.last_mut()
                {
                    text.push_str(&delta);
                    *streaming = true;
                    *ended = false;
                } else {
                    self.finish_streaming();
                    self.entries.push(Entry::Reasoning {
                        text: delta,
                        live: String::new(),
                        streaming: true,
                        clipped: false,
                        ended: false,
                        settled: 0,
                    });
                }
                self.refresh_reasoning();
            }
            SessionEvent::Reasoning(full) => {
                if self.show_reasoning {
                    self.settle_reasoning(full);
                }
            }
            SessionEvent::AssistantDelta(delta) => {
                if let Some(Entry::Assistant {
                    text,
                    streaming: true,
                }) = self.entries.last_mut()
                {
                    text.push_str(&delta);
                } else {
                    self.finish_streaming();
                    self.entries.push(Entry::Assistant {
                        text: delta,
                        streaming: true,
                    });
                }
            }
            SessionEvent::Assistant(full) => {
                if matches!(
                    self.entries.last(),
                    Some(Entry::Assistant {
                        streaming: true,
                        ..
                    })
                ) {
                    self.finish_streaming();
                } else {
                    self.finish_streaming();
                    self.entries.push(Entry::Assistant {
                        text: full,
                        streaming: false,
                    });
                }
            }
            SessionEvent::ToolCall { id, tool, args } => {
                self.finish_streaming();
                self.calls += 1;
                self.entries.push(Entry::Tool {
                    id,
                    summary: summarize(&tool, &args),
                    call: call_text(&tool, &args),
                    args: keep_args(&tool, &args),
                    tool,
                    status: ToolStatus::Pending,
                    ordinal: self.calls,
                    output: None,
                    diff: None,
                });
            }
            SessionEvent::ToolPreview { id, preview } => {
                // By id only: a subagent's call on the same feed must not take it.
                let at = self
                    .entries
                    .iter()
                    .rposition(|e| matches!(e, Entry::Tool { id: i, .. } if *i == id));
                if let Some(i) = at
                    && let Entry::Tool { diff, .. } = &mut self.entries[i]
                {
                    *diff = Some(*preview);
                }
            }
            SessionEvent::Decision(record) => {
                if record.decision == Decision::Deny {
                    let at =
                        self.find_tool(record.tool_use_id.as_deref().unwrap_or(""), &record.tool);
                    let why = record
                        .explanation
                        .or(record.rule)
                        .unwrap_or_else(|| "denied".to_string());
                    if let Some(i) = at {
                        self.settle(i, ToolStatus::Denied(display_text(why.trim())));
                    }
                }
            }
            SessionEvent::ToolResult {
                id,
                tool,
                success,
                text,
            } => {
                let at = self.find_tool(&id, &tool);
                if let Some(i) = at
                    && let Entry::Tool { output, status, .. } = &mut self.entries[i]
                    && !matches!(status, ToolStatus::Denied(_))
                {
                    *output = keep_output(&tool, &text);
                }
                let new = if success {
                    ToolStatus::Done
                } else {
                    ToolStatus::Failed(first_line(&text))
                };
                self.set_status(at, new);
            }
            SessionEvent::Usage { .. } => {}
        }
    }

    /// The entries a device mirrors: every one but the follow-up copies of calls whose original
    /// already holds the final state, which only exist to patch scrollback already written.
    pub(crate) fn mirror_entries(&self) -> Vec<&Entry> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(at, _)| !self.follow_ups.contains(at))
            .map(|(_, entry)| entry)
            .collect()
    }

    /// Where the host's entry `at` is here, past the follow-ups this device added itself.
    fn host_to_local(&self, at: usize) -> usize {
        self.mirror_local
            .iter()
            .fold(at, |local, &l| if l <= local { local + 1 } else { local })
    }

    /// Puts `entry` at `at` as the mirrored host has it; `at` may be one past the end. A call
    /// the device already wrote to its scrollback as pending cannot be redrawn there, so its
    /// outcome is appended as a follow-up line, as `settle` does at the host.
    pub(crate) fn mirror_set(&mut self, at: usize, entry: Entry) {
        self.touch();
        let local = self.host_to_local(at);
        if local >= self.entries.len() {
            self.entries.push(entry);
            return;
        }
        let written = local < self.committed
            && matches!(
                (&self.entries[local], &entry),
                (
                    Entry::Tool { status: ToolStatus::Pending, .. },
                    Entry::Tool { status, .. },
                ) if *status != ToolStatus::Pending
            );
        if written {
            let follow_up = entry.clone();
            self.entries[local] = entry;
            self.follow_ups.push(self.entries.len());
            self.mirror_local.push(self.entries.len());
            self.entries.push(follow_up);
        } else {
            self.entries[local] = entry;
        }
    }

    /// Adds streamed text to the assistant or reasoning entry at `at`.
    pub(crate) fn mirror_append(&mut self, at: usize, more: &str, still_streaming: bool) {
        self.touch();
        let at = self.host_to_local(at);
        match self.entries.get_mut(at) {
            Some(Entry::Assistant { text, streaming }) => {
                text.push_str(more);
                *streaming = still_streaming;
            }
            Some(Entry::Reasoning {
                text,
                live,
                streaming,
                ..
            }) => {
                text.push_str(more);
                live.push_str(more);
                *streaming = still_streaming;
            }
            _ => {}
        }
    }

    /// Cuts the host's entries back to `len`; whether anything was removed.
    pub(crate) fn mirror_truncate(&mut self, len: usize) -> bool {
        let local = self.host_to_local(len);
        self.mirror_cut(local)
    }

    /// Cuts the entries here back to `len`, follow-ups included.
    pub(crate) fn mirror_cut(&mut self, len: usize) -> bool {
        if self.entries.len() <= len {
            return false;
        }
        self.touch();
        self.entries.truncate(len);
        self.committed = self.committed.min(len);
        self.committed_chars = 0;
        self.follow_ups.clear();
        self.mirror_local.clear();
        true
    }

    /// The guardian refused call `id`: shown with its rule label and its own explanation, not the
    /// words the agent is told.
    pub fn guardian_denied(&mut self, id: &str, tool: &str, rule: &str, explanation: &str) {
        let at = self.find_tool(id, tool);
        if let Some(i) = at {
            self.settle(
                i,
                ToolStatus::Denied(display_text(format!("[{rule}] {explanation}").trim())),
            );
        }
    }

    /// Calls that never produced a result because the turn was cut short.
    pub fn interrupt_pending(&mut self) {
        self.touch();
        self.finish_streaming();
        let pending: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                matches!(&self.entries[i], Entry::Tool { status, .. } if *status == ToolStatus::Pending)
            })
            .collect();
        for i in pending {
            self.settle(i, ToolStatus::Interrupted);
        }
    }

    /// The entries a full listing shows: not the follow-up copies of calls whose original holds
    /// the final state.
    pub(crate) fn listed(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.follow_ups.contains(i))
            .map(|(_, entry)| entry)
    }

    /// The listed tool calls and shown reasoning cards, numbered from 0 in listing order. A card's
    /// number survives `recommit`, which shifts entry indexes when it drops follow-up copies.
    fn cards(&self) -> impl Iterator<Item = (usize, &Entry)> {
        self.listed()
            .filter(|entry| match entry {
                Entry::Tool { .. } => true,
                Entry::Reasoning { .. } => self.show_reasoning,
                _ => false,
            })
            .enumerate()
    }

    /// The newest tool call or settled reasoning card with its card number. A follow-up copy and
    /// its original hold the same state, so either would serve.
    pub fn latest_card(&self) -> Option<(usize, &Entry)> {
        self.cards()
            .filter(|(_, entry)| {
                !matches!(
                    entry,
                    Entry::Reasoning {
                        streaming: true,
                        ..
                    }
                )
            })
            .last()
    }

    /// The size of the newest entry's text, which grows while a reply or reasoning streams.
    pub(crate) fn last_len(&self) -> usize {
        match self.entries.last() {
            Some(Entry::Assistant { text, .. }) => text.len(),
            Some(Entry::Reasoning { text, live, .. }) => text.len() + live.len(),
            _ => 0,
        }
    }

    /// Every listed entry in its full form: whole calls, whole kept output, whole reasoning and
    /// whole denial reasons. A card whose number is in `folded` renders in its folded form.
    /// Reasoning stays hidden while it is switched off.
    pub fn verbose_render(
        &self,
        width: usize,
        theme: &Theme,
        folded: &HashSet<usize>,
    ) -> VerboseRender {
        let mut lines = Vec::new();
        let mut cards = Vec::new();
        let mut next = 0;
        for entry in self.listed() {
            let start = lines.len();
            match entry {
                Entry::Tool { .. } => {
                    let full = !folded.contains(&next);
                    tool_lines(entry, width, full, theme, self.glyphs, &mut lines);
                }
                Entry::Reasoning { .. } if !self.show_reasoning => continue,
                Entry::Reasoning { .. } => {
                    reasoning_lines(entry, width, !folded.contains(&next), &mut lines);
                }
                _ => {
                    entry_lines(entry, width, 0, theme, self.glyphs, &mut lines);
                    continue;
                }
            }
            cards.push(CardSpan {
                card: next,
                start,
                len: lines.len() - start,
            });
            next += 1;
        }
        VerboseRender { lines, cards }
    }

    /// The whole listing without card spans.
    #[cfg(test)]
    pub fn verbose_lines(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        self.verbose_render(width, theme, &HashSet::new()).lines
    }

    /// The `n`th latest non-empty assistant entry (1 is the latest). A reply split by a tool
    /// call is two entries, so each counts on its own.
    pub fn assistant_reply(&self, n: usize) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::Assistant { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
                _ => None,
            })
            .nth(n.checked_sub(1)?)
    }

    #[cfg(test)]
    pub fn lines(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for entry in &self.entries {
            entry_lines(entry, width, 0, theme, self.glyphs, &mut out);
        }
        out
    }

    /// Advances the commit cursor over what has settled and returns it. A streaming reply is
    /// cut by `cut`, keeping its tail back, and nothing behind an unsettled entry is committed
    /// before it. A reasoning card that is still the last entry stays live unless `flush`, since
    /// another fragment may still join it. Every renderer settles through here.
    pub(crate) fn commit_entries(&mut self, cut: Cut, flush: bool) -> Vec<Settled<'_>> {
        if flush
            && matches!(
                self.entries.last(),
                Some(Entry::Reasoning {
                    streaming: true,
                    ..
                })
            )
        {
            self.finish_streaming();
        }
        let mut found = Vec::new();
        while let Some(entry) = self.entries.get(self.committed) {
            if !flush
                && self.committed + 1 == self.entries.len()
                && matches!(entry, Entry::Reasoning { .. })
            {
                break;
            }
            if let Entry::Assistant {
                text,
                streaming: true,
            } = entry
            {
                let end = cut.end(text, self.committed_chars, self.glyphs);
                if end > self.committed_chars {
                    found.push((self.committed, self.committed_chars, Some(end)));
                    self.committed_chars = end;
                }
                break;
            }
            if !is_settled(entry) {
                break;
            }
            found.push((self.committed, self.committed_chars, None));
            self.committed += 1;
            self.committed_chars = 0;
        }
        found
            .into_iter()
            .map(|(i, skip, end)| Settled {
                entry: &self.entries[i],
                skip,
                end,
            })
            .collect()
    }

    /// The lines that have settled since the last call, for the terminal's scrollback. A
    /// streaming reply is committed a block at a time; the paragraph still being written stays
    /// live.
    pub fn commit(&mut self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        let glyphs = self.glyphs;
        for settled in self.commit_entries(Cut::Rows(width), false) {
            match (settled.entry, settled.end) {
                (Entry::Assistant { text, .. }, Some(_)) => {
                    let rows = stable_rows(text, settled.skip, width, glyphs, link_style(theme));
                    out.extend(rows.into_iter().map(|(line, _)| line));
                }
                (entry, _) => entry_lines(entry, width, settled.skip, theme, glyphs, &mut out),
            }
        }
        out
    }

    /// What is not in scrollback yet.
    pub fn live_lines(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        self.live_lines_with(width, theme, &|_| None)
    }

    /// `live_lines`, with the rows `tail` gives for a pending call placed after its own row.
    pub fn live_lines_with(
        &self,
        width: usize,
        theme: &Theme,
        tail: &dyn Fn(&Entry) -> Option<Vec<Line<'static>>>,
    ) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for (i, entry) in self.entries.iter().enumerate().skip(self.committed) {
            let skip = if i == self.committed {
                self.committed_chars
            } else {
                0
            };
            entry_lines(entry, width, skip, theme, self.glyphs, &mut out);
            if matches!(
                entry,
                Entry::Tool {
                    status: ToolStatus::Pending,
                    ..
                }
            ) && let Some(rows) = tail(entry)
            {
                out.extend(rows);
            }
        }
        out
    }

    /// The last `rows` rows of the listing, rendered at `width`; entries are walked from the end,
    /// so a long transcript costs only its tail.
    pub fn tail_rows(&self, width: usize, theme: &Theme, rows: usize) -> Vec<Line<'static>> {
        let mut tail: Vec<Vec<Line<'static>>> = Vec::new();
        let mut count = 0;
        for (at, entry) in self.entries.iter().enumerate().rev() {
            if count >= rows {
                break;
            }
            if self.follow_ups.contains(&at) {
                continue;
            }
            let mut lines = Vec::new();
            entry_lines(entry, width, 0, theme, self.glyphs, &mut lines);
            count += lines.len();
            tail.push(lines);
        }
        let all: Vec<Line<'static>> = tail.into_iter().rev().flatten().collect();
        let from = all.len().saturating_sub(rows);
        all[from..].to_vec()
    }

    /// The rows `/clear` retired, for the terminal's scrollback.
    pub fn take_retired(&mut self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for (entry, skip) in std::mem::take(&mut self.retired) {
            entry_lines(&entry, width, skip, theme, self.glyphs, &mut out);
        }
        self.wrote_above |= !out.is_empty();
        out
    }

    /// Commits the oldest rows that fit `budget`, which is how many rows the live area is over
    /// by; nothing is committed while the transcript fits. Entries commit whole, so the last
    /// one may release more than asked. Commit is oldest-first, so a pending call is released
    /// only once nothing older is left and the live area is still over budget; its outcome then
    /// reaches scrollback as a follow-up line. A streaming reply that would keep the live area
    /// over budget is released too, so the tail the screen shows never hides rows that are not
    /// in scrollback. A reasoning card stays live whatever the budget while it streams and while
    /// it is the last entry, streaming or settled: it is written once, folded, when another entry
    /// follows it. A streaming reply is cut at a row, keeping its last row live; a cut inside a
    /// rendered block runs on to the block's end.
    pub fn commit_within(
        &mut self,
        width: usize,
        theme: &Theme,
        mut budget: usize,
    ) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        while budget > 0 {
            let Some(entry) = self.entries.get(self.committed) else {
                break;
            };
            if let Entry::Assistant {
                text,
                streaming: true,
            } = entry
            {
                let rows = Cut::Budget {
                    width,
                    rows: budget,
                }
                .rows(text, self.committed_chars, self.glyphs, link_style(theme));
                if let Some((_, end)) = rows.last() {
                    self.committed_chars = *end;
                    out.extend(rows.into_iter().map(|(line, _)| line));
                }
                break;
            }
            if let Entry::Reasoning { streaming, .. } = entry
                && (*streaming || self.committed + 1 == self.entries.len())
            {
                break;
            }
            let before = out.len();
            entry_lines(
                entry,
                width,
                self.committed_chars,
                theme,
                self.glyphs,
                &mut out,
            );
            budget = budget.saturating_sub(out.len() - before);
            self.committed += 1;
            self.committed_chars = 0;
        }
        self.wrote_above |= !out.is_empty();
        out
    }

    /// Everything not in scrollback yet, whether settled or not.
    pub fn commit_all(&mut self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let mut out = self.take_retired(width, theme);
        out.extend(self.live_lines(width, theme));
        self.committed = self.entries.len();
        self.committed_chars = 0;
        self.wrote_above |= !out.is_empty();
        out
    }
}

/// The rows of one card in a [`VerboseRender`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardSpan {
    /// The card's number among the tool calls and shown reasoning cards.
    pub card: usize,
    pub start: usize,
    pub len: usize,
}

/// The transcript view's listing and where each card sits in it.
#[derive(Clone, Debug, Default)]
pub struct VerboseRender {
    pub lines: Vec<Line<'static>>,
    pub cards: Vec<CardSpan>,
}

/// Where a streaming reply is cut when it is committed.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Cut {
    /// The rendered blocks of the reply that can no longer change, at this width. The paragraph
    /// still being written stays live.
    Rows(usize),
    /// Whole lines, up to the last `\n`; the terminal does the wrapping.
    Lines,
    /// At most this many whole wrapped rows at this width, keeping the last row live. A cut that
    /// lands inside a rendered block runs on to the block's end.
    Budget { width: usize, rows: usize },
}

impl Cut {
    /// The rows a budgeted cut releases.
    fn rows(
        self,
        text: &str,
        from: usize,
        glyphs: Glyphs,
        link: Style,
    ) -> Vec<(Line<'static>, usize)> {
        let Cut::Budget { width, rows } = self else {
            return Vec::new();
        };
        let mut all = assistant_rows(text, from, width, true, glyphs, link);
        // A reference still streaming at the end stays live whole, or its leading rows would be
        // committed plain.
        let row_text = |r: &(Line<'static>, usize)| -> String {
            r.0.spans.iter().map(|s| s.content.as_ref()).collect()
        };
        let mut live = all.len().saturating_sub(1);
        while live > 0 {
            let (prev, cur) = (row_text(&all[live - 1]), row_text(&all[live]));
            let before = if live >= 2 { all[live - 2].1 } else { from };
            let joined = all[live - 1].1 - before == prev.chars().count()
                && prev.chars().last().is_some_and(|c| !c.is_whitespace())
                && cur.chars().next().is_some_and(|c| !c.is_whitespace());
            if !joined {
                break;
            }
            live -= 1;
        }
        let tail: String = all[live..].iter().map(row_text).collect();
        if !tail.contains("://") {
            live = all.len().saturating_sub(1);
        }
        all.truncate(live);
        let mut keep = rows.min(all.len());
        // A rendered block's rows share one end offset, and the cursor must not land inside it.
        while keep > 0 && keep < all.len() && all[keep].1 == all[keep - 1].1 {
            keep += 1;
        }
        all.truncate(keep);
        all
    }

    /// The char offset in `text` that a commit starting at `from` runs to.
    fn end(self, text: &str, from: usize, glyphs: Glyphs) -> usize {
        match self {
            Cut::Rows(width) => stable_rows(text, from, width, glyphs, Style::default())
                .last()
                .map_or(from, |(_, end)| *end),
            Cut::Budget { .. } => self
                .rows(text, from, glyphs, Style::default())
                .last()
                .map_or(from, |(_, end)| *end),
            Cut::Lines => text
                .chars()
                .skip(from)
                .enumerate()
                .filter(|(_, c)| *c == '\n')
                .last()
                .map_or(from, |(i, _)| from + i + 1),
        }
    }
}

/// A piece of the transcript that has settled.
pub(crate) struct Settled<'a> {
    pub entry: &'a Entry,
    /// Chars of the entry's text written before this piece.
    pub skip: usize,
    /// For a piece of a streaming reply, the char offset it runs to; `None` is the rest of the
    /// entry.
    pub end: Option<usize>,
}

pub(crate) fn is_settled(entry: &Entry) -> bool {
    !matches!(
        entry,
        Entry::Assistant {
            streaming: true,
            ..
        } | Entry::Reasoning {
            streaming: true,
            ..
        } | Entry::Tool {
            status: ToolStatus::Pending,
            ..
        }
    )
}

fn prefixed(text: &str, width: usize, first: &str, style: Style, out: &mut Vec<Line<'static>>) {
    prefixed_body(text, width, first, style, Style::default(), None, out);
}

/// `prefixed` with the wrapped text itself styled, not just the prefix, and with the URLs in it
/// linked when `link` is given.
fn prefixed_body(
    text: &str,
    width: usize,
    first: &str,
    style: Style,
    body_style: Style,
    link: Option<Style>,
    out: &mut Vec<Line<'static>>,
) {
    let indent = " ".repeat(first.chars().count());
    let body = width.saturating_sub(indent.chars().count());
    let mut head = true;
    for line in text.split('\n') {
        match link {
            None => {
                for piece in wrap(line, body) {
                    let prefix = if head { first } else { indent.as_str() };
                    head = false;
                    out.push(row(prefix, style, body_style, piece));
                }
            }
            Some(link) => {
                for piece in link_wrap(line, body_style, link, Kinds::URL, body) {
                    let prefix = if head { first } else { indent.as_str() };
                    head = false;
                    let mut spans = vec![Span::styled(prefix.to_string(), style)];
                    spans.extend(piece);
                    out.push(Line::from(spans));
                }
            }
        }
    }
}

fn row(prefix: &str, style: Style, body_style: Style, piece: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(prefix.to_string(), style),
        Span::styled(piece, body_style),
    ])
}

/// How URLs and link text are drawn: the link colour, underlined so colour is not the only cue.
pub(crate) fn link_style(theme: &Theme) -> Style {
    Style::default()
        .fg(theme.link)
        .add_modifier(Modifier::UNDERLINED)
}

/// Plain wrapped rows of `text` from char offset `from`, each with the char offset just past
/// it (including the `'\n'` that ends its line). Offsets are what survive a change of width.
fn plain_rows(text: &str, from: usize, width: usize, link: Style) -> Vec<(Line<'static>, usize)> {
    let rest: String = text.chars().skip(from).collect();
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut offset = from;
    let mut lines = rest.split('\n').peekable();
    while let Some(line) = lines.next() {
        let wrap = if lines.peek().is_some() {
            link_wrap
        } else {
            link_wrap_open
        };
        let pieces = wrap(line, Style::default(), link, Kinds::URL, width);
        let last = pieces.len() - 1;
        for (i, spans) in pieces.into_iter().enumerate() {
            offset += spans
                .iter()
                .map(|s| s.content.chars().count())
                .sum::<usize>();
            if i == last && lines.peek().is_some() {
                offset += 1;
            }
            rows.push((Line::from(spans), offset));
        }
    }
    rows
}

/// The rendered rows of a streaming reply that no later delta can change, from char offset
/// `from`. This is all the ordinary commit releases; the rest stays in the live area.
fn stable_rows(
    text: &str,
    from: usize,
    width: usize,
    glyphs: Glyphs,
    link: Style,
) -> Vec<(Line<'static>, usize)> {
    let end = markdown::stable_end(text);
    if from < end {
        markdown::rows(text, from, end, width, glyphs, link)
    } else {
        Vec::new()
    }
}

/// The rows of assistant text from char offset `from`, each with the char offset just past
/// its block. A reply still streaming renders its stable prefix as markdown and the rest as
/// plain wrapped source.
fn assistant_rows(
    text: &str,
    from: usize,
    width: usize,
    streaming: bool,
    glyphs: Glyphs,
    link: Style,
) -> Vec<(Line<'static>, usize)> {
    if streaming {
        let end = markdown::stable_end(text);
        let mut rows = stable_rows(text, from, width, glyphs, link);
        rows.extend(plain_rows(text, from.max(end), width, link));
        return rows;
    }
    let len = text.chars().count();
    let mut rows = if from < len {
        markdown::rows(text, from, len, width, glyphs, link)
    } else {
        Vec::new()
    };
    // The empty line after a final newline, as a plain reply has.
    if from >= len || text.ends_with('\n') {
        rows.push((Line::default(), len));
    }
    rows
}

/// `skip` is the chars of an assistant reply already written to scrollback.
fn entry_lines(
    entry: &Entry,
    width: usize,
    skip: usize,
    theme: &Theme,
    glyphs: Glyphs,
    out: &mut Vec<Line<'static>>,
) {
    let dim = Style::default().add_modifier(Modifier::DIM);
    match entry {
        Entry::User(text) => {
            let bold = Style::default().fg(theme.user).add_modifier(Modifier::BOLD);
            prefixed(text, width, "> ", bold, out);
            out.push(Line::default());
        }
        Entry::Assistant { text, streaming } => {
            let rows = assistant_rows(text, skip, width, *streaming, glyphs, link_style(theme));
            out.extend(rows.into_iter().map(|(line, _)| line));
        }
        Entry::Tool { .. } => tool_lines(entry, width, false, theme, glyphs, out),
        Entry::Reasoning { .. } => reasoning_lines(entry, width, false, out),
        Entry::Notice {
            severity: Severity::Info,
            headline,
            ..
        } => prefixed_body(
            headline,
            width,
            glyphs.info,
            dim,
            Style::default(),
            Some(link_style(theme)),
            out,
        ),
        Entry::Attachment(text) => prefixed(
            text,
            width,
            "  ",
            Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::DIM),
            out,
        ),
        Entry::Notice { headline, hint, .. } => {
            warning_lines(headline, hint.as_deref(), width, theme, glyphs, out)
        }
        Entry::Error(text) => prefixed(text, width, "! ", Style::default().fg(theme.error), out),
        Entry::Shell {
            command, output, ..
        } => {
            prefixed(&format!("! {command}"), width, "", dim, out);
            for line in output.trim_end().split('\n') {
                for spans in link_wrap(line, dim, link_style(theme), Kinds::OUTPUT, width) {
                    out.push(Line::from(spans));
                }
            }
            out.push(Line::default());
        }
    }
}

/// The last `rows` lines of `text` and how many came before them.
pub(crate) fn tail_lines(text: &str, rows: usize) -> (Vec<&str>, usize) {
    let lines: Vec<&str> = text.split('\n').collect();
    let skipped = lines.len().saturating_sub(rows);
    (lines[skipped..].to_vec(), skipped)
}

/// The reasoning card: a `thinking` header over dim italic rows. A streaming card shows its last
/// rows, a settled one its first rows and a `… +N rows` marker when rows were left out; `full`
/// folds nothing. A card whose shown text is blank draws nothing.
fn reasoning_lines(entry: &Entry, width: usize, full: bool, out: &mut Vec<Line<'static>>) {
    let Entry::Reasoning {
        text,
        live,
        streaming,
        clipped,
        ..
    } = entry
    else {
        return;
    };
    let source = if *streaming { live } else { text };
    if source.trim().is_empty() {
        return;
    }
    let style = Style::default().add_modifier(Modifier::DIM | Modifier::ITALIC);
    out.push(Line::styled("thinking", style));
    let body = width.saturating_sub(2).max(1);
    let lines: Vec<&str> = source.trim_end_matches('\n').split('\n').collect();
    let push = |out: &mut Vec<Line<'static>>, piece: &str| {
        out.push(Line::from(vec![
            Span::styled("  ", style),
            Span::styled(piece.to_string(), style),
        ]));
    };
    let mut skipped = 0;
    if full {
        for line in &lines {
            for piece in wrap(line, body) {
                push(out, &piece);
            }
        }
        if *clipped {
            push(
                out,
                &format!(
                    "… clipped: only the first and last {} KiB of the reasoning are kept",
                    OUTPUT_KEEP_BYTES / 2048
                ),
            );
        }
    } else if *streaming {
        // Wrap from the end so a long buffer costs only the rows shown.
        let mut tail: Vec<Vec<String>> = Vec::new();
        let mut count = 0;
        for line in lines.iter().rev() {
            if count >= REASONING_ROWS {
                break;
            }
            let wrapped = wrap(line, body);
            count += wrapped.len();
            tail.push(wrapped);
        }
        let rows: Vec<String> = tail.into_iter().rev().flatten().collect();
        for piece in &rows[rows.len().saturating_sub(REASONING_ROWS)..] {
            push(out, piece);
        }
    } else {
        let mut shown = 0;
        for line in &lines {
            for piece in wrap(line, body) {
                if shown == REASONING_ROWS {
                    skipped += 1;
                } else {
                    push(out, &piece);
                    shown += 1;
                }
            }
        }
    }
    if skipped > 0 {
        out.push(Line::styled(format!("  … +{skipped} rows"), style));
    }
}

/// The first `rows` lines of `text` and how many came after them.
pub(crate) fn head_lines(text: &str, rows: usize) -> (Vec<&str>, usize) {
    let lines: Vec<&str> = text.split('\n').collect();
    let after = lines.len().saturating_sub(rows);
    (lines[..lines.len() - after].to_vec(), after)
}

/// A tool call: its outcome row and, once it has settled, the whole call, its diff and the end of
/// its output. `full` folds nothing.
fn tool_lines(
    entry: &Entry,
    width: usize,
    full: bool,
    theme: &Theme,
    glyphs: Glyphs,
    out: &mut Vec<Line<'static>>,
) {
    let Entry::Tool {
        tool,
        summary,
        status,
        call,
        args,
        output,
        diff,
        ..
    } = entry
    else {
        return;
    };
    let dim = Style::default().add_modifier(Modifier::DIM);
    let settled = matches!(status, ToolStatus::Done | ToolStatus::Failed(_));
    let card = full || settled;
    let (mark, style, detail) = match status {
        ToolStatus::Pending => ("…", dim, String::new()),
        ToolStatus::Done => ("✓", Style::default().fg(theme.success), String::new()),
        ToolStatus::Failed(why) => (
            "✗",
            Style::default().fg(theme.error),
            format!(" failed: {why}"),
        ),
        ToolStatus::Denied(why) => (
            "✗",
            Style::default().fg(theme.error),
            format!(" denied: {why}"),
        ),
        ToolStatus::Interrupted => ("−", dim, " interrupted".to_string()),
    };
    let wide = card
        && (call.contains('\n')
            || call.chars().count() + tool.chars().count() + 3 > width.saturating_sub(2));
    let line = clip(
        &if wide {
            format!("• {tool}")
        } else {
            format!("• {tool} {summary}")
        },
        width.saturating_sub(2),
    );
    let call_rows = |out: &mut Vec<Line<'static>>| {
        if !wide {
            return;
        }
        let rows: Vec<String> = call
            .split('\n')
            .flat_map(|l| wrap(l, width.saturating_sub(4).max(1)))
            .collect();
        let shown = if full {
            rows.len()
        } else {
            rows.len().min(CALL_ROWS)
        };
        for row in &rows[..shown] {
            out.push(Line::raw(format!("    {row}")));
        }
        if shown < rows.len() {
            out.push(Line::styled(
                format!("    … (+{} rows)", rows.len() - shown),
                dim,
            ));
        }
    };
    let arg_lines = |out: &mut Vec<Line<'static>>| {
        if !full || args.is_empty() {
            return;
        }
        for line in args.split('\n') {
            for row in wrap(line, width.saturating_sub(4).max(1)) {
                out.push(Line::raw(format!("    {row}")));
            }
        }
    };
    if let ToolStatus::Denied(why) = status {
        // A denial is the part the human has to read, so it gets its own wrapped lines.
        out.push(Line::from(vec![
            Span::styled(line, dim),
            Span::styled(format!(" {mark}"), style),
        ]));
        call_rows(out);
        arg_lines(out);
        let why = if full { why.clone() } else { first_line(why) };
        prefixed(&format!("denied: {why}"), width, "    ", style, out);
        return;
    }
    let detail = clip(&detail, width.saturating_sub(line.chars().count() + 3));
    out.push(Line::from(vec![
        Span::styled(line, dim),
        Span::styled(format!(" {mark}"), style),
        Span::styled(detail, style),
    ]));
    call_rows(out);
    arg_lines(out);
    if !card {
        return;
    }
    // A diff says more than the tool's one-line confirmation, which a failure still needs.
    let show_diff = diff
        .as_ref()
        .filter(|_| !matches!(status, ToolStatus::Failed(_)));
    if let Some(preview) = show_diff {
        let mut rows = Vec::new();
        let limit = if full { None } else { Some(DIFF_ROWS) };
        diff_rows(
            preview,
            width.saturating_sub(2).max(1),
            theme,
            limit,
            "",
            &mut rows,
        );
        for mut row in rows {
            row.spans.insert(0, Span::raw("  "));
            out.push(row);
        }
    }
    if let Some(output) = output.as_ref().filter(|_| show_diff.is_none()) {
        let gutter = glyphs.gutter;
        let body = width.saturating_sub(2 + gutter.chars().count()).max(1);
        // Only the last OUTPUT_ROWS rows show, so wrap lines from the end until they are
        // filled and count the rest at one row per `body` characters.
        let lines: Vec<&str> = output.text.split('\n').collect();
        let mut taken = if full { 0 } else { lines.len() };
        let link = link_style(theme);
        let wrap_line = |l: &str| link_wrap(l, dim, link, Kinds::OUTPUT, body);
        let mut tail: Vec<Vec<Cells>> = Vec::new();
        let mut count = 0;
        while taken > 0 && count < OUTPUT_ROWS {
            taken -= 1;
            let wrapped = wrap_line(lines[taken]);
            count += wrapped.len();
            tail.push(wrapped);
        }
        if full {
            tail = lines.iter().rev().map(|l| wrap_line(l)).collect();
        }
        let rows: Vec<Cells> = tail.into_iter().rev().flatten().collect();
        let hidden = rows.len().saturating_sub(OUTPUT_ROWS);
        let before: usize = lines[..taken]
            .iter()
            .map(|l| l.chars().count().div_ceil(body).max(1))
            .sum();
        let skipped = if full { 0 } else { before + hidden };
        let rows = &rows[if full { 0 } else { hidden }..];
        let mut push = |body: Cells| {
            let mut spans = vec![Span::styled(format!("  {gutter}"), dim)];
            spans.extend(body);
            out.push(Line::from(spans));
        };
        let plain = |text: &str| vec![Span::styled(text.to_string(), dim)];
        if skipped > 0 {
            push(plain(&format!("… {skipped} earlier rows")));
        }
        for row in rows {
            push(row.clone());
        }
        if output.clipped && full {
            push(plain(&format!(
                "… clipped: only the first and last {} KiB of the output are kept",
                OUTPUT_KEEP_BYTES / 2048
            )));
        }
    }
}

fn warning_lines(
    headline: &str,
    hint: Option<&str>,
    width: usize,
    theme: &Theme,
    glyphs: Glyphs,
    out: &mut Vec<Line<'static>>,
) {
    let style = Style::default().fg(theme.warning);
    let indent = " ".repeat(glyphs.warning.chars().count());
    let body = width.saturating_sub(indent.chars().count());
    let link = link_style(theme);
    prefixed_body(
        headline,
        width,
        glyphs.warning,
        style,
        style,
        Some(link),
        out,
    );
    let Some(hint) = hint else {
        return;
    };
    let dim = Style::default().add_modifier(Modifier::DIM);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    // Backticks pair up across the whole hint, so a span that wraps stays bold on both rows.
    let mut in_ticks = false;
    for line in hint.split('\n') {
        let spans = hint_spans(line, &mut in_ticks, dim, bold, link);
        for piece in chunk_spans(&spans, body) {
            let mut spans = vec![Span::styled(indent.clone(), dim)];
            spans.extend(piece);
            out.push(Line::from(spans));
        }
    }
}

/// Splits one hint line (before wrapping) into dim text and bold actionable spans: what sits between
/// backticks (the backticks included) and `/command` words. `in_ticks` carries across lines.
fn hint_spans(
    piece: &str,
    in_ticks: &mut bool,
    dim: Style,
    bold: Style,
    link: Style,
) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    let mut run_bold = *in_ticks;
    let flush = |run: &mut String, run_bold: bool, spans: &mut Vec<Span<'static>>| {
        let text = std::mem::take(run);
        if text.is_empty() {
            return;
        }
        if !run_bold {
            spans.extend(link_spans(&text, dim, link, Kinds::URL));
            return;
        }
        // The backticks stay bold and out of the link, as `trim_url` would not strip them.
        let open = text.starts_with('`');
        let rest = text.strip_prefix('`').unwrap_or(&text);
        let close = rest.ends_with('`');
        let inner = rest.strip_suffix('`').unwrap_or(rest);
        if open {
            spans.push(Span::styled("`".to_string(), bold));
        }
        if !inner.is_empty() {
            spans.extend(link_spans(inner, bold, link, Kinds::URL));
        }
        if close {
            spans.push(Span::styled("`".to_string(), bold));
        }
    };
    let chars: Vec<char> = piece.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let command = !*in_ticks
            && c == '/'
            && (i == 0 || chars[i - 1].is_whitespace())
            && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric());
        if c == '`' {
            if *in_ticks {
                run.push(c);
                *in_ticks = false;
                flush(&mut run, true, &mut spans);
                run_bold = false;
            } else {
                flush(&mut run, run_bold, &mut spans);
                *in_ticks = true;
                run_bold = true;
                run.push(c);
            }
            i += 1;
        } else if command {
            flush(&mut run, run_bold, &mut spans);
            let end = chars[i + 1..]
                .iter()
                .position(|n| !(n.is_alphanumeric() || *n == '-' || *n == '_'))
                .map_or(chars.len(), |p| i + 1 + p);
            spans.push(Span::styled(chars[i..end].iter().collect::<String>(), bold));
            i = end;
        } else {
            run.push(c);
            i += 1;
        }
    }
    flush(&mut run, run_bold, &mut spans);
    spans
}

#[cfg(test)]
mod tests;
