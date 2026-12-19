#[path = "core_common/mod.rs"]
mod common;

use common::{Recording, World};
use fontaine_sdk::core::file_index::{FILE_INDEX_CAP, FileIndex};
use fontaine_sdk::core::ledger::{Ledger, Record};
use fontaine_sdk::core::models::CostBasis;
use fontaine_sdk::core::permissions::DenyAll;
use fontaine_sdk::core::session::CompactReason;
use fontaine_sdk::core::session::{CONVERSATION_LOG, CompactResult, Session, SessionError};
use rig_core::DynModel;
use rig_core::catalog::{Catalog, ModelSpec};
use rig_core::completion::{Cost, Message, Usage};
use rig_core::driver::{Exchange, Opening, Transport};
use rig_core::message::{AssistantContent, AssistantMessage, CallId, ToolName};
use rig_core::operation::Completion;
use rig_core::test_utils::{MockCompletionModel, MockScript, MockTurn};
use rig_core::wire::Wire;
use rig_core::{Model, ProviderError};
use rig_memory::{load, save, summary_state};

const SESSION_ID: &str = "00000000-0000-4000-8000-0000000000aa";

fn small_window_spec(window: u32) -> ModelSpec {
    let resolved = Catalog::builtin().resolve("openai/gpt-4o-mini").unwrap();
    let mut spec: ModelSpec = (*resolved.spec).clone();
    spec.context_window = Some(window);
    spec
}

fn model(
    spec: Option<ModelSpec>,
    turns: Vec<MockTurn>,
) -> (MockCompletionModel, DynModel<Completion>) {
    let mock = MockCompletionModel::from_turns(turns);
    let mock = match spec {
        Some(spec) => mock.priced_as(spec),
        None => mock,
    };
    let dynamic: DynModel<Completion> = mock.clone().into();
    (mock, dynamic)
}

/// A session whose conversation holds `pairs` long user/assistant exchanges, each question also
/// recorded in the ledger as a human message.
fn session_with_history(w: &World, pairs: usize) -> (Session, Vec<String>) {
    let session = Session::create(&w.data, SESSION_ID).unwrap();
    let mut conversation = load(&session.store(), CONVERSATION_LOG).unwrap();
    let mut questions = Vec::new();
    for i in 0..pairs {
        let question = format!("question number {i}: {}", "lorem ipsum ".repeat(100));
        session
            .ledger
            .append(Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: question.clone(),
                attachments: Vec::new(),
                agent: None,
            })
            .unwrap();
        conversation.extend([
            Message::user(question.clone()),
            Message::assistant(format!("answer {i}: {}", "dolor sit ".repeat(100))),
        ]);
        questions.push(question);
    }
    save(&session.store(), CONVERSATION_LOG, &mut conversation).unwrap();
    (session, questions)
}

fn saved_texts(session: &Session) -> Vec<String> {
    load(&session.store(), CONVERSATION_LOG)
        .unwrap()
        .messages()
        .iter()
        .map(|m| format!("{m:?}"))
        .collect()
}

fn user_messages(session: &Session) -> Vec<String> {
    session
        .ledger
        .read()
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.record {
            Record::UserMessage {
                text, agent: None, ..
            } => Some(text),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_ledger_survives_a_compaction_the_user_asked_for() {
    let w = World::new();
    let (session, questions) = session_with_history(&w, 6);
    let (mock, dynamic) = model(
        Some(small_window_spec(100_000)),
        vec![MockTurn::text("SUMMARY-OF-THE-OLD-PART")],
    );
    let before = saved_texts(&session);

    let usage = session
        .compact(
            &dynamic,
            CompactReason::Asked {
                focus: "the lorem".to_string(),
            },
            &DenyAll,
        )
        .await;
    assert!(
        matches!(usage, CompactResult::Compacted { usage: Some(_), .. }),
        "the summarizer answered: {usage:?}"
    );
    assert_eq!(mock.request_count(), 1);

    let after = saved_texts(&session);
    assert!(after.len() < before.len(), "the context shrank");
    assert!(
        after.iter().any(|m| m.contains("SUMMARY-OF-THE-OLD-PART")),
        "the summary is in the context"
    );

    // The ledger is untouched: every human message verbatim, and no model-written text.
    assert_eq!(user_messages(&session), questions);
    let raw = std::fs::read_to_string(session.ledger.path()).unwrap();
    assert!(!raw.contains("SUMMARY-OF-THE-OLD-PART"));
}

#[tokio::test]
async fn a_threshold_compaction_between_runs_leaves_the_context_compacted_and_saved() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let (mock, dynamic) = model(
        Some(small_window_spec(1_000)),
        vec![
            MockTurn::text("THRESHOLD-SUMMARY"),
            MockTurn::text("THRESHOLD-TURN-PREFIX"),
        ],
    );
    let before = saved_texts(&session).len();
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    let CompactResult::Compacted {
        before: was,
        after: now,
        ..
    } = result
    else {
        panic!("{result:?}");
    };
    assert!(now < was);
    // The cut splits the last turn, so its earlier part is summarized in a second call.
    assert_eq!(mock.request_count(), 2);
    let after = saved_texts(&session);
    assert!(after.len() < before);
    assert!(after.iter().any(|m| m.contains("THRESHOLD-SUMMARY")));
}

#[tokio::test]
async fn an_unpriced_threshold_compaction_returns_usage_without_a_cost() {
    let cost: Cost = serde_json::from_value(serde_json::json!({"total": 0.25})).unwrap();
    let turn = || {
        MockTurn::text("THRESHOLD-SUMMARY")
            .with_usage(Usage::new().input_tokens(10).output_tokens(5).cost(cost))
    };
    for (cost, expect_cost) in [(CostBasis::Unpriced, false), (CostBasis::Billed, true)] {
        let w = World::new();
        let (session, _) = session_with_history(&w, 8);
        let (_, dynamic) = model(Some(small_window_spec(1_000)), vec![turn()]);
        let result = session.compact_if_needed(&dynamic, cost, &DenyAll).await;
        let usage = result.usage().expect("the summarizer answered");
        assert_eq!(usage.cost.is_some(), expect_cost, "{cost:?}");
    }
}

#[tokio::test]
async fn a_conversation_that_fits_is_not_compacted() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 3);
    let (mock, dynamic) = model(
        Some(small_window_spec(1_000_000)),
        vec![MockTurn::text("unused")],
    );
    assert_eq!(
        session
            .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
            .await,
        CompactResult::Skipped
    );
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn compaction_is_skipped_when_the_window_is_unknown() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let mut spec = small_window_spec(1_000);
    spec.context_window = None;
    let (mock, dynamic) = model(Some(spec), vec![MockTurn::text("unused")]);
    assert_eq!(
        session
            .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
            .await,
        CompactResult::Skipped
    );
    assert_eq!(mock.request_count(), 0);
    let (mock, dynamic) = model(None, vec![MockTurn::text("unused")]);
    assert_eq!(
        session
            .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
            .await,
        CompactResult::Skipped
    );
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn an_empty_summary_leaves_the_context_unchanged() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let (mock, dynamic) = model(Some(small_window_spec(1_000)), vec![MockTurn::text("")]);
    let before = saved_texts(&session);
    let usage = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    assert_eq!(mock.request_count(), 1);
    assert!(
        matches!(usage, CompactResult::Failed { usage: Some(_), .. }),
        "a call that answered is still paid for: {usage:?}"
    );
    assert_eq!(saved_texts(&session), before);
}

