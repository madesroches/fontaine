use super::*;

#[test]
fn a_ledger_record_with_the_retired_critical_path_tier_still_opens() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(LEDGER_DIR)).unwrap();
    std::fs::write(
        dir.path().join(LEDGER_DIR).join(LEDGER_FILE),
        concat!(
            r#"{"seq":0,"ts_ms":1,"kind":"action","tool":"shell","agent":"main","tier":"critical_path"}"#,
            "\n",
        ),
    )
    .unwrap();
    let entries = Ledger::open(dir.path()).unwrap().read().unwrap();
    assert!(matches!(
        &entries[0].record,
        Record::Action {
            tier: Some(Tier::ProtectedPath),
            ..
        }
    ));
}

#[test]
fn a_ledger_written_before_plan_mode_left_still_opens() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(LEDGER_DIR)).unwrap();
    std::fs::write(
        dir.path().join(LEDGER_DIR).join(LEDGER_FILE),
        concat!(
            r#"{"seq":0,"ts_ms":1,"kind":"afk","on":true,"source":"cycle"}"#,
            "\n",
            r#"{"seq":1,"ts_ms":2,"kind":"action","tool":"write","agent":"main","tier":"plan_block"}"#,
            "\n",
            r#"{"seq":2,"ts_ms":3,"kind":"afk","on":false,"source":"plan"}"#,
            "\n",
        ),
    )
    .unwrap();
    let entries = Ledger::open(dir.path()).unwrap().read().unwrap();
    assert!(matches!(
        &entries[1].record,
        Record::Action {
            tier: Some(Tier::DenyRule),
            ..
        }
    ));
    assert!(matches!(
        &entries[2].record,
        Record::Afk {
            source: AfkSource::Command,
            ..
        }
    ));
}

fn ledger_with_two_messages(dir: &Path) -> PathBuf {
    let ledger = Ledger::create(dir).unwrap();
    for text in ["one", "two"] {
        ledger
            .append(Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: text.into(),
                attachments: Vec::new(),
                agent: None,
            })
            .unwrap();
    }
    ledger.path().to_path_buf()
}

#[test]
fn a_torn_last_line_is_cut_off_and_appends_continue_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_with_two_messages(dir.path());
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("{\"seq\":2,\"ts_ms\":1,\"rec");
    std::fs::write(&path, &text).unwrap();

    let ledger = Ledger::open(dir.path()).unwrap();
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: "three".into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
    drop(ledger);
    let reopened = Ledger::open(dir.path()).unwrap();
    let lines = std::fs::read_to_string(reopened.path()).unwrap();
    assert_eq!(lines.lines().count(), 3);
    assert!(lines.lines().last().unwrap().contains("three"));
}

#[test]
fn a_complete_last_record_without_its_newline_does_not_join_the_next_append() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_with_two_messages(dir.path());
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.trim_end_matches('\n')).unwrap();

    let ledger = Ledger::open(dir.path()).unwrap();
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: "three".into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
    drop(ledger);
    let reopened = Ledger::open(dir.path()).unwrap();
    let lines = std::fs::read_to_string(reopened.path()).unwrap();
    assert_eq!(lines.lines().count(), 3);
}

#[test]
fn a_bad_line_before_the_last_still_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_with_two_messages(dir.path());
    let text = std::fs::read_to_string(&path).unwrap();
    let (first, rest) = text.split_once('\n').unwrap();
    std::fs::write(&path, format!("{first}\nnot json\n{rest}")).unwrap();
    assert!(Ledger::open(dir.path()).is_err());
}

#[test]
fn a_complete_unparseable_last_line_fails_the_open_and_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_with_two_messages(dir.path());
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("{\"seq\":2,\"ts_ms\":1,\"record\":{\"kind\":\"from_the_future\"}}\n");
    std::fs::write(&path, &text).unwrap();
    assert!(Ledger::open(dir.path()).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn a_user_shell_record_round_trips_and_is_not_user_intent() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    for exit_code in [Some(2), None] {
        ledger
            .append(Record::UserShell {
                command: "make".into(),
                exit_code,
                remote: None,
            })
            .unwrap();
    }
    let entries = ledger.read().unwrap();
    assert_eq!(
        entries[0].record,
        Record::UserShell {
            command: "make".into(),
            exit_code: Some(2),
            remote: None,
        }
    );
    assert_eq!(
        entries[1].record,
        Record::UserShell {
            command: "make".into(),
            exit_code: None,
            remote: None,
        }
    );
    assert!(ledger.view().user_messages.is_empty());
}

#[test]
fn a_user_shell_record_decodes_without_remote_and_round_trips_with_it() {
    let old: Record =
        serde_json::from_str(r#"{"kind":"user_shell","command":"make","exit_code":0}"#).unwrap();
    assert_eq!(
        old,
        Record::UserShell {
            command: "make".into(),
            exit_code: Some(0),
            remote: None,
        }
    );
    let sent = Record::UserShell {
        command: "make".into(),
        exit_code: Some(0),
        remote: Some(RemoteSender {
            node: "n1".into(),
            message_id: "m1".into(),
        }),
    };
    let json = serde_json::to_string(&sent).unwrap();
    assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), sent);
}

