//! The gates that run hooks for the non-permission events, over a shared hook-set type.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use crate::agents::spawn::LifecycleGate;
use crate::agents::tasks::{QualityGate, Task};
use crate::tools::error_chain::chain;
use crate::tools::gate::{CallView, ROOT_AGENT};
use crate::tools::lock::{lock, write};
use crate::tools::result_pipeline::{ResultStage, ToolOutcome, append_note, text_view};
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::adapters::{Wire, base_event};
use super::answer::{Answer, cap_context, hook_note};
use super::{GuardianSlot, LivePlugins, PluginLayer, STOP_CONTINUATION_CAP, UserHook};
use crate::core::config::HookEvent;
use crate::core::gate::SessionState;
use crate::core::models::GuardianModel;
use crate::core::permission_rules::{CallContext, Posture, matches, parse_rule};
use crate::core::permissions::{Approver, HookError};

/// What every gate keeps besides its frozen hook lists: the plugin layer a reload swaps, and
/// whether hook-added context is kept from the model.
#[derive(Clone, Default)]
pub(super) struct HookSet {
    plugins: Option<LivePlugins>,
    bare: bool,
}

impl HookSet {
    pub(super) fn with_plugins(&mut self, plugins: LivePlugins) {
        self.plugins = Some(plugins);
    }

    pub(super) fn set_bare(&mut self, bare: bool) {
        self.bare = bare;
    }

    pub(super) fn bare(&self) -> bool {
        self.bare
    }

    /// The frozen hooks (user and project config) followed by the plugins' hooks for the same
    /// event.
    pub(super) fn layered(
        &self,
        frozen: &[UserHook],
        pick: impl Fn(&PluginLayer) -> &[UserHook],
    ) -> Vec<UserHook> {
        let mut all = frozen.to_vec();
        if let Some(plugins) = &self.plugins {
            all.extend(pick(&plugins.get()).iter().cloned());
        }
        all
    }

    /// Whether nothing can ever run: no plugin layer (a reload may fill one later) and every
    /// frozen list empty.
    pub(super) fn is_empty(&self, frozen: &[&[UserHook]]) -> bool {
        self.plugins.is_none() && frozen.iter().all(|list| list.is_empty())
    }
}

/// The fields every event carries, for the events that are not about one tool call.
pub(super) fn session_event(
    state: &SessionState,
    event: HookEvent,
    agent: &str,
) -> Map<String, Value> {
    let scope = state.scope();
    let roots: Vec<String> = scope
        .roots()
        .iter()
        .map(|root| root.display().to_string())
        .collect();
    let tree = state.agents();
    let mode = if tree.is_child(agent) {
        crate::core::gate::permission_mode(tree.posture(agent).mode)
    } else {
        state.mode().rules()
    };
    let Value::Object(map) = json!({
        "session_id": state.session_id,
        "cwd": scope.primary().display().to_string(),
        "hook_event_name": event.wire_name(),
        "agent_id": agent,
        "permission_mode": mode.as_str(),
        "workspace_roots": roots,
    }) else {
        unreachable!("a json! object")
    };
    map
}

/// The `post_tool_use` and `post_tool_use_failure` hooks as the last stage of the result
/// pipeline. A hook's `additionalContext` is added to what the tool returned, so the agent reads
/// it with the result.
pub struct PostHookStage {
    hooks: Vec<UserHook>,
    failure_hooks: Vec<UserHook>,
    set: HookSet,
    state: Arc<SessionState>,
}

impl PostHookStage {
    pub fn new(hooks: Vec<UserHook>, state: Arc<SessionState>) -> PostHookStage {
        PostHookStage {
            hooks,
            failure_hooks: Vec::new(),
            set: HookSet::default(),
            state,
        }
    }

    /// Keeps what the hooks add out of the result: they still run, and a block still reaches
    /// the agent, but `additionalContext` does not.
    pub fn bare(mut self, bare: bool) -> PostHookStage {
        self.set.set_bare(bare);
        self
    }

    /// Adds the hooks plugins bring, read at each call so a reload swaps them.
    pub fn with_plugins(mut self, plugins: LivePlugins) -> PostHookStage {
        self.set.with_plugins(plugins);
        self
    }

