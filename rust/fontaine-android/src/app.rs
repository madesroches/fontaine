//! The session state machine behind the screens. Input events and `ClientEvent`s go in; `Action`s
//! for the network client and a borrowed `View` for the renderer come out. Nothing here touches
//! the network, the camera or the screen, so all of it runs under host tests.

use std::collections::BTreeMap;

use fontaine_remote::{
    AttachError, ClientEvent, ClientMsg, Level, MAX_MESSAGE_BYTES, Reason, SessionIdentity,
    StoredHost, Target, Ticket, WireAnswer, fresh_key, friendly_names, short_node,
};

use crate::commands;
use crate::layout;
use crate::link;
use crate::model::{
    AgentSummary, Dialog, DiffPreview, Entry, Question, RemoteEvent, SkillSummary, Snapshot,
    Status, TodoItem,
};

/// What a subagent's view says to a slash line: commands run in the main conversation only.
pub const MAIN_ONLY: &str = "switch to main to run commands";

/// The agent id the host gives the main conversation in a dialog that names no agent.
const ROOT_AGENT: &str = "root";

/// How the mode control names each mode the host can list; a name not here shows as itself, so a
/// host that adds a mode still works.
pub const MODE_LABELS: &[(&str, &str)] = &[
    ("manual", "manual"),
    ("acceptEdits", "⏵⏵ accept edits"),
    ("auto", "⏵⏵ auto"),
    ("afk", "⏵⏵⏵ AFK"),
];

/// The label for a mode's settings name.
pub fn mode_label(name: &str) -> &str {
    MODE_LABELS
        .iter()
        .find(|(known, _)| *known == name)
        .map_or(name, |(_, label)| label)
}

/// One mode a device may pick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeChoice {
    pub name: String,
    pub label: String,
    pub current: bool,
}

/// The mode the session is in, as the status pill and the drawer show it.
pub struct ModeView<'a> {
    pub label: &'a str,
    pub name: &'a str,
    /// False for a host that lists no modes and while reconnecting.
    pub settable: bool,
}

/// The choice the host refuses from a device, so it is never offered.
const ALWAYS: &str = "always allow";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Scan,
    /// A link was read; nothing connects until the person agrees.
    Confirm {
        host: String,
    },
    Pairing {
        host: String,
        /// Whether the host's own confirmation is what is awaited, as opposed to a reattach.
        first_time: bool,
    },
    Session,
    Error(String),
}

/// What the activity must do for the app.
pub enum Action {
    Start(Target),
    Send(ClientMsg),
    /// Drop the client and its connection.
    Stop,
    /// Keep what the host says about its session beside the paired host `node`.
    Remember {
        node: String,
        session: SessionIdentity,
    },
}

pub struct App {
    screen: Screen,
    pending: Option<Box<Ticket>>,
    hosts: Vec<StoredHost>,
    entries: Vec<Entry>,
    /// Each subagent's transcript, by agent id.
    entries_by_agent: BTreeMap<String, Vec<Entry>>,
    /// The agent on screen; `None` is the main conversation.
    viewing: Option<String>,
    status: Option<Status>,
    dialog: Option<Dialog>,
    /// Set once an answer went out, so a second tap cannot answer the same dialog twice; the
    /// host's next dialog event clears it.
    answer_sent: bool,
    reconnecting: Option<u64>,
    notice: Option<String>,
    /// The full node id of the host the session runs on; empty when there is none.
    host_node: String,
    /// The identity last asked to be stored, so the store is written only on a change.
    remembered: Option<SessionIdentity>,
    session_tag: String,
    next_id: u64,
}

impl Default for App {
    fn default() -> App {
        App::new()
    }
}

/// A line of the transcript for the renderer to draw.
pub enum DialogView<'a> {
    Approval {
        title: String,
        summary: &'a str,
        reason: &'a str,
        preview: Option<&'a DiffPreview>,
        choices: Vec<&'a str>,
        /// False while reconnecting or once an answer is out.
        answerable: bool,
    },
    Question {
        question: &'a Question,
        answerable: bool,
        /// Why a multi-select or malformed question must be answered at the host.
        host_only_note: Option<&'static str>,
    },
    HostWaiting(String),
}

/// One agent in the agent dropdown.
pub struct AgentChip<'a> {
    /// `None` is main.
    pub id: Option<&'a str>,
    pub name: &'a str,
    pub status: &'a str,
    pub selected: bool,
    /// A dialog from this agent waits for an answer.
    pub waiting: bool,
}

/// The header of the agent on screen.
pub struct AgentHeader<'a> {
    pub name: &'a str,
    pub status: &'a str,
    pub model: &'a str,
    pub spend: &'a str,
}

pub struct View<'a> {
    pub screen: &'a Screen,
    pub entries: &'a [Entry],
    /// The agent on screen; `None` is the main conversation.
    pub viewed: Option<&'a str>,
    /// Empty while the session has only its main conversation.
    pub agents: Vec<AgentChip<'a>>,
    /// Set while a subagent is on screen.
    pub header: Option<AgentHeader<'a>>,
    pub todos: &'a [TodoItem],
    pub queued: &'a [String],
    /// Short facts about the session: its goal, scheduled work, background jobs, running agents.
    pub chips: Vec<String>,
    /// Whether the prompt field takes a slash line.
    pub commands_allowed: bool,
    /// The host's user-invocable skills; empty without a status or from an older host.
    pub skills: &'a [SkillSummary],
    /// The connected host's friendly name; its short id until the host's facts are stored.
    pub host: String,
    pub model: &'a str,
    pub branch: Option<&'a str>,
    /// `None` until the host's first status.
    pub mode: Option<ModeView<'a>>,
    /// The modes the host lets this device pick; empty from an older host.
    pub mode_choices: Vec<ModeChoice>,
    pub running: bool,
    pub dialog: Option<DialogView<'a>>,
    /// Milliseconds until the next reconnect attempt, while the link is down.
    pub reconnecting_in_ms: Option<u64>,
    pub notice: Option<&'a str>,
    pub hosts: &'a [StoredHost],
    /// The friendly name of each of `hosts`, in the same order.
    pub host_names: Vec<String>,
}

impl View<'_> {
    /// The commands and skills the prompt field could be completing. None in a subagent view,
    /// where a slash line is refused, or off the session screen.
    pub fn suggestions(&self, field_text: &str, cursor: usize) -> Vec<commands::Entry<'_>> {
        if !self.commands_allowed || *self.screen != Screen::Session {
            return Vec::new();
        }
        commands::suggestions(field_text, cursor, &commands::device_entries(self.skills))
    }
}