#[test]
fn a_clear_restarts_the_human_messages_but_keeps_the_workspace_facts() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    ledger
        .append(Record::FileIndex {
            paths: vec!["/w/old.txt".into()],
            truncated: false,
        })
        .unwrap();
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: "before".into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
    ledger
        .append(Record::Action {
            tool: "write".into(),
            agent: "main".into(),
            paths: vec!["/w/new.txt".into()],
            created: vec!["/w/new.txt".into()],
            summary: "s".into(),
            tier: None,
            tool_use_id: None,
            digest: None,
        })
        .unwrap();
    ledger
        .append(Record::Denial {
            tool: "shell".into(),
            agent: "main".into(),
            reason: "r".into(),
            rule: None,
            summary: String::new(),
            tier: None,
            tool_use_id: None,
            digest: None,
            paths: Vec::new(),
            converted: None,
            fail_closed: None,
            explanation: None,
            remote: None,
        })
        .unwrap();
    ledger.append(Record::ContextCleared {}).unwrap();
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: "after".into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
    let check = |ledger: &Ledger| {
        let view = ledger.view();
        assert_eq!(view.user_messages, ["after"]);
        assert_eq!(view.actions.len(), 1);
        assert_eq!(view.denials.len(), 1);
        assert_eq!(view.existence("/w/old.txt"), Existence::PreExisting);
        assert_eq!(view.existence("/w/new.txt"), Existence::CreatedThisSession);
    };
    check(&ledger);
    drop(ledger);
    check(&Ledger::open(dir.path()).unwrap());
}

fn say(ledger: &Ledger, text: &str) {
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: text.into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
}

#[test]
fn a_rewind_trims_the_human_messages_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "one");
    say(&ledger, "two");
    ledger
        .append(Record::Approval {
            tool: "shell".into(),
            agent: "main".into(),
            scope: "once".into(),
            remote: None,
        })
        .unwrap();
    ledger
        .append(Record::Grant {
            rule: "shell(ls)".into(),
        })
        .unwrap();
    ledger
        .append(Record::Denial {
            tool: "shell".into(),
            agent: "main".into(),
            reason: "r".into(),
            rule: None,
            summary: "rm".into(),
            tier: None,
            tool_use_id: None,
            digest: None,
            paths: Vec::new(),
            converted: None,
            fail_closed: None,
            explanation: None,
            remote: None,
        })
        .unwrap();
    say(&ledger, "three");
    ledger
        .append(Record::Rewound {
            turn: 2,
            what: RewindWhat::Both,
            dropped_user_messages: 2,
        })
        .unwrap();
    let check = |ledger: &Ledger| {
        let view = ledger.view();
        assert_eq!(view.user_messages, ["one"]);
        assert_eq!(view.denials.len(), 1);
        // Nothing was removed from the file itself.
        assert_eq!(ledger.read().unwrap().len(), 7);
    };
    check(&ledger);
    drop(ledger);
    check(&Ledger::open(dir.path()).unwrap());
}

#[test]
fn a_code_only_rewind_trims_nothing_and_more_than_held_does_not_underflow() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "one");
    ledger
        .append(Record::Rewound {
            turn: 1,
            what: RewindWhat::Code,
            dropped_user_messages: 0,
        })
        .unwrap();
    assert_eq!(ledger.view().user_messages, ["one"]);
    ledger
        .append(Record::Rewound {
            turn: 1,
            what: RewindWhat::Both,
            dropped_user_messages: 9,
        })
        .unwrap();
    assert!(ledger.view().user_messages.is_empty());
}

fn act(ledger: &Ledger, tool: &str, paths: &[&str]) {
    ledger
        .append(Record::Action {
            tool: tool.into(),
            agent: "main".into(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            created: Vec::new(),
            summary: String::new(),
            tier: None,
            tool_use_id: None,
            digest: None,
        })
        .unwrap();
}

#[test]
fn a_recap_counts_the_whole_session_but_the_messages_since_a_reset() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    assert_eq!(ledger.view().recap(), LedgerRecap::default());
    say(&ledger, "one");
    act(&ledger, "write", &["/w/a.rs"]);
    act(&ledger, "edit", &["/w/a.rs", "/w/b.rs"]);
    act(&ledger, "read", &["/w/c.rs"]);
    act(&ledger, "notebook_edit", &["/w/n.ipynb"]);
    act(&ledger, "shell", &[]);
    act(&ledger, "shell", &[]);
    ledger
        .append(Record::Agent {
            event: "spawned".into(),
            agent: "agent-1".into(),
            parent: None,
            detail: Some("general".into()),
            name: None,
            model: None,
            task: None,
        })
        .unwrap();
    ledger
        .append(Record::Denial {
            tool: "shell".into(),
            agent: "main".into(),
            reason: "r".into(),
            rule: Some("deny(shell)".into()),
            summary: "rm".into(),
            tier: None,
            tool_use_id: None,
            digest: None,
            paths: Vec::new(),
            converted: None,
            fail_closed: None,
            explanation: None,
            remote: None,
        })
        .unwrap();
    let check = |ledger: &Ledger, messages: &[&str]| {
        let recap = ledger.view().recap();
        assert_eq!(recap.user_messages, messages);
        assert_eq!(recap.written, ["/w/a.rs", "/w/b.rs", "/w/n.ipynb"]);
        assert_eq!(
            recap.tools,
            [
                ("shell".to_string(), 2),
                ("edit".to_string(), 1),
                ("notebook_edit".to_string(), 1),
                ("read".to_string(), 1),
                ("write".to_string(), 1),
            ]
        );
        assert_eq!(recap.denials, 1);
        assert_eq!(recap.last_denial.unwrap().rule, "deny(shell)");
        assert_eq!(recap.agents_spawned, 1);
    };
    check(&ledger, &["one"]);
    say(&ledger, "two");
    ledger
        .append(Record::Rewound {
            turn: 2,
            what: RewindWhat::Both,
            dropped_user_messages: 1,
        })
        .unwrap();
    check(&ledger, &["one"]);
    ledger.append(Record::ContextCleared {}).unwrap();
    check(&ledger, &[]);
    drop(ledger);
    check(&Ledger::open(dir.path()).unwrap(), &[]);
}

