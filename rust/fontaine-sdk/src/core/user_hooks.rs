//! User hooks: handlers the user configures to look at a call, a prompt or a lifecycle event.
//! A hook is a shell `command`, an `http` endpoint or a `prompt` put to the guardian's model.
//! Each gets the event as one JSON object and answers in Claude Code's shape. Commands are the
//! user's own processes, not tool calls, so the pipeline does not gate them; they run with the
//! same scrubbed environment as `shell`.
//!
//! A hook can only add: `deny` and `ask` tighten, `allow` acts exactly as an allow rule does,
//! and a hook that fails, times out or says something unreadable decides nothing. The exception
//! is a `pre_tool_use` hook run by PowerShell because Git for Windows is missing: a POSIX hook
//! usually fails there, so a failed or timed-out run denies the call and only exit code 0 or 2
//! is a verdict.
//!
//! The other events are quality gates and context: they can block or add a harness note, never
//! widen a permission, and what they add is never the user's words.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::tools::error_chain::chain;
use crate::tools::live::Live;
use rig_core::completion::Usage;
use serde_json::Value;
use tracing::Instrument;

use crate::core::agent::EnvLookup;
use crate::core::config::{Config, HandlerKind, Hook, HookEvent, Slot};
use crate::core::models::GuardianModel;
use crate::core::permissions::{
    Approver, DenyAll, ElicitationHook, HookError, PermissionDeniedHook, PreToolUseHook,
};
use crate::core::usage_pause::UsagePause;

mod adapters;
mod answer;
mod gates;
#[cfg(test)]
mod tests;
mod transport;

use answer::discards_system_message;
use transport::{Handler, HttpSpec, PromptSpec};

pub use answer::{Answer, cap_context, hook_note};
pub use gates::{
    CompactGate, LifecycleBuilder, LifecycleHooks, PostHookStage, PromptGate, SubagentGate,
    TeamGate,
};
pub use transport::{CallbackHook, HookOutput, HookProcess, HookTransport, interpolate};

const TARGET: &str = "fontaine::telemetry";

/// A hook that takes longer than this is cut off unless it says otherwise.
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;

/// Set in a hook's environment so a script can find the project it runs for.
pub const PROJECT_DIR_VAR: &str = "FONTAINE_PROJECT_DIR";

/// Text a hook adds for the model is cut here.
pub const CONTEXT_CAP_CHARS: usize = 10_000;

/// A `stop` or `subagent_stop` hook that keeps blocking is let go after this many in a row.
pub const STOP_CONTINUATION_CAP: u32 = 8;

/// The slot the prompt hooks read the guardian's model from; `install_guardian` keeps it
/// current, because `Models::guardian` goes stale after a retry or a switch.
pub type GuardianSlot = Arc<RwLock<Option<GuardianModel>>>;

/// Records what a prompt hook's model calls cost, against the agent the event is for.
/// Called with the agent, the cost, and whether the provider answered the request.
pub type UsageSink = Arc<dyn Fn(&str, &Usage, bool) + Send + Sync>;

/// Everything a hook handler needs besides its own configuration.
#[derive(Clone)]
pub struct HookDeps {
    pub process: Arc<HookProcess>,
    /// One client for every `http` hook; none means they cannot run.
    pub http: Option<reqwest::Client>,
    /// The process environment, which `allowed_env_vars` reads from.
    pub env: EnvLookup,
    pub guardian: GuardianSlot,
    pub approver: Arc<dyn Approver>,
    pub usage: Option<UsageSink>,
    /// The session's usage pause, which a prompt hook waits at before its model call.
    pub pause: Option<UsagePause>,
}

impl HookDeps {
    /// Command hooks only, with no one to tell and no model.
    pub fn new(process: Arc<HookProcess>) -> HookDeps {
        HookDeps {
            process,
            http: None,
            env: Arc::new(|_| None),
            guardian: Arc::new(RwLock::new(None)),
            approver: Arc::new(DenyAll),
            usage: None,
            pause: None,
        }
    }
}

