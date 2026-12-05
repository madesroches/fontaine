//! Reading the calling agent's id out of a tool call's context.

use rig_core::tool::{ToolContext, ToolExecutionError};

use crate::tools::gate::{AgentId, ROOT_AGENT};

/// Who is calling. A call that does not say fails rather than defaulting to the root agent,
/// which would give it the root's toolset, depth, mode and restrictions.
pub(crate) fn caller(context: &ToolContext) -> Result<String, ToolExecutionError> {
    context.require::<AgentId>().map(|id| id.0).map_err(|e| {
        ToolExecutionError::other("the call does not say which agent made it").with_source(e)
    })
}

/// Whether the call is the root agent's. A call that does not say counts as a subagent's, the
/// stricter side.
pub(crate) fn is_root(context: &ToolContext) -> bool {
    context
        .get::<AgentId>()
        .ok()
        .flatten()
        .is_some_and(|id| id.0 == ROOT_AGENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn as_agent(id: &str) -> ToolContext {
        let mut context = ToolContext::new();
        context.insert(AgentId(id.to_string())).unwrap();
        context
    }

    #[test]
    fn caller_returns_the_id_and_fails_when_absent() {
        assert_eq!(caller(&as_agent("agent-1")).unwrap(), "agent-1");
        assert!(caller(&ToolContext::new()).is_err());
    }

    #[test]
    fn is_root_only_for_the_root_id() {
        assert!(is_root(&as_agent(ROOT_AGENT)));
        assert!(!is_root(&as_agent("agent-1")));
        assert!(!is_root(&ToolContext::new()));
    }
}
