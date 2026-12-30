//! What a device renders from: a mirror of what the host's interface loop shows. The host never
//! ships rendered frames; it ships the transcript's entries, the status-bar state and the one
//! dialog that wants an answer, and the device paints them with the same renderers.
//!
//! The wire types live in `fontaine_remote::mirror`, shared with every device client. This module
//! converts the host's own types to them and computes the mirror by comparing the host's `App`
//! with what was last published, so every change the loop makes reaches devices without a second
//! render path.

use std::collections::BTreeMap;

use fontaine_remote::mirror::{
    self, AgentSummary, Dialog, RemoteEvent, Severity, Snapshot, Status, TodoStatus, ToolStatus,
};
use fontaine_sdk::core::notice::Severity as SdkSeverity;
use fontaine_sdk::core::preview::{DiffKind, DiffPreview};
use fontaine_sdk::tools::ask_user::Question;
use fontaine_sdk::tools::todo::{TodoItem, TodoStatus as SdkTodoStatus};

use crate::agent_list::depth_first;
use crate::agents_panel::{SpendView, row_label, spend_text};
use crate::app::App;
use crate::transcript::{self, Transcript};

/// Longest text field of a mirrored entry. A longer one is cut, and says so, so one frame can
/// never outgrow the host's frame cap.
pub(crate) const FIELD_CAP: usize = 256 * 1024;

const CUT_MARK: &str = "\n… [cut for the remote device]";

fn cap(text: &mut String) {
    if text.len() > FIELD_CAP {
        let mut end = FIELD_CAP;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str(CUT_MARK);
    }
}

fn cap_preview(preview: &mut mirror::DiffPreview) {
    cap(&mut preview.path);
    for line in &mut preview.lines {
        cap(&mut line.text);
    }
}

/// `dialog` with every text field within `FIELD_CAP`.
fn capped_dialog(mut dialog: Dialog) -> Dialog {
    match &mut dialog {
        Dialog::Approval {
            tool,
            agent,
            agent_name,
            summary,
            args,
            reason,
            choices,
            preview,
            proposed_rule,
            ..
        } => {
            for text in [tool, agent, agent_name, summary, args, reason] {
                cap(text);
            }
            choices.iter_mut().for_each(cap);
            if let Some(preview) = preview {
                cap_preview(preview);
            }
            if let Some(rule) = proposed_rule {
                cap(rule);
            }
        }
        Dialog::Question {
            agent, questions, ..
        } => {
            cap(agent);
            for question in questions {
                cap(&mut question.question);
                cap(&mut question.header);
                for option in &mut question.options {
                    cap(&mut option.label);
                    cap(&mut option.description);
                }
            }
        }
        Dialog::HostOnly { what } => cap(what),
        Dialog::Unknown => {}
    }
    dialog
}

/// `entry` with every text field within `FIELD_CAP`.
pub(crate) fn capped(entry: &mirror::Entry) -> mirror::Entry {
    use mirror::Entry;
    let mut entry = entry.clone();
    match &mut entry {
        Entry::User(text) | Entry::Attachment(text) | Entry::Error(text) | Entry::Other(text) => {
            cap(text)
        }
        Entry::Assistant { text, .. } => cap(text),
        Entry::Tool {
            summary,
            call,
            args,
            output,
            diff,
            ..
        } => {
            cap(summary);
            cap(call);
            cap(args);
            if let Some(diff) = diff {
                cap_preview(diff);
            }
            if let Some(output) = output {
                cap(&mut output.text);
            }
        }
        Entry::Reasoning { text, live, .. } => {
            cap(text);
            cap(live);
        }
        Entry::Notice { headline, hint, .. } => {
            cap(headline);
            if let Some(hint) = hint {
                cap(hint);
            }
        }
        Entry::Shell {
            command, output, ..
        } => {
            cap(command);
            cap(output);
        }
    }
    entry
}

pub(crate) fn preview_to_wire(preview: &DiffPreview) -> mirror::DiffPreview {
    mirror::DiffPreview {
        path: preview.path.clone(),
        added: preview.added,
        removed: preview.removed,
        lines: preview
            .lines
            .iter()
            .map(|line| mirror::DiffLine {
                kind: match line.kind {
                    DiffKind::Context => mirror::DiffKind::Context,
                    DiffKind::Added => mirror::DiffKind::Added,
                    DiffKind::Removed => mirror::DiffKind::Removed,
                    DiffKind::Gap => mirror::DiffKind::Gap,
                },
                old_no: line.old_no,
                new_no: line.new_no,
                text: line.text.clone(),
            })
            .collect(),
        hidden: preview.hidden,
    }
}

pub(crate) fn question_to_wire(question: &Question) -> mirror::Question {
    mirror::Question {
        question: question.question.clone(),
        header: question.header.clone(),
        options: question
            .options
            .iter()
            .map(|option| mirror::QuestionOption {
                label: option.label.clone(),
                description: option.description.clone(),
            })
            .collect(),
        multi_select: question.multi_select,
    }
}

pub(crate) fn todo_to_wire(item: &TodoItem) -> mirror::TodoItem {
    mirror::TodoItem {
        content: item.content.clone(),
        status: match item.status {
            SdkTodoStatus::Pending => TodoStatus::Pending,
            SdkTodoStatus::InProgress => TodoStatus::InProgress,
            SdkTodoStatus::Completed => TodoStatus::Completed,
        },
    }
}