#[tokio::test]
async fn a_failed_summarizer_call_leaves_the_context_unchanged_and_does_not_fail() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let (mock, dynamic) = model(Some(small_window_spec(1_000)), vec![]);
    let before = saved_texts(&session);
    assert_eq!(
        session
            .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
            .await,
        CompactResult::Failed {
            usage: None,
            calls: 0,
            falls_through: false
        }
    );
    assert_eq!(mock.request_count(), 1);
    assert_eq!(saved_texts(&session), before);
}

#[test]
fn a_scheduled_record_is_kept_but_adds_nothing_to_what_the_user_asked() {
    use fontaine_sdk::core::ledger::ScheduleEvent;
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: "check the build every 5 minutes".into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
    for event in [
        ScheduleEvent::Created,
        ScheduleEvent::Fired,
        ScheduleEvent::Deleted,
        ScheduleEvent::Expired,
    ] {
        ledger
            .append(Record::Scheduled {
                event,
                id: "ab12cd34".into(),
                origin: "model".into(),
                cron: "*/5 * * * *".into(),
                recurring: true,
            })
            .unwrap();
    }
    let check = |ledger: &Ledger| {
        assert_eq!(
            ledger.view().user_messages,
            ["check the build every 5 minutes"]
        );
        assert_eq!(ledger.read().unwrap().len(), 5);
    };
    check(&ledger);
    let text = std::fs::read_to_string(ledger.path()).unwrap();
    assert!(text.contains("\"kind\":\"scheduled\"") && text.contains("\"event\":\"fired\""));
    assert!(
        !text.contains("prompt"),
        "a task's prompt is never recorded"
    );
    drop(ledger);
    check(&Ledger::open(dir.path()).unwrap());
}

#[test]
fn the_ledger_is_append_only_and_owner_only() {
    let w = World::new();
    let session = Session::create(&w.data, SESSION_ID).unwrap();
    let ledger = &session.ledger;
    ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: "one".into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
    let first = ledger.read().unwrap();
    ledger
        .append(Record::ModeChange {
            from: "manual".into(),
            to: "plan".into(),
        })
        .unwrap();
    ledger
        .append(Record::Denial {
            tool: "shell".into(),
            agent: "root".into(),
            reason: "no".into(),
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
    let all = ledger.read().unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[..1], first[..], "earlier records are never rewritten");
    let seqs: Vec<u64> = all.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, [0, 1, 2]);

    // Beside the model context, outside the folders rig-memory reads.
    assert_eq!(
        ledger.path(),
        session.dir.join("ledger").join("ledger.jsonl")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(ledger.path()), 0o600);
        assert_eq!(mode(&session.dir), 0o700);
    }
}

#[test]
fn the_ledger_and_the_model_context_share_a_session_directory() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 1);
    assert!(session.dir.join("ledger").join("ledger.jsonl").is_file());
    assert!(session.dir.join("logs").is_dir());
    // rig-memory still opens the directory.
    rig_memory::DirStore::open(&session.dir).unwrap();
}

#[test]
fn a_reused_session_id_is_refused_and_leaves_the_first_ledger_alone() {
    let w = World::new();
    let first = Session::create(&w.data, SESSION_ID).unwrap();
    first
        .ledger
        .append(Record::UserMessage {
            remote: None,
            origin: Default::default(),
            text: "kept".into(),
            attachments: Vec::new(),
            agent: None,
        })
        .unwrap();
    let again = Session::create(&w.data, SESSION_ID).err().unwrap();
    assert!(matches!(&again, SessionError::InUse(id) if id == SESSION_ID));
    assert_eq!(again.exit_code(), 2);
    assert!(again.to_string().contains("already in use"));
    assert_eq!(first.ledger.read().unwrap().len(), 1);
}

