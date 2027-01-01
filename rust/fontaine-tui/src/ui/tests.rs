use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use fontaine_sdk::agents::runner::ChildStatus;
use fontaine_sdk::core::agent::{Delivered, MessageRefusal};
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::notice::Severity;
use fontaine_sdk::core::permissions::{Answer, ApprovalRequest, Offers};
use fontaine_sdk::core::steering::{Queued, Retracted};
use fontaine_sdk::core::tier::Tier;
use fontaine_sdk::core::turn::{SessionEvent, TurnOutcome};
use fontaine_sdk::tools::gate::ROOT_AGENT;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::sync::oneshot;

use crate::accounts_screen::AccountsKey;
use crate::app::SessionChange;
use crate::dialogs::DialogKind;
use crate::recent::RecentModels;
use crate::ui::StatuslineTrigger;
use crate::ui::accounts::queue_accounts_request;
use crate::ui::turn::{
    CommandOutcome, EndOfTurn, Serve, Submission, TurnEnd, end_of_turn, front_push, restore_block,
};
use crate::{Action, App, Input, Prompt, Ui, transcript};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn a_cancel_removes_the_queued_sign_in_it_cancels() {
    let mut queue = VecDeque::new();
    queue_accounts_request(&mut queue, AccountsKey::LogOut("a".into()));
    queue_accounts_request(&mut queue, AccountsKey::SignIn("b".into()));
    queue_accounts_request(&mut queue, AccountsKey::CancelSignIn);
    assert_eq!(queue, VecDeque::from([AccountsKey::LogOut("a".into())]));
    queue_accounts_request(&mut queue, AccountsKey::CancelSignIn);
    assert_eq!(queue.len(), 1);
}

#[tokio::test]
async fn a_cancel_ends_the_sign_in_before_the_queue_can_take_it() {
    use crate::ui::accounts::ends_sign_in;
    use crate::ui::actions::Deferral;
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    assert!(ends_sign_in(&Action::Session(SessionChange::Accounts(
        AccountsKey::CancelSignIn
    ))));
    assert!(ends_sign_in(&Action::Interrupt));
    assert!(!ends_sign_in(&Action::Session(SessionChange::Accounts(
        AccountsKey::LogOut("a".into())
    ))));
    assert!(!ends_sign_in(&Action::CycleMode));
    // Why the sign-in loop asks first: the shared arms consume the cancel under Queue.
    let kept = ui
        .common_action(
            &runtime,
            Action::Session(SessionChange::Accounts(AccountsKey::CancelSignIn)),
            Deferral::Queue,
            true,
        )
        .await;
    assert!(kept.is_none());
}

#[test]
fn a_dropped_draw_trigger_owes_one_trailing_run() {
    let mut ui = ui(unbounded_channel().1);
    let (tx, mut rx) = unbounded_channel();
    ui.statusline.tx = Some(tx);
    ui.statusline.last_run = Some(std::time::Instant::now());
    ui.trigger_statusline(StatuslineTrigger::Draw);
    assert!(ui.statusline.dirty && rx.try_recv().is_err());

    // The redraw of a run's own result must not owe another run.
    ui.statusline.dirty = false;
    ui.statusline.result_redraw = true;
    ui.trigger_statusline(StatuslineTrigger::Draw);
    assert!(!ui.statusline.dirty);

    ui.statusline.last_run = None;
    ui.statusline.dirty = true;
    ui.trigger_statusline(StatuslineTrigger::Draw);
    assert!(!ui.statusline.dirty && rx.try_recv().is_ok());
}

#[test]
fn the_spinner_tick_wins_only_while_it_shows() {
    use std::time::Duration;
    let mut app = App::new(PermissionMode::Manual, "m".into());
    let waits = [
        Some(Duration::from_secs(1)),
        Some(Duration::from_millis(500)),
    ];
    assert_eq!(
        super::soonest_tick(&app, &waits),
        Some(Duration::from_millis(500))
    );
    assert_eq!(super::soonest_tick(&app, &[None]), None);
    app.running = true;
    assert_eq!(super::soonest_tick(&app, &waits), Some(super::TICK));
    assert_eq!(super::soonest_tick(&app, &[None]), Some(super::TICK));
}

fn ui(prompts: UnboundedReceiver<Prompt>) -> Ui<impl FnMut(&mut App)> {
    let quota = [
        fontaine_sdk::core::quota::QuotaPoller::new(),
        fontaine_sdk::core::quota::QuotaPoller::new(),
    ];
    Ui {
        hook_notifier: crate::notify::Notifier::new(fontaine_sdk::core::config::NotifyMethod::Off),
        afk_stops: tokio::sync::watch::channel(0).1,
        activity: tokio::sync::watch::channel(fontaine_sdk::core::activity::SessionActivity {
            session_id: "test".into(),
            seq: 0,
            state: fontaine_sdk::core::activity::ActivityState::Idle,
            turn_running: false,
            waiting_on_human: false,
            running_agents: 0,
            running_background_jobs: 0,
            running_monitors: 0,
            pending_notifications: 0,
            queued_prompts: 0,
        })
        .1,
        app: App::new(PermissionMode::Manual, "m".into()),
        update: None,
        update_rx: None,
        input: unbounded_channel().1,
        prompts,
        agent_events: unbounded_channel().1,
        render: |_: &mut App| {},
        spinner_epoch: std::time::Instant::now(),
        recent: RecentModels::in_memory(),
        pending_usage_switch: None,
        paused_base: std::time::Duration::ZERO,
        paused_base_for: None,
        pending_pick: None,
        pending_resume: None,
        pending_afk_review: Vec::new(),
        config_pending: Default::default(),
        pending_config: VecDeque::new(),
        pending_accounts: VecDeque::new(),
        pending_roles: VecDeque::new(),
        pending_plugins: VecDeque::new(),
        data_dir: PathBuf::new(),
        pending_drafts: Default::default(),
        user_config: None,
        env: Arc::new(|_| None),
        mcp_status: Vec::new(),
        prompts_revision: None,
        clipboard: Box::new(|_| Ok(())),
        suspend: crate::no_suspend(),
        launcher: crate::ui::Launcher::Sh,
        switch: None,
        wake: None,
        remote: crate::ui::RemoteState::Off,
        remote_lookup: None,
        remote_pairing_timeout: fontaine_remote::PAIRING_TIMEOUT,
        current_remote: None,
        quit_budget: crate::FINAL_SHUTDOWN_BUDGET,
        on_quit: None,
        on_park: None,
        quit_started: None,
        quota_rx: [quota[0].subscribe(), quota[1].subscribe()],
        quota,
        quota_warned: Default::default(),
        statusline: crate::ui::StatusLineRunner::new(
            None,
            None,
            crate::statusbar::default_program().clone(),
        ),
    }
}

fn ask() -> (Prompt, oneshot::Receiver<Answer>) {
    let (reply, answer) = oneshot::channel();
    let request = ApprovalRequest {
        tool: "shell".into(),
        agent: ROOT_AGENT.into(),
        agent_name: String::new(),
        tool_use_id: None,
        args: serde_json::json!({}),
        summary: "ls".into(),
        arg_rows: String::new(),
        tier: Tier::AllowRule,
        reason: "r".into(),
        offers: Offers::default(),
        proposed_rule: None,
        preview: None,
    };
    (
        Prompt::Ask(Box::new(request), reply, Default::default()),
        answer,
    )
}

fn typed(entries: Vec<Queued>) -> Vec<Retracted> {
    entries
        .into_iter()
        .enumerate()
        .map(|(seq, entry)| Retracted {
            seq: seq as u64,
            remote: None,
            entry,
        })
        .collect()
}

fn messages(texts: &[&str]) -> Vec<Retracted> {
    typed(
        texts
            .iter()
            .map(|text| Queued::Message((*text).to_string()))
            .collect(),
    )
}