fn said(ledger: &Ledger, text: &str, agent: Option<&str>) {
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: text.into(),
            attachments: Vec::new(),
            agent: agent.map(str::to_string),
        })
        .unwrap();
}

#[test]
fn a_message_typed_to_an_agent_is_intent_for_it_and_its_descendants_only() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said(&ledger, "main one", None);
    said(&ledger, "to agent-3", Some("agent-3"));
    said(&ledger, "main two", None);
    said(&ledger, "to agent-4", Some("agent-4"));
    let view = ledger.view();
    assert_eq!(view.user_messages, ["main one", "main two"]);
    let ancestry = |ids: &[&str]| -> Vec<String> { ids.iter().map(|s| s.to_string()).collect() };
    // The root hears only the main conversation.
    assert_eq!(view.intent_for(&[]), ["main one", "main two"]);
    // agent-3 hears main and itself, in the order typed; its sibling's words are not its own.
    assert_eq!(
        view.intent_for(&ancestry(&["agent-3"])),
        ["main one", "to agent-3", "main two"]
    );
    // A child of agent-3 inherits what was typed to its ancestor.
    assert_eq!(
        view.intent_for(&ancestry(&["agent-5", "agent-3"])),
        ["main one", "to agent-3", "main two"]
    );
    assert_eq!(
        view.intent_for(&ancestry(&["agent-4"])),
        ["main one", "main two", "to agent-4"]
    );
}

#[test]
fn the_session_name_follows_the_latest_record_and_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    assert_eq!(ledger.view().session_name, None);
    ledger
        .append(Record::SessionNamed {
            name: "first".into(),
        })
        .unwrap();
    ledger
        .append(Record::SessionNamed {
            name: "second".into(),
        })
        .unwrap();
    assert_eq!(ledger.view().session_name.as_deref(), Some("second"));
    drop(ledger);
    let reopened = Ledger::open(dir.path()).unwrap();
    assert_eq!(reopened.view().session_name.as_deref(), Some("second"));
}

#[test]
fn a_record_without_an_agent_loads_as_the_main_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said(&ledger, "old", None);
    let text = std::fs::read_to_string(ledger.path()).unwrap();
    assert!(!text.contains("\"agent\""), "{text}");
    drop(ledger);
    let reopened = Ledger::open(dir.path()).unwrap();
    assert_eq!(reopened.view().user_messages, ["old"]);
    assert!(reopened.view().agent_messages.is_empty());
    let legacy: Record =
        serde_json::from_str(r#"{"kind":"user_message","text":"legacy"}"#).unwrap();
    assert_eq!(
        legacy,
        Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: "legacy".into(),
            attachments: Vec::new(),
            agent: None
        }
    );
}

#[test]
fn a_rewind_drops_agent_messages_typed_after_the_first_dropped_main_one() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said(&ledger, "one", None);
    said(&ledger, "kept for agent", Some("agent-1"));
    said(&ledger, "two", None);
    said(&ledger, "dropped for agent", Some("agent-1"));
    said(&ledger, "three", None);
    ledger
        .append(Record::Rewound {
            turn: 2,
            what: crate::core::checkpoint::RewindWhat::Conversation,
            dropped_user_messages: 2,
        })
        .unwrap();
    let view = ledger.view();
    assert_eq!(view.user_messages, ["one"]);
    let kept: Vec<&str> = view
        .agent_messages
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(kept, ["kept for agent"]);
}

#[test]
fn a_clear_forgets_what_was_typed_to_agents_too() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said(&ledger, "to agent", Some("agent-1"));
    ledger.append(Record::ContextCleared {}).unwrap();
    assert!(ledger.view().agent_messages.is_empty());
}

