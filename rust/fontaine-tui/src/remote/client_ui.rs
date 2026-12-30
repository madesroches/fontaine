//! `fontaine attach`: the terminal UI of a device. It runs no agent, loads no credentials and no
//! project config. An `App` is built purely from the host's events and painted with the same
//! renderers as the host's; what the person types becomes a client message.
//!
//! Nothing local may enter the mirrored transcript: the host addresses entries by position, so an
//! entry the client added would shift every later `Set`. Local words (a refusal, a reconnect)
//! therefore go to the status bar, and the few paths of `App` that write a notice are undone.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fontaine_remote::device::{self, MessageIds};
use fontaine_remote::mirror::{
    self, Applied, Dialog, RemoteEvent, Severity, Snapshot, Status, TodoStatus, ToolStatus,
    TranscriptSink,
};
use fontaine_remote::{
    AttachError, AttachOptions, Client, ClientEvent, ClientMsg, ClientStore, Level, Target,
};
use fontaine_sdk::core::config::{EditorMode, PermissionMode};
use fontaine_sdk::core::notice::Severity as SdkSeverity;
use fontaine_sdk::core::permissions::{Answer, ApprovalRequest, Offers};
use fontaine_sdk::core::preview::{DiffKind, DiffLine, DiffPreview};
use fontaine_sdk::core::tier::Tier;
use fontaine_sdk::tools::ask_user::{Question, QuestionOption, QuestionReply};
use fontaine_sdk::tools::todo::{TodoItem, TodoStatus as SdkTodoStatus};
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::EnableBracketedPaste;
use ratatui::crossterm::terminal::enable_raw_mode;
use tokio::sync::{mpsc, oneshot};

use crate::app::{Action, App, Input, RemoteIndicator};
use crate::commands::{Command, parse_command};
use crate::screen::{Anchored, FrameWriter, Screen, Tty};
use crate::transcript::{self, Transcript};
use crate::{
    LiveScreen, ReaderPause, TerminalGuard, hyperlink, linear, read_terminal, restore_terminal,
};

const HOST_SIDE: &str = "that runs at the host";

fn apply_status(app: &mut App, status: Status) {
    let mut session = app.session.clone();
    session.mode = super::mode_named(&status.mode).unwrap_or(PermissionMode::Manual);
    session.model = status.model;
    session.effort = status.effort.and_then(|effort| effort.parse().ok());
    session.afk = status.afk;
    session.afk_stopped = status.afk_stopped;
    session.guardian_off = status.guardian_off;
    session.queued = status.queued;
    app.session = session;
    if app.running != status.running {
        app.set_running(status.running);
    }
    app.todos
        .set_items(status.todos.iter().map(todo_from_wire).collect());
    app.status.cwd = PathBuf::from(status.cwd);
    app.status.branch = status.branch;
    app.status.running_agents = status.running_agents;
    // The host's list leads with a `main` row it adds in `status_of`, which is not a tree agent.
    app.agent_summaries = status
        .agents
        .into_iter()
        .filter(|agent| agent.id.is_some())
        .collect();
    app.status.background_shells = status.background_shells;
    app.status.background_monitors = status.background_monitors;
    app.status.scheduled = status.scheduled;
    app.status.goal = status
        .goal
        .map(|(secs, waiting)| (Duration::from_secs(secs), waiting));
}

fn preview_from_wire(preview: mirror::DiffPreview) -> DiffPreview {
    DiffPreview {
        path: preview.path,
        added: preview.added,
        removed: preview.removed,
        lines: preview
            .lines
            .into_iter()
            .map(|line| DiffLine {
                kind: match line.kind {
                    mirror::DiffKind::Added => DiffKind::Added,
                    mirror::DiffKind::Removed => DiffKind::Removed,
                    mirror::DiffKind::Gap => DiffKind::Gap,
                    mirror::DiffKind::Context | mirror::DiffKind::Unknown => DiffKind::Context,
                },
                old_no: line.old_no,
                new_no: line.new_no,
                text: line.text,
            })
            .collect(),
        hidden: preview.hidden,
    }
}

fn question_from_wire(question: mirror::Question) -> Question {
    Question {
        question: question.question,
        header: question.header,
        options: question
            .options
            .into_iter()
            .map(|option| QuestionOption {
                label: option.label,
                description: option.description,
            })
            .collect(),
        multi_select: question.multi_select,
    }
}

fn todo_from_wire(item: &mirror::TodoItem) -> TodoItem {
    TodoItem {
        content: item.content.clone(),
        status: match item.status {
            TodoStatus::InProgress => SdkTodoStatus::InProgress,
            TodoStatus::Completed => SdkTodoStatus::Completed,
            TodoStatus::Pending | TodoStatus::Unknown => SdkTodoStatus::Pending,
        },
    }
}

/// The entry this terminal paints for what the host sent. A kind it does not know becomes a
/// warning at the host's position, so every later position still lines up.
pub(crate) fn from_wire(entry: mirror::Entry) -> transcript::Entry {
    use transcript::Entry as Local;
    match entry {
        mirror::Entry::User(text) => Local::User(text),
        mirror::Entry::Assistant { text, streaming } => Local::Assistant { text, streaming },
        mirror::Entry::Tool {
            id,
            tool,
            summary,
            status,
            ordinal,
            call,
            args,
            output,
            diff,
        } => Local::Tool {
            id,
            tool,
            summary,
            status: match status {
                ToolStatus::Pending => transcript::ToolStatus::Pending,
                ToolStatus::Done => transcript::ToolStatus::Done,
                ToolStatus::Failed(why) => transcript::ToolStatus::Failed(why),
                ToolStatus::Denied(why) => transcript::ToolStatus::Denied(why),
                ToolStatus::Interrupted | ToolStatus::Unknown => {
                    transcript::ToolStatus::Interrupted
                }
            },
            ordinal,
            call,
            args,
            output: output.map(|o| transcript::ToolOutput {
                text: o.text,
                clipped: o.clipped,
            }),
            diff: diff.map(preview_from_wire),
        },
        mirror::Entry::Reasoning {
            text,
            live,
            streaming,
            clipped,
            ended,
        } => Local::Reasoning {
            // The host sends a whole entry, never its events, so a settled card's text is all
            // settled; a streaming one's is all open.
            settled: if streaming { 0 } else { text.len() },
            text,
            live,
            streaming,
            clipped,
            ended,
        },
        mirror::Entry::Notice {
            severity,
            headline,
            hint,
        } => Local::Notice {
            severity: match severity {
                Severity::Warning => SdkSeverity::Warning,
                Severity::Info | Severity::Unknown => SdkSeverity::Info,
            },
            headline,
            hint,
        },
        mirror::Entry::Attachment(name) => Local::Attachment(name),
        mirror::Entry::Error(text) => Local::Error(text),
        mirror::Entry::Shell {
            command,
            output,
            exit_code,
        } => Local::Shell {
            command,
            output,
            exit_code,
        },
        mirror::Entry::Other(kind) => Local::Notice {
            severity: SdkSeverity::Warning,
            headline: format!("the host sent an entry this terminal cannot show ({kind})"),
            hint: None,
        },
    }
}