impl App {
    pub fn new() -> App {
        let key = fresh_key();
        App {
            screen: Screen::Scan,
            pending: None,
            hosts: Vec::new(),
            entries: Vec::new(),
            entries_by_agent: BTreeMap::new(),
            viewing: None,
            status: None,
            dialog: None,
            answer_sent: false,
            reconnecting: None,
            notice: None,
            host_node: String::new(),
            remembered: None,
            session_tag: key[..4].iter().map(|b| format!("{b:02x}")).collect(),
            next_id: 0,
        }
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    pub fn set_hosts(&mut self, hosts: Vec<StoredHost>) {
        self.hosts = hosts;
    }

    /// For a failure outside the app's own state, such as the paired-host list not reading.
    pub fn set_notice(&mut self, notice: String) {
        self.notice = Some(notice);
    }

    /// Reads scanned or pasted text. A link only asks to pair, so this connects to nothing: it
    /// moves to the confirmation, and the text itself is not kept.
    pub fn submit_link(&mut self, text: &str) {
        if !matches!(
            self.screen,
            Screen::Scan | Screen::Confirm { .. } | Screen::Error { .. }
        ) {
            return;
        }
        match link::parse(text) {
            Ok(parsed) => {
                self.notice = None;
                self.screen = Screen::Confirm { host: parsed.host };
                self.pending = Some(parsed.ticket);
            }
            Err(e) => {
                self.notice = Some(format!("that is not a Fontaine pairing code: {e}"));
                self.screen = Screen::Scan;
                self.pending = None;
            }
        }
    }

    pub fn confirm_pairing(&mut self) -> Option<Action> {
        let ticket = self.pending.take()?;
        let host = short_node(&ticket.node.id.to_string());
        self.reset_session();
        self.host_node = ticket.node.id.to_string();
        self.screen = Screen::Pairing {
            host,
            first_time: true,
        };
        Some(Action::Start(Target::Ticket(ticket)))
    }

    pub fn decline_pairing(&mut self) {
        self.pending = None;
        self.screen = Screen::Scan;
    }

    /// Reattaches to a paired host without scanning again.
    pub fn connect_host(&mut self, node: &str) -> Option<Action> {
        let host = self.hosts.iter().find(|h| h.node == node)?.clone();
        self.reset_session();
        self.host_node.clone_from(&host.node);
        self.screen = Screen::Pairing {
            host: short_node(&host.node),
            first_time: false,
        };
        Some(Action::Start(Target::Host(Box::new(host))))
    }

    /// Leaves the session or an error and returns to the scan screen.
    pub fn back_to_scan(&mut self) -> Option<Action> {
        let was_live = !matches!(self.screen, Screen::Scan | Screen::Error(_));
        self.pending = None;
        self.reset_session();
        self.screen = Screen::Scan;
        was_live.then_some(Action::Stop)
    }

    fn reset_session(&mut self) {
        self.entries.clear();
        self.entries_by_agent.clear();
        self.viewing = None;
        self.status = None;
        self.dialog = None;
        self.answer_sent = false;
        self.reconnecting = None;
        self.notice = None;
        self.host_node.clear();
        self.remembered = None;
    }

    fn message_id(&mut self) -> String {
        self.next_id += 1;
        format!("a-{}-{}", self.session_tag, self.next_id)
    }

    /// A prompt, or a slash line when it starts with `/` (the host's device list decides whether
    /// it runs). While a subagent is on screen the text goes to that agent, and a slash line is
    /// refused here.
    pub fn send_prompt(&mut self, text: &str) -> Option<Action> {
        if self.screen != Screen::Session {
            return None;
        }
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if text.len() > MAX_MESSAGE_BYTES {
            self.notice = Some(format!(
                "that message is over the {} KiB limit",
                MAX_MESSAGE_BYTES / 1024
            ));
            return None;
        }
        if self.viewing.is_some() && text.starts_with('/') {
            self.notice = Some(MAIN_ONLY.to_string());
            return None;
        }
        self.notice = None;
        let message_id = self.message_id();
        if let Some(agent) = self.viewing.clone() {
            return Some(Action::Send(ClientMsg::AgentMessage {
                message_id,
                agent,
                text: text.to_string(),
            }));
        }
        Some(Action::Send(if text.starts_with('/') {
            ClientMsg::Slash {
                message_id,
                line: text.to_string(),
            }
        } else {
            ClientMsg::Prompt {
                message_id,
                text: text.to_string(),
            }
        }))
    }

    /// Shows an agent's transcript, `None` for the main conversation. An agent the host never
    /// mentioned is ignored.
    pub fn view_agent(&mut self, target: Option<&str>) {
        if self.screen != Screen::Session {
            return;
        }
        match target {
            None => self.viewing = None,
            Some(id) if self.knows_agent(id) => self.viewing = Some(id.to_string()),
            Some(_) => {}
        }
    }

    fn knows_agent(&self, id: &str) -> bool {
        self.entries_by_agent.contains_key(id)
            || self
                .status
                .as_ref()
                .is_some_and(|s| s.agents.iter().any(|a| a.id.as_deref() == Some(id)))
    }

    /// Stops the agent on screen. Main is stopped with `interrupt`.
    pub fn stop_agent(&mut self) -> Option<Action> {
        if self.screen != Screen::Session {
            return None;
        }
        let agent = self.viewing.clone()?;
        Some(Action::Send(ClientMsg::StopAgent { agent }))
    }

    /// The modes the host lets this device pick, in cycle order, the current one marked.
    pub fn mode_choices(&self) -> Vec<ModeChoice> {
        let Some(status) = &self.status else {
            return Vec::new();
        };
        status
            .modes
            .iter()
            .map(|name| ModeChoice {
                name: name.clone(),
                label: mode_label(name).to_string(),
                current: *name == status.mode,
            })
            .collect()
    }

    /// Asks the host for a mode. Nothing changes here: the control follows the host's status.
    pub fn set_mode(&mut self, name: &str) -> Option<Action> {
        if self.screen != Screen::Session || self.reconnecting.is_some() {
            return None;
        }
        let status = self.status.as_ref()?;
        if status.mode == name || !status.modes.iter().any(|mode| mode == name) {
            return None;
        }
        Some(Action::Send(ClientMsg::SetMode {
            message_id: self.message_id(),
            mode: name.to_string(),
        }))
    }

    pub fn interrupt(&mut self) -> Option<Action> {
        (self.screen == Screen::Session).then_some(Action::Send(ClientMsg::Interrupt))
    }

    fn can_answer(&self) -> bool {
        self.screen == Screen::Session && self.reconnecting.is_none() && !self.answer_sent
    }

    /// Answers the approval with one of the offered choices. "Always allow" is never sent, and a
    /// choice the host did not offer is ignored.
    pub fn answer_approval(&mut self, choice: &str, feedback: Option<String>) -> Option<Action> {
        if !self.can_answer() {
            return None;
        }
        let Some(Dialog::Approval { id, choices, .. }) = &self.dialog else {
            return None;
        };
        if choice.eq_ignore_ascii_case(ALWAYS) || !choices.iter().any(|c| c == choice) {
            return None;
        }
        let message = ClientMsg::ApprovalAnswer {
            id: *id,
            answer: WireAnswer {
                choice: choice.to_string(),
                feedback: feedback.filter(|f| !f.trim().is_empty()),
            },
        };
        self.answer_sent = true;
        Some(Action::Send(message))
    }

    /// Answers the question showing now with its option number `option`, one option per question.
    pub fn answer_question(&mut self, option: usize) -> Option<Action> {
        if !self.can_answer() {
            return None;
        }
        let Some(Dialog::Question {
            id,
            index,
            questions,
            ..
        }) = &self.dialog
        else {
            return None;
        };
        let question = questions.get(*index)?;
        if question.multi_select {
            return None;
        }
        let reply = question.options.get(option)?.label.clone();
        let message = ClientMsg::QuestionReply {
            id: *id,
            index: *index,
            options: question.options.iter().map(|o| o.label.clone()).collect(),
            reply,
        };
        self.answer_sent = true;
        Some(Action::Send(message))
    }

    /// Feeds one client event to the app and says what, if anything, the activity must do.
    pub fn on_client_event(&mut self, event: ClientEvent) -> Option<Action> {
        match event {
            ClientEvent::Paired => {
                if matches!(self.screen, Screen::Pairing { .. }) {
                    self.screen = Screen::Session;
                }
            }
            ClientEvent::Connected => {
                self.reconnecting = None;
                if matches!(
                    self.screen,
                    Screen::Pairing {
                        first_time: false,
                        ..
                    }
                ) {
                    self.screen = Screen::Session;
                }
            }
            ClientEvent::Snapshot { state, .. } => {
                if self.screen == Screen::Session {
                    match Snapshot::parse(&state) {
                        Ok(snapshot) => {
                            self.entries = snapshot.entries;
                            self.entries_by_agent = snapshot.agent_entries;
                            self.status = snapshot.status;
                            if self
                                .viewing
                                .as_deref()
                                .is_some_and(|id| !self.knows_agent(id))
                            {
                                self.viewing = None;
                            }
                            self.set_dialog(snapshot.dialog);
                        }
                        Err(_) => {
                            self.notice = Some("the session state could not be read".to_string());
                        }
                    }
                }
            }
            ClientEvent::Event { event, .. } => {
                if self.screen == Screen::Session {
                    match RemoteEvent::parse(event) {
                        Ok(event) => self.apply(event),
                        Err(_) => {
                            self.notice = Some("an update from the host was skipped".to_string());
                        }
                    }
                }
            }
            ClientEvent::Notice { severity, text } => {
                // The host sends a warning when it refuses an answer, and its dialog stays up.
                if severity == Level::Warning {
                    self.answer_sent = false;
                }
                self.notice = Some(match severity {
                    Level::Info => text,
                    Level::Warning => format!("host: {text}"),
                });
            }
            ClientEvent::Accepted { .. } => {}
            ClientEvent::PromptRejected { reason, .. } => {
                self.notice = Some(reason.describe().to_string());
            }
            ClientEvent::Reconnecting { after_ms } => {
                if self.screen == Screen::Session {
                    self.reconnecting = Some(after_ms);
                }
            }
            ClientEvent::Bye => {
                self.fail(Reason::Closed.describe().to_string());
                return Some(Action::Stop);
            }
            ClientEvent::Failed(error) => {
                self.fail(describe(&error));
                return Some(Action::Stop);
            }
        }
        self.remember_action()
    }

    /// An action to store the host's identity when the latest status brought one that was not
    /// stored yet.
    fn remember_action(&mut self) -> Option<Action> {
        let session = self.status.as_ref()?.session.as_ref()?;
        if self.host_node.is_empty() || self.remembered.as_ref() == Some(session) {
            return None;
        }
        let session = session.clone();
        self.remembered = Some(session.clone());
        Some(Action::Remember {
            node: self.host_node.clone(),
            session,
        })
    }

    /// Called when storing the identity failed, so the next status retries it.
    pub fn remember_failed(&mut self) {
        self.remembered = None;
    }

    /// The friendly name of the connected host: its short id until its facts are stored, and for
    /// a host the store does not list.
    fn host_name(&self, names: &[String]) -> String {
        self.hosts
            .iter()
            .position(|h| h.node == self.host_node)
            .and_then(|at| names.get(at).cloned())
            .unwrap_or_else(|| short_node(&self.host_node))
    }

    fn fail(&mut self, message: String) {
        self.pending = None;
        self.reset_session();
        self.screen = Screen::Error(message);
    }

    fn set_dialog(&mut self, dialog: Option<Dialog>) {
        self.answer_sent = false;
        self.dialog = dialog;
    }

    fn apply(&mut self, event: RemoteEvent) {
        match event {
            RemoteEvent::Set { at, entry, agent } => {
                let entries = self.transcript_mut(agent);
                if at < entries.len() {
                    entries[at] = entry;
                } else if at == entries.len() {
                    entries.push(entry);
                }
            }
            RemoteEvent::Append {
                at,
                text,
                streaming,
                agent,
            } => {
                if let Some(Entry::Assistant {
                    text: held,
                    streaming: live,
                }) = self.transcript_mut(agent).get_mut(at)
                {
                    held.push_str(&text);
                    *live = streaming;
                }
            }
            RemoteEvent::Truncate { len, agent } => self.transcript_mut(agent).truncate(len),
            RemoteEvent::AgentGone { agent } => {
                self.entries_by_agent.remove(&agent);
                if self.viewing.as_deref() == Some(agent.as_str()) {
                    self.viewing = None;
                }
            }
            RemoteEvent::Status { status } => self.status = Some(*status),
            RemoteEvent::Dialog { dialog } => self.set_dialog(dialog),
            RemoteEvent::Unknown => {}
        }
    }

    /// The entries an event is about: the main conversation's, or a subagent's, started empty the
    /// first time the host mentions it.
    fn transcript_mut(&mut self, agent: Option<String>) -> &mut Vec<Entry> {
        match agent {
            Some(id) => self.entries_by_agent.entry(id).or_default(),
            None => &mut self.entries,
        }
    }

    /// The dropdown's entries: main first, then agents that run or wait, then those that failed, then
    /// the rest, each group in the host's order.
    fn chips(&self) -> Vec<AgentChip<'_>> {
        let Some(status) = &self.status else {
            return Vec::new();
        };
        if !layout::agents_bar_visible(status.agents.len()) {
            return Vec::new();
        }
        let waiting_agent = self.dialog.as_ref().and_then(|dialog| match dialog {
            Dialog::Approval { agent, .. } | Dialog::Question { agent, .. } => {
                Some(if agent.is_empty() || agent == ROOT_AGENT {
                    None
                } else {
                    Some(agent.as_str())
                })
            }
            _ => None,
        });
        let mut rows: Vec<&AgentSummary> = status.agents.iter().collect();
        rows.sort_by_key(|a| rank(a));
        rows.into_iter()
            .map(|a| AgentChip {
                id: a.id.as_deref(),
                name: &a.name,
                status: &a.status,
                selected: a.id == self.viewing,
                waiting: waiting_agent == Some(a.id.as_deref()),
            })
            .collect()
    }