/// The wire form of one transcript entry.
pub(crate) fn to_wire(entry: &transcript::Entry) -> mirror::Entry {
    use transcript::Entry as Host;
    match entry {
        Host::User(text) => mirror::Entry::User(text.clone()),
        Host::Assistant { text, streaming } => mirror::Entry::Assistant {
            text: text.clone(),
            streaming: *streaming,
        },
        Host::Tool {
            id,
            tool,
            summary,
            status,
            ordinal,
            call,
            args,
            output,
            diff,
        } => mirror::Entry::Tool {
            id: id.clone(),
            tool: tool.clone(),
            summary: summary.clone(),
            status: match status {
                transcript::ToolStatus::Pending => ToolStatus::Pending,
                transcript::ToolStatus::Done => ToolStatus::Done,
                transcript::ToolStatus::Failed(why) => ToolStatus::Failed(why.clone()),
                transcript::ToolStatus::Denied(why) => ToolStatus::Denied(why.clone()),
                transcript::ToolStatus::Interrupted => ToolStatus::Interrupted,
            },
            ordinal: *ordinal,
            call: call.clone(),
            args: args.clone(),
            output: output.as_ref().map(|o| mirror::ToolOutput {
                text: o.text.clone(),
                clipped: o.clipped,
            }),
            diff: diff.as_ref().map(preview_to_wire),
        },
        Host::Reasoning {
            text,
            live,
            streaming,
            clipped,
            ended,
            ..
        } => mirror::Entry::Reasoning {
            text: text.clone(),
            live: live.clone(),
            streaming: *streaming,
            clipped: *clipped,
            ended: *ended,
        },
        Host::Notice {
            severity,
            headline,
            hint,
        } => mirror::Entry::Notice {
            severity: match severity {
                SdkSeverity::Info => Severity::Info,
                SdkSeverity::Warning => Severity::Warning,
            },
            headline: headline.clone(),
            hint: hint.clone(),
        },
        Host::Attachment(name) => mirror::Entry::Attachment(name.clone()),
        Host::Error(text) => mirror::Entry::Error(text.clone()),
        Host::Shell {
            command,
            output,
            exit_code,
        } => mirror::Entry::Shell {
            command: command.clone(),
            output: output.clone(),
            exit_code: *exit_code,
        },
    }
}

/// Every agent of the tree in tree order, for the host to store where `status_of` can read it.
pub(crate) fn summarize_agents(rows: &[fontaine_sdk::agents::tree::AgentRow]) -> Vec<AgentSummary> {
    depth_first(rows)
        .into_iter()
        .map(|row| AgentSummary {
            id: Some(row.id.clone()),
            name: row.name.clone(),
            parent: row.parent.clone(),
            agent_type: row.agent_type.clone(),
            model: row.model.clone(),
            status: row_label(row.status, row.idle).to_string(),
            depth: row.depth,
            spend: spend_text(&SpendView {
                tokens: row.spend.tokens(),
                token_budget: row.budget.tokens,
                cost_usd: row.spend.cost_usd,
                cost_budget: row.budget.cost_usd,
                unpriced_tokens: row.spend.unpriced_tokens,
                estimated: row.spend.estimated,
            }),
            idle: row.idle,
        })
        .collect()
}

pub(crate) fn status_of(app: &App) -> Status {
    let agents = if app.agent_summaries.is_empty() {
        Vec::new()
    } else {
        let main = AgentSummary {
            id: None,
            name: "main".to_string(),
            parent: None,
            agent_type: String::new(),
            model: app.session.model.clone(),
            status: if app.running { "running" } else { "idle" }.to_string(),
            depth: 0,
            spend: String::new(),
            idle: !app.running,
        };
        std::iter::once(main)
            .chain(app.agent_summaries.iter().cloned())
            .collect()
    };
    Status {
        agents,
        mode: app.session.mode.as_str().to_string(),
        model: app.session.model.clone(),
        effort: app.session.effort.map(|effort| effort.to_string()),
        running: app.running,
        afk: app.session.afk,
        afk_stopped: app.session.afk_stopped,
        guardian_off: app.session.guardian_off,
        queued: app.session.queued.clone(),
        todos: app.todos.items().iter().map(todo_to_wire).collect(),
        cwd: app.status.cwd.display().to_string(),
        branch: app.status.branch.clone(),
        running_agents: app.status.running_agents,
        background_shells: app.status.background_shells,
        background_monitors: app.status.background_monitors,
        scheduled: app.status.scheduled,
        goal: app
            .status
            .goal
            .map(|(age, waiting)| (age.as_secs(), waiting)),
        modes: crate::statusbar::cycle_modes()
            .iter()
            .map(|mode| mode.as_str().to_string())
            .collect(),
        skills: app.device_skills.clone(),
        session: Some(app.status.session_identity.clone()),
        lines: true,
        images: app.device_images,
    }
}

/// What was last published of one transcript.
#[derive(Default)]
struct Mirrored {
    entries: Vec<mirror::Entry>,
    /// The transcript's change counter at the last comparison, to skip an unchanged transcript.
    changes: Option<u64>,
}

/// What was last published, and the comparison that finds what to publish next.
pub(crate) struct MirrorTracker {
    main: Mirrored,
    agents: BTreeMap<String, Mirrored>,
    status: Option<Status>,
    dialog: Option<Dialog>,
    /// The project's GitHub repository `(owner, name)` a device resolves bare `#N` against.
    github: Option<(String, String)>,
    /// Whether AFK was on when devices were last told.
    pub afk_told: bool,
}

