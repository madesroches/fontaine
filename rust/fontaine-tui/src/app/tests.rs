use super::*;
use crate::confirm_prompt::ConfirmPrompt;
use crate::denials::UnavailablePrompt;
use crate::usage_prompt::UsagePausePrompt;

#[test]
fn every_prompt_kind_a_device_cannot_answer_is_named() {
    let kinds = [
        PromptKind::Approval,
        PromptKind::Question,
        PromptKind::Elicitation,
        PromptKind::Server,
        PromptKind::GuardianOff,
        PromptKind::Pairing,
        PromptKind::Bug,
        PromptKind::AfkReview,
        PromptKind::Unavailable,
        PromptKind::UsagePause,
        PromptKind::Skills,
        PromptKind::Plugin,
        PromptKind::SetupReview,
        PromptKind::SetupComposition,
    ];
    // Only Approval and Question are answerable on a device; every other kind
    // must have a specific description.
    for kind in kinds {
        match kind {
            PromptKind::Approval | PromptKind::Question => {
                assert_eq!(host_only_what(kind), None, "{kind:?}");
            }
            _ => {
                let what = host_only_what(kind).unwrap_or_else(|| panic!("{kind:?}"));
                assert!(!what.is_empty() && what != "a prompt", "{kind:?}: {what}");
            }
        }
    }
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> Input {
    Input::Key(KeyEvent::new(code, modifiers))
}

fn app() -> App {
    App::new(PermissionMode::Manual, "m".into())
}

fn decision(
    tool: &str,
    guardian_verdict: Option<&str>,
) -> fontaine_sdk::core::audit::DecisionRecord {
    fontaine_sdk::core::audit::DecisionRecord {
        ts: "t".into(),
        session_id: "s".into(),
        agent_id: "a".into(),
        agent_name: None,
        tool_use_id: None,
        tool: tool.into(),
        args_digest: "d".into(),
        original_args_digest: None,
        tier: fontaine_sdk::core::tier::Tier::Guardian,
        decision: fontaine_sdk::core::audit::Decision::Allow,
        rule: Some("rule".into()),
        confidence: None,
        guardian_model: None,
        latency_ms: 0,
        guardian_profile: None,
        guardian_verdict: guardian_verdict.map(Into::into),
        guardian_cache_hit: None,
        verdict_transport: None,
        guardian_latency_ms: None,
        fail_closed_reason: None,
        screen_risk: None,
        screen_allow_risk: None,
        screen_steering: None,
        screen_scores: None,
        screen_model: None,
        screen_outcome: None,
        screen_latency_ms: None,
        guardian_dropped_input_tokens: None,
        guardian_dropped_provider: None,
        guardian_dropped_model: None,
        guardian_dropped_priced: None,
        permission_mode: "manual".into(),
        headless: false,
        human_channel: "present".into(),
        explanation: None,
        instead: None,
        afk: false,
        converted: None,
    }
}

#[test]
fn a_decision_with_a_guardian_verdict_enters_the_ring() {
    let mut app = app();
    app.push_verdict(&decision("shell", Some("allow")));
    let verdicts = app.recent_verdicts();
    assert_eq!(verdicts.len(), 1);
    assert_eq!(verdicts[0].tool, "shell");
    assert_eq!(verdicts[0].guardian_verdict, "allow");
}

#[test]
fn a_decision_without_a_guardian_verdict_is_skipped() {
    let mut app = app();
    app.push_verdict(&decision("shell", None));
    assert!(app.recent_verdicts().is_empty());
}

#[test]
fn the_verdict_ring_caps_at_five() {
    let mut app = app();
    for i in 0..7 {
        app.push_verdict(&decision(&format!("tool-{i}"), Some("allow")));
    }
    let tools: Vec<String> = app.recent_verdicts().into_iter().map(|v| v.tool).collect();
    assert_eq!(
        tools,
        vec!["tool-2", "tool-3", "tool-4", "tool-5", "tool-6"]
    );
}

fn dialog_on_key_screen() -> AccountsScreen {
    use fontaine_sdk::core::accounts::{AccountRow, SignInState};
    let rows = vec![AccountRow {
        name: "work".into(),
        kind: fontaine_sdk::core::config::AccountKind::named("anthropic"),
        endpoint: "default".into(),
        state: SignInState::NotSignedIn,
    }];
    AccountsScreen::new(rows, Some("work")).0
}

fn plugins_screen() -> PluginsScreen {
    PluginsScreen::new(fontaine_sdk::core::plugin_rows::PluginData {
        plugins: Vec::new(),
        marketplaces: Vec::new(),
        trust_warning: None,
    })
}

fn roles_screen() -> RolesScreen {
    use fontaine_sdk::core::roles::{DefinedIn, RoleRow, RowKind};
    let row = RoleRow {
        name: "coding".into(),
        kind: RowKind::Role,
        builtin: false,
        used_for: None,
        when_undefined: None,
        entries: vec!["a/x".into()],
        resolved: vec!["a/x".into()],
        defined_in: DefinedIn::UserFile,
        used_by: Vec::new(),
        fallback_files: Vec::new(),
        session_on: false,
    };
    RolesScreen::new(
        vec![row],
        Some("coding"),
        None,
        crate::roles_screen::GuardianState {
            running: "judge/mock".into(),
            origin: crate::roles_screen::GuardianOrigin::ValidatedDefault,
            unavailable: None,
        },
    )
}

#[test]
fn a_role_entry_pick_reaches_the_roles_screen_and_leaves_it_open() {
    let mut app = app();
    app.roles = Some(roles_screen());
    assert!(app.covered());
    app.models = Some(ModelPicker::new(
        PickerPurpose::RoleEntry,
        "entry".into(),
        None,
        Vec::new(),
        vec![crate::model_picker::Group::new(
            "b".into(),
            fontaine_sdk::core::config::AccountKind::named("openai-compatible"),
            Ok(vec!["y".into()]),
            Vec::new(),
        )],
    ));
    let action = press(&mut app, KeyCode::Enter);
    assert!(matches!(action, Action::None), "{action:?}");
    assert!(app.models.is_none() && app.roles.is_some());
    let action = press(&mut app, KeyCode::Enter);
    assert!(
        matches!(
            &action,
            Action::Session(SessionChange::Roles(RolesKey::Save(fontaine_sdk::core::roles::RoleChange::Set {
                name,
                entries,
            }))) if name == "coding" && entries == &["a/x", "b/y"]
        ),
        "{action:?}"
    );
}

#[test]
fn the_roles_screen_takes_pastes_into_its_name_field_and_closes_with_escape() {
    let mut app = app();
    app.roles = Some(roles_screen());
    // Opened on the entries: the first Esc goes back to the list.
    press(&mut app, KeyCode::Esc);
    assert!(app.roles.is_some());
    press(&mut app, KeyCode::Char('a'));
    app.handle_input(Input::Paste("fast\n".into()));
    assert!(app.input.is_empty() && app.history.is_empty());
    assert_eq!(
        app.roles.as_ref().unwrap().field(),
        Some(("name: ", "fast".to_string()))
    );
    press(&mut app, KeyCode::Esc);
    assert!(app.roles.is_some());
    press(&mut app, KeyCode::Esc);
    assert!(app.roles.is_none());
}

#[test]
fn the_accounts_screen_takes_the_keyboard_and_pastes() {
    let mut app = app();
    app.accounts = Some(dialog_on_key_screen());
    assert!(app.covered());
    type_text(&mut app, "sk-");
    app.handle_input(Input::Paste("abc\n".into()));
    assert!(app.input.is_empty());
    assert!(app.history.is_empty());
    let action = press(&mut app, KeyCode::Enter);
    assert_eq!(
        action,
        Action::Session(SessionChange::Accounts(AccountsKey::StoreKey {
            account: "work".into(),
            key: crate::accounts_screen::Secret::new("sk-abc"),
        }))
    );
    assert!(app.input.is_empty());
    assert!(app.transcript.entries.is_empty());
}

#[test]
fn the_dialog_closes_on_escape_and_hands_over_to_the_picker() {
    let mut app = app();
    let (dialog, _) = AccountsScreen::new(Vec::new(), None);
    app.accounts = Some(dialog);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert!(app.accounts.is_none());
    assert!(!app.covered());

    let mut app = self::app();
    app.accounts = Some(dialog_on_key_screen());
    press(&mut app, KeyCode::Esc);
    assert_eq!(
        press(&mut app, KeyCode::Char('m')),
        Action::Session(SessionChange::Accounts(AccountsKey::PickModel(
            "work".into()
        )))
    );
    assert!(app.accounts.is_none());
}

#[test]
fn enter_submits_and_alt_enter_adds_a_line() {
    let mut app = app();
    for c in "hi".chars() {
        app.handle_input(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.handle_input(key(KeyCode::Enter, KeyModifiers::ALT));
    app.handle_input(key(KeyCode::Char('x'), KeyModifiers::NONE));
    assert_eq!(
        app.handle_input(key(KeyCode::Enter, KeyModifiers::NONE)),
        Action::Submit("hi\nx".into(), Vec::new())
    );
}

#[test]
fn ctrl_c_interrupts_a_turn_and_quits_when_idle() {
    let mut app = app();
    let ctrl_c = || key(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.handle_input(ctrl_c()), Action::Quit);
    app.running = true;
    assert_eq!(app.handle_input(ctrl_c()), Action::Interrupt);
    assert_eq!(
        app.handle_input(key(KeyCode::Esc, KeyModifiers::NONE)),
        Action::Interrupt
    );
}

#[test]
fn a_rebound_cycle_key_cycles_and_an_unbound_key_does_nothing() {
    use fontaine_sdk::core::config::EditorMode;

    let mut rebound = app();
    rebound.keymap = Keymap::resolve(
        &[
            ("f2".to_string(), "cycle_mode".to_string()),
            ("shift+tab".to_string(), String::new()),
        ]
        .into_iter()
        .collect(),
    )
    .unwrap();
    assert_eq!(press(&mut rebound, KeyCode::F(2)), Action::CycleMode);
    // Unbound: the default cycle key now does nothing.
    assert_eq!(press(&mut rebound, KeyCode::BackTab), Action::None);

    let mut unbound = app();
    unbound.keymap = Keymap::resolve(
        &[("ctrl+t".to_string(), String::new())]
            .into_iter()
            .collect(),
    )
    .unwrap();
    assert_eq!(ctrl(&mut unbound, 't'), Action::None);
    assert!(!unbound.todos.expanded);

    // Sanity: vim's Esc-switch still reaches the input, not the keymap.
    let mut vim_app = app();
    vim_app.input.mode = EditorMode::Vim;
    type_text(&mut vim_app, "x");
    assert_eq!(press(&mut vim_app, KeyCode::Esc), Action::None);
}

#[test]
fn vim_mode_treats_esc_as_a_mode_switch_and_enter_submits() {
    use fontaine_sdk::core::config::EditorMode;

    let mut app = app();
    app.input.mode = EditorMode::Vim;
    type_text(&mut app, "hi");
    app.running = true;
    // Esc from Insert switches to Normal; it must not interrupt the turn.
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert!(matches!(
        app.input.vim,
        crate::input::VimState::Normal { .. }
    ));
    assert_eq!(app.input.text(), "hi");
    // Esc from Normal reaches the App-level arms, as in emacs mode.
    assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
    app.running = false;
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Submit("hi".into(), Vec::new())
    );
    assert!(app.input.is_empty());
}

fn running_row(id: &str) -> ListRow {
    ListRow {
        id: Some(id.into()),
        name: "worker-1".into(),
        depth: 1,
        agent_type: "worker".into(),
        model: String::new(),
        effort: None,
        status: Some(fontaine_sdk::agents::runner::ChildStatus::Running),
        elapsed: std::time::Duration::from_secs(3),
        spend: "10 tok".into(),
        unpriced: false,
        writing: 0,
        context: None,
        idle: false,
    }
}

fn with_agent_list() -> App {
    let mut app = app();
    let main = ListRow {
        id: None,
        name: "main".into(),
        depth: 0,
        agent_type: String::new(),
        model: String::new(),
        effort: None,
        status: None,
        elapsed: std::time::Duration::ZERO,
        spend: String::new(),
        unpriced: false,
        writing: 0,
        context: None,
        idle: false,
    };
    app.agent_list.set_rows(vec![main, running_row("agent-1")]);
    app
}

#[test]
fn down_on_the_last_line_focuses_the_agent_list_and_enter_views_the_agent() {
    let mut app = with_agent_list();
    press(&mut app, KeyCode::Down);
    assert!(app.agent_list.focused);
    press(&mut app, KeyCode::Down);
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.viewing.as_deref(), Some("agent-1"));
    assert!(app.reprint);
    assert!(!app.agent_list.focused);
    // Back on main.
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.viewing, None);
}

#[test]
fn down_does_not_focus_the_list_from_a_line_that_is_not_the_last() {
    let mut app = with_agent_list();
    type_text(&mut app, "a");
    app.handle_input(key(KeyCode::Enter, KeyModifiers::ALT));
    type_text(&mut app, "b");
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Down);
    assert!(!app.agent_list.focused);
    // Nor while the list is empty.
    let mut plain = self::app();
    press(&mut plain, KeyCode::Down);
    assert!(!plain.agent_list.focused);
}

#[test]
fn ctrl_down_does_not_focus_the_agent_list() {
    let mut app = with_agent_list();
    app.handle_input(key(KeyCode::Down, KeyModifiers::CONTROL));
    assert!(!app.agent_list.focused);
}

#[test]
fn shift_enter_with_the_list_focused_inserts_a_newline_and_does_not_view() {
    let mut app = with_agent_list();
    type_text(&mut app, "a");
    press(&mut app, KeyCode::Down);
    assert!(app.agent_list.focused);
    press(&mut app, KeyCode::Down);
    app.handle_input(key(KeyCode::Enter, KeyModifiers::SHIFT));
    assert!(!app.agent_list.focused);
    assert_eq!(app.viewing, None);
    assert_eq!(app.input.text(), "a\n");
}

#[test]
fn down_does_not_focus_the_agent_list_in_linear_mode() {
    let mut app = with_agent_list();
    app.linear = true;
    press(&mut app, KeyCode::Down);
    assert!(!app.agent_list.focused);
}

#[test]
fn down_while_walking_history_goes_to_newer_entries_not_the_list() {
    let mut app = with_agent_list();
    app.history.push("older");
    press(&mut app, KeyCode::Up);
    assert!(app.history.navigating());
    press(&mut app, KeyCode::Down);
    assert!(!app.agent_list.focused);
}

#[test]
fn a_printable_key_with_the_list_focused_is_typed_in_the_prompt() {
    let mut app = with_agent_list();
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('h'));
    assert!(!app.agent_list.focused);
    assert_eq!(app.input.text(), "h");
}

#[test]
fn x_on_a_running_row_stops_it() {
    let mut app = with_agent_list();
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    assert_eq!(
        press(&mut app, KeyCode::Char('x')),
        Action::Agent(AgentRequest::Kill("agent-1".into()))
    );
}

fn viewing_app() -> App {
    let mut app = with_agent_list();
    app.view(Some("agent-1".into()));
    app.slash.menu.push(MenuEntry {
        name: "review".into(),
        description: String::new(),
        hint: None,
        aliases: Vec::new(),
    });
    app
}

fn submit(app: &mut App, text: &str) -> Action {
    type_text(app, text);
    press(app, KeyCode::Enter)
}

#[test]
fn text_typed_in_an_agents_view_goes_to_that_agent() {
    let mut app = viewing_app();
    assert_eq!(
        submit(&mut app, "also count the lines"),
        Action::Agent(AgentRequest::Message {
            id: "agent-1".into(),
            text: "also count the lines".into()
        })
    );
    assert!(app.input.is_empty());
    // Even while the main turn runs, which the human cannot see.
    app.running = true;
    assert_eq!(
        submit(&mut app, "and the words"),
        Action::Agent(AgentRequest::Message {
            id: "agent-1".into(),
            text: "and the words".into()
        })
    );
}