#[test]
fn the_file_index_respects_gitignore() {
    let w = World::new();
    let root = &w.work;
    common::write(&root.join(".gitignore"), "ignored.txt\nbuild/\n");
    common::write(&root.join("kept.txt"), "k");
    common::write(&root.join("ignored.txt"), "i");
    common::write(&root.join("build/out.o"), "o");
    common::write(&root.join("src/main.rs"), "m");
    common::write(&root.join(".env"), "E=1");
    common::git_init(root);

    let index = FileIndex::build(std::slice::from_ref(root), FILE_INDEX_CAP);
    assert!(!index.truncated);
    let names: Vec<String> = index
        .paths
        .iter()
        .map(|p| {
            std::path::Path::new(p)
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert!(names.contains(&"kept.txt".to_string()), "{names:?}");
    assert!(names.contains(&"src/main.rs".to_string()));
    assert!(names.contains(&".env".to_string()));
    assert!(!names.contains(&"ignored.txt".to_string()), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with("build/")), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with(".git/")), "{names:?}");

    let dirs: Vec<String> = index
        .dirs
        .iter()
        .map(|p| {
            std::path::Path::new(p)
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert_eq!(dirs, vec!["src".to_string()], "{dirs:?}");
    assert!(
        index.completion_paths().iter().any(|p| p.ends_with("src/")),
        "{:?}",
        index.completion_paths()
    );
}

#[test]
fn the_file_index_stops_at_the_cap_and_records_the_truncation() {
    let w = World::new();
    for i in 0..10 {
        common::write(&w.work.join(format!("f{i}.txt")), "x");
    }
    let capped = FileIndex::build(std::slice::from_ref(&w.work), 4);
    assert_eq!(capped.paths.len(), 4);
    assert!(capped.truncated);
    let exact = FileIndex::build(std::slice::from_ref(&w.work), 10);
    assert_eq!(exact.paths.len(), 10);
    assert!(!exact.truncated);
    assert_eq!(FILE_INDEX_CAP, 50_000);
}

#[test]
fn directories_do_not_consume_the_file_cap() {
    let w = World::new();
    for i in 0..3 {
        common::write(&w.work.join(format!("d{i}/f.txt")), "x");
    }
    let index = FileIndex::build(std::slice::from_ref(&w.work), 3);
    assert_eq!(index.paths.len(), 3);
    assert!(!index.truncated);
    assert_eq!(index.dirs.len(), 3);
}

#[test]
fn git_remotes_are_read_from_the_repository_config_without_credentials() {
    let w = World::new();
    common::git_init(&w.work);
    common::git(
        &w.work,
        &[
            "remote",
            "add",
            "origin",
            "https://user:token@example.com/org/repo.git",
        ],
    );
    let remotes = fontaine_sdk::core::git_remotes::git_remotes(&w.work);
    assert_eq!(remotes, ["https://example.com/org/repo.git"]);
    assert!(
        fontaine_sdk::core::git_remotes::git_remotes(&w.root.join("not-a-repo-dir")).is_empty()
    );
}

#[test]
fn a_ledger_can_be_created_only_once_per_session_directory() {
    let w = World::new();
    let dir = w.data.join("sessions-direct");
    std::fs::create_dir_all(&dir).unwrap();
    let _first = Ledger::create(&dir).unwrap();
    assert!(Ledger::create(&dir).is_err());
}

#[test]
fn the_autocompact_trigger_is_the_lower_of_the_window_share_and_the_configured_window() {
    let w = World::new();
    let mut session = Session::create(&w.data, SESSION_ID).unwrap();
    let known = small_window_spec(200_000);
    let mut unknown = small_window_spec(1);
    unknown.context_window = None;

    assert_eq!(session.autocompact_at(Some(&known)), Some(150_000));
    assert!(session.over_threshold(150_001, &known));
    assert!(!session.over_threshold(150_000, &known));
    assert_eq!(session.autocompact_at(Some(&unknown)), None);
    assert_eq!(session.autocompact_at(None), None);

    let large = small_window_spec(1_000_000);
    assert_eq!(session.autocompact_at(Some(&large)), Some(500_000));
    assert!(session.over_threshold(500_001, &large));
    assert!(!session.over_threshold(500_000, &large));

    session.set_autocompact_window(Some(50_000));
    assert_eq!(session.autocompact_at(Some(&known)), Some(50_000));
    assert_eq!(session.autocompact_at(Some(&unknown)), Some(50_000));
    assert_eq!(session.autocompact_at(None), None);
    assert!(session.over_threshold(50_001, &known));
    assert!(!session.over_threshold(50_000, &known));

    session.set_autocompact_window(Some(900_000));
    assert_eq!(session.autocompact_at(Some(&known)), Some(150_000));
    assert!(session.over_threshold(150_001, &known));
}

#[tokio::test]
async fn a_model_with_only_an_input_limit_compacts_past_three_quarters_of_it() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let mut spec = small_window_spec(1_000);
    spec.context_window = None;
    spec.max_input_tokens = Some(4_000);
    let (mock, dynamic) = model(Some(spec), vec![MockTurn::text("SUMMARY")]);
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    assert_eq!(mock.request_count(), 1);
}

#[tokio::test]
async fn a_configured_window_compacts_a_conversation_the_model_trigger_would_leave_alone() {
    let w = World::new();
    let (mut session, _) = session_with_history(&w, 8);
    let spec = small_window_spec(100_000);
    let (mock, dynamic) = model(Some(spec.clone()), vec![MockTurn::text("unused")]);
    assert_eq!(
        session
            .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
            .await,
        CompactResult::Skipped
    );
    assert_eq!(mock.request_count(), 0);

    // A summary about the size of the quarter of the window the summary is capped to.
    let summary = "s".repeat(1_500);
    session.set_autocompact_window(Some(2_000));
    let (mock, dynamic) = model(
        Some(spec),
        vec![MockTurn::text(summary.clone()), MockTurn::text("unused")],
    );
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    let CompactResult::Compacted { after, .. } = result else {
        panic!("{result:?}");
    };
    assert!(
        after <= 2_000,
        "the conversation is under the window: {after}"
    );
    assert_eq!(mock.request_count(), 1);
    assert!(saved_texts(&session).iter().any(|m| m.contains(&summary)));
    assert_eq!(
        session
            .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
            .await,
        CompactResult::Skipped,
        "the next turn does not summarize again"
    );
    assert_eq!(mock.request_count(), 1);
}

#[tokio::test]
async fn a_listed_model_without_a_window_is_compacted_only_when_a_window_is_configured() {
    let w = World::new();
    let (mut session, _) = session_with_history(&w, 8);
    let mut spec = small_window_spec(1_000);
    spec.context_window = None;
    let (mock, dynamic) = model(Some(spec.clone()), vec![MockTurn::text("SUMMARY")]);
    assert_eq!(
        session
            .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
            .await,
        CompactResult::Skipped
    );
    assert_eq!(mock.request_count(), 0);

    session.set_autocompact_window(Some(2_000));
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    assert_eq!(mock.request_count(), 1);

    // A model the catalog does not list is never compacted automatically.
    let (mock, unlisted) = model(None, vec![MockTurn::text("unused")]);
    assert_eq!(
        session
            .compact_if_needed(&unlisted, CostBasis::Billed, &DenyAll)
            .await,
        CompactResult::Skipped
    );
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn asking_an_unlisted_model_to_summarize_warns_and_fails() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let (mock, unlisted) = model(None, vec![MockTurn::text("unused")]);
    let approver = Recording::default();
    let result = session
        .compact_logged(
            &unlisted,
            CostBasis::Billed,
            CompactReason::Asked {
                focus: String::new(),
            },
            &approver,
        )
        .await;
    assert_eq!(
        result,
        CompactResult::Failed {
            usage: None,
            calls: 0,
            falls_through: false
        }
    );
    assert_eq!(mock.request_count(), 0);
    assert!(approver.warnings()[0].contains("catalog entry is unknown"));
}

/// A failure whose message omits its cause, as a transport error that wraps a TLS or DNS
/// failure does.
#[derive(Debug)]
struct Outer(Inner);

#[derive(Debug)]
struct Inner;

impl std::fmt::Display for Outer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("error sending request")
    }
}

