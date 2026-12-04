//! The seam between the tool wrappers and whatever decides whether a call may run. This crate
//! only defines it; the implementation lives in `core`, so `tools` never
//! depends on it.

use futures::future::BoxFuture;
use rig_core::catalog::Modalities;
use rig_core::tool::ContextValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tools::risk::RiskClass;

/// The agent making a call, carried in rig's per-call context so audit records can be keyed per
/// agent. A call that carries none is the root agent's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentId(pub String);

impl ContextValue for AgentId {
    const KEY: &'static str = "fontaine.agent_id";
}

/// What the calling agent's model accepts, minted per turn so a mid-session model switch
/// takes effect on the next turn without rebuilding the tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputModalities(pub Modalities);

impl ContextValue for InputModalities {
    const KEY: &'static str = "fontaine.input_modalities";
}

pub const ROOT_AGENT: &str = "root";

/// Whether an agent id from an approval or question names the main conversation, where an
/// empty id means the main conversation too.
pub fn is_main(agent: &str) -> bool {
    agent.is_empty() || agent == ROOT_AGENT
}

/// One tool call as the gate sees it.
#[derive(Clone, Copy, Debug)]
pub struct CallView<'a> {
    pub tool: &'a str,
    pub risk: RiskClass,
    pub args: &'a Value,
    pub agent: &'a str,
    /// What an MCP server declared about the tool, as untrusted text for the guardian. Never
    /// a gate: it changes no decision.
    pub annotations: Option<&'a str>,
    /// The MCP server marked this tool as needing a person's approval on every call. It can
    /// only add a prompt; it never allows.
    pub requires_user_interaction: bool,
    /// No model call made this: it is text screened for a new user-role turn (a notification
    /// prompt), so a stage that keeps per-agent state for the model's tool results skips it.
    pub synthetic: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GateDecision {
    /// Run the tool with these arguments, which may differ from the model's.
    Allow { args: Value },
    /// Do not run it; the message goes back to the model as the tool result.
    Deny { message: String },
}

pub trait ToolGate: Send + Sync {
    fn check<'a>(&'a self, call: CallView<'a>) -> BoxFuture<'a, GateDecision>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_main_for_empty_and_root_only() {
        assert!(is_main(""));
        assert!(is_main("root"));
        assert!(!is_main("agent-1"));
    }
}