#[test]
fn commands_that_change_the_main_conversation_are_refused_and_the_text_stays() {
    for line in [
        "/clear",
        "/compact",
        "/rewind",
        "/branch",
        "/resume",
        "/model",
        "/model a/b",
        "/output-style concise",
        "/goal the build is green",
        "/loop 5m check",
        "/init",
        "/review",
        "!ls",
    ] {
        let mut app = viewing_app();
        assert_eq!(submit(&mut app, line), Action::None, "{line}");
        assert_eq!(app.input.text(), line, "{line}");
        let shown: String = app
            .shown()
            .lines(80, &app.theme)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(shown.contains(MAIN_ONLY), "{line}: {shown}");
        assert!(app.transcript.entries.is_empty(), "{line}");
    }
}

#[test]
fn ui_commands_still_run_in_a_view() {
    let mut app = viewing_app();
    assert_eq!(
        submit(&mut app, "/status"),
        Action::Submit("/status".into(), Vec::new())
    );
    app.running = true;
    assert!(matches!(
        submit(&mut app, "/status"),
        Action::Command { .. }
    ));
}

#[test]
fn escape_in_a_view_never_interrupts_the_main_turn_and_never_opens_rewind() {
    let mut app = viewing_app();
    app.running = true;
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    app.running = false;
    press(&mut app, KeyCode::Esc);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    // On main the same presses do both.
    app.view(None);
    app.running = true;
    assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
    app.running = false;
    press(&mut app, KeyCode::Esc);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::OpenRewind);
}

#[test]
fn ctrl_c_still_interrupts_the_main_turn_from_a_view() {
    let mut app = viewing_app();
    app.running = true;
    assert_eq!(
        app.handle_input(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Action::Interrupt
    );
}

#[test]
fn the_panel_views_an_agent_and_closing_it_after_a_commit_reprints() {
    let mut app = app();
    let mut panel = AgentsPanel::new();
    panel.set_rows(vec![crate::agents_panel::PanelRow {
        id: "agent-1".into(),
        name: "worker-1".into(),
        agent_type: "worker".into(),
        model: "m".into(),
        status: fontaine_sdk::agents::runner::ChildStatus::Done,
        tokens: 1,
        token_budget: None,
        cost_usd: None,
        cost_budget: None,
        unpriced_tokens: 0,
        estimated: false,
        depth: 1,
        writing: 0,
        context: None,
        idle: false,
        stopped_because: None,
    }]);
    app.agents = Some(panel);
    press(&mut app, KeyCode::Esc);
    assert!(
        !app.reprint,
        "closing a panel that committed nothing keeps the screen"
    );
    app.agents = Some(AgentsPanel::new());
    app.committed_under_overlay = true;
    press(&mut app, KeyCode::Esc);
    assert!(app.reprint);
    assert!(!app.committed_under_overlay);
    assert_eq!(app.viewing, None);
}

#[test]
fn what_a_command_wrote_while_an_agent_is_shown_moves_to_that_agents_view() {
    let mut app = viewing_app();
    let mark = app.notice_mark();
    app.transcript.notice("a notice");
    app.move_notices_to_shown(mark);
    assert!(app.transcript.entries.is_empty());
    let shown: String = app
        .shown()
        .lines(80, &app.theme)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(shown.contains("a notice"), "{shown}");
    // On main nothing moves.
    app.view(None);
    let mark = app.notice_mark();
    app.transcript.notice("kept");
    app.move_notices_to_shown(mark);
    assert_eq!(app.transcript.entries.len(), 1);
}

fn press(app: &mut App, code: KeyCode) -> Action {
    app.handle_input(key(code, KeyModifiers::NONE))
}

fn ctrl(app: &mut App, c: char) -> Action {
    app.handle_input(key(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
}

fn last_notice(app: &App) -> Option<&str> {
    match app.transcript.entries.last() {
        Some(crate::transcript::Entry::Notice { headline, .. }) => Some(headline),
        _ => None,
    }
}

fn approval() -> Approval {
    let (reply, _answer) = oneshot::channel();
    let request = ApprovalRequest {
        tool: "shell".into(),
        agent: "main".into(),
        agent_name: String::new(),
        tool_use_id: None,
        args: serde_json::json!({}),
        summary: "ls".into(),
        arg_rows: String::new(),
        tier: fontaine_sdk::core::tier::Tier::AllowRule,
        reason: "r".into(),
        offers: fontaine_sdk::core::permissions::Offers::default(),
        proposed_rule: None,
        preview: None,
    };
    Approval::new(request, reply)
}

fn ask(multi: bool) -> Question {
    use fontaine_sdk::tools::ask_user::QuestionOption;
    let option = |label: &str| QuestionOption {
        label: label.into(),
        description: "d".into(),
    };
    Question {
        question: "Which?".into(),
        header: "Pick".into(),
        options: vec![option("a"), option("b")],
        multi_select: multi,
    }
}

/// A question dialog past its grace period, and the receiver of its reply.
fn open_question(app: &mut App, agent: &str, multi: bool) -> oneshot::Receiver<QuestionReply> {
    let (tx, rx) = oneshot::channel();
    app.begin_question(agent.into(), vec![ask(multi)], tx);
    app.questions.back_mut().unwrap().settle();
    rx
}

#[test]
fn a_second_question_waits_behind_the_first_and_neither_is_dropped() {
    let mut app = app();
    let mut first = open_question(&mut app, "root", false);
    let mut second = open_question(&mut app, "root", false);
    assert_eq!(app.questions.len(), 2);
    assert!(first.try_recv().is_err());
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        first.try_recv(),
        Ok(QuestionReply::Answered(answers)) if answers[0].selected == ["a"]
    ));
    assert!(second.try_recv().is_err());
    assert_eq!(app.questions.len(), 1);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        second.try_recv(),
        Ok(QuestionReply::Answered(answers)) if answers[0].selected == ["b"]
    ));
    assert!(app.questions.is_empty());
}

#[test]
fn esc_with_a_question_open_while_running_declines_instead_of_interrupting() {
    let mut app = app();
    app.running = true;
    let mut rx = open_question(&mut app, "root", false);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert_eq!(rx.try_recv().unwrap(), QuestionReply::Declined);
    assert!(app.questions.is_empty());
    assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
}

#[test]
fn esc_leaving_the_other_row_does_not_answer_and_esc_elsewhere_declines() {
    let mut app = app();
    app.running = true;
    let mut rx = open_question(&mut app, "root", false);
    press(&mut app, KeyCode::Char('m'));
    type_text(&mut app, "ine");
    let highlighted = |app: &App| -> Option<String> {
        app.questions[0]
            .body(80, 20, &Theme::default())
            .iter()
            .find(|line| {
                line.style
                    .add_modifier
                    .contains(ratatui::style::Modifier::REVERSED)
            })
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
    };
    assert_eq!(
        highlighted(&app).as_deref(),
        Some("3. Other: mine▏"),
        "typing landed on the Other row"
    );
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert_eq!(
        highlighted(&app).as_deref(),
        Some("1. a"),
        "Esc moves the highlight back to the options without answering"
    );
    assert!(rx.try_recv().is_err());
    press(&mut app, KeyCode::Esc);
    assert_eq!(rx.try_recv().unwrap(), QuestionReply::Declined);
}

#[test]
fn an_interrupt_declines_the_root_questions_and_keeps_a_background_one() {
    let mut app = app();
    let mut root = open_question(&mut app, "root", false);
    let mut other = open_question(&mut app, "worker", false);
    app.deny_pending();
    assert_eq!(root.try_recv().unwrap(), QuestionReply::Declined);
    assert!(other.try_recv().is_err());
    assert_eq!(app.questions.len(), 1);
}

#[test]
fn an_open_approval_takes_the_keys_before_a_waiting_question() {
    let mut app = app();
    let mut rx = open_question(&mut app, "root", false);
    app.approval = Some(approval());
    let before = app.approval.as_ref().unwrap().selected();
    press(&mut app, KeyCode::Down);
    assert_ne!(app.approval.as_ref().unwrap().selected(), before);
    app.answer_grace = std::time::Duration::ZERO;
    press(&mut app, KeyCode::Enter);
    assert!(rx.try_recv().is_err(), "the question is still waiting");
    assert_eq!(app.questions.len(), 1);
    let overlay = crate::view::overlay(&app, 60, 30, false);
    assert_eq!(overlay.title, "approval");
    app.approval = None;
    assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "question");
}

fn device() -> (fontaine_sdk::core::ledger::RemoteSender, String) {
    (
        fontaine_sdk::core::ledger::RemoteSender {
            node: "devicenode0123456789".into(),
            message_id: "1".into(),
        },
        "Pixel 6a".into(),
    )
}

fn open_approval(
    app: &mut App,
    offers: fontaine_sdk::core::permissions::Offers,
) -> oneshot::Receiver<Answer> {
    let (tx, rx) = oneshot::channel();
    let request = ApprovalRequest {
        tool: "shell".into(),
        agent: "main".into(),
        agent_name: String::new(),
        tool_use_id: None,
        args: serde_json::json!({}),
        summary: "ls".into(),
        arg_rows: String::new(),
        tier: fontaine_sdk::core::tier::Tier::AllowRule,
        reason: "r".into(),
        offers,
        proposed_rule: None,
        preview: None,
    };
    app.begin_approval(request, tx);
    rx
}

#[test]
fn a_zero_answer_grace_answers_on_the_first_key_and_the_default_ignores_it() {
    let mut app = app();
    let mut rx = open_approval(&mut app, Default::default());
    press(&mut app, KeyCode::Char('y'));
    assert!(
        rx.try_recv().is_err(),
        "the default grace ignores a key at once"
    );

    let mut app = self::app();
    app.answer_grace = std::time::Duration::ZERO;
    let mut rx = open_approval(&mut app, Default::default());
    press(&mut app, KeyCode::Char('y'));
    assert!(
        rx.try_recv().is_ok(),
        "a zero grace answers on the first key"
    );
}

fn pick(choice: &str) -> DeviceAnswer {
    DeviceAnswer::Approval {
        choice: choice.into(),
        feedback: None,
    }
}

#[test]
fn a_device_answer_is_refused_while_the_local_approval_is_typing_feedback() {
    let mut app = app();
    let mut rx = open_approval(&mut app, Default::default());
    app.answer_grace = std::time::Duration::ZERO;
    // Enter on the deny row opens the reason field.
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    type_text(&mut app, "half a reas");
    assert!(app.approval.as_ref().unwrap().is_typing_feedback());
    assert_eq!(
        app.device_answer(1, pick("allow once"), device()),
        Err(DeviceRefusal::LocalInput)
    );
    assert!(
        app.approval.is_some() && rx.try_recv().is_err(),
        "left pending"
    );
    assert_eq!(
        app.approval.as_ref().unwrap().field().unwrap().1,
        "half a reas",
        "the person's half-typed text is intact"
    );
}

#[test]
fn a_device_answer_is_refused_while_the_question_panel_is_mid_edit() {
    let mut app = app();
    let mut rx = open_question(&mut app, "root", true);
    let options = vec!["a".to_string(), "b".to_string()];
    press(&mut app, KeyCode::Char(' '));
    let answer = || DeviceAnswer::Question {
        index: 0,
        options: options.clone(),
        reply: "a".into(),
    };
    assert_eq!(
        app.device_answer(1, answer(), device()),
        Err(DeviceRefusal::LocalInput),
        "a box is checked"
    );
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(
        app.device_answer(1, answer(), device()),
        Err(DeviceRefusal::LocalInput),
        "Other holds text"
    );
    assert!(rx.try_recv().is_err() && app.questions.len() == 1);
}

#[test]
fn a_choice_the_approval_did_not_offer_is_refused_and_leaves_it_pending() {
    let mut app = app();
    let mut rx = open_approval(&mut app, Default::default());
    for choice in [
        "allow session",
        "allow always",
        "always allow",
        "nonsense",
        "",
    ] {
        let refused = app.device_answer(1, pick(choice), device());
        assert!(
            matches!(refused, Err(DeviceRefusal::NotOffered)),
            "{choice}: {refused:?}"
        );
    }
    assert!(app.approval.is_some() && rx.try_recv().is_err());
}

#[test]
fn a_device_cannot_make_the_always_allow_choice_even_when_it_is_offered() {
    let mut app = app();
    let mut rx = open_approval(
        &mut app,
        fontaine_sdk::core::permissions::Offers {
            session: true,
            always: true,
        },
    );
    assert_eq!(
        app.device_answer(1, pick("always allow"), device()),
        Err(DeviceRefusal::NotReachable)
    );
    assert!(rx.try_recv().is_err());
    let dialog = app.device_dialog().expect("a dialog");
    let crate::remote::Dialog::Approval { choices, .. } = dialog else {
        panic!("an approval");
    };
    assert_eq!(choices, ["allow once", "allow session", "deny"]);
}

#[test]
fn device_dialog_carries_the_pending_approvals_argument_rows() {
    let mut app = app();
    let (tx, _rx) = oneshot::channel();
    let request = ApprovalRequest {
        tool: "shell".into(),
        agent: "main".into(),
        agent_name: String::new(),
        tool_use_id: None,
        args: serde_json::json!({}),
        summary: "cargo build".into(),
        arg_rows: "timeout_secs: 300".into(),
        tier: fontaine_sdk::core::tier::Tier::AllowRule,
        reason: "r".into(),
        offers: Default::default(),
        proposed_rule: None,
        preview: None,
    };
    app.begin_approval(request, tx);
    let dialog = app.device_dialog().expect("a dialog");
    let crate::remote::Dialog::Approval { args, .. } = dialog else {
        panic!("an approval");
    };
    assert_eq!(args, "timeout_secs: 300");
}

#[test]
fn deny_feedback_over_a_kibibyte_is_refused_and_a_short_one_travels() {
    let mut app = app();
    let mut rx = open_approval(&mut app, Default::default());
    let long = DeviceAnswer::Approval {
        choice: "deny".into(),
        feedback: Some("x".repeat(1025)),
    };
    assert_eq!(
        app.device_answer(1, long, device()),
        Err(DeviceRefusal::FeedbackTooLong)
    );
    assert!(rx.try_recv().is_err());
    let short = DeviceAnswer::Approval {
        choice: "deny".into(),
        feedback: Some("not now".into()),
    };
    app.device_answer(1, short, device()).unwrap();
    assert_eq!(
        rx.try_recv().unwrap(),
        Answer::Deny {
            feedback: Some("not now".into())
        }
    );
}

#[test]
fn the_first_answer_wins_and_the_device_is_left_for_the_approver() {
    let mut app = app();
    let by = Attribution::default();
    let (tx, mut rx) = oneshot::channel();
    let request = ApprovalRequest {
        tool: "shell".into(),
        agent: "main".into(),
        agent_name: String::new(),
        tool_use_id: None,
        args: serde_json::json!({}),
        summary: "ls".into(),
        arg_rows: String::new(),
        tier: fontaine_sdk::core::tier::Tier::AllowRule,
        reason: "r".into(),
        offers: Default::default(),
        proposed_rule: None,
        preview: None,
    };
    app.begin_approval_with(request, tx, Some(by.clone()));
    app.device_answer(1, pick("allow once"), device()).unwrap();
    assert_eq!(rx.try_recv().unwrap(), Answer::AllowOnce);
    assert_eq!(
        fontaine_sdk::tools::lock::lock(&by, "test").take(),
        Some(device().0)
    );
    assert_eq!(
        last_notice(&app),
        Some("main: shell allowed once (Pixel 6a)")
    );
    // The dialog is gone: a second device finds nothing to answer.
    assert_eq!(
        app.device_answer(1, pick("deny"), device()),
        Err(DeviceRefusal::NoSuchDialog)
    );
}