impl std::fmt::Display for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tls handshake rejected the certificate")
    }
}

impl std::error::Error for Inner {}

impl std::error::Error for Outer {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

#[derive(Clone)]
struct NestedFailure;

impl Transport<MockScript> for NestedFailure {
    fn send(
        &self,
        _payload: <MockScript as Wire>::Payload,
        _exchange: Exchange,
    ) -> Opening<<MockScript as Wire>::Frame> {
        Opening::failed(ProviderError::request(Outer(Inner)))
    }
}

#[derive(Clone)]
struct QuotaFailure;

impl Transport<MockScript> for QuotaFailure {
    fn send(
        &self,
        _payload: <MockScript as Wire>::Payload,
        _exchange: Exchange,
    ) -> Opening<<MockScript as Wire>::Frame> {
        Opening::failed(ProviderError::ProviderResponse(
            rig_core::ProviderResponseError::new(http::StatusCode::TOO_MANY_REQUESTS, "slow down"),
        ))
    }
}

#[tokio::test]
async fn a_summarizer_that_ran_out_of_quota_fails_for_the_caller_to_move_on_without_a_warning() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let (_, main) = model(
        Some(small_window_spec(1_000)),
        vec![MockTurn::text("unused")],
    );
    let script = MockScript::new("failing").priced_as(small_window_spec(1_000));
    let failing: DynModel<Completion> = Model::new(script, QuotaFailure).into();
    let approver = Recording::default();
    let result = session
        .compact_logged_via(
            &main,
            Some(&failing),
            CostBasis::Billed,
            CompactReason::Asked {
                focus: String::new(),
            },
            &approver,
            None,
        )
        .await;
    assert_eq!(
        result,
        CompactResult::Failed {
            usage: None,
            calls: 0,
            falls_through: true
        }
    );
    assert!(approver.warnings().is_empty());
}

#[tokio::test]
async fn the_summary_request_goes_to_the_summarizer_while_the_main_model_sets_the_window() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let (main_mock, main) = model(
        Some(small_window_spec(100_000)),
        vec![MockTurn::text("MAIN-SUMMARY")],
    );
    let (summarizer_mock, summarizer) = model(
        Some(small_window_spec(100_000)),
        vec![MockTurn::text("ROLE-SUMMARY")],
    );
    let result = session
        .compact_logged_via(
            &main,
            Some(&summarizer),
            CostBasis::Billed,
            CompactReason::Asked {
                focus: String::new(),
            },
            &DenyAll,
            None,
        )
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    assert_eq!(main_mock.request_count(), 0);
    assert_eq!(summarizer_mock.request_count(), 1);
    assert!(
        saved_texts(&session)
            .iter()
            .any(|m| m.contains("ROLE-SUMMARY"))
    );
}

#[tokio::test]
async fn a_summarizer_failure_warns_with_its_whole_cause_chain() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let script = MockScript::new("failing").priced_as(small_window_spec(1_000));
    let failing: DynModel<Completion> = Model::new(script, NestedFailure).into();
    let approver = Recording::default();
    let result = session
        .compact_logged(
            &failing,
            CostBasis::Billed,
            CompactReason::Asked {
                focus: String::new(),
            },
            &approver,
        )
        .await;
    assert_eq!(
        result,
        CompactResult::Failed {
            usage: None,
            calls: 0,
            falls_through: false
        }
    );
    let warnings = approver.warnings();
    assert!(
        warnings[0].contains("tls handshake rejected the certificate"),
        "{warnings:?}"
    );
}

#[tokio::test]
async fn a_clear_empties_the_context_and_drops_the_old_summary_but_the_log_keeps_the_messages() {
    let w = World::new();
    let (session, questions) = session_with_history(&w, 8);
    let (mock, dynamic) = model(
        Some(small_window_spec(100_000)),
        vec![
            MockTurn::text("OLD-CONVERSATION-SUMMARY"),
            MockTurn::text("SECOND-SUMMARY"),
        ],
    );
    let asked = || CompactReason::Asked {
        focus: String::new(),
    };
    session.compact(&dynamic, asked(), &DenyAll).await;
    assert!(
        saved_texts(&session)
            .iter()
            .any(|m| m.contains("OLD-CONVERSATION-SUMMARY"))
    );

    session.clear().await.unwrap();
    assert!(saved_texts(&session).is_empty());
    let log = std::fs::read_to_string(
        session
            .dir
            .join("logs")
            .join(format!("{CONVERSATION_LOG}.jsonl")),
    )
    .unwrap();
    assert!(
        log.contains(&questions[0]),
        "the old messages stay in the log"
    );

    // The next conversation is summarized from scratch.
    let mut conversation = load(&session.store(), CONVERSATION_LOG).unwrap();
    assert!(summary_state(&conversation).summary.is_empty());
    for i in 0..6 {
        conversation.extend([
            Message::user(format!("fresh question {i}: {}", "ipsum ".repeat(200))),
            Message::assistant(format!("fresh answer {i}: {}", "dolor ".repeat(200))),
        ]);
    }
    save(&session.store(), CONVERSATION_LOG, &mut conversation).unwrap();
    session.compact(&dynamic, asked(), &DenyAll).await;
    assert_eq!(mock.request_count(), 2);
    let sent = format!("{:?}", mock.requests().last().unwrap());
    assert!(!sent.contains("OLD-CONVERSATION-SUMMARY"), "{sent}");
    assert!(!sent.contains("question number"), "{sent}");
}