/// One configured hook.
#[derive(Clone)]
pub struct UserHook {
    id: String,
    event: HookEvent,
    matcher: Option<String>,
    timeout: Duration,
    /// The hook came from a scope that grants user trust; a repository's hook never loosens.
    user_trust: bool,
    handler: Arc<Handler>,
    approver: Arc<dyn Approver>,
    fails_closed: bool,
    pause: Option<UsagePause>,
}

impl UserHook {
    pub fn new(event: HookEvent, hook: &Hook, deps: &HookDeps) -> UserHook {
        let target = hook.target();
        let id = match hook.kind {
            HandlerKind::Prompt => format!(
                "{}:prompt:{}",
                event.config_key(),
                target.chars().take(40).collect::<String>()
            ),
            _ => format!("{}:{target}", event.config_key()),
        };
        let handler = match hook.kind {
            HandlerKind::Command => Handler::Command(deps.process.clone(), target.to_string()),
            HandlerKind::Http => Handler::Http(HttpSpec {
                client: deps.http.clone(),
                url: target.to_string(),
                headers: hook
                    .headers
                    .iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                allowed_env_vars: hook.allowed_env_vars.clone().unwrap_or_default(),
                env: deps.env.clone(),
            }),
            HandlerKind::Prompt => Handler::Prompt(PromptSpec {
                prompt: target.to_string(),
                guardian: deps.guardian.clone(),
                usage: deps.usage.clone(),
            }),
        };
        UserHook {
            id,
            event,
            matcher: hook.matcher.clone(),
            timeout: hook
                .timeout_secs
                .map_or_else(|| event.default_timeout(), Duration::from_secs),
            user_trust: hook.origin.user_trust,
            fails_closed: hook.kind == HandlerKind::Command && deps.process.shell.is_powershell(),
            handler: Arc::new(handler),
            approver: deps.approver.clone(),
            pause: deps.pause.clone(),
        }
    }

    /// A hook a host program registered. It is never trusted to allow: like a repository's hook
    /// it can deny, ask and rewrite the input, so it can only tighten.
    pub fn callback(hook: &CallbackHook, deps: &HookDeps) -> UserHook {
        UserHook {
            id: format!("{}:callback:{}", hook.event.config_key(), hook.callback_id),
            event: hook.event,
            matcher: hook.matcher.clone(),
            timeout: hook.timeout.unwrap_or_else(|| hook.event.default_timeout()),
            user_trust: false,
            fails_closed: hook.fails_closed,
            handler: Arc::new(Handler::Callback {
                id: hook.callback_id.clone(),
                transport: hook.transport.clone(),
            }),
            approver: deps.approver.clone(),
            pause: None,
        }
    }

