use super::names::name_problem;
use super::*;
use crate::agents::registry::handback_granted;

/// What `reserve_named` takes a place for.
pub struct Reservation<'a> {
    pub parent: &'a str,
    pub agent_type: &'a str,
    pub model: &'a str,
    pub tools: Vec<String>,
    pub ceiling: Ladder,
    /// `None` gives the child a generated `<type>-<k>` name.
    pub name: Option<&'a str>,
}

/// How the end of a handle-less revival is recorded, decided under one lock so a kill or a
/// clear landing while the runner rebuilt the conversation cannot slip between the check and
/// the conclusion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevivalEnd {
    /// The node lives and no kill landed: the failure is reported like any run's.
    Live,
    /// A kill landed: the node is concluded as killed, with no report.
    Killed,
    /// The node is gone, pruned by a clear after the kill: only the killed record and the
    /// detached mail remain.
    Gone,
}

/// What attaching a run's handle found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attach {
    /// The node took the handle; the run can start.
    Attached,
    /// The node was already killed, waiting for the handle; the handle was stopped, and the
    /// caller's watcher concludes the node.
    Killed,
    /// The node is gone, pruned by a clear; the handle was stopped and no run may start.
    Missing,
}

/// What a kill found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Killed {
    /// A run was stopped; its watcher concludes it.
    Running,
    /// An idle agent was ended; nothing is left to conclude it.
    Idle,
}

/// A node that stopped being resumable without a kill of its own: retired by an ancestor's final
/// end, by `/clear` or by a conversation rewind. The caller records it: release its tasks, drop
/// its board, mark the ledger and hand back the mail it never read.
#[derive(Debug)]
pub struct Retired {
    pub id: String,
    /// Captured here because `/clear` prunes the node before the caller settles it.
    pub name: String,
    pub agent_type: String,
    pub parent: Option<String>,
    /// It was `done`, so the ledger records `finished: retired`; a node that ended otherwise keeps
    /// its own end there.
    pub was_done: bool,
    /// What was queued for it, taken so nothing is lost with it.
    pub inbox: Vec<Notification>,
}

/// What a kill did: which end it found, the idle agents it retired below the target, and the
/// mail an idle target never read.
#[derive(Debug)]
pub struct KillOutcome {
    pub killed: Killed,
    pub retired: Vec<Retired>,
    pub inbox: Vec<Notification>,
}

/// What recording a run's end decided.
#[derive(Debug)]
pub struct Finish {
    /// The node is idle after a `Done` end, so it keeps its board tasks.
    pub keeps_tasks: bool,
    /// The end cannot be undone: a kill or a spent budget.
    pub final_end: bool,
    /// The idle agents the end retired below it.
    pub retired: Vec<Retired>,
    /// The status the node settled on, which differs from the run's when a kill landed first.
    pub status: Option<ChildStatus>,
}

/// What `AgentTree::rebuild` needs to know about an agent an earlier process of the session
/// spawned. `core` builds these from its ledger view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebuildRecord {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub agent_type: String,
    /// The concrete model reference the agent ran on, when the ledger recorded it.
    pub model: Option<String>,
}

/// The ids among `records` (in spawn order, each paired with whether it ended `done`) that a
/// resumed session brings back: ended `done`, of a type the registry still has, under the root or
/// under another revivable agent.
pub fn revivable_ids(records: &[(RebuildRecord, bool)], types: &AgentTypes) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for (record, ended_done) in records {
        let parent_ok = match record.parent.as_deref() {
            None => false,
            Some(parent) => parent == ROOT_AGENT || found.iter().any(|id| id == parent),
        };
        if *ended_done && parent_ok && types.get(&record.agent_type).is_some() {
            found.push(record.id.clone());
        }
    }
    found
}