#[test]
fn session_start_round_trips_with_and_without_env_keys() {
    let record = |env_keys: Vec<String>| Record::SessionStart {
        session_id: "s".into(),
        permission_mode: "manual".into(),
        workspace_roots: vec!["/w".into()],
        workspace_trust: "trusted".into(),
        git_remotes: Vec::new(),
        git_remote_names: None,
        env_keys,
        headless: false,
        project_executables: false,
        project_environment: None,
    };
    for keys in [vec![], vec!["HTTPS_PROXY".to_string(), "PATH".to_string()]] {
        let text = serde_json::to_string(&record(keys.clone())).unwrap();
        assert_eq!(text.contains("env_keys"), !keys.is_empty(), "{text}");
        assert_eq!(serde_json::from_str::<Record>(&text).unwrap(), record(keys));
    }
    let old = r#"{"kind":"session_start","session_id":"s","permission_mode":"manual","workspace_roots":["/w"],"workspace_trust":"trusted","git_remotes":[]}"#;
    assert_eq!(serde_json::from_str::<Record>(old).unwrap(), record(vec![]));
}

#[test]
fn session_start_round_trips_the_headless_and_project_executables_flags() {
    let record = |headless: bool, project_executables: bool| Record::SessionStart {
        session_id: "s".into(),
        permission_mode: "manual".into(),
        workspace_roots: vec!["/w".into()],
        workspace_trust: "untrusted".into(),
        git_remotes: Vec::new(),
        git_remote_names: None,
        env_keys: Vec::new(),
        headless,
        project_executables,
        project_environment: None,
    };
    for (headless, loaded) in [(false, false), (true, false), (true, true), (false, true)] {
        let text = serde_json::to_string(&record(headless, loaded)).unwrap();
        assert_eq!(text.contains("\"headless\""), headless, "{text}");
        assert_eq!(text.contains("project_executables"), loaded, "{text}");
        assert_eq!(
            serde_json::from_str::<Record>(&text).unwrap(),
            record(headless, loaded)
        );
    }
}

#[tokio::test]
async fn the_session_start_records_the_remotes_git_names_for_the_guardian() {
    use common::runtime::build;
    use fontaine_sdk::core::adjudication;
    use fontaine_sdk::core::config::PermissionMode::Manual;

    let w = World::new();
    common::git_init(&w.work);
    common::git(
        &w.work,
        &[
            "remote",
            "add",
            "origin",
            "https://user:token@example.com/org/repo.git",
        ],
    );
    let built = build(&w, Manual, Vec::new(), true);
    let facts = |runtime: &fontaine_sdk::core::agent::AgentRuntime| {
        adjudication::build(
            &runtime.state,
            fontaine_sdk::tools::gate::ROOT_AGENT,
            "shell",
            &serde_json::json!({"command": "ls"}),
            Vec::new(),
            None,
        )
        .session_facts
    };
    assert_eq!(
        facts(&built.runtime).git_remote_names,
        None,
        "nothing is claimed before the session start is recorded"
    );
    built.runtime.record_session_start().await;
    assert_eq!(
        facts(&built.runtime).git_remote_names,
        Some(vec!["origin https://example.com/org/repo.git".to_string()])
    );
}

#[tokio::test]
async fn the_guardian_is_told_the_env_names_and_never_the_values() {
    use common::runtime::build;
    use fontaine_sdk::core::adjudication;
    use fontaine_sdk::core::config::PermissionMode::Manual;
    use fontaine_sdk::guardian::Profile;
    use fontaine_sdk::guardian::prompt_builder::{system_prompt, user_message};

    let w = World::new();
    w.user_file(
        "[env]\nRUST_LOG = \"warn\"\nHTTPS_PROXY = \"http://user:s3cr3t-pa55@proxy:3128\"\n",
    );
    let built = build(&w, Manual, Vec::new(), true);
    built.runtime.record_session_start().await;
    let request = adjudication::build(
        &built.runtime.state,
        fontaine_sdk::tools::gate::ROOT_AGENT,
        "shell",
        &serde_json::json!({"command": "ls"}),
        Vec::new(),
        None,
    );
    assert_eq!(request.session_facts.env_keys, ["HTTPS_PROXY", "RUST_LOG"]);
    let message = user_message(&request);
    assert!(
        message.contains("subprocess_env_set_by_user: HTTPS_PROXY, RUST_LOG"),
        "{message}"
    );
    let ledger = std::fs::read_to_string(
        w.data
            .join("sessions")
            .join(&built.runtime.session.id)
            .join("ledger")
            .join("ledger.jsonl"),
    )
    .unwrap();
    assert!(ledger.contains("HTTPS_PROXY"));
    for sent in [
        ledger,
        message,
        system_prompt(Profile::Full, &request),
        serde_json::to_string(&request).unwrap(),
    ] {
        assert!(!sent.contains("s3cr3t-pa55"), "{sent}");
    }
}

