use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::tools::error_chain::chain;
use crate::tools::gate::CallView;
use crate::tools::mcp::ElicitReply;
use futures::future::BoxFuture;
use serde_json::Value;

use crate::core::config::PermissionMode;
use crate::core::permission_rules::{
    CallContext, Posture, is_broad_code_execution, matches, parse_rule,
};
use crate::core::tier::Tier;
use crate::core::user_hooks::LivePlugins;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookPermission {
    Deny,
    Ask,
    Allow,
}

/// What one `pre_tool_use` hook answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookDecision {
    pub permission: Option<HookPermission>,
    /// Replaces the call's arguments; every later step judges the rewritten call.
    pub updated_input: Option<Value>,
    pub reason: Option<String>,
    /// A note for the guardian, shown to it inside an untrusted block.
    pub guardian_context: Option<String>,
}

/// What a fail-closed hook's failure turns into: a denial that says why.
fn fail_closed_denial(reason: String) -> HookDecision {
    HookDecision {
        permission: Some(HookPermission::Deny),
        reason: Some(reason),
        ..HookDecision::default()
    }
}

/// The words of a PowerShell command hook's fail-closed denial.
pub const GIT_BASH_FAIL_CLOSED: &str = "blocking because Git Bash was not found, so only exit code 0 or 2 counts as this hook's verdict";

#[derive(Debug)]
pub enum HookError {
    Failed {
        context: String,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
    Malformed {
        context: String,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
}

impl HookError {
    pub fn failed(context: impl Into<String>) -> Self {
        HookError::Failed {
            context: context.into(),
            source: None,
        }
    }

    pub fn failed_by(
        context: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        HookError::Failed {
            context: context.into(),
            source: Some(Box::new(source)),
        }
    }

    pub fn malformed(context: impl Into<String>) -> Self {
        HookError::Malformed {
            context: context.into(),
            source: None,
        }
    }

    pub fn malformed_by(
        context: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        HookError::Malformed {
            context: context.into(),
            source: Some(Box::new(source)),
        }
    }
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HookError::Failed { context, .. } | HookError::Malformed { context, .. } => {
                f.write_str(context)
            }
        }
    }
}

impl std::error::Error for HookError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HookError::Failed { source, .. } | HookError::Malformed { source, .. } => source
                .as_deref()
                .map(|e| e as &(dyn std::error::Error + 'static)),
        }
    }
}

pub struct PreToolUseEvent<'a> {
    pub tool: &'a str,
    pub args: &'a Value,
    pub agent: &'a str,
    pub tool_use_id: Option<&'a str>,
    pub session_id: &'a str,
    /// The primary workspace root.
    pub cwd: &'a Path,
    /// The agent's permission mode in force for this call, by its settings name.
    pub permission_mode: &'a str,
    pub workspace_roots: &'a [String],
}

/// The slot for user `pre_tool_use` hooks. A hook that errors, times out or answers something
/// unreadable contributes no decision; it never loosens anything. The exception is a hook that
/// [fails closed](PreToolUseHook::fails_closed): its failure or timeout denies the call.
pub trait PreToolUseHook: Send + Sync {
    fn id(&self) -> String;

    /// The matcher the hook is configured with, in the permission-rule grammar. A hook `allow`
    /// skips the guardian in `auto` only when this is a narrow rule; a hook that names none, or
    /// a broad one, is suspended there like a broad allow rule.
    fn matcher(&self) -> Option<String> {
        None
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(30)
    }

    /// Whether this hook's `allow` counts. A hook the repository defines can tighten a call
    /// but never approve one.
    fn can_allow(&self) -> bool {
        true
    }

    /// Whether a run that fails or times out denies the call instead of deciding nothing. It
    /// only tightens: output that cannot be read still decides nothing.
    fn fails_closed(&self) -> bool {
        false
    }

    /// Why a [fail-closed](PreToolUseHook::fails_closed) hook's failure denied the call.
    fn fail_closed_reason(&self, failure: &str) -> String {
        format!("{GIT_BASH_FAIL_CLOSED} ({failure})")
    }

