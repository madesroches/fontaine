//! The live shape of a session's agents: who spawned whom, who is running, what each has
//! spent, and the messages waiting for each. One tree per session, shared by the spawn tools,
//! the permission pipeline (which asks it for an agent's posture) and the surfaces.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::tools::gate::ROOT_AGENT;
use crate::tools::jobs::{AgentDelivery, AgentState, AgentWaitError, AgentWaits};
use crate::tools::kills::{KILL_GRACE, KILL_SETTLE};
use crate::tools::lock::{lock, lock_recovering};
use futures::future::BoxFuture;
use tokio::sync::Notify;

use crate::agents::budget::{Budget, Exhausted, Spend};
use crate::agents::effort::Effort;
use crate::agents::mode::{Ladder, Posture};
use crate::agents::registry::{AgentType, AgentTypes, ModelSpec};
use crate::agents::root_ledger::RootLedger;
use crate::agents::runner::{ChildHandle, ChildReport, ChildRunner, ChildStatus, RevivalRequest};
use crate::agents::spawn::{LifecycleGate, NoLifecycle};
use crate::agents::tasks::Teams;

mod inbox;
mod lifecycle;
mod names;
mod spend;
mod waits;

pub use self::inbox::{DeliverError, Flight, Notification, NotificationKind, PendingNotes};
pub use self::lifecycle::{
    Attach, Finish, KillOutcome, Killed, RebuildRecord, Reservation, Retired, RevivalEnd,
    WakeBlocker, revivable_ids,
};
#[cfg(test)]
use self::names::name_problem;
pub use self::names::{MAIN, MAX_NAME_CHARS};
#[cfg(test)]
use self::spend::WRITING_WAKE_INTERVAL;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Agents running at once across the whole tree.
    pub max_parallel: u32,
    /// Layers below the main conversation; at the cap `agent` is withheld.
    pub max_depth: usize,
    /// The cap every subagent is held to.
    pub subagent: Budget,
    /// A ceiling on what the whole tree may spend, when set.
    pub session: Budget,
    /// How long a killed child's run is graced to settle before it is dropped.
    pub kill_grace: Duration,
    /// How long the exit path waits after `kill_all` for killed children to settle.
    pub kill_settle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_parallel: 4,
            max_depth: 3,
            subagent: Budget::default(),
            session: Budget::default(),
            kill_grace: KILL_GRACE,
            kill_settle: KILL_SETTLE,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `max_parallel` agents are already running.
    Parallel(u32),
    /// The caller is at the depth cap.
    Depth(usize),
    /// The session's agent budget is spent.
    SessionBudget(String),
    /// A resume found the agent running, or not ended: another resume won.
    AlreadyRunning,
    /// A kill ended the agent for good; a wake that checked before the kill must not undo it.
    Killed,
    /// Resume and wake transitions are held for a session operation (a `/clear`, a
    /// conversation rewind, an AFK stop); the caller retries once it ends.
    Held,
    /// The agent was retired; the text says why.
    Retired(String),
    /// The session is ending: nothing new starts or wakes.
    ShuttingDown,
    /// A node a resumed session rebuilt has no saved conversation to build a handle from.
    NoConversation,
    /// The requested name is malformed, reserved or taken; the text says why.
    Name(String),
}

/// What a subagent's request carries against its own model's window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextUse {
    pub used: u64,
    pub window: Option<u32>,
}

/// Everything the tree keeps about one agent.
pub struct NodeInfo {
    pub id: String,
    /// Unique per session; the label and the address a model or person uses for the agent.
    pub name: String,
    pub parent: Option<String>,
    pub agent_type: String,
    pub depth: usize,
    pub model: String,
    /// The reasoning level the latest run was assembled with; `None` sends no parameter.
    pub effort: Option<Effort>,
    pub tools: Vec<String>,
}

struct Node {
    info: NodeInfo,
    ceiling: Ladder,
    budget: Budget,
    spend: Spend,
    status: ChildStatus,
    handle: Option<Arc<dyn ChildHandle>>,
    inbox: VecDeque<Notification>,
    report: Option<ChildReport>,
    exhausted: Option<Exhausted>,
    started: Instant,
    ended: Option<Instant>,
    /// What the session's usage pause had accumulated when the run started and ended, so the
    /// time spent paused is not counted as the agent's run time.
    paused_start: Duration,
    paused_end: Option<Duration>,
    writing: u64,
    context: Option<ContextUse>,
    /// Why the agent can no longer be resumed although it ended without a kill: an ancestor's
    /// final end, `/clear` or a rewind.
    retired: Option<String>,
    /// A node a resumed session rebuilt has no handle yet; this is what builds one on its first
    /// wake.
    revival: Option<AgentType>,
}