    /// Adds the `post_tool_use_failure` hooks, which run for a call that failed.
    pub fn with_failure_hooks(mut self, hooks: Vec<UserHook>) -> PostHookStage {
        self.failure_hooks = hooks;
        self
    }

    /// Whether the stage can never run a hook. A stage with a plugin layer is never empty, since
    /// a reload may fill the layer later.
    pub fn is_empty(&self) -> bool {
        self.set.is_empty(&[&self.hooks, &self.failure_hooks])
    }

    async fn run_one(
        &self,
        hook: &UserHook,
        call: &CallView<'_>,
        outcome: &ToolOutcome,
    ) -> Option<String> {
        let scope = self.state.scope();
        let covered = match hook
            .matcher
            .as_deref()
            .and_then(|text| parse_rule(text).ok())
        {
            Some(rule) => matches(
                &rule,
                &CallContext {
                    tool: call.tool,
                    args: call.args,
                    scope: &scope,
                    home: self.state.home.as_deref(),
                },
                Posture::Deny,
            ),
            None => true,
        };
        if !covered {
            return None;
        }
        let roots: Vec<String> = scope
            .roots()
            .iter()
            .map(|root| root.display().to_string())
            .collect();
        let tree = self.state.agents();
        let mode = if tree.is_child(call.agent) {
            crate::core::gate::permission_mode(tree.posture(call.agent).mode)
        } else {
            self.state.mode().rules()
        };
        let tool_use_id = self.state.current_call(call.agent);
        let mut input = base_event(
            hook.event.wire_name(),
            Wire {
                session_id: &self.state.session_id,
                cwd: scope.primary(),
                tool: call.tool,
                args: call.args,
                agent: call.agent,
                mode: mode.as_str(),
                roots: &roots,
                tool_use_id: tool_use_id.as_deref(),
            },
        );
        match outcome {
            Ok(output) => {
                input["tool_response"] = json!({ "is_error": false, "output": text_view(output) });
            }
            Err(error) => {
                input["error"] = json!(text_view(error.model_output()));
            }
        }
        let answer = match hook.answer_within(input).await {
            Ok(answer) => answer,
            Err(e) => {
                tracing::warn!(hook = %hook.id, error = ?e, "a {} hook failed; it adds nothing", hook.event.config_key());
                return None;
            }
        };
        // The call already ran, so a block can only tell the agent why.
        if answer.blocked.is_some() {
            return Some(hook.block_text(&answer)).map(|r| cap_context(&r));
        }
        if self.set.bare() {
            return None;
        }
        match answer.context(hook.event) {
            Ok(context) => context,
            Err(e) => {
                tracing::warn!(hook = %hook.id, error = ?e, "a {} hook answered unreadably; it adds nothing", hook.event.config_key());
                None
            }
        }
    }
}

impl ResultStage for PostHookStage {
    fn process<'a>(
        &'a self,
        call: CallView<'a>,
        outcome: ToolOutcome,
    ) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let hooks = if outcome.is_ok() {
                self.set.layered(&self.hooks, |layer| &layer.post)
            } else {
                self.set
                    .layered(&self.failure_hooks, |layer| &layer.post_failure)
            };
            let mut notes = Vec::new();
            for hook in &hooks {
                if let Some(note) = self.run_one(hook, &call, &outcome).await {
                    notes.push(note);
                }
            }
            append_note(outcome, &notes.join("\n\n"))
        })
    }
}

