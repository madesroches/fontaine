//! The session state machine behind the screens. Input events and `ClientEvent`s go in; `Action`s
//! for the network client and a borrowed `View` for the renderer come out. Nothing here touches
//! the network, the camera or the screen, so all of it runs under host tests.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use fontaine_remote::error_chain::chain;
use fontaine_remote::mirror::{DiffPreview, Entry, Question, SkillSummary, TodoItem};
use fontaine_remote::{
    AttachError, BindingId, BindingScope, ClientEvent, ClientMsg, ControllerBinding,
    ControllerEvent, DIAL_ATTEMPT, DIAL_MAX, PAIRING_WINDOW, Reason, SessionKey, StoredHost,
    Ticket, friendly_names, short_node,
};

use crate::commands;
use crate::composer_images::{ComposerImages, ImageOutcome};
use crate::layout;
use crate::link;
use crate::mirror::{IMAGES_MAYBE_LOST, Mirror};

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

/// How long a session may take to dial in after the controller starts before home stops saying it
/// is coming: a dial attempt in flight at resume can time out, back off and dial again, and the
/// margin covers that last connect and handshake. A slow network can still exceed it.
pub const IDLE_CUTOFF: Duration = DIAL_ATTEMPT
    .saturating_add(DIAL_MAX)
    .saturating_add(Duration::from_secs(10));

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The bindings with their sessions.
    Home,
    /// The camera and the paste field.
    Scan,
    /// A link was read; nothing connects until the person agrees.
    Confirm {
        host: String,
    },
    Pairing {
        host: String,
        /// The host confirmed and gave this app its binding; the session is yet to dial in.
        bound: bool,
    },
    Session,
    Error(String),
}

/// What the activity must do for the app.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// Pair with the host in the ticket as its controller.
    Pair(Box<Ticket>),
    /// Send to the session on screen.
    Send(ClientMsg),
    /// Send these to the session on screen, in order.
    SendAll(Vec<ClientMsg>),
    /// Give up on a pairing in progress.
    CancelPairing,
    /// Delete the binding from the store.
    Forget(BindingId),
}

/// One live session: what the controller connected to and what the app knows of it.
struct Live {
    key: SessionKey,
    binding: BindingId,
    host_label: String,
    project: String,
    scope: BindingScope,
    /// The connection dropped; the session dials again while its host runs.
    down: bool,
    /// When it went down, as of the last tick; `None` while up or before the first tick.
    down_since: Option<Instant>,
    mirror: Mirror,
}

/// The screens' state: which screen, the bindings this app holds and the sessions that dialed in.
pub struct App {
    screen: Screen,
    pending: Option<Box<Ticket>>,
    bindings: Vec<ControllerBinding>,
    sessions: Vec<Live>,
    selected: Option<SessionKey>,
    /// What the session screens read while no session is selected.
    idle: Mirror,
    /// The binding a pairing just yielded, until its session dials in.
    awaiting: Option<BindingId>,
    /// When the bound pairing gives up waiting for its session to dial in.
    bound_deadline: Option<Instant>,
    notice: Option<String>,
    /// Where a declined or unreadable link returns: the scan view for a link read there, home for
    /// one that came in from outside.
    link_origin: Screen,
    /// When the controller started listening; `None` while the app is in the background.
    listening_since: Option<Instant>,
    /// The time of the last `tick`, so `view` stays pure.
    last_tick: Option<Instant>,
    /// The image picker is open over the app: its pause must not leave the session.
    picker_open: bool,
    /// How an image message ended in a session that is gone.
    ended_outcome: Option<(SessionKey, ImageOutcome)>,
}

impl Default for App {
    fn default() -> App {
        App::new()
    }
}

/// Where a session stands, as its row says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// Dialed in; the host has not sent its first status.
    Connecting,
    Live,
    /// The connection dropped and is being redialed.
    Reconnecting,
}

/// Why a group has no session row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleState {
    /// The controller started recently; a session may still dial in.
    Waiting,
    NoSession,
}

/// A live session in a home group.
pub struct SessionRow {
    pub key: SessionKey,
    /// Its friendly name, unique across the app, as the drawer shows it.
    pub name: String,
    /// The part of `name` after the group title, or "Session" when nothing is left.
    pub label: String,
    pub state: SessionState,
}

/// One binding on home with its sessions.
pub struct HomeGroup {
    /// `None` for sessions whose binding the store does not hold yet.
    pub binding: Option<BindingId>,
    /// `computer · folder` from the binding, else from the first session's host and project.
    pub title: String,
    /// A session binding, which ends with its session.
    pub this_session: bool,
    pub sessions: Vec<SessionRow>,
    /// Why there is no row; `None` while `sessions` is non-empty.
    pub idle: Option<IdleState>,
}

/// The row's label: `name` without the group `title` it starts with. A name equal to the title
/// is "Session"; one with another base is kept whole.
pub fn row_label(title: &str, name: &str) -> String {
    if let Some(rest) = name.strip_prefix(title) {
        if rest.is_empty() {
            return "Session".to_string();
        }
        if rest.starts_with(" #") {
            return format!("Session{rest}");
        }
        if let Some(descriptor) = rest.strip_prefix(" · ")
            && !descriptor.is_empty()
        {
            return descriptor.to_string();
        }
    }
    name.to_string()
}