/// Whether `node` can be woken: its turn ended, and nothing since made that end final.
fn is_idle(node: &Node) -> bool {
    matches!(node.status, ChildStatus::Done | ChildStatus::Failed)
        && node.retired.is_none()
        && node.exhausted.is_none()
}

/// Why `node`, which has ended, cannot be resumed: a kill, a spent budget and a retirement are
/// final.
fn blocker_of(node: &Node) -> Option<String> {
    if let Some(why) = &node.retired {
        return Some(format!("it was retired ({why})"));
    }
    if let Some(why) = node.exhausted {
        return Some(format!("its budget is spent ({})", why.describe()));
    }
    match node.status {
        ChildStatus::Killed => Some("it was killed".to_string()),
        ChildStatus::BudgetExhausted => Some("its budget is spent".to_string()),
        _ => None,
    }
}

impl Node {
    /// The handle's status while the agent runs, which tells a permission prompt from work, and
    /// the recorded one after.
    fn live_status(&self) -> ChildStatus {
        match (&self.handle, self.status) {
            (Some(handle), status) if status.is_running() => handle.status(),
            (_, status) => status,
        }
    }
}

struct Inner {
    nodes: HashMap<String, Node>,
    order: Vec<String>,
    /// Every name given to an agent that started, this process's or an earlier one's.
    names: HashSet<String>,
    session_spend: Spend,
    last_writing_wake: Option<tokio::time::Instant>,
    /// Set while a session operation (a `/clear`, a conversation rewind, an AFK stop) sweeps
    /// the tree: every resume, wake and reminder waits for it. The text is what a refused
    /// wake is told.
    wake_hold: Option<String>,
    /// Total time the session has spent in a usage pause.
    pause_clock: Option<PauseClock>,
    /// Agents whose run ended but whose end has not yet handed its slot on, which may still post
    /// an owner reminder. Inserted under the lock that takes the node out of running.
    ending: HashSet<String>,
}

type PauseClock = Arc<dyn Fn() -> Duration + Send + Sync>;

impl Inner {
    fn paused(&self) -> Duration {
        self.pause_clock
            .as_ref()
            .map_or(Duration::ZERO, |clock| clock())
    }

    /// The pause time inside `node`'s run so far.
    fn paused_in(&self, node: &Node) -> Duration {
        node.paused_end
            .unwrap_or_else(|| self.paused())
            .saturating_sub(node.paused_start)
    }

    /// Every running agent below `id`, nearest first.
    fn running_descendants(&self, id: &str) -> Vec<String> {
        let mut found = vec![id.to_string()];
        let mut at = 0;
        while at < found.len() {
            let parent = found[at].clone();
            at += 1;
            for (child, n) in &self.nodes {
                if n.info.parent.as_deref() == Some(parent.as_str())
                    && n.status.is_running()
                    && !found.contains(child)
                {
                    found.push(child.clone());
                }
            }
        }
        found.remove(0);
        found
    }

    /// Every agent below `id`, nearest first, whatever its state.
    fn descendants(&self, id: &str) -> Vec<String> {
        let mut found = vec![id.to_string()];
        let mut at = 0;
        while at < found.len() {
            let parent = found[at].clone();
            at += 1;
            for order_id in &self.order {
                if self
                    .nodes
                    .get(order_id)
                    .is_some_and(|n| n.info.parent.as_deref() == Some(parent.as_str()))
                    && !found.contains(order_id)
                {
                    found.push(order_id.clone());
                }
            }
        }
        found.remove(0);
        found
    }

    /// The id `to` addresses: `main`, then an exact id, then a name. Anything else comes back
    /// unchanged for the caller to find unknown.
    fn resolve_target(&self, to: &str) -> String {
        if to == MAIN {
            return ROOT_AGENT.to_string();
        }
        if self.nodes.contains_key(to) {
            return to.to_string();
        }
        self.nodes
            .values()
            .find(|n| n.info.parent.is_some() && n.info.name == to)
            .map_or_else(|| to.to_string(), |n| n.info.id.clone())
    }

