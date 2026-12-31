//! The `subagent_handback` tool: a child delivers its final report to the agent that started it.
//! The call ends the child's run, and the report replaces its closing text as what the parent
//! reads.

use std::sync::Arc;

use rig_core::tool::{Tool, ToolContext, ToolExecutionError, ToolOutput};
use serde::Deserialize;
use serde_json::json;

use crate::agents::spawn::MESSAGE_CAP_CHARS;
use crate::core::gate::SessionState;
use crate::tools::agent_id;
use crate::tools::descriptor::SUBAGENT_HANDBACK;
use crate::tools::gate::ROOT_AGENT;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandbackArgs {
    pub message: String,
}

#[derive(Clone)]
pub struct SubagentHandbackTool {
    pub state: Arc<SessionState>,
}

impl Tool for SubagentHandbackTool {
    const NAME: &'static str = SUBAGENT_HANDBACK;
    type Args = HandbackArgs;
    type Output = ToolOutput;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        "Deliver your final report to the agent that started you (your caller). Use it once, \
         for that hand-off only, with `message` holding the full report; the call ends your run, \
         so do everything else first and put everything your caller needs in that one report. \
         It is not a messaging channel: `send_message` sends a message without ending your run."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "message": { "type": "string", "description": "Your full report for your caller." },
            },
            "required": ["message"],
            "additionalProperties": false,
        })
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: HandbackArgs,
    ) -> Result<ToolOutput, ToolExecutionError> {
        let caller = agent_id::caller(context)?;
        if caller == ROOT_AGENT {
            return Err(ToolExecutionError::refused(
                "`subagent_handback` is for a subagent reporting to the agent that started it; write your report as plain text instead",
            ));
        }
        if self.state.handback_of(&caller).is_some() {
            return Err(ToolExecutionError::refused(
                "your report was already handed back this run",
            ));
        }
        if args.message.trim().is_empty() {
            return Err(ToolExecutionError::invalid_args(
                "a report must not be blank",
            ));
        }
        if args.message.chars().count() > MESSAGE_CAP_CHARS {
            return Err(ToolExecutionError::invalid_args(format!(
                "a report is at most {MESSAGE_CAP_CHARS} characters"
            )));
        }
        self.state.set_handback(&caller, args.message);
        Ok(ToolOutput::json(json!({
            "success": true,
            "message": "Report delivered to your caller."
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::registry::AgentTypes;
    use crate::agents::tree::{AgentTree, Limits};
    use crate::core::audit::AuditLog;
    use crate::core::config::PermissionMode;
    use crate::core::gate::{
        AutoContext, AutoEdits, StateParams, mode_cell, no_guardian, root_mode_source,
    };
    use crate::core::ledger::Ledger;
    use crate::core::permissions::DenyAll;
    use crate::tools::gate::AgentId;
    use crate::tools::scope::Scope;
    use rig_core::tool::ToolErrorKind;

    fn state_in(dir: &std::path::Path) -> Arc<SessionState> {
        let mode = mode_cell(PermissionMode::Auto);
        let agents = Arc::new(
            AgentTree::builder(Limits::default(), 1)
                .root_mode(root_mode_source(&mode))
                .root_tools(|| {
                    crate::tools::descriptor::names()
                        .map(String::from)
                        .collect()
                })
                .build(),
        );
        Arc::new(SessionState::new(StateParams {
            session_id: "handback".into(),
            mode,
            scope: Arc::new(Scope::new(dir.to_path_buf(), [])),
            deny: Vec::new(),
            ask: Vec::new(),
            allow: Vec::new(),
            ledger: Arc::new(Ledger::create(dir).unwrap()),
            audit: Arc::new(AuditLog::create(dir, "handback").unwrap()),
            approver: Arc::new(DenyAll),
            home: None,
            protected_dirs: Vec::new(),
            scratch: None,
            memory_root: None,
            guardian: no_guardian(),
            auto: AutoContext::default(),
            agents,
            agent_types: Arc::new(crate::tools::live::Live::new(AgentTypes::builtin())),
            reveal_mcp_names: false,
            auto_edits: AutoEdits::default(),
            effort: None,
            retry: crate::core::retry::RetryPolicy::default(),
        }))
    }

    fn as_agent(id: &str) -> ToolContext {
        let mut context = ToolContext::new();
        context.insert(AgentId(id.to_string())).unwrap();
        context
    }

    async fn call(
        tool: &SubagentHandbackTool,
        who: &str,
        message: &str,
    ) -> Result<ToolOutput, ToolExecutionError> {
        tool.call(
            &mut as_agent(who),
            HandbackArgs {
                message: message.to_string(),
            },
        )
        .await
    }

    #[tokio::test]
    async fn a_root_caller_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let tool = SubagentHandbackTool {
            state: state_in(dir.path()),
        };
        let error = call(&tool, ROOT_AGENT, "report").await.unwrap_err();
        assert!(
            error.model_output().render().contains("plain text"),
            "{error}"
        );
        assert_eq!(tool.state.handback_of(ROOT_AGENT), None);
    }

    #[tokio::test]
    async fn blank_and_over_long_messages_are_invalid_args() {
        let dir = tempfile::tempdir().unwrap();
        let tool = SubagentHandbackTool {
            state: state_in(dir.path()),
        };
        let blank = call(&tool, "agent-1", "   \n").await.unwrap_err();
        assert_eq!(blank.kind(), ToolErrorKind::InvalidArgs);
        let long = "x".repeat(MESSAGE_CAP_CHARS + 1);
        let error = call(&tool, "agent-1", &long).await.unwrap_err();
        assert_eq!(error.kind(), ToolErrorKind::InvalidArgs);
        assert_eq!(tool.state.handback_of("agent-1"), None);
    }

    #[tokio::test]
    async fn a_first_call_records_the_report_and_a_second_in_the_same_run_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let tool = SubagentHandbackTool {
            state: state_in(dir.path()),
        };
        let out = call(&tool, "agent-1", "the full report").await.unwrap();
        let rendered: serde_json::Value = serde_json::from_str(&out.render()).unwrap();
        assert_eq!(
            rendered,
            json!({"success": true, "message": "Report delivered to your caller."})
        );
        assert_eq!(
            tool.state.handback_of("agent-1").as_deref(),
            Some("the full report")
        );
        let again = call(&tool, "agent-1", "another").await.unwrap_err();
        assert!(
            again
                .model_output()
                .render()
                .contains("already handed back"),
            "{again}"
        );
        assert_eq!(
            tool.state.handback_of("agent-1").as_deref(),
            Some("the full report")
        );
        // Another agent's slot is its own.
        call(&tool, "agent-2", "second report").await.unwrap();
        assert_eq!(
            tool.state.handback_of("agent-2").as_deref(),
            Some("second report")
        );
        assert_eq!(
            tool.state.take_handback("agent-1").as_deref(),
            Some("the full report")
        );
        assert_eq!(tool.state.handback_of("agent-1"), None);
    }
}