#[test]
fn an_answer_with_the_right_id_but_another_kind_is_refused() {
    let mut app = app();
    let mut approval_rx = open_approval(&mut app, Default::default());
    // Ids count per kind: question 1 and approval 1 coexist.
    let mut question_rx = open_question(&mut app, "root", false);
    let q = DeviceAnswer::Question {
        index: 0,
        options: vec!["a".into(), "b".into()],
        reply: "a".into(),
    };
    // The approval is in front, so the question is not the dialog a device may answer.
    assert_eq!(
        app.device_answer(1, q.clone(), device()),
        Err(DeviceRefusal::LocalOnly)
    );
    assert!(approval_rx.try_recv().is_err() && question_rx.try_recv().is_err());
    app.device_answer(1, pick("allow once"), device()).unwrap();
    app.device_answer(1, q, device()).unwrap();
    assert!(matches!(
        question_rx.try_recv(),
        Ok(QuestionReply::Answered(_))
    ));
    // An approval answer naming a question's id finds no approval.
    let _rx = open_question(&mut app, "root", false);
    assert_eq!(
        app.device_answer(2, pick("allow once"), device()),
        Err(DeviceRefusal::NoSuchDialog)
    );
}

#[test]
fn a_stale_question_index_or_option_set_is_refused() {
    let mut app = app();
    let mut rx = open_question(&mut app, "root", false);
    let mismatched = |index: usize, options: &[&str]| DeviceAnswer::Question {
        index,
        options: options.iter().map(|o| o.to_string()).collect(),
        reply: "a".into(),
    };
    assert_eq!(
        app.device_answer(1, mismatched(1, &["a", "b"]), device()),
        Err(DeviceRefusal::Stale)
    );
    assert_eq!(
        app.device_answer(1, mismatched(0, &["a"]), device()),
        Err(DeviceRefusal::Stale)
    );
    assert_eq!(
        app.device_answer(1, mismatched(0, &["b", "a"]), device()),
        Err(DeviceRefusal::Stale)
    );
    assert!(rx.try_recv().is_err() && app.questions.len() == 1);
    app.device_answer(1, mismatched(0, &["a", "b"]), device())
        .unwrap();
    assert!(matches!(rx.try_recv(), Ok(QuestionReply::Answered(_))));
}

#[test]
fn the_host_only_confirmations_cannot_be_answered_by_a_device() {
    let mut app = app();
    app.dialogs
        .begin(Dialog::Pairing(crate::guardian_prompt::pairing(
            "node", "label", None,
        )));
    let id = app.dialogs.get(DialogKind::Pairing).unwrap().id();
    assert_eq!(
        app.device_answer(id, pick("allow once"), device()),
        Err(DeviceRefusal::LocalOnly)
    );
    assert!(app.dialogs.is_open(DialogKind::Pairing), "left pending");
    app.dialogs.close(DialogKind::Pairing);
    app.dialogs
        .begin(Dialog::GuardianOff(crate::guardian_prompt::new()));
    let id = app.dialogs.get(DialogKind::GuardianOff).unwrap().id();
    assert_eq!(
        app.device_answer(id, pick("allow once"), device()),
        Err(DeviceRefusal::LocalOnly)
    );
    assert!(app.dialogs.is_open(DialogKind::GuardianOff));
    let dialog = app.device_dialog().expect("something is pending");
    assert!(matches!(dialog, crate::remote::Dialog::HostOnly { .. }));
}

#[test]
fn a_closed_question_is_pruned() {
    let mut app = app();
    let rx = open_question(&mut app, "root", false);
    drop(rx);
    app.prune_closed();
    assert!(app.questions.is_empty());
}

fn elicit_form() -> fontaine_sdk::tools::mcp::ElicitForm {
    fontaine_sdk::tools::mcp::ElicitForm {
        server: "srv".into(),
        id: String::new(),
        message: "Who?".into(),
        schema: fontaine_sdk::tools::mcp::elicitation::ElicitationSchema::builder()
            .required_string("name")
            .build()
            .unwrap(),
    }
}

/// An elicitation dialog past its grace period, and the receiver of its answer.
fn open_elicitation(app: &mut App) -> oneshot::Receiver<ElicitReply> {
    let (tx, rx) = oneshot::channel();
    app.begin_elicitation(ElicitRequest::Form(elicit_form()), tx);
    app.elicitations.back_mut().unwrap().settle();
    rx
}

/// A URL-mode dialog past its grace period, and the receiver of its answer.
fn open_url_elicitation(app: &mut App) -> oneshot::Receiver<ElicitReply> {
    let (tx, rx) = oneshot::channel();
    app.begin_elicitation(
        ElicitRequest::Url(fontaine_sdk::tools::mcp::ElicitUrl {
            server: "srv".into(),
            id: String::new(),
            message: "Sign in".into(),
            url: "https://example.com".into(),
        }),
        tx,
    );
    app.elicitations.back_mut().unwrap().settle();
    rx
}

#[test]
fn an_elicitation_takes_the_keys_and_what_is_typed_stays_out_of_the_message_box() {
    let mut app = app();
    let mut rx = open_elicitation(&mut app);
    assert!(app.covered());
    assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "MCP input");
    type_text(&mut app, "Ada");
    assert!(app.input.is_empty());
    let Action::None = press(&mut app, KeyCode::Enter) else {
        panic!("a key is not an action");
    };
    match rx.try_recv() {
        Ok(ElicitReply::Accept(answer)) => assert_eq!(answer["name"], "Ada"),
        other => panic!("{other:?}"),
    }
    assert!(app.elicitations.is_empty());
}

#[test]
fn a_paste_goes_to_the_accounts_screen_not_a_queued_elicitation() {
    let mut app = app();
    let mut rx = open_elicitation(&mut app);
    app.accounts = Some(dialog_on_key_screen());
    app.handle_input(Input::Paste("sk-abc".into()));
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Session(SessionChange::Accounts(AccountsKey::StoreKey {
            account: "work".into(),
            key: crate::accounts_screen::Secret::new("sk-abc"),
        }))
    );
    app.accounts = None;
    // The required field is still empty, so the form does not accept.
    press(&mut app, KeyCode::Enter);
    assert!(rx.try_recv().is_err());
}

#[test]
fn esc_cancels_an_elicitation_while_running_and_ctrl_d_declines() {
    let mut app = app();
    app.running = true;
    let mut rx = open_elicitation(&mut app);
    press(&mut app, KeyCode::Esc);
    assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);
    assert!(app.running, "Esc answered the dialog and did not interrupt");
    assert_eq!(last_notice(&app), Some("input cancelled"));

    let mut rx = open_elicitation(&mut app);
    ctrl(&mut app, 'd');
    assert_eq!(rx.try_recv().unwrap(), ElicitReply::Decline);
    assert_eq!(last_notice(&app), Some("input declined"));
}

#[test]
fn a_paste_goes_to_the_forms_focused_field_not_the_message_box() {
    let mut app = app();
    let mut rx = open_elicitation(&mut app);
    app.handle_input(Input::Paste("Ada Lovelace".into()));
    assert!(app.input.is_empty());
    press(&mut app, KeyCode::Enter);
    match rx.try_recv() {
        Ok(ElicitReply::Accept(answer)) => assert_eq!(answer["name"], "Ada Lovelace"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_open_elicitation_blocks_the_transcript_toggle() {
    let mut app = app();
    let _rx = open_elicitation(&mut app);
    ctrl(&mut app, 'o');
    assert!(app.transcript_view.is_none());
}

#[test]
fn a_question_is_answered_before_a_waiting_elicitation() {
    let mut app = app();
    let _elicit = open_elicitation(&mut app);
    let _question = open_question(&mut app, "root", false);
    assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "question");
    press(&mut app, KeyCode::Enter);
    assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "MCP input");
}

#[test]
fn a_closed_elicitation_is_pruned() {
    let mut app = app();
    let rx = open_elicitation(&mut app);
    drop(rx);
    app.prune_closed();
    assert!(app.elicitations.is_empty());
}

#[test]
fn afk_and_an_interrupt_cancel_an_open_elicitation() {
    let mut app = app();
    let mut rx = open_elicitation(&mut app);
    assert_eq!(app.answer_for_afk(), 1);
    assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);

    let mut rx = open_elicitation(&mut app);
    app.deny_pending();
    assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);
    assert!(app.elicitations.is_empty());
}

#[test]
fn afk_and_an_interrupt_cancel_an_open_url_elicitation() {
    let mut app = app();
    let mut rx = open_url_elicitation(&mut app);
    assert_eq!(app.answer_for_afk(), 1);
    assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);

    let mut rx = open_url_elicitation(&mut app);
    app.deny_pending();
    assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);
    assert!(app.elicitations.is_empty());
}

#[test]
fn a_url_elicitation_is_a_pending_prompt_and_declining_notes_it() {
    let mut app = app();
    let mut rx = open_url_elicitation(&mut app);
    let (kind, _) = app.pending_prompt().expect("a prompt is waiting");
    assert_eq!(kind, crate::notify::PromptKind::Elicitation);
    assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "MCP link");
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(rx.try_recv().unwrap(), ElicitReply::Decline);
    assert!(app.elicitations.is_empty());
    assert_eq!(last_notice(&app), Some("link declined"));
}

#[test]
fn an_open_elicitation_is_a_pending_prompt_and_stops_the_spinner() {
    let mut app = app();
    assert!(app.pending_prompt().is_none());
    let _rx = open_elicitation(&mut app);
    let (kind, _) = app.pending_prompt().expect("a prompt is waiting");
    assert_eq!(kind, crate::notify::PromptKind::Elicitation);
    app.running = true;
    assert!(!crate::spinner::active(&app));
    assert!(crate::view::overlay(&app, 60, 30, false).needs_answer());
}

#[test]
fn a_short_terminal_keeps_the_selected_option_in_view() {
    let mut app = app();
    let _rx = open_question(&mut app, "root", false);
    press(&mut app, KeyCode::Down);
    let overlay = crate::view::overlay(&app, 40, 14, false);
    let shown: Vec<String> = overlay
        .body
        .iter()
        .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(shown.iter().any(|row| row.starts_with("2. b")), "{shown:?}");
}

#[test]
fn a_message_during_a_turn_is_queued_and_an_unknown_command_is_refused() {
    let mut app = app();
    app.running = true;
    app.slash.menu.push(MenuEntry {
        name: "review".into(),
        hint: Some("[pr-number]".into()),
        description: "Review a pull request".into(),
        aliases: Vec::new(),
    });

    type_text(&mut app, "also this");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Queue(Queued::Message("also this".into()))
    );
    assert!(app.input.is_empty());

    type_text(&mut app, "/review 42");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Queue(Queued::Skill {
            raw: "/review 42".into(),
            name: "review".into(),
            argument: "42".into(),
        })
    );
    assert!(app.input.is_empty());

    type_text(&mut app, "/rename later");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Queue(Queued::Command("/rename later".into()))
    );
    assert!(app.input.is_empty());

    type_text(&mut app, "!echo hi");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Queue(Queued::Shell("!echo hi".into()))
    );
    assert!(app.input.is_empty());

    // A bare `!` is ignored either way.
    type_text(&mut app, "!");
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.input.text(), "!");
    app.input.take();

    // The immediate UI set runs at once.
    type_text(&mut app, "/todos");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Command {
            command: Command::Todos,
            raw: "/todos".into(),
        }
    );
    assert!(app.input.is_empty());

    let entries = app.transcript.entries.len();
    for refused in ["/nope with args", "/loop watch CI"] {
        type_text(&mut app, refused);
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(
            app.refusal.as_deref(),
            Some("a turn is running; wait for it or press Esc to interrupt")
        );
        assert_eq!(app.transcript.entries.len(), entries);
        assert_eq!(app.input.text(), refused);
        app.input.take();
    }
}

#[test]
fn the_refusal_is_one_transient_status_cleared_by_the_next_input() {
    let mut app = app();
    app.running = true;
    let entries = app.transcript.entries.len();
    type_text(&mut app, "/nope");
    for _ in 0..3 {
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert!(app.refusal.is_some());
    }
    assert_eq!(app.transcript.entries.len(), entries);
    let mut release = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    release.kind = KeyEventKind::Release;
    app.handle_input(Input::Key(release));
    assert!(app.refusal.is_some());
    press(&mut app, KeyCode::Left);
    assert_eq!(app.refusal, None);

    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert!(app.refusal.is_some());
    app.handle_input(Input::Paste("x".into()));
    assert_eq!(app.refusal, None);
}

#[test]
fn the_refusal_is_a_transcript_notice_in_line_mode() {
    let mut app = app();
    app.running = true;
    app.linear = true;
    type_text(&mut app, "/nope");
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.refusal, None);
    assert_eq!(
        last_notice(&app),
        Some("a turn is running; wait for it or press Esc to interrupt")
    );
}

#[test]
fn both_exit_aliases_run_at_once_during_a_turn_and_a_shell_run() {
    for (shell, text) in [(false, "/exit"), (false, "/quit"), (true, "/exit")] {
        let mut app = app();
        app.running = true;
        app.shell_running = shell;
        app.session.queued = vec!["older".into()];
        type_text(&mut app, text);
        assert!(
            matches!(
                press(&mut app, KeyCode::Enter),
                Action::Command {
                    command: Command::Exit,
                    ..
                }
            ),
            "{text}"
        );
        assert!(app.input.is_empty());
    }
}

#[test]
fn exit_stays_out_of_the_commands_that_only_touch_the_screen() {
    assert!(!Command::Exit.runs_mid_turn());
}

#[test]
fn nothing_is_sent_or_queued_during_a_shell_run() {
    let mut app = app();
    app.running = true;
    app.shell_running = true;
    app.session.queued = vec!["old".into()];
    for text in ["hello", "/denied", "!ls"] {
        app.input.take();
        type_text(&mut app, text);
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(
            last_notice(&app),
            Some("a shell command is running; wait for it or press Esc to interrupt")
        );
        assert_eq!(app.input.text(), text);
    }
    assert_eq!(press(&mut app, KeyCode::Up), Action::None);
}

#[test]
fn up_takes_back_queued_messages() {
    let mut app = app();
    app.running = true;
    app.session.queued = vec!["one".into()];
    assert_eq!(press(&mut app, KeyCode::Up), Action::EditQueued);
    app.restore_to_input("one\n\ntwo");
    assert_eq!(app.input.text(), "one\n\ntwo");
    type_text(&mut app, "!");
    app.restore_to_input("back");
    assert_eq!(app.input.text(), "back\n\none\n\ntwo!");
}

#[test]
fn a_bang_input_runs_a_shell_command() {
    let mut app = app();
    type_text(&mut app, "!");
    assert!(app.shell_mode());
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.input.text(), "!");
    type_text(&mut app, "  echo hi ");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Shell("echo hi".into())
    );
    assert!(app.input.is_empty());
    assert!(!app.shell_mode());
}

#[test]
fn a_bang_command_keeps_a_trailing_backslash_and_runs_as_typed() {
    // The second command puts the backslash after whitespace: the exemption is the command
    // line itself, not the position of the backslash.
    for (typed, command) in [(r"!dir C:\", r"dir C:\"), (r"!echo a \", r"echo a \")] {
        let mut app = app();
        type_text(&mut app, typed);
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Shell(command.into()),
            "{typed}"
        );
        assert!(app.input.is_empty());
    }
}

#[test]
fn a_bang_command_queued_mid_turn_keeps_a_trailing_backslash() {
    let mut app = app();
    app.running = true;
    type_text(&mut app, r"!dir C:\");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Queue(Queued::Shell(r"!dir C:\".into()))
    );
    assert!(app.input.is_empty());
}

#[test]
fn a_slash_line_is_submitted_as_typed_after_a_trailing_backslash() {
    for typed in ["/status\\", " /status\\"] {
        let mut app = app();
        type_text(&mut app, typed);
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Submit("/status\\".into(), Vec::new()),
            "{typed}"
        );
    }
}

#[test]
fn a_trailing_backslash_still_continues_a_message() {
    let mut app = app();
    type_text(&mut app, r"hi\");
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.input.text(), "hi\n");
    type_text(&mut app, "there");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Submit("hi\nthere".into(), Vec::new())
    );
}