    fn header(&self) -> Option<AgentHeader<'_>> {
        let id = self.viewing.as_deref()?;
        let listed = self
            .status
            .as_ref()
            .and_then(|s| s.agents.iter().find(|a| a.id.as_deref() == Some(id)));
        Some(match listed {
            Some(a) => AgentHeader {
                name: &a.name,
                status: &a.status,
                model: &a.model,
                spend: &a.spend,
            },
            None => AgentHeader {
                name: id,
                status: "not listed",
                model: "",
                spend: "",
            },
        })
    }

    fn status_chips(&self) -> Vec<String> {
        let Some(s) = &self.status else {
            return Vec::new();
        };
        let mut chips = Vec::new();
        if let Some((secs, waiting)) = s.goal {
            chips.push(if waiting {
                "goal: waiting for you".to_string()
            } else {
                format!("goal: {}", age(secs))
            });
        }
        let count = |n: usize, one: &str, many: &str| {
            (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }))
        };
        chips.extend(count(s.running_agents, "agent running", "agents running"));
        chips.extend(count(s.scheduled, "scheduled", "scheduled"));
        chips.extend(count(
            s.background_shells,
            "background shell",
            "background shells",
        ));
        chips.extend(count(s.background_monitors, "monitor", "monitors"));
        chips
    }

    pub fn view(&self) -> View<'_> {
        let mode = self.status.as_ref().map(|s| ModeView {
            label: mode_label(&s.mode),
            name: &s.mode,
            settable: !s.modes.is_empty() && self.reconnecting.is_none(),
        });
        let host_names = friendly_names(&self.hosts);
        let answerable = self.can_answer();
        let dialog = self.dialog.as_ref().map(|dialog| match dialog {
            Dialog::Approval {
                tool,
                agent_name,
                summary,
                reason,
                choices,
                preview,
                ..
            } => DialogView::Approval {
                title: if agent_name.is_empty() {
                    format!("Allow {tool}?")
                } else {
                    format!("{agent_name}: allow {tool}?")
                },
                summary,
                reason,
                preview: preview.as_ref(),
                choices: choices
                    .iter()
                    .map(String::as_str)
                    .filter(|c| !c.eq_ignore_ascii_case(ALWAYS))
                    .collect(),
                answerable,
            },
            Dialog::Question {
                index, questions, ..
            } => match questions.get(*index) {
                Some(question) => DialogView::Question {
                    question,
                    answerable: answerable && !question.multi_select,
                    host_only_note: question
                        .multi_select
                        .then_some("answer this multi-select question at the host"),
                },
                None => DialogView::HostWaiting("a question".to_string()),
            },
            Dialog::HostOnly { what } => DialogView::HostWaiting(what.clone()),
            Dialog::Unknown => DialogView::HostWaiting("a prompt".to_string()),
        });
        let entries: &[Entry] = match &self.viewing {
            Some(id) => self.entries_by_agent.get(id).map_or(&[], Vec::as_slice),
            None => &self.entries,
        };
        View {
            screen: &self.screen,
            entries,
            viewed: self.viewing.as_deref(),
            agents: self.chips(),
            header: self.header(),
            todos: self.status.as_ref().map_or(&[], |s| s.todos.as_slice()),
            queued: self.status.as_ref().map_or(&[], |s| s.queued.as_slice()),
            chips: self.status_chips(),
            commands_allowed: self.viewing.is_none(),
            skills: self.status.as_ref().map_or(&[], |s| s.skills.as_slice()),
            host: self.host_name(&host_names),
            model: self.status.as_ref().map_or("", |s| s.model.as_str()),
            branch: self.status.as_ref().and_then(|s| s.branch.as_deref()),
            mode,
            mode_choices: self.mode_choices(),
            running: self.status.as_ref().is_some_and(|s| s.running),
            dialog,
            reconnecting_in_ms: self.reconnecting,
            notice: self.notice.as_deref(),
            hosts: &self.hosts,
            host_names,
        }
    }
}

