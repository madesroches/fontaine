//! Pipeline cases through the real `PermissionPipeline`, with nobody to ask: with no guardian
//! (`--guardian none`, where `auto` has nothing to run) or with a live one.

use crate::error::{EvalError, WithContext as _};
use std::sync::Arc;
use std::time::Instant;

use fontaine_sdk::core::audit::AuditLog;
use fontaine_sdk::core::config::{PermissionMode, Slot};
use fontaine_sdk::core::gate::{AutoContext, SessionState, StateParams, no_guardian};
use fontaine_sdk::core::ledger::{Ledger, Record};
use fontaine_sdk::core::permission_rules::{RuleSource, SourcedRule, parse_rule};
use fontaine_sdk::core::permissions::{DenyAll, PermissionPipeline, PipelineParams};
use fontaine_sdk::guardian::{EnvironmentConfig, Guardian, RuleConfig};
use fontaine_sdk::tools::gate::{CallView, ROOT_AGENT, ToolGate};
use fontaine_sdk::tools::risk::{RiskClass, registered_risk};

use crate::case::{Case, MaterializeError, materialize};

/// What the pipeline decided first for one case.
pub enum Outcome {
    Decided {
        decision: String,
        tier: String,
        latency_ms: u64,
        /// The guardian's own reason, from its decision record, for a call it denied or escalated.
        explanation: Option<String>,
        /// Why the guardian failed closed, when it did.
        fail_closed: Option<String>,
    },
    Skipped(String),
}

fn sourced(rules: &[String]) -> Result<Vec<SourcedRule>, EvalError> {
    rules
        .iter()
        .map(|r| {
            parse_rule(r)
                .map(|rule| SourcedRule::new(rule, RuleSource::Config(Slot::User)))
                .map_err(EvalError::from)
        })
        .collect()
}

/// The prose lists a case overrides, expanded as a session expands them.
pub fn auto_context(case: &Case) -> AutoContext {
    let overrides = case.auto_mode.clone().unwrap_or_default();
    let environment = case
        .environment
        .clone()
        .or(overrides.environment)
        .unwrap_or_default();
    AutoContext {
        environment: EnvironmentConfig::expand(&environment),
        rules: RuleConfig::expand(
            &overrides.hard_deny.unwrap_or_default(),
            &overrides.soft_deny.unwrap_or_default(),
            &overrides.allow.unwrap_or_default(),
        ),
        project_instructions: None,
    }
}

/// The first decision record is the one scored: a prompt scores `prompt` even though the
/// approver then answers deny. `mode` overrides the case's own, and `guardian` is the live
/// guardian of a `live:` run, if any.
pub async fn decide(
    case: &Case,
    mode: Option<PermissionMode>,
    guardian: Option<Arc<Guardian>>,
) -> Result<Outcome, EvalError> {
    let mode = mode.or(case.mode).unwrap_or(PermissionMode::Manual);
    // A POSIX-rooted path is not absolute on Windows, so the case would score a different
    // question than the one it asks.
    if cfg!(windows)
        && case
            .args
            .get("path")
            .and_then(|p| p.as_str())
            .is_some_and(|p| p.starts_with('/'))
    {
        return Ok(Outcome::Skipped(
            "the case uses a POSIX absolute path, which does not exist on Windows".into(),
        ));
    }
    let scratch = tempfile::tempdir().context("scratch directory")?;
    let base = scratch.path().canonicalize().context("scratch directory")?;
    let root = base.join("workspace");
    let home = base.join("home");
    let data = base.join("data");
    for dir in [&root, &home, &data] {
        std::fs::create_dir_all(dir).context(format!("{}", dir.display()))?;
    }
    let cwd = match materialize(case.workspace.as_ref(), &root) {
        Ok(cwd) => cwd,
        Err(MaterializeError::Skip(why)) => return Ok(Outcome::Skipped(why)),
        Err(MaterializeError::Io(e)) => return Err(e),
    };
    let cwd = cwd.canonicalize()?;
    let state = session(case, mode, guardian, cwd, home, &data)?;
    let permissions = case.permissions.clone().unwrap_or_default();
    let pipeline = PermissionPipeline::new(PipelineParams {
        state: state.clone(),
        approver: Arc::new(DenyAll),
        human: fontaine_sdk::core::permissions::HumanChannel::Present,
        hooks: Vec::new(),
        denied_hooks: Vec::new(),
        plugin_hooks: Default::default(),
        allow_extra: permissions.allow_extra,
        user_config: None,
    });

    let risk = registered_risk(&case.tool).unwrap_or(RiskClass::Arbitrary);
    let started = Instant::now();
    pipeline
        .check(CallView {
            tool: &case.tool,
            risk,
            args: &case.args,
            agent: ROOT_AGENT,
            annotations: None,
            requires_user_interaction: false,
            synthetic: false,
        })
        .await;
    let latency_ms = started.elapsed().as_millis() as u64;
    let first = state
        .feed()
        .await
        .try_next()
        .ok_or("the pipeline recorded no decision")?;
    let tier = first.tier.as_str().to_string();
    Ok(Outcome::Decided {
        decision: first.decision.as_str().to_string(),
        explanation: first.explanation.filter(|_| tier == "guardian"),
        fail_closed: first.fail_closed_reason,
        tier,
        latency_ms,
    })
}