#[tokio::test]
async fn a_corrupt_trust_store_is_reported_once_at_session_start() {
    use common::runtime::build_with_approver;
    use fontaine_sdk::core::config::PermissionMode::Manual;

    let w = World::new();
    // Off, so the web-search-unavailable warning does not join the one under test.
    w.user_file("[websearch]\nbackend = \"off\"\n");
    std::fs::write(w.data.join("trust.toml"), "trusted = [[[").unwrap();
    let approver = std::sync::Arc::new(Recording::default());
    let handle = fontaine_sdk::core::models::ModelHandle::new(
        fontaine_sdk::core::models::ModelRef::parse("test/mock").unwrap(),
        fontaine_sdk::core::config::AccountKind::named("openai-compatible"),
        rig_core::test_utils::MockCompletionModel::from_stream_turns(Vec::<
            Vec<rig_core::test_utils::MockStreamEvent>,
        >::new())
        .into(),
    );
    let models = fontaine_sdk::core::models::Models {
        main_chain: fontaine_sdk::core::model_roles::ModelChain::single(handle.reference.clone()),
        main: handle,
        main_listing: fontaine_sdk::core::models::Listing::default(),
        guardian: None,
        guardian_choice: fontaine_sdk::core::models::GuardianChoice::MainFallback,
        notices: Vec::new(),
    };
    let runtime = build_with_approver(
        &w,
        Manual,
        models,
        None,
        true,
        Default::default(),
        None,
        approver.clone(),
    );
    runtime.record_session_start().await;
    let warnings = approver.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("trust.toml"), "{warnings:?}");
}

mod afk_records {
    use super::*;
    use fontaine_sdk::core::afk_report::{AfkOutcome, AfkSource, build_latest};

    // Windows refuses a second handle on the ledger, so callers drop the session first.
    fn write_lines(ledger: std::path::PathBuf, lines: &[&str]) {
        let mut text = std::fs::read_to_string(&ledger).unwrap_or_default();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        std::fs::write(ledger, text).unwrap();
    }

    #[test]
    fn records_written_before_afk_existed_still_parse() {
        let world = World::new();
        let session = Session::create(&world.data, SESSION_ID).unwrap();
        let dir = session.dir.clone();
        let ledger = session.ledger.path().to_path_buf();
        drop(session);
        write_lines(
            ledger,
            &[
                r#"{"seq":0,"ts_ms":1,"kind":"action","tool":"read","agent":"root","paths":[],"created":[],"summary":"a"}"#,
                r#"{"seq":1,"ts_ms":2,"kind":"denial","tool":"shell","agent":"root","reason":"no","rule":"Git Destructive","summary":"s"}"#,
                r#"{"seq":2,"ts_ms":3,"kind":"goal","event":"paused","evaluations":2}"#,
            ],
        );
        let reopened = Ledger::open(&dir).unwrap();
        let entries = reopened.read().unwrap();
        assert_eq!(entries.len(), 3);
        assert!(matches!(
            &entries[1].record,
            Record::Denial { tier: None, digest: None, paths, .. } if paths.is_empty()
        ));
        assert!(matches!(
            &entries[2].record,
            Record::Goal { reason: None, .. }
        ));
        let view = reopened.view();
        assert_eq!(view.recap().denials, 1);
        assert_eq!(view.recap().last_denial.as_ref().unwrap().agent, "root");
    }

    #[test]
    fn an_unreviewed_stop_comes_back_on_open_and_a_review_clears_it() {
        let world = World::new();
        let session = Session::create(&world.data, SESSION_ID).unwrap();
        let ledger = &session.ledger;
        ledger
            .append(Record::Afk {
                on: true,
                source: AfkSource::Command,
                remote: None,
            })
            .unwrap();
        ledger
            .append(Record::AfkStop {
                value: 13.5,
                ceiling: 12.0,
                contributing: vec![4, 6],
            })
            .unwrap();
        let dir = session.dir.clone();
        drop(session);
        let reopened = Ledger::open(&dir).unwrap();
        let stopped = reopened.view().afk().stopped().cloned().expect("a stop");
        assert_eq!((stopped.value, stopped.contributing), (13.5, vec![4, 6]));
        // AFK itself is not restored: the stretch is closed on open.
        assert_eq!(reopened.view().afk().latest(), Some(AfkOutcome::Stopped));
        reopened.append(Record::AfkReviewed {}).unwrap();
        assert!(reopened.view().afk().stopped().is_none());
        drop(reopened);
        let again = Ledger::open(&dir).unwrap();
        assert!(again.view().afk().stopped().is_none());
    }

    #[test]
    fn a_context_clear_keeps_what_the_report_is_built_from() {
        let world = World::new();
        let session = Session::create(&world.data, SESSION_ID).unwrap();
        let ledger = &session.ledger;
        ledger
            .append(Record::Afk {
                on: true,
                source: AfkSource::Cli,
                remote: None,
            })
            .unwrap();
        ledger
            .append(Record::Action {
                tool: "read".into(),
                agent: "root".into(),
                paths: Vec::new(),
                created: Vec::new(),
                summary: "read a.txt".into(),
                tier: None,
                tool_use_id: None,
                digest: None,
            })
            .unwrap();
        ledger.append(Record::ContextCleared {}).unwrap();
        let report = build_latest(&ledger.read().unwrap(), 12.0, true).unwrap();
        assert_eq!(report.timeline.len(), 1);
        assert_eq!(report.counts.allowed, 1);
    }
}

fn add_tool_exchange(session: &Session, tool: &str, arguments: serde_json::Value, output: &str) {
    let mut conversation = load(&session.store(), CONVERSATION_LOG).unwrap();
    conversation.extend([
        Message::Assistant(AssistantMessage::new(vec![AssistantContent::tool_call(
            format!("call-{tool}"),
            ToolName::new(tool).unwrap(),
            arguments,
        )])),
        Message::tool_result(
            CallId::from_wire(format!("call-{tool}")),
            ToolName::new(tool).unwrap(),
            output,
        ),
    ]);
    save(&session.store(), CONVERSATION_LOG, &mut conversation).unwrap();
}

fn add_pairs(session: &Session, pairs: usize) {
    let mut conversation = load(&session.store(), CONVERSATION_LOG).unwrap();
    for i in 0..pairs {
        conversation.extend([
            Message::user(format!(
                "later question {i}: {}",
                "lorem ipsum ".repeat(100)
            )),
            Message::assistant(format!("later answer {i}: {}", "dolor sit ".repeat(100))),
        ]);
    }
    save(&session.store(), CONVERSATION_LOG, &mut conversation).unwrap();
}