/// What a hook of a task-board event is told besides the common fields.
enum TeamEvent<'a> {
    TaskCompleted(&'a Task),
    TaskCreated(&'a Task),
    TeammateIdle(&'a str),
}

/// The task boards' quality gates over the user's hooks. A gate that cannot run says so to the human
/// and lets the work go on: it is a quality check, and one that failed closed would wedge the
/// agents.
///
/// It has no `bare` option: its hooks can only block (`run` returns the first block reason and
/// reads no `additionalContext`), so a bare session has nothing to drop.
pub struct TeamGate {
    task_completed: Vec<UserHook>,
    task_created: Vec<UserHook>,
    teammate_idle: Vec<UserHook>,
    set: HookSet,
    state: Arc<SessionState>,
    approver: Arc<dyn Approver>,
}

impl TeamGate {
    pub fn new(
        task_completed: Vec<UserHook>,
        teammate_idle: Vec<UserHook>,
        state: Arc<SessionState>,
        approver: Arc<dyn Approver>,
    ) -> TeamGate {
        TeamGate {
            task_completed,
            task_created: Vec::new(),
            teammate_idle,
            set: HookSet::default(),
            state,
            approver,
        }
    }

    /// Adds the hooks plugins bring, read at each call so a reload swaps them.
    pub fn with_plugins(mut self, plugins: LivePlugins) -> TeamGate {
        self.set.with_plugins(plugins);
        self
    }

    /// Adds the `task_created` hooks.
    pub fn with_task_created(mut self, hooks: Vec<UserHook>) -> TeamGate {
        self.task_created = hooks;
        self
    }

    /// The first hook that blocks, with its reason.
    async fn run(
        &self,
        hooks: &[UserHook],
        name: &str,
        agent: &str,
        event: TeamEvent<'_>,
    ) -> Option<String> {
        for hook in hooks {
            let mut input = json!({
                "session_id": self.state.session_id,
                "cwd": self.state.scope().primary().display().to_string(),
                "hook_event_name": name,
                "agent_id": agent,
            });
            match &event {
                TeamEvent::TaskCompleted(task) => {
                    input["task"] = serde_json::to_value(task).expect("a task serializes");
                }
                TeamEvent::TaskCreated(task) => {
                    let mut value = serde_json::to_value(task).expect("a task serializes");
                    if let Some(object) = value.as_object_mut() {
                        object.remove("id");
                    }
                    input["task"] = value;
                    input["task_subject"] = json!(task.title);
                    input["task_description"] = json!(task.description);
                    input["teammate_name"] = json!(self.state.agents().name_of(agent));
                }
                TeamEvent::TeammateIdle(teammate) => input["teammate_name"] = json!(teammate),
            }
            match hook.answer_within(input).await {
                Ok(answer) => {
                    if answer.blocked.is_some() {
                        return Some(hook.block_text(&answer));
                    }
                }
                Err(e) => self.approver.warn(&format!(
                    "the {name} hook `{}` failed: {}; it blocks nothing",
                    hook.label(),
                    chain(&e)
                )),
            }
        }
        None
    }
}

impl QualityGate for TeamGate {
    fn task_completed<'a>(
        &'a self,
        agent: &'a str,
        task: &'a Task,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let hooks = self
                .set
                .layered(&self.task_completed, |l| &l.task_completed);
            self.run(
                &hooks,
                HookEvent::TaskCompleted.wire_name(),
                agent,
                TeamEvent::TaskCompleted(task),
            )
            .await
        })
    }

    fn teammate_idle<'a>(&'a self, agent: &'a str, name: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let hooks = self.set.layered(&self.teammate_idle, |l| &l.teammate_idle);
            self.run(
                &hooks,
                HookEvent::TeammateIdle.wire_name(),
                agent,
                TeamEvent::TeammateIdle(name),
            )
            .await
        })
    }

    fn task_created<'a>(&'a self, agent: &'a str, task: &'a Task) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let hooks = self.set.layered(&self.task_created, |l| &l.task_created);
            self.run(
                &hooks,
                HookEvent::TaskCreated.wire_name(),
                agent,
                TeamEvent::TaskCreated(task),
            )
            .await
        })
    }
}

/// How many continuations in a row a `stop` or `subagent_stop` hook has forced, and the tool-call
/// count at the last stop. An agent that made tool calls since is working, not looping.
#[derive(Default)]
pub(super) struct Streak {
    pub(super) count: u32,
    pub(super) calls: u64,
    pub(super) warned: bool,
}

impl Streak {
    /// Notes the agent's tool-call count and whether another continuation is allowed.
    pub(super) fn admit(&mut self, calls: u64) -> bool {
        if calls > self.calls {
            self.count = 0;
            self.warned = false;
        }
        self.calls = calls;
        self.count < STOP_CONTINUATION_CAP
    }
}

