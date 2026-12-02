//! Fontaine's events to ACP `session/update`s, and the client's prompt blocks to the text of a
//! prompt. The translator is pure: it takes the run's events and returns the updates to send, so
//! the shapes are tested without a stream.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent_client_protocol_schema::v1::{
    ContentBlock, ContentChunk, Diff, EmbeddedResourceResource, NoticeSeverity, Plan, PlanEntry,
    PlanEntryPriority, PlanEntryStatus, SessionUpdate, StopReason, TextContent, ToolCall,
    ToolCallContent, ToolCallId, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind as AcpKind, UsageUpdate,
};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::audit::Decision;
use fontaine_sdk::core::export::typed_by_user;
use fontaine_sdk::core::permissions::summarize;
use fontaine_sdk::core::preview::{DiffKind, DiffPreview};
use fontaine_sdk::core::turn::SessionEvent;
use fontaine_sdk::events::Subtype;
use fontaine_sdk::run::{EventSink, PauseObserver, ResultInfo};
use fontaine_sdk::tools::descriptor::{self, Specifier, ToolKind};
use fontaine_sdk::tools::gate::ROOT_AGENT;
use rig_core::conversation::Conversation;
use rig_core::message::{AssistantContent, Message, ToolResultContent, UserContent};
use serde_json::Value;

use super::session::Shared;
use super::wire::{self, RpcError};

/// The longest title a tool call gets, in characters.
const TITLE_CHARS: usize = 120;

fn text_block(text: impl Into<String>) -> ContentBlock {
    ContentBlock::Text(TextContent::new(text))
}

fn chunk(text: &str) -> ContentChunk {
    ContentChunk::new(text_block(text))
}

/// The tool's Claude-style name and what the call is about, cut to one line's worth.
pub fn tool_title(tool: &str, args: &Value) -> String {
    let title = format!(
        "{} {}",
        descriptor::claude_name(tool),
        summarize(tool, args)
    );
    let mut chars = title.chars();
    let mut cut: String = chars.by_ref().take(TITLE_CHARS).collect();
    if chars.next().is_some() {
        cut.pop();
        cut.push('…');
    }
    cut
}

pub fn kind_of(tool: &str) -> AcpKind {
    match descriptor::find(tool).map_or(ToolKind::Other, |row| row.kind) {
        ToolKind::Read => AcpKind::Read,
        ToolKind::Search => AcpKind::Search,
        ToolKind::Edit => AcpKind::Edit,
        ToolKind::Execute => AcpKind::Execute,
        ToolKind::Fetch => AcpKind::Fetch,
        ToolKind::Think => AcpKind::Think,
        ToolKind::Other => AcpKind::Other,
    }
}

fn absolute(root: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

/// The file a call names, so the editor can follow the agent. A read's `offset` is the line it
/// starts at.
pub fn locations(root: &Path, tool: &str, args: &Value) -> Vec<ToolCallLocation> {
    let names_a_path = descriptor::find(tool).is_some_and(|row| row.specifier == Specifier::Path);
    let Some(path) = args
        .get("path")
        .and_then(Value::as_str)
        .filter(|_| names_a_path)
    else {
        return Vec::new();
    };
    let mut location = ToolCallLocation::new(absolute(root, path));
    if tool == "read"
        && let Some(line) = args
            .get("offset")
            .and_then(Value::as_u64)
            .and_then(|line| u32::try_from(line).ok())
            .filter(|line| *line >= 1)
    {
        location = location.line(line);
    }
    vec![location]
}

/// The change as ACP diffs. A hunk view stands where ACP means whole files: the preview is split
/// at its gaps and each hunk is one item, so distant hunks never look adjacent. The text is the
/// sanitized display text and the client never applies it.
pub fn diff_content(root: &Path, preview: &DiffPreview) -> Vec<ToolCallContent> {
    let path = absolute(root, &preview.path);
    let created = !preview.lines.is_empty() && preview.lines.iter().all(|l| l.old_no.is_none());
    let mut out = Vec::new();
    let mut old: Vec<&str> = Vec::new();
    let mut new: Vec<&str> = Vec::new();
    let flush = |old: &mut Vec<&str>, new: &mut Vec<&str>, out: &mut Vec<ToolCallContent>| {
        if old.is_empty() && new.is_empty() {
            return;
        }
        let diff = Diff::new(path.clone(), new.join("\n"));
        out.push(ToolCallContent::Diff(if created {
            diff
        } else {
            diff.old_text(old.join("\n"))
        }));
        old.clear();
        new.clear();
    };
    for line in &preview.lines {
        match line.kind {
            DiffKind::Gap => flush(&mut old, &mut new, &mut out),
            DiffKind::Context => {
                old.push(&line.text);
                new.push(&line.text);
            }
            DiffKind::Removed => old.push(&line.text),
            DiffKind::Added => new.push(&line.text),
        }
    }
    flush(&mut old, &mut new, &mut out);
    if preview.hidden > 0 && !out.is_empty() {
        out.push(ToolCallContent::from(text_block(format!(
            "{} more changed lines are not shown",
            preview.hidden
        ))));
    }
    out
}

fn status_of(status: &str) -> PlanEntryStatus {
    match status {
        "completed" => PlanEntryStatus::Completed,
        "in_progress" => PlanEntryStatus::InProgress,
        _ => PlanEntryStatus::Pending,
    }
}

/// The task list a `todo_write` call carries, as the client's plan.
fn plan_of(args: &Value) -> Option<Plan> {
    let todos = args.get("todos")?.as_array()?;
    Some(Plan::new(
        todos
            .iter()
            .filter_map(|todo| {
                Some(PlanEntry::new(
                    todo.get("content")?.as_str()?,
                    PlanEntryPriority::Medium,
                    status_of(todo.get("status")?.as_str()?),
                ))
            })
            .collect(),
    ))
}

fn update(id: &str, fields: ToolCallUpdateFields) -> SessionUpdate {
    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(ToolCallId::new(id), fields))
}