/// The device's `App` as the shared mirror rules see it.
struct AppSink<'a>(&'a mut App);

impl AppSink<'_> {
    /// The transcript an event is about: the main conversation, or a subagent's, started empty the
    /// first time the host mentions it.
    fn transcript(&mut self, agent: Option<&str>) -> &mut Transcript {
        match agent {
            Some(id) => &mut self.0.view_of(id.to_string()).transcript,
            None => &mut self.0.transcript,
        }
    }

    fn leave_dropped_view(&mut self) {
        if self
            .0
            .viewing
            .as_ref()
            .is_some_and(|id| !self.0.agent_views.contains_key(id))
        {
            self.0.view(None);
        }
    }
}

impl TranscriptSink for AppSink<'_> {
    fn set(&mut self, agent: Option<&str>, at: usize, entry: mirror::Entry) {
        self.transcript(agent).mirror_set(at, from_wire(entry));
    }

    fn append(&mut self, agent: Option<&str>, at: usize, text: &str, streaming: bool) {
        self.transcript(agent).mirror_append(at, text, streaming);
    }

    fn truncate(&mut self, agent: Option<&str>, len: usize) -> bool {
        self.transcript(agent).mirror_truncate(len)
    }

    fn agent_gone(&mut self, agent: &str) {
        self.0.agent_views.remove(agent);
        self.leave_dropped_view();
    }

    fn retain_agents(&mut self, keep: &dyn Fn(&str) -> bool) {
        self.0.agent_views.retain(|id, _| keep(id));
        self.leave_dropped_view();
    }
}

/// Applies one host event to the device's `App`. A dialog is returned for the caller to install,
/// since it needs the device's own bookkeeping.
pub(crate) fn apply_event(app: &mut App, event: RemoteEvent) -> Option<Option<Dialog>> {
    match mirror::apply_event(&mut AppSink(app), event) {
        // A clear on the host; a rewind keeps a non-zero length and does not reprint.
        Applied::Cleared => app.reprint = true,
        Applied::Status(status) => apply_status(app, *status),
        Applied::Dialog(dialog) => return Some(dialog),
        Applied::Transcript | Applied::Ignored => {}
    }
    None
}

/// Replaces what the device shows with the host's whole state.
pub(crate) fn apply_snapshot(app: &mut App, snapshot: Snapshot) -> Option<Dialog> {
    let (status, dialog) = mirror::apply_snapshot(&mut AppSink(app), snapshot);
    // What scrollback holds of the old state is stale: the screen is written again from the top.
    app.reprint = true;
    if let Some(status) = status {
        apply_status(app, status);
    }
    dialog
}

/// The dialog the host showed, as the device has it open.
enum Waiting {
    Approval {
        id: u64,
        answer: oneshot::Receiver<Answer>,
    },
    Question {
        id: u64,
        index: usize,
        options: Vec<String>,
        answer: oneshot::Receiver<QuestionReply>,
    },
}

/// What a person's input at a device came to.
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Send(ClientMsg),
    Detach,
    Nothing,
}

pub(crate) struct RemoteClientUi {
    pub(crate) app: App,
    waiting: Option<Waiting>,
    /// The host's dialog as last installed: the host publishes a dialog only when it changes, so
    /// a device that closed its copy without a taken answer could not otherwise reopen it.
    shown: Option<Dialog>,
    /// Set while an answer sent to the host has not yet closed the dialog.
    answer_sent: bool,
    ids: MessageIds,
    /// The modes the host lets a device pick, from its last status; empty for an older host.
    modes: Vec<String>,
    /// Whether the host classifies a `Line`, from its last status; an older host would drop the
    /// connection on one.
    lines: bool,
}

impl RemoteClientUi {
    pub(crate) fn new(mut app: App) -> RemoteClientUi {
        app.remote_indicator = Some(RemoteIndicator::dim("attached"));
        app.attached_device = true;
        RemoteClientUi {
            app,
            waiting: None,
            shown: None,
            answer_sent: false,
            ids: MessageIds::new("c"),
            modes: Vec::new(),
            lines: false,
        }
    }

    /// The mode Shift+Tab asks the host for: the entry after the mirrored mode, the first when
    /// that mode is not listed, skipping AFK when the host would refuse it. `None` for a host
    /// that lists no modes.
    fn next_mode(&self) -> Option<String> {
        let current = self.app.session.mode.as_str();
        let at = self.modes.iter().position(|mode| mode == current);
        let afk_refused = self.app.session.guardian_off || self.app.session.afk_stopped;
        let afk = PermissionMode::Afk.as_str();
        let mut next = at.map_or(0, |i| (i + 1) % self.modes.len().max(1));
        if self.modes.get(next).is_some_and(|mode| mode == afk) && afk_refused {
            next = (next + 1) % self.modes.len();
        }
        self.modes.get(next).cloned()
    }

    pub(crate) fn event(&mut self, event: RemoteEvent) {
        if let RemoteEvent::Status { status } = &event {
            self.modes.clone_from(&status.modes);
            self.lines = status.lines;
        }
        if let Some(dialog) = apply_event(&mut self.app, event) {
            self.install(dialog);
        }
    }

    pub(crate) fn snapshot(&mut self, snapshot: Snapshot) {
        if let Some(status) = &snapshot.status {
            self.modes.clone_from(&status.modes);
            self.lines = status.lines;
        }
        let dialog = apply_snapshot(&mut self.app, snapshot);
        self.install(dialog);
    }