/// The subagent lifecycle hooks, behind the agent tree's gate.
pub struct SubagentGate {
    start: Vec<UserHook>,
    stop: Vec<UserHook>,
    set: HookSet,
    state: Arc<SessionState>,
    approver: Arc<dyn Approver>,
    streaks: Mutex<HashMap<String, Streak>>,
}

impl SubagentGate {
    pub fn new(
        start: Vec<UserHook>,
        stop: Vec<UserHook>,
        state: Arc<SessionState>,
        approver: Arc<dyn Approver>,
    ) -> SubagentGate {
        SubagentGate {
            start,
            stop,
            set: HookSet::default(),
            state,
            approver,
            streaks: Mutex::new(HashMap::new()),
        }
    }

    /// Keeps the context the hooks add out of a child's prompt and stop notes; a block still
    /// keeps the child working.
    pub fn bare(mut self, bare: bool) -> SubagentGate {
        self.set.set_bare(bare);
        self
    }

    /// Adds the hooks plugins bring, read at each call so a reload swaps them.
    pub fn with_plugins(mut self, plugins: LivePlugins) -> SubagentGate {
        self.set.with_plugins(plugins);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty(&[&self.start, &self.stop])
    }
}

impl LifecycleGate for SubagentGate {
    fn subagent_start<'a>(
        &'a self,
        id: &'a str,
        agent_type: &'a str,
    ) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            let mut notes = Vec::new();
            let start = self.set.layered(&self.start, |l| &l.subagent_start);
            for hook in start.iter().filter(|h| h.matches_value(agent_type)) {
                let mut input = session_event(&self.state, HookEvent::SubagentStart, id);
                input.insert("agent_type".into(), json!(agent_type));
                let Some(answer) = hook.run_told(Value::Object(input)).await else {
                    continue;
                };
                if self.set.bare() {
                    continue;
                }
                match answer.context(HookEvent::SubagentStart) {
                    Ok(Some(context)) => notes.push(hook_note(HookEvent::SubagentStart, &context)),
                    Ok(None) => {}
                    Err(e) => self.approver.warn(&format!(
                        "the subagent_start hook `{}` answered unreadably: {}; it adds nothing",
                        hook.label(),
                        chain(&e)
                    )),
                }
            }
            notes
        })
    }

    fn subagent_stop<'a>(
        &'a self,
        id: &'a str,
        agent_type: &'a str,
        last: &'a str,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let stop = self.set.layered(&self.stop, |l| &l.subagent_stop);
            if stop.is_empty() {
                return None;
            }
            let calls = self.state.tool_calls_of(id);
            let active = {
                let mut streaks = lock(&self.streaks, "subagent stop streaks");
                let streak = streaks.entry(id.to_string()).or_default();
                if !streak.admit(calls) {
                    if !streak.warned {
                        streak.warned = true;
                        self.approver.warn(&format!(
                            "agent {} was kept working by subagent_stop hooks {STOP_CONTINUATION_CAP} times in a row; letting it stop",
                            self.state.agents().name_of(id)
                        ));
                    }
                    return None;
                }
                streak.count > 0
            };
            let mut reasons = Vec::new();
            for hook in stop.iter().filter(|h| h.matches_value(agent_type)) {
                let mut input = session_event(&self.state, HookEvent::SubagentStop, id);
                input.insert("agent_type".into(), json!(agent_type));
                input.insert("stop_hook_active".into(), json!(active));
                input.insert("last_assistant_message".into(), json!(last));
                let Some(answer) = hook.run_told(Value::Object(input)).await else {
                    continue;
                };
                if answer.impossible {
                    continue;
                }
                if answer.blocked.is_some() {
                    reasons.push(cap_context(&hook.block_text(&answer)));
                } else if !self.set.bare() {
                    match answer.context(HookEvent::SubagentStop) {
                        Ok(Some(context)) => reasons.push(context),
                        Ok(None) => {}
                        Err(e) => self.approver.warn(&format!(
                            "the subagent_stop hook `{}` answered unreadably: {}; it adds nothing",
                            hook.label(),
                            chain(&e)
                        )),
                    }
                }
            }
            if reasons.is_empty() {
                lock(&self.streaks, "subagent stop streaks").remove(id);
                return None;
            }
            Some(reasons.join("\n\n"))
        })
    }

    fn subagent_resumed(&self, id: &str) {
        lock(&self.streaks, "subagent stop streaks")
            .entry(id.to_string())
            .or_default()
            .count += 1;
    }
}