/// Why `id` cannot be woken: wakes are held for a session operation (transient — the wake
/// retries later), or its end is final, the session ending included. Unlike
/// `AgentTree::resume_blocker`, which answers in words for one agent, this distinguishes a
/// hold from a final end so a wake does not release an agent's tasks while a hold is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeBlocker {
    /// A session operation holds every wake; the wake retries once it ends.
    Transient(String),
    /// Its end is final: a kill, a spent budget, a retirement or the session ending.
    Final(String),
}

impl WakeBlocker {
    /// The reason in words, for a caller that only reports it.
    pub fn into_why(self) -> String {
        match self {
            Self::Transient(why) | Self::Final(why) => why,
        }
    }
}

/// Makes `node` final without a kill and takes its mail.
fn retire_node(node: &mut Node, why: &str) -> Retired {
    let was_done = node.status == ChildStatus::Done;
    node.retired = Some(why.to_string());
    Retired {
        id: node.info.id.clone(),
        name: node.info.name.clone(),
        agent_type: node.info.agent_type.clone(),
        parent: node.info.parent.clone(),
        was_done,
        inbox: node.inbox.drain(..).collect(),
    }
}

impl Inner {
    /// Ends everything below `id` for good, as `id`'s own final end requires: a running agent is
    /// killed (its handle is collected for the caller to stop) and an idle one retired, at every
    /// depth.
    fn end_below(
        &mut self,
        id: &str,
        why: &str,
        handles: &mut Vec<Arc<dyn ChildHandle>>,
    ) -> Vec<Retired> {
        let mut retired = Vec::new();
        let mut running = Vec::new();
        let paused = self.paused();
        for below in self.descendants(id) {
            let Some(node) = self.nodes.get_mut(&below) else {
                continue;
            };
            if node.status.is_running() {
                node.status = ChildStatus::Killed;
                node.ended = Some(Instant::now());
                node.paused_end = Some(paused);
                handles.extend(node.handle.clone());
                running.push(below);
            } else if is_idle(node) {
                retired.push(retire_node(node, why));
            }
        }
        self.ending.extend(running);
        retired
    }
}

impl AgentTree {
    /// [`reserve_named`](Self::reserve_named) with a generated name.
    pub fn reserve(
        &self,
        parent: &str,
        agent_type: &str,
        model: &str,
        tools: Vec<String>,
        ceiling: Ladder,
    ) -> Result<String, Refusal> {
        self.reserve_named(Reservation {
            parent,
            agent_type,
            model,
            tools,
            ceiling,
            name: None,
        })
    }

