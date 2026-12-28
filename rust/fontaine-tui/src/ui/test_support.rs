//! A bare session state for unit tests that need to audit or record without a whole runtime.

use std::sync::Arc;

use fontaine_sdk::agents::tree::{AgentTree, Limits};
use fontaine_sdk::core::audit::AuditLog;
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::gate::{
    AutoContext, SessionState, StateParams, mode_cell, no_guardian, root_mode_source,
};
use fontaine_sdk::core::ledger::Ledger;
use fontaine_sdk::core::permissions::DenyAll;
use fontaine_sdk::tools::scope::Scope;

pub(crate) fn session_state() -> Arc<SessionState> {
    // The directory lives as long as the process: a test keeps its audit log open.
    let dir = tempfile::tempdir().expect("a scratch directory").keep();
    session_state_in(dir)
}

/// The state with its audit log under `dir`, for a test that reads the log back.
pub(crate) fn session_state_in(dir: std::path::PathBuf) -> Arc<SessionState> {
    session_state_with_scratch(dir, None)
}

/// The state with `scratch` as the session's scratch directory.
pub(crate) fn session_state_with_scratch(
    dir: std::path::PathBuf,
    scratch: Option<std::path::PathBuf>,
) -> Arc<SessionState> {
    let mode = mode_cell(PermissionMode::Manual);
    let agents = Arc::new(
        AgentTree::builder(Limits::default(), 1)
            .root_mode(root_mode_source(&mode))
            .root_tools(|| {
                fontaine_sdk::tools::descriptor::names()
                    .map(String::from)
                    .collect()
            })
            .build(),
    );
    Arc::new(SessionState::new(StateParams {
        session_id: "tui-test".into(),
        mode,
        scope: Arc::new(Scope::new(dir.clone(), [])),
        deny: Vec::new(),
        ask: Vec::new(),
        allow: Vec::new(),
        ledger: Arc::new(Ledger::create(&dir).expect("a ledger")),
        audit: Arc::new(AuditLog::create(&dir, "tui-test").expect("an audit log")),
        approver: Arc::new(DenyAll),
        home: None,
        protected_dirs: Vec::new(),
        scratch,
        memory_root: None,
        guardian: no_guardian(),
        auto: AutoContext::default(),
        agents,
        agent_types: Arc::new(fontaine_sdk::tools::live::Live::new(
            fontaine_sdk::agents::registry::AgentTypes::builtin(),
        )),
        reveal_mcp_names: false,
        auto_edits: fontaine_sdk::core::gate::AutoEdits::default(),
        effort: None,
        retry: fontaine_sdk::core::retry::RetryPolicy::default(),
    }))
}