/// What a `user_prompt_submit` hook decided about a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptGate {
    /// Not sent, not recorded; the reason is for the human.
    Blocked(String),
    /// Sent; `context` is the harness note the hooks added, if any.
    Proceed { context: Option<String> },
}

/// What a `pre_compact` hook decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactGate {
    Blocked(String),
    /// Compact, with the hooks' extra instruction for the summary, if any.
    Proceed {
        focus: Option<String>,
    },
}

/// The hooks of the lifecycle events the runtime fires itself.
#[derive(Clone)]
pub struct LifecycleHooks {
    inner: Arc<LifecycleInner>,
}

struct LifecycleInner {
    hooks: BTreeMap<HookEvent, Vec<UserHook>>,
    /// The hooks plugins bring, which a reload swaps; and whether only a blocking `stop` hook
    /// reaches the model, context-only answers being dropped.
    set: HookSet,
    /// The slot the prompt hooks read the guardian's model from.
    guardian: Option<GuardianSlot>,
    state: Arc<SessionState>,
    approver: Arc<dyn Approver>,
    stop: Mutex<Streak>,
}

/// Builds [`LifecycleHooks`] before they are shared, so the options need no interior access.
pub struct LifecycleBuilder {
    inner: LifecycleInner,
}

impl LifecycleBuilder {
    /// Drops the context hooks add for the model; blocking a stop still takes effect.
    pub fn bare(mut self, bare: bool) -> LifecycleBuilder {
        self.inner.set.set_bare(bare);
        self
    }

    /// Adds the hooks plugins bring. The layer lives inside the shared state, so every clone of
    /// these hooks (the goal judge keeps one) sees a reload.
    pub fn with_plugins(mut self, plugins: LivePlugins) -> LifecycleBuilder {
        self.inner.set.with_plugins(plugins);
        self
    }

    /// Keeps `slot` current with the guardian's model, for
    /// [`set_guardian`](LifecycleHooks::set_guardian).
    pub fn with_guardian(mut self, slot: GuardianSlot) -> LifecycleBuilder {
        self.inner.guardian = Some(slot);
        self
    }

    pub fn build(self) -> LifecycleHooks {
        LifecycleHooks {
            inner: Arc::new(self.inner),
        }
    }
}

impl LifecycleHooks {
    /// No options: what most tests and the bare-bones setup path need.
    pub fn new(
        hooks: BTreeMap<HookEvent, Vec<UserHook>>,
        state: Arc<SessionState>,
        approver: Arc<dyn Approver>,
    ) -> LifecycleHooks {
        Self::builder(hooks, state, approver).build()
    }

    pub fn builder(
        hooks: BTreeMap<HookEvent, Vec<UserHook>>,
        state: Arc<SessionState>,
        approver: Arc<dyn Approver>,
    ) -> LifecycleBuilder {
        LifecycleBuilder {
            inner: LifecycleInner {
                hooks,
                set: HookSet::default(),
                guardian: None,
                state,
                approver,
                stop: Mutex::new(Streak::default()),
            },
        }
    }

    /// The hooks of `event`: the frozen ones, then the plugins'.
    fn hooks_of(&self, event: HookEvent) -> Vec<UserHook> {
        self.inner.set.layered(
            self.inner
                .hooks
                .get(&event)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            |l| l.lifecycle.get(&event).map(Vec::as_slice).unwrap_or(&[]),
        )
    }

    /// Makes `model` the guardian's model prompt hooks run on.
    pub fn set_guardian(&self, model: &GuardianModel) {
        if let Some(slot) = &self.inner.guardian {
            *write(slot, "hook guardian model") = Some(model.clone());
        }
    }