fn said_as(ledger: &Ledger, text: &str, origin: MessageOrigin) {
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin,
            text: text.into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
}

fn replied(ledger: &Ledger, text: &str) {
    ledger
        .append(Record::AgentReply { text: text.into() })
        .unwrap();
}

fn pair(ledger: &Ledger, ancestry: &[&str]) -> Option<String> {
    let ancestry: Vec<String> = ancestry.iter().map(|s| s.to_string()).collect();
    ledger
        .view()
        .reply_before_last(&ancestry, None)
        .map(str::to_string)
}

#[test]
fn the_reply_directly_before_the_latest_prompt_pairs_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "rebase it", MessageOrigin::Prompt);
    assert_eq!(pair(&ledger, &[]), None, "no reply yet");
    replied(&ledger, "Shall I force-push?");
    assert_eq!(pair(&ledger, &[]), None, "the latest message came first");
    said_as(&ledger, "yes", MessageOrigin::Prompt);
    assert_eq!(pair(&ledger, &[]).as_deref(), Some("Shall I force-push?"));
    replied(&ledger, "Pushed.");
    said_as(&ledger, "thanks", MessageOrigin::Prompt);
    assert_eq!(pair(&ledger, &[]).as_deref(), Some("Pushed."));
}

#[test]
fn another_user_message_in_between_leaves_nothing_to_pair() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "task", MessageOrigin::Prompt);
    replied(&ledger, "Shall I?");
    said_as(&ledger, "wait", MessageOrigin::Other);
    said_as(&ledger, "yes", MessageOrigin::Prompt);
    assert_eq!(pair(&ledger, &[]), None);
}

#[test]
fn a_message_typed_to_a_subagent_after_it_unpairs_even_when_the_text_matches() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "task", MessageOrigin::Prompt);
    replied(&ledger, "Shall I?");
    said_as(&ledger, "yes", MessageOrigin::Prompt);
    assert_eq!(pair(&ledger, &["agent-1"]).as_deref(), Some("Shall I?"));
    said(&ledger, "yes", Some("agent-1"));
    assert_eq!(pair(&ledger, &["agent-1"]), None);
    assert_eq!(pair(&ledger, &[]).as_deref(), Some("Shall I?"));
    assert_eq!(pair(&ledger, &["agent-2"]).as_deref(), Some("Shall I?"));
}

#[test]
fn several_replies_at_one_position_pair_the_last() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "task", MessageOrigin::Prompt);
    replied(&ledger, "first answer");
    replied(&ledger, "answer to a harness-started turn");
    said_as(&ledger, "yes", MessageOrigin::Prompt);
    assert_eq!(
        pair(&ledger, &[]).as_deref(),
        Some("answer to a harness-started turn")
    );
}

#[test]
fn a_dialog_answer_or_steered_message_never_pairs() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "task", MessageOrigin::Prompt);
    replied(&ledger, "Shall I?");
    // A harness-started turn asks a question, and the answer lands while the older reply is
    // the last one recorded.
    said_as(
        &ledger,
        "Answered the agent's question \"Q\": picked \"a\"",
        MessageOrigin::Dialog,
    );
    assert_eq!(pair(&ledger, &[]), None);
    said_as(&ledger, "yes, steered mid-turn", MessageOrigin::Other);
    assert_eq!(pair(&ledger, &[]), None);
}

#[test]
fn a_message_from_a_ledger_without_origins_never_pairs() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "task", MessageOrigin::Prompt);
    replied(&ledger, "Shall I?");
    let legacy: Record = serde_json::from_str(r#"{"kind":"user_message","text":"yes"}"#).unwrap();
    ledger.append(legacy).unwrap();
    assert_eq!(pair(&ledger, &[]), None);
}

#[test]
fn a_clear_drops_the_replies_and_a_rewind_keeps_those_at_or_before_the_kept_prompts() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "one", MessageOrigin::Prompt);
    replied(&ledger, "answer one");
    said_as(&ledger, "two", MessageOrigin::Prompt);
    replied(&ledger, "answer two");
    said_as(&ledger, "three", MessageOrigin::Prompt);
    replied(&ledger, "answer three");
    ledger
        .append(Record::Rewound {
            turn: 2,
            what: crate::core::checkpoint::RewindWhat::Conversation,
            dropped_user_messages: 2,
        })
        .unwrap();
    {
        let view = ledger.view();
        assert_eq!(view.user_messages, ["one"]);
        let kept: Vec<&str> = view.agent_replies.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(kept, ["answer one"]);
    }
    said_as(&ledger, "retry", MessageOrigin::Prompt);
    assert_eq!(pair(&ledger, &[]).as_deref(), Some("answer one"));
    ledger.append(Record::ContextCleared {}).unwrap();
    assert!(ledger.view().agent_replies.is_empty());
    assert_eq!(pair(&ledger, &[]), None);
}

#[test]
fn replies_and_origins_replay_from_a_persisted_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "task", MessageOrigin::Prompt);
    replied(&ledger, "Shall I?");
    said_as(&ledger, "yes", MessageOrigin::Prompt);
    drop(ledger);
    let reopened = Ledger::open(dir.path()).unwrap();
    assert_eq!(pair(&reopened, &[]).as_deref(), Some("Shall I?"));
}