/// What the run's events become, with the state the translation needs between them.
pub struct Translator {
    root: PathBuf,
    window: Option<u64>,
    /// Calls announced and not yet answered, oldest first.
    open: Vec<String>,
    /// What each open call's diff said, which its final update must keep: an update's content
    /// replaces the call's.
    diffs: HashMap<String, Vec<ToolCallContent>>,
    streamed_text: bool,
    streamed_thought: bool,
}

impl Translator {
    pub fn new(root: PathBuf) -> Translator {
        Translator {
            root,
            window: None,
            open: Vec::new(),
            diffs: HashMap::new(),
            streamed_text: false,
            streamed_thought: false,
        }
    }

    pub fn set_window(&mut self, window: Option<u64>) {
        self.window = window;
    }

    pub fn event(&mut self, event: &SessionEvent) -> Vec<SessionUpdate> {
        match event {
            SessionEvent::AssistantDelta(text) => {
                self.streamed_text = true;
                vec![SessionUpdate::AgentMessageChunk(chunk(text))]
            }
            SessionEvent::Assistant(text) => {
                if std::mem::take(&mut self.streamed_text) {
                    return Vec::new();
                }
                vec![SessionUpdate::AgentMessageChunk(chunk(text))]
            }
            SessionEvent::ReasoningDelta(text) => {
                self.streamed_thought = true;
                vec![SessionUpdate::AgentThoughtChunk(chunk(text))]
            }
            SessionEvent::Reasoning(text) => {
                if std::mem::take(&mut self.streamed_thought) {
                    return Vec::new();
                }
                vec![SessionUpdate::AgentThoughtChunk(chunk(text))]
            }
            SessionEvent::ToolCall { id, tool, args } => {
                self.open.push(id.clone());
                let mut out = vec![SessionUpdate::ToolCall(
                    ToolCall::new(ToolCallId::new(id.as_str()), tool_title(tool, args))
                        .kind(kind_of(tool))
                        .status(ToolCallStatus::Pending)
                        .raw_input(args.clone())
                        .locations(locations(&self.root, tool, args)),
                )];
                if tool == "todo_write"
                    && let Some(plan) = plan_of(args)
                {
                    out.push(SessionUpdate::Plan(plan));
                }
                out
            }
            SessionEvent::Decision(record) => {
                // Subagent decisions reach the root feed too; their calls are shown as their
                // parent's `agent` call.
                if record.agent_id != ROOT_AGENT || record.decision != Decision::Allow {
                    return Vec::new();
                }
                match &record.tool_use_id {
                    Some(id) if self.open.contains(id) => vec![update(
                        id,
                        ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
                    )],
                    _ => Vec::new(),
                }
            }
            SessionEvent::ToolPreview { id, preview } => {
                if !self.open.contains(id) {
                    return Vec::new();
                }
                let content = diff_content(&self.root, preview);
                if content.is_empty() {
                    return Vec::new();
                }
                self.diffs.insert(id.clone(), content.clone());
                vec![update(id, ToolCallUpdateFields::new().content(content))]
            }
            SessionEvent::ToolResult {
                id, success, text, ..
            } => {
                let Some(at) = self.open.iter().position(|open| open == id) else {
                    return Vec::new();
                };
                self.open.remove(at);
                let mut content = self.diffs.remove(id).unwrap_or_default();
                content.push(ToolCallContent::from(text_block(text.as_str())));
                vec![update(
                    id,
                    ToolCallUpdateFields::new()
                        .status(if *success {
                            ToolCallStatus::Completed
                        } else {
                            ToolCallStatus::Failed
                        })
                        .content(content)
                        .raw_output(Value::String(text.clone())),
                )]
            }
            SessionEvent::Usage { usage, .. } => {
                match (usage.input_tokens.filter(|used| *used > 0), self.window) {
                    (Some(used), Some(size)) => {
                        vec![SessionUpdate::UsageUpdate(UsageUpdate::new(used, size))]
                    }
                    _ => Vec::new(),
                }
            }
        }
    }

