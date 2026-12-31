//! Typing to a subagent after it ended: the same conversation continues in another run, the
//! ledger records the resume before the words, and a kill, a spent budget or a full tree refuse.

#[path = "core_common/mod.rs"]
mod common;

use std::time::Duration;

use common::World;
use common::runtime::{Built, build, build_keyed};
use fontaine_sdk::agents::mode::Ladder;
use fontaine_sdk::agents::runner::ChildStatus;
use fontaine_sdk::core::agent::{Delivered, MessageRefusal};
use fontaine_sdk::core::config::PermissionMode::{Auto, Manual};
use fontaine_sdk::core::gate::{AgentEventSink, AgentViewEvent};
use fontaine_sdk::core::models::CostBasis;
use fontaine_sdk::core::tier::Tier;
use fontaine_sdk::core::turn::{Flow, SessionEvent, TurnOutcome, TurnParams, run_turn};
use fontaine_sdk::tools::gate::ROOT_AGENT;
use rig_core::completion::Usage;
use rig_core::test_utils::{MockStreamEvent, mock_final};
use serde_json::json;

fn usage() -> Usage {
    let mut usage = Usage::new();
    usage.input_tokens = Some(100);
    usage.output_tokens = Some(50);
    usage
}

fn text(words: &str) -> Vec<MockStreamEvent> {
    vec![
        MockStreamEvent::Text(words.to_string()),
        MockStreamEvent::FinalResponse(mock_final(usage())),
    ]
}

fn spawn_call() -> Vec<MockStreamEvent> {
    vec![
        MockStreamEvent::ToolCall {
            id: "call-agent".into(),
            name: "agent".into(),
            arguments: json!({"agent_type": "worker", "prompt": "dig into it"}),
            call_id: None,
        },
        MockStreamEvent::FinalResponse(mock_final(usage())),
    ]
}

/// A world that lets the main conversation start subagents unasked.
fn world(extra: &str) -> World {
    let w = World::new();
    w.user_file(&format!("[permissions]\nallow = [\"agent\"]\n{extra}"));
    w
}

/// What the tests with a child get: the runtime with its main conversation, and the model the
/// child talks to.
struct OneChild {
    built: Built,
    child: rig_core::test_utils::MockCompletionModel,
}

/// Runs the root turn that starts a child, then waits for the child to answer "child answer".
/// The child's report waits in the root's inbox.
async fn with_one_child(w: &World, later: Vec<Vec<MockStreamEvent>>) -> OneChild {
    with_one_child_seen(w, later, None).await
}

/// [`with_one_child`], with the sink the child's events go to installed first.
async fn with_one_child_seen(
    w: &World,
    later: Vec<Vec<MockStreamEvent>>,
    sink: Option<AgentEventSink>,
) -> OneChild {
    let mut child_turns = vec![text("child answer")];
    child_turns.extend(later);
    let (built, child) = build_keyed(
        w,
        Manual,
        "dig into it",
        vec![spawn_call(), text("root done")],
        child_turns,
    );
    if let Some(sink) = sink {
        built.runtime.state.set_agent_event_sink(sink);
    }
    built.runtime.begin_turn("start it", false);
    let outcome = run_turn(
        TurnParams {
            served: Default::default(),
            can_fall_through: false,
            agent: &built.runtime.agent,
            state: &built.runtime.state,
            prompt: "start it".to_string(),
            attachments: Vec::new(),
            modalities: rig_core::catalog::Modalities::default(),
            max_turns: Some(5),
            cost: CostBasis::Billed,
            model: "scripted".to_string(),
            provider: "mock".to_string(),
            native_search: false,
            deferral: None,
            generation_options: None,
            max_tokens: None,
        },
        &mut |_| Flow::Continue,
    )
    .await;
    assert!(matches!(outcome, TurnOutcome::Answer(_)), "{outcome:?}");
    until_ended(&built, "agent-1").await;
    OneChild { built, child }
}