fn remote_entry(seq: u64, text: &str) -> Retracted {
    Retracted {
        seq,
        remote: Some(fontaine_sdk::core::ledger::RemoteSender {
            node: "node-abcdef0123456789".into(),
            message_id: format!("msg-{seq}"),
        }),
        entry: Queued::Message(text.into()),
    }
}

fn skill(raw: &str) -> Queued {
    let rest = raw.trim_start_matches('/');
    let (name, argument) = rest.split_once(' ').unwrap_or((rest, ""));
    Queued::Skill {
        raw: raw.to_string(),
        name: name.to_string(),
        argument: argument.to_string(),
    }
}

#[test]
fn queued_messages_are_sent_after_an_answer() {
    let end = TurnEnd::Finished(TurnOutcome::Answer("done".into()));
    assert_eq!(
        end_of_turn(&end, messages(&["one", "two"])),
        EndOfTurn::Submit(vec![Submission::Message("one\n\ntwo".into())])
    );
}

#[test]
fn queued_messages_go_back_when_the_turn_did_not_complete() {
    for end in [
        TurnEnd::Interrupted,
        TurnEnd::Finished(TurnOutcome::Failed("boom".into())),
        TurnEnd::Finished(TurnOutcome::MaxTurns("limit".into())),
    ] {
        assert_eq!(
            end_of_turn(&end, messages(&["one", "two"])),
            EndOfTurn::RestoreToInput("one\n\ntwo".into(), Vec::new())
        );
    }
}

#[test]
fn skills_commands_and_shell_lines_are_submissions_of_their_own_in_typed_order() {
    let end = TurnEnd::Finished(TurnOutcome::Answer("done".into()));
    let entries = vec![
        Queued::Message("one".into()),
        skill("/review 42"),
        Queued::Message("two".into()),
        Queued::Command("/rename later".into()),
        Queued::Shell("!echo hi".into()),
        Queued::Message("three".into()),
    ];
    assert_eq!(
        end_of_turn(&end, typed(entries)),
        EndOfTurn::Submit(vec![
            Submission::Message("one".into()),
            Submission::Skill {
                raw: "/review 42".into(),
                name: "review".into(),
                argument: "42".into(),
            },
            // The message behind the skill is not steered ahead of it: it waits its turn.
            Submission::Message("two".into()),
            Submission::Command("/rename later".into()),
            Submission::Shell("!echo hi".into()),
            Submission::Message("three".into()),
        ])
    );
}

#[test]
fn a_restore_joins_every_entrys_raw_as_typed() {
    let entries = vec![
        skill("/review 42"),
        Queued::Message("plain".into()),
        Queued::Command("/rename later".into()),
        Queued::Shell("!echo hi".into()),
    ];
    for end in [
        TurnEnd::Interrupted,
        TurnEnd::Finished(TurnOutcome::Failed("x".into())),
    ] {
        assert_eq!(
            end_of_turn(&end, typed(entries.clone())),
            EndOfTurn::RestoreToInput(
                "/review 42\n\nplain\n\n/rename later\n\n!echo hi".into(),
                Vec::new()
            )
        );
    }
}

#[test]
fn replay_restoration_puts_older_pending_raws_first_and_the_draft_last() {
    let mut pending = VecDeque::from(vec![
        Submission::Skill {
            raw: "/review 42".into(),
            name: "review".into(),
            argument: "42".into(),
        },
        Submission::Message("behind".into()),
    ]);
    let outcome = CommandOutcome::Turn(Submission::Message("/btw do x".into()));
    if let CommandOutcome::Turn(sub) = outcome {
        front_push(&mut pending, sub);
    }
    // A dispatcher hand-off runs immediately, ahead of everything already pending.
    assert_eq!(
        pending.front(),
        Some(&Submission::Message("/btw do x".into()))
    );

    let mut app = App::new(PermissionMode::Manual, "m".into());
    app.input.set_text("draft");
    let block = restore_block(&pending, "newly typed");
    assert_eq!(block, "/btw do x\n\n/review 42\n\nbehind\n\nnewly typed");
    app.restore_to_input(&block);
    assert_eq!(
        app.input.text(),
        "/btw do x\n\n/review 42\n\nbehind\n\nnewly typed\n\ndraft"
    );
}

#[test]
fn the_front_push_puts_either_dispatcher_handoff_ahead_of_pending() {
    for handoff in [
        Submission::Message("do x".into()),
        Submission::Expanded {
            text: "/goal win".into(),
            prompt: "expanded".into(),
        },
    ] {
        let mut pending = VecDeque::from(vec![
            Submission::Command("/rename later".into()),
            Submission::Message("behind".into()),
        ]);
        front_push(&mut pending, handoff.clone());
        assert_eq!(pending.front(), Some(&handoff));
        assert_eq!(pending.len(), 3);
    }
}

#[test]
fn a_remote_entry_is_its_own_submission_and_never_joins_typed_messages() {
    let end = TurnEnd::Finished(TurnOutcome::Answer("done".into()));
    let mut entries = messages(&["one"]);
    entries.push(remote_entry(5, "far away"));
    entries.extend(typed(vec![Queued::Message("two".into())]));
    let EndOfTurn::Submit(submissions) = end_of_turn(&end, entries) else {
        panic!("an answer submits");
    };
    assert_eq!(submissions.len(), 3);
    assert_eq!(submissions[0], Submission::Message("one".into()));
    assert!(matches!(&submissions[1], Submission::Remote(line) if line.seq == 5));
    assert_eq!(submissions[2], Submission::Message("two".into()));
}

#[test]
fn a_failed_turn_restores_typed_text_and_hands_remote_entries_back_to_the_queue() {
    let mut entries = messages(&["typed"]);
    entries.push(remote_entry(7, "remote text"));
    for end in [
        TurnEnd::Interrupted,
        TurnEnd::Stopped,
        TurnEnd::Finished(TurnOutcome::Failed("boom".into())),
    ] {
        let EndOfTurn::RestoreToInput(text, remote) = end_of_turn(&end, entries.clone()) else {
            panic!("a turn that did not complete restores");
        };
        assert_eq!(text, "typed");
        assert_eq!(remote.len(), 1);
        assert_eq!(remote[0].seq, 7);
    }
}

#[test]
fn remote_entries_are_dropped_not_replayed_when_the_input_closes() {
    let entries = vec![remote_entry(1, "x")];
    assert!(matches!(
        end_of_turn(&TurnEnd::InputClosed, entries),
        EndOfTurn::Closed(dropped) if dropped.len() == 1
    ));
    assert_eq!(
        end_of_turn(&TurnEnd::InputClosed, messages(&["typed"])),
        EndOfTurn::Nothing
    );
}

#[test]
fn a_restore_block_never_holds_a_remote_submission() {
    let remote = remote_entry(3, "secret remote text").clone();
    let pending = VecDeque::from(vec![
        Submission::Message("typed".into()),
        Submission::Remote(Box::new(super::turn::RemoteLine {
            from: remote.remote.clone().unwrap(),
            seq: remote.seq,
            entry: remote.entry.clone(),
        })),
    ]);
    let block = restore_block(&pending, "newer");
    assert_eq!(block, "typed\n\nnewer");
    assert!(!block.contains("secret"));
}

#[test]
fn nothing_happens_without_retracted_messages() {
    let end = TurnEnd::Finished(TurnOutcome::Answer("done".into()));
    assert_eq!(end_of_turn(&end, Vec::new()), EndOfTurn::Nothing);
    assert_eq!(
        end_of_turn(&TurnEnd::Interrupted, Vec::new()),
        EndOfTurn::Nothing
    );
}