/// A line of the transcript for the renderer to draw.
pub enum DialogView<'a> {
    Approval {
        title: String,
        summary: &'a str,
        /// The call's other arguments, one `key: value` row per line; absent from an older host.
        args: &'a str,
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

/// The closed agent dropdown's text: the agent on screen, marked when a dialog waits on another
/// one so it stays visible. With none selected (the viewed agent left the list) the `fallback`
/// name stands in, marked when any chip waits.
pub fn agent_combo_label(chips: &[AgentChip<'_>], fallback: &str) -> String {
    match chips.iter().find(|c| c.selected) {
        Some(chip) => {
            let elsewhere = chips.iter().any(|c| !c.selected && c.waiting);
            layout::agent_combo_preview(chip.name, chip.status, elsewhere)
        }
        None => layout::agent_combo_preview(fallback, "", chips.iter().any(|c| c.waiting)),
    }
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
    /// The live session on screen; `None` on the idle mirror.
    pub session: Option<SessionKey>,
    /// Bumped whenever the viewed session's transcript is replaced or cut.
    pub epoch: u64,
    pub entries: &'a [Entry],
    /// Rows to draw dimmed under a pending `job_output` that waits on a subagent, by index into
    /// `entries`; only non-empty tails are kept.
    pub tails: BTreeMap<usize, Vec<String>>,
    /// The project's GitHub repository `(owner, name)` from the host's snapshot, for resolving a
    /// bare `#N` in prose; `None` from a host without a github.com `origin` or an older host.
    pub github: Option<(&'a str, &'a str)>,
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
    /// Whether the link is down and the app is redialing.
    pub reconnecting: bool,
    /// The host takes images and the main conversation is on screen: the composer offers the
    /// attach button.
    pub images_allowed: bool,
    pub notice: Option<&'a str>,
    /// One group per binding, for home.
    pub groups: Vec<HomeGroup>,
}

impl View<'_> {
    /// Nothing is paired and nothing dialed in: home shows the pairing-first layout.
    pub fn is_empty_home(&self) -> bool {
        self.groups.is_empty()
    }

    #[cfg(test)]
    pub fn session_rows(&self) -> impl Iterator<Item = &SessionRow> {
        self.groups.iter().flat_map(|g| g.sessions.iter())
    }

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
        App {
            screen: Screen::Home,
            pending: None,
            bindings: Vec::new(),
            sessions: Vec::new(),
            selected: None,
            idle: Mirror::new(),
            awaiting: None,
            bound_deadline: None,
            notice: None,
            link_origin: Screen::Home,
            listening_since: None,
            last_tick: None,
            picker_open: false,
            ended_outcome: None,
        }
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The session on screen, for the activity to send to.
    pub fn selected(&self) -> Option<SessionKey> {
        self.selected
    }

    pub fn set_bindings(&mut self, bindings: Vec<ControllerBinding>) {
        self.bindings = bindings;
    }

    /// For a failure outside the app's own state, such as the bindings not reading.
    pub fn set_notice(&mut self, notice: String) {
        self.notice = Some(notice);
    }

    /// Reads scanned or pasted text. A link only asks to pair, so this connects to nothing: it
    /// moves to the confirmation, and the text itself is not kept.
    pub fn submit_link(&mut self, text: &str) {
        match self.screen {
            Screen::Scan => self.link_origin = Screen::Scan,
            // Neither draws the field, so the link came from outside.
            Screen::Home | Screen::Error { .. } => self.link_origin = Screen::Home,
            Screen::Confirm { .. } => {}
            _ => return,
        }
        match link::parse(text) {
            Ok(parsed) => {
                self.notice = None;
                self.screen = Screen::Confirm { host: parsed.host };
                self.pending = Some(parsed.ticket);
            }
            Err(e) => {
                self.notice = Some(format!(
                    "that is not a Fontaine pairing code: {}",
                    chain(&e)
                ));
                self.screen = self.link_origin.clone();
                self.pending = None;
            }
        }
    }

    pub fn confirm_pairing(&mut self) -> Option<Action> {
        let ticket = self.pending.take()?;
        let host = short_node(&ticket.node.id.to_string());
        self.selected = None;
        self.awaiting = None;
        self.bound_deadline = None;
        self.notice = None;
        self.screen = Screen::Pairing { host, bound: false };
        Some(Action::Pair(ticket))
    }

    pub fn decline_pairing(&mut self) {
        self.pending = None;
        self.screen = self.link_origin.clone();
    }

    /// Opens the scan view from home.
    pub fn open_scan(&mut self) {
        if self.screen == Screen::Home {
            self.screen = Screen::Scan;
        }
    }

    /// Opens a live session from the list.
    pub fn open_session(&mut self, key: SessionKey) {
        if self.sessions.iter().any(|s| s.key == key)
            && !matches!(self.screen, Screen::Pairing { .. })
        {
            self.selected = Some(key);
            self.screen = Screen::Session;
        }
    }

    /// Deletes a binding: its sessions are rejected from then on.
    pub fn forget(&mut self, id: BindingId) -> Action {
        self.bindings.retain(|b| b.id != id);
        // The controller closes the binding's live sessions; until their rows go down they are
        // hidden and cannot be opened.
        let gone: Vec<SessionKey> = self
            .sessions
            .iter()
            .filter(|s| s.binding == id)
            .map(|s| s.key)
            .collect();
        self.end_sessions(|s| s.binding == id);
        if self.selected.is_some_and(|key| gone.contains(&key)) {
            self.selected = None;
            self.screen = Screen::Home;
        }
        Action::Forget(id)
    }

    /// Leaves the scan view, the session or an error and returns home. A session stays live in the
    /// list; only a pairing in progress is given up.
    pub fn back_home(&mut self) -> Option<Action> {
        let pairing = matches!(self.screen, Screen::Pairing { .. });
        self.pending = None;
        self.selected = None;
        self.awaiting = None;
        self.screen = Screen::Home;
        pairing.then_some(Action::CancelPairing)
    }

    /// The controller is gone: every session dials one that is no longer there, and the app stops
    /// listening. Their mirrors stay, so the gap a resumed connection replays lands on the
    /// transcript. The screen and selection stay, so a picker's images still have a session to
    /// land in.
    pub fn link_down(&mut self) {
        for live in &mut self.sessions {
            live.down = true;
            live.down_since = self.last_tick;
            // No SessionDown arrives for a dropped controller; input stays refused until SessionUp.
            live.mirror.link_down();
        }
        self.listening_since = None;
        self.awaiting = None;
    }

    /// The app went to the background: its sessions dial a controller that is no longer there.
    /// Their mirrors stay, so the gap a resumed connection replays lands on the transcript.
    /// Returns false when the pause changed nothing, because the image picker is open over the
    /// session: the controller and its sessions stay up for the session the picker returns to.
    pub fn pause(&mut self) -> bool {
        if self.picker_open && self.screen == Screen::Session {
            return false;
        }
        self.link_down();
        self.selected = None;
        // The scan view and the confirmation stay: the camera permission dialog pauses the
        // activity and must return to them.
        if matches!(
            self.screen,
            Screen::Session | Screen::Pairing { .. } | Screen::Error(_)
        ) {
            self.screen = Screen::Home;
        }
        true
    }

    /// The controller started: its sessions dial in from now.
    pub fn resume(&mut self, now: Instant) {
        self.listening_since = Some(now);
        self.picker_open = false;
    }

    /// The image picker was launched.
    pub fn picker_opened(&mut self) {
        self.picker_open = true;
    }

    /// The picker returned, or could not be launched.
    pub fn picker_closed(&mut self) {
        self.picker_open = false;
    }

    /// How an image message ended since the last call, with the session it was sent in:
    /// delivered, or kept by the person.
    pub fn take_image_outcome(&mut self) -> Option<(SessionKey, ImageOutcome)> {
        if let Some(ended) = self.ended_outcome.take() {
            return Some(ended);
        }
        self.sessions
            .iter_mut()
            .find_map(|live| Some((live.key, live.mirror.take_image_outcome()?)))
    }

    /// Whether the session on screen takes images from this device.
    pub fn images_allowed(&self) -> bool {
        self.screen == Screen::Session && self.mirror().images_allowed()
    }

    /// Gives up on a bound pairing whose session has not dialed in within the pairing window.
    pub fn tick(&mut self, now: Instant, notice_visible: bool) {
        self.last_tick = Some(now);
        if matches!(self.screen, Screen::Pairing { bound: true, .. })
            && self.bound_deadline.is_some_and(|deadline| now >= deadline)
        {
            self.bound_deadline = None;
            self.awaiting = None;
            self.screen = Screen::Error("the host did not connect; try pairing again".to_string());
        }
        // Only the mirror on screen ages, and not while the drawer covers the notice line, so a
        // notice cannot expire undrawn.
        if self.screen == Screen::Session && notice_visible {
            self.mirror_mut().age_notice(now);
        }
    }

    /// Feeds one controller event to the app.
    pub fn on_controller_event(&mut self, event: ControllerEvent) {
        match event {
            ControllerEvent::SessionUp {
                session,
                binding,
                host_label,
                project,
            } => self.session_up(session, binding, host_label, project),
            ControllerEvent::Session(key, event) => {
                if matches!(event, ClientEvent::Bye) {
                    self.session_over(key, Reason::Closed.describe());
                } else if let Some(live) = self.sessions.iter_mut().find(|s| s.key == key) {
                    live.mirror.on_client_event(event);
                }
            }
            ControllerEvent::SessionDown(key) => {
                if let Some(live) = self.sessions.iter_mut().find(|s| s.key == key) {
                    live.down = true;
                    live.down_since = self.last_tick;
                    live.mirror.link_down();
                }
            }
            ControllerEvent::Pairing(event) => self.pairing_event(event),
            ControllerEvent::StoreFailed(e) => {
                self.notice = Some(format!(
                    "cannot read or write the bindings: {}",
                    fontaine_remote::AttachError::Store(e)
                ));
            }
        }
    }

    /// An event for the session on screen; the activity routes by session key, and this is the
    /// same path for the one the person is looking at.
    pub fn on_client_event(&mut self, event: ClientEvent) {
        if let Some(key) = self.selected {
            self.on_controller_event(ControllerEvent::Session(key, event));
        }
    }

    fn session_up(
        &mut self,
        key: SessionKey,
        binding: BindingId,
        host_label: String,
        project: String,
    ) {
        let scope = self
            .bindings
            .iter()
            .find(|b| b.id == binding)
            .map_or(BindingScope::Session, |b| b.scope);
        match self.sessions.iter_mut().find(|s| s.key == key) {
            Some(live) => {
                live.down = false;
                live.down_since = None;
                live.mirror.link_up();
            }
            None => self.sessions.push(Live {
                key,
                binding,
                host_label,
                project,
                scope,
                down: false,
                down_since: None,
                mirror: Mirror::new(),
            }),
        }
        // The host dials right after it answers the pairing, so its session can arrive before the
        // answer is read: while pairing, a binding this app does not know yet is the one pairing.
        let ours = matches!(self.screen, Screen::Pairing { .. })
            && (self.awaiting == Some(binding) || !self.bindings.iter().any(|b| b.id == binding));
        if ours {
            self.awaiting = None;
            self.bound_deadline = None;
            self.selected = Some(key);
            self.screen = Screen::Session;
        }
    }

    fn pairing_event(&mut self, event: ClientEvent) {
        match event {
            ClientEvent::Bound(binding) => {
                let id = binding.id;
                self.bindings.retain(|b| {
                    b.id == id
                        || !(binding.scope == BindingScope::Project
                            && b.scope == BindingScope::Project
                            && b.host_label == binding.host_label
                            && b.project_path == binding.project_path)
                });
                match self.bindings.iter_mut().find(|b| b.id == id) {
                    Some(known) => *known = *binding,
                    None => self.bindings.push(*binding),
                }
                if let Screen::Pairing { bound, .. } = &mut self.screen {
                    *bound = true;
                    self.awaiting = Some(id);
                    self.bound_deadline = Some(Instant::now() + PAIRING_WINDOW);
                }
            }
            ClientEvent::Failed(error) => {
                if matches!(self.screen, Screen::Pairing { .. }) {
                    self.pending = None;
                    self.screen = Screen::Error(describe(&error));
                }
            }
            _ => {}
        }
    }

    /// A session that ended: it leaves the list, and if it was on screen the person is told why.
    fn session_over(&mut self, key: SessionKey, why: &str) {
        self.end_sessions(|s| s.key == key);
        if self.selected == Some(key) {
            self.selected = None;
            self.screen = Screen::Error(why.to_string());
        }
    }

    /// Drops the sessions `gone` picks; an image message they never answered is kept.
    fn end_sessions(&mut self, gone: impl Fn(&Live) -> bool) {
        for live in self.sessions.iter_mut().filter(|s| gone(s)) {
            if let Some(outcome) = live.mirror.ended() {
                self.ended_outcome = Some((live.key, outcome));
                // The mirror is dropped below, and with it its own notice.
                self.notice = Some(IMAGES_MAYBE_LOST.to_string());
            }
        }
        self.sessions.retain(|s| !gone(s));
    }

    fn mirror(&self) -> &Mirror {
        self.selected
            .and_then(|key| self.sessions.iter().find(|s| s.key == key))
            .map_or(&self.idle, |s| &s.mirror)
    }

    fn mirror_mut(&mut self) -> &mut Mirror {
        match self
            .selected
            .and_then(|key| self.sessions.iter().position(|s| s.key == key))
        {
            Some(at) => &mut self.sessions[at].mirror,
            None => &mut self.idle,
        }
    }

    /// A prompt, or a slash line when it starts with `/`; see `Mirror::send_prompt`.
    pub fn send_prompt(&mut self, text: &str, images: &mut ComposerImages) -> Option<Action> {
        if self.screen != Screen::Session {
            return None;
        }
        self.mirror_mut().send_prompt(text, images)
    }

    pub fn view_agent(&mut self, target: Option<&str>) {
        if self.screen == Screen::Session {
            self.mirror_mut().view_agent(target);
        }
    }

    pub fn stop_agent(&mut self) -> Option<Action> {
        if self.screen != Screen::Session {
            return None;
        }
        self.mirror_mut().stop_agent()
    }

    pub fn mode_choices(&self) -> Vec<ModeChoice> {
        self.mirror().mode_choices()
    }

    pub fn set_mode(&mut self, name: &str) -> Option<Action> {
        if self.screen != Screen::Session {
            return None;
        }
        self.mirror_mut().set_mode(name)
    }

    pub fn interrupt(&mut self) -> Option<Action> {
        (self.screen == Screen::Session).then_some(Action::Send(ClientMsg::Interrupt))
    }

    pub fn answer_approval(&mut self, choice: &str, feedback: Option<String>) -> Option<Action> {
        if self.screen != Screen::Session {
            return None;
        }
        self.mirror_mut().answer_approval(choice, feedback)
    }

    pub fn answer_question(&mut self, option: usize) -> Option<Action> {
        if self.screen != Screen::Session {
            return None;
        }
        self.mirror_mut().answer_question(option)
    }

    /// A name per live session, unique across the list, built from what each host said about its
    /// session and, until its first status, from the binding's host and project.
    fn session_names(&self) -> Vec<String> {
        let hosts: Vec<StoredHost> = self
            .sessions
            .iter()
            .map(|s| StoredHost {
                node: s.key.0.to_string(),
                label: format!("{} · {}", s.host_label, s.project),
                session: s.mirror.status().and_then(|st| st.session.clone()),
            })
            .collect();
        friendly_names(&hosts)
    }

    pub fn view(&self) -> View<'_> {
        let names = self.session_names();
        let host = self
            .selected
            .and_then(|key| self.sessions.iter().position(|s| s.key == key))
            .and_then(|at| names.get(at).cloned())
            .unwrap_or_default();
        let groups = self.groups(&names);
        self.mirror().view(
            &self.screen,
            self.selected,
            host,
            self.notice.as_deref(),
            groups,
        )
    }

    /// One group per stored binding in store order, then one per binding only sessions name, in
    /// the order they came up. Order never depends on state, so a row does not move under a finger.
    fn groups(&self, names: &[String]) -> Vec<HomeGroup> {
        let mut ids: Vec<BindingId> = self.bindings.iter().map(|b| b.id).collect();
        for live in &self.sessions {
            if !ids.contains(&live.binding) {
                ids.push(live.binding);
            }
        }
        let elapsed = |since: Option<Instant>| {
            since.map_or(Duration::ZERO, |since| {
                self.last_tick
                    .map_or(Duration::ZERO, |t| t.saturating_duration_since(since))
            })
        };
        ids.into_iter()
            .map(|id| {
                let binding = self.bindings.iter().find(|b| b.id == id);
                let members: Vec<(&Live, &String)> = self
                    .sessions
                    .iter()
                    .zip(names)
                    .filter(|(s, _)| s.binding == id)
                    .collect();
                let title = match (binding, members.first()) {
                    (Some(b), _) => format!("{} · {}", b.host_label, b.project),
                    (None, Some((s, _))) => format!("{} · {}", s.host_label, s.project),
                    (None, None) => String::new(),
                };
                let this_session = binding.map_or_else(
                    || {
                        members
                            .first()
                            .is_some_and(|(s, _)| s.scope == BindingScope::Session)
                    },
                    |b| b.scope == BindingScope::Session,
                );
                let sessions: Vec<SessionRow> = members
                    .into_iter()
                    .filter(|(s, _)| {
                        // A host session that ended while the app was away never comes back; its
                        // row is hidden, not removed, so a late redial reappears in place.
                        let since = match (s.down_since, self.listening_since) {
                            (Some(a), Some(b)) => Some(a.max(b)),
                            (a, b) => a.or(b),
                        };
                        !(s.down && elapsed(since) >= IDLE_CUTOFF)
                    })
                    .map(|(s, name)| SessionRow {
                        key: s.key,
                        label: row_label(&title, name),
                        name: name.clone(),
                        state: if s.down {
                            SessionState::Reconnecting
                        } else if s.mirror.status().is_none() {
                            SessionState::Connecting
                        } else {
                            SessionState::Live
                        },
                    })
                    .collect();
                let idle = sessions.is_empty().then(|| {
                    if self.listening_since.is_some() && elapsed(self.listening_since) < IDLE_CUTOFF
                    {
                        IdleState::Waiting
                    } else {
                        IdleState::NoSession
                    }
                });
                HomeGroup {
                    binding: binding.map(|b| b.id),
                    title,
                    this_session,
                    sessions,
                    idle,
                }
            })
            .collect()
    }
}