    /// Takes a place for a new child of `parent`. The count of running agents covers the
    /// whole tree, and a refused spawn is not queued. A `name` that is malformed, reserved or
    /// taken is refused rather than adjusted; without one the child gets `<type>-<k>`.
    pub fn reserve_named(&self, reservation: Reservation<'_>) -> Result<String, Refusal> {
        let Reservation {
            parent,
            agent_type,
            model,
            tools,
            ceiling,
            name,
        } = reservation;
        let mut inner = self.lock();
        // Under the lock `kill_all` and `abort_all` set it in, so no reservation lands between
        // the latch and the sweep.
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(Refusal::ShuttingDown);
        }
        let depth = inner.nodes.get(parent).map_or(0, |n| n.info.depth);
        if depth >= self.limits.max_depth {
            return Err(Refusal::Depth(self.limits.max_depth));
        }
        if let Some(why) = self.limits.session.exhausted(&inner.session_spend, true) {
            return Err(Refusal::SessionBudget(why.describe()));
        }
        if Self::running_children(&inner) >= self.limits.max_parallel {
            return Err(Refusal::Parallel(self.limits.max_parallel));
        }
        let name = match name {
            Some(name) => {
                if let Some(why) = name_problem(name) {
                    return Err(Refusal::Name(why));
                }
                if inner.names.contains(name) {
                    return Err(Refusal::Name(format!(
                        "the name `{name}` is already taken; names are never reused in a session, so pick another"
                    )));
                }
                name.to_string()
            }
            None => inner.generated_name(agent_type),
        };
        let id = format!("agent-{}", self.next.fetch_add(1, Ordering::SeqCst));
        let paused = inner.paused();
        inner.names.insert(name.clone());
        inner.order.push(id.clone());
        inner.nodes.insert(
            id.clone(),
            Node {
                info: NodeInfo {
                    id: id.clone(),
                    name,
                    parent: Some(parent.to_string()),
                    agent_type: agent_type.to_string(),
                    depth: depth + 1,
                    model: model.to_string(),
                    effort: None,
                    tools,
                },
                ceiling,
                budget: self.limits.subagent,
                spend: Spend::default(),
                status: ChildStatus::Running,
                handle: None,
                inbox: VecDeque::new(),
                report: None,
                exhausted: None,
                started: Instant::now(),
                ended: None,
                paused_start: paused,
                paused_end: None,
                writing: 0,
                context: None,
                retired: None,
                revival: None,
            },
        );
        drop(inner);
        self.changed.notify_waiters();
        Ok(id)
    }

    /// Gives up a reservation whose child never started, and with it the name, which nothing
    /// could have used.
    pub fn release(&self, id: &str) {
        let mut inner = self.lock();
        if let Some(node) = inner.nodes.remove(id) {
            inner.names.remove(&node.info.name);
        }
        // A kill that landed while the runner was starting the child marked it ending, and
        // with no child there is no watcher to settle it.
        inner.ending.remove(id);
        inner.order.retain(|existing| existing != id);
        drop(inner);
        self.changed.notify_waiters();
    }

    pub fn attach(&self, id: &str, handle: Arc<dyn ChildHandle>) -> Attach {
        // A kill can land while the runner is still starting the child, when there was no
        // handle to stop; honour it now. A clear can prune the node instead, in which case
        // nothing is left to run the handle.
        let outcome = {
            let mut inner = self.lock();
            match inner.nodes.get_mut(id) {
                Some(node) => {
                    node.handle = Some(handle.clone());
                    node.revival = None;
                    if node.status == ChildStatus::Killed {
                        Attach::Killed
                    } else {
                        Attach::Attached
                    }
                }
                None => Attach::Missing,
            }
        };
        if outcome != Attach::Attached {
            if self.aborted.load(Ordering::SeqCst) {
                handle.abort();
            } else {
                handle.kill();
            }
        }
        self.changed.notify_waiters();
        outcome
    }

    /// Whether `id` is the root or every node up its parent chain to the root still exists. An
    /// id that was never reserved, was released, or sits under a released ancestor is not.
    pub fn lineage_intact(&self, id: &str) -> bool {
        if id == ROOT_AGENT {
            return true;
        }
        let inner = self.lock();
        let mut at = id;
        // Same bound as `posture`: a corrupt parent link counts as broken.
        for _ in 0..64 {
            let Some(node) = inner.nodes.get(at) else {
                return false;
            };
            match &node.info.parent {
                Some(parent) if parent == ROOT_AGENT => return true,
                Some(parent) => at = parent,
                None => return false,
            }
        }
        false
    }

    /// Whether `id` is a subagent of this tree.
    pub fn is_child(&self, id: &str) -> bool {
        self.lock()
            .nodes
            .get(id)
            .is_some_and(|n| n.info.parent.is_some())
    }

    /// Whether the child was killed, which keeps its partial report from being delivered.
    pub fn was_killed(&self, id: &str) -> bool {
        self.lock()
            .nodes
            .get(id)
            .is_some_and(|n| n.status == ChildStatus::Killed)
    }

    pub fn is_running(&self, id: &str) -> bool {
        if id == ROOT_AGENT {
            return true;
        }
        self.lock()
            .nodes
            .get(id)
            .is_some_and(|n| n.status.is_running())
    }

    /// Records how a child ended. A child already marked killed or exhausted keeps that. Its
    /// own running children are stopped: a child ends normally only once they have reported, so
    /// any left belong to a child that was killed, failed or ran out of budget. A final end (a
    /// kill or a spent budget) also takes everything below it: running agents are killed and idle
    /// ones retired. The answer says, from the same lock that decided it, whether the node was
    /// left idle with its tasks and what the end retired, so a kill that came first cannot be
    /// missed.
    pub fn finish(&self, id: &str, report: ChildReport) -> Finish {
        let mut inner = self.lock();
        let paused = inner.paused();
        let mut handles = Vec::new();
        if inner.nodes.contains_key(id) {
            for orphan in inner.running_descendants(id) {
                if let Some(node) = inner.nodes.get_mut(&orphan) {
                    node.status = ChildStatus::Killed;
                    node.ended = Some(Instant::now());
                    node.paused_end = Some(paused);
                    handles.extend(node.handle.clone());
                    inner.ending.insert(orphan.clone());
                }
            }
        }
        let name = inner.name_of(id);
        let mut keeps_tasks = false;
        let mut final_end = false;
        let mut status = None;
        let mut left_running = false;
        if let Some(node) = inner.nodes.get_mut(id) {
            if node.status.is_running() {
                node.status = report.status;
                left_running = true;
            }
            node.ended = Some(Instant::now());
            node.paused_end = Some(paused);
            node.report = Some(report);
            keeps_tasks = is_idle(node) && node.status == ChildStatus::Done;
            final_end = matches!(
                node.status,
                ChildStatus::Killed | ChildStatus::BudgetExhausted
            ) || node.exhausted.is_some();
            status = Some(node.status);
        }
        if left_running {
            inner.ending.insert(id.to_string());
        }
        let retired = if final_end {
            inner.end_below(id, &format!("its ancestor {name} ended"), &mut handles)
        } else {
            Vec::new()
        };
        drop(inner);
        for handle in handles {
            handle.kill();
        }
        self.changed.notify_waiters();
        Finish {
            keeps_tasks,
            final_end,
            retired,
            status,
        }
    }

    /// Why `id`, which has ended, cannot be resumed: a kill, a spent budget and a retirement are
    /// final. `None` when a resume may go ahead, and for an agent still running or unknown.
    pub fn resume_blocker(&self, id: &str) -> Option<String> {
        let inner = self.lock();
        if let Some(why) = &inner.wake_hold {
            return Some(why.clone());
        }
        inner.nodes.get(id).and_then(blocker_of)
    }

    /// Why `id` cannot be woken to take a message or a report.
    pub fn wake_blocker(&self, id: &str) -> Option<WakeBlocker> {
        if self.shutting_down() {
            return Some(WakeBlocker::Final("the session is ending".to_string()));
        }
        let inner = self.lock();
        if let Some(why) = &inner.wake_hold {
            return Some(WakeBlocker::Transient(why.clone()));
        }
        inner
            .nodes
            .get(id)
            .and_then(blocker_of)
            .map(WakeBlocker::Final)
    }

    /// Why an agent whose run just ended `Done` cannot take another run in the same
    /// conversation: the session is ending or the session's agent budget is spent. The node still
    /// counts as running, so no parallel slot is needed.
    pub fn continue_blocker(&self, id: &str) -> Option<String> {
        if let Some(blocker) = self.wake_blocker(id) {
            return Some(blocker.into_why());
        }
        let inner = self.lock();
        self.limits
            .session
            .exhausted(&inner.session_spend, true)
            .map(|why| format!("the session's agent budget is spent: {}", why.describe()))
    }

    /// Where `id` stands now, a prompt wait included.
    pub fn status_of(&self, id: &str) -> Option<ChildStatus> {
        self.lock().nodes.get(id).map(Node::live_status)
    }

    /// The handle of a child, which keeps its conversation after the run ends.
    pub fn handle_of(&self, id: &str) -> Option<Arc<dyn ChildHandle>> {
        self.lock().nodes.get(id).and_then(|n| n.handle.clone())
    }

    /// The model `id` runs on, as recorded: `$main` and the like until the runner resolved it.
    pub fn model_of(&self, id: &str) -> Option<String> {
        self.lock().nodes.get(id).map(|n| n.info.model.clone())
    }

    /// What a runner needs to build the conversation of an agent a resumed session rebuilt, or
    /// `None` for one that already has its handle.
    pub fn revival_request(&self, id: &str, ledger: Arc<dyn RootLedger>) -> Option<RevivalRequest> {
        let mode = self.posture(id).mode;
        let inner = self.lock();
        let node = inner.nodes.get(id)?;
        let agent_type = node.revival.clone()?;
        let model = if agent_type.accepts_model_override() {
            ModelSpec::parse(&node.info.model)
                .unwrap_or_else(|_| agent_type.model.clone().unwrap_or(ModelSpec::Main))
        } else {
            agent_type.model.clone().unwrap_or(ModelSpec::Main)
        };
        Some(RevivalRequest {
            id: id.to_string(),
            parent: node.info.parent.clone()?,
            agent_type,
            model,
            tools: node.info.tools.clone(),
            mode,
            budget: node.budget,
            depth: node.info.depth,
            ledger,
        })
    }

    /// Brings back, as idle nodes with no handle yet, the agents of `records` (in spawn order,
    /// each with whether it ended `done`) that [`revivable_ids`] names. Tools are the type's cut
    /// to the parent's and the depth comes from the parent chain: both re-derived as at spawn.
    /// Each node keeps its type's ceiling and its posture is derived from the parent's on every
    /// call. Call it once the root's tools are wired.
    pub fn rebuild(&self, records: &[(RebuildRecord, bool)], types: &AgentTypes) {
        let keep = revivable_ids(records, types);
        for (record, _) in records.iter().filter(|(r, _)| keep.contains(&r.id)) {
            let (Some(parent), Some(agent_type)) =
                (record.parent.as_deref(), types.get(&record.agent_type))
            else {
                continue;
            };
            let ceiling = agent_type.mode.ceiling();
            let mode = Posture::child(ceiling, self.parent_posture(parent)).mode;
            let handback = handback_granted(agent_type, mode);
            let mut tools = agent_type.child_toolset(&self.tools_of(parent), handback);
            let depth = self.depth_of(parent) + 1;
            if depth >= self.limits.max_depth {
                tools.retain(|tool| tool != "agent");
            }
            let model = record.model.clone().unwrap_or_else(|| {
                agent_type
                    .model
                    .clone()
                    .unwrap_or(ModelSpec::Main)
                    .as_text()
            });
            let mut inner = self.lock();
            inner.names.insert(record.name.clone());
            inner.order.push(record.id.clone());
            let paused = inner.paused();
            inner.nodes.insert(
                record.id.clone(),
                Node {
                    info: NodeInfo {
                        id: record.id.clone(),
                        name: record.name.clone(),
                        parent: Some(parent.to_string()),
                        agent_type: agent_type.name.clone(),
                        depth,
                        model,
                        effort: None,
                        tools,
                    },
                    ceiling: agent_type.mode.ceiling(),
                    budget: self.limits.subagent,
                    spend: Spend::default(),
                    status: ChildStatus::Done,
                    handle: None,
                    inbox: VecDeque::new(),
                    report: None,
                    exhausted: None,
                    started: Instant::now(),
                    ended: Some(Instant::now()),
                    paused_start: paused,
                    paused_end: Some(paused),
                    writing: 0,
                    context: None,
                    retired: None,
                    revival: Some(agent_type.clone()),
                },
            );
        }
        self.changed.notify_waiters();
    }

    /// Puts an ended child back to running for another run on the same conversation. The check
    /// and the transition share one lock, so of two racing resumes exactly one succeeds; the
    /// other gets [`Refusal::AlreadyRunning`]. Whether the child's end allows a resume at all
    /// (killed, spent budget) is the caller's to decide.
    pub fn resume(&self, id: &str) -> Result<(), Refusal> {
        let mut inner = self.lock();
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(Refusal::ShuttingDown);
        }
        let Some(node) = inner.nodes.get(id).filter(|n| n.info.parent.is_some()) else {
            return Err(Refusal::AlreadyRunning);
        };
        if node.status.is_running() {
            return Err(Refusal::AlreadyRunning);
        }
        if node.status == ChildStatus::Killed {
            return Err(Refusal::Killed);
        }
        if let Some(why) = &node.retired {
            return Err(Refusal::Retired(why.clone()));
        }
        if inner.wake_hold.is_some() {
            return Err(Refusal::Held);
        }
        if let Some(why) = self.limits.session.exhausted(&inner.session_spend, true) {
            return Err(Refusal::SessionBudget(why.describe()));
        }
        if Self::running_children(&inner) >= self.limits.max_parallel {
            return Err(Refusal::Parallel(self.limits.max_parallel));
        }
        let paused = inner.paused();
        let node = inner
            .nodes
            .get_mut(id)
            .expect("the node was found under this same lock");
        node.status = ChildStatus::Running;
        node.report = None;
        node.ended = None;
        node.started = Instant::now();
        node.paused_start = paused;
        node.paused_end = None;
        drop(inner);
        self.changed.notify_waiters();
        Ok(())
    }

    pub fn report_of(&self, id: &str) -> Option<ChildReport> {
        self.lock().nodes.get(id).and_then(|n| n.report.clone())
    }

    /// Stops a running child, or ends an idle one for good, and takes everything below it with
    /// it. Returns whether it was running or idle. An idle kill leaves its tasks and the ledger
    /// to `spawn::kill_agent`, which a caller that holds the ledger must use.
    pub fn kill(&self, id: &str) -> bool {
        self.kill_outcome(id).is_some()
    }

    /// Like [`kill`](Self::kill), but says which end it found, decided under the same lock as the
    /// kill itself, and what the kill retired. Running agents anywhere below the target are
    /// killed too, and idle ones retired, however deep and however many idle agents lie between.
    pub fn kill_outcome(&self, id: &str) -> Option<KillOutcome> {
        let (handles, outcome) = {
            let mut inner = self.lock();
            let node = inner.nodes.get(id)?;
            if id == ROOT_AGENT {
                return None;
            }
            let why = format!("its ancestor {} was killed", node.info.name);
            let idle = is_idle(node);
            if !idle && !node.status.is_running() {
                return None;
            }
            let paused = inner.paused();
            let node = inner.nodes.get_mut(id).expect("checked above");
            node.status = ChildStatus::Killed;
            node.ended = Some(Instant::now());
            node.paused_end = Some(paused);
            let mut handles = Vec::new();
            let (killed, inbox) = if idle {
                // Nothing runs: no watcher will conclude it, and no report is queued for a kill.
                // `spawn::kill_agent` records the end and returns its tasks. A rebuilt node has
                // no report, which `settled` would wait on for a run that does not exist.
                node.report.get_or_insert_with(|| ChildReport {
                    status: ChildStatus::Killed,
                    text: String::new(),
                    closing: None,
                    reason: Some("killed while idle".to_string()),
                });
                (Killed::Idle, node.inbox.drain(..).collect())
            } else {
                handles.extend(node.handle.clone());
                (Killed::Running, Vec::new())
            };
            if killed == Killed::Running {
                inner.ending.insert(id.to_string());
            }
            let retired = inner.end_below(id, &why, &mut handles);
            (
                handles,
                KillOutcome {
                    killed,
                    retired,
                    inbox,
                },
            )
        };
        for handle in handles {
            handle.kill();
        }
        self.changed.notify_waiters();
        Some(outcome)
    }

    /// Ends an idle agent for good without a kill, and with it the idle agents below it (a
    /// running one below is killed). `why` is what a later wake is told. Empty when `id` is not
    /// idle any more (a wake won); otherwise every id retired, `id` first.
    pub fn retire(&self, id: &str, why: &str) -> Vec<Retired> {
        let (handles, retired) = {
            let mut inner = self.lock();
            let name = inner.name_of(id);
            let Some(node) = inner.nodes.get_mut(id).filter(|n| is_idle(n)) else {
                return Vec::new();
            };
            let mut retired = vec![retire_node(node, why)];
            let mut handles = Vec::new();
            retired.extend(inner.end_below(
                id,
                &format!("its ancestor {name} was retired"),
                &mut handles,
            ));
            (handles, retired)
        };
        for handle in handles {
            handle.kill();
        }
        self.changed.notify_waiters();
        retired
    }

    /// Retires every idle agent, such as when a rewind drops the conversation they were judged
    /// against.
    pub fn retire_all_idle(&self, why: &str) -> Vec<Retired> {
        self.idle_ids()
            .iter()
            .flat_map(|id| self.retire(id, why))
            .collect()
    }

    /// The ids of the agents that are idle, oldest first.
    pub fn idle_ids(&self) -> Vec<String> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .filter(|id| inner.nodes.get(*id).is_some_and(is_idle))
            .cloned()
            .collect()
    }

    /// Kills every running child below the root.
    pub fn kill_all(&self) {
        // Called only as the session ends; from here on nothing may be woken. Set under the
        // lock the reservation and resume checks read it under.
        {
            let _inner = self.lock();
            self.shutdown.store(true, Ordering::SeqCst);
        }
        let ids: Vec<String> = {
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
        };
        for id in ids {
            self.kill(&id);
        }
    }

    /// The final exit's counterpart of [`kill_all`](Self::kill_all): latches shutdown, then
    /// aborts every running child's tasks and its report watcher at once. No rig hook boundary
    /// is awaited, no report is produced and nothing is recorded as the child's end; what its
    /// conversation journaled so far is all that survives. A child still being started is
    /// marked killed, so its handle is aborted when it attaches.
    pub fn abort_all(&self) {
        let (ids, handles) = {
            let inner = self.lock();
            self.shutdown.store(true, Ordering::SeqCst);
            self.aborted.store(true, Ordering::SeqCst);
            let running: Vec<&String> = inner
                .order
                .iter()
                .filter(|id| {
                    inner
                        .nodes
                        .get(*id)
                        .is_some_and(|n| n.info.parent.is_some() && n.status.is_running())
                })
                .collect();
            let handles: Vec<Arc<dyn ChildHandle>> = running
                .iter()
                .filter_map(|id| inner.nodes.get(*id).and_then(|n| n.handle.clone()))
                .collect();
            (running.into_iter().cloned().collect::<Vec<_>>(), handles)
        };
        // Watchers first: a child that ends while the kill flags go out must not have its end
        // recorded.
        for (_, watcher) in lock(&self.watchers, "agent watchers").drain() {
            watcher.abort();
        }
        for handle in handles {
            handle.abort();
        }
        for id in ids {
            self.kill(&id);
        }
        // The aborted watchers never hand their slots on.
        self.lock().ending.clear();
        self.changed.notify_waiters();
    }

    /// Remembers the task that watches `id`'s current run, replacing the previous run's.
    pub(crate) fn set_watcher(&self, id: &str, watcher: tokio::task::AbortHandle) {
        let mut watchers = lock(&self.watchers, "agent watchers");
        if self.aborted.load(Ordering::SeqCst) {
            watcher.abort();
            return;
        }
        watchers.insert(id.to_string(), watcher);
    }

    /// Drops every ended subagent node, such as when the conversation is cleared: the session
    /// starts over with an empty agent list. Nodes still running are kept, so a racing spawn
    /// never has its node yanked from under it, and so are the id counter, the taken names and
    /// the session spend tally, which a cleared session must not reset. Returns what was dropped,
    /// for the caller to release their tasks and return their mail.
    pub fn clear_ended(&self) -> Vec<Retired> {
        let mut inner = self.lock();
        let ended: Vec<String> = inner
            .order
            .iter()
            .filter(|id| {
                inner
                    .nodes
                    .get(*id)
                    .is_some_and(|n| n.info.parent.is_some() && !n.status.is_running())
            })
            .cloned()
            .collect();
        let mut dropped = Vec::new();
        for id in &ended {
            if let Some(node) = inner.nodes.get_mut(id) {
                let fresh = node.retired.is_none();
                let mut retired = retire_node(node, "the conversation was cleared");
                retired.was_done &= fresh;
                dropped.push(retired);
            }
        }
        let running: Vec<String> = inner
            .order
            .iter()
            .filter(|id| {
                inner
                    .nodes
                    .get(*id)
                    .is_some_and(|n| n.info.parent.is_some() && n.status.is_running())
            })
            .cloned()
            .collect();
        inner
            .nodes
            .retain(|id, node| id.as_str() == ROOT_AGENT || node.status.is_running());
        inner.order.clear();
        inner.order.push(ROOT_AGENT.to_string());
        inner.order.extend(running);
        drop(inner);
        self.changed.notify_waiters();
        dropped
    }

    /// Waits, for at most `limit`, until every killed child has concluded, which is when its
    /// `finished` record is in the ledger. Killing only flags the child; its end is recorded when
    /// its report arrives, so a run that exits straight after `kill_all` would lose the record.
    pub async fn settled(&self, limit: Duration) {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let pending = self.lock().nodes.values().any(|n| {
                n.info.parent.is_some() && n.status == ChildStatus::Killed && n.report.is_none()
            });
            if !pending {
                return;
            }
            tokio::select! {
                () = &mut changed => {}
                () = tokio::time::sleep_until(deadline) => return,
            }
        }
    }

    /// [`settled`](Self::settled) bounded by the session's `kill_settle`.
    pub async fn settle_killed(&self) {
        self.settled(self.limits.kill_settle).await;
    }

    /// Decides how a handle-less revival's end is recorded (see [`RevivalEnd`]), under the
    /// same lock that knows the node's status, so a kill or a clear landing while the runner
    /// rebuilt the conversation cannot be read as "still revivable" or "gone without a kill".
    pub fn revival_end(&self, id: &str) -> RevivalEnd {
        let inner = self.lock();
        match inner.nodes.get(id) {
            None => RevivalEnd::Gone,
            Some(node) if node.status == ChildStatus::Killed => RevivalEnd::Killed,
            Some(_) => RevivalEnd::Live,
        }
    }

    /// Re-derives the toolsets of the agents a resumed session rebuilt, in spawn order, from
    /// the tree's current tools: the root's tool source gains MCP tools as servers connect,
    /// after the rebuild froze each node's list. Handles and conversations stay as they are;
    /// a not-yet-defined type leaves its node untouched.
    pub fn refresh_rebuilt_toolsets(&self, types: &AgentTypes) {
        let ids = self.lock().order.clone();
        for id in ids {
            let rebuilt = self
                .lock()
                .nodes
                .get(&id)
                .is_some_and(|n| n.revival.is_some());
            if !rebuilt {
                continue;
            }
            let (Some(type_name), Some(parent)) = (self.type_of(&id), self.parent_of(&id)) else {
                continue;
            };
            let Some(agent_type) = types.get(&type_name) else {
                continue;
            };
            // Spawn order puts every parent before its children, so a parent's refreshed
            // set is what its child's is cut from.
            let mode = Posture::child(agent_type.mode.ceiling(), self.parent_posture(&parent)).mode;
            let handback = handback_granted(agent_type, mode);
            let mut tools = agent_type.child_toolset(&self.tools_of(&parent), handback);
            let depth = self.depth_of(&parent) + 1;
            if depth >= self.limits.max_depth {
                tools.retain(|tool| tool != "agent");
            }
            if let Some(node) = self.lock().nodes.get_mut(&id) {
                node.info.tools = tools;
            }
        }
    }
}
