//! One session's Android-side state on top of the shared transcripts: which agent is on screen,
//! the status, the dialog and the notice. Nothing here touches the network or the screen.

use std::time::{Duration, Instant};

use fontaine_remote::device::{self, MessageIds, device_choices, mode_label};
use fontaine_remote::mirror::{
    self, AgentSummary, Applied, Dialog, Entry, RemoteEvent, Snapshot, Status, Transcripts,
};
use fontaine_remote::{ClientEvent, ClientMsg, Level, MAX_MESSAGE_BYTES, ROOT_AGENT, SessionKey};

use crate::composer_images::{ComposerImages, ImageOutcome};

use crate::app::{
    Action, AgentChip, AgentHeader, DialogView, HomeGroup, ModeChoice, ModeView, Screen, View,
};
use crate::layout;
use crate::live;

/// What a subagent's view says to a slash line: commands run in the main conversation only.
pub const MAIN_ONLY: &str = "switch to main to run commands";

/// What a device says when images are attached to a line that is a command.
pub const IMAGES_NOT_COMMANDS: &str = "images are sent with a message, not a command";
pub const IMAGES_MAIN_ONLY: &str = "images can only be sent to the main conversation";
pub const IMAGES_OLD_HOST: &str = "the host's fontaine cannot receive images";
/// What a device says when the session has not reported its status yet: the host may well
/// take images, so this must not read as a host that cannot.
pub const IMAGES_NOT_READY: &str = "wait for the session to connect before sending images";
pub const IMAGES_MAYBE_LOST: &str =
    "the images may not have reached the host; check the transcript before sending again";
/// What a device says to a send tapped while the link is down.
pub const LINK_DOWN: &str = "reconnecting, try again in a moment";

/// How long a session notice stays up; an untappable box over the transcript would otherwise
/// linger until the next prompt.
pub(crate) const NOTICE_TTL: Duration = Duration::from_secs(6);

struct SessionNotice {
    text: String,
    /// The first tick after it was set; `None` until then, since the mirror has no clock.
    since: Option<Instant>,
}

/// What one session's host last said: its transcript, status and dialog.
pub struct Mirror {
    transcripts: Transcripts,
    /// The agent on screen; `None` is the main conversation.
    viewing: Option<String>,
    status: Option<Status>,
    dialog: Option<Dialog>,
    /// Set once an answer went out, so a second tap cannot answer the same dialog twice; the
    /// host's next dialog event clears it.
    answer_sent: bool,
    reconnecting: bool,
    notice: Option<SessionNotice>,
    ids: MessageIds,
    /// The id of the image message the host has not answered yet.
    images_in_flight: Option<String>,
    /// How the last image message ended, until the activity reads it.
    image_outcome: Option<ImageOutcome>,
    /// Bumped whenever the session's transcripts are replaced or cut, so open cards fold.
    transcript_epoch: u64,
    /// The project's GitHub repository `owner/repo` from the host's last snapshot.
    github: Option<String>,
}

impl Default for Mirror {
    fn default() -> Mirror {
        Mirror::new()
    }
}

impl Mirror {
    pub fn new() -> Mirror {
        Mirror {
            transcripts: Transcripts::default(),
            viewing: None,
            status: None,
            dialog: None,
            answer_sent: false,
            reconnecting: false,
            notice: None,
            ids: MessageIds::new("a"),
            images_in_flight: None,
            image_outcome: None,
            transcript_epoch: 0,
            github: None,
        }
    }

    /// The link dropped; input is refused until it is back.
    pub(crate) fn link_down(&mut self) {
        self.reconnecting = true;
        self.images_unanswered();
    }

    /// The link ended with the image message unanswered: the host may or may not have it, so the
    /// images stay with the person.
    fn images_unanswered(&mut self) {
        if self.images_in_flight.take().is_some() {
            self.image_outcome = Some(ImageOutcome::Kept);
            self.set_notice(IMAGES_MAYBE_LOST.to_string());
        }
    }

    /// How the last image message ended, once.
    pub(crate) fn take_image_outcome(&mut self) -> Option<ImageOutcome> {
        self.image_outcome.take()
    }