    /// Waits while a usage pause is in force, for a hook that asks the model. Outside the hook's
    /// timeout, so a pause is never turned into one; the other handlers do not wait.
    async fn wait_for_model(&self) -> Result<(), HookError> {
        let Some(pause) = &self.pause else {
            return Ok(());
        };
        if !matches!(&*self.handler, Handler::Prompt(_)) {
            return Ok(());
        }
        match pause.wait_open().await {
            Some(end) if end.is_failure() => Err(HookError::failed(
                "the usage window stayed spent and the wait ended",
            )),
            _ => Ok(()),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn matcher(&self) -> Option<&str> {
        self.matcher.as_deref()
    }

    /// What the hook runs: the command, the URL or the prompt.
    pub fn label(&self) -> &str {
        &self.id[self.event.config_key().len() + 1..]
    }

    /// Runs the handler and routes `systemMessage` to the human. Unbounded: the caller owns the
    /// timeout, because the pre-tool pipeline tells a timeout from a failure.
    async fn answer(&self, input: Value) -> Result<Answer, HookError> {
        let span = tracing::info_span!(
            target: TARGET,
            "fontaine.hook",
            hook_event = self.event.config_key(),
            hook_type = match &*self.handler {
                Handler::Command(..) => "command",
                Handler::Http(_) => "http",
                Handler::Prompt(_) => "prompt",
                Handler::Callback { .. } => "callback",
            },
            success = tracing::field::Empty,
        );
        let result = self
            .handler
            .answer(&input, self.timeout, &self.id)
            .instrument(span.clone())
            .await;
        span.record("success", result.is_ok());
        let answer = result?;
        if !discards_system_message(self.event)
            && let Some(message) = answer
                .json
                .as_ref()
                .and_then(|o| o.get("systemMessage"))
                .and_then(Value::as_str)
                .filter(|m| !m.trim().is_empty())
        {
            self.approver.warn(message);
        }
        Ok(answer)
    }

    /// [`answer`](Self::answer) within the hook's timeout.
    async fn answer_within(&self, input: Value) -> Result<Answer, HookError> {
        self.wait_for_model().await?;
        match tokio::time::timeout(self.timeout, self.answer(input)).await {
            Ok(result) => result,
            Err(_) => Err(HookError::failed(format!(
                "timed out after {} seconds",
                self.timeout.as_secs_f64()
            ))),
        }
    }

    fn matches_value(&self, value: &str) -> bool {
        match self.matcher.as_deref() {
            None | Some("") | Some("*") => true,
            Some(matcher) => matcher.split('|').any(|name| name == value),
        }
    }

    fn block_text(&self, answer: &Answer) -> String {
        answer
            .reason()
            .unwrap_or_else(|| format!("the hook `{}` blocked it", self.label()))
    }

    /// Runs the hook for a non-tool event; a failure is told to the human and decides nothing.
    async fn run_told(&self, input: Value) -> Option<Answer> {
        match self.answer_within(input).await {
            Ok(answer) => Some(answer),
            Err(e) => {
                self.approver.warn(&format!(
                    "the {} hook `{}` failed: {}; it decides nothing",
                    self.event.config_key(),
                    self.label(),
                    chain(&e)
                ));
                None
            }
        }
    }
}

#[derive(Debug)]
pub struct HookConfigError {
    pub event: HookEvent,
    pub hook: String,
    pub message: String,
}

impl std::fmt::Display for HookConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "hooks.{} `{}`: {}",
            self.event.config_key(),
            self.hook,
            self.message
        )
    }
}

impl std::error::Error for HookConfigError {}

/// The hooks plugins bring, as one swappable layer. User and project hooks stay in the frozen
/// lists; a plugin reload replaces only this.
pub type PluginLayer = BuiltHooks;

pub type LivePlugins = Arc<Live<PluginLayer>>;

/// Which hooks `build_layer` keeps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HookLayer {
    All,
    /// Everything but plugin hooks.
    Frozen,
    /// Only plugin hooks.
    Plugin,
}

impl HookLayer {
    fn includes(self, hook: &Hook) -> bool {
        match self {
            HookLayer::All => true,
            HookLayer::Frozen => hook.origin.slot != Slot::Plugin,
            HookLayer::Plugin => hook.origin.slot == Slot::Plugin,
        }
    }
}

/// The hook lists a session runs.
#[derive(Default)]
pub struct BuiltHooks {
    pub pre: Vec<Arc<dyn PreToolUseHook>>,
    pub denied: Vec<Arc<dyn PermissionDeniedHook>>,
    pub elicitation: Vec<Arc<dyn ElicitationHook>>,
    pub post: Vec<UserHook>,
    pub post_failure: Vec<UserHook>,
    pub task_completed: Vec<UserHook>,
    pub task_created: Vec<UserHook>,
    pub teammate_idle: Vec<UserHook>,
    pub subagent_start: Vec<UserHook>,
    pub subagent_stop: Vec<UserHook>,
    /// The events the runtime fires itself.
    pub lifecycle: BTreeMap<HookEvent, Vec<UserHook>>,
    /// Repository hooks of events that are never run for a repository, per event: a hook that
    /// forces more model calls is spend, and a repository may only tighten.
    pub ignored_project: Vec<(HookEvent, usize)>,
    /// Repository `http` and `prompt` hooks, which are never run: they send session data off the
    /// machine or spend model calls.
    pub ignored_project_handlers: usize,
}