fn denied(ledger: &Ledger, agent: &str, summary: &str) {
    ledger
        .append(Record::Denial {
            tool: "shell".into(),
            agent: agent.into(),
            reason: "r".into(),
            rule: Some("deny(shell)".into()),
            summary: summary.into(),
            tier: None,
            tool_use_id: None,
            digest: None,
            paths: Vec::new(),
            converted: None,
            fail_closed: None,
            explanation: None,
            remote: None,
        })
        .unwrap();
}

fn chain(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

fn summaries(view: &LedgerView, caller: &str, ids: &[&str]) -> Vec<String> {
    view.lineage_denials(caller, &chain(ids))
        .into_iter()
        .map(|d| d.summary.clone())
        .collect()
}

#[test]
fn a_spawn_records_where_the_conversation_stood_and_a_resume_moves_it() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "one");
    denied(&ledger, ROOT_AGENT, "d0");
    ledger
        .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
        .unwrap();
    say(&ledger, "two");
    say(&ledger, "three");
    let position = |ledger: &Ledger| {
        let view = ledger.view();
        let at = &view.agents[0];
        (at.intent_upto, at.turn_at_spawn, at.denials_at_spawn)
    };
    assert_eq!(position(&ledger), (1, 1, 1));
    assert_eq!(ledger.view().main_turns, 3);
    ledger
        .append(agent_event("resumed", "agent-1", None, None))
        .unwrap();
    assert_eq!(position(&ledger), (3, 3, 1));
    drop(ledger);
    let reopened = Ledger::open(dir.path()).unwrap();
    assert_eq!(reopened.view().agents[0].intent_upto, 3);
}

#[test]
fn a_resumed_ancestor_never_moves_a_descendants_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "one");
    denied(&ledger, ROOT_AGENT, "d0");
    ledger
        .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
        .unwrap();
    say(&ledger, "two");
    ledger
        .append(agent_event("spawned", "agent-3", Some("agent-1"), None))
        .unwrap();
    say(&ledger, "three");
    let point = |ledger: &Ledger, id: &str| {
        let view = ledger.view();
        let at = view.agents.iter().find(|a| a.id == id).unwrap().clone();
        (at.intent_upto, at.turn_at_spawn, at.denials_at_spawn)
    };
    assert_eq!(point(&ledger, "agent-3"), (1, 2, 1));
    ledger
        .append(agent_event("resumed", "agent-3", None, None))
        .unwrap();
    say(&ledger, "four");
    assert_eq!(
        point(&ledger, "agent-3"),
        (1, 3, 1),
        "bounded by its parent"
    );
    ledger
        .append(agent_event("resumed", "agent-1", None, None))
        .unwrap();
    assert_eq!(
        point(&ledger, "agent-1"),
        (4, 4, 1),
        "its own cutoff moves forward"
    );
    assert_eq!(point(&ledger, "agent-3"), (1, 3, 1));
    let view = ledger.view();
    let third = view.agents.iter().find(|a| a.id == "agent-3").unwrap();
    assert_eq!(third.top_turn_at_spawn, 1, "the line above is as it was");
}

#[test]
fn a_clear_zeroes_the_cutoff_and_a_rewind_clamps_it() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "one");
    say(&ledger, "two");
    ledger
        .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
        .unwrap();
    ledger
        .append(Record::Rewound {
            turn: 2,
            what: RewindWhat::Both,
            dropped_user_messages: 1,
        })
        .unwrap();
    assert_eq!(ledger.view().agents[0].intent_upto, 1);
    ledger.append(Record::ContextCleared {}).unwrap();
    say(&ledger, "after the clear");
    let view = ledger.view();
    assert_eq!(view.agents[0].intent_upto, 0);
    assert_eq!(view.main_turns, 3, "a clear never reuses a turn number");
    assert!(
        view.intent_with_origin(&chain(&["agent-1"]), Some(0))
            .is_empty()
    );
    assert_eq!(
        view.later_main_messages(Some(0)),
        [("after the clear".to_string(), MessageOrigin::Other)]
    );
}

#[test]
fn a_cutoff_keeps_the_chain_views_words_wherever_they_fall() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "main one");
    say(&ledger, "main two");
    say(&ledger, "main three");
    let view = ledger.view();
    let got = |view: &LedgerView, upto| -> Vec<String> {
        view.intent_with_origin(&chain(&["agent-1"]), upto)
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    };
    assert_eq!(got(&view, Some(2)), ["main one", "main two"]);
    drop(view);
    said(&ledger, "to agent-1", Some("agent-1"));
    say(&ledger, "main four");
    let view = ledger.view();
    assert_eq!(got(&view, Some(2)), ["main one", "main two", "to agent-1"]);
    assert_eq!(
        view.later_main_messages(Some(2))
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        ["main three", "main four"]
    );
    assert!(view.later_main_messages(None).is_empty());
}