#[test]
fn up_and_down_walk_the_history_on_the_edge_lines_only() {
    let mut app = app();
    app.history.push("first");
    app.history.push("second\nline");
    type_text(&mut app, "draft");
    press(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), "second\nline");
    // On the entry's last line Up moves the cursor, not the history.
    app.input.set_text("second\nline");
    press(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), "second\nline");
    assert_eq!(app.input.cursor_position().0, 0);
    press(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), "first");
    press(&mut app, KeyCode::Down);
    assert_eq!(app.input.text(), "second\nline");
    press(&mut app, KeyCode::Down);
    assert_eq!(app.input.text(), "draft");
    press(&mut app, KeyCode::Down);
    assert_eq!(app.input.text(), "draft");
}

#[test]
fn ctrl_d_deletes_with_text_and_quits_only_on_an_empty_idle_input() {
    let mut app = app();
    type_text(&mut app, "abc");
    press(&mut app, KeyCode::Left);
    press(&mut app, KeyCode::Left);
    assert_eq!(ctrl(&mut app, 'd'), Action::None);
    assert_eq!(app.input.text(), "ac");
    app.input.take();
    assert_eq!(ctrl(&mut app, 'd'), Action::Quit);
    app.running = true;
    assert_eq!(ctrl(&mut app, 'd'), Action::Quit);
    type_text(&mut app, "abc");
    press(&mut app, KeyCode::Left);
    assert_eq!(ctrl(&mut app, 'd'), Action::None);
    assert_eq!(app.input.text(), "ab");
}

#[test]
fn a_rebound_quit_key_quits_only_on_an_empty_input() {
    let mut app = app();
    app.keymap = Keymap::resolve(
        &[("f2".to_string(), "quit".to_string())]
            .into_iter()
            .collect(),
    )
    .unwrap();
    type_text(&mut app, "abc");
    assert_eq!(press(&mut app, KeyCode::F(2)), Action::None);
    assert_eq!(app.input.text(), "abc");
    app.input.take();
    assert_eq!(press(&mut app, KeyCode::F(2)), Action::Quit);
    app.running = true;
    assert_eq!(press(&mut app, KeyCode::F(2)), Action::Quit);
    type_text(&mut app, "abc");
    assert_eq!(press(&mut app, KeyCode::F(2)), Action::None);
    assert_eq!(app.input.text(), "abc");
}

#[test]
fn an_explicit_ctrl_p_binding_wins_over_the_up_alias() {
    let mut app = app();
    app.keymap = Keymap::resolve(
        &[("ctrl+p".to_string(), "submit".to_string())]
            .into_iter()
            .collect(),
    )
    .unwrap();
    type_text(&mut app, "hi");
    assert_eq!(ctrl(&mut app, 'p'), Action::Submit("hi".into(), Vec::new()));
    // Unbound, Ctrl+P keeps its Up alias.
    let mut plain = self::app();
    plain.history.push("older");
    type_text(&mut plain, "draft");
    ctrl(&mut plain, 'p');
    assert_eq!(plain.input.text(), "older");
}

#[test]
fn ctrl_p_and_ctrl_n_walk_the_history_like_up_and_down() {
    let mut app = app();
    app.history.push("first");
    app.history.push("second");
    type_text(&mut app, "draft");
    ctrl(&mut app, 'p');
    assert_eq!(app.input.text(), "second");
    ctrl(&mut app, 'p');
    assert_eq!(app.input.text(), "first");
    ctrl(&mut app, 'n');
    assert_eq!(app.input.text(), "second");
    ctrl(&mut app, 'n');
    assert_eq!(app.input.text(), "draft");
}

#[test]
fn ctrl_n_and_ctrl_p_move_the_focused_agent_list_selection() {
    let mut app = with_agent_list();
    press(&mut app, KeyCode::Down);
    assert!(app.agent_list.focused);
    ctrl(&mut app, 'n');
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.viewing.as_deref(), Some("agent-1"));
    press(&mut app, KeyCode::Down);
    ctrl(&mut app, 'n');
    ctrl(&mut app, 'p');
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.viewing, None);
}

#[test]
fn ctrl_l_reprints_the_screen() {
    let mut app = app();
    app.reprint = false;
    assert_eq!(ctrl(&mut app, 'l'), Action::None);
    assert!(app.reprint);
}

#[test]
fn ctrl_left_moves_the_message_box_cursor_by_word() {
    let mut app = app();
    type_text(&mut app, "one two three");
    app.handle_input(key(KeyCode::Left, KeyModifiers::CONTROL));
    app.handle_input(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.input.cursor(), 4);
}

#[test]
fn editing_a_recalled_entry_stops_the_walk() {
    let mut app = app();
    app.history.push("one");
    app.history.push("two");
    press(&mut app, KeyCode::Up);
    type_text(&mut app, "!");
    press(&mut app, KeyCode::Down);
    assert_eq!(app.input.text(), "two!");
}

#[test]
fn ctrl_r_searches_and_enter_fills_without_sending() {
    let mut app = app();
    for entry in ["fix parser", "run tests", "parser docs"] {
        app.history.push(entry);
    }
    type_text(&mut app, "keep");
    ctrl(&mut app, 'r');
    assert!(app.search.is_some());
    type_text(&mut app, "pars");
    assert_eq!(app.search_match(), Some("parser docs"));
    ctrl(&mut app, 'r');
    assert_eq!(app.search_match(), Some("fix parser"));
    ctrl(&mut app, 'r');
    assert_eq!(app.search_match(), Some("fix parser"));
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert!(app.search.is_none());
    assert_eq!(app.input.text(), "fix parser");

    ctrl(&mut app, 'r');
    type_text(&mut app, "tests");
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert!(app.search.is_none());
    assert_eq!(app.input.text(), "fix parser");

    ctrl(&mut app, 'r');
    type_text(&mut app, "zzz");
    assert_eq!(app.search_match(), None);
    app.handle_input(Input::Paste("tests".into()));
    assert_eq!(app.search.as_ref().unwrap().query, "zzztests");
    assert_eq!(ctrl(&mut app, 'c'), Action::None);
    assert!(app.search.is_none());
}

fn app_with_files() -> App {
    let mut app = app();
    app.primary_root = PathBuf::from("/w");
    app.set_files(Arc::new(vec![
        "/w/src/main.rs".to_string(),
        "/w/src/manual.md".to_string(),
        "/w/README.md".to_string(),
    ]));
    app
}

#[test]
fn a_completion_list_inserts_the_selected_path() {
    let mut app = app_with_files();
    type_text(&mut app, "read @ma");
    let list = app.slash.completion.as_ref().expect("a list");
    assert_eq!(
        list.matches,
        vec![
            complete::Candidate::File("src/main.rs".into()),
            complete::Candidate::File("src/manual.md".into()),
        ]
    );
    press(&mut app, KeyCode::Down);
    assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
    assert_eq!(app.input.text(), "read @src/manual.md ");
    assert!(app.slash.completion.is_none());

    app.input.take();
    type_text(&mut app, "@read");
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.input.text(), "@README.md ");
}

#[test]
fn a_resource_completes_like_a_file_and_inserts_the_uri() {
    let mut app = app_with_files();
    app.set_mentions(Arc::new(vec![
        fontaine_sdk::core::agent::McpResourceSummary {
            server: "repo".to_string(),
            uri: "repo://info".to_string(),
            name: "repo_info".to_string(),
            description: Some("Repository information".to_string()),
        },
    ]));
    type_text(&mut app, "read @repo");
    let list = app.slash.completion.as_ref().expect("a list");
    assert_eq!(
        list.matches,
        vec![complete::Candidate::Resource {
            server: "repo".to_string(),
            uri: "repo://info".to_string(),
            name: "repo_info".to_string(),
            description: Some("Repository information".to_string()),
        }],
        "the file index holds nothing matching; the resource does"
    );
    assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
    assert_eq!(app.input.text(), "read @repo://info ");

    // A refresh that changes the resources re-ranks the open list.
    app.input.take();
    app.set_mentions(Arc::new(vec![
        fontaine_sdk::core::agent::McpResourceSummary {
            server: "repo".to_string(),
            uri: "repo://new".to_string(),
            name: String::new(),
            description: None,
        },
    ]));
    type_text(&mut app, "@new");
    let list = app.slash.completion.as_ref().expect("the refreshed list");
    assert_eq!(list.matches.len(), 1, "{list:?}");
    assert_eq!(list.matches[0].insertion(), "repo://new");
}

#[test]
fn a_resource_mention_two_servers_share_carries_the_selected_server() {
    let mut app = app_with_files();
    let mention = |server: &str, uri: &str| fontaine_sdk::core::agent::McpResourceSummary {
        server: server.to_string(),
        uri: uri.to_string(),
        name: String::new(),
        description: None,
    };
    app.set_mentions(Arc::new(vec![
        mention("alpha", "shared://doc"),
        mention("beta", "shared://doc"),
        mention("alpha", "only://here"),
    ]));
    type_text(&mut app, "@shared");
    press(&mut app, KeyCode::Down);
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(
        app.input.text(),
        "@shared://doc@beta ",
        "an ambiguous uri must name the selected server so the reader can resolve it"
    );

    // A uri only one server lists stays the plain `@<uri>`.
    app.input.take();
    type_text(&mut app, "@only");
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.input.text(), "@only://here ");
}

#[test]
fn esc_closes_the_list_without_interrupting_until_the_token_changes() {
    let mut app = app_with_files();
    app.running = true;
    type_text(&mut app, "@ma");
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert!(app.slash.completion.is_none());
    assert_eq!(app.input.text(), "@ma");
    assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
    type_text(&mut app, "i");
    assert!(app.slash.completion.is_some());
}

#[test]
fn a_paste_edits_the_input_and_refreshes_the_list() {
    let mut app = app_with_files();
    app.handle_input(Input::Paste("see @READ".into()));
    assert_eq!(app.input.text(), "see @READ");
    assert!(app.slash.completion.is_some());
}

#[test]
fn ctrl_v_asks_for_a_clipboard_attach() {
    let mut app = app();
    assert_eq!(
        app.handle_input(Input::Key(KeyEvent::new(
            KeyCode::Char('v'),
            KeyModifiers::CONTROL,
        ))),
        Action::AttachClipboard
    );
    // A terminal that swallows Ctrl+V delivers its paste through the bracketed path.
    app.handle_input(Input::Paste("typed text".into()));
    assert_eq!(app.input.text(), "typed text");
}

#[test]
fn a_multi_line_paste_is_inserted_and_does_not_submit() {
    let mut app = app();
    let action = app.handle_input(Input::Paste("a\nb".into()));
    assert_eq!(action, Action::None);
    assert_eq!(app.input.text(), "a\nb");
    assert!(app.history.is_empty());
}

#[test]
fn a_dropped_pdf_pastes_as_an_attachment_and_other_paths_stay_text() {
    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("notes.pdf");
    std::fs::write(&pdf, b"%PDF-1.7\nbody").unwrap();
    let text = dir.path().join("plain.txt");
    std::fs::write(&text, b"hello").unwrap();

    let mut app = app();
    app.handle_input(Input::Paste(pdf.to_string_lossy().into_owned()));
    assert_eq!(app.input.text(), "");
    assert_eq!(app.input.attachments().len(), 1);
    let pending = &app.input.attachments()[0];
    assert_eq!(pending.label, "notes.pdf");
    assert!(matches!(pending.media, PendingMedia::Pdf));

    app.handle_input(Input::Paste(text.to_string_lossy().into_owned()));
    assert_eq!(app.input.text(), text.to_string_lossy());
    assert_eq!(app.input.attachments().len(), 1);
}

#[test]
fn a_dropped_non_regular_path_stays_text() {
    let dir = tempfile::tempdir().unwrap();
    let not_a_file = dir.path().join("dir");
    std::fs::create_dir(&not_a_file).unwrap();

    let mut app = app();
    app.handle_input(Input::Paste(not_a_file.to_string_lossy().into_owned()));
    assert_eq!(app.input.text(), not_a_file.to_string_lossy());
    assert!(!app.input.has_attachments());
}

#[test]
fn a_dropped_pdf_over_the_cap_is_refused_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("big.pdf");
    let mut body = b"%PDF-".to_vec();
    body.resize((MAX_ATTACHMENT_BYTES + 1) as usize, b'x');
    std::fs::write(&pdf, body).unwrap();

    let mut app = app();
    app.handle_input(Input::Paste(pdf.to_string_lossy().into_owned()));
    assert!(!app.input.has_attachments());
    assert!(
        app.attach_notice
            .as_deref()
            .is_some_and(|why| why.contains("capped at 5.0 MB")),
        "{:?}",
        app.attach_notice
    );
}

#[test]
fn enter_carries_the_chips_and_mid_turn_sending_refuses() {
    let mut idle = app();
    idle.input.attach(crate::input::PendingAttachment {
        label: "shot.png".into(),
        path: std::path::PathBuf::from("/scratch/shot.png"),
        media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
        size: 1024,
    });
    type_text(&mut idle, "look at this");
    let action = press(&mut idle, KeyCode::Enter);
    let Action::Submit(text, attachments) = action else {
        panic!("a submit, got {action:?}");
    };
    assert_eq!(text, "look at this");
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].label, "shot.png");
    assert!(!idle.input.has_attachments());

    // Mid-turn, a message with attachments is not queued: the chips stay.
    let mut mid = app();
    mid.running = true;
    mid.input.attach(crate::input::PendingAttachment {
        label: "shot.png".into(),
        path: std::path::PathBuf::from("/scratch/shot.png"),
        media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
        size: 1024,
    });
    type_text(&mut mid, "later");
    assert_eq!(press(&mut mid, KeyCode::Enter), Action::None);
    assert!(mid.input.has_attachments());
    assert!(
        mid.refusal
            .as_deref()
            .is_some_and(|why| why.contains("mid-turn")),
        "{:?}",
        mid.refusal
    );
}

#[test]
fn enter_with_only_chips_submits_an_empty_prompt() {
    let mut only = app();
    only.input.attach(crate::input::PendingAttachment {
        label: "shot.png".into(),
        path: std::path::PathBuf::from("/scratch/shot.png"),
        media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
        size: 1024,
    });
    let action = press(&mut only, KeyCode::Enter);
    let Action::Submit(text, attachments) = action else {
        panic!("a submit, got {action:?}");
    };
    assert_eq!(text, "");
    assert_eq!(attachments.len(), 1);
    assert!(!only.input.has_attachments());

    // No text and no chips is still a no-op.
    let mut bare = app();
    assert_eq!(press(&mut bare, KeyCode::Enter), Action::None);
}

#[test]
fn chips_are_refused_in_an_agents_view() {
    let mut app = viewing_app();
    app.input.attach(crate::input::PendingAttachment {
        label: "shot.png".into(),
        path: std::path::PathBuf::from("/scratch/shot.png"),
        media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
        size: 1024,
    });
    type_text(&mut app, "look");
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert!(app.input.has_attachments());
    assert!(
        app.shown()
            .entries
            .iter()
            .any(|e| matches!(e, crate::transcript::Entry::Notice { headline, .. } if headline.contains("main conversation")))
    );
}

fn unavailable() -> UnavailablePrompt {
    let (reply, _choice) = oneshot::channel();
    let info = fontaine_sdk::core::permissions::GuardianUnavailable {
        model: "a/b".into(),
        reason: "no key".into(),
        tool: "shell".into(),
    };
    UnavailablePrompt::new(info, Vec::new(), reply)
}

