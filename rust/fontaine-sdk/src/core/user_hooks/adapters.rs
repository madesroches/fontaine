//! The hook's side of the permission pipeline: the wire event and the three permission-hook traits.

use std::path::Path;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::UserHook;
use super::transport::Handler;
use crate::core::config::HookEvent;
use crate::core::permissions::{
    ElicitationEvent, ElicitationHook, GIT_BASH_FAIL_CLOSED, HookDecision, HookError,
    HookPermission, PermissionDeniedEvent, PermissionDeniedHook, PreToolUseEvent, PreToolUseHook,
};
use crate::tools::mcp::ElicitReply;

/// What every event tells a hook about the call and the session.
pub(super) struct Wire<'a> {
    pub(super) session_id: &'a str,
    pub(super) cwd: &'a Path,
    pub(super) tool: &'a str,
    pub(super) args: &'a Value,
    pub(super) agent: &'a str,
    pub(super) mode: &'a str,
    pub(super) roots: &'a [String],
    pub(super) tool_use_id: Option<&'a str>,
}

pub(super) fn base_event(event: &str, wire: Wire<'_>) -> Value {
    json!({
        "session_id": wire.session_id,
        "cwd": wire.cwd.display().to_string(),
        "hook_event_name": event,
        "tool_name": wire.tool,
        "tool_input": wire.args,
        "tool_use_id": wire.tool_use_id,
        "agent_id": wire.agent,
        "permission_mode": wire.mode,
        "workspace_roots": wire.roots,
    })
}

fn base_fields(
    event: &str,
    session_id: &str,
    cwd: &Path,
    mode: &str,
    roots: &[String],
) -> Map<String, Value> {
    let Value::Object(map) = json!({
        "session_id": session_id,
        "cwd": cwd.display().to_string(),
        "hook_event_name": event,
        "permission_mode": mode,
        "workspace_roots": roots,
    }) else {
        unreachable!("a json! object")
    };
    map
}

impl PreToolUseHook for UserHook {
    fn id(&self) -> String {
        self.id.clone()
    }

    fn matcher(&self) -> Option<String> {
        self.matcher.clone()
    }

    fn timeout(&self) -> Duration {
        self.timeout
    }

    fn can_allow(&self) -> bool {
        self.user_trust
    }

    fn fails_closed(&self) -> bool {
        self.fails_closed
    }

    fn fail_closed_reason(&self, failure: &str) -> String {
        match &*self.handler {
            Handler::Callback { .. } => {
                format!("blocked by the callback hook's `onFailure: block` setting: {failure}")
            }
            _ => format!("{GIT_BASH_FAIL_CLOSED} ({failure})"),
        }
    }

    fn gate<'a>(&'a self) -> BoxFuture<'a, Result<(), HookError>> {
        Box::pin(self.wait_for_model())
    }

    fn run<'a>(
        &'a self,
        event: PreToolUseEvent<'a>,
    ) -> BoxFuture<'a, Result<HookDecision, HookError>> {
        Box::pin(async move {
            let input = base_event(
                HookEvent::PreToolUse.wire_name(),
                Wire {
                    session_id: event.session_id,
                    cwd: event.cwd,
                    tool: event.tool,
                    args: event.args,
                    agent: event.agent,
                    mode: event.permission_mode,
                    roots: event.workspace_roots,
                    tool_use_id: event.tool_use_id,
                },
            );
            let answer = self.answer(input).await?;
            answer.require_json()?;
            if answer.blocked.is_some() {
                return Ok(HookDecision {
                    permission: Some(HookPermission::Deny),
                    reason: answer.reason(),
                    ..HookDecision::default()
                });
            }
            let Some(specific) = answer.specific(HookEvent::PreToolUse)? else {
                return Ok(HookDecision::default());
            };
            let permission = match specific.get("permissionDecision").and_then(Value::as_str) {
                None => None,
                Some("allow") => Some(HookPermission::Allow),
                Some("deny") => Some(HookPermission::Deny),
                Some("ask") => Some(HookPermission::Ask),
                Some(other) => {
                    return Err(HookError::malformed(format!(
                        "`permissionDecision` is `{other}`, not allow, deny or ask"
                    )));
                }
            };
            let text = |key: &str| {
                specific
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|t| !t.is_empty())
            };
            Ok(HookDecision {
                permission,
                updated_input: specific
                    .get("updatedInput")
                    .cloned()
                    .filter(Value::is_object),
                reason: text("permissionDecisionReason"),
                guardian_context: text("guardian_context"),
            })
        })
    }
}