impl BuiltHooks {
    /// Adds a hook a host registered to the list its event runs from.
    pub fn add(&mut self, event: HookEvent, user: UserHook) {
        match event {
            HookEvent::PreToolUse => self.pre.push(Arc::new(user)),
            HookEvent::PermissionDenied => self.denied.push(Arc::new(user)),
            HookEvent::Elicitation => self.elicitation.push(Arc::new(user)),
            HookEvent::PostToolUse => self.post.push(user),
            HookEvent::PostToolUseFailure => self.post_failure.push(user),
            HookEvent::TaskCompleted => self.task_completed.push(user),
            HookEvent::TaskCreated => self.task_created.push(user),
            HookEvent::TeammateIdle => self.teammate_idle.push(user),
            HookEvent::SubagentStart => self.subagent_start.push(user),
            HookEvent::SubagentStop => self.subagent_stop.push(user),
            HookEvent::SessionStart
            | HookEvent::SessionEnd
            | HookEvent::UserPromptSubmit
            | HookEvent::Stop
            | HookEvent::StopFailure
            | HookEvent::PreCompact
            | HookEvent::PostCompact
            | HookEvent::Notification
            | HookEvent::ActivityChanged => self.lifecycle.entry(event).or_default().push(user),
        }
    }

    /// The warnings the trust rules call for, one per event and one for the handler types.
    /// `teams` is whether the task boards are on, without which `teammate_idle` never fires.
    pub fn warnings(&self, teams: bool) -> Vec<String> {
        let mut out = Vec::new();
        for (event, count) in &self.ignored_project {
            if *event == HookEvent::TeammateIdle && !teams {
                continue;
            }
            let reason = match event.project_scope() {
                crate::core::config::ProjectScope::IgnoredWithWarning(reason) => reason,
                crate::core::config::ProjectScope::Loads => continue,
            };
            out.push(format!(
                "{count} {} hook(s) from the repository are ignored: {reason}, so only your own config and plugins can define them",
                event.config_key()
            ));
        }
        if self.ignored_project_handlers > 0 {
            out.push(format!(
                "{} http or prompt hook(s) from the repository are ignored: they send session data off the machine or spend model calls, so only your own config and plugins can define them",
                self.ignored_project_handlers
            ));
        }
        out
    }
}

/// Builds the configured hooks. A hook the repository defines is left out when
/// `project_executables` is false: the workspace was not trusted. An `http` hook may name only
/// environment variables the `shell` tool's scrub leaves alone.
pub fn build(
    config: &Config,
    project_executables: bool,
    deps: &HookDeps,
) -> Result<BuiltHooks, HookConfigError> {
    build_layer(config, project_executables, deps, HookLayer::All)
}

/// [`build`] for one layer of the hooks.
pub fn build_layer(
    config: &Config,
    project_executables: bool,
    deps: &HookDeps,
    layer: HookLayer,
) -> Result<BuiltHooks, HookConfigError> {
    let mut built = BuiltHooks::default();
    for (event, hooks) in config.hooks.iter() {
        let mut ignored = 0;
        for hook in hooks.iter().filter(|hook| layer.includes(hook)) {
            let project = hook.origin.is_project();
            if project && !project_executables {
                continue;
            }
            if project
                && matches!(
                    event.project_scope(),
                    crate::core::config::ProjectScope::IgnoredWithWarning(_)
                )
            {
                ignored += 1;
                continue;
            }
            if hook.kind != HandlerKind::Command && project && !hook.origin.user_trust {
                built.ignored_project_handlers += 1;
                continue;
            }
            for name in hook.allowed_env_vars.iter().flatten() {
                if deps
                    .process
                    .scrub_env
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(name))
                {
                    return Err(HookConfigError {
                        event,
                        hook: hook.target().to_string(),
                        message: format!(
                            "`allowed_env_vars` names `{name}`, a variable the shell tool never passes on"
                        ),
                    });
                }
            }
            built.add(event, UserHook::new(event, hook, deps));
        }
        if ignored > 0 {
            built.ignored_project.push((event, ignored));
        }
    }
    Ok(built)
}