#[test]
fn an_ask_queued_when_the_turn_ends_never_opens() {
    let (tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    let (prompt, answer) = ask();
    tx.send(prompt).unwrap();
    tx.send(Prompt::Notice(Severity::Info, "kept".into()))
        .unwrap();
    ui.drain_prompts();
    assert!(ui.app.approval.is_none());
    assert!(ui.prompts.try_recv().is_err());
    drop(answer);
}

#[test]
fn an_ask_whose_call_is_gone_is_ignored() {
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    let (prompt, answer) = ask();
    drop(answer);
    ui.on_prompt(None, prompt);
    assert!(ui.app.approval.is_none());
}

#[test]
fn a_finished_turn_leaves_no_call_pending() {
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    ui.app.on_event(SessionEvent::ToolCall {
        id: "c1".into(),
        tool: "shell".into(),
        args: serde_json::json!({ "command": "ls" }),
    });
    ui.settle_turn(&TurnEnd::Finished(TurnOutcome::Answer("done".into())));
    assert!(ui.app.transcript.entries.iter().all(|e| !matches!(
        e,
        transcript::Entry::Tool {
            status: transcript::ToolStatus::Pending,
            ..
        }
    )));
}

#[test]
fn a_settled_turn_feeds_the_suggestion_inputs() {
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    ui.settle_turn(&TurnEnd::Finished(TurnOutcome::Answer("done".into())));
    assert!(ui.app.suggest.suggestion_due && ui.app.suggest.last_turn_finished);
    assert_eq!(ui.app.suggest.completed_turns, 1);

    ui.app.suggest.suggestion_due = false;
    ui.settle_turn(&TurnEnd::Interrupted);
    assert!(ui.app.suggest.suggestion_due && !ui.app.suggest.last_turn_finished);
    assert_eq!(
        ui.app.suggest.completed_turns, 1,
        "an interrupted turn is not counted"
    );

    ui.app.suggest.suggestion_due = false;
    ui.settle_turn(&TurnEnd::Finished(TurnOutcome::Failed("boom".into())));
    assert!(!ui.app.suggest.last_turn_finished);
}

#[test]
fn a_session_whose_ledger_cannot_be_read_is_refused_in_the_live_session() {
    use fontaine_sdk::core::session::Session;
    const THEIRS: &str = "00000000-0000-4000-8000-0000000000aa";
    let data = tempfile::tempdir().expect("a temp dir");
    let theirs = Session::create(data.path(), THEIRS).expect("create the session");
    let ledger = theirs.ledger.path().to_path_buf();
    drop(theirs);
    std::fs::write(&ledger, "{\"kind\":\"from_a_newer_build\"}\n{}\n").expect("write the ledger");

    let (_prompts_tx, prompts) = unbounded_channel();
    let mut ui = ui(prompts);
    ui.data_dir = data.path().to_path_buf();
    assert!(ui.switch_from("current", THEIRS).is_continue());
    assert!(ui.switch.is_none());
    let shown: String = ui
        .app
        .transcript
        .lines(80, &crate::theme::Theme::default())
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
        .collect();
    assert!(shown.contains("/resume:"), "{shown}");
}

#[test]
fn view_transcripts_honor_show_reasoning() {
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    ui.app.transcript.show_reasoning = false;
    let view = ui.app.view_of("agent-1".into());
    view.transcript
        .on_event(SessionEvent::Reasoning("hidden".into()));
    assert!(view.transcript.entries.is_empty());
    let view = ui.app.view_of("agent-2".into());
    assert!(!view.transcript.show_reasoning);
}

#[test]
fn copy_acts_on_the_transcript_on_screen() {
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    ui.app.view(Some("agent-1".into()));
    {
        let view = ui.app.view_of("agent-1".into());
        view.transcript.on_event(SessionEvent::ToolCall {
            id: "c1".into(),
            tool: "shell".into(),
            args: serde_json::json!({ "command": "ls" }),
        });
        view.transcript.on_event(SessionEvent::ToolResult {
            id: "c1".into(),
            tool: "shell".into(),
            success: true,
            text: "a\nb".into(),
        });
        view.transcript
            .on_event(SessionEvent::Assistant("the agent's reply".into()));
    }
    ui.copy("");
    let lines = |transcript: &crate::transcript::Transcript| -> String {
        transcript
            .lines(80, &crate::theme::Theme::default())
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let shown = lines(ui.app.shown());
    assert!(shown.contains("copied reply 1"), "{shown}");
    assert!(ui.app.transcript.entries.is_empty());
}

#[test]
fn a_message_handed_to_a_resume_is_not_restored_to_the_input() {
    let mut ui = ui(unbounded_channel().1);
    let before = ui.app.transcript.entries.len();
    ui.delivered("agent-1", "hello", Ok(Delivered::HandedToResume));
    assert_eq!(ui.app.input.text(), "");
    assert_eq!(ui.app.transcript.entries.len(), before + 1);

    ui.delivered(
        "agent-1",
        "hello",
        Err(MessageRefusal::Ended(ChildStatus::Done)),
    );
    assert_eq!(ui.app.input.text(), "hello");
}

#[test]
fn a_failing_quota_warns_once_per_account() {
    let mut warned = Default::default();
    assert!(super::warn_once(&mut warned, "kimi"));
    assert!(!super::warn_once(&mut warned, "kimi"));
    assert!(super::warn_once(&mut warned, "other"));
}

mod usage {
    use std::sync::Arc;

    use fontaine_sdk::core::RuntimeError;
    use fontaine_sdk::core::quota::{Quota, QuotaSource, QuotaWindow, UsageRole};
    use futures::future::BoxFuture;

    use crate::ui::{usage_entries, usage_targets};

    #[derive(Debug)]
    struct Fake(&'static str);

    impl QuotaSource for Fake {
        fn name(&self) -> &str {
            self.0
        }

        fn fetch(&self) -> BoxFuture<'_, Result<Quota, RuntimeError>> {
            Box::pin(async { Err(RuntimeError::new("unused")) })
        }
    }

    fn source(name: &'static str) -> Arc<dyn QuotaSource> {
        Arc::new(Fake(name))
    }

    fn quota(ratio: f64) -> Quota {
        Quota {
            windows: vec![QuotaWindow {
                label: "month".into(),
                used_ratio: ratio,
                reset_at: None,
            }],
        }
    }

    #[test]
    fn each_role_points_at_its_own_account_source() {
        let (a, b) = (source("a"), source("b"));
        let [main, guardian] = usage_targets([
            (UsageRole::Main, "one", Some(&a)),
            (UsageRole::Guardian, "two", Some(&b)),
        ]);
        assert!(Arc::ptr_eq(main.unwrap().source, &a));
        let guardian = guardian.unwrap();
        assert!(Arc::ptr_eq(guardian.source, &b));
        assert_eq!(guardian.account, "two");
    }

    #[test]
    fn the_guardian_on_the_main_account_is_not_polled_again() {
        let a = source("a");
        let [main, guardian] = usage_targets([
            (UsageRole::Main, "one", Some(&a)),
            (UsageRole::Guardian, "one", Some(&a)),
        ]);
        assert!(main.is_some());
        assert!(guardian.is_none());
    }

    #[test]
    fn a_guardian_repointed_to_the_main_account_loses_its_target() {
        let (a, b) = (source("a"), source("b"));
        let apart = usage_targets([
            (UsageRole::Main, "one", Some(&a)),
            (UsageRole::Guardian, "two", Some(&b)),
        ]);
        assert!(apart[1].is_some());
        let same = usage_targets([
            (UsageRole::Main, "one", Some(&a)),
            (UsageRole::Guardian, "one", Some(&a)),
        ]);
        assert!(same[1].is_none());
    }

    #[test]
    fn a_role_without_a_source_has_no_target_or_entry() {
        let a = source("a");
        let targets = usage_targets([
            (UsageRole::Main, "one", None),
            (UsageRole::Guardian, "two", Some(&a)),
        ]);
        assert!(targets[0].is_none());
        let entries = usage_entries(&targets, [None, Some(quota(0.5))]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].role, UsageRole::Guardian);
        assert_eq!(entries[0].label, "a");
    }

    #[test]
    fn a_source_with_no_data_yet_has_an_entry_without_a_quota() {
        let (a, b) = (source("a"), source("b"));
        let targets = usage_targets([
            (UsageRole::Main, "one", Some(&a)),
            (UsageRole::Guardian, "two", Some(&b)),
        ]);
        let entries = usage_entries(&targets, [None, Some(quota(0.2))]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].account, "one");
        assert!(entries[0].quota.is_none());
        assert_eq!(entries[1].quota, Some(quota(0.2)));
    }
}

