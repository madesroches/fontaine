//! The device-side model of a session: what the host publishes in its event stream and snapshot,
//! and the rules that turn those events into a transcript a device shows.
//!
//! Decoding is lenient on purpose. An unknown entry kind, event, dialog or status decodes to a
//! placeholder and every missing field takes its default, so a newer host never breaks a device.
//! Encoding is exactly what hosts send.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::protocol::SessionIdentity;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum ToolStatus {
    Pending,
    Done,
    Failed(String),
    Denied(String),
    Interrupted,
    /// A status this build does not know.
    Unknown,
}

impl ToolStatus {
    fn from_value(value: &Value) -> ToolStatus {
        match value {
            Value::String(name) => match name.as_str() {
                "Pending" => ToolStatus::Pending,
                "Done" => ToolStatus::Done,
                "Interrupted" => ToolStatus::Interrupted,
                _ => ToolStatus::Unknown,
            },
            Value::Object(map) if map.len() == 1 => match map.iter().next() {
                Some((name, inner)) if name == "Failed" => ToolStatus::Failed(text_of(Some(inner))),
                Some((name, inner)) if name == "Denied" => ToolStatus::Denied(text_of(Some(inner))),
                _ => ToolStatus::Unknown,
            },
            _ => ToolStatus::Unknown,
        }
    }
}

impl<'de> Deserialize<'de> for ToolStatus {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<ToolStatus, D::Error> {
        Ok(ToolStatus::from_value(&Value::deserialize(d)?))
    }
}

/// What a tool call returned, safe to paint.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolOutput {
    pub text: String,
    /// Only the head and the tail of the result were kept.
    pub clipped: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    #[default]
    Info,
    Warning,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffKind {
    #[default]
    Context,
    Added,
    Removed,
    /// Where lines between two hunks are left out.
    Gap,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiffPreview {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<DiffLine>,
    /// Changed lines left out of `lines` by the cap.
    pub hidden: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Question {
    pub question: String,
    /// A short label for the dialog's chip.
    pub header: String,
    pub options: Vec<QuestionOption>,
    #[serde(rename = "multiSelect", alias = "multi_select")]
    pub multi_select: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
}

/// One transcript row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[allow(clippy::large_enum_variant)] // moved whole to and from the wire; boxing would change every pattern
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
        ordinal: usize,
        /// The whole call: every line of the command, path or URL; for `job_output` it names the
        /// job or agent waited on.
        call: String,
        /// The call's other arguments, one `key: value` row per line, redacted and capped; empty
        /// from an older host.
        args: String,
        output: Option<ToolOutput>,
        diff: Option<DiffPreview>,
    },
    /// The model's reasoning: while `streaming`, `text` is the buffer and `live` its safe form;
    /// once settled `text` is the settled reasoning and `live` is empty. Decoding trims
    /// trailing newlines from both, as the host's own renderers do.
    Reasoning {
        text: String,
        live: String,
        streaming: bool,
        clipped: bool,
        ended: bool,
    },
    Notice {
        severity: Severity,
        headline: String,
        hint: Option<String>,
    },
    /// A one-line marker naming an inline file a user message carried.
    Attachment(String),
    Error(String),
    /// A `!` command the host's person ran; `output` ends with the line saying how it ended.
    Shell {
        command: String,
        output: String,
        exit_code: Option<i32>,
    },
    /// A kind this build does not know, by the name the host gave it.
    Other(String),
}

fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn flag(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

fn optional_text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

fn decoded<T: serde::de::DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    value
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

impl Entry {
    // An externally tagged enum cannot absorb an unknown variant with `#[serde(other)]`; reading
    // a value first lets one unknown kind stand in for itself.
    fn from_value(value: &Value) -> Entry {
        let Value::Object(map) = value else {
            return Entry::Other(value.as_str().unwrap_or("unknown").to_string());
        };
        let Some((kind, body)) = map.iter().next().filter(|_| map.len() == 1) else {
            return Entry::Other("unknown".to_string());
        };
        let field = |name: &str| body.get(name);
        match kind.as_str() {
            "User" => Entry::User(text_of(Some(body))),
            "Error" => Entry::Error(text_of(Some(body))),
            "Attachment" => Entry::Attachment(text_of(Some(body))),
            "Assistant" => Entry::Assistant {
                text: text_of(field("text")),
                streaming: flag(field("streaming")),
            },
            "Tool" => Entry::Tool {
                id: text_of(field("id")),
                tool: text_of(field("tool")),
                summary: text_of(field("summary")),
                status: field("status").map_or(ToolStatus::Unknown, ToolStatus::from_value),
                ordinal: field("ordinal")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0),
                call: text_of(field("call")),
                args: text_of(field("args")),
                output: decoded(field("output")),
                diff: decoded(field("diff")),
            },
            "Reasoning" => Entry::Reasoning {
                text: text_of(field("text")).trim_end_matches('\n').to_string(),
                live: text_of(field("live")).trim_end_matches('\n').to_string(),
                streaming: flag(field("streaming")),
                clipped: flag(field("clipped")),
                ended: flag(field("ended")),
            },
            "Notice" => Entry::Notice {
                severity: decoded(field("severity")).unwrap_or_default(),
                headline: text_of(field("headline")),
                hint: optional_text(field("hint")),
            },
            "Shell" => Entry::Shell {
                command: text_of(field("command")),
                output: text_of(field("output")),
                exit_code: field("exit_code")
                    .and_then(Value::as_i64)
                    .and_then(|n| i32::try_from(n).ok()),
            },
            other => Entry::Other(other.to_string()),
        }
    }

    /// The reasoning a renderer shows: the live form while it streams, the settled text after.
    pub fn shown_reasoning(&self) -> Option<&str> {
        match self {
            Entry::Reasoning {
                live,
                text,
                streaming,
                ..
            } => Some(if *streaming { live } else { text }),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for Entry {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Entry, D::Error> {
        Ok(Entry::from_value(&Value::deserialize(d)?))
    }
}

/// One agent of the session as a device lists it. The host publishes every agent in the tree,
/// whether or not its own terminal lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSummary {
    /// `None` is the main conversation.
    pub id: Option<String>,
    pub name: String,
    pub parent: Option<String>,
    pub agent_type: String,
    pub model: String,
    pub status: String,
    pub depth: usize,
    pub spend: String,
    pub idle: bool,
}

/// A user-invocable skill as a device offers it in command completion. The description stays on
/// the host: a device shows only the name and the argument hint.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkillSummary {
    pub name: String,
    /// Empty when the skill takes no argument hint.
    pub hint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub mode: String,
    pub model: String,
    pub effort: Option<String>,
    pub running: bool,
    pub afk: bool,
    pub afk_stopped: bool,
    pub guardian_off: bool,
    pub queued: Vec<String>,
    pub todos: Vec<TodoItem>,
    pub cwd: String,
    pub branch: Option<String>,
    pub running_agents: usize,
    pub background_shells: usize,
    pub background_monitors: usize,
    pub scheduled: usize,
    /// The active goal's age in seconds and whether it waits for the user.
    pub goal: Option<(u64, bool)>,
    /// Main first, then every subagent; empty while the session has no subagent.
    pub agents: Vec<AgentSummary>,
    /// The modes a device may pick, as settings names in Shift+Tab order. Empty from a host that
    /// predates the mode control: the mode is then shown and not settable.
    pub modes: Vec<String>,
    /// The skills a device may offer after `/`. Empty from a host that predates the field.
    pub skills: Vec<SkillSummary>,
    /// What the host says about itself, for a device to name the session by. `None` from a host
    /// that predates the field.
    pub session: Option<SessionIdentity>,
    /// Whether the host classifies a `Line` like a terminal line. A client sends `Line` only when
    /// this is set: an older host drops the connection on a message it does not know.
    pub lines: bool,
    /// Whether the host takes `ImagePart` and `ImagePrompt`. A client sends them only when this is
    /// set, for the same reason as `lines`.
    pub images: bool,
}

/// The one dialog a device is shown. An approval and a question can be answered from the device;
/// everything else is the host's alone and reaches the device as a "waiting on the host" line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "dialog", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // moved whole to and from the wire; boxing would change every pattern
pub enum Dialog {
    Approval {
        id: u64,
        #[serde(default)]
        tool: String,
        /// The id of the agent that asked; empty is the main conversation.
        #[serde(default)]
        agent: String,
        #[serde(default)]
        agent_name: String,
        #[serde(default)]
        summary: String,
        /// The call's other arguments, one `key: value` row per line; absent from an older host.
        #[serde(default)]
        args: String,
        #[serde(default)]
        reason: String,
        /// The labels the host's prompt offers; a device may pick only once, session or deny.
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        preview: Option<DiffPreview>,
        #[serde(default)]
        proposed_rule: Option<String>,
    },
    Question {
        id: u64,
        #[serde(default)]
        agent: String,
        /// The sub-question showing now, from 0.
        #[serde(default)]
        index: usize,
        #[serde(default)]
        questions: Vec<Question>,
    },
    HostOnly {
        #[serde(default)]
        what: String,
    },
    /// A dialog this build does not know; it waits on the host.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteEvent {
    /// Entry `at` is now `entry`; `at` may be one past the end.
    Set {
        at: usize,
        entry: Entry,
        /// The subagent whose transcript this is; absent is the main conversation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    /// Streamed text added to the assistant entry at `at`.
    Append {
        at: usize,
        text: String,
        #[serde(default)]
        streaming: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    Truncate {
        len: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    /// The host dropped this agent's transcript, as `/clear` does.
    AgentGone {
        agent: String,
    },
    Status {
        status: Box<Status>,
    },
    Dialog {
        #[serde(default)]
        dialog: Option<Dialog>,
    },
    /// The hub's stand-in for an event too large to send.
    Oversized,
    /// An event this build does not know.
    #[serde(other)]
    Unknown,
}

/// Everything a device needs to start from, as of the latest published event.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub entries: Vec<Entry>,
    /// Each subagent's whole transcript, by agent id.
    pub agent_entries: BTreeMap<String, Vec<Entry>>,
    pub status: Option<Status>,
    pub dialog: Option<Dialog>,
    /// The project's GitHub repository as `owner/repo`, when its `origin` remote is on
    /// github.com; `None` from a host without one or an older host.
    pub github: Option<String>,
}

impl Snapshot {
    pub fn parse(state: &str) -> Result<Snapshot, serde_json::Error> {
        serde_json::from_str(state)
    }
}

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

/// What an event came to, beyond the transcript changes the sink took.
#[derive(Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // a return value matched at once; never stored
pub enum Applied {
    Transcript,
    /// The main transcript was truncated to zero and entries were cut: the host cleared it.
    Cleared,
    Status(Box<Status>),
    Dialog(Option<Dialog>),
    /// `Unknown` (a newer host) or `Oversized` (never delivered; the link drops the connection).
    Ignored,
}

pub fn apply_event(sink: &mut impl TranscriptSink, event: RemoteEvent) -> Applied {
    match event {
        RemoteEvent::Set { at, entry, agent } => {
            sink.set(agent.as_deref(), at, entry);
            Applied::Transcript
        }
        RemoteEvent::Append {
            at,
            text,
            streaming,
            agent,
        } => {
            sink.append(agent.as_deref(), at, &text, streaming);
            Applied::Transcript
        }
        RemoteEvent::Truncate { len, agent } => {
            let cut = sink.truncate(agent.as_deref(), len);
            // A rewind keeps a non-zero length; only a clear of the main transcript reprints.
            if agent.is_none() && len == 0 && cut {
                Applied::Cleared
            } else {
                Applied::Transcript
            }
        }
        RemoteEvent::AgentGone { agent } => {
            sink.agent_gone(&agent);
            Applied::Transcript
        }
        RemoteEvent::Status { status } => Applied::Status(status),
        RemoteEvent::Dialog { dialog } => Applied::Dialog(dialog),
        RemoteEvent::Oversized | RemoteEvent::Unknown => Applied::Ignored,
    }
}

/// Replaces every transcript with the snapshot's; returns its status and dialog.
pub fn apply_snapshot(
    sink: &mut impl TranscriptSink,
    snapshot: Snapshot,
) -> (Option<Status>, Option<Dialog>) {
    let Snapshot {
        entries,
        agent_entries,
        status,
        dialog,
        github: _,
    } = snapshot;
    sink.truncate(None, 0);
    for (at, entry) in entries.into_iter().enumerate() {
        sink.set(None, at, entry);
    }
    sink.retain_agents(&|id| agent_entries.contains_key(id));
    for (id, entries) in agent_entries {
        sink.truncate(Some(&id), 0);
        for (at, entry) in entries.into_iter().enumerate() {
            sink.set(Some(&id), at, entry);
        }
    }
    (status, dialog)
}

/// The plain transcripts of one session: the main conversation and each subagent's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transcripts {
    pub main: Vec<Entry>,
    pub agents: BTreeMap<String, Vec<Entry>>,
}

impl Transcripts {
    /// An agent's transcript starts empty the first time the host names it.
    fn of(&mut self, agent: Option<&str>) -> &mut Vec<Entry> {
        match agent {
            Some(id) => self.agents.entry(id.to_string()).or_default(),
            None => &mut self.main,
        }
    }
}

impl TranscriptSink for Transcripts {
    fn set(&mut self, agent: Option<&str>, at: usize, entry: Entry) {
        let entries = self.of(agent);
        if at < entries.len() {
            entries[at] = entry;
        } else if at == entries.len() {
            entries.push(entry);
        }
    }

    fn append(&mut self, agent: Option<&str>, at: usize, text: &str, streaming: bool) {
        if let Some(Entry::Assistant {
            text: held,
            streaming: live,
        }) = self.of(agent).get_mut(at)
        {
            held.push_str(text);
            *live = streaming;
        }
    }

    fn truncate(&mut self, agent: Option<&str>, len: usize) -> bool {
        let entries = self.of(agent);
        let cut = entries.len() > len;
        entries.truncate(len);
        cut
    }

    fn agent_gone(&mut self, agent: &str) {
        self.agents.remove(agent);
    }

    fn retain_agents(&mut self, keep: &dyn Fn(&str) -> bool) {
        self.agents.retain(|id, _| keep(id));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse_event(value: Value) -> RemoteEvent {
        serde_json::from_value(value).expect("an event decodes")
    }

    fn user(text: &str) -> Entry {
        Entry::User(text.into())
    }

    fn set(at: usize, entry: Entry, agent: Option<&str>) -> RemoteEvent {
        RemoteEvent::Set {
            at,
            entry,
            agent: agent.map(String::from),
        }
    }

    #[test]
    fn a_status_without_modes_parses_as_an_old_host() {
        let status: Status = serde_json::from_str(r#"{"mode":"manual"}"#).unwrap();
        assert!(status.modes.is_empty());
        let status: Status =
            serde_json::from_str(r#"{"mode":"auto","modes":["manual","auto"]}"#).unwrap();
        assert_eq!(status.modes, ["manual", "auto"]);
    }

    #[test]
    fn a_status_session_parses_when_present_and_is_none_otherwise() {
        let status: Status = serde_json::from_str(r#"{"mode":"manual"}"#).unwrap();
        assert_eq!(status.session, None);
        let status: Status = serde_json::from_str(
            r#"{"session":{"computer":"box","root":"/w/p","name":"n","task":null}}"#,
        )
        .unwrap();
        assert_eq!(
            status.session,
            Some(SessionIdentity {
                computer: "box".into(),
                root: "/w/p".into(),
                name: Some("n".into()),
                task: None,
            })
        );
    }

    #[test]
    fn a_status_without_skills_lines_or_agents_parses_empty() {
        let status: Status = serde_json::from_str(r#"{"mode":"manual"}"#).unwrap();
        assert!(
            status.skills.is_empty() && status.agents.is_empty() && !status.lines && !status.images
        );
        let status: Status =
            serde_json::from_str(r#"{"skills":[{"name":"review","hint":"[pr]"},{"name":"ship"}]}"#)
                .unwrap();
        assert_eq!(
            status.skills,
            [
                SkillSummary {
                    name: "review".into(),
                    hint: "[pr]".into()
                },
                SkillSummary {
                    name: "ship".into(),
                    hint: String::new()
                },
            ]
        );
    }

    #[test]
    fn an_unknown_entry_kind_decodes_to_a_placeholder_and_the_rest_still_decode() {
        let state = json!({
            "entries": [
                { "User": "hi" },
                { "Hologram": { "frames": 3 } },
                { "Assistant": { "text": "yo", "streaming": false, "extra": 1 } },
                { "Reasoning": { "text": "t", "live": "", "streaming": false, "clipped": false, "ended": true } },
                { "Tool": { "id": "c1", "tool": "write", "summary": "write a",
                    "status": { "Failed": "boom" }, "ordinal": 1, "call": "x",
                    "output": { "text": "out", "clipped": false }, "diff": null } },
                { "Notice": { "severity": "warning", "headline": "h", "hint": null } },
                { "Error": "bad" },
            ],
            "status": { "mode": "manual", "model": "m", "running": true, "new_field": [] },
            "dialog": null,
            "future": true,
        });
        let snapshot = Snapshot::parse(&state.to_string()).expect("a lenient decode");
        assert_eq!(snapshot.entries.len(), 7);
        assert_eq!(snapshot.entries[0], user("hi"));
        assert_eq!(snapshot.entries[1], Entry::Other("Hologram".into()));
        assert!(matches!(&snapshot.entries[2], Entry::Assistant { text, .. } if text == "yo"));
        assert!(matches!(
            &snapshot.entries[3],
            Entry::Reasoning { text, ended: true, .. } if text == "t"
        ));
        assert!(matches!(
            &snapshot.entries[4],
            Entry::Tool { status: ToolStatus::Failed(m), output: Some(o), call, ordinal: 1, .. }
                if m == "boom" && o.text == "out" && call == "x"
        ));
        assert!(matches!(
            &snapshot.entries[5],
            Entry::Notice {
                severity: Severity::Warning,
                ..
            }
        ));
        assert_eq!(snapshot.entries[6], Entry::Error("bad".into()));
        assert!(snapshot.status.expect("status").running);
    }

    #[test]
    fn a_tool_entry_without_a_call_decodes_to_an_empty_call_and_unknown_status() {
        let entry: Entry =
            serde_json::from_value(json!({ "Tool": { "tool": "bash", "summary": "s" } })).unwrap();
        assert!(matches!(
            entry,
            Entry::Tool { call, args, status: ToolStatus::Unknown, output: None, diff: None, .. }
                if call.is_empty() && args.is_empty()
        ));
    }

    #[test]
    fn a_tool_entry_and_approval_dialog_carry_their_args_on_the_wire() {
        let entry = Entry::Tool {
            id: "i".into(),
            tool: "shell".into(),
            summary: "ls".into(),
            status: ToolStatus::Done,
            ordinal: 1,
            call: "ls".into(),
            args: "timeout_secs: 300".into(),
            output: None,
            diff: None,
        };
        let text = serde_json::to_string(&entry).unwrap();
        assert!(text.contains("\"args\":\"timeout_secs: 300\""), "{text}");
        assert_eq!(serde_json::from_str::<Entry>(&text).unwrap(), entry);
        let dialog = Dialog::Approval {
            id: 1,
            tool: "shell".into(),
            agent: String::new(),
            agent_name: String::new(),
            summary: "ls".into(),
            args: "timeout_secs: 300".into(),
            reason: "r".into(),
            choices: vec!["allow once".into(), "deny".into()],
            preview: None,
            proposed_rule: None,
        };
        let text = serde_json::to_string(&dialog).unwrap();
        assert_eq!(serde_json::from_str::<Dialog>(&text).unwrap(), dialog);
    }

    #[test]
    fn unknown_statuses_severities_diff_and_todo_kinds_are_placeholders() {
        let status: ToolStatus = serde_json::from_value(json!("Teleported")).unwrap();
        assert_eq!(status, ToolStatus::Unknown);
        let status: ToolStatus = serde_json::from_value(json!({ "Lost": "x" })).unwrap();
        assert_eq!(status, ToolStatus::Unknown);
        let entry: Entry = serde_json::from_value(
            json!({ "Notice": { "severity": "dire", "headline": "h", "hint": null } }),
        )
        .unwrap();
        assert!(matches!(
            entry,
            Entry::Notice {
                severity: Severity::Unknown,
                ..
            }
        ));
        let line: DiffLine =
            serde_json::from_value(json!({ "kind": "Moved", "text": "x" })).unwrap();
        assert_eq!(line.kind, DiffKind::Unknown);
        let todo: TodoItem =
            serde_json::from_value(json!({ "content": "x", "status": "blocked" })).unwrap();
        assert_eq!(todo.status, TodoStatus::Unknown);
    }

    #[test]
    fn unknown_events_and_dialogs_are_placeholders() {
        assert_eq!(
            parse_event(json!({ "kind": "warp", "x": 1 })),
            RemoteEvent::Unknown
        );
        assert_eq!(
            parse_event(json!({ "kind": "dialog", "dialog": { "dialog": "hologram" } })),
            RemoteEvent::Dialog {
                dialog: Some(Dialog::Unknown)
            }
        );
        assert_eq!(
            parse_event(json!({ "kind": "set", "at": 2, "entry": { "Hologram": 1 } })),
            set(2, Entry::Other("Hologram".into()), None)
        );
    }

    #[test]
    fn the_oversized_stand_in_round_trips() {
        let text = serde_json::to_string(&RemoteEvent::Oversized).unwrap();
        assert_eq!(text, r#"{"kind":"oversized"}"#);
        assert_eq!(
            serde_json::from_str::<RemoteEvent>(&text).unwrap(),
            RemoteEvent::Oversized
        );
    }

    #[test]
    fn the_entry_kinds_decode_to_their_own_rows() {
        let entries = [
            json!({ "Reasoning": { "text": "raw", "live": "safe", "streaming": true,
                "clipped": false, "ended": false } }),
            json!({ "Shell": { "command": "ls", "output": "a\n[exit 0]", "exit_code": 0 } }),
            json!({ "Attachment": "notes.txt" }),
        ]
        .map(|value| serde_json::from_value::<Entry>(value).unwrap());
        assert_eq!(entries[0].shown_reasoning(), Some("safe"));
        assert_eq!(
            entries[1],
            Entry::Shell {
                command: "ls".into(),
                output: "a\n[exit 0]".into(),
                exit_code: Some(0),
            }
        );
        assert_eq!(entries[2], Entry::Attachment("notes.txt".into()));
        let settled = Entry::Reasoning {
            text: "done".into(),
            live: String::new(),
            streaming: false,
            clipped: false,
            ended: true,
        };
        assert_eq!(settled.shown_reasoning(), Some("done"));
        assert_eq!(user("x").shown_reasoning(), None);
    }

    #[test]
    fn a_reasoning_entry_decodes_with_its_trailing_newlines_trimmed() {
        let streaming = serde_json::from_value::<Entry>(json!({
            "Reasoning": { "text": "raw\n", "live": "safe\n\n", "streaming": true,
                "clipped": false, "ended": false }
        }))
        .unwrap();
        assert_eq!(streaming.shown_reasoning(), Some("safe"));
        let settled = serde_json::from_value::<Entry>(json!({
            "Reasoning": { "text": "done\n\n", "live": "", "streaming": false,
                "clipped": false, "ended": true }
        }))
        .unwrap();
        assert_eq!(settled.shown_reasoning(), Some("done"));
    }

    #[test]
    fn every_entry_round_trips_through_json() {
        let entries = [
            user("a"),
            Entry::Assistant {
                text: "t".into(),
                streaming: true,
            },
            Entry::Tool {
                id: "i".into(),
                tool: "write".into(),
                summary: "s".into(),
                status: ToolStatus::Denied("no".into()),
                ordinal: 3,
                call: "c".into(),
                args: "depth: 1".into(),
                output: Some(ToolOutput {
                    text: "o".into(),
                    clipped: true,
                }),
                diff: Some(DiffPreview {
                    path: "p".into(),
                    added: 1,
                    removed: 1,
                    lines: vec![DiffLine {
                        kind: DiffKind::Added,
                        old_no: None,
                        new_no: Some(1),
                        text: "x".into(),
                    }],
                    hidden: 0,
                }),
            },
            Entry::Reasoning {
                text: "t".into(),
                live: "l".into(),
                streaming: true,
                clipped: true,
                ended: false,
            },
            Entry::Notice {
                severity: Severity::Warning,
                headline: "h".into(),
                hint: Some("hint".into()),
            },
            Entry::Attachment("f".into()),
            Entry::Error("e".into()),
            Entry::Shell {
                command: "ls".into(),
                output: "o".into(),
                exit_code: Some(2),
            },
        ];
        for entry in entries {
            let text = serde_json::to_string(&entry).unwrap();
            assert_eq!(serde_json::from_str::<Entry>(&text).unwrap(), entry);
        }
        for status in [
            ToolStatus::Pending,
            ToolStatus::Done,
            ToolStatus::Failed("f".into()),
            ToolStatus::Denied("d".into()),
            ToolStatus::Interrupted,
        ] {
            let text = serde_json::to_string(&status).unwrap();
            assert_eq!(serde_json::from_str::<ToolStatus>(&text).unwrap(), status);
        }
    }

    #[test]
    fn agent_fields_decode_and_unknown_ones_are_ignored() {
        let state = json!({
            "entries": [],
            "agent_entries": { "a1": [{ "User": "hi" }] },
            "status": { "agents": [
                { "id": null, "name": "main", "status": "running", "future": 1 },
                { "id": "a1", "name": "worker", "parent": null, "agent_type": "general",
                  "model": "m", "status": "idle", "depth": 1, "spend": "3 tok", "idle": true },
            ], "queued": ["next"], "goal": [90, false],
            "todos": [{ "content": "x", "status": "in_progress" }] },
            "dialog": null,
        });
        let snapshot = Snapshot::parse(&state.to_string()).unwrap();
        assert_eq!(snapshot.agent_entries["a1"], vec![user("hi")]);
        let status = snapshot.status.unwrap();
        assert_eq!(status.agents.len(), 2);
        assert_eq!(status.agents[0].id, None);
        assert_eq!(status.agents[1].id.as_deref(), Some("a1"));
        assert!(status.agents[1].idle);
        assert_eq!(status.queued, ["next"]);
        assert_eq!(status.goal, Some((90, false)));
        assert_eq!(status.todos[0].status, TodoStatus::InProgress);
    }

    #[test]
    fn a_snapshot_without_agent_entries_parses() {
        let snapshot = Snapshot::parse(r#"{"entries":[],"status":null,"dialog":null}"#).unwrap();
        assert!(snapshot.agent_entries.is_empty());
        assert_eq!(Snapshot::parse("{}").unwrap(), Snapshot::default());
    }

    #[test]
    fn a_snapshot_carries_the_projects_repository_and_an_old_one_parses_as_none() {
        let snapshot = Snapshot::parse(r#"{"entries":[],"github":"acme/proj"}"#).unwrap();
        assert_eq!(snapshot.github.as_deref(), Some("acme/proj"));
        let old = Snapshot::parse(r#"{"entries":[]}"#).unwrap();
        assert_eq!(old.github, None);
        let wire = serde_json::to_value(Snapshot {
            github: Some("acme/proj".into()),
            ..Snapshot::default()
        })
        .unwrap();
        assert_eq!(wire["github"], "acme/proj");
    }

    #[test]
    fn events_without_an_agent_are_the_main_conversation_and_agent_gone_decodes() {
        assert_eq!(
            parse_event(json!({ "kind": "truncate", "len": 1 })),
            RemoteEvent::Truncate {
                len: 1,
                agent: None
            }
        );
        assert!(matches!(
            parse_event(json!({ "kind": "append", "at": 0, "text": "x", "agent": "a1" })),
            RemoteEvent::Append { agent: Some(a), streaming: false, .. } if a == "a1"
        ));
        assert_eq!(
            parse_event(json!({ "kind": "agent_gone", "agent": "a1" })),
            RemoteEvent::AgentGone { agent: "a1".into() }
        );
        assert_eq!(
            parse_event(json!({ "kind": "dialog" })),
            RemoteEvent::Dialog { dialog: None }
        );
    }

    #[test]
    fn a_main_event_has_no_agent_key_on_the_wire() {
        let event = RemoteEvent::Truncate {
            len: 1,
            agent: None,
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"kind":"truncate","len":1}"#
        );
    }

    #[test]
    fn an_approval_dialog_keeps_the_offered_choices() {
        let dialog: Dialog = serde_json::from_value(json!({
            "dialog": "approval", "id": 4, "tool": "bash", "agent": "", "agent_name": "",
            "summary": "ls", "reason": "r", "choices": ["allow once", "deny"],
            "preview": { "path": "a", "added": 1, "removed": 0, "hidden": 0,
                "lines": [{ "kind": "Added", "old_no": null, "new_no": 1, "text": "x" }] },
            "proposed_rule": null,
        }))
        .unwrap();
        let Dialog::Approval {
            id,
            choices,
            preview,
            args,
            ..
        } = dialog
        else {
            panic!("an approval");
        };
        assert_eq!(
            (id, choices),
            (4, vec!["allow once".to_string(), "deny".to_string()])
        );
        assert!(args.is_empty(), "an older host sends none");
        assert_eq!(preview.unwrap().lines[0].kind, DiffKind::Added);
        let bare: Dialog =
            serde_json::from_value(json!({ "dialog": "approval", "id": 1 })).unwrap();
        assert!(
            matches!(bare, Dialog::Approval { choices, args, .. } if choices.is_empty() && args.is_empty())
        );
    }

    #[test]
    fn a_question_reads_either_spelling_of_multi_select() {
        for key in ["multiSelect", "multi_select"] {
            let question: Question =
                serde_json::from_value(json!({ "question": "q", key: true })).unwrap();
            assert!(question.multi_select);
        }
        let text = serde_json::to_string(&Question {
            multi_select: true,
            ..Question::default()
        })
        .unwrap();
        assert!(text.contains("multiSelect"), "{text}");
    }

    #[test]
    fn set_replaces_in_range_pushes_at_the_end_and_ignores_past_it() {
        let mut t = Transcripts::default();
        assert_eq!(
            apply_event(&mut t, set(0, user("a"), None)),
            Applied::Transcript
        );
        apply_event(&mut t, set(1, user("b"), None));
        apply_event(&mut t, set(5, user("far"), None));
        apply_event(&mut t, set(0, user("A"), None));
        assert_eq!(t.main, [user("A"), user("b")]);
    }

    #[test]
    fn append_extends_an_assistant_entry_only() {
        let mut t = Transcripts::default();
        apply_event(
            &mut t,
            set(
                0,
                Entry::Assistant {
                    text: "he".into(),
                    streaming: true,
                },
                None,
            ),
        );
        apply_event(&mut t, set(1, user("u"), None));
        for at in [0, 1] {
            apply_event(
                &mut t,
                RemoteEvent::Append {
                    at,
                    text: "llo".into(),
                    streaming: false,
                    agent: None,
                },
            );
        }
        assert_eq!(
            t.main,
            [
                Entry::Assistant {
                    text: "hello".into(),
                    streaming: false
                },
                user("u")
            ]
        );
    }

    #[test]
    fn only_a_main_truncate_to_zero_that_cut_entries_is_cleared() {
        let truncate = |len, agent: Option<&str>| RemoteEvent::Truncate {
            len,
            agent: agent.map(String::from),
        };
        let mut t = Transcripts::default();
        apply_event(&mut t, set(0, user("a"), None));
        apply_event(&mut t, set(1, user("b"), None));
        assert_eq!(apply_event(&mut t, truncate(1, None)), Applied::Transcript);
        assert_eq!(t.main.len(), 1);
        assert_eq!(
            apply_event(&mut t, truncate(0, Some("a1"))),
            Applied::Transcript
        );
        assert_eq!(apply_event(&mut t, truncate(0, None)), Applied::Cleared);
        assert_eq!(apply_event(&mut t, truncate(0, None)), Applied::Transcript);
    }

    #[test]
    fn an_agent_transcript_starts_on_first_mention_and_goes_with_agent_gone() {
        let mut t = Transcripts::default();
        apply_event(&mut t, set(0, user("x"), Some("a1")));
        assert_eq!(t.agents["a1"], [user("x")]);
        apply_event(
            &mut t,
            RemoteEvent::Truncate {
                len: 0,
                agent: Some("a2".into()),
            },
        );
        assert!(t.agents["a2"].is_empty());
        apply_event(&mut t, RemoteEvent::AgentGone { agent: "a1".into() });
        assert!(!t.agents.contains_key("a1"));
    }

    #[test]
    fn status_and_dialog_events_are_handed_back_and_unknown_ones_ignored() {
        let mut t = Transcripts::default();
        assert!(matches!(
            apply_event(
                &mut t,
                RemoteEvent::Status {
                    status: Box::default()
                }
            ),
            Applied::Status(_)
        ));
        assert_eq!(
            apply_event(&mut t, RemoteEvent::Dialog { dialog: None }),
            Applied::Dialog(None)
        );
        assert_eq!(apply_event(&mut t, RemoteEvent::Unknown), Applied::Ignored);
        assert_eq!(
            apply_event(&mut t, RemoteEvent::Oversized),
            Applied::Ignored
        );
    }

    #[test]
    fn a_snapshot_replaces_everything_and_drops_agents_it_lacks() {
        let mut t = Transcripts::default();
        apply_event(&mut t, set(0, user("stale"), None));
        apply_event(&mut t, set(0, user("old"), Some("gone")));
        apply_event(&mut t, set(0, user("old"), Some("kept")));
        let snapshot = Snapshot {
            entries: vec![user("fresh")],
            agent_entries: BTreeMap::from([("kept".to_string(), vec![user("new"), user("two")])]),
            status: Some(Status {
                running: true,
                ..Status::default()
            }),
            dialog: Some(Dialog::HostOnly { what: "x".into() }),
            github: None,
        };
        let (status, dialog) = apply_snapshot(&mut t, snapshot);
        assert_eq!(t.main, [user("fresh")]);
        assert_eq!(t.agents.keys().collect::<Vec<_>>(), ["kept"]);
        assert_eq!(t.agents["kept"], [user("new"), user("two")]);
        assert!(status.unwrap().running);
        assert!(matches!(dialog, Some(Dialog::HostOnly { .. })));
    }
}