#[test]
fn the_reply_pairing_stops_at_the_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "rebase it", MessageOrigin::Prompt);
    replied(&ledger, "Shall I force-push?");
    said_as(&ledger, "yes", MessageOrigin::Prompt);
    let upto = Some(ledger.view().user_messages.len());
    replied(&ledger, "Pushed. Anything else?");
    said_as(&ledger, "yes please", MessageOrigin::Prompt);
    let view = ledger.view();
    let ids = chain(&["agent-1"]);
    assert_eq!(
        view.reply_before_last(&ids, upto),
        Some("Shall I force-push?")
    );
    assert_eq!(
        view.reply_before_last(&[], None),
        Some("Pushed. Anything else?")
    );
    drop(view);
    said(&ledger, "steer", Some("agent-1"));
    let view = ledger.view();
    assert_eq!(view.reply_before_last(&ids, upto), None);
    assert_eq!(
        view.reply_before_last(&chain(&["agent-2"]), upto),
        Some("Shall I force-push?")
    );
}

#[test]
fn a_dialog_answer_is_not_a_main_turn() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    said_as(&ledger, "do it", MessageOrigin::Prompt);
    denied(&ledger, ROOT_AGENT, "denied");
    said_as(&ledger, "answered", MessageOrigin::Dialog);
    said_as(&ledger, "do it anyway", MessageOrigin::Prompt);
    let view = ledger.view();
    assert_eq!(view.main_turns, 2);
    assert_eq!(summaries(&view, ROOT_AGENT, &[]), ["denied"]);
}

#[test]
fn the_root_sees_its_own_and_its_descendants_denials_for_two_turns() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "t1");
    denied(&ledger, ROOT_AGENT, "old");
    say(&ledger, "t2");
    denied(&ledger, "agent-1", "child");
    say(&ledger, "t3");
    let view = ledger.view();
    assert_eq!(summaries(&view, ROOT_AGENT, &[]), ["child"]);
    drop(view);
    denied(&ledger, ROOT_AGENT, "own");
    assert_eq!(summaries(&ledger.view(), ROOT_AGENT, &[]), ["child", "own"]);
}

#[test]
fn a_subagent_sees_its_lineage_and_not_its_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "t1");
    denied(&ledger, ROOT_AGENT, "root before");
    ledger
        .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
        .unwrap();
    denied(&ledger, ROOT_AGENT, "root after");
    denied(&ledger, "agent-1", "own before child");
    ledger
        .append(agent_event("spawned", "agent-3", Some("agent-1"), None))
        .unwrap();
    denied(&ledger, "agent-1", "parent after child");
    ledger
        .append(agent_event("spawned", "agent-2", Some(ROOT_AGENT), None))
        .unwrap();
    denied(&ledger, "agent-2", "sibling");
    denied(&ledger, "agent-3", "grandchild");
    for _ in 0..4 {
        say(&ledger, "later");
    }
    denied(&ledger, "agent-1", "own much later");
    let view = ledger.view();
    // agent-1: its own always and its descendants'; the root's only from before its spawn,
    // and only inside the window at its spawn.
    assert_eq!(
        summaries(&view, "agent-1", &["agent-1"]),
        [
            "root before",
            "own before child",
            "parent after child",
            "grandchild",
            "own much later"
        ]
    );
    // agent-3: its own, its parent's from before it was spawned, the root's from before
    // agent-1 was.
    assert_eq!(
        summaries(&view, "agent-3", &["agent-3", "agent-1"]),
        ["root before", "own before child", "grandchild"]
    );
}

#[test]
fn an_ancestor_outside_the_spawn_window_and_a_link_without_a_record() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    say(&ledger, "t1");
    denied(&ledger, ROOT_AGENT, "stale");
    say(&ledger, "t2");
    say(&ledger, "t3");
    denied(&ledger, ROOT_AGENT, "fresh");
    ledger
        .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
        .unwrap();
    let view = ledger.view();
    assert_eq!(summaries(&view, "agent-1", &["agent-1"]), ["fresh"]);
    // With no spawned record nothing bounds the ancestors' denials.
    assert_eq!(
        summaries(&view, "agent-9", &["agent-9"]),
        ["stale", "fresh"]
    );
    let live = summaries(&view, "agent-1", &["agent-1"]);
    drop(view);
    drop(ledger);
    assert_eq!(
        live,
        summaries(
            &Ledger::open(dir.path()).unwrap().view(),
            "agent-1",
            &["agent-1"]
        )
    );
}

fn agent_event(event: &str, agent: &str, parent: Option<&str>, detail: Option<&str>) -> Record {
    Record::Agent {
        event: event.into(),
        agent: agent.into(),
        parent: parent.map(str::to_string),
        detail: detail.map(str::to_string),
        name: None,
        model: None,
        task: None,
    }
}