#[test]
fn vim_toggles_the_input_mode_and_persists_the_choice() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[tui]\ntheme = \"dark\"\n").unwrap();
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    ui.user_config = Some(file.clone());

    ui.vim();
    assert_eq!(
        ui.app.input.mode,
        fontaine_sdk::core::config::EditorMode::Vim
    );
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("editor_mode = \"vim\""), "{saved}");
    assert!(saved.contains("theme = \"dark\""), "{saved}");

    ui.vim();
    assert_eq!(
        ui.app.input.mode,
        fontaine_sdk::core::config::EditorMode::Emacs
    );
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("editor_mode = \"emacs\""), "{saved}");

    // No user file: the toggle still applies to the session, and says it is not saved.
    ui.user_config = None;
    ui.vim();
    assert_eq!(
        ui.app.input.mode,
        fontaine_sdk::core::config::EditorMode::Vim
    );
    let notice = ui
        .app
        .transcript
        .entries
        .iter()
        .rev()
        .find_map(|e| match e {
            transcript::Entry::Notice { headline, .. } => Some(headline.as_str()),
            _ => None,
        })
        .expect("a notice");
    assert!(notice.contains("for this session only"), "{notice}");
}

#[test]
fn keybindings_lists_every_action_with_its_effective_keys() {
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    ui.keybindings();
    let notice = ui
        .app
        .transcript
        .entries
        .iter()
        .rev()
        .find_map(|e| match e {
            transcript::Entry::Notice { headline, .. } => Some(headline.as_str()),
            _ => None,
        })
        .expect("a notice");
    for action in fontaine_sdk::core::keybindings::TuiAction::ALL {
        assert!(notice.contains(action.as_str()), "{notice}");
    }
    assert!(notice.contains("shift+tab"), "{notice}");
    assert!(notice.contains("default"), "{notice}");
    assert!(
        notice.contains("there is no user settings file"),
        "{notice}"
    );
}

fn subagent_ask() -> (Prompt, oneshot::Receiver<Answer>) {
    let (prompt, answer) = ask();
    let Prompt::Ask(mut request, reply, _) = prompt else {
        unreachable!("ask() builds an Ask");
    };
    request.agent = "worker-1".into();
    (Prompt::Ask(request, reply, Default::default()), answer)
}

use fontaine_sdk::tools::mcp::{ElicitForm, ElicitReply, ElicitRequest};

fn elicit_form() -> ElicitForm {
    ElicitForm {
        server: "srv".into(),
        id: String::new(),
        message: "Who?".into(),
        schema: fontaine_sdk::tools::mcp::elicitation::ElicitationSchema::builder()
            .required_string("name")
            .build()
            .unwrap(),
    }
}

#[test]
fn an_elicitation_whose_call_ended_while_it_queued_is_dropped_and_a_live_one_opens() {
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    let (reply, gone) = oneshot::channel();
    drop(gone);
    ui.on_prompt(
        None,
        Prompt::Elicit(Box::new(ElicitRequest::Form(elicit_form())), reply),
    );
    assert!(ui.app.elicitations.is_empty());

    let (reply, mut waiting) = oneshot::channel();
    ui.on_prompt(
        None,
        Prompt::Elicit(Box::new(ElicitRequest::Form(elicit_form())), reply),
    );
    assert_eq!(ui.app.elicitations.len(), 1);
    assert!(waiting.try_recv().is_err());
}

