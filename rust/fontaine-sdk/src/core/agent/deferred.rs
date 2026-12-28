//! Which MCP tool definitions an agent's requests carry while the session defers them, and what
//! the model is told when it calls one it has not loaded. Neither changes a gate: a deferred
//! tool is registered and wrapped like any other, and a call that reaches it takes the same
//! decision. The hook only narrows the advertised set, which rig-agent also uses as the set
//! of tools it will dispatch.
//!
//! That is the client-side route. On a model whose provider loads deferred tools itself, every
//! deferred tool is advertised and the wire marks it deferred, so a call to a name whose
//! definition was never loaded is dispatched and gated like any other call; the narrowing and
//! the "search first" reply apply to the client-side route only.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::tools::mcp::{Deferral, LoadedSets, TOOL_SEARCH};
use rig_agent::agent::hook::{
    InvalidToolCallAction, InvalidToolCallContext, InvalidToolCallReason, RequestPatch,
};
use rig_agent::agent::{AgentHook, CompletionCallAction, CompletionCallEvent, HookContext};
use rig_agent::tool::server::ToolServerHandle;
use rig_core::completion::ToolDefinition;
use rig_core::message::Message;
use rig_memory::HeuristicTokenCounter;

/// One agent's view of the deferred tools. Applied to the root agent and to each subagent, over
/// that agent's own tool server.
#[derive(Clone)]
pub(crate) struct DeferredAdvertiser {
    pub(crate) agent: String,
    pub(crate) tools: ToolServerHandle,
    pub(crate) deferral: Deferral,
    pub(crate) loaded: LoadedSets,
    /// Whether this agent's account and model load deferred tools themselves; the session-wide
    /// setting and the retry state are read live in `native`.
    pub(crate) native_route: bool,
}

impl DeferredAdvertiser {
    fn native(&self) -> bool {
        self.native_route && self.deferral.native_allowed()
    }

    pub(crate) fn registered(&self) -> Vec<String> {
        self.tools.snapshot().names().map(str::to_owned).collect()
    }

    /// Whether deferral applies to this agent: the session defers and the agent holds the tool
    /// that loads definitions, so a toolset that dropped `tool_search` still sees its tools.
    fn active(&self, registered: &[String]) -> bool {
        self.deferral.is_active() && registered.iter().any(|name| name == TOOL_SEARCH)
    }

    /// The registered names this agent's request may carry now: everything that is not a
    /// deferred tool or `tool_search`, plus `tool_search` while deferral is on and the deferred
    /// tools this agent loaded. Built from the names registered right now, so a tool that
    /// vanished in a `list_changed` refresh cannot be asked for.
    pub(crate) fn advertised(&self, registered: &[String]) -> Vec<String> {
        let active = self.active(registered);
        if !active {
            self.loaded.clear(&self.agent);
        }
        let loaded = self.loaded.loaded(&self.agent, &self.deferral);
        let native = self.native();
        registered
            .iter()
            .filter(|name| {
                if name.as_str() == TOOL_SEARCH {
                    active
                } else if active && !native && self.deferral.is_registered(name) {
                    loaded.contains(name)
                } else {
                    true
                }
            })
            .cloned()
            .collect()
    }
}

impl AgentHook for DeferredAdvertiser {
    async fn on_completion_call(
        &self,
        _ctx: &HookContext,
        _event: CompletionCallEvent<'_>,
    ) -> CompletionCallAction {
        let registered = self.registered();
        let advertised = self.advertised(&registered);
        if advertised.len() == registered.len() {
            return CompletionCallAction::Continue;
        }
        CompletionCallAction::Patch(RequestPatch::default().active_tools(advertised))
    }

    async fn on_invalid_tool_call(
        &self,
        _ctx: &HookContext,
        event: &InvalidToolCallContext,
    ) -> Option<InvalidToolCallAction> {
        if event.reason != InvalidToolCallReason::UnknownTool || self.native() {
            return None;
        }
        let name = event.tool_name.as_str();
        // Only a tool this agent's own toolset holds and has not loaded: any other unknown name
        // stays on the default path.
        let registered = self.registered();
        let held = registered.iter().any(|registered| registered == name);
        if held && self.active(&registered) && self.deferral.is_registered(name) {
            return Some(InvalidToolCallAction::skip(format!(
                "`{name}` is a deferred tool whose definition is not loaded, so it was not \
                 called. Search first with `tool_search` (for example `select:{name}`, or keywords \
                 if the name is not in your list), then call it."
            )));
        }
        None
    }
}

/// Measures each request a subagent sends: its system prompt, the tool definitions the request
/// carries and its messages, counted the way the main conversation estimates its next request.
/// The latest figure is kept for the tree to publish when the call's usage lands.
pub(crate) struct ContextProbe {
    pub(crate) advertiser: DeferredAdvertiser,
    /// The child's assembled system prompt, counted once when its agent was built.
    pub(crate) prompt_tokens: u64,
    pub(crate) request: Arc<AtomicU64>,
}