impl MirrorTracker {
    pub(crate) fn new(afk: bool) -> MirrorTracker {
        MirrorTracker {
            main: Mirrored::default(),
            agents: BTreeMap::new(),
            status: None,
            dialog: None,
            github: None,
            afk_told: afk,
        }
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        Snapshot {
            entries: self.main.entries.clone(),
            agent_entries: self
                .agents
                .iter()
                .map(|(id, mirrored)| (id.clone(), mirrored.entries.clone()))
                .collect(),
            status: self.status.clone(),
            dialog: self.dialog.clone(),
            github: self
                .github
                .as_ref()
                .map(|(owner, name)| format!("{owner}/{name}")),
        }
    }

    /// The events that bring a device up to date with `app`, in order.
    pub(crate) fn diff(&mut self, app: &App) -> Vec<RemoteEvent> {
        let github = app
            .links
            .github()
            .map(|(owner, name)| (owner.to_string(), name.to_string()));
        if self.github != github {
            self.github = github;
        }
        let mut events = Vec::new();
        diff_transcript(&app.transcript, &mut self.main, None, &mut events);
        let gone: Vec<String> = self
            .agents
            .keys()
            .filter(|id| !app.agent_views.contains_key(*id))
            .cloned()
            .collect();
        for agent in gone {
            self.agents.remove(&agent);
            events.push(RemoteEvent::AgentGone { agent });
        }
        let mut views: Vec<_> = app.agent_views.iter().collect();
        views.sort_by_key(|(id, _)| id.as_str());
        for (id, view) in views {
            let mirrored = self.agents.entry(id.clone()).or_default();
            diff_transcript(&view.transcript, mirrored, Some(id), &mut events);
        }
        let status = status_of(app);
        if self.status.as_ref() != Some(&status) {
            self.status = Some(status.clone());
            events.push(RemoteEvent::Status {
                status: Box::new(status),
            });
        }
        let dialog = app.device_dialog().map(capped_dialog);
        if self.dialog != dialog {
            self.dialog = dialog.clone();
            events.push(RemoteEvent::Dialog { dialog });
        }
        events
    }
}