#[test]
fn an_open_prompt_keeps_its_keys_from_the_completion_list() {
    for open in ["approval", "denied", "unavailable", "question"] {
        let mut app = app_with_files();
        type_text(&mut app, "@ma");
        assert!(app.slash.completion.is_some());
        match open {
            "approval" => app.approval = Some(approval()),
            "denied" => app.denied = Some(DeniedList::new(Vec::new())),
            "question" => {
                app.begin_question("root".into(), vec![ask(false)], oneshot::channel().0);
            }
            _ => app.dialogs.begin(Dialog::Unavailable(unavailable())),
        }
        for code in [
            KeyCode::Down,
            KeyCode::Tab,
            KeyCode::Enter,
            KeyCode::Char('y'),
        ] {
            let action = press(&mut app, code);
            assert!(matches!(action, Action::None), "{open}: {action:?}");
            assert_eq!(app.input.text(), "@ma", "{open}");
            assert_eq!(app.slash.completion.as_ref().unwrap().selected, 0, "{open}");
        }
    }
}

fn usage_pause_prompt() -> (UsagePausePrompt, oneshot::Receiver<PauseChoice>) {
    let (reply, choice) = oneshot::channel();
    let info = fontaine_sdk::core::usage_pause::PauseInfo::new(
        fontaine_sdk::core::quota::UsageRole::Main,
        "work",
        None,
    );
    (UsagePausePrompt::new(info, Vec::new(), reply), choice)
}

#[test]
fn an_open_usage_pause_prompt_owns_the_keys_so_typing_never_reaches_the_message_box() {
    let mut app = app();
    let (prompt, _choice) = usage_pause_prompt();
    app.dialogs.begin(Dialog::UsagePause(prompt));
    app.session.usage_pause_text =
        Some("paused — work usage window spent, reset time unknown".into());
    app.sync_usage_pause();
    let overlay = crate::view::overlay(&app, 80, 24, false);
    assert_eq!(overlay.title, "usage paused");
    assert!(overlay.needs_answer());
    let body = overlay
        .body
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        body.contains("paused — work usage window spent, reset time unknown"),
        "{body}"
    );
    type_text(&mut app, "rcs");
    assert!(app.input.is_empty());
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(
        app.pending_prompt().map(|(kind, _)| kind),
        Some(PromptKind::UsagePause)
    );
    app.finish_usage_pause(PauseChoice::Resume);
    assert!(!app.dialogs.is_open(DialogKind::UsagePause));
}

#[test]
fn a_pause_that_ends_on_its_own_closes_its_prompt() {
    let mut app = app();
    let (prompt, choice) = usage_pause_prompt();
    app.dialogs.begin(Dialog::UsagePause(prompt));
    app.prune_closed();
    assert!(app.dialogs.is_open(DialogKind::UsagePause));
    drop(choice);
    app.prune_closed();
    assert!(!app.dialogs.is_open(DialogKind::UsagePause));
}

#[test]
fn afk_leaves_the_pause_to_run_to_its_deadline() {
    let mut app = app();
    let (prompt, mut choice) = usage_pause_prompt();
    app.dialogs.begin(Dialog::UsagePause(prompt));
    assert_eq!(app.answer_for_afk(), 1);
    assert_eq!(choice.try_recv(), Ok(PauseChoice::Wait));
}

#[test]
fn an_open_approval_keeps_its_keys_from_the_search() {
    let mut app = app();
    app.history.push("earlier");
    ctrl(&mut app, 'r');
    app.approval = Some(approval());
    let before = app.approval.as_ref().unwrap().selected();
    press(&mut app, KeyCode::Down);
    type_text(&mut app, "x");
    assert_ne!(app.approval.as_ref().unwrap().selected(), before);
    assert_eq!(app.search.as_ref().unwrap().query, "");
    assert!(app.input.is_empty());
}

#[test]
fn esc_with_the_denied_list_open_closes_it_and_leaves_the_completion() {
    let mut app = app_with_files();
    app.running = true;
    type_text(&mut app, "@ma");
    app.denied = Some(DeniedList::new(Vec::new()));
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert!(app.denied.is_none());
    assert!(app.slash.completion.is_some());
}

#[test]
fn esc_with_an_approval_open_while_running_interrupts() {
    let mut app = app();
    app.running = true;
    app.approval = Some(approval());
    assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
}

fn menu_names(app: &App) -> Vec<String> {
    app.slash_menu()
        .map(|m| m.matches.iter().map(|e| e.name.clone()).collect())
        .unwrap_or_default()
}

fn selected_name(app: &App) -> String {
    let menu = app.slash_menu().expect("menu is open");
    menu.matches[menu.selected].name.clone()
}

#[test]
fn the_slash_menu_opens_for_a_name_being_typed() {
    let mut app = app();
    assert!(app.slash_menu().is_none());
    type_text(&mut app, "/");
    assert!(app.slash_menu().is_some());
    type_text(&mut app, "model");
    assert_eq!(menu_names(&app), ["model", "guardian-model"]);
    type_text(&mut app, " x");
    assert!(app.slash_menu().is_none());
    app.input.set_text("/zzz");
    assert!(app.slash_menu().is_none());
}

fn with_zork(app: &mut App) {
    for name in ["zork-alpha", "zork-alphabet", "zork-beta"] {
        app.slash.menu.push(MenuEntry {
            name: name.into(),
            hint: None,
            description: "d".into(),
            aliases: Vec::new(),
        });
    }
}

#[test]
fn the_menu_opens_for_a_slash_token_after_whitespace() {
    let mut app = app();
    type_text(&mut app, "hello /model");
    assert_eq!(menu_names(&app), ["model", "guardian-model"]);
    assert!(!app.slash_menu().unwrap().bare);
    app.input.set_text("a/model");
    assert!(app.slash_menu().is_none());
    app.input.set_text("hello /model x");
    assert!(app.slash_menu().is_none());
    app.input.set_text("a\n/add");
    assert!(app.slash_menu().is_some());
}

#[test]
fn the_menu_stays_shut_in_shell_mode() {
    let mut app = app();
    type_text(&mut app, "!ls /u");
    assert!(app.slash_menu().is_none());
    app.input.set_text("!cd /p");
    assert!(app.slash_menu().is_none());
}

#[test]
fn inline_tab_replaces_only_the_token() {
    let mut app = app();
    type_text(&mut app, "please run /add");
    assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
    assert_eq!(app.input.text(), "please run /add-dir ");
    assert!(app.slash_menu().is_none());

    app.input.set_text("run /cle now");
    for _ in 0.." now".len() {
        press(&mut app, KeyCode::Left);
    }
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "run /clear now");
    assert!(app.slash_menu().is_some());
}

#[test]
fn tab_extends_to_the_common_prefix_before_accepting() {
    let mut app = app();
    with_zork(&mut app);
    type_text(&mut app, "/zork-al");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "/zork-alpha");
    assert_eq!(menu_names(&app), ["zork-alpha", "zork-alphabet"]);
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "/zork-alpha");
    assert_eq!(selected_name(&app), "zork-alpha");

    app.input.set_text("/zork-");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "/zork-alpha");

    app.input.set_text("go /zork-al");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "go /zork-alpha");
}

#[test]
fn tab_through_a_contains_match_does_not_narrow() {
    let mut app = app();
    type_text(&mut app, "/mod");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "/model ");
}

#[test]
fn inline_enter_submits_the_text_as_typed() {
    let mut app = app();
    type_text(&mut app, "go /mod");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Submit("go /mod".into(), Vec::new())
    );
}

#[test]
fn the_selection_is_keyed_on_the_token() {
    let mut app = app();
    type_text(&mut app, "/model /model");
    press(&mut app, KeyCode::Down);
    assert_eq!(selected_name(&app), "guardian-model");
    for _ in 0..7 {
        press(&mut app, KeyCode::Left);
    }
    assert_eq!(selected_name(&app), "model");
}

#[test]
fn esc_dismisses_an_inline_menu_until_the_text_changes() {
    let mut app = app();
    type_text(&mut app, "go /mod");
    press(&mut app, KeyCode::Esc);
    assert!(app.slash_menu().is_none());
    type_text(&mut app, "e");
    assert!(app.slash_menu().is_some());
}

#[test]
fn up_and_down_move_the_selection_and_clamp() {
    let mut app = app();
    type_text(&mut app, "/model");
    assert_eq!(selected_name(&app), "model");
    press(&mut app, KeyCode::Up);
    assert_eq!(selected_name(&app), "model");
    press(&mut app, KeyCode::Down);
    assert_eq!(selected_name(&app), "guardian-model");
    press(&mut app, KeyCode::Down);
    assert_eq!(selected_name(&app), "guardian-model");
    // Typing another character starts over at the top.
    press(&mut app, KeyCode::Backspace);
    assert_eq!(selected_name(&app), "model");
}

#[test]
fn completion_list_down_clamps_at_the_last_match() {
    let mut app = app_with_many_files();
    type_text(&mut app, "@f");
    let list = app.slash.completion.as_ref().expect("completion is open");
    let total = list.matches.len();
    assert!(total > 8, "need more than 8 matches, got {total}");
    // Press Down more times than there are entries.
    for _ in 0..total + 5 {
        press(&mut app, KeyCode::Down);
    }
    assert_eq!(
        app.slash.completion.as_ref().unwrap().selected,
        total - 1,
        "selected must clamp at the last match"
    );
}

fn app_with_many_files() -> App {
    let mut app = app();
    app.primary_root = PathBuf::from("/w");
    let files: Vec<String> = (0..20).map(|i| format!("/w/file{i:02}.rs")).collect();
    app.set_files(Arc::new(files));
    app
}

#[test]
fn tab_narrows_to_the_common_prefix_before_accepting() {
    let mut app = app_with_files();
    type_text(&mut app, "@src/m");
    assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
    assert_eq!(app.input.text(), "@src/ma");
    assert_eq!(
        app.slash.completion.as_ref().unwrap().mention.query,
        "src/ma"
    );
    assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
    assert_eq!(app.input.text(), "@src/main.rs ");
    assert!(app.slash.completion.is_none());
}

#[test]
fn tab_narrowing_treats_backslash_as_a_separator() {
    let mut app = app();
    app.primary_root = PathBuf::from("/w");
    app.set_files(Arc::new(vec![
        "/w/src\\main.rs".to_string(),
        "/w/src\\manual.md".to_string(),
    ]));
    type_text(&mut app, "@src/m");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "@src\\ma");
}

fn app_with_directories() -> App {
    let mut app = app();
    app.primary_root = PathBuf::from("/w");
    app.set_files(Arc::new(vec![
        "/w/tasks/".to_string(),
        "/w/tasks/plan.md".to_string(),
        "/w/rust/core/src/tasks.rs".to_string(),
    ]));
    app
}

#[test]
fn tab_on_a_directory_inserts_it_without_a_space_and_lists_its_children() {
    let mut app = app_with_directories();
    type_text(&mut app, "@task");
    assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
    assert_eq!(app.input.text(), "@tasks/");
    let list = app
        .slash
        .completion
        .as_ref()
        .expect("the children are listed");
    assert_eq!(
        list.matches,
        vec![complete::Candidate::File("tasks/plan.md".into())]
    );
}

#[test]
fn a_child_file_completes_into_a_message_that_submits() {
    let mut app = app_with_directories();
    type_text(&mut app, "@task");
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "@tasks/plan.md ");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Submit("@tasks/plan.md".into(), Vec::new())
    );
}

#[test]
fn tab_completes_with_a_space_only_when_there_is_an_argument() {
    let mut app = app();
    type_text(&mut app, "/add");
    assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
    assert_eq!(app.input.text(), "/add-dir ");
    assert!(app.slash_menu().is_none());

    app.input.take();
    type_text(&mut app, "/cle");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "/clear");
    assert!(app.slash_menu().is_some());
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "/clear");
}

#[test]
fn tab_on_an_alias_match_substitutes_the_canonical_name() {
    let mut app = app();
    type_text(&mut app, "/reset");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.input.text(), "/clear");
}

#[test]
fn enter_runs_a_command_without_a_required_argument_and_completes_one_with() {
    let mut app = app();
    type_text(&mut app, "/rese");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Submit("/clear".into(), Vec::new())
    );
    assert!(app.input.is_empty());

    type_text(&mut app, "/permissions");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Submit("/permissions".into(), Vec::new())
    );

    type_text(&mut app, "/add");
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(app.input.text(), "/add-dir ");
}

#[test]
fn esc_dismisses_the_menu_until_the_text_changes_and_does_not_interrupt() {
    let mut app = app();
    app.running = true;
    type_text(&mut app, "/mod");
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert!(app.slash_menu().is_none());
    type_text(&mut app, "e");
    assert!(app.slash_menu().is_some());
    // With the menu closed, the next Esc interrupts the turn.
    press(&mut app, KeyCode::Esc);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
}

#[test]
fn a_paste_clears_the_menu_dismissal() {
    let mut app = app();
    type_text(&mut app, "/mod");
    press(&mut app, KeyCode::Esc);
    app.handle_input(Input::Paste("e".into()));
    press(&mut app, KeyCode::Backspace);
    assert!(app.slash_menu().is_some());
}

#[test]
fn a_dismissed_menu_reopens_for_the_same_text_in_a_later_message() {
    let mut app = app();
    type_text(&mut app, "/");
    press(&mut app, KeyCode::Esc);
    assert!(app.slash_menu().is_none());
    press(&mut app, KeyCode::Backspace);
    type_text(&mut app, "/");
    assert!(app.slash_menu().is_some());
}

#[test]
fn the_menu_selection_does_not_return_with_the_same_typed_name() {
    let mut app = app();
    type_text(&mut app, "/mod");
    press(&mut app, KeyCode::Down);
    let moved = selected_name(&app);
    press(&mut app, KeyCode::Char('e'));
    press(&mut app, KeyCode::Backspace);
    assert_ne!(selected_name(&app), moved);
}

fn some_todos() -> Vec<fontaine_sdk::tools::todo::TodoItem> {
    vec![fontaine_sdk::tools::todo::TodoItem {
        content: "write".into(),
        status: fontaine_sdk::tools::todo::TodoStatus::Pending,
    }]
}

#[test]
fn ctrl_t_toggles_the_task_list_unless_the_agents_panel_has_the_keys() {
    let mut app = app();
    app.todos.set_items(some_todos());
    assert_eq!(ctrl(&mut app, 't'), Action::None);
    assert!(app.todos.expanded);
    app.agents = Some(AgentsPanel::new());
    ctrl(&mut app, 't');
    assert!(app.todos.expanded);
    app.agents = None;
    ctrl(&mut app, 't');
    assert!(!app.todos.expanded);
}

#[test]
fn ctrl_t_toggles_the_task_list_while_the_agent_list_is_focused() {
    let mut app = app();
    app.todos.set_items(some_todos());
    app.agent_list.focused = true;
    ctrl(&mut app, 't');
    assert!(app.todos.expanded);
}

#[test]
fn the_agents_panel_has_no_default_key() {
    let mut unbound = app();
    ctrl(&mut unbound, 't');
    assert!(unbound.agents.is_none());
    let mut bound = app();
    bound.keymap = Keymap::resolve(
        &[("f2".to_string(), "agents_panel".to_string())]
            .into_iter()
            .collect(),
    )
    .unwrap();
    press(&mut bound, KeyCode::F(2));
    assert!(bound.agents.is_some());
}

#[test]
fn the_todos_key_says_so_when_there_are_no_tasks() {
    let mut app = app();
    ctrl(&mut app, 't');
    assert!(app.todos.expanded);
    assert_eq!(last_notice(&app), Some("no tasks"));
}

#[test]
fn the_no_tasks_notice_goes_to_the_viewed_agents_transcript() {
    let mut app = app();
    app.view(Some("a1".into()));
    ctrl(&mut app, 't');
    assert!(app.transcript.entries.is_empty());
    assert!(matches!(
        app.shown().entries.last(),
        Some(crate::transcript::Entry::Notice { headline, .. }) if headline == "no tasks"
    ));
}

#[test]
fn ctrl_o_opens_and_closes_the_transcript_view() {
    let mut app = app();
    assert_eq!(ctrl(&mut app, 'o'), Action::None);
    assert!(app.transcript_view.is_some());
    assert!(app.covered());
    ctrl(&mut app, 'o');
    assert!(app.transcript_view.is_none());
    for closing in [KeyCode::Esc, KeyCode::Char('q')] {
        ctrl(&mut app, 'o');
        assert_eq!(press(&mut app, closing), Action::None);
        assert!(app.transcript_view.is_none(), "{closing:?}");
    }
}