#[test]
fn prompts_that_arrive_during_afk_mode_are_answered_without_an_overlay() {
    use fontaine_sdk::core::permissions::{GuardianUnavailable, UnavailableChoice};
    use fontaine_sdk::tools::ask_user::QuestionReply;

    let (tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    ui.app.session.afk = true;

    let (prompt, mut answer) = ask();
    ui.on_prompt(None, prompt);
    assert_eq!(answer.try_recv(), Ok(Answer::Deny { feedback: None }));

    let (reply, mut question) = oneshot::channel();
    ui.on_prompt(
        None,
        Prompt::Question("main".into(), Vec::new(), reply, Default::default()),
    );
    assert!(matches!(
        question.try_recv(),
        Ok(QuestionReply::Unavailable)
    ));

    let (reply, mut elicit) = oneshot::channel();
    ui.on_prompt(
        None,
        Prompt::Elicit(Box::new(ElicitRequest::Form(elicit_form())), reply),
    );
    assert_eq!(elicit.try_recv(), Ok(ElicitReply::Cancel));
    assert!(ui.app.elicitations.is_empty());

    let (reply, mut choice) = oneshot::channel();
    let info = GuardianUnavailable {
        model: "a/b".into(),
        reason: "r".into(),
        tool: "shell".into(),
    };
    ui.on_prompt(None, Prompt::Unavailable(Box::new(info), reply));
    assert_eq!(choice.try_recv(), Ok(UnavailableChoice::Deny));

    // What was still in the channel when AFK began, including a subagent's ask.
    let (prompt, mut subagent) = subagent_ask();
    tx.send(prompt).unwrap();
    ui.drain_prompts();
    assert_eq!(subagent.try_recv(), Ok(Answer::Deny { feedback: None }));
    assert!(ui.app.approval.is_none() && ui.app.questions.is_empty());
    assert!(!ui.app.dialogs.is_open(DialogKind::Unavailable));
}

#[tokio::test]
async fn interrupting_a_prompt_fetch_denies_and_drains_pending_prompts() {
    let (runtime, _tmp) = runtime();
    let (input_tx, input_rx) = unbounded_channel();
    let (prompt_tx, prompt_rx) = unbounded_channel();
    let mut ui = ui(prompt_rx);
    ui.input = input_rx;

    // The fetch serves keys and prompts while it runs, so an elicitation that opened during
    // it is still open when the interrupt lands, and an ask can still wait in the channel.
    ui.app.set_running(true);
    let (reply, mut elicit) = oneshot::channel();
    ui.on_prompt(
        None,
        Prompt::Elicit(Box::new(ElicitRequest::Form(elicit_form())), reply),
    );
    assert_eq!(ui.app.elicitations.len(), 1);
    let (queued, mut answer) = ask();
    prompt_tx.send(queued).unwrap();

    // Ctrl+C interrupts even with a dialog open; the pending fetch is what serve_while drops.
    let mut fetch = Box::pin(std::future::pending::<
        Result<String, fontaine_sdk::core::RuntimeError>,
    >());
    input_tx
        .send(Input::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
    let end = ui
        .serve_while(&runtime, &mut fetch, Serve::Prompts)
        .await
        .expect_err("the interrupt ends the serve");
    drop(fetch);
    ui.app.set_running(false);
    assert!(matches!(end, TurnEnd::Interrupted));

    let outcome = ui.end_interrupted_prompt_fetch(&runtime, end);
    assert!(outcome.is_continue());
    assert_eq!(elicit.try_recv(), Ok(ElicitReply::Cancel));
    assert!(ui.app.elicitations.is_empty() && ui.app.approval.is_none());
    assert!(answer.try_recv().is_err(), "the queued ask is dropped");
    assert!(ui.prompts.try_recv().is_err(), "the channel is drained");
    let shown: String = ui
        .app
        .transcript
        .lines(80, &crate::theme::Theme::default())
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
        .collect();
    assert!(shown.contains("interrupted"), "{shown}");
}

/// A whole runtime over an empty scripted model, for tests that serve keys and prompts.
fn runtime() -> (fontaine_sdk::core::agent::AgentRuntime, tempfile::TempDir) {
    use fontaine_sdk::core::agent::{AgentRuntime, AgentSetup, EnvLookup, SessionOrigin};
    use fontaine_sdk::core::config::{AccountKind, LoadParams};
    use fontaine_sdk::core::extensions;
    use fontaine_sdk::core::models::{
        GuardianChoice, GuardianModel, ModelHandle, ModelRef, Models, Switcher,
    };
    use fontaine_sdk::core::permissions::DenyAll;
    use fontaine_sdk::core::session::Session;
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};

    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let dir = |name: &str| {
        let path = root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let (config_dir, data, work) = (dir("config"), dir("data"), dir("work"));
    let config = fontaine_sdk::core::config::load(&LoadParams {
        launch_dir: &work,
        config_dir: &config_dir,
        data_dir: &data,
        settings_file: None,
        cli_rules: Default::default(),
        env: &|_| None,
        email_credentials: true,
    })
    .unwrap();
    let env: EnvLookup = Arc::new(|_: &str| None);
    let model = ModelHandle::new(
        ModelRef::parse("test/mock").unwrap(),
        AccountKind::named("openai-compatible"),
        MockCompletionModel::from_stream_turns(Vec::<Vec<MockStreamEvent>>::new()).into(),
    );
    let servers: Vec<String> = config.mcp_servers.keys().cloned().collect();
    let loaded = extensions::load(&mut extensions::LoadParams {
        config_dir: &config_dir,
        project_root: &work,
        servers: &servers,
        plugins: &[],
        warnings: &mut Vec::new(),
    })
    .unwrap();
    let switcher = Switcher::new(config.clone(), data.clone(), env.clone(), None);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let runtime = AgentRuntime::new(AgentSetup {
        config,
        config_dir: config_dir.clone(),
        data_dir: data.clone(),
        models: Models {
            main_chain: fontaine_sdk::core::model_roles::ModelChain::single(
                model.reference.clone(),
            ),
            main: model.clone(),
            main_listing: Default::default(),
            guardian: Some(GuardianModel::Ready(model)),
            guardian_choice: GuardianChoice::MainFallback,
            notices: Vec::new(),
        },
        session: Session::create(&data, &format!("00000000-0000-4000-8000-{n:012}")).unwrap(),
        roots: vec![work],
        scratch: None,
        memory_root: None,
        mode: PermissionMode::Manual,
        scrub_env: Vec::new(),
        posix: fontaine_sdk::tools::command_shell::PosixShell::sh(),
        git_bash: None,
        // Startup refuses to run on Windows with no shell; nothing here launches one.
        powershell: cfg!(windows).then(|| fontaine_sdk::tools::powershell::PowerShellSettings {
            path: "powershell.exe".into(),
        }),
        system_prompt: None,
        append_system_prompt: None,
        json_schema: None,
        headless: false,
        human_channel: fontaine_sdk::core::permissions::HumanChannel::Present,
        callback_hooks: Vec::new(),
        session_agents: Vec::new(),
        host_mcp: None,
        host_tools: Vec::new(),
        root_tools: None,
        bare: false,
        afk: false,
        scheduling: false,
        approver: Arc::new(DenyAll),
        home: None,
        user_config: None,
        guardian_profile: fontaine_sdk::guardian::Profile::Full,
        notices: Vec::new(),
        startup_warnings: Vec::new(),
        scanner: Default::default(),
        switcher: Some(switcher),
        extensions: loaded,
        plugins: Default::default(),
        project_executables: true,
        confirm_project_servers: false,
        origin: SessionOrigin::Fresh,
        env,
        warn_no_search: true,
        explicit_budget_cap: false,
    })
    .unwrap();
    (runtime, tmp)
}

#[test]
fn entering_afk_mode_closes_every_open_and_queued_prompt() {
    use fontaine_sdk::core::permissions::{GuardianUnavailable, UnavailableChoice};
    use fontaine_sdk::tools::ask_user::QuestionReply;

    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    let (open, mut first) = ask();
    let (queued, mut second) = subagent_ask();
    ui.on_prompt(None, open);
    ui.on_prompt(None, queued);
    let (reply, mut question) = oneshot::channel();
    ui.on_prompt(
        None,
        Prompt::Question("main".into(), Vec::new(), reply, Default::default()),
    );
    let (reply, mut choice) = oneshot::channel();
    let info = GuardianUnavailable {
        model: "a/b".into(),
        reason: "r".into(),
        tool: "shell".into(),
    };
    ui.on_prompt(None, Prompt::Unavailable(Box::new(info), reply));
    let (reply, mut elicit) = oneshot::channel();
    ui.on_prompt(
        None,
        Prompt::Elicit(Box::new(ElicitRequest::Form(elicit_form())), reply),
    );
    assert!(ui.app.approval.is_some() && ui.app.dialogs.is_open(DialogKind::Unavailable));
    assert_eq!(ui.app.elicitations.len(), 1);

    assert_eq!(ui.app.answer_for_afk(), 5);
    assert_eq!(elicit.try_recv(), Ok(ElicitReply::Cancel));
    assert_eq!(first.try_recv(), Ok(Answer::Deny { feedback: None }));
    assert_eq!(second.try_recv(), Ok(Answer::Deny { feedback: None }));
    assert!(matches!(
        question.try_recv(),
        Ok(QuestionReply::Unavailable)
    ));
    assert_eq!(choice.try_recv(), Ok(UnavailableChoice::Deny));
    assert!(ui.app.approval.is_none() && ui.app.queued_approvals.is_empty());
    assert!(ui.app.questions.is_empty() && !ui.app.dialogs.is_open(DialogKind::Unavailable));
}

#[tokio::test]
async fn a_failed_pause_does_not_outlive_the_turn_that_met_it() {
    use fontaine_sdk::core::quota::UsageRole;
    use fontaine_sdk::core::usage_pause::PauseInfo;
    let (runtime, _tmp) = runtime();
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    ui.pending_usage_switch = Some("other/model".into());
    let pause = runtime.state.usage.pause();
    pause.engage(PauseInfo::new(UsageRole::Main, "work", None));
    pause.cancel();
    assert!(pause.failure().is_some());
    ui.finish_turn(&runtime, &TurnEnd::Interrupted).await;
    assert!(pause.failure().is_none(), "idle requests are not failed");
    assert!(ui.pending_usage_switch.is_none());
}

/// The open pause prompt's countdown line is the one the draw's session snapshot carries.
#[tokio::test]
async fn a_draw_puts_the_pause_countdown_line_in_the_open_prompt() {
    use crate::overlays::Layer;
    use crate::ui::PromptPhase;
    use fontaine_sdk::core::quota::UsageRole;
    use fontaine_sdk::core::usage_pause::PauseInfo;
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    let info = PauseInfo::new(UsageRole::Main, "work", None);
    assert!(runtime.state.usage.pause().engage(info.clone()));
    let (reply, _choice) = oneshot::channel();
    ui.open_prompt(
        Some(&runtime),
        Prompt::UsagePaused(Box::new(info), reply),
        PromptPhase::InTurn,
    );
    ui.draw(&runtime);
    let text = ui
        .app
        .session
        .usage_pause_text
        .clone()
        .expect("the snapshot names the pause");
    let view = ui
        .app
        .overlay_view(Layer::Dialog(DialogKind::UsagePause))
        .expect("the pause prompt is open");
    let body = crate::overlay_view::drawn(&view, 200).join("\n");
    assert!(body.contains(&text), "{body}");
}

#[tokio::test]
async fn an_afk_stopped_expansion_does_not_leave_its_skill_text_for_the_next_turn() {
    use fontaine_sdk::core::ledger::MessageOrigin;
    use fontaine_sdk::guardian::InvokedSkill;
    let (mut runtime, tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    runtime.state.skills.note_invoked(
        ROOT_AGENT,
        InvokedSkill {
            name: "ship".into(),
            text: "push it".into(),
        },
    );
    assert!(runtime.state.afk_stop(1.0, 0.5, Vec::new()));
    let pending = VecDeque::from(vec![Submission::Expanded {
        text: "/ship".into(),
        prompt: "push it".into(),
    }]);
    let _ = ui
        .converse(&mut runtime, tmp.path(), pending, MessageOrigin::Other)
        .await;
    assert!(runtime.state.skills.invoked(ROOT_AGENT).is_none());
}

fn remote_shell(command: &str) -> Submission {
    Submission::Remote(Box::new(super::turn::RemoteLine {
        from: fontaine_sdk::core::ledger::RemoteSender {
            node: "phone-node".into(),
            message_id: "m1".into(),
        },
        seq: 1,
        entry: Queued::Shell(command.into()),
    }))
}

fn user_shell_records(
    runtime: &fontaine_sdk::core::agent::AgentRuntime,
) -> Vec<fontaine_sdk::core::ledger::Record> {
    runtime
        .session
        .ledger
        .read()
        .unwrap()
        .into_iter()
        .map(|entry| entry.record)
        .filter(|record| matches!(record, fontaine_sdk::core::ledger::Record::UserShell { .. }))
        .collect()
}

#[tokio::test]
async fn a_remote_shell_line_runs_as_a_user_shell_line_attributed_to_the_device() {
    use fontaine_sdk::core::ledger::{MessageOrigin, Record};
    let (mut runtime, tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    // A closed input would end the shell as interrupted.
    let (_keys, input) = unbounded_channel();
    ui.input = input;
    let pending = VecDeque::from(vec![remote_shell("!echo from-device")]);
    let _ = ui
        .converse(&mut runtime, tmp.path(), pending, MessageOrigin::Other)
        .await;
    let records = user_shell_records(&runtime);
    assert!(
        matches!(
            records.as_slice(),
            [Record::UserShell { command, exit_code: Some(0), remote: Some(from) }]
                if command == "echo from-device" && from.node == "phone-node"
        ),
        "{records:?}"
    );
    assert!(
        ui.app
            .pending_notices
            .iter()
            .any(|n| n.contains("from their paired device") && n.contains("from-device")),
        "{:?}",
        ui.app.pending_notices
    );
}

#[tokio::test]
async fn a_remote_shell_line_runs_while_afk_is_on_attributed_to_the_device() {
    use fontaine_sdk::core::afk_report::AfkSource;
    use fontaine_sdk::core::ledger::{MessageOrigin, Record};
    let (mut runtime, tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    let (_keys, input) = unbounded_channel();
    ui.input = input;
    runtime
        .state
        .set_mode(PermissionMode::Afk, AfkSource::Cycle, None)
        .expect("AFK can start");
    let pending = VecDeque::from(vec![remote_shell("!echo from-device")]);
    let _ = ui
        .converse(&mut runtime, tmp.path(), pending, MessageOrigin::Other)
        .await;
    let records = user_shell_records(&runtime);
    assert!(
        matches!(
            records.as_slice(),
            [Record::UserShell { command, exit_code: Some(0), remote: Some(from) }]
                if command == "echo from-device" && from.node == "phone-node"
        ),
        "{records:?}"
    );
    assert!(
        ui.app
            .pending_notices
            .iter()
            .any(|n| n.contains("from their paired device") && n.contains("from-device")),
        "{:?}",
        ui.app.pending_notices
    );
    assert!(
        !runtime
            .state
            .audit
            .read()
            .unwrap()
            .iter()
            .any(|r| r.rule.as_deref() == Some("message_dropped")),
        "nothing was dropped"
    );
    let pending = VecDeque::from(vec![Submission::Shell("!echo typed".into())]);
    let _ = ui
        .converse(&mut runtime, tmp.path(), pending, MessageOrigin::Other)
        .await;
    assert_eq!(
        user_shell_records(&runtime).len(),
        2,
        "both lines ran on the host"
    );
}

#[tokio::test]
async fn a_remote_shell_line_is_dropped_while_the_afk_stop_stands_but_a_typed_one_runs() {
    use fontaine_sdk::core::ledger::MessageOrigin;
    let (mut runtime, tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    let (_keys, input) = unbounded_channel();
    ui.input = input;
    assert!(runtime.state.afk_stop(1.0, 0.5, Vec::new()));
    let pending = VecDeque::from(vec![remote_shell("!echo from-device")]);
    let _ = ui
        .converse(&mut runtime, tmp.path(), pending, MessageOrigin::Other)
        .await;
    assert!(user_shell_records(&runtime).is_empty());
    assert!(
        runtime
            .state
            .audit
            .read()
            .unwrap()
            .iter()
            .any(|r| r.rule.as_deref() == Some("message_dropped")
                && r.explanation
                    .as_deref()
                    .is_some_and(|e| e.contains("temperature ceiling"))),
        "the drop is audited with the ceiling"
    );
    let pending = VecDeque::from(vec![Submission::Shell("!echo typed".into())]);
    let _ = ui
        .converse(&mut runtime, tmp.path(), pending, MessageOrigin::Other)
        .await;
    assert_eq!(user_shell_records(&runtime).len(), 1);
}

#[tokio::test]
async fn a_quit_latches_once_drops_what_was_pending_and_arms_the_exit_clock() {
    let (mut runtime, _tmp) = runtime();
    let (input_tx, input_rx) = unbounded_channel();
    let mut ui = ui(unbounded_channel().1);
    ui.input = input_rx;
    let armed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = armed.clone();
    ui.on_quit = Some(Box::new(move |deadline| {
        seen.lock().unwrap().push(deadline)
    }));
    ui.quit_budget = std::time::Duration::from_millis(1500);
    ui.pending_resume = Some("other-session".into());
    ui.pending_pick = Some((crate::model_picker::PickerPurpose::Main, "a/b".into()));
    ui.pending_afk_review.push(3);
    ui.switch = Some(crate::SessionTarget {
        source: "x".into(),
        record_resume: true,
    });
    input_tx.send(Input::Paste("typed after".into())).unwrap();

    ui.request_quit(&runtime);
    let started = ui.quit_started.expect("latched");
    ui.request_quit(&runtime);

    assert_eq!(ui.quit_started, Some(started), "the first request counts");
    assert_eq!(
        *armed.lock().unwrap(),
        [started + std::time::Duration::from_millis(1500)],
        "the clock is armed once, from the first request"
    );
    assert!(ui.pending_resume.is_none() && ui.pending_pick.is_none());
    assert!(ui.pending_afk_review.is_empty() && ui.switch.is_none());
    assert!(
        ui.input.recv().await.is_none(),
        "buffered input is dropped and the input closed"
    );
    assert!(runtime.state.agents().shutting_down());
    assert!(
        ui.drain_deferred(&mut runtime).await.is_break(),
        "nothing deferred runs after the latch"
    );
}

#[tokio::test]
async fn a_quit_key_while_work_serves_input_ends_it_as_input_closed_not_as_an_interrupt() {
    let (runtime, _tmp) = runtime();
    let (input_tx, input_rx) = unbounded_channel();
    let mut ui = ui(unbounded_channel().1);
    ui.input = input_rx;
    ui.app.set_running(true);
    // Both are already waiting, and the work future is ready too.
    input_tx
        .send(Input::Key(KeyEvent::new(
            KeyCode::Char('d'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
    let mut ready = Box::pin(std::future::ready(()));
    let end = ui
        .serve_while(&runtime, &mut ready, Serve::Prompts)
        .await
        .expect_err("the quit wins the race against a ready future");
    assert!(matches!(end, TurnEnd::InputClosed));
    assert!(ui.quitting());
}

#[tokio::test]
async fn an_exit_command_typed_during_work_latches_the_quit() {
    let (runtime, _tmp) = runtime();
    let (input_tx, input_rx) = unbounded_channel();
    let mut ui = ui(unbounded_channel().1);
    ui.input = input_rx;
    ui.app.set_running(true);
    for c in "/exit".chars() {
        input_tx
            .send(Input::Key(KeyEvent::new(
                KeyCode::Char(c),
                KeyModifiers::NONE,
            )))
            .unwrap();
    }
    input_tx
        .send(Input::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .unwrap();
    let mut pending = Box::pin(std::future::pending::<()>());
    let end = ui
        .serve_while(&runtime, &mut pending, Serve::Queueing)
        .await
        .expect_err("the command ends the serve");
    assert!(matches!(end, TurnEnd::InputClosed));
    assert!(ui.quitting());
    assert!(
        runtime.steering.queued().is_empty(),
        "the quit was not queued behind the work"
    );
}

#[test]
fn background_jobs_split_into_shells_and_monitors() {
    use fontaine_sdk::tools::jobs::JobInfo;
    let job = |monitor| JobInfo {
        id: "job-1".into(),
        owner: ROOT_AGENT.into(),
        command: "sleep 1".into(),
        monitor,
        description: None,
        age: std::time::Duration::ZERO,
        running: true,
        state: "running".into(),
    };
    assert_eq!(super::split(&[]), (0, 0));
    assert_eq!(super::split(&[job(false), job(false)]), (2, 0));
    assert_eq!(super::split(&[job(true)]), (0, 1));
    assert_eq!(super::split(&[job(false), job(true), job(true)]), (1, 2));
}

fn bar_text(app: &App) -> String {
    app.status
        .statusline
        .as_ref()
        .expect("the bar was rendered")
        .runs
        .iter()
        .map(|run| run.text.as_str())
        .collect()
}

#[tokio::test]
async fn a_script_is_rendered_over_the_current_snapshot() {
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    ui.statusline.program = Some(
        fontaine_sdk::core::statusline::StatuslineProgram::compile(
            r#"pub fn statusline(ctx) { ctx.format("{model}|{mode}|{session_id}") }"#,
        )
        .unwrap(),
    );
    ui.draw(&runtime);
    let session = runtime.session.id.clone();
    assert_eq!(bar_text(&ui.app), format!("test/mock|manual|{session}"));
}

#[tokio::test]
async fn a_script_that_fails_renders_the_default_program_on_the_current_snapshot() {
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    ui.statusline.program = Some(
        fontaine_sdk::core::statusline::StatuslineProgram::compile(
            r#"pub fn statusline(ctx) { ctx.format("{no_such_name}") }"#,
        )
        .unwrap(),
    );
    ui.draw(&runtime);
    let text = bar_text(&ui.app);
    assert!(
        text.contains("manual") && text.contains("test/mock"),
        "{text}"
    );
    // The chip follows a mode change: the fallback is current, not the last good line.
    runtime
        .state
        .set_mode(
            PermissionMode::Auto,
            fontaine_sdk::core::afk_report::AfkSource::Cycle,
            None,
        )
        .unwrap();
    ui.draw(&runtime);
    let text = bar_text(&ui.app);
    assert!(text.contains("auto mode on"), "{text}");
}

#[tokio::test]
async fn a_failing_script_warns_once_per_session() {
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    ui.statusline.program = Some(
        fontaine_sdk::core::statusline::StatuslineProgram::compile(
            "pub fn statusline(ctx) { loop {} }",
        )
        .unwrap(),
    );
    for _ in 0..3 {
        ui.draw(&runtime);
    }
    let shown: String = ui
        .app
        .transcript
        .lines(120, &crate::theme::Theme::default())
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
        .collect();
    assert_eq!(
        shown
            .matches("the default status line is shown instead")
            .count(),
        1,
        "{shown}"
    );
    assert!(ui.statusline.warned);
}

#[tokio::test]
async fn the_command_line_reaches_the_bar_through_the_default_hint_or_the_command_segment() {
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    ui.app.status.command_line = Some("FROM-COMMAND".into());
    ui.draw(&runtime);
    assert!(bar_text(&ui.app).contains("FROM-COMMAND"));
    ui.statusline.program = Some(
        fontaine_sdk::core::statusline::StatuslineProgram::compile(
            r#"pub fn statusline(ctx) { ctx.format("{model} {command}") }"#,
        )
        .unwrap(),
    );
    ui.draw(&runtime);
    assert_eq!(bar_text(&ui.app), "test/mock FROM-COMMAND");
}

#[tokio::test]
async fn the_context_figures_are_read_into_the_app_and_show_once_the_window_is_known() {
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    assert!(ui.app.status.context.is_none());
    ui.refresh_context(&runtime).await;
    assert!(ui.app.status.context.is_some());
}

#[tokio::test]
async fn common_action_stores_the_session_changing_actions_under_queue() {
    use crate::config_panel::ConfigKey;
    use crate::model_picker::PickerPurpose;
    use crate::ui::actions::Deferral;
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);

    assert!(
        ui.common_action(
            &runtime,
            Action::Session(SessionChange::PickModel(PickerPurpose::Main, "a/b".into())),
            Deferral::Queue,
            true
        )
        .await
        .is_none()
    );
    assert!(
        ui.common_action(
            &runtime,
            Action::Session(SessionChange::ResumeSession("s".into())),
            Deferral::Queue,
            true
        )
        .await
        .is_none()
    );
    assert!(
        ui.common_action(
            &runtime,
            Action::Session(SessionChange::OpenPicker),
            Deferral::Queue,
            true
        )
        .await
        .is_none()
    );
    assert!(ui.pending_pick.is_some());
    assert_eq!(ui.pending_resume.as_deref(), Some("s"));
    assert_eq!(ui.pending_config.len(), 1);
    assert!(matches!(ui.pending_config[0], ConfigKey::OpenPicker));
}

#[tokio::test]
async fn common_action_returns_the_session_changing_actions_under_now() {
    use crate::model_picker::PickerPurpose;
    use crate::ui::actions::Deferral;
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    for action in [
        Action::Session(SessionChange::PickModel(PickerPurpose::Main, "a/b".into())),
        Action::Session(SessionChange::ResumeSession("s".into())),
        Action::Session(SessionChange::OpenPicker),
        Action::Session(SessionChange::Accounts(AccountsKey::CancelSignIn)),
        Action::Interrupt,
        Action::CycleMode,
    ] {
        assert!(
            ui.common_action(&runtime, action, Deferral::Now, true)
                .await
                .is_some()
        );
    }
    assert!(ui.pending_pick.is_none() && ui.pending_resume.is_none());
    assert!(ui.pending_config.is_empty() && ui.pending_accounts.is_empty());
}

#[tokio::test]
async fn common_action_leaves_a_retry_to_the_caller_when_retrying_is_off() {
    use crate::ui::actions::Deferral;
    let (runtime, _tmp) = runtime();
    let mut ui = ui(unbounded_channel().1);
    let kept = ui
        .common_action(&runtime, Action::RetryDenied(0), Deferral::Queue, false)
        .await;
    assert!(matches!(kept, Some(Action::RetryDenied(0))));
    let ran = ui
        .common_action(&runtime, Action::RetryDenied(0), Deferral::Queue, true)
        .await;
    assert!(ran.is_none());
}

#[tokio::test]
async fn the_replay_modal_loop_ends_when_the_input_closes_with_a_picker_open() {
    let (mut runtime, _tmp) = runtime();
    let (input_tx, input_rx) = unbounded_channel();
    let mut ui = ui(unbounded_channel().1);
    ui.input = input_rx;
    ui.app.resume = Some(crate::resume_picker::ResumePicker::new(
        Vec::new(),
        std::time::SystemTime::now(),
    ));
    assert!(ui.app.covered());
    drop(input_tx);
    let flow = ui.serve_modal(&mut runtime, &VecDeque::new()).await;
    assert!(flow.is_break());
}

#[tokio::test]
async fn cycling_the_mode_during_work_defers_the_afk_review_to_the_turn_end() {
    let (runtime, _tmp) = runtime();
    let (input_tx, input_rx) = unbounded_channel();
    let mut ui = ui(unbounded_channel().1);
    ui.input = input_rx;
    ui.app.set_running(true);
    input_tx
        .send(Input::Key(KeyEvent::new(
            KeyCode::BackTab,
            KeyModifiers::SHIFT,
        )))
        .unwrap();
    ui.pending_afk_review.push(7);
    let mut ready = Box::pin(std::future::pending::<()>());
    let serve = ui.serve_while(&runtime, &mut ready, Serve::Queueing);
    let _ = tokio::time::timeout(std::time::Duration::from_millis(200), serve).await;
    assert_eq!(ui.pending_afk_review, [7], "only drain_deferred reviews it");
}

#[tokio::test]
async fn cycling_the_mode_in_a_dialog_reviews_the_afk_exit_at_once() {
    let (mut runtime, _tmp) = runtime();
    let (input_tx, input_rx) = unbounded_channel();
    let mut ui = ui(unbounded_channel().1);
    ui.input = input_rx;
    ui.change_mode(
        &runtime,
        PermissionMode::Afk,
        fontaine_sdk::core::afk_report::AfkSource::Cycle,
        None,
    )
    .expect("AFK mode is allowed");
    ui.app.resume = Some(crate::resume_picker::ResumePicker::new(
        Vec::new(),
        std::time::SystemTime::now(),
    ));
    input_tx
        .send(Input::Key(KeyEvent::new(
            KeyCode::BackTab,
            KeyModifiers::SHIFT,
        )))
        .unwrap();
    // The picker stays open, so only the input closing ends the loop after the cycle.
    drop(input_tx);
    let flow = ui.serve_modal(&mut runtime, &VecDeque::new()).await;
    assert!(flow.is_break());
    assert!(!runtime.state.afk_on(), "the key left AFK mode");
    assert!(
        ui.pending_afk_review.is_empty(),
        "no turn ends here to review it later"
    );
}

#[tokio::test]
async fn every_command_marked_mid_turn_has_a_synchronous_handler() {
    let (runtime, _tmp) = runtime();
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    for builtin in crate::commands::BUILTINS {
        for argument in ["", "x"] {
            let command = (builtin.command)(argument.to_string());
            if command.runs_mid_turn() {
                ui.run_immediate(&runtime, &command);
            }
        }
    }
}

#[tokio::test]
async fn an_immediate_command_dispatched_at_idle_runs_its_handler_once() {
    let (mut runtime, tmp) = runtime();
    let (_tx, rx) = unbounded_channel();
    let mut ui = ui(rx);
    assert!(!ui.app.todos.expanded);
    let command = crate::parse_command("/todos").expect("a command");
    let outcome = ui
        .dispatch_command(&mut runtime, tmp.path(), command, "/todos", false)
        .await;
    assert!(matches!(
        outcome,
        std::ops::ControlFlow::Continue(super::CommandOutcome::Done)
    ));
    assert!(ui.app.todos.expanded, "toggled exactly once");
}

/// Which of the prompts each phase opens, row for row.
#[test]
fn open_prompt_opens_what_each_phase_allows() {
    use crate::ui::PromptPhase;
    use fontaine_sdk::core::permissions::GuardianUnavailable;
    use fontaine_sdk::core::quota::UsageRole;
    use fontaine_sdk::core::usage_pause::PauseInfo;
    use fontaine_sdk::tools::ask_user::{Question, QuestionOption};

    // What is open afterwards: ask, subagent ask, elicitation, question, unavailable, pause,
    // notice in the transcript.
    fn run(phase: PromptPhase) -> [bool; 7] {
        let (_tx, rx) = unbounded_channel();
        let mut ui = ui(rx);
        let mut keep = Vec::new();
        let fed = |ui: &mut Ui<_>, prompt: Prompt| ui.open_prompt(None, prompt, phase);

        let (prompt, answer) = ask();
        keep.push(answer);
        fed(&mut ui, prompt);
        let ask_open = ui.app.approval.is_some();
        ui.app.approval = None;

        let (prompt, answer) = subagent_ask();
        keep.push(answer);
        fed(&mut ui, prompt);
        let subagent_open = ui.app.approval.is_some();

        let (reply, _elicit) = oneshot::channel();
        fed(
            &mut ui,
            Prompt::Elicit(Box::new(ElicitRequest::Form(elicit_form())), reply),
        );
        let (reply, _question) = oneshot::channel();
        let questions = vec![Question {
            question: "Q?".into(),
            header: "Pick".into(),
            options: vec![QuestionOption {
                label: "a".into(),
                description: "a".into(),
            }],
            multi_select: false,
        }];
        fed(
            &mut ui,
            Prompt::Question("main".into(), questions, reply, Default::default()),
        );
        let (reply, _choice) = oneshot::channel();
        let info = GuardianUnavailable {
            model: "a/b".into(),
            reason: "r".into(),
            tool: "shell".into(),
        };
        fed(&mut ui, Prompt::Unavailable(Box::new(info), reply));
        let (reply, _pause) = oneshot::channel();
        let info = PauseInfo::new(UsageRole::Main, "acct", None);
        fed(&mut ui, Prompt::UsagePaused(Box::new(info), reply));
        let before = ui.app.transcript.entries.len();
        fed(&mut ui, Prompt::Notice(Severity::Info, "n".into()));
        [
            ask_open,
            subagent_open,
            !ui.app.elicitations.is_empty(),
            !ui.app.questions.is_empty(),
            ui.app.dialogs.is_open(DialogKind::Unavailable),
            ui.app.dialogs.is_open(DialogKind::UsagePause),
            ui.app.transcript.entries.len() > before,
        ]
    }

    assert_eq!(
        run(PromptPhase::InTurn),
        [true, true, true, true, true, true, true]
    );
    assert_eq!(
        run(PromptPhase::AfterTurn),
        [false, true, true, false, false, true, true]
    );
}

/// A handler reads `App` straight after a change, before any draw would refresh it.
#[tokio::test]
async fn the_session_snapshot_is_fresh_straight_after_a_mode_or_guardian_change() {
    let (mut runtime, _tmp) = runtime();
    let (input_tx, input_rx) = unbounded_channel();
    let mut ui = ui(unbounded_channel().1);
    ui.input = input_rx;
    assert_eq!(ui.app.session.mode, PermissionMode::Manual);

    ui.change_mode(
        &runtime,
        PermissionMode::AcceptEdits,
        fontaine_sdk::core::afk_report::AfkSource::Cycle,
        None,
    )
    .expect("the mode changes");
    assert_eq!(ui.app.session.mode, PermissionMode::AcceptEdits);

    // The dialog ignores answers for a moment after it opens; the grace is off here.
    ui.app.answer_grace = std::time::Duration::ZERO;
    let _ = input_tx.send(Input::Key(KeyEvent::new(
        KeyCode::Char('y'),
        KeyModifiers::NONE,
    )));
    let _ = ui.guardian_disable(&mut runtime).await;
    assert!(runtime.state.guardian_off());
    assert!(ui.app.session.guardian_off, "no draw ran after the toggle");

    ui.guardian_enable(&runtime);
    assert!(!runtime.state.guardian_off());
    assert!(!ui.app.session.guardian_off, "no draw ran after the toggle");
}