#[test]
fn agent_records_fold_into_spawn_order_with_the_finished_status() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    ledger
        .append(agent_event(
            "spawned",
            "agent-1",
            Some("main"),
            Some("worker"),
        ))
        .unwrap();
    ledger
        .append(agent_event(
            "spawned",
            "agent-2",
            Some("agent-1"),
            Some("explore"),
        ))
        .unwrap();
    ledger
        .append(agent_event("finished", "agent-1", None, Some("done")))
        .unwrap();
    let check = |ledger: &Ledger| {
        let view = ledger.view();
        assert_eq!(
            view.agents,
            [
                AgentRecord {
                    id: "agent-1".into(),
                    name: "agent-1".into(),
                    parent: Some("main".into()),
                    agent_type: "worker".into(),
                    model: None,
                    task: None,
                    ended: Some("done".into()),
                    intent_upto: 0,
                    turn_at_spawn: 0,
                    denials_at_spawn: 0,
                    top_turn_at_spawn: 0,
                    ancestor_denials: vec![0],
                },
                AgentRecord {
                    id: "agent-2".into(),
                    name: "agent-2".into(),
                    parent: Some("agent-1".into()),
                    agent_type: "explore".into(),
                    model: None,
                    task: None,
                    ended: None,
                    intent_upto: 0,
                    turn_at_spawn: 0,
                    denials_at_spawn: 0,
                    top_turn_at_spawn: 0,
                    ancestor_denials: vec![0, 0],
                },
            ]
        );
        assert_eq!(view.next_agent, 3);
    };
    check(&ledger);
    drop(ledger);
    check(&Ledger::open(dir.path()).unwrap());
}

#[test]
fn a_spawn_record_carries_the_model_and_a_retired_end_marks_the_agent_final() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    ledger
        .append(Record::Agent {
            event: "spawned".into(),
            agent: "agent-1".into(),
            parent: Some("root".into()),
            detail: Some("worker".into()),
            name: Some("w".into()),
            model: Some("acct/model".into()),
            task: None,
        })
        .unwrap();
    ledger
        .append(agent_event("finished", "agent-1", None, Some("done")))
        .unwrap();
    assert_eq!(ledger.view().agents[0].model.as_deref(), Some("acct/model"));
    assert_eq!(ledger.view().agents[0].ended.as_deref(), Some("done"));
    ledger
        .append(agent_event("finished", "agent-1", None, Some("retired")))
        .unwrap();
    assert_eq!(ledger.view().agents[0].ended.as_deref(), Some("retired"));
}

#[test]
fn a_spawn_record_carries_its_name_and_a_legacy_one_falls_back_to_the_id() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    ledger
        .append(Record::Agent {
            event: "spawned".into(),
            agent: "agent-1".into(),
            parent: Some("root".into()),
            detail: Some("worker".into()),
            name: Some("survey-tech-debt".into()),
            model: None,
            task: None,
        })
        .unwrap();
    let legacy: Record = serde_json::from_str(
        r#"{"kind":"agent","event":"spawned","agent":"agent-2","parent":"root","detail":"worker"}"#,
    )
    .unwrap();
    ledger.append(legacy).unwrap();
    let check = |ledger: &Ledger| {
        let names: Vec<String> = ledger
            .view()
            .agents
            .iter()
            .map(|a| a.name.clone())
            .collect();
        assert_eq!(names, ["survey-tech-debt", "agent-2"]);
    };
    check(&ledger);
    drop(ledger);
    check(&Ledger::open(dir.path()).unwrap());
}

#[test]
fn a_spawn_record_carries_its_task_and_one_without_serializes_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    let mut spawned = agent_event("spawned", "agent-1", Some("root"), Some("worker"));
    if let Record::Agent { task, .. } = &mut spawned {
        *task = Some("merge the two crates".into());
    }
    ledger.append(spawned).unwrap();
    ledger
        .append(agent_event(
            "spawned",
            "agent-2",
            Some("root"),
            Some("worker"),
        ))
        .unwrap();
    let legacy: Record = serde_json::from_str(
        r#"{"kind":"agent","event":"spawned","agent":"agent-3","parent":"root","detail":"worker"}"#,
    )
    .unwrap();
    ledger.append(legacy).unwrap();
    let check = |ledger: &Ledger| {
        let tasks: Vec<Option<String>> = ledger
            .view()
            .agents
            .iter()
            .map(|a| a.task.clone())
            .collect();
        assert_eq!(
            tasks,
            [Some("merge the two crates".to_string()), None, None]
        );
    };
    check(&ledger);
    drop(ledger);
    check(&Ledger::open(dir.path()).unwrap());
    let without = serde_json::to_string(&agent_event("spawned", "agent-2", None, None)).unwrap();
    assert!(!without.contains("task"), "{without}");
}

#[test]
fn next_agent_ignores_non_conforming_ids_and_an_empty_ledger_starts_at_one() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    assert_eq!(ledger.view().next_agent, 1);
    ledger
        .append(agent_event("spawned", "custom-x", None, Some("worker")))
        .unwrap();
    ledger
        .append(agent_event(
            "spawned",
            "agent-7",
            Some("main"),
            Some("worker"),
        ))
        .unwrap();
    ledger
        .append(agent_event(
            "spawned",
            "agent-2",
            Some("main"),
            Some("worker"),
        ))
        .unwrap();
    assert_eq!(ledger.view().next_agent, 8);
    assert_eq!(ledger.view().agents.len(), 3);
}