async fn until_ended(built: &Built, id: &str) {
    let tree = built.runtime.state.agents();
    for _ in 0..500 {
        if !tree.is_running(id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{id} never ended");
}

#[tokio::test]
async fn a_done_child_resumed_with_text_continues_its_conversation_and_reports_to_the_root() {
    let w = world("");
    let OneChild { built, child } = with_one_child(&w, vec![text("resumed answer")]).await;
    let tree = built.runtime.state.agents().clone();
    assert_eq!(tree.status_of("agent-1"), Some(ChildStatus::Done));
    let spent = tree.spend_of("agent-1").tokens();
    assert!(spent > 0);
    // The first run's report waits for the root.
    let first = tree.take_notifications(ROOT_AGENT);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].text.contains("child answer"), "{first:?}");

    let delivered = built
        .runtime
        .message_agent("agent-1", "and the words".into())
        .unwrap();
    assert_eq!(delivered, Delivered::Resumed);
    assert_eq!(tree.status_of("agent-1"), Some(ChildStatus::Running));
    until_ended(&built, "agent-1").await;

    // The scripted model saw the earlier turns of that conversation with the new words.
    let last = format!("{:?}", child.requests().last().unwrap());
    assert!(last.contains("dig into it"), "{last}");
    assert!(last.contains("child answer"), "{last}");
    assert!(last.contains("and the words"), "{last}");
    // Spend accumulates against the same cap.
    assert!(tree.spend_of("agent-1").tokens() > spent);
    // The second run's report reaches the root as a notification.
    assert!(tree.has_notifications(ROOT_AGENT));
    let notes = tree.take_notifications(ROOT_AGENT);
    assert!(notes[0].text.contains("resumed answer"), "{notes:?}");

    // Resumed first, then the words, the latter intent for that agent alone.
    let records = built.runtime.session.ledger.read().unwrap();
    let kinds: Vec<String> = records
        .iter()
        .filter_map(|entry| match &entry.record {
            fontaine_sdk::core::ledger::Record::Agent { event, .. } if event == "resumed" => {
                Some("resumed".to_string())
            }
            fontaine_sdk::core::ledger::Record::UserMessage {
                text,
                agent: Some(agent),
                ..
            } => Some(format!("{agent}: {text}")),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["resumed", "agent-1: and the words"]);
    assert!(
        built
            .runtime
            .session
            .ledger
            .view()
            .user_messages
            .iter()
            .all(|m| m != "and the words")
    );
}

#[tokio::test]
async fn a_killed_or_budget_spent_child_cannot_be_resumed() {
    let w = world("\n[agents]\nsubagent_token_budget = 1000\n");
    let built = build(&w, Manual, vec![], false);
    let tree = built.runtime.state.agents().clone();

    let killed = tree
        .reserve(ROOT_AGENT, "worker", "m", vec![], Ladder::Manual)
        .unwrap();
    assert!(tree.kill(&killed));
    assert_eq!(
        built.runtime.message_agent(&killed, "hello".into()),
        Err(MessageRefusal::Ended(ChildStatus::Killed))
    );

    let spent = tree
        .reserve(ROOT_AGENT, "worker", "m", vec![], Ladder::Manual)
        .unwrap();
    tree.finish(
        &spent,
        fontaine_sdk::agents::runner::ChildReport {
            status: ChildStatus::Done,
            text: "done".into(),
            closing: None,
            reason: None,
        },
    );
    tree.debit(
        &spent,
        &fontaine_sdk::agents::budget::Spend {
            input_tokens: 5000,
            ..Default::default()
        },
    );
    // Done, but its budget is spent: whatever the status says.
    assert_eq!(
        built.runtime.message_agent(&spent, "hello".into()),
        Err(MessageRefusal::BudgetSpent)
    );
    assert_eq!(
        built.runtime.message_agent("agent-99", "hello".into()),
        Err(MessageRefusal::Unknown)
    );
    assert!(
        MessageRefusal::Ended(ChildStatus::Killed)
            .notice("agent-3")
            .contains("agent-3 was killed; it cannot be resumed")
    );
}

#[tokio::test]
async fn a_resume_at_the_parallel_limit_is_refused_with_a_human_notice() {
    let w = world("\n[agents]\nmax_parallel = 1\n");
    let OneChild { built, .. } = with_one_child(&w, vec![]).await;
    let tree = built.runtime.state.agents().clone();
    // Another agent holds the only place.
    tree.reserve(ROOT_AGENT, "worker", "m", vec![], Ladder::Manual)
        .unwrap();
    let refusal = built
        .runtime
        .message_agent("agent-1", "more".into())
        .unwrap_err();
    assert!(matches!(refusal, MessageRefusal::Limit(_)), "{refusal:?}");
    assert!(refusal.notice("agent-1").contains("max_parallel = 1"));
    assert_eq!(tree.status_of("agent-1"), Some(ChildStatus::Done));
}

#[tokio::test]
async fn a_message_for_a_running_child_is_queued_not_resumed() {
    let w = world("");
    let built = build(&w, Manual, vec![], false);
    let tree = built.runtime.state.agents().clone();
    let running = tree
        .reserve(ROOT_AGENT, "worker", "m", vec![], Ladder::Manual)
        .unwrap();
    assert_eq!(
        built.runtime.message_agent(&running, "heads up".into()),
        Ok(Delivered::Queued)
    );
    assert_eq!(built.runtime.steering.queued_for(&running), ["heads up"]);
    // Nothing is in the ledger until the model reads it.
    assert!(
        built
            .runtime
            .session
            .ledger
            .view()
            .agent_messages
            .is_empty()
    );
}

#[tokio::test]
async fn clear_conversation_prunes_ended_children_from_the_tree() {
    let w = world("");
    let OneChild { built, .. } = with_one_child(&w, vec![]).await;
    let tree = built.runtime.state.agents().clone();
    assert_eq!(tree.status_of("agent-1"), Some(ChildStatus::Done));
    assert_eq!(tree.rows().len(), 1);

    // Its report is still waiting, so the clear is refused and nothing is pruned.
    assert!(matches!(
        built.runtime.clear_conversation().await,
        Err(fontaine_sdk::core::session::ClearError::SubagentsRunning)
    ));
    assert_eq!(tree.rows().len(), 1);

    // Once the report is read, the clear empties the conversation and the tree with it.
    tree.take_notifications(ROOT_AGENT);
    built.runtime.clear_conversation().await.unwrap();
    assert!(tree.rows().is_empty());
    // The id counter and the taken names were not reset: nothing the cleared
    // session used is minted again.
    let id = tree
        .reserve(ROOT_AGENT, "worker", "m", vec![], Ladder::Manual)
        .unwrap();
    assert_eq!(id, "agent-2");
    assert_eq!(tree.name_of(&id), "worker-2");
}

#[tokio::test]
async fn a_childs_prompt_and_events_reach_the_sink_under_its_id() {
    let w = world("");
    let (sink, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let OneChild { built, .. } =
        with_one_child_seen(&w, vec![text("resumed answer")], Some(sink)).await;
    let mut events = Vec::new();
    while let Ok(item) = seen.try_recv() {
        events.push(item);
    }
    assert!(
        events.iter().all(|(agent, _)| agent == "agent-1"),
        "{events:?}"
    );
    // The view opens on the task as the parent wrote it.
    assert!(matches!(
        &events[0].1,
        AgentViewEvent::Prompt(task) if task == "dig into it"
    ));
    assert!(events.iter().any(|(_, event)| matches!(
        event,
        AgentViewEvent::Event(SessionEvent::Assistant(reply)) if reply == "child answer"
    )));

    // A resume opens its own prompt: the words the human typed.
    built
        .runtime
        .message_agent("agent-1", "and the words".into())
        .unwrap();
    until_ended(&built, "agent-1").await;
    let mut later = Vec::new();
    while let Ok(item) = seen.try_recv() {
        later.push(item);
    }
    assert!(matches!(
        &later[0].1,
        AgentViewEvent::Prompt(task) if task == "and the words"
    ));
    assert!(later.iter().any(|(_, event)| matches!(
        event,
        AgentViewEvent::Event(SessionEvent::Assistant(reply)) if reply == "resumed answer"
    )));
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

async fn recorded_effort(extra: &str) -> Option<fontaine_sdk::core::effort::Effort> {
    let w = world(extra);
    let OneChild { built, .. } = with_one_child(&w, vec![]).await;
    let rows = built.runtime.state.agents().rows();
    rows.iter().find(|r| r.id == "agent-1").unwrap().effort
}

#[tokio::test]
async fn a_child_records_the_effort_it_was_assembled_with() {
    use fontaine_sdk::core::effort::Effort;

    assert_eq!(
        recorded_effort("[model]\neffort = \"low\"\n[agents.types.worker]\neffort = \"max\"\n")
            .await,
        Some(Effort::Max),
        "the type's own level wins"
    );
    assert_eq!(
        recorded_effort("[model]\neffort = \"low\"\n").await,
        Some(Effort::Low),
        "a type without one takes the session's"
    );
    assert_eq!(recorded_effort("").await, None);
}

#[tokio::test]
async fn a_resumed_session_brings_back_a_done_agent_idle_and_wakes_it_from_its_log() {
    use common::runtime::build_keyed_with;
    use fontaine_sdk::core::session::Session;

    let w = world("");
    let OneChild { built, .. } = with_one_child(&w, vec![]).await;
    let session_id = built.runtime.session.id.clone();
    let recorded = built.runtime.session.ledger.view().agents[0].model.clone();
    assert!(recorded.is_some(), "the spawn record carries the model");
    drop(built);
    // A real restart has no first process holding the session's files open.
    let restarted = tempfile::tempdir().unwrap();
    copy_tree(&w.data, restarted.path());
    let session = Session::open(restarted.path(), &session_id).unwrap();
    let (built, child) = build_keyed_with(
        &w,
        Manual,
        "dig into it",
        vec![
            vec![
                MockStreamEvent::ToolCall {
                    id: "call-send".into(),
                    name: "send_message".into(),
                    arguments: json!({"to": "worker-1", "message": "welcome back"}),
                    call_id: None,
                },
                MockStreamEvent::FinalResponse(mock_final(usage())),
            ],
            text("sent"),
        ],
        vec![text("back again")],
        Some(session),
        true,
    );
    let tree = built.runtime.state.agents().clone();
    assert!(
        tree.is_idle("agent-1"),
        "rebuilt idle, with no conversation opened yet"
    );
    assert!(tree.handle_of("agent-1").is_none());
    assert_eq!(tree.model_of("agent-1"), recorded);

    built.runtime.begin_turn("wake it", false);
    let outcome = run_turn(
        TurnParams {
            served: Default::default(),
            can_fall_through: false,
            agent: &built.runtime.agent,
            state: &built.runtime.state,
            prompt: "wake it".to_string(),
            attachments: Vec::new(),
            modalities: rig_core::catalog::Modalities::default(),
            max_turns: Some(5),
            cost: CostBasis::Billed,
            model: "scripted".to_string(),
            provider: "mock".to_string(),
            native_search: false,
            deferral: None,
            generation_options: None,
            max_tokens: None,
        },
        &mut |_| Flow::Continue,
    )
    .await;
    assert!(matches!(outcome, TurnOutcome::Answer(_)), "{outcome:?}");
    for _ in 0..500 {
        if child.requests().len() == 1 && tree.is_idle("agent-1") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The request holds the earlier history from the per-agent log and the sender-marked message.
    let last = format!("{:?}", child.requests().last().unwrap());
    assert!(last.contains("dig into it"), "{last}");
    assert!(last.contains("child answer"), "{last}");
    assert!(last.contains("welcome back"), "{last}");
    assert!(tree.handle_of("agent-1").is_some());
    // A peer's message is never the user's intent for the guardian.
    assert!(
        built
            .runtime
            .session
            .ledger
            .view()
            .user_messages
            .iter()
            .all(|m| !m.contains("welcome back"))
    );
}

#[tokio::test]
async fn an_agent_that_was_retired_or_failed_is_not_brought_back() {
    use common::runtime::build_keyed_with;
    use fontaine_sdk::core::session::Session;

    let w = world("");
    let OneChild { built, .. } = with_one_child(&w, vec![]).await;
    built
        .runtime
        .retire_idle_agents("test", fontaine_sdk::agents::spawn::Remind::Yes);
    let session_id = built.runtime.session.id.clone();
    drop(built);
    let restarted = tempfile::tempdir().unwrap();
    copy_tree(&w.data, restarted.path());
    let session = Session::open(restarted.path(), &session_id).unwrap();
    let (built, _) = build_keyed_with(
        &w,
        Manual,
        "dig into it",
        vec![],
        vec![],
        Some(session),
        true,
    );
    assert!(built.runtime.state.agents().rows().is_empty());
}

#[tokio::test]
async fn a_resumed_agent_whose_log_is_missing_ends_failed_and_releases_its_tasks() {
    use common::runtime::build_keyed_with;
    use fontaine_sdk::core::session::Session;

    let w = world("");
    let OneChild { built, .. } = with_one_child(&w, vec![]).await;
    let session_id = built.runtime.session.id.clone();
    drop(built);
    let restarted = tempfile::tempdir().unwrap();
    copy_tree(&w.data, restarted.path());
    let session = Session::open(restarted.path(), &session_id).unwrap();
    std::fs::remove_file(session.dir.join("logs").join("agent-1.jsonl")).unwrap();
    let (built, _) = build_keyed_with(
        &w,
        Manual,
        "dig into it",
        vec![],
        vec![],
        Some(session),
        true,
    );
    let tree = built.runtime.state.agents().clone();
    assert!(tree.is_idle("agent-1"));
    let board = tree
        .teams()
        .expect("teams are wired")
        .boards
        .get(ROOT_AGENT)
        .expect("main has a board");
    let task = board.create(ROOT_AGENT, "dig", "", &[]).unwrap();
    board.claim("agent-1", &task.id).unwrap();

    built
        .runtime
        .message_agent("agent-1", "are you there".to_string())
        .unwrap();
    for _ in 0..500 {
        if tree.status_of("agent-1") == Some(ChildStatus::Failed) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(tree.status_of("agent-1"), Some(ChildStatus::Failed));
    let reason = tree.report_of("agent-1").unwrap().reason.unwrap();
    assert!(reason.contains("agent-1.jsonl is missing"), "{reason}");
    assert!(!board.list().iter().any(|t| t.owner.is_some()));
}

#[tokio::test]
async fn clear_conversation_is_refused_while_an_idle_subagent_holds_mail() {
    let w = world("");
    let OneChild { built, .. } = with_one_child(&w, vec![]).await;
    let tree = built.runtime.state.agents().clone();
    tree.take_notifications(ROOT_AGENT);
    tree.notify_report("agent-1", ROOT_AGENT, "unread".to_string());
    assert!(matches!(
        built.runtime.clear_conversation().await,
        Err(fontaine_sdk::core::session::ClearError::SubagentsRunning)
    ));
    assert_eq!(tree.rows().len(), 1);
}

fn handback_turn(closing: Option<&str>, report: &str) -> Vec<MockStreamEvent> {
    let mut turn = Vec::new();
    if let Some(closing) = closing {
        turn.push(MockStreamEvent::Text(closing.to_string()));
    }
    turn.push(MockStreamEvent::ToolCall {
        id: "call-handback".into(),
        name: "subagent_handback".into(),
        arguments: json!({"message": report}),
        call_id: None,
    });
    turn.push(MockStreamEvent::FinalResponse(mock_final(usage())));
    turn
}

async fn run_root_turn(built: &Built, prompt: &str) {
    built.runtime.begin_turn(prompt, false);
    let outcome = run_turn(
        TurnParams {
            served: Default::default(),
            can_fall_through: false,
            agent: &built.runtime.agent,
            state: &built.runtime.state,
            prompt: prompt.to_string(),
            attachments: Vec::new(),
            modalities: rig_core::catalog::Modalities::default(),
            max_turns: Some(5),
            cost: CostBasis::Billed,
            model: "scripted".to_string(),
            provider: "mock".to_string(),
            native_search: false,
            deferral: None,
            generation_options: None,
            max_tokens: None,
        },
        &mut |_| Flow::Continue,
    )
    .await;
    assert!(matches!(outcome, TurnOutcome::Answer(_)), "{outcome:?}");
}

fn advertised(request: &rig_core::completion::CompletionRequest) -> Vec<String> {
    request
        .tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect()
}

#[tokio::test]
async fn an_auto_child_hands_its_report_back_and_the_run_ends_at_the_call() {
    let w = world("");
    let (built, child) = build_keyed(
        &w,
        Auto,
        "dig into it",
        vec![spawn_call(), text("root done")],
        vec![
            handback_turn(Some("closing line"), "the full report"),
            text("must not run"),
        ],
    );
    run_root_turn(&built, "start it").await;
    until_ended(&built, "agent-1").await;

    // The parent reads the handed-back report, not the child's closing line.
    let notes = built.runtime.state.agents().take_notifications(ROOT_AGENT);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].text.contains("the full report"), "{notes:?}");
    assert!(!notes[0].text.contains("closing line"), "{notes:?}");

    // The run ended at the call: only the one model request was made.
    assert_eq!(child.requests().len(), 1);
    let child_tools = advertised(&child.requests()[0]);
    assert!(
        child_tools.iter().any(|tool| tool == "subagent_handback"),
        "{child_tools:?}"
    );
    let root_tools = advertised(&built.main.requests()[0]);
    assert!(
        !root_tools.iter().any(|tool| tool == "subagent_handback"),
        "{root_tools:?}"
    );
    // The call ran at the coordination tier under the child's id.
    let audit = built.runtime.session.audit.read().unwrap();
    let record = audit
        .iter()
        .rev()
        .find(|record| record.tool == "subagent_handback")
        .expect("the handback call is audited");
    assert_eq!(record.tier, Tier::Coordination);
    assert_eq!(record.agent_id, "agent-1");
    assert_eq!(record.tool_use_id.as_deref(), Some("call-handback"));
}

#[tokio::test]
async fn a_manual_child_never_gets_the_handback_tool_and_reports_its_final_text() {
    let w = world("");
    let (built, child) = build_keyed(
        &w,
        Manual,
        "dig into it",
        vec![spawn_call(), text("root done")],
        vec![text("child answer")],
    );
    run_root_turn(&built, "start it").await;
    until_ended(&built, "agent-1").await;
    let notes = built.runtime.state.agents().take_notifications(ROOT_AGENT);
    assert!(notes[0].text.contains("child answer"), "{notes:?}");
    let child_tools = advertised(&child.requests()[0]);
    assert!(
        !child_tools.iter().any(|tool| tool == "subagent_handback"),
        "{child_tools:?}"
    );
    assert!(
        !built
            .runtime
            .tool_names()
            .iter()
            .any(|tool| tool == "subagent_handback"),
        "the root never lists the handback tool"
    );
}

#[tokio::test]
async fn a_child_resumed_after_handing_back_starts_from_its_previous_settled_run() {
    let w = world("");
    let (built, child) = build_keyed(
        &w,
        Auto,
        "dig into it",
        vec![spawn_call(), text("root done")],
        vec![
            text("child answer"),
            handback_turn(Some("closing line"), "handback report"),
            text("third answer"),
        ],
    );
    run_root_turn(&built, "start it").await;
    until_ended(&built, "agent-1").await;

    // The handback run is not persisted, so the next run sees the settled one before it.
    built
        .runtime
        .message_agent("agent-1", "second round".into())
        .unwrap();
    until_ended(&built, "agent-1").await;
    assert_eq!(child.requests().len(), 2);
    built
        .runtime
        .message_agent("agent-1", "and the words".into())
        .unwrap();
    until_ended(&built, "agent-1").await;
    assert_eq!(child.requests().len(), 3);
    let last = format!("{:?}", child.requests().last().unwrap());
    assert!(last.contains("dig into it"), "{last}");
    assert!(last.contains("child answer"), "{last}");
    assert!(last.contains("and the words"), "{last}");
    assert!(!last.contains("second round"), "{last}");
    assert!(!last.contains("closing line"), "{last}");
    assert!(!last.contains("handback report"), "{last}");
}
