//! The session state machine behind the screens. Input events and `ClientEvent`s go in; `Action`s
//! for the network client and a borrowed `View` for the renderer come out. Nothing here touches
//! the network, the camera or the screen, so all of it runs under host tests.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use fontaine_remote::{
    AttachError, BindingId, BindingScope, ClientEvent, ClientMsg, ControllerBinding,
    ControllerEvent, DIAL_ATTEMPT, DIAL_MAX, Level, MAX_MESSAGE_BYTES, PAIRING_WINDOW, ROOT_AGENT,
    Reason, SessionKey, StoredHost, Ticket, WireAnswer, fresh_key, friendly_names, short_node,
};

use crate::commands;
use crate::error_chain::chain;
use crate::layout;
use crate::link;
use crate::live;
use crate::model::{
    AgentSummary, Dialog, DiffPreview, Entry, Question, RemoteEvent, SkillSummary, Snapshot,
    Status, TodoItem,
};

/// What a subagent's view says to a slash line: commands run in the main conversation only.
pub const MAIN_ONLY: &str = "switch to main to run commands";
pub const OLD_HOST_SHELL: &str = "this host is too old to run shell lines from a device";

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

/// How long a session may take to dial in after the controller starts before home stops saying it
/// is coming: a dial attempt in flight at resume can time out, back off and dial again, and the
/// margin covers that last connect and handshake. A slow network can still exceed it.
pub const IDLE_CUTOFF: Duration = DIAL_ATTEMPT
    .saturating_add(DIAL_MAX)
    .saturating_add(Duration::from_secs(10));

