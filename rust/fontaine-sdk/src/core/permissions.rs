//! The permission pipeline: the one place that decides whether a tool call runs. Every wrapped
//! tool reaches it through the `ToolGate` trait. The order is the one in the design: user
//! pre-tool-use hooks, the deterministic floor (deny rules, ask rules, protected paths) in every
//! mode, then the read-only fast path, the shell pre-classifier, allow rules and
//! finally what the mode does with a call nobody pre-approved.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::tools::descriptor::is_shell_class;
use crate::tools::gate::{CallView, GateDecision, ToolGate};
use crate::tools::lock::lock;
use crate::tools::preclassify::Preclassifier;
use crate::tools::scope::{Scope, ScopeError, is_external_read, is_external_write};
use futures::future::BoxFuture;
use serde_json::Value;
use tracing::Instrument;

use crate::core::afk_report::AfkSource;
use crate::core::audit::args_digest;
use crate::core::config::PermissionMode;
use crate::core::gate::{AFK_STOPPED_MESSAGE, SessionState, UNREGISTERED_AGENT, permission_mode};
use crate::core::ledger::Record;
use crate::core::permission_rules::{CallContext, Rule, RuleSource};
use crate::core::preview::DiffPreview;
use crate::core::tier::Tier;
use crate::core::user_hooks::LivePlugins;

mod approver;
mod evaluate;
mod hooks;
mod prompt;
mod record;
mod screen;
mod targets;

pub use self::approver::{
    AfkApprover, Answer, ApprovalRequest, Approver, DenyAll, GuardianUnavailable, HumanChannel,
    Offers, PauseChoice, UnavailableChoice,
};
pub use self::hooks::{
    ElicitationEvent, ElicitationHook, GIT_BASH_FAIL_CLOSED, HookDecision, HookError,
    HookPermission, PermissionDeniedEvent, PermissionDeniedHook, PreToolUseEvent, PreToolUseHook,
    run_elicitation_hooks,
};
pub(crate) use self::record::record_decision;

#[cfg(test)]
use self::targets::root_holds_home;
#[cfg(test)]
use crate::guardian::{Adjudication, Decision as GuardianDecision, FailClosed};
#[cfg(test)]
use crate::tools::mcp::{ElicitReply, ElicitUrl};
#[cfg(test)]
use std::path::Path;

use self::evaluate::*;
use self::prompt::*;
use self::record::*;
use self::screen::*;

const TARGET: &str = "fontaine::telemetry";

pub struct PipelineParams {
    pub state: Arc<SessionState>,
    pub approver: Arc<dyn Approver>,
    /// Who answers a prompt; with `Absent`, every would-prompt outcome becomes a denial.
    pub human: HumanChannel,
    pub hooks: Vec<Arc<dyn PreToolUseHook>>,
    pub denied_hooks: Vec<Arc<dyn PermissionDeniedHook>>,
    /// The hooks plugins bring, consulted after `hooks` and `denied_hooks`; a reload swaps them.
    pub plugin_hooks: LivePlugins,
    /// `[shell_preclassifier] allow_extra`.
    pub allow_extra: Vec<String>,
    /// The user settings file "always allow" appends to.
    pub user_config: Option<PathBuf>,
}

pub struct PermissionPipeline {
    state: Arc<SessionState>,
    approver: Arc<dyn Approver>,
    human: HumanChannel,
    hooks: Vec<Arc<dyn PreToolUseHook>>,
    denied_hooks: Vec<Arc<dyn PermissionDeniedHook>>,
    plugin_hooks: LivePlugins,
    preclassifier: Preclassifier,
    user_config: Option<PathBuf>,
    /// The diff an approval prompt already built, by agent, so the allowed call does not read
    /// the file a second time. Calls run one at a time per agent.
    prompted: Mutex<HashMap<String, DiffPreview>>,
}

#[derive(Default)]
struct HookOutcome {
    deny: Option<(String, Option<String>)>,
    ask: Option<String>,
    /// The hook id, whether its matcher is narrow enough to act in `auto`, and the parsed
    /// matcher itself, revalidated against the normalized arguments before the allow takes
    /// effect.
    allow: Option<(String, bool, Option<Rule>)>,
    updated_input: Option<Value>,
    guardian_context: Vec<String>,
}