    /// The name `id` goes by, or the id itself for a sender that is not an agent, such as a job.
    fn name_of(&self, id: &str) -> String {
        self.nodes
            .get(id)
            .map_or_else(|| id.to_string(), |n| n.info.name.clone())
    }
}

/// One row of the agents panel.
#[derive(Clone, Debug)]
pub struct AgentRow {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub agent_type: String,
    pub model: String,
    pub effort: Option<Effort>,
    pub status: ChildStatus,
    pub depth: usize,
    pub spend: Spend,
    pub budget: Budget,
    pub exhausted: Option<Exhausted>,
    /// When the latest run started.
    pub started: Instant,
    /// When the latest run ended; `None` while it runs.
    pub ended: Option<Instant>,
    /// How much of the latest run the session spent in a usage pause, which is not run time.
    pub paused: Duration,
    /// Characters the model wrote in its current step; display state, cleared when the step ends.
    pub writing: u64,
    /// Its request's estimated tokens against its own model's window; display state.
    pub context: Option<ContextUse>,
    /// Its turn ended and a message can wake it.
    pub idle: bool,
}

/// Releases the tree's wake hold when it drops; see [`AgentTree::hold_wakes`].
#[must_use]
pub struct WakeHold<'a> {
    tree: &'a AgentTree,
    previous: Option<String>,
}

impl Drop for WakeHold<'_> {
    fn drop(&mut self) {
        match self.previous.take() {
            None => self.tree.resume_wakes(),
            // An AFK hold set before this guard outlives it.
            previous => self.tree.lock().wake_hold = previous,
        }
    }
}

type RootModeSource = Arc<dyn Fn() -> Ladder + Send + Sync>;
type RootToolsSource = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

pub struct AgentTree {
    limits: Limits,
    inner: Mutex<Inner>,
    root_mode: RootModeSource,
    root_tools: Option<RootToolsSource>,
    changed: Notify,
    /// Display-only state (step progress) wakes this, never `changed`: join and budget
    /// watchers hang off `changed` and must not run on a redraw's account.
    display: Notify,
    next: AtomicU64,
    unpriced_noticed: AtomicBool,
    facts_noticed: Mutex<HashSet<String>>,
    /// Set when the session starts ending, after which no agent is woken.
    shutdown: AtomicBool,
    /// Set by [`abort_all`](Self::abort_all): a handle attaching late is aborted, not just killed.
    aborted: AtomicBool,
    /// The report-watch task of each agent's current run, so a final exit can end it.
    watchers: Mutex<HashMap<String, tokio::task::AbortHandle>>,
    session: OnceLock<SessionWiring>,
    warn: Option<WarnSink>,
    /// Notes taken from an inbox that are not yet in a run or back in the inbox.
    in_flight: AtomicUsize,
}

type WarnSink = Arc<dyn Fn(&str) + Send + Sync>;

/// The collaborators that hold the session state, which holds the tree: they can only be built
/// after it, so they arrive in one step, once.
pub struct SessionWiring {
    /// `None` when `[agents] teams = false`.
    pub teams: Option<Arc<Teams>>,
    pub lifecycle: Arc<dyn LifecycleGate>,
    /// Held weakly: the runner reaches the tree through the session state, and the agent tools
    /// own it. `None` when the tree has no runner to rebuild a resumed agent's conversation.
    pub runner: Option<Weak<dyn ChildRunner>>,
}

impl SessionWiring {
    fn unwired() -> SessionWiring {
        SessionWiring {
            teams: None,
            lifecycle: Arc::new(NoLifecycle),
            runner: None,
        }
    }
}

/// Assembles an [`AgentTree`] from the collaborators that exist before it.
pub struct AgentTreeBuilder {
    limits: Limits,
    next_agent: u64,
    names: Vec<String>,
    warn: Option<WarnSink>,
    root_mode: RootModeSource,
    root_tools: Option<RootToolsSource>,
    root_model: String,
    session: Option<SessionWiring>,
    late_session: bool,
}

impl AgentTreeBuilder {
    /// Names of agents a previous process of this session used, which no new agent may take.
    pub fn seed_names(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.names.extend(names);
        self
    }

    /// Where the tree reports what the human should know about an agent that could not be woken
    /// or read its mail. Independent of teams, so the report is not lost with them off.
    pub fn warn(mut self, sink: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.warn = Some(Arc::new(sink));
        self
    }