    /// Opens the host's dialog on the device, or closes the one that went away.
    fn install(&mut self, dialog: Option<Dialog>) {
        self.answer_sent = false;
        self.shown = dialog.clone();
        self.waiting = None;
        self.app.approval = None;
        self.app.queued_approvals.clear();
        self.app.questions.clear();
        match dialog {
            None => {}
            Some(Dialog::Approval {
                id,
                tool,
                agent,
                agent_name,
                summary,
                args,
                reason,
                choices,
                preview,
                proposed_rule,
            }) => {
                let request = ApprovalRequest {
                    tool,
                    agent,
                    agent_name,
                    tool_use_id: None,
                    args: serde_json::Value::Null,
                    summary,
                    arg_rows: args,
                    tier: Tier::Human,
                    reason,
                    offers: Offers {
                        session: choices.iter().any(|c| c == device::ALLOW_SESSION),
                        always: false,
                    },
                    proposed_rule,
                    preview: preview.map(preview_from_wire),
                };
                let (reply, answer) = oneshot::channel();
                self.app.begin_approval(request, reply);
                self.waiting = Some(Waiting::Approval { id, answer });
            }
            Some(Dialog::Question {
                id,
                agent,
                index,
                questions,
            }) => {
                let Some(question) = questions.into_iter().nth(index).map(question_from_wire)
                else {
                    return;
                };
                let options = question.options.iter().map(|o| o.label.clone()).collect();
                let (reply, answer) = oneshot::channel();
                // Only the sub-question the host is on: each is answered on its own.
                self.app.begin_question(agent, vec![question], reply);
                self.waiting = Some(Waiting::Question {
                    id,
                    index,
                    options,
                    answer,
                });
            }
            Some(Dialog::HostOnly { what }) => {
                self.app.attach_notice = Some(format!("the host is waiting on {what}"));
            }
            Some(Dialog::Unknown) => {
                self.app.attach_notice = Some("the host is waiting on a prompt".to_string());
            }
        }
    }

    /// A host warning after an answer was sent means the host may have refused it: the dialog is
    /// still pending there, so it is opened again here.
    pub(crate) fn host_warned(&mut self) {
        if self.answer_sent {
            self.reopen();
        }
    }

    fn reopen(&mut self) {
        let dialog = self.shown.clone();
        self.install(dialog);
    }

    /// What a dialog answered on the device means for the host, once the person has picked.
    pub(crate) fn answered(&mut self) -> Option<ClientMsg> {
        let had_dialog = self.waiting.is_some();
        let message = self.take_answer();
        if message.is_some() {
            self.answer_sent = true;
        } else if had_dialog && self.waiting.is_none() {
            // A pick that sent nothing (a decline or a typed reply) closed the device's copy.
            self.reopen();
        }
        message
    }

    fn take_answer(&mut self) -> Option<ClientMsg> {
        match self.waiting.as_mut()? {
            Waiting::Approval { id, answer } => {
                let picked = answer.try_recv().ok()?;
                let id = *id;
                self.waiting = None;
                let (choice, feedback) = match picked {
                    Answer::AllowOnce => (device::ALLOW_ONCE, None),
                    Answer::AllowSession => (device::ALLOW_SESSION, None),
                    Answer::Deny { feedback } => (device::DENY, feedback),
                    // The device never offers these; deny rather than guess.
                    Answer::AllowAlways | Answer::AllowUpdated { .. } => (device::DENY, None),
                };
                let offered: &[String] = match &self.shown {
                    Some(Dialog::Approval { choices, .. }) => choices,
                    _ => &[],
                };
                device::approval_answer(id, choice, feedback, offered)
            }
            Waiting::Question {
                id,
                index,
                options,
                answer,
            } => {
                let reply = answer.try_recv().ok()?;
                let (id, index, options) = (*id, *index, std::mem::take(options));
                self.waiting = None;
                match reply {
                    QuestionReply::Answered(answers) => {
                        if answers.first().is_some_and(|a| a.selected.len() > 1) {
                            self.app.attach_notice = Some(
                                "a device can only give one option per question; answer a multi-select question at the host"
                                    .to_string(),
                            );
                            return None;
                        }
                        let Some(label) = answers.first().and_then(|a| a.selected.first()) else {
                            self.app.attach_notice = Some(
                                "a typed answer can only be given at the host; pick an option"
                                    .to_string(),
                            );
                            return None;
                        };
                        Some(ClientMsg::QuestionReply {
                            id,
                            index,
                            options,
                            reply: label.clone(),
                        })
                    }
                    // Declining a question is the host's call.
                    _ => {
                        self.app.attach_notice = Some(format!("{HOST_SIDE}: declining a question"));
                        None
                    }
                }
            }
        }
    }

    /// Feeds one terminal input to the app and says what the device does with it.
    pub(crate) fn input(&mut self, input: Input) -> Outcome {
        let kept = self.app.transcript.entries.len();
        let action = self.app.handle_input(input);
        // Anything the app wrote to the transcript itself would shift the host's positions.
        self.app.transcript.mirror_cut(kept);
        self.action(action)
    }

    fn local(&mut self, text: &str) -> Outcome {
        self.app.attach_notice = Some(text.to_string());
        Outcome::Nothing
    }