    pub fn has(&self, event: HookEvent) -> bool {
        !self.hooks_of(event).is_empty()
    }

    /// Runs every hook of `event` that selects `value`, one after another, and returns what they
    /// answered. A hook that failed has told the human and is left out.
    async fn run(
        &self,
        event: HookEvent,
        value: Option<&str>,
        extra: Map<String, Value>,
    ) -> Vec<(UserHook, Answer)> {
        let mut out = Vec::new();
        for hook in self.hooks_of(event) {
            if value.is_some_and(|v| !hook.matches_value(v)) {
                continue;
            }
            let mut input = session_event(&self.inner.state, event, ROOT_AGENT);
            input.extend(extra.clone());
            if let Some(answer) = hook.run_told(Value::Object(input)).await {
                out.push((hook, answer));
            }
        }
        out
    }

    fn warn_unreadable(&self, event: HookEvent, hook: &UserHook, error: &HookError) {
        self.inner.approver.warn(&format!(
            "the {} hook `{}` answered unreadably: {}; it adds nothing",
            event.config_key(),
            hook.label(),
            chain(error)
        ));
    }

    /// The context the answers add, as harness notes.
    fn notes(&self, event: HookEvent, answers: &[(UserHook, Answer)], plain: bool) -> Vec<String> {
        let mut notes = Vec::new();
        for (hook, answer) in answers {
            let context = if plain {
                answer.context_or_plain(event)
            } else {
                answer.context(event)
            };
            match context {
                Ok(Some(text)) => notes.push(hook_note(event, &text)),
                Ok(None) => {}
                Err(e) => self.warn_unreadable(event, hook, &e),
            }
        }
        notes
    }

    /// `session_start`: the context the hooks add waits for the next root prompt.
    pub async fn session_start(&self, source: &str, model: &str) {
        if !self.has(HookEvent::SessionStart) {
            return;
        }
        let mut extra = Map::new();
        extra.insert("source".into(), json!(source));
        extra.insert("model".into(), json!(model));
        let answers = self.run(HookEvent::SessionStart, Some(source), extra).await;
        for note in self.notes(HookEvent::SessionStart, &answers, true) {
            self.inner.state.queue_hook_context(note);
        }
    }

    pub async fn session_end(&self, reason: &str) {
        if !self.has(HookEvent::SessionEnd) {
            return;
        }
        let mut extra = Map::new();
        extra.insert("reason".into(), json!(reason));
        self.run(HookEvent::SessionEnd, Some(reason), extra).await;
    }

    /// `user_prompt_submit`. A human prompt also ends any `stop` streak.
    pub async fn prompt_submit(&self, prompt: &str) -> PromptGate {
        *lock(&self.inner.stop, "stop streak") = Streak::default();
        if !self.has(HookEvent::UserPromptSubmit) {
            return PromptGate::Proceed { context: None };
        }
        let mut extra = Map::new();
        extra.insert("prompt".into(), json!(prompt));
        let answers = self.run(HookEvent::UserPromptSubmit, None, extra).await;
        for (hook, answer) in &answers {
            if answer.blocked.is_some() {
                return PromptGate::Blocked(format!(
                    "UserPromptSubmit operation blocked by hook:\n[{}]: {}",
                    hook.label(),
                    hook.block_text(answer)
                ));
            }
        }
        let notes = self.notes(HookEvent::UserPromptSubmit, &answers, true);
        PromptGate::Proceed {
            context: (!notes.is_empty()).then(|| notes.join("\n\n")),
        }
    }

