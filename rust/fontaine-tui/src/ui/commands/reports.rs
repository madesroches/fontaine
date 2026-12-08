use crate::commands;
use crate::reports;
use crate::reports::McpState;
use crate::{App, Ui};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::tools::error_chain::chain;

impl<R: FnMut(&mut App)> Ui<R> {
    pub(crate) fn status(&mut self, runtime: &AgentRuntime) {
        let guardian = runtime.state.guardian();
        let mcp_connected = self
            .mcp_listing(runtime)
            .iter()
            .filter(|(_, state)| matches!(state, McpState::Connected { .. }))
            .count();
        let text = reports::status(&reports::StatusInfo {
            version: crate::build_version(),
            session_id: &runtime.session.id,
            roots: &runtime.roots(),
            scratch: runtime.state.scratch.as_deref(),
            memory: runtime.state.memory_root.as_deref(),
            mode: runtime.state.mode(),
            model: &runtime.models.main.reference.to_string(),
            guardian_label: guardian.label(),
            guardian_unavailable: guardian.unavailable_reason(),
            guardian_off: runtime.state.guardian_off(),
            guardian_profile: runtime.guardian_profile().as_str(),
            output_style: runtime.output_style(),
            mcp_connected,
            mcp_configured: runtime.config.mcp_servers.len(),
        });
        self.app.transcript.notice(text);
    }

    /// `/cost` (`/usage`): the session's token usage and spend by source; no argument.
    pub(crate) fn cost(&mut self, runtime: &AgentRuntime) {
        let budget = runtime.state.agents().limits().session.cost_usd.map(|cap| {
            let spend = runtime.state.agents().session_spend();
            (spend.cost_usd.unwrap_or(0.0), cap, spend.estimated)
        });
        let text = reports::cost(&reports::UsageReport {
            by_source: runtime.state.usage_ledger().snapshot(),
            by_model: runtime.state.usage_ledger().by_model(),
            budget,
        });
        self.app.transcript.notice(text);
    }

    /// `/recap`: the ledger's account of the session; it takes no argument.
    pub(crate) fn recap(&mut self, runtime: &AgentRuntime) {
        let recap = runtime.session.ledger.view().recap();
        let goal = runtime
            .session
            .goal()
            .status(runtime.tree_spend())
            .active
            .map(|active| active.condition);
        let subagents_running = runtime
            .state
            .agents()
            .rows()
            .iter()
            .filter(|row| row.status.is_running())
            .count();
        let text = reports::recap(&reports::RecapInput {
            recap: &recap,
            goal: goal.as_deref(),
            subagents_running,
            mode: runtime.state.mode(),
        });
        self.app.transcript.notice(text);
    }

    pub(crate) fn permissions(&mut self, runtime: &AgentRuntime) {
        let mut text = reports::permissions(
            runtime.state.mode(),
            &runtime.state.rules(),
            &runtime.state.suspended_allow_rules(),
            &runtime.roots(),
            self.user_config.as_deref(),
        );
        if runtime.state.guardian_off() {
            text.push_str("\nguardian is off for this session; these rules are not being enforced");
        }
        self.app.transcript.notice(text);
    }

    /// `/mcp` with no argument: the servers and their state as of now.
    pub(crate) fn mcp(&mut self, runtime: &AgentRuntime) {
        let auth = runtime.mcp_auth().into_iter().collect();
        self.app.transcript.notice(reports::mcp_with_origins(
            &self.mcp_listing(runtime),
            &runtime.config.mcp_origins,
            &auth,
        ));
    }

    pub(crate) fn plugins(&mut self, runtime: &AgentRuntime) {
        let text = match fontaine_sdk::core::plugins::read_registry(runtime.config_dir()) {
            Ok(registry) => reports::plugins(
                &registry,
                &runtime.extensions(),
                &runtime.config.hooks,
                &runtime.config.mcp_servers,
                &runtime.config.mcp_origins,
            ),
            Err(e) => format!("cannot read the plugin registry: {}", chain(&e)),
        };
        self.app.transcript.notice(text);
    }

    /// `/copy`: puts the `n`th latest assistant reply on the clipboard.
    pub(crate) fn copy(&mut self, argument: &str) {
        match commands::copy_reply(argument, self.app.shown(), &mut self.clipboard) {
            Ok(message) => self.app.shown_mut().notice(message),
            Err(e) => self.app.shown_mut().error(e),
        }
    }
}