    /// The session is over: an image message still waiting for its answer is kept by the person.
    pub(crate) fn ended(&mut self) -> Option<ImageOutcome> {
        self.images_unanswered();
        self.image_outcome.take()
    }

    /// Whether the host takes images and the main conversation is on screen.
    pub(crate) fn images_allowed(&self) -> bool {
        self.viewing.is_none() && self.status.as_ref().is_some_and(|s| s.images)
    }

    /// Why the host cannot be sent images now; `None` when it can.
    fn images_refusal(&self) -> Option<&'static str> {
        if self.viewing.is_some() {
            Some(IMAGES_MAIN_ONLY)
        } else if self.status.is_none() {
            Some(IMAGES_NOT_READY)
        } else if !self.status.as_ref().is_some_and(|s| s.images) {
            Some(IMAGES_OLD_HOST)
        } else {
            None
        }
    }

    pub(crate) fn link_up(&mut self) {
        self.reconnecting = false;
        // The hub replays only the gap, so an answer sent into the dead link is lost.
        self.answer_sent = false;
    }

    /// `None` until the host's first status.
    pub(crate) fn status(&self) -> Option<&Status> {
        self.status.as_ref()
    }

    /// A new notice restarts its time, even with the same text.
    fn set_notice(&mut self, text: String) {
        self.notice = Some(SessionNotice { text, since: None });
    }

    pub(crate) fn age_notice(&mut self, now: Instant) {
        let Some(notice) = &mut self.notice else {
            return;
        };
        let since = *notice.since.get_or_insert(now);
        if now.saturating_duration_since(since) >= NOTICE_TTL {
            self.notice = None;
        }
    }

    /// A line for the host. A host that classifies lines gets everything as one `Line`; an older
    /// one gets a slash line as `Slash` and the rest as `Prompt`, and a `!` line is refused here
    /// because it would reach that host as plain text for the model. While a subagent is on
    /// screen the text goes to that agent, and a `/` or `!` line is refused here.
    pub(crate) fn send_prompt(
        &mut self,
        text: &str,
        images: &mut ComposerImages,
    ) -> Option<Action> {
        let text = text.trim();
        if images.is_empty() && text.is_empty() {
            return None;
        }
        if self.reconnecting {
            self.set_notice(LINK_DOWN.to_string());
            return None;
        }
        if !images.is_empty() {
            if self.images_allowed() {
                return self.send_images(text, images);
            }
            // The images wait for a view that takes them; the text alone goes on.
            if text.is_empty() {
                let why = self
                    .images_refusal()
                    .expect("images_allowed was false, so a refusal applies");
                self.set_notice(why.to_string());
                return None;
            }
        }
        if text.len() > MAX_MESSAGE_BYTES {
            self.set_notice(format!(
                "that message is over the {} KiB limit",
                MAX_MESSAGE_BYTES / 1024
            ));
            return None;
        }
        if self.viewing.is_some() && text.starts_with(['/', '!']) {
            self.set_notice(MAIN_ONLY.to_string());
            return None;
        }
        let lines = self.status.as_ref().is_some_and(|s| s.lines);
        let message_id = self.ids.next();
        if let Some(agent) = self.viewing.clone() {
            self.notice = None;
            return Some(Action::Send(ClientMsg::AgentMessage {
                message_id,
                agent,
                text: text.to_string(),
            }));
        }
        let Some(message) = device::route_line(text, lines, message_id) else {
            self.set_notice(device::OLD_HOST_SHELL.to_string());
            return None;
        };
        self.notice = None;
        Some(Action::Send(message))
    }

    /// A message with the composer's images: parts, then the prompt that names them. The images
    /// stay in the composer, locked, until the host answers.
    fn send_images(&mut self, text: &str, images: &mut ComposerImages) -> Option<Action> {
        if images.is_sending() {
            self.set_notice("wait for the host to take the images first".to_string());
            return None;
        }
        if text.starts_with(['/', '!']) {
            self.set_notice(IMAGES_NOT_COMMANDS.to_string());
            return None;
        }
        if text.len() > MAX_MESSAGE_BYTES {
            self.set_notice(format!(
                "that message is over the {} KiB limit",
                MAX_MESSAGE_BYTES / 1024
            ));
            return None;
        }
        let message_id = self.ids.next();
        let frames = device::image_prompt(message_id.clone(), text, &images.jpegs());
        self.images_in_flight = Some(message_id);
        images.start_sending(text);
        self.notice = None;
        Some(Action::SendAll(frames))
    }

    /// Shows an agent's transcript, `None` for the main conversation. An agent the host never
    /// mentioned is ignored.
    pub(crate) fn view_agent(&mut self, target: Option<&str>) {
        match target {
            None => self.viewing = None,
            Some(id) if self.knows_agent(id) => self.viewing = Some(id.to_string()),
            Some(_) => {}
        }
    }

    fn knows_agent(&self, id: &str) -> bool {
        self.transcripts.agents.contains_key(id)
            || self
                .status
                .as_ref()
                .is_some_and(|s| s.agents.iter().any(|a| a.id.as_deref() == Some(id)))
    }

    /// Stops the agent on screen. Main is stopped with `interrupt`.
    pub(crate) fn stop_agent(&mut self) -> Option<Action> {
        let agent = self.viewing.clone()?;
        Some(Action::Send(ClientMsg::StopAgent { agent }))
    }

    /// The modes the host lets this device pick, in cycle order, the current one marked.
    pub(crate) fn mode_choices(&self) -> Vec<ModeChoice> {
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
    pub(crate) fn set_mode(&mut self, name: &str) -> Option<Action> {
        if self.reconnecting {
            return None;
        }
        let status = self.status.as_ref()?;
        if status.mode == name || !status.modes.iter().any(|mode| mode == name) {
            return None;
        }
        Some(Action::Send(ClientMsg::SetMode {
            message_id: self.ids.next(),
            mode: name.to_string(),
        }))
    }

    pub(crate) fn can_answer(&self) -> bool {
        !self.reconnecting && !self.answer_sent
    }

    /// Answers the approval with one of the offered choices. "Always allow" is never sent, and a
    /// choice the host did not offer is ignored.
    pub(crate) fn answer_approval(
        &mut self,
        choice: &str,
        feedback: Option<String>,
    ) -> Option<Action> {
        if !self.can_answer() {
            return None;
        }
        let Some(Dialog::Approval { id, choices, .. }) = &self.dialog else {
            return None;
        };
        let message = device::approval_answer(*id, choice, feedback, choices)?;
        self.answer_sent = true;
        Some(Action::Send(message))
    }

    /// Answers the question showing now with its option number `option`, one option per question.
    pub(crate) fn answer_question(&mut self, option: usize) -> Option<Action> {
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

    /// Feeds one event of this session to its mirror.
    pub(crate) fn on_client_event(&mut self, event: ClientEvent) {
        match event {
            // Pairing's own events never reach a session's mirror.
            ClientEvent::Paired | ClientEvent::Bound(_) => {}
            ClientEvent::Connected => self.reconnecting = false,
            ClientEvent::Snapshot { state, .. } => match Snapshot::parse(&state) {
                Ok(snapshot) => {
                    self.github = snapshot.github.clone();
                    let (status, dialog) = mirror::apply_snapshot(&mut self.transcripts, snapshot);
                    self.transcript_epoch += 1;
                    self.status = status;
                    if self
                        .viewing
                        .as_deref()
                        .is_some_and(|id| !self.knows_agent(id))
                    {
                        self.viewing = None;
                    }
                    self.set_dialog(dialog);
                }
                Err(_) => {
                    self.set_notice("the session state could not be read".to_string());
                }
            },
            ClientEvent::Event { event, .. } => self.apply(event),
            ClientEvent::Notice { severity, text } => {
                // The host sends a warning when it refuses an answer, and its dialog stays up.
                if severity == Level::Warning {
                    self.answer_sent = false;
                }
                self.set_notice(match severity {
                    Level::Info => text,
                    Level::Warning => format!("host: {text}"),
                });
            }
            ClientEvent::Accepted { message_id } => {
                if self.images_in_flight.as_ref() == Some(&message_id) {
                    self.images_in_flight = None;
                    self.image_outcome = Some(ImageOutcome::Delivered);
                }
            }
            ClientEvent::PromptRejected { message_id, reason } => {
                if self.images_in_flight.as_ref() == Some(&message_id) {
                    self.images_in_flight = None;
                    self.image_outcome = Some(ImageOutcome::Kept);
                }
                self.set_notice(reason.describe().to_string());
            }
            ClientEvent::Reconnecting { .. } => {
                self.reconnecting = true;
                self.images_unanswered();
            }
            // The session's own end is handled where the list is kept.
            ClientEvent::Bye | ClientEvent::Failed(_) => {}
        }
    }

    fn set_dialog(&mut self, dialog: Option<Dialog>) {
        self.answer_sent = false;
        self.dialog = dialog;
    }

    fn apply(&mut self, event: RemoteEvent) {
        let gone = match &event {
            RemoteEvent::AgentGone { agent } => Some(agent.clone()),
            _ => None,
        };
        if matches!(
            &event,
            RemoteEvent::Truncate { .. } | RemoteEvent::AgentGone { .. }
        ) {
            self.transcript_epoch += 1;
        }
        match mirror::apply_event(&mut self.transcripts, event) {
            Applied::Status(status) => self.status = Some(*status),
            Applied::Dialog(dialog) => self.set_dialog(dialog),
            Applied::Transcript | Applied::Cleared | Applied::Ignored => {}
        }
        if gone.is_some() && self.viewing == gone {
            self.viewing = None;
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

    pub(crate) fn view<'a>(
        &'a self,
        screen: &'a Screen,
        session: Option<SessionKey>,
        host: String,
        app_notice: Option<&'a str>,
        groups: Vec<HomeGroup>,
    ) -> View<'a> {
        let mode = self.status.as_ref().map(|s| ModeView {
            label: mode_label(&s.mode),
            name: &s.mode,
            settable: !s.modes.is_empty() && !self.reconnecting,
        });
        let answerable = self.can_answer();
        let dialog = self.dialog.as_ref().map(|dialog| match dialog {
            Dialog::Approval {
                tool,
                agent_name,
                summary,
                args,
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
                args,
                reason,
                preview: preview.as_ref(),
                choices: device_choices(choices).collect(),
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
            Some(id) => self.transcripts.agents.get(id).map_or(&[], Vec::as_slice),
            None => &self.transcripts.main,
        };
        let github = self
            .github
            .as_deref()
            .and_then(|slug| slug.split_once('/'))
            .filter(|(owner, name)| !owner.is_empty() && !name.is_empty());
        let agents: &[AgentSummary] = self.status.as_ref().map_or(&[], |s| s.agents.as_slice());
        let tails = entries
            .iter()
            .enumerate()
            .filter_map(|(at, entry)| {
                let waited = live::waited_agent(entry, &self.transcripts.agents, agents)?;
                let rows = live::tail_rows(waited);
                (!rows.is_empty()).then_some((at, rows))
            })
            .collect();
        View {
            screen,
            session,
            epoch: self.transcript_epoch,
            entries,
            github,
            tails,
            viewed: self.viewing.as_deref(),
            agents: self.chips(),
            header: self.header(),
            todos: self.status.as_ref().map_or(&[], |s| s.todos.as_slice()),
            queued: self.status.as_ref().map_or(&[], |s| s.queued.as_slice()),
            chips: self.status_chips(),
            commands_allowed: self.viewing.is_none(),
            skills: self.status.as_ref().map_or(&[], |s| s.skills.as_slice()),
            host,
            model: self.status.as_ref().map_or("", |s| s.model.as_str()),
            branch: self.status.as_ref().and_then(|s| s.branch.as_deref()),
            mode,
            mode_choices: self.mode_choices(),
            running: self.status.as_ref().is_some_and(|s| s.running),
            dialog,
            reconnecting: self.reconnecting,
            images_allowed: self.images_allowed(),
            notice: app_notice.or(self.notice.as_ref().map(|n| n.text.as_str())),
            groups,
        }
    }
}

/// Where a status sorts in the agent dropdown: running first, then failed, then the rest.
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

#[cfg(test)]
mod tests;