    /// `stop`: the note a root turn that ended with an answer continues on, if a hook blocks.
    pub async fn stop(&self, last_message: &str) -> Option<String> {
        if !self.has(HookEvent::Stop) {
            return None;
        }
        let calls = self.inner.state.tool_calls_of(ROOT_AGENT);
        let active = {
            let mut streak = lock(&self.inner.stop, "stop streak");
            if !streak.admit(calls) {
                if !streak.warned {
                    streak.warned = true;
                    self.inner.approver.warn(&format!(
                        "stop hooks kept the turn going {STOP_CONTINUATION_CAP} times in a row; letting it end"
                    ));
                }
                return None;
            }
            streak.count > 0
        };
        let mut extra = Map::new();
        extra.insert("stop_hook_active".into(), json!(active));
        extra.insert("last_assistant_message".into(), json!(last_message));
        let answers = self.run(HookEvent::Stop, None, extra).await;
        let mut reasons = Vec::new();
        for (hook, answer) in &answers {
            if answer.impossible {
                continue;
            }
            if answer.blocked.is_some() {
                reasons.push(cap_context(&hook.block_text(answer)));
            } else if !self.inner.set.bare() {
                match answer.context(HookEvent::Stop) {
                    Ok(Some(context)) => reasons.push(context),
                    Ok(None) => {}
                    Err(e) => self.warn_unreadable(HookEvent::Stop, hook, &e),
                }
            }
        }
        let mut streak = lock(&self.inner.stop, "stop streak");
        if reasons.is_empty() {
            *streak = Streak {
                calls,
                ..Streak::default()
            };
            return None;
        }
        streak.count += 1;
        Some(hook_note(HookEvent::Stop, &reasons.join("\n\n")))
    }

    /// `stop_failure`; `kind` is one of [`crate::core::config::STOP_FAILURE_KINDS`].
    pub async fn stop_failure(&self, kind: &str, error: &str, details: &str, last: &str) {
        if !self.has(HookEvent::StopFailure) {
            return;
        }
        let mut extra = Map::new();
        extra.insert("error".into(), json!(kind));
        extra.insert(
            "error_details".into(),
            json!(if details.is_empty() { error } else { details }),
        );
        extra.insert("last_assistant_message".into(), json!(last));
        self.run(HookEvent::StopFailure, Some(kind), extra).await;
    }

    /// `pre_compact`. `trigger` is `manual` or `auto`.
    pub async fn pre_compact(&self, trigger: &str, focus: Option<&str>) -> CompactGate {
        if !self.has(HookEvent::PreCompact) {
            return CompactGate::Proceed { focus: None };
        }
        let mut extra = Map::new();
        extra.insert("trigger".into(), json!(trigger));
        extra.insert("custom_instructions".into(), json!(focus));
        let answers = self.run(HookEvent::PreCompact, Some(trigger), extra).await;
        let mut extras = Vec::new();
        for (hook, answer) in &answers {
            if answer.blocked.is_some() {
                return CompactGate::Blocked(hook.block_text(answer));
            }
            if self.inner.set.bare() {
                continue;
            }
            if let Some(plain) = answer
                .plain
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                extras.push(cap_context(plain));
            }
        }
        CompactGate::Proceed {
            focus: (!extras.is_empty()).then(|| extras.join("\n")),
        }
    }

    pub async fn post_compact(&self, trigger: &str, summary: &str) {
        if !self.has(HookEvent::PostCompact) {
            return;
        }
        let mut extra = Map::new();
        extra.insert("trigger".into(), json!(trigger));
        extra.insert("compact_summary".into(), json!(summary));
        self.run(HookEvent::PostCompact, Some(trigger), extra).await;
    }

    /// `activity_changed`: the hooks' answers are ignored, so a caller only waits for the
    /// delivery.
    pub async fn activity_changed(
        &self,
        state: &str,
        reason: &str,
        previous_state: &str,
        activity: Value,
    ) {
        if !self.has(HookEvent::ActivityChanged) {
            return;
        }
        let mut extra = Map::new();
        extra.insert("reason".into(), json!(reason));
        extra.insert("previous_state".into(), json!(previous_state));
        extra.insert("activity".into(), activity);
        self.run(HookEvent::ActivityChanged, Some(state), extra)
            .await;
    }

    /// `notification`, started in the background: the surface that raised it never waits.
    pub fn notify(&self, kind: &str, message: &str, title: &str) {
        if !self.has(HookEvent::Notification) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        let mut extra = Map::new();
        extra.insert("message".into(), json!(message));
        extra.insert("title".into(), json!(title));
        extra.insert("notification_type".into(), json!(kind));
        let kind = kind.to_string();
        runtime.spawn(async move {
            this.run(HookEvent::Notification, Some(&kind), extra).await;
        });
    }
}