#[test]
fn ctrl_c_closes_the_transcript_view_without_interrupting_or_quitting() {
    let mut app = app();
    app.running = true;
    ctrl(&mut app, 'o');
    assert_eq!(ctrl(&mut app, 'c'), Action::None);
    assert!(app.transcript_view.is_none());
    assert_eq!(ctrl(&mut app, 'c'), Action::Interrupt);
}

#[test]
fn ctrl_c_leaves_an_overlay_above_the_transcript_view_to_its_own_path() {
    let mut app = app();
    app.running = true;
    ctrl(&mut app, 'o');
    app.dialogs.begin(Dialog::Unavailable(unavailable()));
    assert_eq!(ctrl(&mut app, 'c'), Action::Interrupt);
    assert!(app.transcript_view.is_some());
}

#[test]
fn the_transcript_view_ignores_typing_and_the_other_global_keys() {
    let mut app = app();
    ctrl(&mut app, 'o');
    type_text(&mut app, "hello");
    assert_eq!(app.input.text(), "");
    let panels_before = app.agents.is_none();
    ctrl(&mut app, 't');
    ctrl(&mut app, 'v');
    ctrl(&mut app, 'l');
    ctrl(&mut app, 't');
    assert!(panels_before && app.agents.is_none());
    assert!(!app.todos.expanded);
    assert!(!app.reprint);
    assert!(app.transcript_view.is_some());
    app.handle_input(Input::Paste("pasted".into()));
    assert_eq!(app.input.text(), "");
}

#[test]
fn the_transcript_key_is_ignored_while_the_agents_panel_has_the_keys() {
    let mut app = app();
    app.agents = Some(AgentsPanel::new());
    ctrl(&mut app, 'o');
    assert!(app.transcript_view.is_none());
}

#[test]
fn the_transcript_key_does_not_open_a_view_under_an_approval() {
    let mut app = app();
    app.approval = Some(approval());
    ctrl(&mut app, 'o');
    assert!(app.transcript_view.is_none());
}

#[test]
fn an_approval_takes_precedence_and_the_view_is_still_open_after_it_closes() {
    let mut app = app();
    ctrl(&mut app, 'o');
    app.approval = Some(approval());
    assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "approval");
    ctrl(&mut app, 'o');
    assert!(app.transcript_view.is_some());
    // The view does not take Esc while the approval is up.
    press(&mut app, KeyCode::Esc);
    assert!(app.transcript_view.is_some());
    app.approval = None;
    assert_eq!(
        crate::view::overlay(&app, 60, 30, false).title,
        "transcript"
    );
}

#[test]
fn the_transcript_key_prints_in_linear_mode_and_opens_nothing() {
    let mut app = app();
    app.linear = true;
    ctrl(&mut app, 'o');
    assert!(app.transcript_view.is_none());
    assert!(app.transcript_print);
}

#[test]
fn a_rebound_transcript_key_closes_the_view() {
    let mut app = app();
    app.keymap = Keymap::resolve(
        &[("f4".to_string(), "transcript".to_string())]
            .into_iter()
            .collect(),
    )
    .unwrap();
    press(&mut app, KeyCode::F(4));
    assert!(app.transcript_view.is_some());
    press(&mut app, KeyCode::F(4));
    assert!(app.transcript_view.is_none());
}

fn alt(app: &mut App, code: KeyCode) -> Action {
    app.handle_input(key(code, KeyModifiers::ALT))
}

fn with_a_call(app: &mut App) {
    app.transcript.on_event(SessionEvent::ToolCall {
        id: "a".into(),
        tool: "shell".into(),
        args: serde_json::json!({ "command": "go" }),
    });
    app.transcript.on_event(SessionEvent::ToolResult {
        id: "a".into(),
        tool: "shell".into(),
        success: true,
        text: "out".into(),
    });
}

#[test]
fn alt_pageup_opens_a_view_focused_on_the_latest_card() {
    let mut app = app();
    with_a_call(&mut app);
    assert_eq!(alt(&mut app, KeyCode::PageUp), Action::None);
    assert!(app.transcript_view.is_some());
    // Alt+PgUp inside the view moves focus rather than closing or opening another view.
    alt(&mut app, KeyCode::PageUp);
    assert!(app.transcript_view.is_some());
}

#[test]
fn alt_pageup_with_no_card_says_so_until_the_next_input() {
    let mut app = app();
    alt(&mut app, KeyCode::PageUp);
    assert!(app.transcript_view.is_none());
    assert_eq!(
        app.attach_notice.as_deref(),
        Some("no tool call or reasoning yet")
    );
    app.running = true;
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(app.attach_notice, None);
}

#[test]
fn alt_pageup_with_no_card_is_a_transcript_notice_in_linear_mode() {
    let mut app = app();
    app.linear = true;
    alt(&mut app, KeyCode::PageUp);
    assert_eq!(app.attach_notice, None);
    assert!(matches!(
        app.transcript.entries.last(),
        Some(crate::transcript::Entry::Notice { headline, .. })
            if headline == "no tool call or reasoning yet"
    ));
}

#[test]
fn alt_pageup_in_linear_mode_prints_the_card_and_opens_no_view() {
    let mut app = app();
    app.linear = true;
    with_a_call(&mut app);
    alt(&mut app, KeyCode::PageUp);
    assert!(app.transcript_view.is_none());
    assert!(app.card_print);
}

#[test]
fn pageup_opens_a_view_one_page_up_and_the_card_keys_ignore_an_approval() {
    let mut app = app();
    press(&mut app, KeyCode::PageUp);
    assert!(app.transcript_view.is_some());
    let mut app = App::new(PermissionMode::Manual, "m".into());
    app.approval = Some(approval());
    with_a_call(&mut app);
    press(&mut app, KeyCode::PageUp);
    alt(&mut app, KeyCode::PageUp);
    assert!(app.transcript_view.is_none());
    assert_eq!(app.attach_notice, None);
}

#[test]
fn rebinding_card_previous_moves_the_behavior() {
    let mut app = app();
    with_a_call(&mut app);
    app.keymap = Keymap::resolve(
        &[("f6".to_string(), "card_previous".to_string())]
            .into_iter()
            .collect(),
    )
    .unwrap();
    press(&mut app, KeyCode::F(6));
    assert!(app.transcript_view.is_some());
}

fn job_output_call(app: &mut App, call: &str) -> Entry {
    app.transcript.on_event(SessionEvent::ToolCall {
        id: "j".into(),
        tool: "job_output".into(),
        args: serde_json::json!({ "id": call }),
    });
    app.transcript.entries.last().cloned().expect("the call")
}

fn agent_says(app: &mut App, id: &str, lines: usize) {
    for i in 0..lines {
        app.view_of(id.into())
            .transcript
            .notice(format!("said {i}"));
    }
}

fn texts(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

#[test]
fn a_pending_job_output_tails_its_agent_by_id_and_by_name() {
    let mut app = app();
    agent_says(&mut app, "agent-7", 12);
    let by_id = job_output_call(&mut app, "agent-7");
    let rows = texts(&app.live_tail(&by_id, 40).expect("a tail"));
    assert_eq!(rows.len(), crate::transcript::REASONING_ROWS);
    assert_eq!(rows[0], "  ┊ · said 7");
    assert_eq!(rows[4], "  ┊ · said 11");

    app.agent_summaries = vec![crate::remote::AgentSummary {
        id: Some("agent-7".into()),
        name: "plan-review".into(),
        parent: None,
        agent_type: String::new(),
        model: String::new(),
        status: "running".into(),
        depth: 1,
        spend: String::new(),
        idle: false,
    }];
    let by_name = job_output_call(&mut app, "plan-review");
    assert_eq!(app.live_tail(&by_name, 40).expect("a tail").len(), 5);
    let unknown = job_output_call(&mut app, "nobody");
    assert!(app.live_tail(&unknown, 40).is_none());
}

#[test]
fn a_job_id_a_settled_call_and_a_quiet_agent_get_no_tail() {
    let mut app = app();
    agent_says(&mut app, "job-1", 3);
    let job = job_output_call(&mut app, "job-1");
    assert!(app.live_tail(&job, 40).is_none());
    app.view_of("quiet".into());
    let quiet = job_output_call(&mut app, "quiet");
    assert!(app.live_tail(&quiet, 40).is_none());
    agent_says(&mut app, "quiet", 2);
    let mut settled = job_output_call(&mut app, "quiet");
    if let Entry::Tool { status, .. } = &mut settled {
        *status = ToolStatus::Done;
    }
    assert!(app.live_tail(&settled, 40).is_none());
}

#[test]
fn ctrl_c_closes_the_menu_before_it_quits() {
    let mut app = app();
    type_text(&mut app, "/mod");
    assert_eq!(ctrl(&mut app, 'c'), Action::None);
    assert!(app.slash_menu().is_none());
    assert_eq!(ctrl(&mut app, 'c'), Action::Quit);
}

#[test]
fn the_menu_stays_shut_and_keyless_under_every_panel() {
    let panels: Vec<fn(&mut App)> = vec![
        |a| a.approval = Some(approval()),
        |a| a.agents = Some(AgentsPanel::new()),
        |a| a.accounts = Some(dialog_on_key_screen()),
        |a| {
            a.dialogs
                .begin(Dialog::Server(crate::server_prompt::new("s", "d")))
        },
        |a| a.denied = Some(DeniedList::new(Vec::new())),
        |a| a.begin_question("root".into(), vec![ask(false)], oneshot::channel().0),
    ];
    for open in panels {
        let mut app = app();
        type_text(&mut app, "/add");
        open(&mut app);
        assert!(app.covered());
        assert!(app.slash_menu().is_none());
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/add");
    }
}

#[test]
fn the_menu_yields_to_history_search_and_the_file_list() {
    let mut app = app_with_files();
    type_text(&mut app, "/mod");
    ctrl(&mut app, 'r');
    assert!(app.slash_menu().is_none());
    press(&mut app, KeyCode::Esc);
    assert!(app.slash_menu().is_some());

    app.input.set_text("/mod @ma");
    app.refresh_completion();
    assert!(app.slash.completion.is_some());
    assert!(app.slash_menu().is_none());

    let mut app = app_with_files();
    type_text(&mut app, "hi /mod");
    ctrl(&mut app, 'r');
    assert!(app.slash_menu().is_none());
    press(&mut app, KeyCode::Esc);
    assert!(app.slash_menu().is_some());
}

#[test]
fn with_the_menu_closed_the_keys_behave_as_before() {
    let mut app = app();
    app.history.push("older");
    assert_eq!(press(&mut app, KeyCode::Up), Action::None);
    assert_eq!(app.input.text(), "older");
    app.input.take();
    type_text(&mut app, "hello");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::Submit("hello".into(), Vec::new())
    );
}

#[test]
fn recalling_a_slash_entry_does_not_hand_the_next_up_to_the_menu() {
    let mut app = app();
    app.history.push("older");
    app.history.push("/mod");
    press(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), "/mod");
    assert!(app.slash_menu().is_none());
    press(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), "older");
}

#[test]
fn two_escapes_at_an_idle_empty_prompt_open_the_rewind_picker() {
    let mut app = app();
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::OpenRewind);
    // The press is spent: a third starts over.
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
}

#[test]
fn a_slow_second_escape_or_a_key_between_does_not_open_it() {
    let mut app = app();
    press(&mut app, KeyCode::Esc);
    app.last_esc = Some(std::time::Instant::now() - ESC_DOUBLE_PRESS * 2);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Left);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
}

#[test]
fn escapes_other_meanings_win_and_do_not_start_the_double_press() {
    // Typed text: Esc has nothing to cancel, but the prompt is not empty.
    let mut app = app();
    type_text(&mut app, "draft");
    press(&mut app, KeyCode::Esc);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);

    // A running turn: Esc interrupts, twice.
    let mut app = self::app();
    app.running = true;
    assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);

    // A pending loop wakeup: Esc cancels it even with a suggestion shown.
    let mut app = self::app();
    app.session.wakeup_pending = true;
    app.suggest.suggestion = Some("next".into());
    assert_eq!(press(&mut app, KeyCode::Esc), Action::CancelWakeup);
    assert_eq!(app.suggest.unused_suggestions, 0);
    app.suggest.suggestion = None;
    // The second Esc is a first press.
    let mut app = self::app();
    app.session.wakeup_pending = true;
    assert_eq!(press(&mut app, KeyCode::Esc), Action::CancelWakeup);
    app.session.wakeup_pending = false;
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    assert_eq!(press(&mut app, KeyCode::Esc), Action::OpenRewind);

    // The slash menu closes on Esc without arming.
    let mut app = self::app();
    type_text(&mut app, "/");
    assert!(app.slash_menu().is_some());
    press(&mut app, KeyCode::Esc);
    assert!(app.slash_menu().is_none());
    app.input.set_text("");
    assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
}

#[test]
fn the_rewind_picker_takes_the_keyboard_and_a_confirmed_rewind_closes_it() {
    use fontaine_sdk::core::checkpoint::{RewindPlan, TurnSummary};
    let mut app = app();
    app.rewind = Some(RewindPicker::new(vec![TurnSummary {
        turn: 1,
        prompt: "first".into(),
        files: 0,
    }]));
    assert!(app.covered());
    type_text(&mut app, "ignored");
    assert!(app.input.is_empty());
    assert_eq!(press(&mut app, KeyCode::Enter), Action::SelectRewind(1));
    app.rewind.as_mut().unwrap().offer(RewindPlan {
        turn: 1,
        prompt: "first".into(),
        conv_n: 0,
        user_messages_before: 0,
        files: Vec::new(),
    });
    press(&mut app, KeyCode::Down);
    let action = press(&mut app, KeyCode::Enter);
    assert!(matches!(
        action,
        Action::Rewind {
            what: RewindWhat::Conversation,
            ..
        }
    ));
    assert!(app.rewind.is_none());
    app.restore_to_input("first");
    assert_eq!(app.input.text(), "first");
}