    /// Where the tree reads the root session's current mode, so a child's posture follows the
    /// parent on every call.
    pub fn root_mode(mut self, source: impl Fn() -> Ladder + Send + Sync + 'static) -> Self {
        self.root_mode = Arc::new(source);
        self
    }

    /// Where the tree reads the tools the root session's registry holds now, which bound every
    /// toolset below it. Read on each use: an MCP server can add tools while a session runs.
    pub fn root_tools(mut self, source: impl Fn() -> Vec<String> + Send + Sync + 'static) -> Self {
        self.root_tools = Some(Arc::new(source));
        self
    }

    pub fn root_model(mut self, model: String) -> Self {
        self.root_model = model;
        self
    }

    /// The session collaborators, when they exist already (tests, the eval driver). Without this
    /// and [`late_session_wiring`](Self::late_session_wiring) the tree has no teams, no lifecycle
    /// hooks and no runner.
    pub fn session(mut self, wiring: SessionWiring) -> Self {
        self.session = Some(wiring);
        self
    }

    /// The session calls [`AgentTree::wire_session`] before the tree is used; reading its session
    /// collaborators before that panics.
    pub fn late_session_wiring(mut self) -> Self {
        self.late_session = true;
        self
    }

    pub fn build(self) -> AgentTree {
        let root = Node {
            info: NodeInfo {
                id: ROOT_AGENT.to_string(),
                name: MAIN.to_string(),
                parent: None,
                agent_type: "main".to_string(),
                depth: 0,
                model: self.root_model,
                effort: None,
                tools: Vec::new(),
            },
            ceiling: Ladder::Manual,
            budget: Budget::default(),
            spend: Spend::default(),
            status: ChildStatus::Running,
            handle: None,
            inbox: VecDeque::new(),
            report: None,
            exhausted: None,
            started: Instant::now(),
            ended: None,
            paused_start: Duration::ZERO,
            paused_end: None,
            writing: 0,
            context: None,
            retired: None,
            revival: None,
        };
        let session = OnceLock::new();
        if !self.late_session {
            let _ = session.set(self.session.unwrap_or_else(SessionWiring::unwired));
        }
        let tree = AgentTree {
            limits: self.limits,
            inner: Mutex::new(Inner {
                nodes: HashMap::from([(ROOT_AGENT.to_string(), root)]),
                order: vec![ROOT_AGENT.to_string()],
                names: HashSet::new(),
                session_spend: Spend::default(),
                last_writing_wake: None,
                wake_hold: None,
                pause_clock: None,
                ending: HashSet::new(),
            }),
            root_mode: self.root_mode,
            root_tools: self.root_tools,
            changed: Notify::new(),
            display: Notify::new(),
            next: AtomicU64::new(self.next_agent),
            unpriced_noticed: AtomicBool::new(false),
            facts_noticed: Mutex::new(HashSet::new()),
            shutdown: AtomicBool::new(false),
            aborted: AtomicBool::new(false),
            watchers: Mutex::new(HashMap::new()),
            session,
            warn: self.warn,
            in_flight: AtomicUsize::new(0),
        };
        tree.seed_names(self.names);
        tree
    }
}

impl AgentTree {
    pub fn builder(limits: Limits, next_agent: u64) -> AgentTreeBuilder {
        AgentTreeBuilder {
            limits,
            next_agent,
            names: Vec::new(),
            warn: None,
            root_mode: Arc::new(|| Ladder::Manual),
            root_tools: None,
            root_model: String::new(),
            session: None,
            late_session: false,
        }
    }

    /// Hands a tree built with [`late_session_wiring`](AgentTreeBuilder::late_session_wiring) its
    /// session collaborators. Called exactly once; a second call panics.
    pub fn wire_session(&self, wiring: SessionWiring) {
        assert!(
            self.session.set(wiring).is_ok(),
            "the agent tree is wired once, and only when built for late wiring"
        );
    }

    fn session(&self) -> &SessionWiring {
        self.session
            .get()
            .expect("the session wires the agent tree before it runs")
    }

    /// Tells the tree how long the session has spent in a usage pause, so a node's run time
    /// leaves that out.
    pub fn set_pause_clock(&self, clock: impl Fn() -> Duration + Send + Sync + 'static) {
        self.lock().pause_clock = Some(Arc::new(clock));
    }

    /// The session's task boards and quality gates; `None` when teams are off. Idling and waking
    /// do not depend on it.
    pub fn teams(&self) -> Option<Arc<Teams>> {
        self.session().teams.clone()
    }