/// One call as the pipeline carries it from the first hook to the last record.
struct CallCtx<'a> {
    call: &'a CallView<'a>,
    /// The execution arguments every allow returns: the model's, a hook's rewrite, or an
    /// out-of-root read resolved once to its canonical absolute target.
    args: Value,
    /// Why out-of-root read arguments are unusable, when they are. Set after the floor has
    /// judged the call, they end in an immediate argument error: never a prompt, never the
    /// guardian.
    arg_error: Option<String>,
    tool_use_id: Option<String>,
    digest: String,
    original_digest: Option<String>,
    mode: PermissionMode,
    started: Instant,
    /// This is the second pass of a call whose host changed its input; the host may not change
    /// it again.
    redone: bool,
    /// What a host's answer left to do once its changed input has been judged again.
    again: Mutex<Option<Again>>,
}

/// A host's answer that changed the call: the call goes through the whole pipeline again with
/// `args`, and the session allows and the mode apply only if that pass allows it.
struct Again {
    args: Value,
    grants: Vec<Rule>,
    mode: Option<PermissionMode>,
}

/// What one pass of the pipeline came to.
enum Pass {
    Decided(GateDecision),
    Again(Again),
}

/// What the second pass keeps of the first.
struct Redo {
    original_digest: String,
}

impl PermissionPipeline {
    pub fn new(params: PipelineParams) -> PermissionPipeline {
        PermissionPipeline {
            preclassifier: Preclassifier::new(&params.allow_extra),
            state: params.state,
            approver: params.approver,
            human: params.human,
            hooks: params.hooks,
            denied_hooks: params.denied_hooks,
            plugin_hooks: params.plugin_hooks,
            user_config: params.user_config,
            prompted: Mutex::default(),
        }
    }

    pub fn state(&self) -> &Arc<SessionState> {
        &self.state
    }

    /// The mode this agent's calls are judged under right now. The root's is the session mode;
    /// a child's is the tighter of its own and its parent's, so a child is never looser than its
    /// parent and follows it on every call. `None` for an agent the tree no longer knows, which
    /// has no posture to judge it by.
    fn posture_of(&self, agent: &str) -> Option<PermissionMode> {
        if agent == crate::tools::gate::ROOT_AGENT {
            return Some(self.state.mode().rules());
        }
        let tree = self.state.agents();
        if !tree.lineage_intact(agent) {
            return None;
        }
        let posture = tree.posture(agent);
        Some(permission_mode(posture.mode))
    }

    fn workspace_view(&self) -> (PathBuf, Vec<String>) {
        let scope = self.state.scope();
        (
            scope.primary().to_path_buf(),
            scope
                .roots()
                .iter()
                .map(|root| root.display().to_string())
                .collect(),
        )
    }