    /// The turn is over: a call that never got its result, because the turn was stopped under
    /// it, ends as failed.
    pub fn close_open(&mut self) -> Vec<SessionUpdate> {
        self.diffs.clear();
        // A turn cut off after its deltas never sends the whole message that would clear these.
        self.streamed_text = false;
        self.streamed_thought = false;
        std::mem::take(&mut self.open)
            .iter()
            .map(|id| {
                update(
                    id,
                    ToolCallUpdateFields::new().status(ToolCallStatus::Failed),
                )
            })
            .collect()
    }
}

/// How a turn's result answers its `session/prompt`.
pub fn stop_of(info: &ResultInfo<'_>) -> Result<StopReason, RpcError> {
    stop_for(info.interrupted, info.outcome)
}

fn stop_for(
    interrupted: bool,
    outcome: &fontaine_sdk::events::Outcome,
) -> Result<StopReason, RpcError> {
    if interrupted {
        return Ok(StopReason::Cancelled);
    }
    let message = |default: &str| {
        wire::internal(
            outcome
                .error
                .clone()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| default.to_string()),
        )
    };
    match outcome.subtype {
        Subtype::Success => Ok(StopReason::EndTurn),
        Subtype::MaxTurns => Ok(StopReason::MaxTurnRequests),
        Subtype::MaxBudget => Err(message("the budget was spent")),
        Subtype::UsageLimit => Err(message("an account's usage limit ended the session")),
        Subtype::Execution => Err(message("the turn failed")),
    }
}

/// Writes the updates of a run to the client.
pub struct AcpSink {
    shared: Arc<Shared>,
    translator: Translator,
}

impl AcpSink {
    pub fn new(shared: Arc<Shared>, root: PathBuf) -> AcpSink {
        AcpSink {
            shared,
            translator: Translator::new(root),
        }
    }

    fn send(&self, updates: Vec<SessionUpdate>) {
        for update in updates {
            self.shared.channel.update(update);
        }
    }
}

impl EventSink for AcpSink {
    fn notice(&mut self, message: &str) {
        self.shared.channel.notice(NoticeSeverity::Info, message);
    }

    fn session_start(&mut self, _runtime: &AgentRuntime, _data_dir: &Path) {}

    fn turn_start(&mut self, runtime: &AgentRuntime, _data_dir: &Path) {
        let window = runtime
            .models
            .main
            .completion
            .spec()
            .and_then(|spec| spec.context_window)
            .map(u64::from);
        self.translator.set_window(window);
    }

    fn event(&mut self, _session_id: &str, event: &SessionEvent) {
        let updates = self.translator.event(event);
        self.send(updates);
    }

    fn goal_evaluation(
        &mut self,
        _session_id: &str,
        _judgment: Option<fontaine_sdk::core::goal::Judgment>,
        reason: &str,
        evaluations: u32,
    ) {
        self.shared.channel.notice(
            NoticeSeverity::Info,
            &format!("goal evaluation {evaluations}: {reason}"),
        );
    }

    fn wants_account_usage(&self) -> bool {
        false
    }

    fn result(&mut self, info: &ResultInfo<'_>) {
        let closing = self.translator.close_open();
        self.send(closing);
        let stop = stop_of(info);
        if info.outcome.subtype == Subtype::UsageLimit {
            let why = stop
                .as_ref()
                .err()
                .map_or_else(String::new, |e| e.message.clone());
            self.shared
                .end(format!("the session ended at a usage limit: {why}"));
        }
        // Every update is queued before the answer, which is queued by the handler awaiting this.
        self.shared.finish_prompt(stop);
    }

    fn usage_observer(&self, _session_id: &str) -> Option<PauseObserver> {
        None
    }
}

fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut at = 0;
    while at < raw.len() {
        if raw[at] == b'%'
            && let Some(hex) = rest.get(at + 1..at + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            bytes.push(byte);
            at += 3;
        } else {
            bytes.push(raw[at]);
            at += 1;
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    // `/C:/dir` is a Windows drive path.
    let drive = text.as_bytes();
    let text = if drive.len() >= 3 && drive[2] == b':' && drive[1].is_ascii_alphabetic() {
        text[1..].to_string()
    } else {
        text
    };
    Some(PathBuf::from(text))
}

fn link_text(name: &str, uri: &str, roots: &[PathBuf]) -> String {
    let Some(path) = file_uri_path(uri) else {
        return format!("[{name}]({uri})");
    };
    let Some(root) = roots.iter().find(|root| path.starts_with(root)) else {
        return format!("[{name}]({uri})");
    };
    if roots.first() == Some(root) {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        format!("@{}", relative.display())
    } else {
        format!("@{}", path.display())
    }
}

/// The prompt a `session/prompt`'s blocks make. Images and audio are refused because the
/// capabilities say they are not accepted; so is a binary resource, which has no text.
pub fn prompt_text(blocks: &[ContentBlock], roots: &[PathBuf]) -> Result<String, RpcError> {
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            ContentBlock::Text(text) => parts.push(text.text.clone()),
            ContentBlock::ResourceLink(link) => parts.push(link_text(&link.name, &link.uri, roots)),
            ContentBlock::Resource(resource) => match &resource.resource {
                EmbeddedResourceResource::TextResourceContents(text) => parts.push(format!(
                    "<context uri=\"{}\">\n{}\n</context>",
                    text.uri.replace('"', "&quot;"),
                    text.text
                )),
                _ => {
                    return Err(wire::invalid_params(
                        "a binary resource cannot be sent: Fontaine prompts are text",
                    ));
                }
            },
            ContentBlock::Image(_) => {
                return Err(wire::invalid_params("images are not accepted in a prompt"));
            }
            ContentBlock::Audio(_) => {
                return Err(wire::invalid_params("audio is not accepted in a prompt"));
            }
            _ => {
                return Err(wire::invalid_params("this kind of content is not accepted"));
            }
        }
    }
    let text = parts.join("\n");
    if text.trim().is_empty() {
        return Err(wire::invalid_params("the prompt is empty"));
    }
    Ok(text)
}