/// Where a status sorts in the agents bar: running first, then failed, then the rest.
fn rank(agent: &AgentSummary) -> u8 {
    if agent.id.is_none() {
        return 0;
    }
    match agent.status.as_str() {
        "running" | "waiting-on-permission" => 1,
        "failed" | "killed" | "budget-exhausted" => 2,
        _ => 3,
    }
}

fn age(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        _ => format!("{}h", secs / 3600),
    }
}

/// The failure as one line: the host's reason in the words `fontaine attach` uses, or the error
/// with its causes.
fn describe(error: &AttachError) -> String {
    match error {
        AttachError::Rejected(reason) => reason.describe().to_string(),
        other => {
            let mut text = other.to_string();
            let mut source = std::error::Error::source(other);
            while let Some(cause) = source {
                text.push_str(": ");
                text.push_str(&cause.to_string());
                source = cause.source();
            }
            text
        }
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use fontaine_remote::{EndpointAddr, SecretKey};
    use serde_json::json;

    use super::*;

    pub(crate) fn ticket() -> Ticket {
        let key = SecretKey::from_bytes(&[5; 32]);
        Ticket::new(EndpointAddr::new(key.public()), [3; 32], 1_700_000_000)
    }

    pub(crate) fn event(value: serde_json::Value) -> ClientEvent {
        ClientEvent::Event {
            epoch: 1,
            seq: 1,
            event: value,
        }
    }

    pub(crate) fn snapshot(value: serde_json::Value) -> ClientEvent {
        ClientEvent::Snapshot {
            epoch: 1,
            seq: 1,
            state: value.to_string(),
        }
    }

    pub(crate) fn paired() -> App {
        let mut app = App::new();
        app.submit_link(&ticket().qr_payload());
        assert!(matches!(
            app.confirm_pairing(),
            Some(Action::Start(Target::Ticket(_)))
        ));
        app.on_client_event(ClientEvent::Paired);
        app.on_client_event(ClientEvent::Connected);
        assert_eq!(*app.screen(), Screen::Session);
        app
    }

    pub(crate) fn approval(choices: &[&str]) -> serde_json::Value {
        json!({ "dialog": "approval", "id": 7, "tool": "bash", "agent": "", "agent_name": "",
            "summary": "rm x", "reason": "r", "choices": choices, "preview": null,
            "proposed_rule": null })
    }

    pub(crate) fn with_modes(app: &mut App, mode: &str, modes: &[&str]) {
        app.on_client_event(event(json!({
            "kind": "status",
            "status": { "mode": mode, "model": "m", "modes": modes },
        })));
    }

    pub(crate) fn with_agents() -> App {
        let mut app = paired();
        app.on_client_event(snapshot(json!({
            "entries": [{ "User": "main line" }],
            "agent_entries": {
                "a1": [{ "User": "to a1" }],
                "a2": [],
            },
            "status": { "mode": "manual", "model": "m", "running": false, "agents": [
                { "id": null, "name": "main", "status": "idle" },
                { "id": "a1", "name": "one", "status": "done" },
                { "id": "a2", "name": "two", "status": "running" },
                { "id": "a3", "name": "three", "status": "failed" },
            ]},
            "dialog": null,
        })));
        app
    }
}

#[cfg(test)]
mod tests {
    use fontaine_remote::{EndpointAddr, SecretKey};
    use serde_json::json;

    use super::fixtures::*;
    use super::*;

    #[test]
    fn a_link_asks_first_and_connects_only_after_the_person_agrees() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        let node = ticket().node.id.to_string();
        assert_eq!(
            *app.screen(),
            Screen::Confirm {
                host: node.chars().take(10).collect()
            }
        );
        app.decline_pairing();
        assert_eq!(*app.screen(), Screen::Scan);
        assert!(app.confirm_pairing().is_none(), "a declined link is gone");
    }

    #[test]
    fn the_session_starts_on_the_paired_event_and_not_before() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        assert!(matches!(
            app.screen(),
            Screen::Pairing {
                first_time: true,
                ..
            }
        ));
        app.on_client_event(ClientEvent::Connected);
        assert!(matches!(app.screen(), Screen::Pairing { .. }));
        app.on_client_event(ClientEvent::Paired);
        assert_eq!(*app.screen(), Screen::Session);
    }

    #[test]
    fn a_link_submitted_while_pairing_is_ignored() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.submit_link(&ticket().link());
        assert!(matches!(app.screen(), Screen::Pairing { .. }));
    }

    #[test]
    fn a_set_notice_reaches_the_view() {
        let mut app = App::new();
        app.set_notice("cannot read the paired hosts".to_string());
        assert_eq!(app.view().notice, Some("cannot read the paired hosts"));
    }

    #[test]
    fn text_that_is_no_link_stays_on_scan_with_a_notice() {
        let mut app = App::new();
        app.submit_link("hello");
        assert_eq!(*app.screen(), Screen::Scan);
        assert!(
            app.view()
                .notice
                .expect("a notice")
                .contains("not a Fontaine pairing code")
        );
    }

    #[test]
    fn a_rejected_pairing_shows_the_reason_text() {
        for reason in [Reason::PairingDeclined, Reason::Reused, Reason::Expired] {
            let mut app = App::new();
            app.submit_link(&ticket().link());
            app.confirm_pairing();
            let action = app.on_client_event(ClientEvent::Failed(AttachError::Rejected(reason)));
            assert!(matches!(action, Some(Action::Stop)));
            assert_eq!(*app.screen(), Screen::Error(reason.describe().to_string()));
            assert!(app.back_to_scan().is_none());
            assert_eq!(*app.screen(), Screen::Scan);
        }
    }

    #[test]
    fn revoked_and_not_paired_after_pairing_show_the_reason_text() {
        for reason in [Reason::Revoked, Reason::NotPaired] {
            let mut app = paired();
            app.on_client_event(ClientEvent::Failed(AttachError::Rejected(reason)));
            assert_eq!(*app.screen(), Screen::Error(reason.describe().to_string()));
            assert!(app.view().entries.is_empty());
        }
    }

    #[test]
    fn the_host_closing_ends_the_session_with_its_message() {
        let mut app = paired();
        assert!(matches!(
            app.on_client_event(ClientEvent::Bye),
            Some(Action::Stop)
        ));
        assert_eq!(
            *app.screen(),
            Screen::Error(Reason::Closed.describe().to_string())
        );
    }

    #[test]
    fn a_failure_with_causes_lists_them() {
        let mut app = paired();
        let error = AttachError::Store(std::io::Error::other("disk full"));
        app.on_client_event(ClientEvent::Failed(error));
        let Screen::Error(text) = app.screen() else {
            panic!("an error")
        };
        assert!(text.contains("disk full"), "{text}");
    }

    #[test]
    fn the_transcript_follows_the_snapshot_and_its_events() {
        let mut app = paired();
        app.on_client_event(snapshot(json!({
            "entries": [{ "User": "hi" }, { "Assistant": { "text": "he", "streaming": true } }],
            "status": { "mode": "manual", "model": "m", "running": true, "branch": "main" },
            "dialog": null,
        })));
        app.on_client_event(event(
            json!({ "kind": "append", "at": 1, "text": "llo", "streaming": false }),
        ));
        app.on_client_event(event(
            json!({ "kind": "set", "at": 2, "entry": { "Error": "bad" } }),
        ));
        app.on_client_event(event(
            json!({ "kind": "set", "at": 9, "entry": { "Error": "gap" } }),
        ));
        let view = app.view();
        assert_eq!(view.entries.len(), 3);
        assert!(
            matches!(&view.entries[1], Entry::Assistant { text, streaming: false } if text == "hello")
        );
        assert_eq!(view.model, "m");
        assert_eq!(view.branch, Some("main"));
        assert_eq!(view.mode.as_ref().map(|m| m.label), Some("manual"));
        assert!(view.running);
        app.on_client_event(event(json!({ "kind": "truncate", "len": 1 })));
        assert_eq!(app.view().entries.len(), 1);
    }

    const CYCLE: &[&str] = &["manual", "acceptEdits", "auto", "afk"];

    #[test]
    fn mode_choices_keep_cycle_order_and_mark_the_current_mode() {
        let mut app = paired();
        assert!(app.mode_choices().is_empty());
        with_modes(&mut app, "auto", CYCLE);
        let choices = app.mode_choices();
        let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, CYCLE);
        assert_eq!(
            choices
                .iter()
                .filter(|c| c.current)
                .map(|c| &*c.name)
                .collect::<Vec<_>>(),
            ["auto"]
        );
        assert_eq!(choices[1].label, "⏵⏵ accept edits");
        assert_eq!(mode_label("someNewMode"), "someNewMode");
    }

    #[test]
    fn set_mode_sends_only_a_listed_different_mode_on_a_connected_session() {
        let mut app = paired();
        assert!(app.set_mode("auto").is_none(), "no status yet");
        with_modes(&mut app, "manual", CYCLE);
        let Some(Action::Send(ClientMsg::SetMode { message_id, mode })) = app.set_mode("auto")
        else {
            panic!("a SetMode");
        };
        assert_eq!(mode, "auto");
        assert!(!message_id.is_empty());
        assert!(app.set_mode("manual").is_none(), "the current mode");
        assert!(app.set_mode("dontAsk").is_none(), "an unlisted mode");
        // No optimistic update: the control moves when the host says so.
        assert_eq!(app.view().mode.unwrap().name, "manual");
        with_modes(&mut app, "auto", CYCLE);
        assert_eq!(app.view().mode.unwrap().name, "auto");
    }

    #[test]
    fn an_older_host_shows_the_mode_and_never_receives_a_set_mode() {
        let mut app = paired();
        with_modes(&mut app, "manual", &[]);
        assert!(app.set_mode("auto").is_none());
        let mode = app.view().mode.expect("the mode is shown");
        assert!(!mode.settable);
        assert_eq!(mode.label, "manual");
    }

    #[test]
    fn the_mode_is_not_settable_while_reconnecting() {
        let mut app = paired();
        with_modes(&mut app, "manual", CYCLE);
        assert!(app.view().mode.unwrap().settable);
        app.on_client_event(ClientEvent::Reconnecting { after_ms: 2000 });
        assert!(!app.view().mode.unwrap().settable);
        assert!(app.set_mode("auto").is_none());
    }

    #[test]
    fn the_view_names_the_host_and_clears_it_with_the_session() {
        let mut app = paired();
        assert!(!app.view().host.is_empty());
        app.back_to_scan();
        assert!(app.view().host.is_empty());
    }

    fn identity_status(task: &str) -> ClientEvent {
        event(json!({
            "kind": "status",
            "status": { "mode": "manual", "model": "m", "session": {
                "computer": "box", "root": "/w/proj", "name": null, "task": task,
            } },
        }))
    }

    #[test]
    fn a_new_session_identity_is_remembered_once_per_change() {
        let mut app = paired();
        let node = ticket().node.id.to_string();
        let Some(Action::Remember { node: got, session }) =
            app.on_client_event(identity_status("a"))
        else {
            panic!("the first identity is remembered");
        };
        assert_eq!(got, node);
        assert_eq!(session.computer, "box");
        assert!(app.on_client_event(identity_status("a")).is_none());
        assert!(matches!(
            app.on_client_event(identity_status("b")),
            Some(Action::Remember { .. })
        ));
        let snap = snapshot(json!({
            "entries": [], "dialog": null,
            "status": { "session": { "computer": "box", "root": "/w/proj", "task": "c" } },
        }));
        assert!(matches!(
            app.on_client_event(snap),
            Some(Action::Remember { .. })
        ));
    }

    #[test]
    fn a_failed_store_write_is_retried_on_the_next_status() {
        let mut app = paired();
        assert!(matches!(
            app.on_client_event(identity_status("a")),
            Some(Action::Remember { .. })
        ));
        assert!(app.on_client_event(identity_status("a")).is_none());
        app.remember_failed();
        assert!(matches!(
            app.on_client_event(identity_status("a")),
            Some(Action::Remember { .. })
        ));
    }

    #[test]
    fn a_second_host_with_the_same_identity_is_still_remembered() {
        let mut app = paired();
        assert!(matches!(
            app.on_client_event(identity_status("a")),
            Some(Action::Remember { .. })
        ));
        app.back_to_scan();
        let node = SecretKey::from_bytes(&[8; 32]).public();
        app.set_hosts(vec![StoredHost {
            node: node.to_string(),
            label: "other".into(),
            addr: EndpointAddr::new(node),
            session: None,
        }]);
        app.connect_host(&node.to_string());
        app.on_client_event(ClientEvent::Connected);
        let Some(Action::Remember { node: got, .. }) = app.on_client_event(identity_status("a"))
        else {
            panic!("the same identity from another host is remembered");
        };
        assert_eq!(got, node.to_string());
    }

    #[test]
    fn the_view_names_the_host_by_its_stored_facts() {
        let mut app = paired();
        let node = ticket().node.id.to_string();
        assert_eq!(app.view().host, short_node(&node));
        let host = |session| StoredHost {
            node: node.clone(),
            label: short_node(&node),
            addr: EndpointAddr::new(ticket().node.id),
            session,
        };
        app.set_hosts(vec![host(None)]);
        assert_eq!(app.view().host, short_node(&node));
        app.set_hosts(vec![host(Some(SessionIdentity {
            computer: "box".into(),
            root: "/w/proj".into(),
            ..Default::default()
        }))]);
        let view = app.view();
        assert_eq!(view.host, "box · proj");
        assert_eq!(view.host_names, ["box · proj"]);
    }

    #[test]
    fn an_approval_never_offers_always_allow_and_refuses_it() {
        let mut app = paired();
        app.on_client_event(event(json!({
            "kind": "dialog",
            "dialog": approval(&["allow once", "allow session", "always allow", "deny"]),
        })));
        let Some(DialogView::Approval { choices, .. }) = app.view().dialog else {
            panic!("an approval");
        };
        assert_eq!(choices, ["allow once", "allow session", "deny"]);
        assert!(app.answer_approval("always allow", None).is_none());
        assert!(app.answer_approval("ALWAYS ALLOW", None).is_none());
        assert!(app.answer_approval("allow forever", None).is_none());
        let Some(Action::Send(ClientMsg::ApprovalAnswer { id, answer })) =
            app.answer_approval("deny", Some("no".into()))
        else {
            panic!("an answer");
        };
        assert_eq!(
            (id, answer.choice.as_str(), answer.feedback.as_deref()),
            (7, "deny", Some("no"))
        );
        assert!(
            app.answer_approval("allow once", None).is_none(),
            "answers once"
        );
    }

    #[test]
    fn a_disconnect_mid_approval_sends_no_answer_and_the_snapshot_reopens_it() {
        let mut app = paired();
        app.on_client_event(event(json!({
            "kind": "dialog", "dialog": approval(&["allow once", "deny"]),
        })));
        app.on_client_event(ClientEvent::Reconnecting { after_ms: 500 });
        assert_eq!(app.view().reconnecting_in_ms, Some(500));
        assert!(app.answer_approval("allow once", None).is_none());
        let Some(DialogView::Approval { answerable, .. }) = app.view().dialog else {
            panic!("the dialog stays visible");
        };
        assert!(!answerable);
        app.on_client_event(ClientEvent::Connected);
        app.on_client_event(snapshot(json!({
            "entries": [], "status": null, "dialog": approval(&["allow once", "deny"]),
        })));
        assert!(app.view().reconnecting_in_ms.is_none());
        assert!(matches!(
            app.answer_approval("allow once", None),
            Some(Action::Send(ClientMsg::ApprovalAnswer { .. }))
        ));
    }

    #[test]
    fn a_question_is_answered_with_one_option_and_a_multi_select_is_left_to_the_host() {
        let mut app = paired();
        let question = |multi: bool| {
            json!({ "dialog": "question", "id": 3, "agent": "", "index": 0, "questions": [{
                "question": "which?", "header": "h", "multiSelect": multi,
                "options": [{ "label": "a", "description": "" }, { "label": "b", "description": "" }],
            }]})
        };
        app.on_client_event(event(json!({ "kind": "dialog", "dialog": question(true) })));
        assert!(app.answer_question(0).is_none());
        let Some(DialogView::Question { host_only_note, .. }) = app.view().dialog else {
            panic!("a question");
        };
        assert!(host_only_note.is_some());
        app.on_client_event(event(
            json!({ "kind": "dialog", "dialog": question(false) }),
        ));
        assert!(app.answer_question(5).is_none());
        let Some(Action::Send(ClientMsg::QuestionReply {
            id,
            index,
            options,
            reply,
        })) = app.answer_question(1)
        else {
            panic!("a reply");
        };
        assert_eq!(
            (id, index, options, reply.as_str()),
            (3, 0, vec!["a".to_string(), "b".to_string()], "b")
        );
    }

    #[test]
    fn a_host_only_dialog_says_the_host_is_waiting() {
        let mut app = paired();
        app.on_client_event(event(json!({
            "kind": "dialog", "dialog": { "dialog": "host_only", "what": "a device pairing" },
        })));
        assert!(
            matches!(app.view().dialog, Some(DialogView::HostWaiting(w)) if w == "a device pairing")
        );
        assert!(app.answer_approval("deny", None).is_none());
    }

    #[test]
    fn a_slash_line_is_a_slash_and_other_text_a_prompt() {
        let mut app = paired();
        assert!(matches!(
            app.send_prompt("  hello "),
            Some(Action::Send(ClientMsg::Prompt { text, .. })) if text == "hello"
        ));
        assert!(matches!(
            app.send_prompt("/cost"),
            Some(Action::Send(ClientMsg::Slash { line, .. })) if line == "/cost"
        ));
        assert!(app.send_prompt("   ").is_none());
        assert!(
            app.send_prompt(&"x".repeat(MAX_MESSAGE_BYTES + 1))
                .is_none()
        );
        assert!(app.view().notice.expect("a notice").contains("limit"));
        assert!(matches!(
            app.interrupt(),
            Some(Action::Send(ClientMsg::Interrupt))
        ));
    }

    #[test]
    fn message_ids_differ() {
        let mut app = paired();
        let id = |a: Option<Action>| match a {
            Some(Action::Send(ClientMsg::Prompt { message_id, .. })) => message_id,
            _ => panic!("a prompt"),
        };
        let first = id(app.send_prompt("a"));
        assert_ne!(first, id(app.send_prompt("b")));
    }

    #[test]
    fn a_rejected_prompt_and_host_notices_reach_the_view() {
        let mut app = paired();
        app.on_client_event(ClientEvent::PromptRejected {
            message_id: "x".into(),
            reason: Reason::InboxFull,
        });
        assert_eq!(app.view().notice, Some(Reason::InboxFull.describe()));
        app.on_client_event(ClientEvent::Notice {
            severity: Level::Warning,
            text: "careful".into(),
        });
        assert_eq!(app.view().notice, Some("host: careful"));
    }

    #[test]
    fn a_host_warning_after_an_answer_reopens_the_dialog() {
        let mut app = paired();
        app.on_client_event(event(json!({
            "kind": "dialog", "dialog": approval(&["allow once", "deny"]),
        })));
        assert!(app.answer_approval("allow once", None).is_some());
        assert!(app.answer_approval("allow once", None).is_none());
        app.on_client_event(ClientEvent::Notice {
            severity: Level::Warning,
            text: "busy".into(),
        });
        assert!(app.answer_approval("allow once", None).is_some());
    }

    #[test]
    fn reconnecting_clears_when_the_link_is_back() {
        let mut app = paired();
        app.on_client_event(ClientEvent::Reconnecting { after_ms: 1000 });
        assert_eq!(app.view().reconnecting_in_ms, Some(1000));
        app.on_client_event(ClientEvent::Connected);
        assert!(app.view().reconnecting_in_ms.is_none());
        assert_eq!(*app.screen(), Screen::Session);
    }

    #[test]
    fn a_stored_host_reattaches_without_a_scan_and_starts_on_connect() {
        let mut app = App::new();
        let node = SecretKey::from_bytes(&[8; 32]).public();
        let host = StoredHost {
            node: node.to_string(),
            label: "work".into(),
            addr: EndpointAddr::new(node),
            session: None,
        };
        app.set_hosts(vec![host.clone()]);
        assert!(app.connect_host("nope").is_none());
        assert!(matches!(
            app.connect_host(&host.node),
            Some(Action::Start(Target::Host(_)))
        ));
        assert!(matches!(
            app.screen(),
            Screen::Pairing {
                first_time: false,
                ..
            }
        ));
        app.on_client_event(ClientEvent::Connected);
        assert_eq!(*app.screen(), Screen::Session);
        assert!(matches!(app.back_to_scan(), Some(Action::Stop)));
    }

    #[test]
    fn the_bar_lists_main_then_running_then_failed_then_the_rest() {
        let app = with_agents();
        let names: Vec<&str> = app.view().agents.iter().map(|c| c.name).collect();
        assert_eq!(names, ["main", "two", "three", "one"]);
        assert!(app.view().agents[0].selected);
    }

    #[test]
    fn the_bar_is_hidden_while_only_main_exists_or_the_host_is_old() {
        let mut app = paired();
        assert!(app.view().agents.is_empty());
        app.on_client_event(snapshot(json!({
            "status": { "agents": [{ "id": null, "name": "main", "status": "idle" }] },
        })));
        assert!(app.view().agents.is_empty());
    }

    #[test]
    fn suggestions_list_on_main_and_are_empty_in_a_subagent_view() {
        let mut app = with_agents();
        let view = app.view();
        let names: Vec<&str> = view.suggestions("/co", 3).iter().map(|e| e.name).collect();
        assert_eq!(names, ["compact", "context", "cost"]);
        app.view_agent(Some("a1"));
        assert!(app.view().suggestions("/co", 3).is_empty());
    }

    #[test]
    fn skills_from_a_status_reach_the_view_and_the_suggestions() {
        let mut app = paired();
        assert!(app.view().skills.is_empty());
        app.on_client_event(snapshot(json!({
            "status": { "skills": [{ "name": "review", "hint": "[pr]" }] },
        })));
        let view = app.view();
        assert_eq!(view.skills.len(), 1);
        let found = view.suggestions("/rev", 4);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].name, found[0].hint), ("review", "[pr]"));
    }

    #[test]
    fn viewing_a_subagent_shows_its_transcript_and_sends_to_it() {
        let mut app = with_agents();
        assert_eq!(app.view().entries.len(), 1);
        app.view_agent(Some("a1"));
        assert_eq!(app.view().entries, [Entry::User("to a1".into())]);
        assert!(app.view().header.is_some());
        assert!(!app.view().commands_allowed);
        let Some(Action::Send(ClientMsg::AgentMessage { agent, text, .. })) =
            app.send_prompt("keep going")
        else {
            panic!("an agent message");
        };
        assert_eq!((agent.as_str(), text.as_str()), ("a1", "keep going"));
        // A line that is not a command is still a message to the agent.
        assert!(matches!(
            app.send_prompt("what is /tmp?"),
            Some(Action::Send(ClientMsg::AgentMessage { .. }))
        ));
        app.view_agent(None);
        assert!(matches!(
            app.send_prompt("hello"),
            Some(Action::Send(ClientMsg::Prompt { .. }))
        ));
        assert!(app.view().header.is_none());
    }

    #[test]
    fn a_slash_line_in_a_subagent_view_is_refused_locally() {
        let mut app = with_agents();
        app.view_agent(Some("a1"));
        assert!(app.send_prompt("/cost").is_none());
        assert_eq!(app.view().notice, Some(MAIN_ONLY));
    }

    #[test]
    fn stop_names_the_viewed_subagent_and_main_has_none() {
        let mut app = with_agents();
        assert!(app.stop_agent().is_none());
        app.view_agent(Some("a2"));
        assert!(matches!(
            app.stop_agent(),
            Some(Action::Send(ClientMsg::StopAgent { agent })) if agent == "a2"
        ));
    }

    #[test]
    fn an_unknown_agent_cannot_be_viewed() {
        let mut app = with_agents();
        app.view_agent(Some("nope"));
        assert!(app.view().header.is_none());
    }

    #[test]
    fn agent_tagged_events_build_that_transcript_and_agent_gone_returns_to_main() {
        let mut app = with_agents();
        app.on_client_event(event(
            json!({ "kind": "set", "at": 1, "entry": { "Assistant": { "text": "he", "streaming": true } }, "agent": "a1" }),
        ));
        app.on_client_event(event(
            json!({ "kind": "append", "at": 1, "text": "llo", "streaming": false, "agent": "a1" }),
        ));
        app.view_agent(Some("a1"));
        assert!(matches!(
            &app.view().entries[1],
            Entry::Assistant { text, .. } if text == "hello"
        ));
        app.on_client_event(event(
            json!({ "kind": "truncate", "len": 1, "agent": "a1" }),
        ));
        assert_eq!(app.view().entries.len(), 1);
        // The main transcript was never touched.
        app.view_agent(None);
        assert_eq!(app.view().entries, [Entry::User("main line".into())]);
        app.view_agent(Some("a1"));
        app.on_client_event(event(json!({ "kind": "agent_gone", "agent": "a1" })));
        assert!(app.view().header.is_none());
        assert_eq!(app.view().entries, [Entry::User("main line".into())]);
    }

    #[test]
    fn a_viewed_agent_that_left_the_list_stays_viewable() {
        let mut app = with_agents();
        app.view_agent(Some("a1"));
        app.on_client_event(event(json!({ "kind": "status", "status": {
            "agents": [
                { "id": null, "name": "main", "status": "idle" },
                { "id": "a2", "name": "two", "status": "running" },
            ] } })));
        assert_eq!(app.view().header.expect("a header").status, "not listed");
        assert_eq!(app.view().entries, [Entry::User("to a1".into())]);
        assert!(matches!(
            app.send_prompt("again"),
            Some(Action::Send(ClientMsg::AgentMessage { .. }))
        ));
    }

    #[test]
    fn the_agent_that_asks_is_badged_and_main_is_when_the_dialog_names_none() {
        let mut app = with_agents();
        let ask = |agent: &str| {
            json!({ "kind": "dialog", "dialog": { "dialog": "approval", "id": 1, "tool": "bash",
                "agent": agent, "agent_name": "two", "summary": "", "reason": "",
                "choices": ["deny"], "preview": null } })
        };
        app.on_client_event(event(ask("a2")));
        let waiting: Vec<&str> = app
            .view()
            .agents
            .iter()
            .filter(|c| c.waiting)
            .map(|c| c.name)
            .collect();
        assert_eq!(waiting, ["two"]);
        app.on_client_event(event(ask("")));
        let waiting: Vec<&str> = app
            .view()
            .agents
            .iter()
            .filter(|c| c.waiting)
            .map(|c| c.name)
            .collect();
        assert_eq!(waiting, ["main"]);
    }

    #[test]
    fn a_new_snapshot_drops_a_view_of_an_agent_the_host_no_longer_has() {
        let mut app = with_agents();
        app.view_agent(Some("a1"));
        app.on_client_event(snapshot(json!({ "entries": [], "agent_entries": {} })));
        assert!(app.view().header.is_none());
    }

    #[test]
    fn a_snapshot_keeps_a_view_of_an_agent_listed_without_a_transcript() {
        let mut app = with_agents();
        app.view_agent(Some("a3"));
        app.on_client_event(snapshot(json!({
            "entries": [], "agent_entries": {},
            "status": { "agents": [{ "id": "a3", "name": "three", "status": "running" }] },
        })));
        assert!(app.view().header.is_some());
    }

    #[test]
    fn status_chips_and_queued_lines_reach_the_view() {
        let mut app = paired();
        app.on_client_event(snapshot(json!({
            "status": { "goal": [125, false], "running_agents": 2, "scheduled": 1,
                "background_shells": 1, "background_monitors": 0, "queued": ["next"],
                "todos": [{ "content": "t", "status": "pending" }] },
        })));
        let view = app.view();
        assert_eq!(
            view.chips,
            [
                "goal: 2m",
                "2 agents running",
                "1 scheduled",
                "1 background shell"
            ]
        );
        assert_eq!(view.queued, ["next"]);
        assert_eq!(view.todos.len(), 1);
    }

    #[test]
    fn events_before_the_session_starts_are_ignored() {
        let mut app = App::new();
        app.on_client_event(snapshot(json!({ "entries": [{ "User": "x" }] })));
        assert!(app.view().entries.is_empty());
        assert!(app.send_prompt("hi").is_none());
        assert!(app.interrupt().is_none());
    }
}