/// A history with a spilled tool result and its cut marker, a command with its outcome, an
/// unread path, and a test followed by an edit.
fn evidence_history(session: &Session) {
    add_tool_exchange(
        session,
        "shell",
        serde_json::json!({"command": "cargo test -p demo"}),
        "test result: FAILED. 3 passed; 1 failed\n[output truncated: full output spilled to /tmp/spill-1.txt]",
    );
    add_tool_exchange(
        session,
        "edit",
        serde_json::json!({"path": "src/unread_after_test.rs"}),
        "edited src/unread_after_test.rs",
    );
    add_pairs(session, 4);
}

#[tokio::test]
async fn the_initial_summary_request_carries_the_evidence_rules_after_a_window_is_set() {
    let w = World::new();
    let (mut session, _) = session_with_history(&w, 2);
    evidence_history(&session);
    session.set_autocompact_window(Some(2_000));
    let (mock, dynamic) = model(
        Some(small_window_spec(100_000)),
        vec![MockTurn::text("SUMMARY-ONE")],
    );
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    let sent = format!("{:?}", mock.requests().last().unwrap());
    for fragment in [
        "Never copy credentials, even when preserving a command or a value.",
        "Unverified or stale",
        "[output truncated: full output spilled to /tmp/spill-1.txt]",
        "cargo test -p demo",
        "src/unread_after_test.rs",
    ] {
        assert!(sent.contains(fragment), "the request lacks `{fragment}`");
    }
}

#[tokio::test]
async fn the_update_summary_request_keeps_unverified_claims_unverified() {
    let w = World::new();
    let (mut session, _) = session_with_history(&w, 2);
    evidence_history(&session);
    session.set_autocompact_window(Some(2_000));
    let (_, first) = model(
        Some(small_window_spec(100_000)),
        vec![MockTurn::text("SUMMARY-ONE")],
    );
    let result = session
        .compact_if_needed(&first, CostBasis::Billed, &DenyAll)
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );

    add_tool_exchange(
        &session,
        "shell",
        serde_json::json!({"command": "cargo clippy"}),
        "clippy finished\n[output truncated: full output spilled to /tmp/spill-2.txt]",
    );
    add_pairs(&session, 6);
    let (mock, second) = model(
        Some(small_window_spec(100_000)),
        vec![MockTurn::text("SUMMARY-TWO")],
    );
    let result = session
        .compact_if_needed(&second, CostBasis::Billed, &DenyAll)
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    let sent = format!("{:?}", mock.requests().last().unwrap());
    for fragment in [
        "do not upgrade an unverified claim in the previous summary to a fact",
        "Never copy credentials, even when preserving a command or a value.",
        "SUMMARY-ONE",
        "[output truncated: full output spilled to /tmp/spill-2.txt]",
    ] {
        assert!(sent.contains(fragment), "the request lacks `{fragment}`");
    }
}