    fn line(&mut self, text: String) -> Outcome {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Outcome::Nothing;
        }
        let message_id = self.ids.next();
        if text.starts_with('!') {
            return self.route(text, message_id);
        }
        match parse_command(&text) {
            Some(Command::Other { name, .. }) if name == "detach" => Outcome::Detach,
            Some(Command::Exit) => Outcome::Detach,
            Some(Command::Todos) => {
                self.app.toggle_todos();
                Outcome::Nothing
            }
            Some(Command::Transcript) => {
                self.app.toggle_transcript();
                Outcome::Nothing
            }
            Some(Command::Vim) => {
                self.app.input.mode = match self.app.input.mode {
                    EditorMode::Emacs => EditorMode::Vim,
                    EditorMode::Vim => EditorMode::Emacs,
                };
                self.app.input.vim = Default::default();
                let message = format!("{} editing on this device", self.app.input.mode.as_str());
                self.local(&message)
            }
            Some(Command::Keybindings) => {
                // The status bar holds one line, and the mirrored transcript takes nothing local.
                let flat = self
                    .app
                    .keymap
                    .rows()
                    .into_iter()
                    .filter(|(_, keys, _)| !keys.is_empty())
                    .map(|(action, keys, _)| {
                        let keys = keys.iter().map(ToString::to_string).collect::<Vec<_>>();
                        format!("{action}={}", keys.join(","))
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                self.local(&flat)
            }
            Some(Command::Copy(argument)) => self.copy(&argument),
            Some(Command::Theme(_)) => self.local("the theme is set in this terminal's own config"),
            _ => self.route(text, message_id),
        }
    }

    fn route(&mut self, text: String, message_id: String) -> Outcome {
        match device::route_line(&text, self.lines, message_id) {
            Some(message) => Outcome::Send(message),
            None => self.local(device::OLD_HOST_SHELL),
        }
    }

    fn copy(&mut self, argument: &str) -> Outcome {
        let message =
            crate::commands::copy_reply(argument, self.app.shown(), crate::clipboard::copy)
                .unwrap_or_else(|e| e);
        self.local(&message)
    }

    fn action(&mut self, action: Action) -> Outcome {
        match action {
            Action::None => Outcome::Nothing,
            Action::Submit(text, attachments) => {
                if !attachments.is_empty() {
                    return self.local("attachments are host-side; they were not sent");
                }
                self.line(text)
            }
            Action::Queue(queued) => {
                use fontaine_sdk::core::steering::Queued;
                match queued {
                    Queued::Message(text) => self.line(text),
                    Queued::Shell(raw) => self.line(raw),
                    Queued::Command(raw) | Queued::Skill { raw, .. } => self.line(raw),
                    // The attach client refuses attachments before an entry like this is queued.
                    Queued::Attached { .. } => {
                        self.local("attachments are host-side; they were not sent")
                    }
                }
            }
            Action::Command { raw, .. } => self.line(raw),
            Action::Interrupt => Outcome::Send(ClientMsg::Interrupt),
            Action::Quit => Outcome::Detach,
            Action::CycleMode => match self.next_mode() {
                Some(mode) => Outcome::Send(ClientMsg::SetMode {
                    message_id: self.ids.next(),
                    mode,
                }),
                None => self.local("the mode is changed at the host"),
            },
            Action::Shell(command) => self.line(format!("!{command}")),
            Action::AttachClipboard => self.local("attachments are host-side"),
            Action::EditQueued => self.local("queued messages are edited at the host"),
            _ => self.local(HOST_SIDE),
        }
    }
}

/// How an attach ended.
#[derive(Debug)]
pub enum AttachEnd {
    /// The person left with Ctrl+D or `/detach`; the host session continues.
    Detached,
    /// The host said goodbye: remote control was turned off, or the session ended.
    HostClosed,
    Failed(AttachError),
}

pub struct AttachParams {
    pub target: Target,
    pub options: AttachOptions,
    pub store: Arc<dyn ClientStore>,
    /// Draw for a screen reader instead of the live area.
    pub linear: bool,
}

/// Takes over the terminal and drives a host from it until the person leaves or the attach ends.
pub async fn run_attached(params: AttachParams) -> Result<AttachEnd, String> {
    enable_raw_mode().map_err(|e| {
        format!(
            "could not start the terminal UI: {}",
            fontaine_sdk::tools::error_chain::chain(&e)
        )
    })?;
    let _ = ratatui::crossterm::execute!(std::io::stdout(), EnableBracketedPaste);
    std::panic::set_hook(crate::terminal_panic_hook(std::panic::take_hook()));
    let screen: Option<Arc<Mutex<LiveScreen>>> = if params.linear {
        None
    } else {
        match Screen::new(
            Anchored::new(CrosstermBackend::new(FrameWriter::stdout())),
            || Anchored::new(CrosstermBackend::new(FrameWriter::discarding(Tty::std()))),
        ) {
            Ok(screen) => Some(Arc::new(Mutex::new(screen))),
            Err(e) => {
                restore_terminal();
                return Err(format!(
                    "could not start the terminal UI: {}",
                    fontaine_sdk::tools::error_chain::chain(&e)
                ));
            }
        }
    };
    let _guard = TerminalGuard {
        screen: screen.clone(),
    };
    let (tx, mut input) = mpsc::unbounded_channel();
    let stop = Arc::new(AtomicBool::new(false));
    let pause = Arc::new(ReaderPause::default());
    let reader = {
        let (stop, pause) = (stop.clone(), pause.clone());
        tokio::task::spawn_blocking(move || read_terminal(&tx, &stop, &pause))
    };
    let hyperlinks = hyperlink::supported(|k| std::env::var(k).ok(), cfg!(windows));
    let mut linear = linear::Linear::new(std::io::stdout());
    let on_error = stop.clone();
    let mut render = move |app: &mut App| {
        let rendered = match &screen {
            Some(screen) => {
                app.links.enabled = hyperlinks;
                match screen.lock() {
                    Ok(mut screen) => if app.flush {
                        screen.commit_all(app)
                    } else {
                        screen.render(app)
                    }
                    .is_ok(),
                    Err(_) => false,
                }
            }
            None => {
                app.linear = true;
                linear.render(app).is_ok()
            }
        };
        if !rendered {
            on_error.store(true, Ordering::Relaxed);
        }
    };

    let mut client = Client::start(params.target, params.options, params.store);
    let mut ui = RemoteClientUi::new(App::new(PermissionMode::Manual, String::new()));
    ui.app.transcript.notice("connecting…");
    let epoch = Instant::now();
    let end = loop {
        ui.app.spinner_frame =
            (epoch.elapsed().as_millis() / u128::from(crate::spinner::FRAME_MS)) as u64;
        ui.app.turn_elapsed = ui.app.turn_started.map(|started| started.elapsed());
        // The device loads no config, so its bar is always the default program's.
        crate::statusbar::render_default(&mut ui.app);
        render(&mut ui.app);
        if stop.load(Ordering::Relaxed) {
            break AttachEnd::Detached;
        }
        let tick = if ui.app.running {
            Duration::from_millis(crate::spinner::FRAME_MS)
        } else {
            Duration::from_secs(1)
        };
        tokio::select! {
            input = input.recv() => {
                let Some(input) = input else {
                    break AttachEnd::Detached;
                };
                match ui.input(input) {
                    Outcome::Send(message) => client.send(message),
                    Outcome::Detach => break AttachEnd::Detached,
                    Outcome::Nothing => {}
                }
                if let Some(message) = ui.answered() {
                    client.send(message);
                }
            }
            event = client.events.recv() => {
                let Some(event) = event else {
                    break AttachEnd::HostClosed;
                };
                match event {
                    ClientEvent::Paired => {
                        ui.app.attach_notice = Some("paired with the host".to_string());
                    }
                    // Only a controller pairing asks for one, which this terminal client never does.
                    ClientEvent::Bound(_) => {}
                    ClientEvent::Connected => {
                        ui.app.remote_indicator = Some(RemoteIndicator::dim("attached"));
                    }
                    ClientEvent::Reconnecting { .. } => {
                        ui.app.remote_indicator = Some(RemoteIndicator::dim("reconnecting…"));
                    }
                    ClientEvent::Snapshot { state, .. } => {
                        match serde_json::from_str::<Snapshot>(&state) {
                            Ok(snapshot) => ui.snapshot(snapshot),
                            Err(e) => break AttachEnd::Failed(AttachError::protocol_from("undecodable snapshot", e)),
                        }
                    }
                    ClientEvent::Event { event, .. } => ui.event(event),
                    ClientEvent::Notice { severity, text } => {
                        if severity == Level::Warning {
                            ui.host_warned();
                        }
                        ui.app.attach_notice = Some(match severity {
                            Level::Info => text,
                            Level::Warning => format!("warning: {text}"),
                        });
                    }
                    ClientEvent::Accepted { .. } => {}
                    ClientEvent::PromptRejected { reason, .. } => {
                        ui.app.attach_notice = Some(reason.describe().to_string());
                    }
                    ClientEvent::Bye => break AttachEnd::HostClosed,
                    ClientEvent::Failed(error) => break AttachEnd::Failed(error),
                }
            }
            () = tokio::time::sleep(tick) => {}
        }
    };
    stop.store(true, Ordering::Relaxed);
    client.stop();
    // What the screen held back is written out so the conversation stays in the terminal.
    ui.app.flush = true;
    crate::statusbar::render_default(&mut ui.app);
    render(&mut ui.app);
    let _ = tokio::time::timeout(Duration::from_millis(500), reader).await;
    Ok(end)
}

#[cfg(test)]
mod tests {
    use fontaine_sdk::core::turn::SessionEvent;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use serde_json::json;