    /// Waits for whatever the hook needs before its run starts, outside its timeout: a hook that
    /// asks a model waits out a usage pause here. An `Err` is the hook failing.
    fn gate<'a>(&'a self) -> BoxFuture<'a, Result<(), HookError>> {
        Box::pin(async { Ok(()) })
    }

    fn run<'a>(
        &'a self,
        event: PreToolUseEvent<'a>,
    ) -> BoxFuture<'a, Result<HookDecision, HookError>>;
}

/// What the pipeline tells a `permission_denied` hook.
pub struct PermissionDeniedEvent<'a> {
    pub tool: &'a str,
    pub args: &'a Value,
    pub agent: &'a str,
    pub tool_use_id: Option<&'a str>,
    pub session_id: &'a str,
    pub cwd: &'a Path,
    pub permission_mode: &'a str,
    pub workspace_roots: &'a [String],
    pub tier: Tier,
    pub reason: &'a str,
}

/// The slot for user `permission_denied` hooks. The answer can only say the agent may retry
/// the call; the floor and the guardian are not consulted differently because of it.
pub trait PermissionDeniedHook: Send + Sync {
    fn id(&self) -> String;

    fn matcher(&self) -> Option<String> {
        None
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(30)
    }

    /// Whether its `retry` counts. A hook the repository defines never loosens a decision.
    fn can_retry(&self) -> bool {
        true
    }

    /// As [`PreToolUseHook::gate`].
    fn gate<'a>(&'a self) -> BoxFuture<'a, Result<(), HookError>> {
        Box::pin(async { Ok(()) })
    }

    /// `Ok(true)` when the hook says the agent may retry exactly this call.
    fn run<'a>(
        &'a self,
        event: PermissionDeniedEvent<'a>,
    ) -> BoxFuture<'a, Result<bool, HookError>>;
}

/// What the pipeline tells an `elicitation` hook about an MCP server's request for input.
#[derive(Clone, Copy)]
pub struct ElicitationEvent<'a> {
    pub server: &'a str,
    /// "form" or "url".
    pub mode: &'a str,
    /// Untrusted text from the server.
    pub message: &'a str,
    pub url: Option<&'a str>,
    pub elicitation_id: &'a str,
    pub requested_schema: Option<&'a Value>,
    pub session_id: &'a str,
    pub cwd: &'a Path,
    pub permission_mode: &'a str,
    pub workspace_roots: &'a [String],
}

/// The slot for `elicitation` hooks. A hook that errors, times out or answers something
/// unreadable contributes no verdict, so the request falls through to the dialog or the
/// unattended `cancel`.
pub trait ElicitationHook: Send + Sync {
    fn id(&self) -> String;

    /// The MCP server names the hook is configured for, `|`-separated.
    fn matcher(&self) -> Option<String> {
        None
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(30)
    }

    /// Whether this hook's `accept` counts. A hook the repository defines can tighten a
    /// request but never answer for the person.
    fn can_accept(&self) -> bool {
        true
    }

    /// As [`PreToolUseHook::gate`].
    fn gate<'a>(&'a self) -> BoxFuture<'a, Result<(), HookError>> {
        Box::pin(async { Ok(()) })
    }

    /// `Ok(None)` when the hook has no opinion on the request.
    fn run<'a>(
        &'a self,
        event: ElicitationEvent<'a>,
    ) -> BoxFuture<'a, Result<Option<ElicitReply>, HookError>>;
}

fn elicitation_matcher_covers(matcher: Option<&str>, server: &str) -> bool {
    match matcher {
        None | Some("") | Some("*") => true,
        Some(matcher) => matcher.split('|').any(|name| name == server),
    }
}