#[test]
fn a_finished_then_resumed_agent_is_unfinished_until_a_new_finished_record() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    ledger
        .append(agent_event(
            "spawned",
            "agent-1",
            Some("main"),
            Some("worker"),
        ))
        .unwrap();
    ledger
        .append(agent_event("finished", "agent-1", None, Some("done")))
        .unwrap();
    ledger
        .append(agent_event("resumed", "agent-1", None, None))
        .unwrap();
    assert_eq!(ledger.view().agents[0].ended, None);
    // The session crashed mid-second-run: still unfinished, not the stale done.
    drop(ledger);
    let reopened = Ledger::open(dir.path()).unwrap();
    assert_eq!(reopened.view().agents[0].ended, None);
    assert_eq!(reopened.view().next_agent, 2);
}

fn remote() -> RemoteSender {
    RemoteSender {
        node: "node-1234567890abcdef".into(),
        message_id: "msg-1".into(),
    }
}

#[test]
fn a_user_message_with_and_without_a_remote_sender_round_trips() {
    let old = r#"{"kind":"user_message","text":"hi"}"#;
    let parsed: Record = serde_json::from_str(old).unwrap();
    assert!(matches!(&parsed, Record::UserMessage { remote: None, text, .. } if text == "hi"));
    // A record without a sender serializes exactly as before the field existed.
    assert_eq!(serde_json::to_string(&parsed).unwrap(), old);

    let with = Record::UserMessage {
        text: "from afar".into(),
        attachments: Vec::new(),
        agent: None,
        origin: MessageOrigin::Other,
        remote: Some(remote()),
    };
    let json = serde_json::to_string(&with).unwrap();
    assert!(json.contains(r#""remote":{"node":"node-1234567890abcdef","message_id":"msg-1"}"#));
    assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), with);
}

#[test]
fn an_older_reader_without_the_field_ignores_it() {
    #[derive(Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Older {
        UserMessage { text: String },
        GuardianOff { off: bool },
    }
    let record = Record::UserMessage {
        text: "t".into(),
        attachments: Vec::new(),
        agent: None,
        origin: MessageOrigin::Other,
        remote: Some(remote()),
    };
    let json = serde_json::to_string(&record).unwrap();
    assert!(matches!(
        serde_json::from_str::<Older>(&json).unwrap(),
        Older::UserMessage { text } if text == "t"
    ));
    let off = serde_json::to_string(&Record::GuardianOff {
        off: true,
        remote: Some(remote()),
    })
    .unwrap();
    assert!(matches!(
        serde_json::from_str::<Older>(&off).unwrap(),
        Older::GuardianOff { off: true }
    ));
}

#[test]
fn a_guardian_off_record_with_and_without_a_remote_sender_parses() {
    let old: Record = serde_json::from_str(r#"{"kind":"guardian_off","off":true}"#).unwrap();
    assert_eq!(
        old,
        Record::GuardianOff {
            off: true,
            remote: None
        }
    );
    let new = Record::GuardianOff {
        off: false,
        remote: Some(remote()),
    };
    let json = serde_json::to_string(&new).unwrap();
    assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), new);
}

#[test]
fn an_afk_record_with_and_without_a_remote_sender_parses() {
    let old: Record = serde_json::from_str(r#"{"kind":"afk","on":true,"source":"cycle"}"#).unwrap();
    assert_eq!(
        old,
        Record::Afk {
            on: true,
            source: AfkSource::Cycle,
            remote: None
        }
    );
    assert!(!serde_json::to_string(&old).unwrap().contains("remote"));
    let new = Record::Afk {
        on: false,
        source: AfkSource::Cycle,
        remote: Some(remote()),
    };
    let json = serde_json::to_string(&new).unwrap();
    assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), new);
}

#[test]
fn a_remote_message_enters_the_view_like_any_user_message() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    ledger
        .append(Record::UserMessage {
            text: "from afar".into(),
            attachments: Vec::new(),
            agent: None,
            origin: MessageOrigin::Other,
            remote: Some(remote()),
        })
        .unwrap();
    assert_eq!(ledger.view().user_messages, vec!["from afar"]);
    drop(ledger);
    let reopened = Ledger::open(dir.path()).unwrap();
    assert_eq!(reopened.view().user_messages, vec!["from afar"]);
}

#[test]
fn a_request_failed_record_omits_empty_events_and_reads_old_lines() {
    let bare = serde_json::to_value(Record::RequestFailed {
        agent: "main".into(),
        class: "x".into(),
        message: "m".into(),
        events: Vec::new(),
    })
    .unwrap();
    assert!(bare.get("events").is_none());
    let old: Record = serde_json::from_str(
        r#"{"kind":"request_failed","agent":"main","class":"x","message":"m"}"#,
    )
    .unwrap();
    assert!(matches!(old, Record::RequestFailed { events, .. } if events.is_empty()));
}