fn git_operation_records(ledger: &Ledger) -> Vec<Option<fontaine_sdk::guardian::GitOperationKind>> {
    ledger
        .read()
        .unwrap()
        .into_iter()
        .filter_map(|entry| match entry.record {
            Record::GitOperationAtStart { operation } => Some(operation),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_stopped_git_operation_is_recorded_once_at_start_and_a_resume_keeps_it() {
    use common::runtime::{build, build_resumed};
    use fontaine_sdk::core::config::PermissionMode::Manual;
    use fontaine_sdk::guardian::GitOperationKind;

    let w = World::new();
    common::git_init(&w.work);
    common::conflicted_rebase(&w.work);
    let built = build(&w, Manual, Vec::new(), false);
    built.runtime.record_session_start().await;
    let ledger = built.runtime.session.ledger.clone();
    assert_eq!(
        git_operation_records(&ledger),
        [Some(GitOperationKind::Rebase)]
    );
    assert_eq!(
        ledger.view().git_operation_at_start,
        Some(Some(GitOperationKind::Rebase))
    );
    drop(built);

    // The rebase ends before the session is continued. The continued session neither rescans nor
    // appends: what it opened with is what the ledger keeps saying.
    common::git(&w.work, &["rebase", "--abort"]);
    let session = Session::create(&w.data, "00000000-0000-4000-8000-0000000000bb").unwrap();
    session
        .ledger
        .append(Record::GitOperationAtStart {
            operation: Some(GitOperationKind::Rebase),
        })
        .unwrap();
    let handle = fontaine_sdk::core::models::ModelHandle::new(
        fontaine_sdk::core::models::ModelRef::parse("test/mock").unwrap(),
        fontaine_sdk::core::config::AccountKind::named("openai-compatible"),
        MockCompletionModel::from_stream_turns(
            Vec::<Vec<rig_core::test_utils::MockStreamEvent>>::new(),
        )
        .into(),
    );
    let models = fontaine_sdk::core::models::Models {
        main_chain: fontaine_sdk::core::model_roles::ModelChain::single(handle.reference.clone()),
        main: handle,
        main_listing: fontaine_sdk::core::models::Listing::default(),
        guardian: None,
        guardian_choice: fontaine_sdk::core::models::GuardianChoice::MainFallback,
        notices: Vec::new(),
    };
    let ledger = session.ledger.clone();
    let resumed = build_resumed(&w, Manual, models, session);
    resumed.record_session_start().await;
    assert_eq!(
        git_operation_records(&ledger),
        [Some(GitOperationKind::Rebase)]
    );
    assert_eq!(
        ledger.view().git_operation_at_start,
        Some(Some(GitOperationKind::Rebase))
    );
}

#[test]
fn a_ledger_without_the_start_record_says_nothing_about_when_an_operation_began() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::create(dir.path()).unwrap();
    assert_eq!(ledger.view().git_operation_at_start, None);
    ledger
        .append(Record::GitOperationAtStart { operation: None })
        .unwrap();
    assert_eq!(ledger.view().git_operation_at_start, Some(None));
}

fn usage_of(input: u64) -> Usage {
    Usage::new().input_tokens(input).output_tokens(1)
}

#[tokio::test]
async fn an_asked_compaction_keeps_only_the_newest_message_in_one_capped_call() {
    let w = World::new();
    let (mut session, _) = session_with_history(&w, 6);
    session.set_autocompact_window(Some(2_000));
    let (mock, dynamic) = model(
        Some(small_window_spec(100_000)),
        vec![MockTurn::text("ASKED-SUMMARY")],
    );
    let before = load(&session.store(), CONVERSATION_LOG).unwrap();
    let newest = format!("{:?}", before.messages().last().unwrap());
    let result = session
        .compact(
            &dynamic,
            CompactReason::Asked {
                focus: String::new(),
            },
            &DenyAll,
        )
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    assert_eq!(mock.request_count(), 1);
    let after = load(&session.store(), CONVERSATION_LOG).unwrap();
    assert_eq!(
        after.messages().len(),
        2,
        "one summary entry and the newest message"
    );
    assert!(format!("{:?}", after.messages()[0]).contains("ASKED-SUMMARY"));
    assert_eq!(format!("{:?}", after.messages()[1]), newest);
    // The summary cap (a quarter of the 2,000-token window) caps the reply.
    let most = mock.requests()[0].max_tokens.expect("a capped reply");
    assert!(most <= 500, "{most}");
}

#[tokio::test]
async fn a_threshold_compaction_keeps_a_tail_and_sums_a_split_turns_two_calls() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let (mock, dynamic) = model(
        Some(small_window_spec(1_000)),
        vec![
            MockTurn::text("HISTORY-SUMMARY").with_usage(usage_of(10)),
            MockTurn::text("PREFIX-SUMMARY").with_usage(usage_of(7)),
        ],
    );
    let before = load(&session.store(), CONVERSATION_LOG).unwrap();
    let last = format!("{:?}", before.messages().last().unwrap());
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    let CompactResult::Compacted {
        usage,
        calls,
        summary,
        ..
    } = result
    else {
        panic!("{result:?}");
    };
    assert_eq!(mock.request_count(), 2);
    assert_eq!(calls, 2, "a split turn counts both summarizing calls");
    assert_eq!(usage.unwrap().input_tokens, Some(17));
    assert!(summary.contains("HISTORY-SUMMARY") && summary.contains("PREFIX-SUMMARY"));
    let after = load(&session.store(), CONVERSATION_LOG).unwrap();
    assert!(
        after.messages().len() >= 2,
        "a tail stays after the summary"
    );
    assert_eq!(format!("{:?}", after.messages().last().unwrap()), last);
}

#[tokio::test]
async fn a_failing_second_call_of_a_split_turn_reports_the_first_calls_usage() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 8);
    let (mock, dynamic) = model(
        Some(small_window_spec(1_000)),
        vec![
            MockTurn::text("HISTORY-SUMMARY").with_usage(usage_of(10)),
            MockTurn::error("boom"),
        ],
    );
    let before = saved_texts(&session);
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    assert_eq!(mock.request_count(), 2);
    let CompactResult::Failed { usage, .. } = result else {
        panic!("{result:?}");
    };
    assert_eq!(
        usage.expect("the first call's usage").input_tokens,
        Some(10)
    );
    assert_eq!(saved_texts(&session), before);
}

#[tokio::test]
async fn a_32k_model_with_no_window_setting_keeps_at_most_a_quarter_of_its_input_limit() {
    let w = World::new();
    let (session, _) = session_with_history(&w, 60);
    let (_, dynamic) = model(
        Some(small_window_spec(32_000)),
        vec![MockTurn::text("SUMMARY-A"), MockTurn::text("SUMMARY-B")],
    );
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    let after = load(&session.store(), CONVERSATION_LOG).unwrap();
    let kept = rig_memory::estimate_tokens(&after.messages()[1..]);
    // A quarter of 32,000, and at most one message over where the walk back stopped.
    assert!(kept <= 8_000 + 700, "{kept}");
    assert!(kept > 0);
}

#[tokio::test]
async fn a_0_46_era_session_loads_is_labelled_and_compacts_again() {
    use fontaine_sdk::core::export::compaction_summaries;
    use rig_core::conversation::{Aside, Entry};
    let w = World::new();
    let session = Session::create(&w.data, SESSION_ID).unwrap();
    let mut conversation = load(&session.store(), CONVERSATION_LOG).unwrap();
    // An old summary: no 0.47 frame around its text, and a 0.46 compaction aside beside it.
    let old = conversation
        .push(Entry::new(Message::user("OLD-ERA-SUMMARY")).by(rig_memory::summary_author()));
    conversation.add_aside(Aside::new(
        "rig.compaction",
        rig_memory::summary_author(),
        serde_json::json!({"summary": "OLD-ERA-SUMMARY"}),
    ));
    for i in 0..8 {
        conversation.extend([
            Message::user(format!("question {i}: {}", "lorem ipsum ".repeat(100))),
            Message::assistant(format!("answer {i}: {}", "dolor sit ".repeat(100))),
        ]);
    }
    save(&session.store(), CONVERSATION_LOG, &mut conversation).unwrap();

    let loaded = load(&session.store(), CONVERSATION_LOG).unwrap();
    assert_eq!(compaction_summaries(&loaded), vec![old]);
    assert_eq!(summary_state(&loaded).summary, "OLD-ERA-SUMMARY");

    let (mock, dynamic) = model(
        Some(small_window_spec(1_000)),
        vec![MockTurn::text("NEW-SUMMARY"), MockTurn::text("NEW-PREFIX")],
    );
    let result = session
        .compact_if_needed(&dynamic, CostBasis::Billed, &DenyAll)
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    let sent = format!("{:?}", mock.requests()[0]);
    assert!(
        sent.contains("OLD-ERA-SUMMARY"),
        "the update builds on the old summary"
    );
    assert!(saved_texts(&session)[0].contains("NEW-SUMMARY"));
}