/// Runs the matching `elicitation` hooks, the frozen ones before the plugin layer's, and
/// returns their combined verdict. The most conservative answer wins (cancel, then decline,
/// then accept), and an accept counts only from a hook that may accept. A hook that fails
/// decides nothing and is told to the human; `None` means nobody answered.
pub async fn run_elicitation_hooks(
    hooks: &[Arc<dyn ElicitationHook>],
    plugins: &LivePlugins,
    event: ElicitationEvent<'_>,
    approver: &dyn Approver,
) -> Option<ElicitReply> {
    let layer = plugins.get();
    let mut cancel = false;
    let mut decline = false;
    let mut accept: Option<ElicitReply> = None;
    for hook in hooks.iter().chain(layer.elicitation.iter()) {
        if !elicitation_matcher_covers(hook.matcher().as_deref(), event.server) {
            continue;
        }
        let id = hook.id();
        let ran = match hook.gate().await {
            Ok(()) => tokio::time::timeout(hook.timeout(), hook.run(event)).await,
            Err(e) => Ok(Err(e)),
        };
        let verdict = match ran {
            Ok(Ok(verdict)) => verdict,
            Ok(Err(e)) => {
                approver.warn(&format!(
                    "the elicitation hook `{id}` failed: {}; it decides nothing",
                    chain(&e)
                ));
                continue;
            }
            Err(_) => {
                approver.warn(&format!(
                    "the elicitation hook `{id}` timed out; it decides nothing"
                ));
                continue;
            }
        };
        match verdict {
            Some(ElicitReply::Cancel) => cancel = true,
            Some(ElicitReply::Decline) => decline = true,
            Some(reply @ ElicitReply::Accept(_)) if hook.can_accept() => {
                accept.get_or_insert(reply);
            }
            Some(ElicitReply::Accept(_)) => {
                approver.warn(&format!(
                    "the elicitation hook `{id}` is not from your own config, so its accept is ignored"
                ));
            }
            None => {}
        }
    }
    if cancel {
        Some(ElicitReply::Cancel)
    } else if decline {
        Some(ElicitReply::Decline)
    } else {
        accept
    }
}

impl PermissionPipeline {
    pub(super) fn hooks_name_tools(&self, tools: &[&str]) -> bool {
        let layer = self.plugin_hooks.get();
        self.hooks.iter().chain(layer.pre.iter()).any(|hook| {
            hook.matcher()
                .and_then(|text| parse_rule(&text).ok())
                .is_some_and(|rule| tools.contains(&rule.tool.as_str()))
        })
    }

    pub(super) fn hooks_name_file_reads(&self) -> bool {
        self.hooks_name_tools(&["read", "ls", "grep"])
    }

    /// Whether a pre-tool-use hook is scoped to a file tool. Such a hook never fires for a shell
    /// call, so a shell edit it would have seen must not skip the verdict it stands in front of.
    pub(super) fn hooks_name_file_tools(&self) -> bool {
        self.hooks_name_tools(&["read", "ls", "grep", "edit", "write", "notebook_edit"])
    }