impl ContextProbe {
    fn record(&self, history: &[Arc<Message>], prompt: &Message) {
        let registered = self.advertiser.registered();
        let advertised = self.advertiser.advertised(&registered);
        let catalog = self.advertiser.tools.snapshot();
        let defs: Vec<ToolDefinition> = catalog
            .definitions()
            .iter()
            .filter(|def| advertised.iter().any(|name| name == def.name.as_str()))
            .map(|def| (**def).clone())
            .collect();
        let (builtin, mcp) = crate::core::context::tool_tokens(&defs);
        let tools: u64 = builtin.iter().chain(&mcp).map(|(_, tokens)| tokens).sum();
        let messages = rig_memory::estimate_tokens(history)
            + HeuristicTokenCounter::default().count(prompt) as u64;
        self.request.store(
            self.prompt_tokens
                .saturating_add(tools)
                .saturating_add(messages),
            Ordering::SeqCst,
        );
    }
}

impl AgentHook for ContextProbe {
    async fn on_completion_call(
        &self,
        _ctx: &HookContext,
        event: CompletionCallEvent<'_>,
    ) -> CompletionCallAction {
        self.record(event.history, event.prompt);
        CompletionCallAction::Continue
    }
}

/// The deferred-tools section of a subagent's prompt: the names its own toolset holds, or `None`
/// while deferral is off for it.
pub(crate) fn child_section(deferral: &Deferral, tools: &ToolServerHandle) -> Option<String> {
    let held: Vec<String> = tools.snapshot().names().map(str::to_owned).collect();
    if !deferral.is_active() || !held.iter().any(|name| name == TOOL_SEARCH) {
        return None;
    }
    crate::core::prompt::deferred_tools_section(
        &deferral.names_by_server(&|name| held.iter().any(|held| held == name)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::mcp::DeferMode;
    use rig_agent::tool::server::ToolServer;
    use rig_core::completion::ToolDefinition;
    use rig_core::message::ToolName;
    use rig_core::tool::{Tool, ToolContext, ToolExecutionError};

    macro_rules! stub {
        ($name:ident, $tool:literal) => {
            struct $name;
            impl Tool for $name {
                const NAME: &'static str = $tool;
                type Args = serde_json::Value;
                type Output = String;
                type Error = ToolExecutionError;
                fn description(&self) -> String {
                    "a stub".to_string()
                }
                fn parameters(&self) -> serde_json::Value {
                    serde_json::json!({"type": "object"})
                }
                async fn call(
                    &self,
                    _: &mut ToolContext,
                    _: serde_json::Value,
                ) -> Result<String, ToolExecutionError> {
                    Ok(String::new())
                }
            }
        };
    }
    stub!(Read, "read");
    stub!(Search, "tool_search");
    stub!(A, "mcp__gh__a");
    stub!(B, "mcp__gh__b");

    fn definition(name: &str) -> ToolDefinition {
        ToolDefinition::new(
            ToolName::new(name).expect("a test tool name"),
            "stub",
            serde_json::json!({"type": "object"}),
        )
    }

    fn advertiser(mode: DeferMode, with_search: bool) -> DeferredAdvertiser {
        let server = ToolServer::new().tool(Read).tool(A).tool(B);
        let tools = if with_search {
            server.tool(Search)
        } else {
            server
        }
        .run();
        let deferral = Deferral::default();
        deferral.set_policy(mode, None);
        let connection = deferral.begin_connection();
        deferral.record(
            "gh",
            connection,
            vec![definition("mcp__gh__a"), definition("mcp__gh__b")],
        );
        DeferredAdvertiser {
            agent: "root".to_string(),
            tools,
            deferral,
            loaded: LoadedSets::default(),
            native_route: false,
        }
    }

    fn names(hook: &DeferredAdvertiser) -> Vec<String> {
        hook.advertised(&hook.registered())
    }

    #[test]
    fn deferred_tools_are_left_out_until_loaded_and_tool_search_is_in() {
        let hook = advertiser(DeferMode::On, true);
        let mut base = names(&hook);
        base.sort();
        assert_eq!(base, ["read", "tool_search"]);
        hook.loaded.load("root", ["mcp__gh__b".to_string()]);
        let mut loaded = names(&hook);
        loaded.sort();
        assert_eq!(loaded, ["mcp__gh__b", "read", "tool_search"]);
    }

    #[test]
    fn on_the_native_route_every_registered_tool_is_advertised_while_deferral_is_active() {
        let mut hook = advertiser(DeferMode::On, true);
        hook.native_route = true;
        let mut all = names(&hook);
        all.sort();
        assert_eq!(all, ["mcp__gh__a", "mcp__gh__b", "read", "tool_search"]);
        hook.deferral.set_native_config(false);
        assert_eq!(
            names(&hook).len(),
            2,
            "the setting restores the client-side route"
        );
        hook.deferral.set_native_config(true);
        hook.deferral.disable_native();
        assert_eq!(names(&hook).len(), 2, "a rejection restores it too");
    }

    #[test]
    fn a_native_agent_with_deferral_off_still_drops_tool_search() {
        let mut hook = advertiser(DeferMode::Off, true);
        hook.native_route = true;
        let mut all = names(&hook);
        all.sort();
        assert_eq!(all, ["mcp__gh__a", "mcp__gh__b", "read"]);
    }

    #[test]
    fn with_deferral_inactive_tool_search_is_left_out_and_everything_else_is_advertised() {
        for mode in [DeferMode::Off, DeferMode::Auto] {
            let hook = advertiser(mode, true);
            let mut all = names(&hook);
            all.sort();
            assert_eq!(all, ["mcp__gh__a", "mcp__gh__b", "read"], "{mode:?}");
        }
    }

    #[test]
    fn a_toolset_without_tool_search_is_never_deferred() {
        let hook = advertiser(DeferMode::On, false);
        let mut all = names(&hook);
        all.sort();
        assert_eq!(all, ["mcp__gh__a", "mcp__gh__b", "read"]);
    }

    #[test]
    fn a_loaded_tool_that_vanished_is_not_asked_for_and_stays_gone() {
        let hook = advertiser(DeferMode::On, true);
        hook.loaded
            .load("root", ["mcp__gh__a".to_string(), "mcp__gh__b".to_string()]);
        let connection = hook.deferral.begin_connection();
        hook.deferral
            .record("gh", connection, vec![definition("mcp__gh__a")]);
        hook.tools.remove_tool("mcp__gh__b");
        let mut now = names(&hook);
        now.sort();
        assert_eq!(now, ["mcp__gh__a", "read", "tool_search"]);
        assert!(
            !hook
                .loaded
                .loaded("root", &hook.deferral)
                .contains(&"mcp__gh__b".to_string())
        );
    }

    #[test]
    fn going_inactive_forgets_what_was_loaded() {
        let hook = advertiser(DeferMode::On, true);
        hook.loaded.load("root", ["mcp__gh__a".to_string()]);
        hook.deferral.set_policy(DeferMode::Off, None);
        names(&hook);
        hook.deferral.set_policy(DeferMode::On, None);
        let mut again = names(&hook);
        again.sort();
        assert_eq!(again, ["read", "tool_search"]);
    }

    fn catalog_tokens(hook: &DeferredAdvertiser, names: &[&str]) -> u64 {
        let catalog = hook.tools.snapshot();
        let defs: Vec<ToolDefinition> = catalog
            .definitions()
            .iter()
            .filter(|def| names.contains(&def.name.as_str()))
            .map(|def| (**def).clone())
            .collect();
        let (builtin, mcp) = crate::core::context::tool_tokens(&defs);
        builtin.iter().chain(&mcp).map(|(_, tokens)| tokens).sum()
    }

    fn probe(hook: DeferredAdvertiser, prompt_tokens: u64) -> ContextProbe {
        ContextProbe {
            advertiser: hook,
            prompt_tokens,
            request: Arc::new(AtomicU64::new(0)),
        }
    }

    #[test]
    fn the_context_probe_counts_the_prompt_tools_and_messages() {
        let hook = advertiser(DeferMode::Off, false);
        let probe = probe(hook.clone(), 50);
        let history = vec![Arc::new(Message::user("hello"))];
        let prompt = Message::user("go on");
        probe.record(&history, &prompt);
        let expected = 50
            + catalog_tokens(&hook, &["read", "mcp__gh__a", "mcp__gh__b"])
            + rig_memory::estimate_tokens(&history)
            + HeuristicTokenCounter::default().count(&prompt) as u64;
        assert_eq!(probe.request.load(Ordering::SeqCst), expected);
    }

    #[test]
    fn a_deferred_unloaded_tool_is_not_counted_and_a_loaded_one_is() {
        let hook = advertiser(DeferMode::On, true);
        let probe = probe(hook.clone(), 0);
        let history: Vec<Arc<Message>> = Vec::new();
        let prompt = Message::user("go");
        let messages = HeuristicTokenCounter::default().count(&prompt) as u64;
        probe.record(&history, &prompt);
        let unloaded = catalog_tokens(&hook, &["read", "tool_search"]);
        assert_eq!(probe.request.load(Ordering::SeqCst), unloaded + messages);
        hook.loaded.load("root", ["mcp__gh__b".to_string()]);
        probe.record(&history, &prompt);
        let loaded = catalog_tokens(&hook, &["read", "tool_search", "mcp__gh__b"]);
        assert_eq!(probe.request.load(Ordering::SeqCst), loaded + messages);
        assert!(loaded > unloaded, "a loaded definition adds its tokens");
    }
}