#[test]
fn an_altgr_character_blurs_the_focused_list_and_is_typed_into_the_prompt() {
    crate::input::with_altgr(true, || {
        let mut app = with_agent_list();
        app.agent_list.focused = true;
        app.handle_input(key(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert!(!app.agent_list.focused);
        assert_eq!(app.input.text(), "@");
    });
}

#[test]
fn a_bound_ctrl_alt_chord_still_fires_with_the_list_focused() {
    crate::input::with_altgr(true, || {
        let mut app = with_agent_list();
        app.keymap = Keymap::resolve(
            &[("ctrl+alt+@".to_string(), "todos".to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        app.todos.set_items(some_todos());
        app.agent_list.focused = true;
        app.handle_input(key(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert!(app.todos.expanded);
        assert_eq!(app.input.text(), "");
    });
}

#[test]
fn an_altgr_character_is_typed_into_the_history_search() {
    crate::input::with_altgr(true, || {
        let mut app = app();
        ctrl(&mut app, 'r');
        app.handle_input(key(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert_eq!(app.search.as_ref().map(|s| s.query.as_str()), Some("@"));
    });
}

mod ghost {
    use super::*;
    use crate::input::{PendingAttachment, PendingMedia};
    use fontaine_sdk::core::config::EditorMode;

    fn with_history(entries: &[&str]) -> App {
        let mut app = app();
        for entry in entries {
            app.history.push(entry);
        }
        app
    }

    fn suggesting(text: &str) -> App {
        let mut app = app();
        app.set_suggestion(text.into());
        app
    }

    #[test]
    fn tab_and_right_fill_the_input_from_a_suggestion_and_enter_then_submits() {
        for code in [KeyCode::Tab, KeyCode::Right] {
            let mut app = suggesting("run the tests");
            assert_eq!(app.ghost_text(), Some("run the tests"));
            app.suggest.unused_suggestions = 2;
            assert_eq!(press(&mut app, code), Action::None);
            assert_eq!(app.input.text(), "run the tests");
            assert!(app.suggest.suggestion.is_none());
            assert_eq!(
                app.suggest.unused_suggestions, 0,
                "accepting resets the back-off"
            );
            assert_eq!(
                press(&mut app, KeyCode::Enter),
                Action::Submit("run the tests".into(), Vec::new())
            );
        }
    }

    #[test]
    fn typing_dismisses_the_suggestion_and_counts_it_unused() {
        let mut app = suggesting("run the tests");
        type_text(&mut app, "x");
        assert_eq!(app.input.text(), "x");
        assert!(app.suggest.suggestion.is_none());
        assert_eq!(app.suggest.unused_suggestions, 1);
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.ghost_text(), None, "it does not come back");
    }

    #[test]
    fn escape_dismisses_the_suggestion() {
        let mut app = suggesting("run the tests");
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert!(app.suggest.suggestion.is_none());
        assert_eq!(app.suggest.unused_suggestions, 1);
        assert!(
            app.last_esc.is_none(),
            "it is not the first of a double press"
        );
    }

    #[test]
    fn starting_a_turn_drops_the_suggestion() {
        let mut app = suggesting("run the tests");
        app.set_running(true);
        assert!(app.suggest.suggestion.is_none());
        app.set_running(false);
        assert_eq!(app.ghost_text(), None);
    }

    #[test]
    fn an_automatic_turn_start_does_not_count_the_unseen_suggestion() {
        let mut app = suggesting("run the tests");
        app.suggest.automatic_turn = true;
        app.set_running(true);
        assert!(app.suggest.suggestion.is_none());
        assert_eq!(app.suggest.unused_suggestions, 0);
    }

    #[test]
    fn the_back_off_expires_after_human_turns_only() {
        let mut app = app();
        app.suggest.unused_suggestions = SUGGESTION_BACKOFF;
        app.suggest.automatic_turn = true;
        for _ in 0..SUGGESTION_BACKOFF_TURNS {
            app.note_turn_settled();
        }
        assert_eq!(app.suggest.unused_suggestions, SUGGESTION_BACKOFF);
        app.suggest.automatic_turn = false;
        for _ in 0..SUGGESTION_BACKOFF_TURNS {
            assert_eq!(app.suggest.unused_suggestions, SUGGESTION_BACKOFF);
            app.note_turn_settled();
        }
        assert_eq!(app.suggest.unused_suggestions, 0);
    }

    #[test]
    fn a_suggestion_arriving_after_the_human_moved_on_is_not_shown() {
        let mut busy = app();
        type_text(&mut busy, "abc");
        busy.set_suggestion("late".into());
        assert!(busy.suggest.suggestion.is_none());
        let mut running = app();
        running.set_running(true);
        running.set_suggestion("late".into());
        assert!(running.suggest.suggestion.is_none());
    }

    #[test]
    fn the_suggestion_is_neither_shown_nor_accepted_in_linear_mode() {
        let mut app = suggesting("run the tests");
        app.linear = true;
        assert_eq!(app.ghost_text(), None);
        press(&mut app, KeyCode::Tab);
        assert!(app.input.is_empty());
    }

    #[test]
    fn the_suggestion_is_hidden_behind_menus_overlays_attachments_and_views() {
        let mut app = suggesting("run the tests");
        app.search = Some(HistorySearch::default());
        assert_eq!(app.ghost_text(), None);
        app.search = None;
        app.viewing = Some("agent-1".into());
        assert_eq!(app.ghost_text(), None);
        app.viewing = None;
        app.attach_notice = None;
        app.input.attach(PendingAttachment {
            label: "a.png".into(),
            path: PathBuf::from("a.png"),
            media: PendingMedia::Pdf,
            size: 1,
        });
        assert_eq!(app.ghost_text(), None);
        app.input.take_attachments();
        assert_eq!(app.ghost_text(), Some("run the tests"));
        app.dialogs.begin(Dialog::Server(ConfirmPrompt::new(
            "t".into(),
            Vec::new(),
            "",
        )));
        assert_eq!(app.ghost_text(), None);
        // Tab does not fill an input the ghost is hidden behind.
        press(&mut app, KeyCode::Tab);
        assert!(app.input.is_empty());
    }

    #[test]
    fn shift_right_and_mapped_keys_do_not_accept_and_ctrl_alt_right_take_a_word() {
        let mut app = suggesting("run the tests");
        app.handle_input(key(KeyCode::Right, KeyModifiers::SHIFT));
        assert!(app.input.is_empty());
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            let mut app = suggesting("run the tests");
            app.handle_input(key(KeyCode::Right, modifiers));
            assert_eq!(app.input.text(), "run", "{modifiers:?}");
        }
        let mut app = suggesting("run the tests");
        app.keymap = Keymap::resolve(
            &[("ctrl+right".to_string(), "todos".to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
        assert!(app.input.is_empty());
    }

    #[test]
    fn a_word_of_a_history_completion_leaves_the_rest_dimmed() {
        let mut app = with_history(&["fix the parser"]);
        type_text(&mut app, "fix");
        app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
        assert_eq!(app.input.text(), "fix the");
        assert_eq!(app.ghost_text(), Some(" parser"));
        app.handle_input(key(KeyCode::Char('f'), KeyModifiers::ALT));
        assert_eq!(app.input.text(), "fix the parser");
        assert_eq!(app.ghost_text(), None);
    }

    #[test]
    fn a_word_of_a_suggestion_counts_as_using_it_and_keeps_the_rest() {
        for history_completion in [true, false] {
            let mut app = suggesting("run the tests");
            app.history_completion = history_completion;
            app.suggest.unused_suggestions = 2;
            app.handle_input(key(KeyCode::Right, KeyModifiers::ALT));
            assert_eq!(app.input.text(), "run");
            assert_eq!(app.ghost_text(), Some(" the tests"));
            assert!(app.suggest.suggestion.is_none());
            assert_eq!(app.suggest.unused_suggestions, 0);
            app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
            assert_eq!(app.input.text(), "run the");
            assert_eq!(app.ghost_text(), Some(" tests"));
            press(&mut app, KeyCode::Tab);
            assert_eq!(app.input.text(), "run the tests");
            assert_eq!(app.ghost_text(), None);
            assert_eq!(
                press(&mut app, KeyCode::Enter),
                Action::Submit("run the tests".into(), Vec::new())
            );
        }
    }

    #[test]
    fn the_suggestion_rest_dies_on_an_edit_without_counting_as_unused() {
        let mut app = suggesting("run the tests");
        app.handle_input(key(KeyCode::Right, KeyModifiers::ALT));
        type_text(&mut app, "x");
        assert!(app.suggest.suggestion_rest.is_none());
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.ghost_text(), None);
        assert_eq!(app.suggest.unused_suggestions, 0);
    }

    #[test]
    fn escape_and_a_turn_start_clear_the_suggestion_rest() {
        let mut app = suggesting("run the tests");
        app.handle_input(key(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert!(app.suggest.suggestion_rest.is_none());
        assert_eq!(app.ghost_text(), None);

        let mut app = suggesting("run the tests");
        app.handle_input(key(KeyCode::Right, KeyModifiers::ALT));
        app.set_running(true);
        assert!(app.suggest.suggestion_rest.is_none());
    }

    #[test]
    fn ctrl_right_without_ghost_text_still_moves_by_word() {
        let mut app = app();
        type_text(&mut app, "one two three");
        app.input.buffer_start();
        app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
        assert_eq!(app.input.cursor(), 3);
        assert_eq!(app.input.text(), "one two three");
    }

    #[test]
    fn vim_normal_mode_neither_shows_nor_accepts_and_insert_does() {
        let mut app = suggesting("run the tests");
        app.input.mode = EditorMode::Vim;
        app.input.vim = crate::input::VimState::Normal { pending: None };
        assert_eq!(app.ghost_text(), None);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Tab);
        assert!(app.input.is_empty());
        app.input.vim = crate::input::VimState::Insert;
        assert_eq!(app.ghost_text(), Some("run the tests"));
        press(&mut app, KeyCode::Right);
        assert_eq!(app.input.text(), "run the tests");

        let mut app = suggesting("run the tests");
        app.input.mode = EditorMode::Vim;
        app.input.vim = crate::input::VimState::Insert;
        app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
        assert_eq!(app.input.text(), "run");
    }

    #[test]
    fn history_completion_appends_the_remainder_on_tab_or_right() {
        for code in [KeyCode::Tab, KeyCode::Right] {
            let mut app = with_history(&["fix the parser", "fix the lexer"]);
            type_text(&mut app, "fix the p");
            assert_eq!(app.ghost_text(), Some("arser"));
            assert_eq!(press(&mut app, code), Action::None);
            assert_eq!(app.input.text(), "fix the parser");
            assert_eq!(app.ghost_text(), None, "nothing longer is left");
        }
    }

    #[test]
    fn history_completion_follows_the_cursor_the_switch_and_the_menus() {
        let mut app = with_history(&["fix the parser"]);
        type_text(&mut app, "fix");
        assert_eq!(app.ghost_text(), Some(" the parser"));
        press(&mut app, KeyCode::Left);
        assert_eq!(app.ghost_text(), None, "only at the end of the buffer");
        press(&mut app, KeyCode::End);
        assert_eq!(app.ghost_text(), Some(" the parser"));
        app.history_completion = false;
        assert_eq!(app.ghost_text(), None);

        let mut app = with_history(&["/model x", "!ls -la"]);
        type_text(&mut app, "/mo");
        assert_eq!(app.ghost_text(), None);
    }

    #[test]
    fn shell_history_completion_follows_typing_and_deleting() {
        let mut app = with_history(&["!git status", "!ls -la"]);
        type_text(&mut app, "!");
        assert_eq!(app.ghost_text(), None, "a bare ! pre-fills nothing");
        type_text(&mut app, "gi");
        assert_eq!(app.ghost_text(), Some("t status"));
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.ghost_text(), Some("it status"));
        type_text(&mut app, "i");
        assert_eq!(app.ghost_text(), Some("t status"));
        type_text(&mut app, "x");
        assert_eq!(app.ghost_text(), None);
    }

    #[test]
    fn shell_ghost_is_accepted_by_tab_or_right_and_submits_as_typed() {
        for code in [KeyCode::Tab, KeyCode::Right] {
            let mut app = with_history(&["!git status"]);
            type_text(&mut app, "!gi");
            assert_eq!(press(&mut app, code), Action::None);
            assert_eq!(app.input.text(), "!git status");
            assert_eq!(
                press(&mut app, KeyCode::Enter),
                Action::Shell("git status".into())
            );
        }
    }

    #[test]
    fn escape_dismisses_the_shell_ghost_until_the_text_changes() {
        let mut app = with_history(&["!git status"]);
        type_text(&mut app, "!gi");
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert_eq!(app.ghost_text(), None);
        assert_eq!(app.input.text(), "!gi");
        assert!(app.last_esc.is_none());
        type_text(&mut app, "t");
        assert_eq!(app.ghost_text(), Some(" status"));

        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.ghost_text(), Some("t status"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.ghost_text(), None);
        type_text(&mut app, "x");
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.ghost_text(), Some("t status"), "typing away revives it");
    }

    #[test]
    fn escape_still_interrupts_a_running_turn_with_a_shell_ghost() {
        let mut app = with_history(&["!git status"]);
        type_text(&mut app, "!gi");
        app.running = true;
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
    }

    #[test]
    fn the_shell_ghost_is_off_with_the_switch_and_never_crosses_modes() {
        let mut app = with_history(&["!git status", "git push"]);
        app.history_completion = false;
        type_text(&mut app, "!gi");
        assert_eq!(app.ghost_text(), None);
        let mut app = with_history(&["!git status", "git push"]);
        type_text(&mut app, "gi");
        assert_eq!(app.ghost_text(), Some("t push"));
    }

    #[test]
    fn history_completion_is_off_while_navigating_history_and_in_vim_normal() {
        let mut app = with_history(&["fix the parser", "fix"]);
        press(&mut app, KeyCode::Up);
        assert_eq!(app.input.text(), "fix");
        assert_eq!(app.ghost_text(), None, "the recalled text is not a draft");

        let mut app = with_history(&["fix the parser"]);
        type_text(&mut app, "fix");
        app.input.mode = EditorMode::Vim;
        app.input.vim = crate::input::VimState::Normal { pending: None };
        assert_eq!(app.ghost_text(), None);
    }

    #[test]
    fn ghost_text_is_never_part_of_the_input() {
        let mut app = with_history(&["fix the parser"]);
        type_text(&mut app, "fix");
        assert_eq!(app.input.text(), "fix");
        let mut app = suggesting("run the tests");
        assert_eq!(app.input.text(), "");
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    }

    #[test]
    fn a_reset_forgets_the_suggestion_and_the_counts() {
        let mut app = suggesting("run the tests");
        app.suggest.completed_turns = 4;
        app.suggest.unused_suggestions = 2;
        app.suggest.suggestion_due = true;
        app.reset_suggestions();
        assert!(app.suggest.suggestion.is_none() && !app.suggest.suggestion_due);
        assert_eq!(
            (app.suggest.completed_turns, app.suggest.unused_suggestions),
            (0, 0)
        );
    }
}

fn hosted() -> fontaine_sdk::core::composition_offer::Candidate {
    fontaine_sdk::core::composition_offer::Candidate::Jev {
        account: "a".into(),
    }
}

#[test]
fn the_plugin_and_setup_composition_dialogs_cover_the_input_like_every_other() {
    let plugin = Dialog::Plugin(ConfirmPrompt::new("t".into(), Vec::new(), ""));
    let composition =
        Dialog::SetupComposition(crate::setup_prompt::CompositionPrompt::new(vec![hosted()]));
    for dialog in [plugin, composition] {
        let mut app = app();
        assert!(!app.covered() && !app.covered_by_other_than_ticket());
        app.dialogs.begin(dialog);
        assert!(app.covered());
        assert!(app.covered_by_other_than_ticket());
        assert!(app.overlay_open());
    }
}

#[test]
fn a_one_off_confirmation_stays_open_on_keys_it_does_not_answer() {
    // Pins #891: the dialog closed on any key, answered or not.
    let confirm = || ConfirmPrompt::new("t".into(), Vec::new(), "");
    let mut cases = vec![
        (DialogKind::Server, Dialog::Server(confirm())),
        (DialogKind::Pairing, Dialog::Pairing(confirm())),
        (DialogKind::GuardianOff, Dialog::GuardianOff(confirm())),
        (DialogKind::AfkReview, Dialog::AfkReview(confirm())),
        (DialogKind::SkillTrust, Dialog::SkillTrust(confirm())),
        (DialogKind::Plugin, Dialog::Plugin(confirm())),
        (DialogKind::SetupReview, Dialog::SetupReview(confirm())),
        (
            DialogKind::SetupComposition,
            Dialog::SetupComposition(crate::setup_prompt::CompositionPrompt::new(vec![hosted()])),
        ),
    ]
    .into_iter()
    .map(|(kind, dialog)| {
        let mut app = app();
        app.dialogs.begin(dialog);
        (kind, app)
    })
    .collect::<Vec<_>>();
    for (kind, app) in &mut cases {
        assert!(matches!(press(app, KeyCode::Char('y')), Action::None));
        assert!(
            app.dialogs.is_open(*kind),
            "{kind:?} closed inside the grace"
        );
    }
    for (_, app) in &mut cases {
        app.answer_grace = std::time::Duration::ZERO;
    }
    for (kind, app) in &mut cases {
        assert!(matches!(press(app, KeyCode::Char('p')), Action::None));
        assert!(matches!(press(app, KeyCode::Enter), Action::None));
        assert!(matches!(ctrl(app, 'y'), Action::None));
        assert!(
            app.dialogs.is_open(*kind),
            "{kind:?} closed on a non-answer"
        );
        assert!(!matches!(press(app, KeyCode::Char('n')), Action::None));
        assert!(
            !app.dialogs.is_open(*kind),
            "{kind:?} stayed open on an answer"
        );
    }
}

#[test]
fn pending_prompts_and_overlays_step_through_the_dialogs_in_one_priority_order() {
    let confirm = || ConfirmPrompt::new("t".into(), Vec::new(), "");
    let mut app = app();
    let (pause, _choice) = usage_pause_prompt();
    for dialog in [
        Dialog::SetupComposition(crate::setup_prompt::CompositionPrompt::new(vec![hosted()])),
        Dialog::SetupReview(confirm()),
        Dialog::Plugin(confirm()),
        Dialog::SkillTrust(confirm()),
        Dialog::AfkReview(confirm()),
        Dialog::Bug(crate::bug_prompt::BugPrompt::new(
            "t".into(),
            "b".into(),
            fontaine_sdk::core::bug_report::Level::Minimal,
            false,
        )),
        Dialog::GuardianOff(confirm()),
        Dialog::Pairing(confirm()),
        Dialog::Server(confirm()),
        Dialog::UsagePause(pause),
        Dialog::Unavailable(unavailable()),
        Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
            "t".into(),
            "q".into(),
            "1m".into(),
        )),
    ] {
        app.dialogs.begin(dialog);
    }
    for kind in DialogKind::ALL {
        assert_eq!(app.dialogs.front().map(Dialog::kind), Some(kind));
        assert_eq!(
            crate::view::overlay(&app, 80, 40, false).title,
            kind.title()
        );
        if let Some(prompt) = kind.prompt_kind() {
            assert_eq!(app.pending_prompt().map(|(k, _)| k), Some(prompt));
        }
        app.dialogs.close(kind);
    }
    assert!(app.pending_prompt().is_none());
}

fn all_dialogs_but_ticket(app: &mut App) {
    let confirm = || ConfirmPrompt::new("t".into(), Vec::new(), "");
    let (pause, _choice) = usage_pause_prompt();
    for dialog in [
        Dialog::SetupComposition(crate::setup_prompt::CompositionPrompt::new(vec![hosted()])),
        Dialog::SetupReview(confirm()),
        Dialog::Plugin(confirm()),
        Dialog::SkillTrust(confirm()),
        Dialog::AfkReview(confirm()),
        Dialog::Bug(crate::bug_prompt::BugPrompt::new(
            "t".into(),
            "b".into(),
            fontaine_sdk::core::bug_report::Level::Minimal,
            false,
        )),
        Dialog::GuardianOff(confirm()),
        Dialog::Pairing(confirm()),
        Dialog::Server(confirm()),
        Dialog::UsagePause(pause),
        Dialog::Unavailable(unavailable()),
    ] {
        app.dialogs.begin(dialog);
    }
}

#[test]
fn every_dialog_but_the_ticket_and_the_bug_report_has_a_prompt_view() {
    use crate::overlay_view::{OverlayView, PromptTone};

    let mut open = app();
    let confirm = |name: &str| ConfirmPrompt::new(name.into(), Vec::new(), "");
    let confirmations = [
        (DialogKind::Server, Dialog::Server(confirm("Server"))),
        (DialogKind::Pairing, Dialog::Pairing(confirm("Pairing"))),
        (
            DialogKind::GuardianOff,
            Dialog::GuardianOff(confirm("GuardianOff")),
        ),
        (
            DialogKind::AfkReview,
            Dialog::AfkReview(confirm("AfkReview")),
        ),
        (
            DialogKind::SkillTrust,
            Dialog::SkillTrust(confirm("SkillTrust")),
        ),
        (DialogKind::Plugin, Dialog::Plugin(confirm("Plugin"))),
        (
            DialogKind::SetupReview,
            Dialog::SetupReview(confirm("SetupReview")),
        ),
    ];
    for (kind, dialog) in confirmations {
        open.dialogs.begin(dialog);
        let Some(OverlayView::Prompt(view)) = open.overlay_view(Layer::Dialog(kind)) else {
            panic!("{kind:?} has no prompt view");
        };
        assert_eq!(view.heading, format!("{kind:?}"));
        assert_eq!(view.tone, PromptTone::Heading, "{kind:?}");
    }
    let (pause, _choice) = usage_pause_prompt();
    for (kind, dialog, heading) in [
        (
            DialogKind::Unavailable,
            Dialog::Unavailable(unavailable()),
            "The guardian a/b cannot be used",
        ),
        (
            DialogKind::UsagePause,
            Dialog::UsagePause(pause),
            "The work usage window is spent",
        ),
    ] {
        open.dialogs.begin(dialog);
        let Some(OverlayView::Prompt(view)) = open.overlay_view(Layer::Dialog(kind)) else {
            panic!("{kind:?} has no prompt view");
        };
        assert_eq!(view.heading, heading, "{kind:?}");
        assert_eq!(view.tone, PromptTone::Error, "{kind:?}");
    }
    open.dialogs.begin(Dialog::SetupComposition(
        crate::setup_prompt::CompositionPrompt::new(vec![hosted()]),
    ));
    let Some(OverlayView::Prompt(view)) =
        open.overlay_view(Layer::Dialog(DialogKind::SetupComposition))
    else {
        panic!("SetupComposition has no prompt view");
    };
    assert_eq!(view.heading, "Write this composition?");
    assert_eq!(view.tone, PromptTone::Heading);

    let mut rest = app();
    all_dialogs_but_ticket(&mut rest);
    rest.dialogs
        .begin(Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
            "t".into(),
            "q".into(),
            "1m".into(),
        )));
    for kind in [DialogKind::Ticket, DialogKind::Bug] {
        assert_eq!(rest.overlay_view(Layer::Dialog(kind)), None, "{kind:?}");
    }
}

fn model_picker() -> ModelPicker {
    ModelPicker::new(
        PickerPurpose::Main,
        "model".into(),
        None,
        Vec::new(),
        Vec::new(),
    )
}

fn config_panel() -> ConfigPanel {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path().join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let config = fontaine_sdk::core::config::load(&fontaine_sdk::core::config::LoadParams {
        launch_dir: &work,
        config_dir: &config_dir,
        data_dir: dir.path(),
        settings_file: None,
        cli_rules: Default::default(),
        env: &|_| None,
        email_credentials: true,
    })
    .unwrap();
    let running = fontaine_sdk::core::config_catalog::Running {
        theme: config.tui.theme.as_str(),
        main_model: "work/opus",
        guardian_model: None,
        effort: None,
    };
    ConfigPanel::new(&config, &running, None, &Default::default())
}

fn open_picker_layers(app: &mut App) {
    app.models = Some(model_picker());
    app.resume = Some(ResumePicker::new(Vec::new(), std::time::SystemTime::now()));
    app.rewind = Some(RewindPicker::new(Vec::new()));
    app.config = Some(config_panel());
    app.accounts = Some(dialog_on_key_screen());
    app.roles = Some(roles_screen());
    app.plugins = Some(plugins_screen());
    app.agents = Some(AgentsPanel::new());
}

/// Closes the top layer by emptying its slot.
fn close_layer(app: &mut App, layer: Layer) {
    match layer {
        Layer::Dialog(kind) => {
            app.dialogs.close(kind);
        }
        Layer::Denied => app.denied = None,
        Layer::Models => app.models = None,
        Layer::Resume => app.resume = None,
        Layer::Rewind => app.rewind = None,
        Layer::Config => app.config = None,
        Layer::Accounts => app.accounts = None,
        Layer::Roles => app.roles = None,
        Layer::Plugins => app.plugins = None,
        Layer::Agents => app.agents = None,
        Layer::Approval => app.approval = None,
        Layer::Question => {
            app.questions.pop_front();
        }
        Layer::Elicitation => {
            app.elicitations.pop_front();
        }
        Layer::Transcript => app.transcript_view = None,
    }
}

#[test]
fn layers_list_every_open_overlay_in_one_order() {
    let mut app = app();
    all_dialogs_but_ticket(&mut app);
    app.dialogs
        .begin(Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
            "t".into(),
            "q".into(),
            "1m".into(),
        )));
    app.denied = Some(DeniedList::new(Vec::new()));
    open_picker_layers(&mut app);
    app.approval = Some(approval());
    app.begin_question("root".into(), vec![ask(false)], oneshot::channel().0);
    let _rx = open_elicitation(&mut app);
    app.transcript_view = Some(TranscriptView::new());

    let mut expected = vec![Layer::Dialog(DialogKind::Ticket), Layer::Denied];
    expected.extend(
        DialogKind::ALL
            .into_iter()
            .filter(|kind| *kind != DialogKind::Ticket)
            .map(Layer::Dialog),
    );
    expected.extend([
        Layer::Models,
        Layer::Resume,
        Layer::Rewind,
        Layer::Config,
        Layer::Accounts,
        Layer::Roles,
        Layer::Plugins,
        Layer::Agents,
        Layer::Approval,
        Layer::Question,
        Layer::Elicitation,
        Layer::Transcript,
    ]);
    assert_eq!(app.layers().collect::<Vec<_>>(), expected);

    while let Some(top) = app.top_layer() {
        let title = crate::view::overlay(&app, 80, 40, false).title;
        let expected_title = match top {
            Layer::Dialog(kind) => kind.title(),
            Layer::Denied => "denied",
            Layer::Models => "model",
            Layer::Resume => "resume",
            Layer::Rewind => "rewind",
            Layer::Config => "config",
            Layer::Accounts => "accounts",
            Layer::Roles => "roles",
            Layer::Plugins => "plugins",
            Layer::Agents => "agents",
            Layer::Approval => "approval",
            Layer::Question => "question",
            Layer::Elicitation => "MCP input",
            Layer::Transcript => "transcript",
        };
        assert_eq!(title, expected_title, "{top:?}");
        // Every overlay here was opened once, so each prompt's id is 1 (a hand-built
        // approval keeps 0).
        use crate::notify::PromptKind as P;
        let first_prompt = app.layers().find_map(|l| match l {
            Layer::Dialog(DialogKind::Ticket) => None,
            Layer::Dialog(DialogKind::Unavailable) => Some((P::Unavailable, 1)),
            Layer::Dialog(DialogKind::UsagePause) => Some((P::UsagePause, 1)),
            Layer::Dialog(DialogKind::Server) => Some((P::Server, 1)),
            Layer::Dialog(DialogKind::Pairing) => Some((P::Pairing, 1)),
            Layer::Dialog(DialogKind::GuardianOff) => Some((P::GuardianOff, 1)),
            Layer::Dialog(DialogKind::Bug) => Some((P::Bug, 1)),
            Layer::Dialog(DialogKind::AfkReview) => Some((P::AfkReview, 1)),
            Layer::Dialog(DialogKind::SkillTrust) => Some((P::Skills, 1)),
            Layer::Dialog(DialogKind::Plugin) => Some((P::Plugin, 1)),
            Layer::Dialog(DialogKind::SetupReview) => Some((P::SetupReview, 1)),
            Layer::Dialog(DialogKind::SetupComposition) => Some((P::SetupComposition, 1)),
            Layer::Approval => Some((P::Approval, 0)),
            Layer::Question => Some((P::Question, 1)),
            Layer::Elicitation => Some((P::Elicitation, 1)),
            _ => None,
        });
        assert_eq!(app.pending_prompt(), first_prompt, "{top:?}");
        assert_eq!(
            crate::view::transcript_has_keys(&app),
            top == Layer::Transcript,
            "{top:?}"
        );
        close_layer(&mut app, top);
    }
    assert!(app.pending_prompt().is_none());
    assert!(!app.covered());
}

#[test]
fn a_paste_follows_the_top_layer() {
    let mut app = app();
    app.accounts = Some(dialog_on_key_screen());
    app.models = Some(model_picker());
    app.handle_input(Input::Paste("sk-abc".into()));
    assert!(app.input.is_empty());
    app.models = None;
    assert_eq!(
        {
            app.handle_input(Input::Paste("sk-abc".into()));
            press(&mut app, KeyCode::Enter)
        },
        Action::Session(SessionChange::Accounts(AccountsKey::StoreKey {
            account: "work".into(),
            key: crate::accounts_screen::Secret::new("sk-abc"),
        }))
    );

    let mut app = self::app();
    let mut rx = open_elicitation(&mut app);
    app.agents = Some(AgentsPanel::new());
    app.handle_input(Input::Paste("Ada".into()));
    assert!(app.input.is_empty());
    app.agents = None;
    press(&mut app, KeyCode::Enter);
    assert!(
        rx.try_recv().is_err(),
        "the dropped paste left the field empty"
    );

    let mut app = self::app();
    let mut answer = open_question(&mut app, "root", false);
    app.handle_input(Input::Paste("from paste".into()));
    assert!(app.input.is_empty());
    press(&mut app, KeyCode::Enter);
    assert!(matches!(
        answer.try_recv(),
        Ok(QuestionReply::Answered(answers)) if answers[0].other.as_deref() == Some("from paste")
    ));
}

#[test]
fn every_prompt_layer_draws_an_overlay_that_needs_an_answer() {
    let check = |app: &App, layer: Layer| {
        let overlay = crate::view::overlay(app, 80, 40, false);
        assert_eq!(app.top_layer(), Some(layer));
        assert_eq!(overlay.prompt, layer.prompt_kind(), "{layer:?}");
        assert_eq!(
            overlay.needs_answer(),
            layer.prompt_kind().is_some(),
            "{layer:?}"
        );
    };
    for kind in DialogKind::ALL {
        let mut app = app();
        if kind == DialogKind::Ticket {
            app.dialogs
                .begin(Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
                    "t".into(),
                    "q".into(),
                    "1m".into(),
                )));
        } else {
            all_dialogs_but_ticket(&mut app);
            for other in DialogKind::ALL {
                if other != kind && other != DialogKind::Ticket {
                    app.dialogs.close(other);
                }
            }
        }
        check(&app, Layer::Dialog(kind));
        assert_eq!(kind.prompt_kind().is_some(), kind != DialogKind::Ticket);
    }
    let mut app = self::app();
    app.approval = Some(approval());
    check(&app, Layer::Approval);
    let mut app = self::app();
    app.begin_question("root".into(), vec![ask(false)], oneshot::channel().0);
    check(&app, Layer::Question);
    let mut app = self::app();
    let _rx = open_elicitation(&mut app);
    check(&app, Layer::Elicitation);

    type Open = fn(&mut App);
    let panels: [(Layer, Open); 9] = [
        (Layer::Denied, |a| {
            a.denied = Some(DeniedList::new(Vec::new()))
        }),
        (Layer::Models, |a| a.models = Some(model_picker())),
        (Layer::Resume, |a| {
            a.resume = Some(ResumePicker::new(Vec::new(), std::time::SystemTime::now()));
        }),
        (Layer::Rewind, |a| {
            a.rewind = Some(RewindPicker::new(Vec::new()))
        }),
        (Layer::Config, |a| a.config = Some(config_panel())),
        (Layer::Accounts, |a| {
            a.accounts = Some(dialog_on_key_screen())
        }),
        (Layer::Roles, |a| a.roles = Some(roles_screen())),
        (Layer::Plugins, |a| a.plugins = Some(plugins_screen())),
        (Layer::Agents, |a| a.agents = Some(AgentsPanel::new())),
    ];
    for (layer, open) in panels {
        let mut app = self::app();
        open(&mut app);
        check(&app, layer);
    }
    let mut app = self::app();
    app.transcript_view = Some(TranscriptView::new());
    check(&app, Layer::Transcript);
}

#[test]
fn covered_and_overlay_open_tell_per_call_prompts_from_one_off_overlays() {
    let mut app = app();
    app.approval = Some(approval());
    assert!(app.covered() && !app.overlay_open());

    let mut app = self::app();
    app.transcript_view = Some(TranscriptView::new());
    assert!(app.covered() && app.overlay_open());

    let mut app = self::app();
    app.dialogs
        .begin(Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
            "t".into(),
            "q".into(),
            "1m".into(),
        )));
    assert!(app.covered() && !app.covered_by_other_than_ticket());
}