    pub(super) async fn run_hooks(
        &self,
        call: &CallView<'_>,
        tool_use_id: Option<&str>,
        mode: PermissionMode,
    ) -> HookOutcome {
        let mut outcome = HookOutcome::default();
        let layer = self.plugin_hooks.get();
        if self.hooks.is_empty() && layer.pre.is_empty() {
            return outcome;
        }
        let mut args = call.args.clone();
        let scope = self.state.scope();
        let home = self.state.home.as_deref();
        let (cwd, roots) = self.workspace_view();
        for hook in self.hooks.iter().chain(layer.pre.iter()) {
            let rule = hook.matcher().and_then(|text| parse_rule(&text).ok());
            // A hook that names a matcher runs for the calls it covers; one that cannot be read
            // runs for every call, since a hook can only tighten by running.
            let covers = |args: &Value, posture: Posture| match &rule {
                Some(rule) => matches(
                    rule,
                    &CallContext {
                        tool: call.tool,
                        args,
                        scope: &scope,
                        home,
                    },
                    posture,
                ),
                None => true,
            };
            if !covers(&args, Posture::Deny) {
                continue;
            }
            let event = PreToolUseEvent {
                tool: call.tool,
                args: &args,
                agent: call.agent,
                tool_use_id,
                session_id: &self.state.session_id,
                cwd: &cwd,
                permission_mode: mode.as_str(),
                workspace_roots: &roots,
            };
            let id = hook.id();
            let ran = match hook.gate().await {
                Ok(()) => tokio::time::timeout(hook.timeout(), hook.run(event)).await,
                Err(e) => Ok(Err(e)),
            };
            let decision = match ran {
                Ok(Ok(decision)) => decision,
                Ok(Err(e @ HookError::Failed { .. })) if hook.fails_closed() => {
                    tracing::warn!(hook = %id, error = ?e, "a pre_tool_use hook failed; it denies the call");
                    fail_closed_denial(hook.fail_closed_reason(&chain(&e)))
                }
                Ok(Err(e)) => {
                    tracing::warn!(hook = %id, error = ?e, "a pre_tool_use hook failed; it decides nothing");
                    continue;
                }
                Err(_) if hook.fails_closed() => {
                    tracing::warn!(hook = %id, "a pre_tool_use hook timed out; it denies the call");
                    fail_closed_denial(hook.fail_closed_reason("it timed out"))
                }
                Err(_) => {
                    tracing::warn!(hook = %id, "a pre_tool_use hook timed out; it decides nothing");
                    continue;
                }
            };
            if let Some(updated) = decision.updated_input {
                if updated.is_object() {
                    args = updated.clone();
                    // An allow vouches for the arguments it saw, not for a rewrite.
                    outcome.allow = None;
                    outcome.updated_input = Some(updated);
                } else {
                    tracing::warn!(hook = %id, "a pre_tool_use hook returned input that is not an object; ignored");
                }
            }
            match decision.permission {
                Some(HookPermission::Deny) => {
                    outcome.deny.get_or_insert((id, decision.reason));
                }
                Some(HookPermission::Ask) => {
                    outcome.ask.get_or_insert(id);
                }
                Some(HookPermission::Allow) if !hook.can_allow() => {
                    tracing::debug!(hook = %id, "a project hook's allow is ignored");
                }
                // Like an allow rule, it acts only where its matcher would match as an allow rule
                // does: exactly one simple command (after at most one workspace `cd <dir> &&`), not a chain.
                Some(HookPermission::Allow) if covers(&args, Posture::Allow) => {
                    let narrow = rule
                        .as_ref()
                        .is_some_and(|rule| !is_broad_code_execution(rule));
                    outcome.allow.get_or_insert((id, narrow, rule.clone()));
                }
                Some(HookPermission::Allow) => {}
                None => {}
            }
            if let Some(note) = decision.guardian_context {
                outcome.guardian_context.push(note);
            }
        }
        outcome
    }

    /// Tells the `permission_denied` hooks about a denial. Returns whether one of them, one the
    /// user defined, says the agent may retry exactly this call; names that hook.
    pub(super) async fn denied_hooks(
        &self,
        cx: &CallCtx<'_>,
        tier: Tier,
        reason: &str,
    ) -> Option<String> {
        let layer = self.plugin_hooks.get();
        if self.denied_hooks.is_empty() && layer.denied.is_empty() {
            return None;
        }
        let scope = self.state.scope();
        let (cwd, roots) = self.workspace_view();
        let mut retry = None;
        for hook in self.denied_hooks.iter().chain(layer.denied.iter()) {
            let covered = match hook.matcher().and_then(|text| parse_rule(&text).ok()) {
                Some(rule) => matches(
                    &rule,
                    &CallContext {
                        tool: cx.call.tool,
                        args: &cx.args,
                        scope: &scope,
                        home: self.state.home.as_deref(),
                    },
                    Posture::Deny,
                ),
                None => true,
            };
            if !covered {
                continue;
            }
            let event = PermissionDeniedEvent {
                tool: cx.call.tool,
                args: &cx.args,
                agent: cx.call.agent,
                tool_use_id: cx.tool_use_id.as_deref(),
                session_id: &self.state.session_id,
                cwd: &cwd,
                permission_mode: cx.mode.as_str(),
                workspace_roots: &roots,
                tier,
                reason,
            };
            let id = hook.id();
            let ran = match hook.gate().await {
                Ok(()) => tokio::time::timeout(hook.timeout(), hook.run(event)).await,
                Err(e) => Ok(Err(e)),
            };
            match ran {
                Ok(Ok(true)) if hook.can_retry() => retry = retry.or(Some(id.to_string())),
                Ok(Ok(true)) => {
                    tracing::debug!(hook = %id, "a project hook's retry is ignored");
                }
                Ok(Ok(false)) => {}
                Ok(Err(e)) => {
                    tracing::warn!(hook = %id, error = ?e, "a permission_denied hook failed; it decides nothing");
                }
                Err(_) => {
                    tracing::warn!(hook = %id, "a permission_denied hook timed out; it decides nothing");
                }
            }
        }
        retry
    }
}