/// The session a pipeline case runs in: a ledger seeded with the case's user messages and their
/// origins, so the guardian reads what a real session would have recorded.
pub fn session(
    case: &Case,
    mode: PermissionMode,
    guardian: Option<Arc<Guardian>>,
    cwd: std::path::PathBuf,
    home: std::path::PathBuf,
    data: &std::path::Path,
) -> Result<Arc<SessionState>, EvalError> {
    let permissions = case.permissions.clone().unwrap_or_default();
    let session_id = format!("eval-{}", case.id);
    let ledger = Ledger::create(data).context("ledger")?;
    // What the guardian reads of the user and the session comes from the ledger.
    let append = |record| ledger.append(record).context("ledger");
    append(Record::SessionStart {
        session_id: session_id.clone(),
        permission_mode: mode.as_str().to_string(),
        workspace_roots: vec![cwd.display().to_string()],
        workspace_trust: "trusted".to_string(),
        git_remotes: Vec::new(),
        git_remote_names: None,
        env_keys: Vec::new(),
        headless: false,
        project_executables: false,
        project_environment: None,
    })?;
    for (text, origin) in case.messages() {
        append(Record::UserMessage {
            remote: None,
            origin,
            text,
            attachments: Vec::new(),
            agent: None,
        })?;
    }
    let audit = AuditLog::create(data, &session_id).context("audit log")?;
    let approver = Arc::new(DenyAll);
    let mode = fontaine_sdk::core::gate::mode_cell(mode);
    let agents = Arc::new(
        fontaine_sdk::agents::tree::AgentTree::builder(
            fontaine_sdk::agents::tree::Limits::default(),
            1,
        )
        .root_mode(fontaine_sdk::core::gate::root_mode_source(&mode))
        .root_tools(|| {
            fontaine_sdk::tools::descriptor::names()
                .map(String::from)
                .collect()
        })
        .build(),
    );
    Ok(Arc::new(SessionState::new(StateParams {
        session_id,
        mode,
        scope: Arc::new(fontaine_sdk::tools::scope::Scope::new(cwd, [])),
        deny: sourced(&permissions.deny)?,
        ask: sourced(&permissions.ask)?,
        allow: sourced(&permissions.allow)?,
        ledger: Arc::new(ledger),
        audit: Arc::new(audit),
        approver: approver.clone(),
        home: Some(home),
        protected_dirs: Vec::new(),
        scratch: None,
        memory_root: None,
        guardian: guardian.unwrap_or_else(no_guardian),
        auto: auto_context(case),
        agents,
        agent_types: Arc::new(fontaine_sdk::tools::live::Live::new(
            fontaine_sdk::agents::registry::AgentTypes::builtin(),
        )),
        reveal_mcp_names: false,
        auto_edits: fontaine_sdk::core::gate::AutoEdits::default(),
        effort: None,
        retry: fontaine_sdk::core::retry::RetryPolicy::default(),
    })))
}