/// Publishes what changed in `transcript` since `mirrored`, tagged with `agent`.
fn diff_transcript(
    transcript: &Transcript,
    mirrored: &mut Mirrored,
    agent: Option<&str>,
    events: &mut Vec<RemoteEvent>,
) {
    let changes = transcript.changes();
    if mirrored.changes == Some(changes) {
        return;
    }
    mirrored.changes = Some(changes);
    let agent = || agent.map(str::to_string);
    let current: Vec<mirror::Entry> = transcript
        .mirror_entries()
        .into_iter()
        .map(|entry| capped(&to_wire(entry)))
        .collect();
    let entries = &mut mirrored.entries;
    if current.len() < entries.len() {
        events.push(RemoteEvent::Truncate {
            len: current.len(),
            agent: agent(),
        });
        entries.truncate(current.len());
    }
    for (at, entry) in current.into_iter().enumerate() {
        match entries.get(at) {
            Some(old) if *old == entry => continue,
            Some(mirror::Entry::Assistant { text: old, .. }) => {
                if let mirror::Entry::Assistant { text, streaming } = &entry
                    && text.len() > old.len()
                    && text.starts_with(old.as_str())
                {
                    events.push(RemoteEvent::Append {
                        at,
                        text: text[old.len()..].to_string(),
                        streaming: *streaming,
                        agent: agent(),
                    });
                    entries[at] = entry;
                    continue;
                }
            }
            _ => {}
        }
        events.push(RemoteEvent::Set {
            at,
            entry: entry.clone(),
            agent: agent(),
        });
        if at < entries.len() {
            entries[at] = entry;
        } else {
            entries.push(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use fontaine_sdk::core::config::PermissionMode;
    use fontaine_sdk::core::turn::SessionEvent;
    use serde_json::json;
    use tokio::sync::oneshot;

    use super::*;
    use crate::theme::Theme;
    use fontaine_remote::SessionIdentity;
    use fontaine_remote::mirror::{Entry, SkillSummary, ToolOutput};

    fn host() -> App {
        App::new(PermissionMode::Manual, "m".into())
    }

    #[test]
    fn the_wire_and_the_host_name_the_root_agent_alike() {
        assert_eq!(
            fontaine_remote::ROOT_AGENT,
            fontaine_sdk::tools::gate::ROOT_AGENT
        );
    }

    #[test]
    fn the_status_lists_the_cycle_modes_and_an_old_shape_still_parses() {
        let status = status_of(&host());
        assert_eq!(status.modes, ["manual", "acceptEdits", "auto", "afk"]);
        let mut json = serde_json::to_value(&status).unwrap();
        json.as_object_mut().unwrap().remove("modes");
        let old: Status = serde_json::from_value(json).unwrap();
        assert!(old.modes.is_empty());
    }

    #[test]
    fn the_status_carries_the_hosts_skills_and_an_old_shape_still_parses() {
        let mut app = host();
        app.device_skills = vec![SkillSummary {
            name: "review".into(),
            hint: String::new(),
        }];
        let status = status_of(&app);
        assert_eq!(status.skills, app.device_skills);
        let mut json = serde_json::to_value(&status).unwrap();
        json.as_object_mut().unwrap().remove("skills");
        let old: Status = serde_json::from_value(json).unwrap();
        assert!(old.skills.is_empty());
    }

    #[test]
    fn the_status_carries_the_session_identity_and_an_old_shape_still_parses() {
        let mut app = host();
        app.status.session_identity = SessionIdentity {
            computer: "box".into(),
            root: "/w/proj".into(),
            name: Some("docs".into()),
            task: None,
        };
        let status = status_of(&app);
        assert_eq!(status.session.as_ref(), Some(&app.status.session_identity));
        let mut json = serde_json::to_value(&status).unwrap();
        json.as_object_mut().unwrap().remove("session");
        let old: Status = serde_json::from_value(json).unwrap();
        assert_eq!(old.session, None);
    }

    fn lines(app: &App) -> Vec<String> {
        app.transcript
            .lines(60, &Theme::preset(Default::default()))
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    /// Applies what the host published to a device's app, through the wire encoding.
    fn deliver(client: &mut App, events: Vec<RemoteEvent>) {
        for event in events {
            let wire = serde_json::to_value(&event).expect("an event serializes");
            let back: RemoteEvent = serde_json::from_value(wire).expect("an event parses");
            assert_eq!(back, event);
            crate::remote::client_ui::apply_event(client, back);
        }
    }

    #[test]
    fn a_device_built_only_from_events_renders_the_host_transcript() {
        let mut host = host();
        let mut client = host_like();
        let mut tracker = MirrorTracker::new(false);
        let step = |host: &mut App, client: &mut App, tracker: &mut MirrorTracker| {
            deliver(client, tracker.diff(host));
            assert_eq!(lines(host), lines(client));
        };
        host.transcript.user("make a note".into());
        step(&mut host, &mut client, &mut tracker);
        for delta in ["Sure, ", "writing ", "it now."] {
            host.on_event(SessionEvent::AssistantDelta(delta.into()));
            step(&mut host, &mut client, &mut tracker);
        }
        host.on_event(SessionEvent::ToolCall {
            id: "c1".into(),
            tool: "write".into(),
            args: json!({ "path": "notes.txt", "content": "hello" }),
        });
        step(&mut host, &mut client, &mut tracker);
        host.on_event(SessionEvent::ToolResult {
            id: "c1".into(),
            tool: "write".into(),
            success: true,
            text: "wrote 5 bytes".into(),
        });
        step(&mut host, &mut client, &mut tracker);
        host.on_event(SessionEvent::ReasoningDelta("thinking about it".into()));
        step(&mut host, &mut client, &mut tracker);
        host.on_event(SessionEvent::Reasoning("thought about it".into()));
        host.transcript.error("a failure");
        host.transcript.notice("a note");
        host.transcript
            .shell("ls".into(), "a\nb\n[exit 0]".into(), Some(0));
        step(&mut host, &mut client, &mut tracker);
        host.on_event(SessionEvent::Assistant("done".into()));
        step(&mut host, &mut client, &mut tracker);
        // A shorter transcript (a rewind, a clear) reaches the device as a truncation.
        host.transcript.entries.truncate(2);
        host.transcript.touch();
        step(&mut host, &mut client, &mut tracker);
        assert_eq!(client.transcript.entries.len(), 2);
    }

    fn skill(name: &str, hint: &str) -> SkillSummary {
        SkillSummary {
            name: name.into(),
            hint: hint.into(),
        }
    }

    /// The skills the device would see in the one status event of `events`, through the wire.
    fn skills_on_the_wire(events: &[RemoteEvent]) -> Option<Vec<SkillSummary>> {
        let mut statuses = events.iter().filter_map(|event| {
            let wire = serde_json::to_string(event).expect("an event serializes");
            match serde_json::from_str::<RemoteEvent>(&wire).expect("an event parses") {
                RemoteEvent::Status { status } => Some(status.skills),
                _ => None,
            }
        });
        let first = statuses.next();
        assert!(statuses.next().is_none(), "more than one status event");
        first
    }

    #[test]
    fn host_skills_reach_the_device_completion_and_command_list_and_follow_changes() {
        use fontaine_android::commands::{DEVICE_COMMANDS, device_entries, line, suggestions};
        let mut host = host();
        let mut tracker = MirrorTracker::new(false);
        host.device_skills = vec![skill("dev-skills:review", "[pr]"), skill("ship", "")];
        let skills =
            skills_on_the_wire(&tracker.diff(&host)).expect("the first diff sends a status");
        assert_eq!(skills, host.device_skills);

        let entries = device_entries(&skills);
        let names: Vec<&str> = entries.iter().map(|e| e.name).collect();
        assert_eq!(names.len(), DEVICE_COMMANDS.len() + 2);
        assert_eq!(
            names[DEVICE_COMMANDS.len()..],
            ["dev-skills:review", "ship"]
        );
        let found = suggestions("/rev", 4, &entries);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "dev-skills:review");
        assert_eq!(found[0].hint, "[pr]");
        assert_eq!(line(&found[0]), "/dev-skills:review ");

        // Nothing changed: no status is re-sent.
        assert_eq!(skills_on_the_wire(&tracker.diff(&host)), None);

        // The host's skills change after the device attached: one status carries the new set.
        host.device_skills = vec![skill("ship", ""), skill("dev-skills:triage", "")];
        let skills = skills_on_the_wire(&tracker.diff(&host)).expect("a changed set is re-sent");
        assert_eq!(skills, host.device_skills);
        let entries = device_entries(&skills);
        assert!(suggestions("/rev", 4, &entries).is_empty());
        assert_eq!(
            suggestions("/tri", 4, &entries)[0].name,
            "dev-skills:triage"
        );
    }

    fn every_entry() -> Vec<transcript::Entry> {
        use transcript::{Entry as E, ToolOutput, ToolStatus as S};
        let preview = sdk_preview();
        let tool = |status| E::Tool {
            id: "c1".into(),
            tool: "write".into(),
            summary: "write a".into(),
            status,
            ordinal: 4,
            call: "a".into(),
            args: "depth: 1\nhidden: true".into(),
            output: Some(ToolOutput {
                text: "out".into(),
                clipped: true,
            }),
            diff: Some(preview.clone()),
        };
        vec![
            E::User("hi".into()),
            E::Assistant {
                text: "yo".into(),
                streaming: true,
            },
            tool(S::Pending),
            tool(S::Done),
            tool(S::Failed("boom".into())),
            tool(S::Denied("no".into())),
            tool(S::Interrupted),
            E::Reasoning {
                text: "t".into(),
                live: "l".into(),
                streaming: true,
                clipped: true,
                ended: false,
                settled: 0,
            },
            E::Notice {
                severity: SdkSeverity::Info,
                headline: "h".into(),
                hint: None,
            },
            E::Notice {
                severity: SdkSeverity::Warning,
                headline: "h".into(),
                hint: Some("hint".into()),
            },
            E::Attachment("notes.txt".into()),
            E::Error("bad".into()),
            E::Shell {
                command: "ls".into(),
                output: "a\n[exit 0]".into(),
                exit_code: Some(0),
            },
            E::Shell {
                command: "x".into(),
                output: String::new(),
                exit_code: None,
            },
        ]
    }

    fn sdk_preview() -> DiffPreview {
        use fontaine_sdk::core::preview::DiffLine;
        let line = |kind, old_no, new_no, text: &str| DiffLine {
            kind,
            old_no,
            new_no,
            text: text.into(),
        };
        DiffPreview {
            path: "a.txt".into(),
            added: 1,
            removed: 1,
            lines: vec![
                line(DiffKind::Context, Some(1), Some(1), "c"),
                line(DiffKind::Removed, Some(2), None, "r"),
                line(DiffKind::Added, None, Some(2), "a"),
                line(DiffKind::Gap, None, None, ""),
            ],
            hidden: 3,
        }
    }

    // What hosts send today is what this build sends: a change to the host's types that moved a
    // byte on the wire would break every older device.
    #[test]
    fn the_wire_form_is_byte_identical_to_the_hosts_own_serialization() {
        for entry in every_entry() {
            assert_eq!(
                serde_json::to_value(&entry).unwrap(),
                serde_json::to_value(to_wire(&entry)).unwrap(),
                "{entry:?}"
            );
        }
        let preview = sdk_preview();
        assert_eq!(
            serde_json::to_value(&preview).unwrap(),
            serde_json::to_value(preview_to_wire(&preview)).unwrap()
        );
        let question = |multi_select| Question {
            question: "which?".into(),
            header: "h".into(),
            options: vec![fontaine_sdk::tools::ask_user::QuestionOption {
                label: "a".into(),
                description: "d".into(),
            }],
            multi_select,
        };
        for multi in [false, true] {
            let question = question(multi);
            assert_eq!(
                serde_json::to_value(&question).unwrap(),
                serde_json::to_value(question_to_wire(&question)).unwrap()
            );
        }
        for status in [
            SdkTodoStatus::Pending,
            SdkTodoStatus::InProgress,
            SdkTodoStatus::Completed,
        ] {
            let todo = TodoItem {
                content: "x".into(),
                status,
            };
            assert_eq!(
                serde_json::to_value(&todo).unwrap(),
                serde_json::to_value(todo_to_wire(&todo)).unwrap()
            );
        }
    }

    #[test]
    fn an_entry_survives_the_wire_and_comes_back_unchanged() {
        for entry in every_entry() {
            let wire = serde_json::to_string(&to_wire(&entry)).unwrap();
            let back: mirror::Entry = serde_json::from_str(&wire).unwrap();
            assert_eq!(super::super::client_ui::from_wire(back), entry);
        }
    }

    // The Android app renders these entries with the same types; this fails when a host change
    // would leave a device unable to read what it shows.
    #[test]
    fn a_snapshot_of_every_kind_decodes_without_a_placeholder() {
        use fontaine_sdk::core::permissions::{ApprovalRequest, Offers};
        use fontaine_sdk::core::tier::Tier;

        let mut host = host();
        let mut tracker = MirrorTracker::new(false);
        host.transcript.entries = every_entry();
        host.transcript.touch();
        let agent_view = host.view_of("a1".into());
        agent_view.transcript.user("for the agent".into());
        host.agent_summaries = vec![AgentSummary {
            id: Some("a1".into()),
            name: "worker".into(),
            status: "running".into(),
            ..AgentSummary::default()
        }];
        host.device_skills = vec![SkillSummary {
            name: "review".into(),
            hint: "[pr]".into(),
        }];
        let (reply, _answer) = oneshot::channel();
        host.begin_approval(
            ApprovalRequest {
                tool: "write".into(),
                agent: String::new(),
                agent_name: "helper".into(),
                tool_use_id: None,
                args: serde_json::Value::Null,
                summary: "notes.txt".into(),
                arg_rows: "timeout_secs: 300".into(),
                tier: Tier::Human,
                reason: "it writes".into(),
                offers: Offers {
                    session: true,
                    always: true,
                },
                proposed_rule: None,
                preview: Some(sdk_preview()),
            },
            reply,
        );
        tracker.diff(&host);
        let wire = serde_json::to_string(&tracker.snapshot()).unwrap();
        let snapshot = Snapshot::parse(&wire).expect("a host snapshot decodes");
        assert_eq!(snapshot.entries.len(), every_entry().len());
        assert!(
            snapshot
                .entries
                .iter()
                .all(|e| !matches!(e, mirror::Entry::Other(_))),
            "{:?}",
            snapshot.entries
        );
        assert_eq!(snapshot.agent_entries["a1"].len(), 1);
        let status = snapshot.status.expect("a status");
        assert_eq!(status.agents.len(), 2);
        assert_eq!(status.skills[0].name, "review");
        let listed: Vec<&str> = crate::statusbar::cycle_modes()
            .iter()
            .map(|mode| mode.as_str())
            .collect();
        assert_eq!(status.modes, listed);
        for name in listed {
            assert!(
                fontaine_remote::device::MODE_LABELS
                    .iter()
                    .any(|(known, _)| *known == name),
                "the device has no label for the cycle mode {name}"
            );
        }
        let Some(Dialog::Approval {
            choices,
            preview,
            args,
            ..
        }) = snapshot.dialog
        else {
            panic!("the approval is mirrored");
        };
        assert!(
            choices.iter().any(|c| c == "allow once")
                && !choices.iter().any(|c| c == "always allow")
        );
        assert_eq!(preview.expect("a preview").lines.len(), 4);
        assert_eq!(args, "timeout_secs: 300");
        assert!(
            snapshot
                .entries
                .iter()
                .any(|e| matches!(e, mirror::Entry::Tool { args, .. }
                    if args == "depth: 1\nhidden: true")),
            "a tool entry's rows cross the wire"
        );
    }

    #[test]
    fn a_question_dialog_event_keeps_multi_select_through_the_wire() {
        use fontaine_sdk::tools::ask_user::{Question, QuestionOption};
        let question = Question {
            question: "which?".into(),
            header: "h".into(),
            options: vec![QuestionOption {
                label: "a".into(),
                description: "d".into(),
            }],
            multi_select: true,
        };
        let event = RemoteEvent::Dialog {
            dialog: Some(Dialog::Question {
                id: 2,
                agent: String::new(),
                index: 0,
                questions: vec![question_to_wire(&question)],
            }),
        };
        let back: RemoteEvent =
            serde_json::from_value(serde_json::to_value(&event).unwrap()).unwrap();
        assert_eq!(back, event);
        let RemoteEvent::Dialog {
            dialog: Some(Dialog::Question { questions, .. }),
        } = back
        else {
            panic!("a question");
        };
        assert!(questions[0].multi_select);
    }

    #[test]
    fn the_choice_labels_are_the_shared_constants() {
        use crate::approval::Choice;
        use fontaine_remote::device::{ALLOW_ONCE, ALLOW_SESSION, ALWAYS_ALLOW, DENY};
        assert_eq!(Choice::Once.label(), ALLOW_ONCE);
        assert_eq!(Choice::Session.label(), ALLOW_SESSION);
        assert_eq!(Choice::Always.label(), ALWAYS_ALLOW);
        assert_eq!(Choice::Deny.label(), DENY);
    }

    fn host_like() -> App {
        host()
    }

    fn lines_of(transcript: &Transcript) -> Vec<String> {
        transcript
            .lines(60, &Theme::preset(Default::default()))
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    fn with_two_agents(host: &mut App) {
        for (id, said) in [("a1", "first agent"), ("a2", "second agent")] {
            let view = host.view_of(id.into());
            view.transcript.user(format!("task for {id}"));
            view.transcript.error(said);
        }
    }

    #[test]
    fn a_device_built_from_events_renders_every_agents_transcript() {
        let mut host = host();
        let mut client = host_like();
        let mut tracker = MirrorTracker::new(false);
        host.transcript.user("main".into());
        with_two_agents(&mut host);
        deliver(&mut client, tracker.diff(&host));
        for id in ["a1", "a2"] {
            assert_eq!(
                lines_of(&host.agent_views[id].transcript),
                lines_of(&client.agent_views[id].transcript)
            );
        }
        assert_eq!(lines(&host), lines(&client));
        // A change to one agent publishes only that agent's events, tagged with it.
        host.view_of("a2".into()).transcript.notice("later");
        let events = tracker.diff(&host);
        assert!(events.iter().all(|e| matches!(
            e,
            RemoteEvent::Set { agent: Some(a), .. } if a == "a2"
        )));
        assert_eq!(events.len(), 1);
        deliver(&mut client, events);
        assert_eq!(
            lines_of(&host.agent_views["a2"].transcript),
            lines_of(&client.agent_views["a2"].transcript)
        );
        // Rewinding one agent truncates only it.
        host.view_of("a1".into()).transcript.entries.truncate(1);
        host.view_of("a1".into()).transcript.touch();
        let events = tracker.diff(&host);
        assert!(matches!(
            events.as_slice(),
            [RemoteEvent::Truncate { len: 1, agent: Some(a) }] if a == "a1"
        ));
        deliver(&mut client, events);
        assert_eq!(client.agent_views["a1"].transcript.entries.len(), 1);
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
        let old: RemoteEvent =
            serde_json::from_str(r#"{"kind":"set","at":0,"entry":{"User":"x"}}"#).unwrap();
        assert_eq!(
            old,
            RemoteEvent::Set {
                at: 0,
                entry: Entry::User("x".into()),
                agent: None
            }
        );
    }

    #[test]
    fn a_snapshot_with_agents_round_trips_through_the_assembler_and_renders_the_same() {
        use fontaine_remote::HostMsg;
        use fontaine_remote::protocol::{SnapshotAssembler, split_snapshot};

        let mut host = host();
        let mut tracker = MirrorTracker::new(false);
        host.transcript.user("main".into());
        with_two_agents(&mut host);
        tracker.diff(&host);
        let json = serde_json::to_string(&tracker.snapshot()).unwrap();
        let mut assembler = SnapshotAssembler::default();
        let mut joined = None;
        for part in split_snapshot(1, 1, &json, 256) {
            let HostMsg::Snapshot {
                epoch,
                seq,
                part,
                of,
                state,
            } = part
            else {
                panic!("a snapshot part");
            };
            joined = assembler.push(epoch, seq, part, of, state).or(joined);
        }
        let (_, _, state) = joined.expect("every part arrived");
        let mut late = host_like();
        crate::remote::client_ui::apply_snapshot(&mut late, serde_json::from_str(&state).unwrap());
        for id in ["a1", "a2"] {
            assert_eq!(
                lines_of(&host.agent_views[id].transcript),
                lines_of(&late.agent_views[id].transcript)
            );
        }
        // An old host's snapshot has no agent entries and still parses.
        let old: Snapshot = serde_json::from_str(r#"{"entries":[],"status":null,"dialog":null}"#)
            .expect("an older snapshot parses");
        assert!(old.agent_entries.is_empty());
    }

    #[test]
    fn dropping_the_agent_views_publishes_agent_gone_and_the_device_returns_to_main() {
        let mut host = host();
        let mut client = host_like();
        let mut tracker = MirrorTracker::new(false);
        with_two_agents(&mut host);
        deliver(&mut client, tracker.diff(&host));
        client.view(Some("a1".into()));
        host.agent_views.clear();
        let events = tracker.diff(&host);
        let mut gone: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                RemoteEvent::AgentGone { agent } => Some(agent.as_str()),
                _ => None,
            })
            .collect();
        gone.sort_unstable();
        assert_eq!(gone, ["a1", "a2"]);
        deliver(&mut client, events);
        assert!(client.agent_views.is_empty());
        assert!(client.viewing.is_none());
        assert!(tracker.snapshot().agent_entries.is_empty());
    }

    #[test]
    fn the_status_lists_every_agent_with_main_first_and_none_while_there_is_no_subagent() {
        let mut host = host();
        assert!(status_of(&host).agents.is_empty());
        host.agent_summaries = vec![AgentSummary {
            id: Some("a1".into()),
            name: "worker".into(),
            parent: None,
            agent_type: "general".into(),
            model: "m".into(),
            status: "running".into(),
            depth: 1,
            spend: "3 tok".into(),
            idle: false,
        }];
        let status = status_of(&host);
        assert_eq!(status.agents.len(), 2);
        assert_eq!(status.agents[0].id, None);
        assert_eq!(status.agents[1].id.as_deref(), Some("a1"));
        let wire = serde_json::to_value(&status).unwrap();
        let back: Status = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(back.agents, status.agents);
        let mut old = wire;
        old.as_object_mut().unwrap().remove("agents");
        assert!(
            serde_json::from_value::<Status>(old)
                .unwrap()
                .agents
                .is_empty()
        );
    }

    #[test]
    fn the_snapshot_carries_the_hosts_github_repository_and_follows_it() {
        use std::path::Path;

        let mut host = host();
        let mut tracker = MirrorTracker::new(false);
        tracker.diff(&host);
        assert_eq!(tracker.snapshot().github, None);

        host.links
            .configure(Path::new("/w"), Some(("o".into(), "r".into())));
        tracker.diff(&host);
        assert_eq!(tracker.snapshot().github.as_deref(), Some("o/r"));

        host.links
            .configure(Path::new("/w"), Some(("a".into(), "b".into())));
        tracker.diff(&host);
        assert_eq!(tracker.snapshot().github.as_deref(), Some("a/b"));

        host.links.configure(Path::new("/w"), None);
        tracker.diff(&host);
        assert_eq!(tracker.snapshot().github, None);
    }

    #[test]
    fn the_status_publishes_images_only_with_a_scratch_directory() {
        let mut host = host();
        assert!(!status_of(&host).images);
        host.device_images = true;
        assert!(status_of(&host).images);
    }

    #[test]
    fn a_status_without_lines_decodes_as_false() {
        let host = host();
        let mut wire = serde_json::to_value(status_of(&host)).unwrap();
        assert_eq!(wire["lines"], true);
        wire.as_object_mut().unwrap().remove("lines");
        assert!(!serde_json::from_value::<Status>(wire).unwrap().lines);
    }

    #[test]
    fn the_device_command_picker_is_exactly_what_the_host_offers() {
        let mut host_list: Vec<String> = crate::commands::BUILTINS
            .iter()
            .filter(|builtin| crate::commands::device_offered(builtin))
            .map(|builtin| builtin.name.to_string())
            .collect();
        let mut picker: Vec<String> = fontaine_android::commands::DEVICE_COMMANDS
            .iter()
            .map(|c| c.name.to_string())
            .collect();
        picker.sort_unstable();
        host_list.sort_unstable();
        assert_eq!(picker, host_list);
    }

    #[test]
    fn a_clear_publishes_a_truncate_to_zero_before_its_notice_and_the_device_follows() {
        let mut host = host();
        let mut client = host_like();
        let mut tracker = MirrorTracker::new(false);
        host.transcript.user("one".into());
        host.transcript.error("two");
        host.transcript.user("three".into());
        deliver(&mut client, tracker.diff(&host));
        host.transcript.clear();
        let events = tracker.diff(&host);
        assert!(
            matches!(
                events.as_slice(),
                [RemoteEvent::Truncate {
                    len: 0,
                    agent: None
                }]
            ),
            "{events:?}"
        );
        deliver(&mut client, events);
        assert!(client.reprint);
        host.transcript.notice("cleared the conversation");
        deliver(&mut client, tracker.diff(&host));
        assert_eq!(lines(&host), lines(&client));
        assert_eq!(client.transcript.entries.len(), 1);
    }

    #[test]
    fn a_snapshot_reproduces_the_transcript_for_a_device_that_joins_late() {
        let mut host = host();
        let mut tracker = MirrorTracker::new(false);
        host.transcript.user("first".into());
        host.on_event(SessionEvent::AssistantDelta("answer".into()));
        host.on_event(SessionEvent::ToolCall {
            id: "c".into(),
            tool: "shell".into(),
            args: json!({ "command": "ls" }),
        });
        tracker.diff(&host);
        let wire = serde_json::to_string(&tracker.snapshot()).unwrap();
        let mut late = host_like();
        crate::remote::client_ui::apply_snapshot(&mut late, serde_json::from_str(&wire).unwrap());
        assert_eq!(lines(&host), lines(&late));
        // And events after it keep it in step.
        host.on_event(SessionEvent::ToolResult {
            id: "c".into(),
            tool: "shell".into(),
            success: true,
            text: "x".into(),
        });
        deliver(&mut late, tracker.diff(&host));
        assert_eq!(lines(&host), lines(&late));
    }

    #[test]
    fn status_and_dialog_changes_are_events_and_an_unchanged_app_is_silent() {
        let mut host = host();
        let mut tracker = MirrorTracker::new(false);
        let first = tracker.diff(&host);
        assert!(
            first
                .iter()
                .any(|e| matches!(e, RemoteEvent::Status { .. }))
        );
        assert!(tracker.diff(&host).is_empty());
        host.running = true;
        host.session.model = "other".into();
        let events = tracker.diff(&host);
        assert_eq!(events.len(), 1);
        let mut client = host_like();
        deliver(&mut client, first);
        deliver(&mut client, events);
        assert!(client.running && client.session.model == "other");
    }

    #[test]
    fn the_background_job_counts_round_trip_and_default_when_absent() {
        let mut app = host();
        app.status.background_shells = 2;
        app.status.background_monitors = 1;
        let status = status_of(&app);
        let wire = serde_json::to_value(&status).expect("a status serializes");
        let back: Status = serde_json::from_value(wire.clone()).expect("a status parses");
        assert_eq!((back.background_shells, back.background_monitors), (2, 1));

        let mut old = wire;
        let fields = old.as_object_mut().expect("a status is an object");
        fields.remove("background_shells");
        fields.remove("background_monitors");
        let back: Status = serde_json::from_value(old).expect("an older status parses");
        assert_eq!((back.background_shells, back.background_monitors), (0, 0));
    }

    #[test]
    fn an_oversized_text_field_is_cut_and_marked() {
        let mut host = host();
        host.transcript.user("x".repeat(FIELD_CAP + 1000));
        let mut tracker = MirrorTracker::new(false);
        let events = tracker.diff(&host);
        let Some(RemoteEvent::Set {
            entry: Entry::User(text),
            ..
        }) = events.first()
        else {
            panic!("a user entry");
        };
        assert!(text.len() < FIELD_CAP + CUT_MARK.len() + 8);
        assert!(text.ends_with(CUT_MARK));
        let frame = serde_json::to_vec(&events[0]).unwrap();
        assert!(frame.len() < fontaine_remote::HOST_FRAME_CAP);
    }

    #[test]
    fn an_oversized_argument_rows_field_is_cut_and_marked() {
        let big = "x".repeat(FIELD_CAP + 1000);
        let entry = mirror::Entry::Tool {
            id: "i".into(),
            tool: "shell".into(),
            summary: "ls".into(),
            status: mirror::ToolStatus::Done,
            ordinal: 1,
            call: "ls".into(),
            args: big.clone(),
            output: None,
            diff: None,
        };
        let mirror::Entry::Tool { args, .. } = capped(&entry) else {
            panic!("a tool entry");
        };
        assert!(args.len() < FIELD_CAP + CUT_MARK.len() + 8);
        assert!(args.ends_with(CUT_MARK));
        let dialog = Dialog::Approval {
            id: 1,
            tool: "shell".into(),
            agent: String::new(),
            agent_name: String::new(),
            summary: "ls".into(),
            args: big,
            reason: "r".into(),
            choices: Vec::new(),
            preview: None,
            proposed_rule: None,
        };
        let Dialog::Approval { args, .. } = capped_dialog(dialog) else {
            panic!("an approval");
        };
        assert!(args.len() < FIELD_CAP + CUT_MARK.len() + 8);
        assert!(args.ends_with(CUT_MARK));
    }

    #[test]
    fn events_round_trip_through_json() {
        let event = RemoteEvent::Set {
            at: 3,
            agent: Some("a1".into()),
            entry: Entry::Tool {
                id: "i".into(),
                tool: "shell".into(),
                summary: "ls".into(),
                status: mirror::ToolStatus::Denied("no".into()),
                ordinal: 2,
                call: "ls".into(),
                args: "depth: 1".into(),
                output: Some(ToolOutput {
                    text: "t".into(),
                    clipped: true,
                }),
                diff: None,
            },
        };
        let text = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<RemoteEvent>(&text).unwrap(), event);
        let dialog = RemoteEvent::Dialog {
            dialog: Some(Dialog::HostOnly { what: "x".into() }),
        };
        let text = serde_json::to_string(&dialog).unwrap();
        assert_eq!(serde_json::from_str::<RemoteEvent>(&text).unwrap(), dialog);
    }
}