fn result_text(content: &[ToolResultContent]) -> String {
    content
        .iter()
        .filter_map(|item| match item {
            ToolResultContent::Text(text) => Some(text.text.clone()),
            ToolResultContent::Json { value } => Some(value.to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The stored conversation as the updates a client replays: what the user typed, what the model
/// said and thought, and each tool call with the outcome it had. Nothing runs again.
pub fn replay(conversation: &Conversation, root: &Path) -> Vec<SessionUpdate> {
    let mut results: HashMap<String, (bool, String)> = HashMap::new();
    for entry in conversation.entries() {
        if let Message::User { content } = entry.message {
            for item in content {
                if let UserContent::ToolResult(result) = item {
                    results.insert(
                        result.call.wire().into_owned(),
                        (result.is_error, result_text(&result.content)),
                    );
                }
            }
        }
    }
    let mut out = Vec::new();
    for entry in conversation.entries() {
        match entry.message {
            Message::User { content } if typed_by_user(&entry) => {
                for item in content {
                    if let UserContent::Text(text) = item {
                        out.push(SessionUpdate::UserMessageChunk(chunk(&text.text)));
                    }
                }
            }
            Message::Assistant(message) => {
                for item in &message.content {
                    match item {
                        AssistantContent::Text(text) => {
                            out.push(SessionUpdate::AgentMessageChunk(chunk(&text.text)));
                        }
                        AssistantContent::Reasoning(reasoning) if !reasoning.redacted => {
                            out.push(SessionUpdate::AgentThoughtChunk(chunk(&reasoning.text)));
                        }
                        AssistantContent::ToolCall(call) => {
                            let tool = call.function.name.as_str();
                            let args = Value::Object(call.function.arguments.clone());
                            let id = call.id.wire().into_owned();
                            let mut shown = ToolCall::new(
                                ToolCallId::new(id.as_str()),
                                tool_title(tool, &args),
                            )
                            .kind(kind_of(tool))
                            .raw_input(args.clone())
                            .locations(locations(root, tool, &args));
                            shown = match results.get(&id) {
                                Some((is_error, text)) => shown
                                    .status(if *is_error {
                                        ToolCallStatus::Failed
                                    } else {
                                        ToolCallStatus::Completed
                                    })
                                    .content(vec![ToolCallContent::from(text_block(text.as_str()))])
                                    .raw_output(Value::String(text.clone())),
                                None => shown.status(ToolCallStatus::Failed),
                            };
                            out.push(SessionUpdate::ToolCall(shown));
                            if tool == "todo_write"
                                && let Some(plan) = plan_of(&args)
                            {
                                out.push(SessionUpdate::Plan(plan));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn update_json(update: &SessionUpdate) -> Value {
        serde_json::to_value(update).expect("an update serializes")
    }

    use agent_client_protocol_schema::v1::{ImageContent, ResourceLink, TextResourceContents};
    use fontaine_sdk::core::audit::DecisionRecord;
    use fontaine_sdk::core::preview::DiffLine;
    use fontaine_sdk::core::tier::Tier;
    use fontaine_sdk::core::turn::SessionEvent;

    fn root() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from("C:\\work")
        } else {
            PathBuf::from("/work")
        }
    }

    fn call(id: &str, tool: &str, args: Value) -> SessionEvent {
        SessionEvent::ToolCall {
            id: id.into(),
            tool: tool.into(),
            args,
        }
    }

    fn translate(events: &[SessionEvent]) -> Vec<Value> {
        let mut t = Translator::new(root());
        t.set_window(Some(200_000));
        events
            .iter()
            .flat_map(|event| t.event(event))
            .map(|u| update_json(&u))
            .collect()
    }

    fn line(kind: DiffKind, old: Option<usize>, new: Option<usize>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_no: old,
            new_no: new,
            text: text.into(),
        }
    }

    #[test]
    fn a_delta_stream_sends_its_text_once_and_a_whole_message_sends_itself() {
        let out = translate(&[
            SessionEvent::AssistantDelta("he".into()),
            SessionEvent::AssistantDelta("llo".into()),
            SessionEvent::Assistant("hello".into()),
            SessionEvent::Assistant("again".into()),
        ]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["sessionUpdate"], "agent_message_chunk");
        assert_eq!(out[0]["content"]["text"], "he");
        assert_eq!(out[2]["content"]["text"], "again");
    }

    #[test]
    fn reasoning_follows_the_same_delta_rule_as_thoughts() {
        let out = translate(&[
            SessionEvent::ReasoningDelta("hm".into()),
            SessionEvent::Reasoning("hm".into()),
            SessionEvent::Reasoning("whole".into()),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["sessionUpdate"], "agent_thought_chunk");
        assert_eq!(out[1]["content"]["text"], "whole");
    }

    #[test]
    fn a_tool_call_is_announced_pending_with_its_kind_title_input_and_location() {
        let out = translate(&[call(
            "t1",
            "read",
            json!({"path": "src/main.rs", "offset": 12}),
        )]);
        assert_eq!(out.len(), 1);
        let announced = &out[0];
        assert_eq!(announced["sessionUpdate"], "tool_call");
        assert_eq!(announced["toolCallId"], "t1");
        assert_eq!(announced["title"], "Read src/main.rs");
        assert_eq!(announced["kind"], "read");
        // Pending is the schema's default, so it is left off the wire.
        assert!(announced["status"].is_null() || announced["status"] == "pending");
        assert_eq!(announced["rawInput"]["path"], "src/main.rs");
        let location = &announced["locations"][0];
        assert_eq!(
            location["path"].as_str().unwrap(),
            root().join("src/main.rs").to_str().unwrap()
        );
        assert_eq!(location["line"], 12);
    }

    #[test]
    fn a_long_title_is_cut() {
        let command = "x".repeat(400);
        let title = tool_title("shell", &json!({ "command": command }));
        assert_eq!(title.chars().count(), TITLE_CHARS);
        assert!(title.starts_with("Bash xxx") && title.ends_with('…'));
    }

    #[test]
    fn an_mcp_tool_is_other_and_keeps_its_name() {
        let out = translate(&[call("t1", "mcp__srv__tool", json!({"a": 1}))]);
        assert!(out[0]["kind"].is_null() || out[0]["kind"] == "other");
        assert!(
            out[0]["title"]
                .as_str()
                .unwrap()
                .starts_with("mcp__srv__tool")
        );
        assert!(out[0].get("locations").is_none_or(|l| l == &json!([])));
    }

    fn decision(agent: &str, id: &str, decision: Decision) -> SessionEvent {
        let mut record = DecisionRecord::new(
            "s".into(),
            agent.into(),
            "read".into(),
            String::new(),
            Tier::AllowRule,
            decision,
            "manual".into(),
            true,
        );
        record.tool_use_id = Some(id.into());
        SessionEvent::Decision(Box::new(record))
    }

    #[test]
    fn only_a_root_allow_decision_moves_a_call_to_in_progress() {
        let out = translate(&[
            call("t1", "read", json!({"path": "a"})),
            decision(ROOT_AGENT, "t1", Decision::Prompt),
            decision(ROOT_AGENT, "t1", Decision::Deny),
            decision("agent-2", "t1", Decision::Allow),
            decision(ROOT_AGENT, "unknown", Decision::Allow),
            decision(ROOT_AGENT, "t1", Decision::Allow),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["sessionUpdate"], "tool_call_update");
        assert_eq!(out[1]["status"], "in_progress");
    }

    #[test]
    fn a_result_completes_or_fails_the_call_with_its_text() {
        let out = translate(&[
            call("t1", "shell", json!({"command": "ls"})),
            SessionEvent::ToolResult {
                id: "t1".into(),
                tool: "shell".into(),
                success: false,
                text: "boom".into(),
            },
            // A result for a call that was never announced is not shown.
            SessionEvent::ToolResult {
                id: "other".into(),
                tool: "shell".into(),
                success: true,
                text: "x".into(),
            },
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["status"], "failed");
        assert_eq!(out[1]["content"][0]["content"]["text"], "boom");
        assert_eq!(out[1]["rawOutput"], "boom");
    }

    #[test]
    fn todo_write_also_sends_the_plan() {
        let out = translate(&[call(
            "t1",
            "todo_write",
            json!({"todos": [
                {"content": "a", "status": "completed"},
                {"content": "b", "status": "in_progress"},
                {"content": "c", "status": "pending"},
            ]}),
        )]);
        assert_eq!(out[0]["kind"], "think");
        assert_eq!(out[1]["sessionUpdate"], "plan");
        let entries = out[1]["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[1]["status"], "in_progress");
        assert_eq!(entries[1]["priority"], "medium");
    }

    #[test]
    fn usage_is_sent_only_when_the_window_and_the_input_are_known() {
        let mut usage = rig_core::completion::Usage::new();
        usage.input_tokens = Some(1234);
        let event = SessionEvent::Usage {
            usage,
            calls_tool: false,
        };
        let out = translate(std::slice::from_ref(&event));
        assert_eq!(out[0]["sessionUpdate"], "usage_update");
        assert_eq!(out[0]["used"], 1234);
        assert_eq!(out[0]["size"], 200_000);
        let mut t = Translator::new(root());
        assert!(t.event(&event).is_empty());
        t.set_window(Some(10));
        usage.input_tokens = None;
        assert!(
            t.event(&SessionEvent::Usage {
                usage,
                calls_tool: false
            })
            .is_empty()
        );
    }

    #[test]
    fn a_preview_is_a_diff_for_an_announced_call_and_the_result_keeps_it() {
        let preview = DiffPreview {
            path: "a.txt".into(),
            added: 1,
            removed: 1,
            lines: vec![
                line(DiffKind::Context, Some(1), Some(1), "keep"),
                line(DiffKind::Removed, Some(2), None, "old"),
                line(DiffKind::Added, None, Some(2), "new"),
            ],
            hidden: 0,
        };
        let out = translate(&[
            call("t1", "edit", json!({"path": "a.txt"})),
            SessionEvent::ToolPreview {
                id: "unannounced".into(),
                preview: Box::new(preview.clone()),
            },
            SessionEvent::ToolPreview {
                id: "t1".into(),
                preview: Box::new(preview),
            },
            SessionEvent::ToolResult {
                id: "t1".into(),
                tool: "edit".into(),
                success: true,
                text: "ok".into(),
            },
        ]);
        assert_eq!(out.len(), 3);
        let diff = &out[1]["content"][0];
        assert_eq!(diff["type"], "diff");
        assert_eq!(
            diff["path"].as_str().unwrap(),
            root().join("a.txt").to_str().unwrap()
        );
        assert_eq!(diff["oldText"], "keep\nold");
        assert_eq!(diff["newText"], "keep\nnew");
        let last = out[2]["content"].as_array().unwrap();
        assert_eq!(last.len(), 2);
        assert_eq!(last[0]["type"], "diff");
        assert_eq!(last[1]["type"], "content");
    }

    #[test]
    fn a_preview_splits_at_gaps_and_omits_old_text_for_a_new_file_and_says_what_is_hidden() {
        let abs = root().join("f.rs");
        let abs = abs.to_str().unwrap();
        let hunks = DiffPreview {
            path: abs.into(),
            added: 2,
            removed: 0,
            lines: vec![
                line(DiffKind::Context, Some(1), Some(1), "a"),
                line(DiffKind::Added, None, Some(2), "b"),
                line(DiffKind::Gap, None, None, ""),
                line(DiffKind::Context, Some(40), Some(41), "y"),
                line(DiffKind::Added, None, Some(42), "z"),
            ],
            hidden: 3,
        };
        let content = diff_content(&root(), &hunks);
        assert_eq!(content.len(), 3);
        let first = serde_json::to_value(&content[0]).unwrap();
        let second = serde_json::to_value(&content[1]).unwrap();
        assert_eq!(first["path"], abs);
        assert_eq!(first["oldText"], "a");
        assert_eq!(first["newText"], "a\nb");
        assert_eq!(second["oldText"], "y");
        let note = serde_json::to_value(&content[2]).unwrap();
        assert_eq!(
            note["content"]["text"],
            "3 more changed lines are not shown"
        );

        let created = DiffPreview {
            path: "new.txt".into(),
            added: 2,
            removed: 0,
            lines: vec![
                line(DiffKind::Added, None, Some(1), "one"),
                line(DiffKind::Added, None, Some(2), "two"),
            ],
            hidden: 0,
        };
        let content = diff_content(&root(), &created);
        let created = serde_json::to_value(&content[0]).unwrap();
        assert!(created.get("oldText").is_none_or(Value::is_null));
        assert_eq!(created["newText"], "one\ntwo");
    }

    #[test]
    fn a_turn_stopped_under_its_calls_closes_them_as_failed() {
        let mut t = Translator::new(root());
        let _ = t.event(&call("t1", "shell", json!({"command": "a"})));
        let _ = t.event(&call("t2", "shell", json!({"command": "b"})));
        let _ = t.event(&SessionEvent::ToolResult {
            id: "t1".into(),
            tool: "shell".into(),
            success: true,
            text: String::new(),
        });
        let closing: Vec<Value> = t.close_open().iter().map(update_json).collect();
        assert_eq!(closing.len(), 1);
        assert_eq!(closing[0]["toolCallId"], "t2");
        assert_eq!(closing[0]["status"], "failed");
        assert!(t.close_open().is_empty());
    }

    #[test]
    fn an_interrupted_turn_does_not_mute_the_next_turns_whole_messages() {
        let mut t = Translator::new(root());
        let _ = t.event(&SessionEvent::AssistantDelta("par".into()));
        let _ = t.event(&SessionEvent::ReasoningDelta("hm".into()));
        let _ = t.close_open();
        assert_eq!(t.event(&SessionEvent::Assistant("whole".into())).len(), 1);
        assert_eq!(t.event(&SessionEvent::Reasoning("whole".into())).len(), 1);
    }

    #[tokio::test]
    async fn a_usage_limit_ends_the_session_and_later_prompts_answer_its_reason() {
        use tokio::io::duplex;
        let mut outcome =
            fontaine_sdk::events::Outcome::interrupted(std::time::Instant::now(), vec![]);
        outcome.subtype = Subtype::UsageLimit;
        outcome.error = Some("limit reached".into());
        let stop = stop_for(false, &outcome);
        let why = stop.expect_err("a usage limit is an error").message;
        assert!(why.contains("limit reached"));

        struct Idle;
        impl crate::acp::router::Handler for Idle {
            fn request(
                &self,
                _: &Arc<crate::acp::router::Connection>,
                _: &str,
                _: Value,
            ) -> futures::future::BoxFuture<'static, crate::acp::router::Reply> {
                unreachable!("no request in this test")
            }
            fn notification(&self, _: &Arc<crate::acp::router::Connection>, _: &str, _: Value) {}
        }
        let (_client_in, stdin) = duplex(1 << 10);
        let (stdout, _client_out) = duplex(1 << 10);
        let conn = crate::acp::router::Connection::start(stdin, stdout, Arc::new(Idle));
        let channel = crate::acp::session::Channel::new(conn, "s1".into(), Default::default());
        let shared = Shared::new(channel, "m".into());
        shared.end(format!("the session ended at a usage limit: {why}"));
        let err = shared
            .begin_prompt("next".into())
            .expect_err("the session ended");
        assert!(err.message.contains("limit reached"));
    }

    fn roots() -> Vec<PathBuf> {
        vec![PathBuf::from("/work"), PathBuf::from("/extra")]
    }

    #[test]
    fn blocks_become_the_prompt_text_in_order() {
        let blocks = vec![
            ContentBlock::Text(TextContent::new("fix this")),
            ContentBlock::ResourceLink(ResourceLink::new("main.rs", "file:///work/src/main.rs")),
            ContentBlock::ResourceLink(ResourceLink::new("x.rs", "file:///extra/x.rs")),
            ContentBlock::ResourceLink(ResourceLink::new("outside", "file:///elsewhere/y.rs")),
            ContentBlock::ResourceLink(ResourceLink::new("site", "https://example.com/a")),
            ContentBlock::Resource(agent_client_protocol_schema::v1::EmbeddedResource::new(
                EmbeddedResourceResource::TextResourceContents(TextResourceContents::new(
                    "let x = 1;",
                    "file:///work/src/a \"q\".rs",
                )),
            )),
        ];
        let text = prompt_text(&blocks, &roots()).unwrap();
        let relative = Path::new("src").join("main.rs");
        assert_eq!(
            text,
            format!(
                "fix this\n@{}\n@/extra/x.rs\n[outside](file:///elsewhere/y.rs)\n\
             [site](https://example.com/a)\n<context uri=\"file:///work/src/a &quot;q&quot;.rs\">\nlet x = 1;\n</context>",
                relative.display()
            )
        );
    }

    #[test]
    fn a_file_uri_is_percent_decoded_and_a_windows_drive_loses_its_slash() {
        assert_eq!(
            file_uri_path("file:///work/a%20b.rs"),
            Some(PathBuf::from("/work/a b.rs"))
        );
        assert_eq!(
            file_uri_path("file:///C:/work/a.rs"),
            Some(PathBuf::from("C:/work/a.rs"))
        );
        assert_eq!(file_uri_path("https://x"), None);
        assert_eq!(file_uri_path("file://host/share"), None);
    }

    #[test]
    fn blocks_that_cannot_be_text_are_refused() {
        let image = ContentBlock::Image(ImageContent::new("AAAA", "image/png"));
        assert!(prompt_text(&[image], &roots()).is_err());
        let blob = ContentBlock::Resource(agent_client_protocol_schema::v1::EmbeddedResource::new(
            EmbeddedResourceResource::BlobResourceContents(
                agent_client_protocol_schema::v1::BlobResourceContents::new("AAAA", "file:///a"),
            ),
        ));
        assert!(prompt_text(&[blob], &roots()).is_err());
        assert!(prompt_text(&[], &roots()).is_err());
        assert!(prompt_text(&[ContentBlock::Text(TextContent::new("  "))], &roots()).is_err());
    }

    #[test]
    fn the_stored_conversation_replays_as_chunks_and_finished_tool_calls() {
        use rig_core::message::{
            AssistantMessage, CallId, Text, ToolCall as Call, ToolFunction, ToolName, ToolResult,
        };
        let call = |id: &str, name: &str, args: Value| {
            AssistantContent::ToolCall(Call::new(
                CallId::from_wire(id),
                ToolFunction::new(ToolName::new(name).unwrap(), args),
            ))
        };
        let mut conversation = Conversation::default();
        conversation.push(Message::user("hello"));
        conversation.push(Message::Assistant(AssistantMessage::new(vec![
            AssistantContent::Text(Text::from("let me look")),
            call("c1", "read", json!({"path": "a.rs"})),
            call("c2", "shell", json!({"command": "ls"})),
        ])));
        conversation.push(Message::User {
            content: vec![UserContent::ToolResult(ToolResult {
                call: CallId::from_wire("c1"),
                name: ToolName::new("read").unwrap(),
                content: vec![ToolResultContent::Text(Text::from("file text"))],
                is_error: false,
            })],
        });
        conversation.push(Message::assistant("done"));
        let out: Vec<Value> = replay(&conversation, &root())
            .iter()
            .map(update_json)
            .collect();
        let kinds: Vec<&str> = out
            .iter()
            .map(|u| u["sessionUpdate"].as_str().unwrap())
            .collect();
        // The tool result entry is not a user message.
        assert_eq!(
            kinds,
            [
                "user_message_chunk",
                "agent_message_chunk",
                "tool_call",
                "tool_call",
                "agent_message_chunk"
            ]
        );
        assert_eq!(out[0]["content"]["text"], "hello");
        assert_eq!(out[2]["status"], "completed");
        assert_eq!(out[2]["content"][0]["content"]["text"], "file text");
        // No result was stored for the second call.
        assert_eq!(out[3]["status"], "failed");
    }
}