    /// Why the agent type forbids a read-only shell command, judged on the file-tool calls
    /// the command stands for.
    fn restricted_read(
        &self,
        agent: &str,
        reads: &[(&'static str, Value)],
        scope: &Scope,
        home: Option<&std::path::Path>,
    ) -> Option<String> {
        reads.iter().find_map(|(tool, args)| {
            self.state.child_restriction(
                agent,
                &CallContext {
                    tool,
                    args,
                    scope,
                    home,
                },
            )
        })
    }

    /// The execution arguments of an out-of-root file call: the target resolved once,
    /// after the hooks, so an approval and the call it approves cannot drift to two
    /// spellings of one target and a symlink retargeted mid-decision cannot redirect the
    /// call. In-root calls and every other tool pass through unchanged; malformed or
    /// unresolvable external arguments become an argument error the floor still gets to
    /// precede.
    fn normalize_external(&self, tool: &str, judged: &Value) -> (Value, Option<String>) {
        let route = is_external_read(tool) || is_external_write(tool);
        if !route {
            return (judged.clone(), None);
        }
        let scope = self.state.scope();
        let unusable = |error: &ScopeError| match error {
            ScopeError::Unreadable(why) => Some(why.clone()),
            ScopeError::OutOfScope(_) => None,
        };
        let normalized = |scope: &Scope| match scope.locate(tool, judged) {
            Ok(_) => Ok(judged.clone()),
            Err(ScopeError::OutOfScope(_)) if is_external_read(tool) => {
                scope.external_read(tool, judged)
            }
            Err(ScopeError::OutOfScope(_)) => scope.external_write(tool, judged),
            Err(error @ ScopeError::Unreadable(_)) => Err(error),
        };
        match normalized(&scope) {
            Ok(args) => (args, None),
            Err(failed) => (judged.clone(), unusable(&failed)),
        }
    }

    async fn adjudicate(&self, call: CallView<'_>) -> GateDecision {
        let again = match self.adjudicate_pass(&call, None).await {
            Pass::Decided(decision) => return decision,
            Pass::Again(again) => again,
        };
        // The host's changed input is judged from the top, hooks included, so no stage is
        // skipped for it. The original digest stays on the record.
        let args = again.args.clone();
        let view = CallView {
            args: &args,
            ..call
        };
        let redo = Redo {
            original_digest: args_digest(call.args),
        };
        let decision = match self.adjudicate_pass(&view, Some(&redo)).await {
            Pass::Decided(decision) => decision,
            Pass::Again(_) => GateDecision::Deny {
                message: self.denied(call.tool, "the host changed the input twice"),
            },
        };
        if !matches!(decision, GateDecision::Allow { .. }) {
            return decision;
        }
        match self.apply_updates(again.mode, again.grants) {
            Ok(()) => decision,
            Err(why) => GateDecision::Deny {
                message: self.denied(call.tool, &why),
            },
        }
    }

    /// The session allows and the mode a host's answer asked for: the mode first, and a refusal
    /// of it applies nothing.
    fn apply_updates(&self, mode: Option<PermissionMode>, grants: Vec<Rule>) -> Result<(), String> {
        if let Some(mode) = mode {
            // Only the user's own flag, key press or paired device enters AFK mode; a host cannot.
            if mode == PermissionMode::Afk {
                return Err("a host cannot turn AFK mode on".to_string());
            }
            if let Err(refusal) = self.state.set_mode(mode, AfkSource::Sdk, None) {
                return Err(format!("the mode change was refused: {refusal}"));
            }
        }
        for rule in grants {
            self.state.append(Record::Grant {
                rule: rule.to_string(),
            });
            self.state.grant(rule, RuleSource::Session);
        }
        Ok(())
    }

    async fn adjudicate_pass(&self, call: &CallView<'_>, redo: Option<&Redo>) -> Pass {
        let started = Instant::now();
        let tool_use_id = self.state.current_call(call.agent);
        let Some(mode) = self.posture_of(call.agent) else {
            // Hooks and the guardian never see a caller nobody can identify.
            let cx = CallCtx {
                call,
                digest: args_digest(call.args),
                original_digest: None,
                args: call.args.clone(),
                arg_error: None,
                tool_use_id,
                mode: PermissionMode::DontAsk,
                started,
                redone: redo.is_some(),
                again: Mutex::new(None),
            };
            return Pass::Decided(
                self.deny(
                    &cx,
                    Tier::DenyRule,
                    Some("agent registry".to_string()),
                    self.refuse(call.tool, UNREGISTERED_AGENT),
                )
                .await,
            );
        };
        // A temperature stop denies every call of every agent, before the escape hatch and the
        // floor. It can only deny.
        if self.state.afk.snapshot().stopped.is_some() {
            let cx = CallCtx {
                call,
                digest: args_digest(call.args),
                original_digest: None,
                args: call.args.clone(),
                arg_error: None,
                tool_use_id,
                mode,
                started,
                redone: redo.is_some(),
                again: Mutex::new(None),
            };
            return Pass::Decided(
                self.deny(
                    &cx,
                    Tier::Afk,
                    Some("afk_stopped".to_string()),
                    Refusal {
                        message: AFK_STOPPED_MESSAGE.to_string(),
                        why: AFK_STOPPED_MESSAGE.to_string(),
                        converted: None,
                        fail_closed: None,
                    },
                )
                .await,
            );
        }
        // The interactive-only escape hatch: every root call runs before the floor and the
        // guardian. Children are never loosened by it, and no call from an unregistered agent
        // reaches it.
        if call.agent == crate::tools::gate::ROOT_AGENT && self.state.guardian_off() {
            // The call still executes the resolved form of an out-of-root file call, as
            // every allow does; nothing else of the pipeline runs.
            let scope = self.state.scope();
            let args = match scope.locate(call.tool, call.args) {
                Err(ScopeError::OutOfScope(_)) if is_external_read(call.tool) => scope
                    .external_read(call.tool, call.args)
                    .unwrap_or_else(|_| call.args.clone()),
                Err(ScopeError::OutOfScope(_)) if is_external_write(call.tool) => scope
                    .external_write(call.tool, call.args)
                    .unwrap_or_else(|_| call.args.clone()),
                _ => call.args.clone(),
            };
            let cx = CallCtx {
                call,
                digest: args_digest(&args),
                original_digest: None,
                args,
                arg_error: None,
                tool_use_id,
                mode,
                started,
                redone: redo.is_some(),
                again: Mutex::new(None),
            };
            return Pass::Decided(self.allow(
                &cx,
                Tier::GuardianOff,
                Some("guardian disabled".to_string()),
            ));
        }
        let hook = self.run_hooks(call, tool_use_id.as_deref(), mode).await;
        let judged = hook
            .updated_input
            .clone()
            .unwrap_or_else(|| call.args.clone());
        let (args, arg_error) = self.normalize_external(call.tool, &judged);
        let cx = CallCtx {
            call,
            digest: args_digest(&args),
            original_digest: redo
                .map(|redo| redo.original_digest.clone())
                .or_else(|| hook.updated_input.is_some().then(|| args_digest(call.args))),
            args,
            arg_error,
            tool_use_id,
            mode,
            started,
            redone: redo.is_some(),
            again: Mutex::new(None),
        };

        let decision = match self.evaluate(call, &judged, &cx, &hook, mode) {
            Verdict::Allow { tier, rule } => self.allow(&cx, tier, rule),
            Verdict::Deny {
                tier,
                rule,
                why,
                converted,
            } => {
                let refusal = Refusal {
                    converted,
                    ..self.refuse(call.tool, &why)
                };
                self.deny(&cx, tier, rule, refusal).await
            }
            Verdict::Prompt(prompt) => self.prompt_or_ask(&cx, prompt).await,
            Verdict::Guardian => self.guardian_branch(&cx, &hook).await,
        };
        // A host that changed the input left the new input here; the decision above is only
        // the placeholder deny that keeps a missed hand-off closed.
        let again = lock(&cx.again, "host re-judgement").take();
        match again {
            Some(again) => Pass::Again(again),
            None => Pass::Decided(decision),
        }
    }
}

fn text_number(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

/// `command` with the directory it starts in. A call that names none starts in the primary
/// root, and a tracked directory is written into the arguments before the call is judged, so
/// the directory is shown exactly when it is not the default.
fn with_cwd(args: &Value, command: &str) -> String {
    match args.get("cwd").and_then(Value::as_str) {
        Some(cwd) => format!("in {cwd}: {command}"),
        None => command.to_string(),
    }
}

/// The call as the human is shown it: the whole command, path or URL, never cut short.
pub fn summarize(tool: &str, args: &Value) -> String {
    summary_parts(tool, args).0
}

/// The summary line and the argument keys it already shows; `None` for the keys when the line is
/// the whole argument object.
fn summary_parts(tool: &str, args: &Value) -> (String, Option<Vec<&'static str>>) {
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    let line = match tool {
        tool if is_shell_class(tool) => text("command").map(|command| {
            let mut shown = vec!["command"];
            if text("cwd").is_some() {
                shown.push("cwd");
            }
            (with_cwd(args, command), Some(shown))
        }),
        "powershell" => text("command").map(|command| {
            let mut shown = vec!["command"];
            if text("cwd").is_some() {
                shown.push("cwd");
            }
            (with_cwd(args, command), Some(shown))
        }),
        "read" | "write" | "edit" | "notebook_edit" => {
            text("path").map(|path| (path.to_string(), Some(vec!["path"])))
        }
        "lsp" => text("path").map(|path| {
            let position = match (text_number(args, "line"), text_number(args, "character")) {
                (Some(line), Some(character)) => (format!(":{line}:{character}"), true),
                _ => (String::new(), false),
            };
            let mut shown = vec!["path"];
            if text("operation").is_some() {
                shown.push("operation");
            }
            if position.1 {
                shown.extend(["line", "character"]);
            }
            (
                format!(
                    "{} {path}{}",
                    text("operation").unwrap_or("lsp"),
                    position.0
                ),
                Some(shown),
            )
        }),
        "webfetch" => text("url").map(|url| (url.to_string(), Some(vec!["url"]))),
        "websearch" => text("query").map(|query| (query.to_string(), Some(vec!["query"]))),
        // The human approves what will be sent: the recipients and the subject are on the line,
        // and cc, bcc, body and html stay in the argument rows below it.
        "send_email" => args
            .get("to")
            .and_then(Value::as_array)
            .map(|to| {
                to.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .filter(|to| !to.is_empty())
            .map(|to| {
                let mut shown = vec!["to"];
                let mut line = format!("to {to}");
                if let Some(subject) = text("subject") {
                    shown.push("subject");
                    line.push_str(&format!(" — \"{subject}\""));
                }
                (line, Some(shown))
            }),
        "memory" => {
            text("topic").map(|topic| (format!("memory note: {topic}"), Some(vec!["topic"])))
        }
        "glob" | "grep" => text("pattern").map(|pattern| {
            let mut shown = vec!["pattern"];
            let line = match text("path") {
                Some(path) => {
                    shown.push("path");
                    format!("{pattern} in {path}")
                }
                None => pattern.to_string(),
            };
            (line, Some(shown))
        }),
        "ls" => Some(match text("path") {
            Some(path) => (path.to_string(), Some(vec!["path"])),
            None => (".".to_string(), Some(Vec::new())),
        }),
        "advisor" => {
            text("question").map(|question| (question.to_string(), Some(vec!["question"])))
        }
        "ask_user_question" => {
            let headers: Vec<&str> = args
                .get("questions")
                .and_then(Value::as_array)
                .map(|questions| {
                    questions
                        .iter()
                        .filter_map(|q| q.get("header").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            (!headers.is_empty()).then(|| (headers.join(", "), Some(vec!["questions"])))
        }
        _ => None,
    };
    line.unwrap_or_else(|| (args.to_string(), None))
}

/// `args` as `key: value` rows for the keys the summary line does not show; empty when it shows
/// them all.
pub fn other_args(tool: &str, args: &Value) -> String {
    match summary_parts(tool, args).1 {
        Some(shown) => crate::core::preview::arg_rows(args, &shown),
        None => String::new(),
    }
}

impl ToolGate for PermissionPipeline {
    fn check<'a>(&'a self, call: CallView<'a>) -> BoxFuture<'a, GateDecision> {
        let span = tracing::info_span!(
            target: TARGET,
            "fontaine.permission",
            tool_name = self.state.telemetry_tool_name(call.tool),
            permission_mode = self
                .posture_of(call.agent)
                .unwrap_or(PermissionMode::DontAsk)
                .as_str(),
            tier = tracing::field::Empty,
            decision = tracing::field::Empty,
        );
        let (tool, agent) = (call.tool, call.agent);
        Box::pin(async move {
            // A prompt cut short by an interrupt drops this future before `publish_preview`
            // clears the entry, and it must not outlive its call.
            lock(&self.prompted, "prompted previews").remove(agent);
            let decision = self.adjudicate(call).instrument(span).await;
            self.publish_preview(tool, agent, &decision).await;
            decision
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::registry::AgentTypes;
    use crate::agents::tree::{AgentTree, Limits};
    use crate::core::audit::AuditLog;
    use crate::core::config::PermissionMode;
    use crate::core::gate::{StateParams, no_guardian};
    use crate::core::ledger::Ledger;
    use crate::tools::live::Live;
    use crate::tools::scope::Scope;
    use serde_json::json;
    use std::sync::Mutex as StdMutex;

    #[test]
    fn every_denial_ends_with_the_sentence_that_accepts_a_route_it_names() {
        const ACCEPTS: &str = "If the denial itself names a call that is allowed instead, make that call: it is not another route to the denied effect.";
        for no_human in [None, Some(NoHuman::Headless), Some(NoHuman::Afk)] {
            let text = denied_text("shell", "it needs the user's approval", no_human);
            assert!(text.ends_with(ACCEPTS), "{text}");
        }
    }

    fn adjudicated(
        decision: GuardianDecision,
        hard_deny: bool,
        fail_closed: Option<FailClosed>,
    ) -> Adjudication {
        Adjudication {
            decision,
            rule: crate::guardian::AuditLabel::Model(crate::guardian::RuleLabel::GitDestructive),
            explanation: "x".into(),
            confidence: Some(0.9),
            instead: None,
            hard_deny,
            fail_closed,
            cache_hit: false,
            latency_ms: 0,
            model: "m/m".into(),
            profile: Default::default(),
            usage: Default::default(),
            transport: None,
            cause: None,
        }
    }

    #[test]
    fn only_a_soft_real_deny_with_a_human_present_is_put_to_the_user() {
        let deny = |hard, fc| adjudicated(GuardianDecision::Deny, hard, fc);
        assert!(deny_asks(&deny(false, None), false, None));
        assert!(!deny_asks(&deny(true, None), false, None));
        assert!(!deny_asks(&deny(false, None), true, None));
        for kind in [
            FailClosed::Error,
            FailClosed::Timeout,
            FailClosed::Unparseable,
            FailClosed::LowConfidence,
            FailClosed::Unavailable,
            FailClosed::NotSignedIn,
            FailClosed::UsagePauseEnded,
        ] {
            assert!(
                !deny_asks(&deny(false, Some(kind)), false, None),
                "{kind:?}"
            );
        }
        for no_human in [NoHuman::Afk, NoHuman::Headless] {
            assert!(!deny_asks(&deny(false, None), false, Some(no_human)));
        }
        for decision in [GuardianDecision::Allow, GuardianDecision::Escalate] {
            assert!(!deny_asks(&adjudicated(decision, false, None), false, None));
        }
    }

    /// Records the URL elicitations it is shown and accepts them.
    struct Recording {
        asked: StdMutex<usize>,
    }

    impl Approver for Recording {
        fn approve<'a>(&'a self, _request: ApprovalRequest) -> BoxFuture<'a, Answer> {
            Box::pin(async { Answer::Deny { feedback: None } })
        }

        fn elicit_url<'a>(&'a self, _request: ElicitUrl) -> BoxFuture<'a, ElicitReply> {
            *self.asked.lock().unwrap() += 1;
            Box::pin(async { ElicitReply::Accept(serde_json::Map::default()) })
        }
    }

    fn state_in(dir: &std::path::Path, mode: PermissionMode) -> Arc<SessionState> {
        let mode = crate::core::gate::mode_cell(mode);
        let agents = Arc::new(
            AgentTree::builder(Limits::default(), 1)
                .root_mode(crate::core::gate::root_mode_source(&mode))
                .root_tools(|| {
                    crate::tools::descriptor::names()
                        .map(String::from)
                        .collect()
                })
                .build(),
        );
        Arc::new(SessionState::new(StateParams {
            session_id: "test".into(),
            mode,
            scope: Arc::new(Scope::new(dir.to_path_buf(), [])),
            deny: Vec::new(),
            ask: Vec::new(),
            allow: Vec::new(),
            ledger: Arc::new(Ledger::create(dir).unwrap()),
            audit: Arc::new(AuditLog::create(dir, "test").unwrap()),
            approver: Arc::new(DenyAll),
            home: None,
            protected_dirs: Vec::new(),
            scratch: None,
            memory_root: None,
            guardian: no_guardian(),
            auto: crate::core::gate::AutoContext::default(),
            agents: agents.clone(),
            agent_types: Arc::new(Live::new(AgentTypes::builtin())),
            reveal_mcp_names: true,
            auto_edits: Default::default(),
            effort: None,
            retry: crate::core::retry::RetryPolicy::default(),
        }))
    }

    fn url_request() -> ElicitUrl {
        ElicitUrl {
            server: "srv".into(),
            id: String::new(),
            message: "Sign in".into(),
            url: "https://example.com".into(),
        }
    }

    #[tokio::test]
    async fn the_default_elicit_url_cancels() {
        let reply = DenyAll.elicit_url(url_request()).await;
        assert_eq!(reply, ElicitReply::Cancel);
    }

    #[tokio::test]
    async fn afk_cancels_a_url_elicitation_without_asking() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_in(dir.path(), PermissionMode::Afk);
        let recording = Arc::new(Recording {
            asked: StdMutex::new(0),
        });
        let afk = AfkApprover::new(recording.clone(), state);
        let reply = afk.elicit_url(url_request()).await;
        assert_eq!(reply, ElicitReply::Cancel);
        assert_eq!(*recording.asked.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn an_attended_session_forwards_a_url_elicitation() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_in(dir.path(), PermissionMode::Manual);
        let recording = Arc::new(Recording {
            asked: StdMutex::new(0),
        });
        let afk = AfkApprover::new(recording.clone(), state);
        let reply = afk.elicit_url(url_request()).await;
        assert_eq!(reply, ElicitReply::Accept(serde_json::Map::default()));
        assert_eq!(*recording.asked.lock().unwrap(), 1);
    }

    #[test]
    fn a_root_that_holds_the_home_directory_is_refused() {
        let home = Path::new("/home/me");
        for root in ["/home/me", "/home", "/"] {
            assert!(root_holds_home(Path::new(root), home), "{root}");
        }
        for root in ["/home/me/project", "/home/other", "/srv/work"] {
            assert!(!root_holds_home(Path::new(root), home), "{root}");
        }
    }

    #[test]
    fn the_summary_line_text_is_unchanged_for_every_arm() {
        let q = |header: &str| json!({"header": header, "question": "body"});
        assert_eq!(summarize("shell", &json!({"command": "ls"})), "ls");
        assert_eq!(
            summarize("shell", &json!({"command": "ls", "cwd": "/w"})),
            "in /w: ls"
        );
        assert_eq!(
            summarize("bash", &json!({"command": "ls"})),
            "{\"command\":\"ls\"}"
        );
        assert_eq!(
            summarize("powershell", &json!({"command": "dir", "cwd": "C:/w"})),
            "in C:/w: dir"
        );
        for tool in ["read", "write", "edit", "notebook_edit"] {
            assert_eq!(summarize(tool, &json!({"path": "a.rs"})), "a.rs");
        }
        assert_eq!(
            summarize(
                "lsp",
                &json!({"path": "a.rs", "operation": "hover", "line": 3, "character": 4})
            ),
            "hover a.rs:3:4"
        );
        assert_eq!(summarize("lsp", &json!({"path": "a.rs"})), "lsp a.rs");
        assert_eq!(
            summarize("lsp", &json!({"path": "a.rs", "line": 3})),
            "lsp a.rs"
        );
        assert_eq!(
            summarize("webfetch", &json!({"url": "https://a"})),
            "https://a"
        );
        assert_eq!(summarize("websearch", &json!({"query": "q"})), "q");
        assert_eq!(
            summarize(
                "send_email",
                &json!({"to": ["alice@example.com", "bob@example.com"], "subject": "Q3 report", "body": "hi"})
            ),
            "to alice@example.com, bob@example.com — \"Q3 report\""
        );
        assert_eq!(
            summarize("memory", &json!({"topic": "T", "content": "c"})),
            "memory note: T"
        );
        for tool in ["glob", "grep"] {
            assert_eq!(
                summarize(tool, &json!({"pattern": "p", "path": "/d"})),
                "p in /d"
            );
            assert_eq!(summarize(tool, &json!({"pattern": "p"})), "p");
        }
        assert_eq!(summarize("ls", &json!({"path": "/d"})), "/d");
        assert_eq!(summarize("ls", &json!({})), ".");
        assert_eq!(summarize("ls", &json!({"path": 3})), ".");
        assert_eq!(summarize("advisor", &json!({"question": "q"})), "q");
        assert_eq!(
            summarize("ask_user_question", &json!({"questions": [q("A"), q("B")]})),
            "A, B"
        );
        let headerless = json!({"questions": [{"question": "no header"}]});
        assert_eq!(
            summarize("ask_user_question", &headerless),
            headerless.to_string()
        );
        let fallback = json!({"x": 1});
        assert_eq!(summarize("mcp_tool", &fallback), fallback.to_string());
        assert_eq!(summarize("read", &json!({})), "{}");
    }

    #[test]
    fn other_args_excludes_exactly_the_keys_the_summary_shows() {
        assert_eq!(
            other_args(
                "shell",
                &json!({"command": "ls", "cwd": "/w", "timeout_secs": 300})
            ),
            "timeout_secs: 300"
        );
        // A non-string `cwd` is not printed in the summary, so its row stays.
        assert_eq!(
            other_args("shell", &json!({"command": "ls", "cwd": 3})),
            "cwd: 3"
        );
        assert_eq!(
            other_args("read", &json!({"path": "a", "offset": 5})),
            "offset: 5"
        );
        assert_eq!(
            other_args(
                "lsp",
                &json!({"path": "a", "operation": "hover", "line": 1, "character": 2, "extra": true})
            ),
            "extra: true"
        );
        // A lone `line` is not printed, so its row stays; a non-string operation is not printed.
        assert_eq!(
            other_args(
                "lsp",
                &json!({"path": "a", "operation": "hover", "line": 3})
            ),
            "line: 3"
        );
        assert_eq!(
            other_args(
                "lsp",
                &json!({"path": "a", "operation": 5, "line": 1, "character": 2})
            ),
            "operation: 5"
        );
        assert_eq!(
            other_args("webfetch", &json!({"url": "u", "headers": {}})),
            "headers: {}"
        );
        assert_eq!(
            other_args("websearch", &json!({"query": "q", "limit": 5})),
            "limit: 5"
        );
        assert_eq!(
            other_args("memory", &json!({"topic": "T", "content": "c"})),
            "content: c"
        );
        for tool in ["glob", "grep"] {
            assert_eq!(other_args(tool, &json!({"pattern": "p", "path": "/d"})), "");
            assert_eq!(
                other_args(tool, &json!({"pattern": "p", "path": 9})),
                "path: 9"
            );
            assert_eq!(other_args(tool, &json!({"pattern": "p"})), "");
        }
        assert_eq!(
            other_args("ls", &json!({"path": "/d", "depth": 1})),
            "depth: 1"
        );
        assert_eq!(
            other_args("ls", &json!({"path": 9, "depth": 1})),
            "path: 9\ndepth: 1"
        );
        assert_eq!(other_args("ls", &json!({})), "");
        assert_eq!(
            other_args("advisor", &json!({"question": "q", "context": "c"})),
            "context: c"
        );
        assert_eq!(
            other_args(
                "ask_user_question",
                &json!({"questions": [{"header": "A", "question": "body"}]})
            ),
            ""
        );
        // The header-less question falls back to the whole argument JSON, so nothing is hidden.
        assert_eq!(
            other_args(
                "ask_user_question",
                &json!({"questions": [{"question": "no header"}]})
            ),
            ""
        );
        assert_eq!(other_args("mcp_tool", &json!({"x": 1})), "");
        assert_eq!(other_args("read", &json!({"path": 3, "x": 1})), "");
        assert_eq!(other_args("shell", &json!({"x": 1})), "");
    }
}
