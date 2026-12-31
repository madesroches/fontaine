use super::*;
use crate::agents::tree::Limits;
use crate::core::permissions::DenyAll;

fn state_in(dir: &std::path::Path, id: &str) -> Arc<SessionState> {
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
        session_id: id.into(),
        mode,
        scope: Arc::new(Scope::new(dir.to_path_buf(), [])),
        deny: Vec::new(),
        ask: Vec::new(),
        allow: Vec::new(),
        ledger: Arc::new(Ledger::create(dir).unwrap()),
        audit: Arc::new(AuditLog::create(dir, id).unwrap()),
        approver: Arc::new(DenyAll),
        home: None,
        protected_dirs: Vec::new(),
        scratch: None,
        memory_root: None,
        guardian: no_guardian(),
        auto: AutoContext::default(),
        agents: agents.clone(),
        agent_types: Arc::new(Live::new(AgentTypes::builtin())),
        reveal_mcp_names: false,
        auto_edits: AutoEdits::default(),
        effort: None,
        retry: crate::core::retry::RetryPolicy::default(),
    }))
}

#[test]
fn the_trees_root_posture_follows_the_states_mode_cell() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path(), "posture");
    assert_eq!(state.agents().root_posture_now().mode, Ladder::Auto);
    state
        .set_mode(PermissionMode::Manual, AfkSource::Command, None)
        .unwrap();
    assert_eq!(state.agents().root_posture_now().mode, Ladder::Manual);
}

#[test]
fn a_call_that_does_not_count_records_its_id_and_leaves_the_count_alone() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path(), "calls");
    state.set_current_call("agent-1", "call-1".into(), true);
    assert_eq!(state.tool_calls_of("agent-1"), 1);
    assert_eq!(state.current_call("agent-1").as_deref(), Some("call-1"));

    state.set_current_call("agent-1", "call-2".into(), false);
    assert_eq!(state.tool_calls_of("agent-1"), 1);
    assert_eq!(state.current_call("agent-1").as_deref(), Some("call-2"));
    assert_eq!(state.tool_calls_of("agent-2"), 0);
}

#[test]
fn a_handback_is_recorded_read_taken_once_and_kept_per_agent() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path(), "handback");
    assert_eq!(state.handback_of("agent-1"), None);
    state.set_handback("agent-1", "the report".into());
    assert_eq!(state.handback_of("agent-1").as_deref(), Some("the report"));
    assert_eq!(state.handback_of("agent-2"), None);
    assert_eq!(
        state.take_handback("agent-1").as_deref(),
        Some("the report")
    );
    assert_eq!(state.handback_of("agent-1"), None);
    assert_eq!(state.take_handback("agent-1"), None);
}

const HINT: &str = "chain, pipe, redirect or substitution";

fn refusal_of(command: &str) -> Option<String> {
    let restrictions = ChildRestrictions {
        only: vec![crate::core::permission_rules::parse_rule("shell(cargo clippy *)").unwrap()],
        deny: Vec::new(),
    };
    let scope = Scope::new(PathBuf::from("/home/me/proj"), []);
    let args = serde_json::json!({ "command": command });
    let call = CallContext {
        tool: "shell",
        args: &args,
        scope: &scope,
        home: None,
    };
    restriction_on(&restrictions, &call)
}

#[test]
fn a_compound_of_an_allowed_command_is_refused_with_the_cause() {
    for command in [
        "cargo clippy --all-targets -- -D warnings 2>&1 | tail -60",
        "cargo clippy | tail",
        "cargo clippy && echo done",
        "cargo clippy > out.txt",
        "cd /home/me/proj && cargo clippy 2>&1 | tail",
        "$(cargo clippy)",
        "echo $(cargo clippy)",
    ] {
        let message = refusal_of(command).unwrap_or_else(|| panic!("{command} was allowed"));
        assert!(message.contains(HINT), "{command}: {message}");
        assert!(message.contains("only as `shell(cargo clippy *)`"));
    }
}

#[test]
fn a_command_that_cannot_be_read_as_an_allowed_one_keeps_the_plain_refusal() {
    for command in [
        "rm x",
        "cargo clippy $(foo)",
        "$X cargo clippy",
        "cargo clippy 'unterminated",
        "rm x | tail",
        "A=b cargo clippy",
        "RUST_BACKTRACE=1 cargo clippy",
    ] {
        let message = refusal_of(command).unwrap_or_else(|| panic!("{command} was allowed"));
        assert!(!message.contains(HINT), "{command}: {message}");
        assert!(message.contains("only as `shell(cargo clippy *)`"));
    }
}

#[test]
fn a_bare_allowed_command_is_not_restricted() {
    assert_eq!(refusal_of("cargo clippy --all-targets"), None);
}

#[test]
#[should_panic(expected = "the loop breaker lock is not poisoned")]
fn a_poisoned_breaker_panics_instead_of_deciding() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path(), "poison-test");
    let holder = state.clone();
    let _ = std::thread::spawn(move || {
        let _held = holder.breaker.lock().unwrap();
        panic!("poison the breaker");
    })
    .join();
    state.auto_paused();
}

#[test]
fn a_filed_bug_report_reaches_the_ledger_and_the_audit_log() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path(), "bug-test");
    state.record_bug_report("gh", "minimal", "https://github.com/o/r/issues/1");
    let entries = state.ledger.read().unwrap();
    assert!(entries.iter().any(|e| matches!(
        &e.record,
        Record::BugReport { method, level, url }
            if method == "gh" && level == "minimal" && url.ends_with("/issues/1")
    )));
    let audit = state.audit.read().unwrap();
    let record = audit.iter().find(|r| r.tool == "bug").unwrap();
    assert_eq!(record.tier, Tier::BugReport);
    assert_eq!(record.decision, Decision::Allow);
    assert_eq!(record.rule.as_deref(), Some("bug_report"));
}