impl PermissionDeniedHook for UserHook {
    fn id(&self) -> String {
        self.id.clone()
    }

    fn matcher(&self) -> Option<String> {
        self.matcher.clone()
    }

    fn timeout(&self) -> Duration {
        self.timeout
    }

    fn can_retry(&self) -> bool {
        self.user_trust
    }

    fn gate<'a>(&'a self) -> BoxFuture<'a, Result<(), HookError>> {
        Box::pin(self.wait_for_model())
    }

    fn run<'a>(
        &'a self,
        event: PermissionDeniedEvent<'a>,
    ) -> BoxFuture<'a, Result<bool, HookError>> {
        Box::pin(async move {
            let mut input = base_event(
                HookEvent::PermissionDenied.wire_name(),
                Wire {
                    session_id: event.session_id,
                    cwd: event.cwd,
                    tool: event.tool,
                    args: event.args,
                    agent: event.agent,
                    mode: event.permission_mode,
                    roots: event.workspace_roots,
                    tool_use_id: event.tool_use_id,
                },
            );
            input["reason"] = json!(event.reason);
            input["tier"] = json!(event.tier.as_str());
            let answer = self.answer(input).await?;
            answer.require_json()?;
            let Some(specific) = answer.specific(HookEvent::PermissionDenied)? else {
                return Ok(false);
            };
            match specific.get("retry") {
                None => Ok(false),
                Some(Value::Bool(retry)) => Ok(*retry),
                Some(_) => Err(HookError::malformed("`retry` is not a boolean")),
            }
        })
    }
}

impl ElicitationHook for UserHook {
    fn id(&self) -> String {
        self.id.clone()
    }

    fn matcher(&self) -> Option<String> {
        self.matcher.clone()
    }

    fn timeout(&self) -> Duration {
        self.timeout
    }

    fn can_accept(&self) -> bool {
        self.user_trust
    }

    fn gate<'a>(&'a self) -> BoxFuture<'a, Result<(), HookError>> {
        Box::pin(self.wait_for_model())
    }

    fn run<'a>(
        &'a self,
        event: ElicitationEvent<'a>,
    ) -> BoxFuture<'a, Result<Option<ElicitReply>, HookError>> {
        Box::pin(async move {
            let mut input = Value::Object(base_fields(
                HookEvent::Elicitation.wire_name(),
                event.session_id,
                event.cwd,
                event.permission_mode,
                event.workspace_roots,
            ));
            input["mcp_server_name"] = json!(event.server);
            input["message"] = json!(event.message);
            input["mode"] = json!(event.mode);
            input["elicitation_id"] = json!(event.elicitation_id);
            if let Some(url) = event.url {
                input["url"] = json!(url);
            }
            if let Some(schema) = event.requested_schema {
                input["requested_schema"] = schema.clone();
            }
            let answer = self.answer(input).await?;
            answer.require_json()?;
            // Exit 2 and `decision: "block"` decline; the specific output is then ignored.
            if answer.blocked.is_some() {
                return Ok(Some(ElicitReply::Decline));
            }
            let Some(specific) = answer.specific(HookEvent::Elicitation)? else {
                return Ok(None);
            };
            let content = match specific.get("content") {
                None | Some(Value::Null) => None,
                Some(Value::Object(map)) => Some(map.clone()),
                Some(_) => return Err(HookError::malformed("`content` is not an object")),
            };
            match specific.get("action").and_then(Value::as_str) {
                None => Ok(None),
                Some("decline") => Ok(Some(ElicitReply::Decline)),
                Some("cancel") => Ok(Some(ElicitReply::Cancel)),
                Some("accept") if event.mode == "url" => match content {
                    Some(map) if !map.is_empty() => Err(HookError::malformed(
                        "`content` must be absent for a URL-mode accept",
                    )),
                    _ => Ok(Some(ElicitReply::Accept(Map::new()))),
                },
                Some("accept") => match content {
                    Some(map) => Ok(Some(ElicitReply::Accept(map))),
                    None => Err(HookError::malformed("an accept needs `content`")),
                },
                Some(other) => Err(HookError::malformed(format!(
                    "`action` is `{other}`, not accept, decline or cancel"
                ))),
            }
        })
    }
}