/// How long a session notice stays up; an untappable box over the transcript would otherwise
/// linger until the next prompt.
const NOTICE_TTL: Duration = Duration::from_secs(6);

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
pub enum Action {
    /// Pair with the host in the ticket as its controller.
    Pair(Box<Ticket>),
    /// Send to the session on screen.
    Send(ClientMsg),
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

struct SessionNotice {
    text: String,
    /// The first tick after it was set; `None` until then, since the mirror has no clock.
    since: Option<Instant>,
}

/// The screens' state: which screen, the bindings this app holds and the sessions that dialed in.
pub struct App {
    screen: Screen,
    pending: Option<Box<Ticket>>,
    bindings: Vec<ControllerBinding>,
    sessions: Vec<Live>,
    /// Sessions dropped because a newer one of their binding came up; the activity forgets their
    /// resume points.
    superseded: Vec<SessionKey>,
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
}

/// What one session's host last said: its transcript, status and dialog.
pub struct Mirror {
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
    notice: Option<SessionNotice>,
    session_tag: String,
    next_id: u64,
}

impl Default for App {
    fn default() -> App {
        App::new()
    }
}

impl Default for Mirror {
    fn default() -> Mirror {
        Mirror::new()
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
    pub entries: &'a [Entry],
    /// Rows to draw dimmed under a pending `job_output` that waits on a subagent, by index into
    /// `entries`; only non-empty tails are kept.
    pub tails: BTreeMap<usize, Vec<String>>,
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
            superseded: Vec::new(),
            selected: None,
            idle: Mirror::new(),
            awaiting: None,
            bound_deadline: None,
            notice: None,
            link_origin: Screen::Home,
            listening_since: None,
            last_tick: None,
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
        self.sessions.retain(|s| s.binding != id);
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

    /// The app went to the background: its sessions dial a controller that is no longer there.
    /// Their mirrors stay, so the gap a resumed connection replays lands on the transcript.
    pub fn pause(&mut self) {
        for live in &mut self.sessions {
            live.down = true;
            live.down_since = self.last_tick;
            // No SessionDown arrives for a dropped controller; input stays refused until SessionUp.
            live.mirror.reconnecting = Some(0);
        }
        self.listening_since = None;
        self.selected = None;
        self.awaiting = None;
        // The scan view and the confirmation stay: the camera permission dialog pauses the
        // activity and must return to them.
        if matches!(
            self.screen,
            Screen::Session | Screen::Pairing { .. } | Screen::Error(_)
        ) {
            self.screen = Screen::Home;
        }
    }

    /// The controller started: its sessions dial in from now.
    pub fn resume(&mut self, now: Instant) {
        self.listening_since = Some(now);
    }

    /// The sessions replaced since the last call, whose resume points the activity forgets.
    pub fn take_superseded(&mut self) -> Vec<SessionKey> {
        std::mem::take(&mut self.superseded)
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
                    live.mirror.reconnecting = Some(0);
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
        // A host session that ended while the app was away never said goodbye: its row stays
        // down, and the binding's next session comes up under a new key.
        let before = self.sessions.len();
        let stale: Vec<SessionKey> = self
            .sessions
            .iter()
            .filter(|s| s.binding == binding && s.down && s.key != key)
            .map(|s| s.key)
            .collect();
        self.sessions.retain(|s| !stale.contains(&s.key));
        if self.sessions.len() != before && self.selected.is_some_and(|k| stale.contains(&k)) {
            self.selected = None;
        }
        self.superseded.extend(stale);
        match self.sessions.iter_mut().find(|s| s.key == key) {
            Some(live) => {
                live.down = false;
                live.down_since = None;
                live.mirror.reconnecting = None;
                // The hub replays only the gap, so an answer sent into the dead link is lost.
                live.mirror.answer_sent = false;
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
        self.sessions.retain(|s| s.key != key);
        if self.selected == Some(key) {
            self.selected = None;
            self.screen = Screen::Error(why.to_string());
        }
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
    pub fn send_prompt(&mut self, text: &str) -> Option<Action> {
        if self.screen != Screen::Session {
            return None;
        }
        self.mirror_mut().send_prompt(text)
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
                session: s.mirror.status.as_ref().and_then(|st| st.session.clone()),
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
        self.mirror()
            .view(&self.screen, host, self.notice.as_deref(), groups)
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
                        } else if s.mirror.status.is_none() {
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

impl Mirror {
    pub fn new() -> Mirror {
        let key = fresh_key();
        Mirror {
            entries: Vec::new(),
            entries_by_agent: BTreeMap::new(),
            viewing: None,
            status: None,
            dialog: None,
            answer_sent: false,
            reconnecting: None,
            notice: None,
            session_tag: key[..4].iter().map(|b| format!("{b:02x}")).collect(),
            next_id: 0,
        }
    }

    /// A new notice restarts its time, even with the same text.
    fn set_notice(&mut self, text: String) {
        self.notice = Some(SessionNotice { text, since: None });
    }

    fn age_notice(&mut self, now: Instant) {
        let Some(notice) = &mut self.notice else {
            return;
        };
        let since = *notice.since.get_or_insert(now);
        if now.saturating_duration_since(since) >= NOTICE_TTL {
            self.notice = None;
        }
    }

    fn message_id(&mut self) -> String {
        self.next_id += 1;
        format!("a-{}-{}", self.session_tag, self.next_id)
    }

    /// A line for the host. A host that classifies lines gets everything as one `Line`; an older
    /// one gets a slash line as `Slash` and the rest as `Prompt`, and a `!` line is refused here
    /// because it would reach that host as plain text for the model. While a subagent is on
    /// screen the text goes to that agent, and a `/` or `!` line is refused here.
    fn send_prompt(&mut self, text: &str) -> Option<Action> {
        let text = text.trim();
        if text.is_empty() || self.reconnecting.is_some() {
            return None;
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
        if text.starts_with('!') && !lines {
            self.set_notice(OLD_HOST_SHELL.to_string());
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
        Some(Action::Send(if lines {
            ClientMsg::Line {
                message_id,
                text: text.to_string(),
            }
        } else if text.starts_with('/') {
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
    fn view_agent(&mut self, target: Option<&str>) {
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
    fn stop_agent(&mut self) -> Option<Action> {
        let agent = self.viewing.clone()?;
        Some(Action::Send(ClientMsg::StopAgent { agent }))
    }

    /// The modes the host lets this device pick, in cycle order, the current one marked.
    fn mode_choices(&self) -> Vec<ModeChoice> {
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
    fn set_mode(&mut self, name: &str) -> Option<Action> {
        if self.reconnecting.is_some() {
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

    fn can_answer(&self) -> bool {
        self.reconnecting.is_none() && !self.answer_sent
    }

    /// Answers the approval with one of the offered choices. "Always allow" is never sent, and a
    /// choice the host did not offer is ignored.
    fn answer_approval(&mut self, choice: &str, feedback: Option<String>) -> Option<Action> {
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
    fn answer_question(&mut self, option: usize) -> Option<Action> {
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
    fn on_client_event(&mut self, event: ClientEvent) {
        match event {
            // Pairing's own events never reach a session's mirror.
            ClientEvent::Paired | ClientEvent::Bound(_) => {}
            ClientEvent::Connected => self.reconnecting = None,
            ClientEvent::Snapshot { state, .. } => match Snapshot::parse(&state) {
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
                    self.set_notice("the session state could not be read".to_string());
                }
            },
            ClientEvent::Event { event, .. } => match RemoteEvent::parse(event) {
                Ok(event) => self.apply(event),
                Err(_) => {
                    self.set_notice("an update from the host was skipped".to_string());
                }
            },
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
            ClientEvent::Accepted { .. } => {}
            ClientEvent::PromptRejected { reason, .. } => {
                self.set_notice(reason.describe().to_string());
            }
            ClientEvent::Reconnecting { after_ms } => self.reconnecting = Some(after_ms),
            // The session's own end is handled where the list is kept.
            ClientEvent::Bye | ClientEvent::Failed(_) => {}
        }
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

    fn view<'a>(
        &'a self,
        screen: &'a Screen,
        host: String,
        app_notice: Option<&'a str>,
        groups: Vec<HomeGroup>,
    ) -> View<'a> {
        let mode = self.status.as_ref().map(|s| ModeView {
            label: mode_label(&s.mode),
            name: &s.mode,
            settable: !s.modes.is_empty() && self.reconnecting.is_none(),
        });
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
        let agents: &[AgentSummary] = self.status.as_ref().map_or(&[], |s| s.agents.as_slice());
        let tails = entries
            .iter()
            .enumerate()
            .filter_map(|(at, entry)| {
                let waited = live::waited_agent(entry, &self.entries_by_agent, agents)?;
                let rows = live::tail_rows(waited);
                (!rows.is_empty()).then_some((at, rows))
            })
            .collect();
        View {
            screen,
            entries,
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
            reconnecting_in_ms: self.reconnecting,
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
    fn a_new_session_of_a_binding_drops_its_down_rows() {
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        app.on_controller_event(up(5, 1));
        app.pause();
        app.on_controller_event(up(6, 1));
        let view = app.view();
        assert_eq!(view.session_rows().count(), 1);
        assert_ne!(view.groups[0].sessions[0].state, SessionState::Reconnecting);
        assert_eq!(app.take_superseded(), vec![session_key(5)]);
        assert!(app.take_superseded().is_empty());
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
        assert!(app.send_prompt("hi").is_none());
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
    fn a_down_session_refuses_input_until_it_is_back() {
        let mut app = paired();
        app.on_client_event(snapshot(json!({
            "entries": [],
            "dialog": approval(&["Allow", "Deny"]),
        })));
        app.on_controller_event(ControllerEvent::SessionDown(session_key(9)));
        assert!(app.view().reconnecting_in_ms.is_some());
        assert!(app.answer_approval("Allow", None).is_none());
        assert!(app.send_prompt("hi").is_none());
        assert!(!app.mirror().can_answer());
        app.on_controller_event(up(9, 1));
        assert!(app.view().reconnecting_in_ms.is_none());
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

    fn with_lines(app: &mut App) {
        app.on_client_event(event(json!({
            "kind": "status",
            "status": { "mode": "manual", "model": "m", "lines": true },
        })));
    }

    #[test]
    fn a_host_that_classifies_lines_gets_every_line_as_a_line() {
        let mut app = paired();
        with_lines(&mut app);
        for (typed, sent) in [("  hello ", "hello"), ("/cost", "/cost"), ("!ls", "!ls")] {
            assert!(
                matches!(
                    app.send_prompt(typed),
                    Some(Action::Send(ClientMsg::Line { text, .. })) if text == sent
                ),
                "{typed}"
            );
        }
    }

    #[test]
    fn a_shell_line_to_an_older_host_is_refused_locally() {
        let mut app = paired();
        assert!(app.send_prompt("!ls").is_none());
        assert_eq!(app.view().notice, Some(OLD_HOST_SHELL));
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
    fn a_session_that_is_not_listed_cannot_be_opened() {
        let mut app = App::new();
        app.open_session(session_key(4));
        assert_eq!(*app.screen(), Screen::Home);
        assert!(app.selected().is_none());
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
    fn a_shell_line_in_a_subagent_view_is_refused_locally() {
        let mut app = with_agents();
        with_lines(&mut app);
        app.view_agent(Some("a1"));
        assert!(app.send_prompt("!ls").is_none());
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
    fn a_pending_job_output_tails_the_subagent_it_waits_on() {
        let mut app = paired();
        app.on_client_event(snapshot(json!({
            "entries": [
                { "Tool": { "tool": "job_output", "summary": "one", "call": "one",
                    "status": "Pending", "output": null } },
            ],
            "agent_entries": { "a1": [{ "User": "to a1" }] },
            "status": { "mode": "manual", "agents": [
                { "id": null, "name": "main" },
                { "id": "a1", "name": "one", "status": "running" },
            ]},
            "dialog": null,
        })));
        assert_eq!(app.view().tails[&0], ["  : > to a1"]);
        app.on_client_event(event(
            json!({ "kind": "set", "at": 1, "entry": { "Error": "boom" }, "agent": "a1" }),
        ));
        assert_eq!(app.view().tails[&0], ["  : > to a1", "  : ! boom"]);
        app.on_client_event(event(json!({ "kind": "agent_gone", "agent": "a1" })));
        assert!(app.view().tails.is_empty());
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