    pub fn lifecycle(&self) -> Arc<dyn LifecycleGate> {
        self.session().lifecycle.clone()
    }

    pub fn warn(&self, message: &str) {
        match &self.warn {
            Some(sink) => sink(message),
            None => tracing::warn!(target: "fontaine::agents", "{message}"),
        }
    }

    /// The runner that builds a conversation handle for an agent a resumed session rebuilt.
    pub fn runner(&self) -> Option<Arc<dyn ChildRunner>> {
        self.session().runner.as_ref().and_then(Weak::upgrade)
    }

    /// Whether `id` is waiting to be woken: its turn ended and nothing made that end final.
    pub fn is_idle(&self, id: &str) -> bool {
        self.lock().nodes.get(id).is_some_and(is_idle)
    }

    /// Whether any agent is idle.
    pub fn any_idle(&self) -> bool {
        self.lock().nodes.values().any(is_idle)
    }

    /// Free places for new subagents: what `reserve_named` would still allow.
    pub fn free_slots(&self) -> u32 {
        let inner = self.lock();
        self.limits
            .max_parallel
            .saturating_sub(Self::running_children(&inner))
    }

    /// `ids` sorted by when they were spawned, the root first.
    pub fn by_spawn_order(&self, ids: &[String]) -> Vec<String> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .filter(|id| ids.contains(id))
            .cloned()
            .collect()
    }

    pub fn shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Whether [`abort_all`](Self::abort_all) has run: nothing may start after it.
    pub fn aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    /// Holds every resume, wake and reminder until [`resume_wakes`](Self::resume_wakes);
    /// `why` is what a refused wake is told. Used for an AFK stop, which keeps the hold until
    /// `/afk review`.
    pub fn suppress_wakes(&self, why: &str) {
        self.lock().wake_hold = Some(why.to_string());
    }

    /// Releases a wake hold set by [`suppress_wakes`](Self::suppress_wakes) or by
    /// `hold_wakes`, such as at `/afk review`.
    pub fn resume_wakes(&self) {
        self.lock().wake_hold = None;
    }

    /// Whether resume and wake transitions are held for a session operation.
    pub fn wakes_held(&self) -> bool {
        self.lock().wake_hold.is_some()
    }

    /// Like [`suppress_wakes`](Self::suppress_wakes), released when the guard drops: `why` is
    /// what a refused wake is told. Used while `/clear` or a conversation rewind retires the
    /// tree, so a racing watcher cannot start an agent the operation is sweeping.
    pub fn hold_wakes(&self, why: &str) -> WakeHold<'_> {
        let previous = self.lock().wake_hold.replace(why.to_string());
        WakeHold {
            tree: self,
            previous,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        lock(&self.inner, "agent tree")
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    fn root_posture(&self) -> Posture {
        Posture {
            mode: (self.root_mode)(),
        }
    }

    /// Follows a model switch of the root session.
    pub fn set_root_model(&self, model: String) {
        if let Some(root) = self.lock().nodes.get_mut(ROOT_AGENT) {
            root.info.model = model;
        }
    }

    /// Records the model a child actually runs on, once the runner has resolved its spec.
    pub fn set_model(&self, agent: &str, model: String) {
        if let Some(node) = self.lock().nodes.get_mut(agent) {
            node.info.model = model;
        }
    }

    /// Records the reasoning level a child's run was assembled with.
    pub fn set_effort(&self, agent: &str, effort: Option<Effort>) {
        if let Some(node) = self.lock().nodes.get_mut(agent) {
            node.info.effort = effort;
        }
    }

    /// Records a child's request size against its own model's window, or clears it.
    pub fn set_context(&self, agent: &str, context: Option<ContextUse>) {
        let mut inner = self.lock();
        let Some(node) = inner.nodes.get_mut(agent) else {
            return;
        };
        node.context = context;
        drop(inner);
        self.display.notify_waiters();
    }

    pub fn tools_of(&self, agent: &str) -> Vec<String> {
        self.known_tools_of(agent).unwrap_or_default()
    }

    /// Like [`tools_of`](Self::tools_of), but `None` when the agent's tools were never set (the
    /// root of a tree built without `root_tools`) or the agent is not in the tree, so a caller can tell
    /// "unknown" from "known and empty".
    pub fn known_tools_of(&self, agent: &str) -> Option<Vec<String>> {
        if agent == ROOT_AGENT {
            return self.root_tools.as_ref().map(|source| source());
        }
        self.lock().nodes.get(agent).map(|n| n.info.tools.clone())
    }

    pub fn depth_of(&self, agent: &str) -> usize {
        self.lock().nodes.get(agent).map_or(0, |n| n.info.depth)
    }

    pub fn parent_of(&self, agent: &str) -> Option<String> {
        self.lock()
            .nodes
            .get(agent)
            .and_then(|n| n.info.parent.clone())
    }

    pub fn type_of(&self, agent: &str) -> Option<String> {
        self.lock()
            .nodes
            .get(agent)
            .map(|n| n.info.agent_type.clone())
    }

    /// The name `agent` goes by, or the id itself when it is not in the tree.
    pub fn name_of(&self, agent: &str) -> String {
        self.lock().name_of(agent)
    }

    /// The root session's own posture, which is not a child's.
    pub fn root_posture_now(&self) -> Posture {
        self.root_posture()
    }

    /// How the pipeline should treat `agent`'s call right now: the root's mode for the root
    /// (the pipeline reads that directly), and for a child the tighter of its type's ceiling and its
    /// parent's current posture, recomputed up the chain on every call. An `inherit` child
    /// therefore follows its parent both ways; an explicit mode is only a ceiling.
    pub fn posture(&self, agent: &str) -> Posture {
        let mut chain: Vec<Ladder> = Vec::new();
        {
            let inner = self.lock();
            let mut at = agent;
            // A tree is at most a few layers deep; the bound keeps a corrupt parent link finite.
            for _ in 0..64 {
                let Some(node) = inner.nodes.get(at) else {
                    break;
                };
                match &node.info.parent {
                    Some(parent) => {
                        chain.push(node.ceiling);
                        at = parent;
                    }
                    None => break,
                }
            }
        }
        let mut posture = self.root_posture();
        for own in chain.into_iter().rev() {
            posture = Posture::child(own, posture);
        }
        posture
    }

    /// The posture a child spawned by `parent` right now would start from.
    pub fn parent_posture(&self, parent: &str) -> Posture {
        if parent == ROOT_AGENT {
            self.root_posture()
        } else {
            self.posture(parent)
        }
    }

    fn running_children(inner: &Inner) -> u32 {
        inner
            .nodes
            .values()
            .filter(|n| n.info.parent.is_some() && n.status.is_running())
            .count() as u32
    }

    /// How many subagents are running, those waiting on a permission prompt included.
    pub fn running_count(&self) -> usize {
        Self::running_children(&self.lock()) as usize
    }

    /// Whether any child of the root tree is still running.
    pub fn any_running(&self) -> bool {
        Self::running_children(&self.lock()) > 0
    }

    /// Whether any agent below `agent` is running.
    pub fn running_below(&self, agent: &str) -> bool {
        !self.lock().running_descendants(agent).is_empty()
    }

    pub fn running_ids(&self) -> Vec<String> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .filter(|id| {
                inner
                    .nodes
                    .get(*id)
                    .is_some_and(|n| n.info.parent.is_some() && n.status.is_running())
            })
            .cloned()
            .collect()
    }

    /// Resolves when anything in the tree changes. Register before checking state, then
    /// await, or a change between the two is missed.
    pub fn changed(&self) -> &Notify {
        &self.changed
    }

    /// Resolves when display-only state changes; surfaces that redraw wait on this as well as
    /// `changed`. Register before reading state, as with `changed`.
    pub fn display_changed(&self) -> &Notify {
        &self.display
    }

    /// Wakes whoever waits for a change, such as a surface that polls the tree.
    pub fn poke(&self) {
        self.changed.notify_waiters();
    }

    /// One row per agent below the root, oldest first.
    pub fn rows(&self) -> Vec<AgentRow> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .filter_map(|id| inner.nodes.get(id))
            .filter(|n| n.info.parent.is_some())
            .map(|n| AgentRow {
                id: n.info.id.clone(),
                name: n.info.name.clone(),
                parent: n.info.parent.clone(),
                agent_type: n.info.agent_type.clone(),
                model: n.info.model.clone(),
                effort: n.info.effort,
                status: n.live_status(),
                depth: n.info.depth,
                spend: n.spend,
                budget: n.budget,
                exhausted: n.exhausted,
                started: n.started,
                ended: n.ended,
                paused: inner.paused_in(n),
                writing: n.writing,
                context: n.context,
                idle: is_idle(n),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