    use super::*;
    use crate::remote::MirrorTracker;
    use crate::remote::event::status_of;
    use crate::theme::Theme;
    use crate::transcript::Entry as HostEntry;
    use fontaine_remote::WireAnswer;
    use fontaine_remote::mirror::Entry;

    fn app() -> App {
        App::new(PermissionMode::Manual, "m".into())
    }

    fn key(code: KeyCode) -> Input {
        Input::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_line(ui: &mut RemoteClientUi, text: &str) -> Outcome {
        for c in text.chars() {
            ui.input(key(KeyCode::Char(c)));
        }
        ui.input(key(KeyCode::Enter))
    }

    fn approval_dialog(id: u64, choices: &[&str]) -> Dialog {
        Dialog::Approval {
            id,
            tool: "write".into(),
            agent: String::new(),
            agent_name: String::new(),
            summary: "notes.txt".into(),
            args: String::new(),
            reason: "it writes".into(),
            choices: choices.iter().map(|c| c.to_string()).collect(),
            preview: None,
            proposed_rule: Some("write(notes.txt)".into()),
        }
    }

    fn screen_text(app: &mut App) -> Vec<String> {
        let mut screen =
            Screen::new(TestBackend::new(60, 24), || TestBackend::new(60, 24)).unwrap();
        screen.render(app).unwrap();
        let rows = |buffer: &ratatui::buffer::Buffer| -> Vec<String> {
            (0..buffer.area.height)
                .map(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, y)].symbol().to_string())
                        .collect::<String>()
                        .trim_end()
                        .to_string()
                })
                .filter(|row| !row.is_empty())
                .collect()
        };
        let mut all = rows(screen.backend().scrollback());
        all.extend(rows(screen.backend().buffer()));
        all
    }

    #[test]
    fn only_a_main_truncate_to_zero_that_cut_entries_reprints() {
        let truncate = |len, agent: Option<&str>| RemoteEvent::Truncate {
            len,
            agent: agent.map(String::from),
        };
        let mut device = app();
        device.transcript.error("a");
        device.transcript.error("b");
        apply_event(&mut device, truncate(1, None));
        assert!(!device.reprint);
        apply_event(&mut device, truncate(0, Some("a1")));
        assert!(!device.reprint);
        apply_event(&mut device, truncate(0, None));
        assert!(device.reprint);
        device.reprint = false;
        apply_event(&mut device, truncate(0, None));
        assert!(!device.reprint);
    }

    #[test]
    fn the_devices_bar_shows_the_mode_and_the_attached_indicator() {
        let mut device = app();
        device.remote_indicator = Some(RemoteIndicator::dim("attached"));
        crate::statusbar::render_default(&mut device);
        let text = screen_text(&mut device).join("\n");
        assert!(text.contains("manual · m"), "{text}");
        assert!(text.contains("attached"), "{text}");
    }

    #[test]
    fn a_device_renders_the_same_screen_as_the_host_from_events_alone() {
        let mut host = app();
        host.session.model = "m".into();
        let mut tracker = MirrorTracker::new(false);
        let mut device = RemoteClientUi::new(app());
        host.transcript.user("make a note".into());
        host.on_event(SessionEvent::AssistantDelta("Writing it.".into()));
        host.on_event(SessionEvent::ToolCall {
            id: "c".into(),
            tool: "write".into(),
            args: json!({ "path": "notes.txt", "content": "hello" }),
        });
        host.on_event(SessionEvent::ToolResult {
            id: "c".into(),
            tool: "write".into(),
            success: true,
            text: "wrote 5 bytes".into(),
        });
        host.on_event(SessionEvent::Assistant("Done.".into()));
        for event in tracker.diff(&host) {
            let wire = serde_json::to_value(&event).unwrap();
            device.event(serde_json::from_value(wire).unwrap());
        }
        device.app.remote_indicator = None;
        let theme = Theme::preset(Default::default());
        assert_eq!(
            host.transcript.lines(60, &theme),
            device.app.transcript.lines(60, &theme)
        );
        // Both screens show the same transcript rows; the device's status line is its own.
        let on_host = screen_text(&mut host);
        let on_device = screen_text(&mut device.app);
        let body = |rows: &[String]| {
            rows.iter()
                .filter(|row| {
                    ["make a note", "Writing it.", "write", "Done."]
                        .iter()
                        .any(|needle| row.contains(needle))
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(body(&on_host), body(&on_device));
        assert!(!body(&on_host).is_empty());
    }

    #[test]
    fn what_a_person_types_becomes_a_prompt_or_a_slash_message() {
        let mut ui = RemoteClientUi::new(app());
        assert!(matches!(
            type_line(&mut ui, "hello there"),
            Outcome::Send(ClientMsg::Prompt { text, .. }) if text == "hello there"
        ));
        assert!(matches!(
            type_line(&mut ui, "/compact"),
            Outcome::Send(ClientMsg::Slash { line, .. }) if line == "/compact"
        ));
        assert_eq!(type_line(&mut ui, "/detach"), Outcome::Detach);
        // An older host cannot classify a line, so a shell line is refused here.
        assert_eq!(type_line(&mut ui, "!ls"), Outcome::Nothing);
        assert!(
            ui.app
                .attach_notice
                .as_deref()
                .is_some_and(|n| n.contains("too old"))
        );
    }

    fn with_lines() -> RemoteClientUi {
        let mut ui = RemoteClientUi::new(app());
        ui.lines = true;
        ui
    }

    #[test]
    fn a_host_that_classifies_lines_gets_every_line_as_typed() {
        let mut ui = with_lines();
        for (typed, sent) in [
            ("!ls", "!ls"),
            (r"!dir C:\", r"!dir C:\"),
            ("/cost", "/cost"),
            ("hello", "hello"),
            ("/model x", "/model x"),
        ] {
            assert!(
                matches!(
                    type_line(&mut ui, typed),
                    Outcome::Send(ClientMsg::Line { text, .. }) if text == sent
                ),
                "{typed}"
            );
        }
    }

    #[test]
    fn the_commands_about_this_terminal_run_here_and_send_nothing() {
        let mut ui = with_lines();
        let before = ui.app.input.mode;
        assert_eq!(type_line(&mut ui, "/vim"), Outcome::Nothing);
        assert_ne!(ui.app.input.mode, before);
        assert_eq!(type_line(&mut ui, "/vim"), Outcome::Nothing);
        assert_eq!(ui.app.input.mode, before);
        assert_eq!(type_line(&mut ui, "/keybindings"), Outcome::Nothing);
        assert!(
            ui.app
                .attach_notice
                .as_deref()
                .is_some_and(|n| n.contains('=') && !n.contains(";;") && !n.contains("; ;"))
        );
        assert_eq!(type_line(&mut ui, "/copy"), Outcome::Nothing);
        assert!(
            ui.app
                .attach_notice
                .as_deref()
                .is_some_and(|n| n.contains("no assistant reply"))
        );
        assert_eq!(type_line(&mut ui, "/theme dark"), Outcome::Nothing);
        assert!(
            ui.app
                .attach_notice
                .as_deref()
                .is_some_and(|n| n.contains("own config"))
        );
    }

    #[test]
    fn nothing_the_app_writes_locally_lands_in_the_mirrored_transcript() {
        let mut ui = RemoteClientUi::new(app());
        ui.event(RemoteEvent::Set {
            at: 0,
            entry: Entry::User("hi".into()),
            agent: None,
        });
        ui.install(Some(approval_dialog(
            3,
            &["allow once", "allow session", "deny"],
        )));
        ui.app.answer_grace = Duration::ZERO;
        ui.input(key(KeyCode::Char('y')));
        assert_eq!(ui.app.transcript.entries.len(), 1);
        let message = ui.answered().expect("the answer goes to the host");
        assert_eq!(
            message,
            ClientMsg::ApprovalAnswer {
                id: 3,
                answer: WireAnswer {
                    choice: "allow once".into(),
                    feedback: None
                }
            }
        );
    }

    #[test]
    fn an_approval_offers_no_always_and_a_denial_carries_its_reason() {
        let mut ui = RemoteClientUi::new(app());
        ui.install(Some(approval_dialog(9, &["allow once", "deny"])));
        let footer = ui
            .app
            .approval
            .as_ref()
            .expect("an approval")
            .footer(60)
            .iter()
            .map(|l| l.to_string())
            .collect::<String>();
        assert!(!footer.contains("always allow") && !footer.contains("allow session"));
        ui.app.answer_grace = Duration::ZERO;
        ui.input(key(KeyCode::Down));
        ui.input(key(KeyCode::Enter));
        for c in "too risky".chars() {
            ui.input(key(KeyCode::Char(c)));
        }
        ui.input(key(KeyCode::Enter));
        let Some(ClientMsg::ApprovalAnswer { id, answer }) = ui.answered() else {
            panic!("an approval answer");
        };
        assert_eq!(id, 9);
        assert_eq!(answer.choice, "deny");
        assert_eq!(answer.feedback.as_deref(), Some("too risky"));
    }

    #[test]
    fn the_devices_approval_prompt_shows_the_argument_rows_the_host_sent() {
        let mut ui = RemoteClientUi::new(app());
        let mut dialog = approval_dialog(9, &["allow once", "deny"]);
        let Dialog::Approval { args, .. } = &mut dialog else {
            panic!("an approval");
        };
        *args = "timeout_secs: 300".into();
        ui.install(Some(dialog));
        let approval = ui.app.approval.as_ref().expect("an approval");
        assert_eq!(approval.request.arg_rows, "timeout_secs: 300");
        let body: Vec<String> = approval
            .body(60, &Theme::preset(Default::default()))
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(body.iter().any(|l| l == "timeout_secs: 300"), "{body:?}");
    }

    #[test]
    fn a_question_is_answered_one_sub_question_at_a_time_with_its_options() {
        use fontaine_remote::mirror::{Question, QuestionOption};
        let option = |label: &str| QuestionOption {
            label: label.into(),
            description: "d".into(),
        };
        let question = |text: &str| Question {
            question: text.into(),
            header: "h".into(),
            options: vec![option("a"), option("b")],
            multi_select: false,
        };
        let mut ui = RemoteClientUi::new(app());
        ui.install(Some(Dialog::Question {
            id: 5,
            agent: "main".into(),
            index: 1,
            questions: vec![question("one?"), question("two?")],
        }));
        ui.app.answer_grace = Duration::ZERO;
        ui.input(key(KeyCode::Char('2')));
        ui.input(key(KeyCode::Enter));
        assert_eq!(
            ui.answered(),
            Some(ClientMsg::QuestionReply {
                id: 5,
                index: 1,
                options: vec!["a".into(), "b".into()],
                reply: "b".into(),
            })
        );
    }

    #[test]
    fn a_dialog_the_host_still_has_open_can_be_answered_again() {
        use fontaine_remote::mirror::{Question, QuestionOption};
        let mut ui = RemoteClientUi::new(app());
        ui.install(Some(approval_dialog(4, &["allow once", "deny"])));
        ui.app.answer_grace = Duration::ZERO;
        ui.input(key(KeyCode::Char('y')));
        assert!(ui.answered().is_some());
        assert!(ui.app.approval.is_none());
        // The host refused the answer and warned; its dialog is still pending.
        ui.host_warned();
        assert!(ui.app.approval.is_some());
        ui.app.answer_grace = Duration::ZERO;
        ui.input(key(KeyCode::Char('y')));
        assert!(matches!(
            ui.answered(),
            Some(ClientMsg::ApprovalAnswer { id: 4, .. })
        ));

        // A typed reply sends nothing, so the question opens again.
        let option = |label: &str| QuestionOption {
            label: label.into(),
            description: "d".into(),
        };
        ui.install(Some(Dialog::Question {
            id: 5,
            agent: String::new(),
            index: 0,
            questions: vec![Question {
                question: "q?".into(),
                header: "h".into(),
                options: vec![option("a"), option("b")],
                multi_select: false,
            }],
        }));
        ui.waiting = match ui.waiting.take() {
            Some(Waiting::Question {
                id, index, options, ..
            }) => {
                let (reply, answer) = oneshot::channel();
                reply
                    .send(QuestionReply::Answered(Vec::new()))
                    .expect("receiver is alive");
                Some(Waiting::Question {
                    id,
                    index,
                    options,
                    answer,
                })
            }
            other => other,
        };
        assert!(ui.answered().is_none());
        assert!(matches!(ui.waiting, Some(Waiting::Question { id: 5, .. })));
        assert!(!ui.app.questions.is_empty());
    }

    #[test]
    fn a_multi_select_answer_with_several_options_is_refused_with_a_notice() {
        use fontaine_remote::mirror::{Question, QuestionOption};
        use fontaine_sdk::tools::ask_user::QuestionAnswer;
        let option = |label: &str| QuestionOption {
            label: label.into(),
            description: "d".into(),
        };
        let mut ui = RemoteClientUi::new(app());
        ui.install(Some(Dialog::Question {
            id: 6,
            agent: String::new(),
            index: 0,
            questions: vec![Question {
                question: "q?".into(),
                header: "h".into(),
                options: vec![option("a"), option("b")],
                multi_select: true,
            }],
        }));
        ui.waiting = match ui.waiting.take() {
            Some(Waiting::Question {
                id, index, options, ..
            }) => {
                let (reply, answer) = oneshot::channel();
                reply
                    .send(QuestionReply::Answered(vec![QuestionAnswer {
                        question: "q?".into(),
                        selected: vec!["a".into(), "b".into()],
                        other: None,
                    }]))
                    .expect("receiver is alive");
                Some(Waiting::Question {
                    id,
                    index,
                    options,
                    answer,
                })
            }
            other => other,
        };
        assert!(ui.answered().is_none());
        assert!(
            ui.app
                .attach_notice
                .as_deref()
                .is_some_and(|n| n.contains("multi-select"))
        );
    }

    #[test]
    fn a_host_only_dialog_is_a_status_line_and_nothing_to_answer() {
        let mut ui = RemoteClientUi::new(app());
        ui.install(Some(Dialog::HostOnly {
            what: "a device pairing".into(),
        }));
        assert!(ui.app.approval.is_none() && ui.app.questions.is_empty());
        assert!(
            ui.app
                .attach_notice
                .as_deref()
                .is_some_and(|n| n.contains("waiting"))
        );
        assert!(ui.answered().is_none());
    }

    fn status_in(mode: &str, listed: bool, guardian_off: bool, afk_stopped: bool) -> RemoteEvent {
        let host = app();
        let mut status = status_of(&host);
        status.mode = mode.into();
        status.guardian_off = guardian_off;
        status.afk_stopped = afk_stopped;
        if !listed {
            status.modes.clear();
        }
        RemoteEvent::Status {
            status: Box::new(status),
        }
    }

    fn back_tab() -> Input {
        Input::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
    }

    fn set_mode_of(outcome: Outcome) -> String {
        match outcome {
            Outcome::Send(ClientMsg::SetMode { mode, message_id }) => {
                assert!(!message_id.is_empty());
                mode
            }
            other => panic!("expected a SetMode, got {other:?}"),
        }
    }

    #[test]
    fn shift_tab_asks_the_host_for_the_next_listed_mode() {
        let mut ui = RemoteClientUi::new(app());
        ui.event(status_in("manual", true, false, false));
        assert_eq!(set_mode_of(ui.input(back_tab())), "acceptEdits");
        ui.event(status_in("auto", true, false, false));
        assert_eq!(set_mode_of(ui.input(back_tab())), "afk");
        ui.event(status_in("afk", true, false, false));
        assert_eq!(set_mode_of(ui.input(back_tab())), "manual");
    }

    #[test]
    fn shift_tab_skips_afk_the_host_would_refuse() {
        for (guardian_off, afk_stopped) in [(true, false), (false, true)] {
            let mut ui = RemoteClientUi::new(app());
            ui.event(status_in("auto", true, guardian_off, afk_stopped));
            assert_eq!(set_mode_of(ui.input(back_tab())), "manual");
        }
    }

    #[test]
    fn shift_tab_from_an_unlisted_mode_asks_for_the_first_entry() {
        let mut ui = RemoteClientUi::new(app());
        ui.event(status_in("dontAsk", true, false, false));
        assert_eq!(set_mode_of(ui.input(back_tab())), "manual");
    }

    #[test]
    fn shift_tab_stays_local_for_a_host_that_lists_no_modes() {
        let mut ui = RemoteClientUi::new(app());
        ui.event(status_in("manual", false, false, false));
        assert_eq!(ui.input(back_tab()), Outcome::Nothing);
    }

    #[test]
    fn a_devices_live_tail_resolves_an_agent_by_name_from_the_status() {
        let mut host = app();
        host.agent_summaries = vec![crate::remote::AgentSummary {
            id: Some("agent-3".into()),
            name: "worker".into(),
            parent: None,
            agent_type: String::new(),
            model: String::new(),
            status: "running".into(),
            depth: 1,
            spend: String::new(),
            idle: false,
        }];
        let mut device = RemoteClientUi::new(app());
        device.event(RemoteEvent::Status {
            status: Box::new(status_of(&host)),
        });
        assert_eq!(device.app.agent_summaries.len(), 1);
        assert_eq!(device.app.agent_summaries[0].name, "worker");
        device
            .app
            .view_of("agent-3".into())
            .transcript
            .notice("working");
        device.app.transcript.on_event(SessionEvent::ToolCall {
            id: "j".into(),
            tool: "job_output".into(),
            args: json!({ "id": "worker" }),
        });
        let call = device.app.transcript.entries[0].clone();
        assert_eq!(device.app.live_tail(&call, 40).expect("a tail").len(), 1);
    }

    #[test]
    fn an_attached_bar_keeps_the_agents_count_with_no_agent_list() {
        let mut host = app();
        host.agent_summaries = vec![crate::remote::AgentSummary {
            id: Some("agent-3".into()),
            name: "worker".into(),
            parent: None,
            agent_type: String::new(),
            model: String::new(),
            status: "running".into(),
            depth: 1,
            spend: String::new(),
            idle: false,
        }];
        host.status.running_agents = 1;
        let mut device = RemoteClientUi::new(app());
        device.event(RemoteEvent::Status {
            status: Box::new(status_of(&host)),
        });
        crate::statusbar::render_default(&mut device.app);
        assert!(!device.app.agent_list.has_rows());
        let text = screen_text(&mut device.app).join("\n");
        assert!(text.contains("1 agent running"), "{text}");
    }

    #[test]
    fn interrupt_and_local_only_keys_are_sorted_out() {
        let mut ui = RemoteClientUi::new(app());
        ui.event(RemoteEvent::Status {
            status: Box::new(Status {
                mode: "auto".into(),
                model: "x".into(),
                effort: Some("high".into()),
                running: true,
                afk: false,
                afk_stopped: false,
                guardian_off: false,
                queued: Vec::new(),
                todos: Vec::new(),
                cwd: "/w".into(),
                branch: None,
                running_agents: 0,
                background_shells: 0,
                background_monitors: 0,
                scheduled: 0,
                goal: None,
                agents: Vec::new(),
                modes: Vec::new(),
                skills: Vec::new(),
                session: None,
                lines: false,
                images: false,
            }),
        });
        assert!(ui.app.running && ui.app.session.mode == PermissionMode::Auto);
        assert_eq!(
            ui.input(key(KeyCode::Esc)),
            Outcome::Send(ClientMsg::Interrupt)
        );
        assert_eq!(
            ui.input(Input::Key(KeyEvent::new(
                KeyCode::Char('d'),
                KeyModifiers::CONTROL
            ))),
            Outcome::Detach
        );
    }

    #[test]
    fn a_call_written_to_a_small_device_scrollback_still_shows_its_outcome() {
        let theme = Theme::preset(Default::default());
        let mut host = app();
        host.on_event(SessionEvent::ToolCall {
            id: "c".into(),
            tool: "write".into(),
            args: json!({ "path": "notes.txt", "content": "hello" }),
        });
        let mut device = RemoteClientUi::new(app());
        device.event(RemoteEvent::Set {
            at: 0,
            entry: crate::remote::event::to_wire(&host.transcript.entries[0]),
            agent: None,
        });
        // A live area over budget writes the pending call into the device's scrollback.
        assert!(
            !device
                .app
                .transcript
                .commit_within(60, &theme, 1)
                .is_empty()
        );
        host.on_event(SessionEvent::ToolResult {
            id: "c".into(),
            tool: "write".into(),
            success: false,
            text: "disk full".into(),
        });
        device.event(RemoteEvent::Set {
            at: 0,
            entry: crate::remote::event::to_wire(&host.transcript.entries[0]),
            agent: None,
        });
        device.event(RemoteEvent::Set {
            at: 1,
            entry: Entry::User("next".into()),
            agent: None,
        });
        let live = device
            .app
            .transcript
            .live_lines(60, &theme)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(live.contains("disk full"), "{live}");
        assert!(live.contains("next"), "{live}");
        assert_eq!(device.app.transcript.mirror_entries().len(), 2);
    }

    #[test]
    fn an_entry_kind_the_host_added_lands_as_a_notice_at_its_position() {
        let mut ui = RemoteClientUi::new(app());
        ui.event(RemoteEvent::Set {
            at: 0,
            entry: Entry::Other("Hologram".into()),
            agent: None,
        });
        ui.event(RemoteEvent::Set {
            at: 1,
            entry: Entry::User("a".into()),
            agent: None,
        });
        ui.event(RemoteEvent::Set {
            at: 1,
            entry: Entry::User("b".into()),
            agent: None,
        });
        assert!(matches!(
            &ui.app.transcript.entries[0],
            HostEntry::Notice { headline, .. } if headline.contains("Hologram")
        ));
        assert_eq!(ui.app.transcript.entries[1], HostEntry::User("b".into()));
        assert_eq!(ui.app.transcript.entries.len(), 2);
    }

    #[test]
    fn an_unknown_dialog_shows_the_host_waiting_line() {
        let mut ui = RemoteClientUi::new(app());
        ui.install(Some(Dialog::Unknown));
        assert!(ui.app.approval.is_none() && ui.app.questions.is_empty());
        assert!(
            ui.app
                .attach_notice
                .as_deref()
                .is_some_and(|n| n.contains("waiting"))
        );
        assert!(ui.answered().is_none());
    }

    #[test]
    fn a_snapshot_that_drops_the_viewed_agent_returns_the_view_to_main() {
        let mut ui = RemoteClientUi::new(app());
        ui.snapshot(Snapshot {
            agent_entries: [("a1".to_string(), vec![Entry::User("x".into())])].into(),
            ..Snapshot::default()
        });
        ui.app.view(Some("a1".into()));
        assert_eq!(ui.app.viewing.as_deref(), Some("a1"));
        ui.snapshot(Snapshot::default());
        assert!(ui.app.viewing.is_none());
        assert!(ui.app.agent_views.is_empty());
    }

    #[test]
    fn a_snapshot_replaces_the_state_and_asks_for_a_full_redraw() {
        let mut ui = RemoteClientUi::new(app());
        ui.event(RemoteEvent::Set {
            at: 0,
            entry: Entry::User("stale".into()),
            agent: None,
        });
        ui.app.reprint = false;
        ui.snapshot(Snapshot {
            entries: vec![Entry::User("fresh".into())],
            agent_entries: Default::default(),
            status: None,
            dialog: None,
            github: None,
        });
        assert_eq!(
            ui.app.transcript.entries,
            vec![HostEntry::User("fresh".into())]
        );
        assert!(ui.app.reprint);
    }
}