/// The failure as one line: the host's reason in the words `fontaine attach` uses, or the error
/// with its causes.
fn describe(error: &AttachError) -> String {
    match error {
        AttachError::Rejected(reason) => reason.describe().to_string(),
        other => chain(other),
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
            event: serde_json::from_value(value).expect("a fixture event decodes"),
        }
    }

    pub(crate) fn snapshot(value: serde_json::Value) -> ClientEvent {
        ClientEvent::Snapshot {
            epoch: 1,
            seq: 1,
            state: value.to_string(),
        }
    }

    pub(crate) fn session_key(seed: u8) -> SessionKey {
        SessionKey(SecretKey::from_bytes(&[seed; 32]).public())
    }

    pub(crate) fn binding(seed: u8, scope: BindingScope) -> ControllerBinding {
        ControllerBinding {
            id: BindingId([seed; 16]),
            public_key: SecretKey::from_bytes(&[seed; 32]).public(),
            host_label: "box".into(),
            project: "proj".into(),
            project_path: "/w/proj".into(),
            scope,
            created_at: 1,
            last_seen: 1,
        }
    }

    pub(crate) fn up(seed: u8, binding_seed: u8) -> ControllerEvent {
        ControllerEvent::SessionUp {
            session: session_key(seed),
            binding: BindingId([binding_seed; 16]),
            host_label: "box".into(),
            project: "proj".into(),
        }
    }

    /// An app paired with a host, whose session dialed in and is on screen.
    pub(crate) fn paired() -> App {
        let mut app = App::new();
        app.submit_link(&ticket().qr_payload());
        assert!(matches!(app.confirm_pairing(), Some(Action::Pair(_))));
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Bound(Box::new(
            binding(1, BindingScope::Session),
        ))));
        app.on_controller_event(up(9, 1));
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
    use serde_json::json;

    use super::fixtures::*;
    use super::*;
    use crate::mirror::NOTICE_TTL;
    use fontaine_remote::Level;

    fn chip<'a>(name: &'a str, selected: bool, waiting: bool) -> AgentChip<'a> {
        AgentChip {
            id: None,
            name,
            status: "idle",
            selected,
            waiting,
        }
    }

    #[test]
    fn the_agent_dropdown_is_marked_when_another_agent_waits() {
        let chips = [chip("main", true, false), chip("one", false, true)];
        assert_eq!(agent_combo_label(&chips, "main"), "! main idle");
    }

    #[test]
    fn the_agent_dropdown_is_not_marked_for_the_selected_agents_own_dialog() {
        let chips = [chip("main", false, false), chip("one", true, true)];
        assert_eq!(agent_combo_label(&chips, "main"), "one idle");
    }

    #[test]
    fn the_agent_dropdown_falls_back_to_the_name_when_none_is_selected() {
        let quiet = [chip("main", false, false)];
        assert_eq!(agent_combo_label(&quiet, "gone"), "gone");
        let waiting = [chip("main", false, true)];
        assert_eq!(agent_combo_label(&waiting, "gone"), "! gone");
    }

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
        assert_eq!(*app.screen(), Screen::Home);
        assert!(app.confirm_pairing().is_none(), "a declined link is gone");
    }

    #[test]
    fn bound_stores_the_binding_and_the_session_opens_when_it_dials_in() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        assert!(matches!(app.screen(), Screen::Pairing { bound: false, .. }));
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Bound(Box::new(
            binding(1, BindingScope::Project),
        ))));
        assert!(matches!(app.screen(), Screen::Pairing { bound: true, .. }));
        assert_eq!(app.view().groups.len(), 1);
        app.on_controller_event(up(9, 1));
        assert_eq!(*app.screen(), Screen::Session);
        assert_eq!(app.selected(), Some(session_key(9)));
    }

    #[test]
    fn a_session_that_dials_in_before_the_bound_reply_is_read_still_opens() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.on_controller_event(up(9, 1));
        assert_eq!(*app.screen(), Screen::Session);
    }

    #[test]
    fn another_sessions_dialing_in_does_not_steal_the_screen_while_pairing() {
        let mut app = App::new();
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Bound(Box::new(
            binding(1, BindingScope::Project),
        ))));
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.on_controller_event(up(8, 1));
        assert!(matches!(app.screen(), Screen::Pairing { .. }));
        assert_eq!(app.view().session_rows().count(), 1);
    }

    #[test]
    fn session_up_and_down_update_the_session_list() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        app.on_controller_event(up(5, 1));
        app.on_controller_event(up(6, 1));
        let view = app.view();
        assert_eq!(view.session_rows().count(), 2);
        assert!(!view.groups[0].this_session);
        assert_ne!(view.groups[0].sessions[0].state, SessionState::Reconnecting);
        assert_eq!(
            *view.screen,
            Screen::Home,
            "a session dialing in opens nothing"
        );
        app.on_controller_event(ControllerEvent::SessionDown(session_key(5)));
        assert_eq!(
            app.view().groups[0].sessions[0].state,
            SessionState::Reconnecting
        );
        app.on_controller_event(up(5, 1));
        assert_ne!(
            app.view().groups[0].sessions[0].state,
            SessionState::Reconnecting,
            "it came back"
        );
    }

    #[test]
    fn a_sibling_redial_after_the_picker_keeps_the_selected_session() {
        let t = Instant::now();
        for sibling_first in [true, false] {
            let mut app = App::new();
            app.set_bindings(vec![binding(1, BindingScope::Project)]);
            app.resume(t);
            for seed in [5, 6] {
                app.on_controller_event(up(seed, 1));
                app.on_controller_event(ControllerEvent::Session(
                    session_key(seed),
                    event(json!({
                        "kind": "status",
                        "status": { "mode": "manual", "model": "m", "images": true },
                    })),
                ));
            }
            app.open_session(session_key(5));
            app.picker_opened();
            app.link_down();
            app.resume(t + Duration::from_secs(1));
            let order = if sibling_first { [6, 5] } else { [5, 6] };
            for seed in order {
                app.on_controller_event(up(seed, 1));
            }
            assert_eq!(app.selected(), Some(session_key(5)), "{sibling_first}");
            assert_eq!(*app.screen(), Screen::Session, "{sibling_first}");
            let view = app.view();
            assert_eq!(view.groups[0].sessions.len(), 2, "{sibling_first}");
            assert!(
                view.groups[0]
                    .sessions
                    .iter()
                    .all(|s| s.state != SessionState::Reconnecting),
                "{sibling_first}"
            );
            let mut images = one_image();
            let action = app.send_prompt("look", &mut images);
            assert!(
                matches!(action, Some(Action::SendAll(_))),
                "{sibling_first}: {action:?}"
            );
            assert_eq!(app.view().notice, None, "{sibling_first}");
        }
    }

    fn one_image() -> ComposerImages {
        let mut images = ComposerImages::default();
        images.add(
            vec![1, 2, 3],
            crate::composer_images::Thumb {
                w: 1,
                h: 1,
                rgba: vec![0; 4],
            },
        );
        images
    }

    #[test]
    fn events_go_to_the_right_mirror_and_switching_changes_the_view() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        app.on_controller_event(up(5, 1));
        app.on_controller_event(up(6, 1));
        let to = |seed: u8, text: &str| {
            ControllerEvent::Session(
                session_key(seed),
                snapshot(json!({ "entries": [{ "User": text }], "dialog": null })),
            )
        };
        app.on_controller_event(to(5, "five"));
        app.on_controller_event(to(6, "six"));
        app.open_session(session_key(5));
        assert_eq!(app.view().entries, [Entry::User("five".into())]);
        app.back_home();
        app.open_session(session_key(6));
        assert_eq!(app.view().entries, [Entry::User("six".into())]);
        // An event for the session off screen keeps its mirror current.
        app.on_controller_event(ControllerEvent::Session(
            session_key(5),
            event(json!({ "kind": "set", "at": 1, "entry": { "User": "more" } })),
        ));
        assert_eq!(app.view().entries.len(), 1);
        app.back_home();
        app.open_session(session_key(5));
        assert_eq!(app.view().entries.len(), 2);
    }

    #[test]
    fn forgetting_a_binding_removes_it_and_its_sessions() {
        let mut app = App::new();
        app.set_bindings(vec![
            binding(1, BindingScope::Project),
            binding(2, BindingScope::Session),
        ]);
        app.on_controller_event(up(5, 1));
        app.on_controller_event(up(6, 2));
        app.open_session(session_key(5));
        let Action::Forget(id) = app.forget(BindingId([1; 16])) else {
            panic!("a forget");
        };
        assert_eq!(id, BindingId([1; 16]));
        let view = app.view();
        assert_eq!(view.groups.len(), 1);
        assert_eq!(view.session_rows().count(), 1);
        assert!(view.groups[0].this_session);
        assert_eq!(*view.screen, Screen::Home);
    }

    #[test]
    fn a_session_binding_is_marked_on_its_group() {
        let mut app = App::new();
        app.set_bindings(vec![binding(2, BindingScope::Session)]);
        app.on_controller_event(up(6, 2));
        let view = app.view();
        assert!(view.groups[0].this_session);
    }

    #[test]
    fn the_app_going_to_the_background_marks_its_sessions_down() {
        let mut app = paired();
        app.pause();
        assert_eq!(*app.screen(), Screen::Home);
        assert_eq!(app.view().session_rows().count(), 1);
        assert_eq!(
            app.view().groups[0].sessions[0].state,
            SessionState::Reconnecting
        );
        app.open_session(session_key(9));
        assert!(
            app.send_prompt("hi", &mut ComposerImages::default())
                .is_none()
        );
        assert!(!app.mirror().can_answer());
        app.on_controller_event(up(9, 1));
        assert!(app.mirror().can_answer());
    }

    #[test]
    fn a_session_resumed_after_the_background_keeps_its_transcript() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        app.on_controller_event(up(5, 1));
        app.on_controller_event(ControllerEvent::Session(
            session_key(5),
            snapshot(json!({ "entries": [{ "User": "before" }], "dialog": null })),
        ));
        app.pause();
        app.on_controller_event(up(5, 1));
        app.on_controller_event(ControllerEvent::Session(
            session_key(5),
            event(json!({ "kind": "set", "at": 1, "entry": { "User": "gap" } })),
        ));
        app.open_session(session_key(5));
        assert_eq!(
            app.view().entries,
            [Entry::User("before".into()), Entry::User("gap".into())]
        );
    }

    #[test]
    fn a_bound_pairing_gives_up_when_the_session_never_dials_in() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Bound(Box::new(
            binding(1, BindingScope::Project),
        ))));
        app.tick(Instant::now(), true);
        assert!(matches!(app.screen(), Screen::Pairing { bound: true, .. }));
        app.tick(Instant::now() + PAIRING_WINDOW, true);
        assert!(matches!(app.screen(), Screen::Error(_)));
    }

    #[test]
    fn a_host_too_old_fails_the_pairing_with_its_own_words() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Failed(
            AttachError::HostTooOld,
        )));
        assert_eq!(
            *app.screen(),
            Screen::Error("this host is too old; update Fontaine".to_string())
        );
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
        app.set_notice("cannot read the bindings".to_string());
        assert_eq!(app.view().notice, Some("cannot read the bindings"));
    }

    #[test]
    fn text_that_is_no_link_stays_on_scan_with_a_notice() {
        let mut app = App::new();
        app.open_scan();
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
            app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Failed(
                AttachError::Rejected(reason),
            )));
            assert_eq!(*app.screen(), Screen::Error(reason.describe().to_string()));
            assert!(app.back_home().is_none());
            assert_eq!(*app.screen(), Screen::Home);
        }
    }

    #[test]
    fn the_relay_refusal_shows_its_reason_text() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Failed(
            AttachError::Rejected(Reason::ControllerNeedsRelay),
        )));
        assert_eq!(
            *app.screen(),
            Screen::Error(Reason::ControllerNeedsRelay.describe().to_string())
        );
    }

    #[test]
    fn cancelling_a_pairing_in_progress_asks_the_activity_to_give_it_up() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        assert!(matches!(app.back_home(), Some(Action::CancelPairing)));
        assert!(app.back_home().is_none());
    }

    #[test]
    fn the_host_closing_ends_the_session_with_its_message() {
        let mut app = paired();
        app.on_controller_event(ControllerEvent::Session(session_key(9), ClientEvent::Bye));
        assert_eq!(
            *app.screen(),
            Screen::Error(Reason::Closed.describe().to_string())
        );
        assert_eq!(app.view().session_rows().count(), 0);
    }

    #[test]
    fn a_failure_with_causes_lists_them() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        let error = AttachError::Store(std::io::Error::other("disk full"));
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Failed(error)));
        let Screen::Error(text) = app.screen() else {
            panic!("an error")
        };
        assert!(text.contains("disk full"), "{text}");
    }

    #[test]
    fn a_cause_the_message_repeats_is_listed_once() {
        let error = AttachError::protocol_from("bad frame", std::io::Error::other("bad frame"));
        assert_eq!(
            describe(&error),
            "unexpected reply from the session: bad frame"
        );
    }

    #[test]
    fn a_down_session_refuses_input_until_it_is_back() {
        let mut app = paired();
        app.on_client_event(snapshot(json!({
            "entries": [],
            "dialog": approval(&["Allow", "Deny"]),
        })));
        app.on_controller_event(ControllerEvent::SessionDown(session_key(9)));
        assert!(app.view().reconnecting);
        assert!(app.answer_approval("Allow", None).is_none());
        assert!(
            app.send_prompt("hi", &mut ComposerImages::default())
                .is_none()
        );
        assert_eq!(app.view().notice, Some(crate::mirror::LINK_DOWN));
        assert!(!app.mirror().can_answer());
        app.on_controller_event(up(9, 1));
        assert!(!app.view().reconnecting);
        assert!(app.mirror().can_answer());
        assert!(matches!(
            app.answer_approval("Allow", None),
            Some(Action::Send(ClientMsg::ApprovalAnswer { .. }))
        ));
    }

    #[test]
    fn the_view_names_the_host_and_clears_it_when_leaving_the_session() {
        let mut app = paired();
        assert!(!app.view().host.is_empty());
        app.back_home();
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
    fn a_session_is_named_by_the_binding_until_its_status_says_more() {
        let mut app = paired();
        assert_eq!(
            app.view().host,
            "box · proj",
            "the binding's host and project"
        );
        app.on_client_event(identity_status("a"));
        assert_eq!(app.view().host, "box · proj");
        app.on_client_event(event(json!({
            "kind": "status",
            "status": { "mode": "manual", "model": "m", "session": {
                "computer": "laptop", "root": "/w/other", "name": null, "task": null,
            } },
        })));
        assert_eq!(app.view().host, "laptop · other");
        assert_eq!(app.view().groups[0].sessions[0].name, "laptop · other");
    }

    #[test]
    fn two_sessions_of_one_project_are_told_apart_by_their_names() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        app.on_controller_event(up(5, 1));
        app.on_controller_event(up(6, 1));
        for (seed, name) in [(5, "one"), (6, "two")] {
            app.on_controller_event(ControllerEvent::Session(
                session_key(seed),
                event(json!({
                    "kind": "status",
                    "status": { "mode": "manual", "model": "m", "session": {
                        "computer": "box", "root": "/w/proj", "name": name, "task": null,
                    } },
                })),
            ));
        }
        let view = app.view();
        let names: Vec<&str> = view.session_rows().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["box · proj · one", "box · proj · two"]);
        let labels: Vec<&str> = view.session_rows().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["one", "two"]);
    }

    fn info(text: &str) -> ClientEvent {
        ClientEvent::Notice {
            severity: Level::Info,
            text: text.into(),
        }
    }

    #[test]
    fn the_afk_notice_after_a_mode_switch_goes_away() {
        let t = Instant::now();
        let mut app = paired();
        with_modes(
            &mut app,
            "manual",
            &["manual", "acceptEdits", "auto", "afk"],
        );
        for (mode, text) in [("afk", "afk on"), ("manual", "afk off")] {
            with_modes(&mut app, mode, &["manual", "acceptEdits", "auto", "afk"]);
            app.on_client_event(info(text));
            app.tick(t, true);
            assert_eq!(app.view().notice, Some(text));
            app.tick(t + NOTICE_TTL, true);
            assert_eq!(app.view().notice, None);
        }
    }

    #[test]
    fn a_notice_is_timed_from_its_first_tick() {
        let t = Instant::now();
        let mut app = paired();
        app.on_client_event(info("hello"));
        app.tick(t, true);
        app.tick(t + NOTICE_TTL - Duration::from_secs(1), true);
        assert_eq!(app.view().notice, Some("hello"));
        app.tick(t + NOTICE_TTL, true);
        assert_eq!(app.view().notice, None);
    }

    #[test]
    fn a_notice_is_not_aged_behind_the_drawer() {
        let t = Instant::now();
        let mut app = paired();
        app.on_client_event(info("hello"));
        app.tick(t, false);
        app.tick(t + NOTICE_TTL * 2, false);
        assert_eq!(app.view().notice, Some("hello"));
        let shown = t + NOTICE_TTL * 3;
        app.tick(shown, true);
        app.tick(shown + NOTICE_TTL - Duration::from_secs(1), true);
        assert_eq!(app.view().notice, Some("hello"));
        app.tick(shown + NOTICE_TTL, true);
        assert_eq!(app.view().notice, None);
    }

    #[test]
    fn a_second_notice_restarts_the_time() {
        let t = Instant::now();
        let mut app = paired();
        app.on_client_event(info("same"));
        app.tick(t, true);
        app.on_client_event(info("same"));
        app.tick(t + Duration::from_secs(5), true);
        app.tick(
            t + Duration::from_secs(5) + NOTICE_TTL - Duration::from_secs(1),
            true,
        );
        assert_eq!(app.view().notice, Some("same"));
        app.tick(t + Duration::from_secs(5) + NOTICE_TTL, true);
        assert_eq!(app.view().notice, None);
    }

    #[test]
    fn a_warning_and_a_rejected_prompt_expire() {
        let t = Instant::now();
        let mut app = paired();
        app.on_client_event(ClientEvent::Notice {
            severity: Level::Warning,
            text: "careful".into(),
        });
        app.tick(t, true);
        assert_eq!(app.view().notice, Some("host: careful"));
        app.tick(t + NOTICE_TTL, true);
        assert_eq!(app.view().notice, None);
        app.on_client_event(ClientEvent::PromptRejected {
            message_id: "x".into(),
            reason: Reason::InboxFull,
        });
        app.tick(t + NOTICE_TTL, true);
        assert_eq!(app.view().notice, Some(Reason::InboxFull.describe()));
        app.tick(t + NOTICE_TTL * 2, true);
        assert_eq!(app.view().notice, None);
    }

    #[test]
    fn a_notice_on_a_session_not_shown_is_not_aged() {
        let t = Instant::now();
        let mut app = paired();
        app.on_client_event(info("later"));
        let _ = app.back_home();
        app.tick(t, true);
        app.tick(t + NOTICE_TTL * 2, true);
        let key = session_key(9);
        app.open_session(key);
        app.tick(t + NOTICE_TTL * 3, true);
        assert_eq!(app.view().notice, Some("later"));
        app.tick(t + NOTICE_TTL * 4, true);
        assert_eq!(app.view().notice, None);
    }

    #[test]
    fn a_session_that_is_not_listed_cannot_be_opened() {
        let mut app = App::new();
        app.open_session(session_key(4));
        assert_eq!(*app.screen(), Screen::Home);
        assert!(app.selected().is_none());
    }

    #[test]
    fn events_before_the_session_starts_are_ignored() {
        let mut app = App::new();
        app.on_client_event(snapshot(json!({ "entries": [{ "User": "x" }] })));
        assert!(app.view().entries.is_empty());
        assert!(
            app.send_prompt("hi", &mut ComposerImages::default())
                .is_none()
        );
        assert!(app.interrupt().is_none());
    }

    fn status_event() -> ClientEvent {
        event(json!({ "kind": "status", "status": { "mode": "manual", "model": "m" } }))
    }

    #[test]
    fn the_screens_move_between_home_scan_and_back() {
        let mut app = App::new();
        assert_eq!(*app.screen(), Screen::Home);
        app.open_scan();
        assert_eq!(*app.screen(), Screen::Scan);
        assert!(app.back_home().is_none());
        assert_eq!(*app.screen(), Screen::Home);
        app.open_scan();
        app.submit_link(&ticket().link());
        assert!(matches!(app.screen(), Screen::Confirm { .. }));
        assert!(app.back_home().is_none());
        assert_eq!(*app.screen(), Screen::Home);
        let mut app = paired();
        assert!(app.back_home().is_none());
        assert_eq!(*app.screen(), Screen::Home);
    }

    #[test]
    fn a_pause_with_the_picker_open_keeps_the_session_on_screen() {
        let mut app = paired();
        let key = app.selected().expect("a session");
        app.on_client_event(status_event());
        app.picker_opened();
        assert!(!app.pause());
        assert_eq!(*app.screen(), Screen::Session);
        assert_eq!(app.selected(), Some(key));
        assert!(!app.view().reconnecting);
        assert_eq!(app.view().groups[0].sessions[0].state, SessionState::Live);
        assert_eq!(app.take_image_outcome(), None);
        app.picker_closed();
        assert!(app.pause());
        assert_eq!(*app.screen(), Screen::Home);
        assert_eq!(app.selected(), None);
        assert_eq!(
            app.view().groups[0].sessions[0].state,
            SessionState::Reconnecting
        );
    }

    #[test]
    fn a_link_down_keeps_the_selection_and_the_picker_hold() {
        let mut app = paired();
        let key = app.selected().expect("a session");
        app.on_client_event(status_event());
        app.picker_opened();
        assert!(!app.pause());
        app.link_down();
        assert_eq!(*app.screen(), Screen::Session);
        assert_eq!(app.selected(), Some(key));
        assert!(app.view().reconnecting);
        assert_eq!(
            app.view().groups[0].sessions[0].state,
            SessionState::Reconnecting
        );
        assert_eq!(app.take_image_outcome(), None);
        assert_eq!(app.listening_since, None);
        // The picker still holds the pause, so nothing else changed.
        assert!(!app.pause());
        assert_eq!(*app.screen(), Screen::Session);
        app.picker_closed();
        assert!(app.pause());
        assert_eq!(*app.screen(), Screen::Home);
        assert_eq!(app.selected(), None);
        assert_eq!(
            app.view().groups[0].sessions[0].state,
            SessionState::Reconnecting
        );
    }

    #[test]
    fn pause_goes_home_from_session_pairing_and_error_but_not_scan_or_confirm() {
        let mut app = paired();
        app.pause();
        assert_eq!(*app.screen(), Screen::Home);

        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.pause();
        assert_eq!(*app.screen(), Screen::Home);

        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Failed(
            AttachError::HostTooOld,
        )));
        app.pause();
        assert_eq!(*app.screen(), Screen::Home);

        let mut app = App::new();
        app.open_scan();
        app.pause();
        assert_eq!(*app.screen(), Screen::Scan);
        app.submit_link(&ticket().link());
        app.pause();
        assert!(matches!(app.screen(), Screen::Confirm { .. }));
    }

    #[test]
    fn a_link_returns_to_the_screen_it_came_from() {
        let mut app = App::new();
        app.submit_link(&ticket().link());
        assert!(matches!(app.screen(), Screen::Confirm { .. }));
        app.decline_pairing();
        assert_eq!(*app.screen(), Screen::Home);

        app.submit_link("hello");
        assert_eq!(*app.screen(), Screen::Home);
        assert!(app.view().notice.is_some());

        app.open_scan();
        app.submit_link(&ticket().link());
        app.decline_pairing();
        assert_eq!(*app.screen(), Screen::Scan);

        let mut app = App::new();
        app.submit_link(&ticket().link());
        app.confirm_pairing();
        app.on_controller_event(ControllerEvent::Pairing(ClientEvent::Failed(
            AttachError::HostTooOld,
        )));
        app.submit_link(&ticket().link());
        app.decline_pairing();
        assert_eq!(*app.screen(), Screen::Home);
    }

    #[test]
    fn groups_follow_store_order_with_unknown_bindings_last() {
        let mut app = App::new();
        let mut second = binding(2, BindingScope::Project);
        second.project = "two".into();
        app.set_bindings(vec![
            binding(1, BindingScope::Project),
            second,
            binding(3, BindingScope::Session),
        ]);
        app.on_controller_event(up(5, 3));
        app.on_controller_event(up(6, 1));
        app.on_controller_event(up(7, 1));
        app.on_controller_event(up(8, 9));
        let view = app.view();
        let ids: Vec<Option<BindingId>> = view.groups.iter().map(|g| g.binding).collect();
        assert_eq!(
            ids,
            [
                Some(BindingId([1; 16])),
                Some(BindingId([2; 16])),
                Some(BindingId([3; 16])),
                None
            ]
        );
        let counts: Vec<usize> = view.groups.iter().map(|g| g.sessions.len()).collect();
        assert_eq!(counts, [2, 0, 1, 1]);
        assert_eq!(view.groups[0].title, "box · proj");
        assert_eq!(view.groups[1].title, "box · two");
        assert_eq!(view.groups[3].title, "box · proj");
        assert_eq!(view.groups[3].sessions[0].key, session_key(8));
        assert!(view.groups[2].this_session);

        app.forget(BindingId([1; 16]));
        let view = app.view();
        assert_eq!(view.groups.len(), 3);
        assert!(view.session_rows().all(|s| s.key != session_key(6)));
    }

    #[test]
    fn a_row_goes_from_connecting_to_live_to_reconnecting_and_back() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        app.on_controller_event(up(5, 1));
        let state = |app: &App| app.view().groups[0].sessions[0].state;
        assert_eq!(state(&app), SessionState::Connecting);
        app.on_controller_event(ControllerEvent::Session(session_key(5), status_event()));
        assert_eq!(state(&app), SessionState::Live);
        app.on_controller_event(ControllerEvent::SessionDown(session_key(5)));
        assert_eq!(state(&app), SessionState::Reconnecting);
        app.on_controller_event(up(5, 1));
        assert_eq!(state(&app), SessionState::Live);
        app.pause();
        assert_eq!(state(&app), SessionState::Reconnecting);
        app.on_controller_event(up(5, 1));
        assert_eq!(state(&app), SessionState::Live);
    }

    #[test]
    fn an_empty_group_waits_for_the_dial_window_then_reads_no_session() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        let idle = |app: &App| app.view().groups[0].idle;
        assert_eq!(idle(&app), Some(IdleState::NoSession), "not listening");
        let t = Instant::now();
        app.resume(t);
        assert_eq!(idle(&app), Some(IdleState::Waiting));
        app.tick(t + DIAL_MAX + DIAL_ATTEMPT, true);
        assert_eq!(idle(&app), Some(IdleState::Waiting));
        app.tick(t + IDLE_CUTOFF, true);
        assert_eq!(idle(&app), Some(IdleState::NoSession));
        app.pause();
        assert_eq!(idle(&app), Some(IdleState::NoSession));
    }

    #[test]
    fn a_stale_down_row_is_hidden_after_the_cutoff_and_returns_when_it_dials_in() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        let t = Instant::now();
        app.tick(t, true);
        app.on_controller_event(up(5, 1));
        app.pause();
        let t = t + Duration::from_secs(1);
        app.resume(t);
        app.tick(t + Duration::from_secs(1), true);
        let rows = |app: &App| app.view().groups[0].sessions.len();
        assert_eq!(rows(&app), 1);
        assert_eq!(
            app.view().groups[0].sessions[0].state,
            SessionState::Reconnecting
        );
        app.tick(t + IDLE_CUTOFF, true);
        assert_eq!(rows(&app), 0);
        assert_eq!(app.view().groups[0].idle, Some(IdleState::NoSession));
        app.on_controller_event(up(5, 1));
        assert_eq!(rows(&app), 1);
        assert_eq!(
            app.view().groups[0].sessions[0].state,
            SessionState::Connecting
        );
    }

    #[test]
    fn a_late_session_down_keeps_its_row_for_a_full_cutoff() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        let t = Instant::now();
        app.resume(t);
        app.on_controller_event(up(5, 1));
        let later = t + IDLE_CUTOFF * 2;
        app.tick(later, true);
        app.on_controller_event(ControllerEvent::SessionDown(session_key(5)));
        assert_eq!(app.view().groups[0].sessions.len(), 1);
        app.tick(later + IDLE_CUTOFF - Duration::from_secs(1), true);
        assert_eq!(app.view().groups[0].sessions.len(), 1);
        app.tick(later + IDLE_CUTOFF, true);
        assert_eq!(app.view().groups[0].sessions.len(), 0);
    }

    #[test]
    fn a_row_label_drops_the_group_title() {
        assert_eq!(row_label("box · proj", "box · proj · one"), "one");
        assert_eq!(row_label("box · proj", "box · proj"), "Session");
        assert_eq!(row_label("box · proj", "laptop · other"), "laptop · other");
        assert_eq!(row_label("box · proj", "box · proj #2"), "Session #2");
        assert_eq!(row_label("box · proj", "box · proj · one #1"), "one #1");
    }
}
