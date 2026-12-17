//! The guardian's request is scoped to the calling agent: its intent stops at its spawn, later
//! root words only restrict, and its history lists hold its own actions and its lineage's denials.

#[path = "core_common/mod.rs"]
mod common;

use common::World;
use common::runtime::{self, Built};
use fontaine_sdk::core::config::PermissionMode::Manual;
use fontaine_sdk::core::ledger::{MessageOrigin, Record};
use fontaine_sdk::guardian::prompt_builder::user_message;
use fontaine_sdk::guardian::{
    AdjudicationRequest, LATER_USER_MESSAGES_CHARS, Profile, RECENT_USER_MESSAGES,
};
use fontaine_sdk::tools::gate::ROOT_AGENT;
use serde_json::json;

fn built() -> Built {
    runtime::build(&World::new(), Manual, Vec::new(), false)
}

fn say(built: &Built, text: &str, origin: MessageOrigin, agent: Option<&str>) {
    built.runtime.state.append(Record::UserMessage {
        remote: None,
        origin,
        text: text.into(),
        attachments: Vec::new(),
        agent: agent.map(str::to_string),
    });
}

fn spawn(built: &Built, agent: &str, parent: &str, task: &str) {
    built.runtime.state.append(Record::Agent {
        event: "spawned".into(),
        agent: agent.into(),
        parent: Some(parent.into()),
        detail: Some("worker".into()),
        name: None,
        model: None,
        task: Some(task.into()),
    });
}

fn act(built: &Built, agent: &str, summary: &str) {
    act_with(built, agent, summary, false);
}

fn act_with(built: &Built, agent: &str, summary: &str, remote_config: bool) {
    built.runtime.state.append(Record::Action {
        tool: "shell".into(),
        agent: agent.into(),
        paths: Vec::new(),
        created: Vec::new(),
        summary: summary.into(),
        tier: None,
        tool_use_id: None,
        digest: None,
        remote_config,
    });
}

fn deny(built: &Built, agent: &str, summary: &str) {
    built.runtime.state.append(Record::Denial {
        tool: "shell".into(),
        agent: agent.into(),
        reason: "r".into(),
        rule: Some("Git Destructive".into()),
        summary: summary.into(),
        tier: None,
        tool_use_id: None,
        digest: None,
        paths: Vec::new(),
        converted: None,
        fail_closed: None,
        explanation: None,
        remote: None,
    });
}

fn request(built: &Built, caller: &str) -> AdjudicationRequest {
    fontaine_sdk::core::adjudication::build(
        &built.runtime.state,
        caller,
        "shell",
        &json!({ "command": "git push origin x" }),
        Vec::new(),
        None,
    )
}

fn own_actions(request: &AdjudicationRequest) -> Vec<&str> {
    request
        .session_facts
        .actions_taken
        .iter()
        .map(|a| a.summary.as_str())
        .collect()
}

fn denial_summaries(request: &AdjudicationRequest) -> Vec<&str> {
    request
        .prior_denials
        .iter()
        .map(|d| d.summary.as_str())
        .collect()
}

#[tokio::test]
async fn a_subagent_carries_only_its_own_actions_and_the_root_none_of_its_children() {
    let built = built();
    say(&built, "ship it", MessageOrigin::Prompt, None);
    spawn(&built, "agent-1", ROOT_AGENT, "one");
    spawn(&built, "agent-2", ROOT_AGENT, "two");
    act(&built, ROOT_AGENT, "root step");
    act(&built, "agent-1", "gh pr checks 975");
    act(&built, "agent-2", "cargo test");
    act(&built, "agent-1", "git status");
    let one = request(&built, "agent-1");
    assert_eq!(own_actions(&one), ["gh pr checks 975", "git status"]);
    assert_eq!(own_actions(&request(&built, "agent-2")), ["cargo test"]);
    assert_eq!(own_actions(&request(&built, ROOT_AGENT)), ["root step"]);
    // The screen's own view keeps every agent's last actions.
    let history = one.screen_history.expect("a session request sets it");
    assert_eq!(history.actions_taken.len(), 4);
}

#[tokio::test]
async fn root_words_typed_after_a_spawn_are_later_messages_and_never_intent() {
    let built = built();
    say(&built, "run the batch", MessageOrigin::Prompt, None);
    spawn(&built, "agent-1", ROOT_AGENT, "ship 944");
    say(&built, "relax the memory rule", MessageOrigin::Prompt, None);
    say(&built, "stop pushing", MessageOrigin::Prompt, None);
    let child = request(&built, "agent-1");
    assert_eq!(child.task_intent, "run the batch");
    assert_eq!(child.recent_user_messages, ["run the batch"]);
    assert_eq!(
        child.later_user_messages,
        ["relax the memory rule", "stop pushing"]
    );
    assert_eq!(child.agent_message_before_reply, None);
    // The screen and the minimal profile read today's whole intent.
    let screen = child.screen_intent.as_ref().expect("later words exist");
    assert_eq!(
        screen.recent_user_messages,
        ["run the batch", "relax the memory rule", "stop pushing"]
    );
    let whole = child.whole_intent.as_ref().expect("later words exist");
    assert_eq!(whole.task_intent, screen.task_intent);
    let root = request(&built, ROOT_AGENT);
    assert_eq!(root.recent_user_messages.len(), 3);
    assert!(root.later_user_messages.is_empty() && root.whole_intent.is_none());
    assert!(root.screen_intent.is_none());
    let rendered = user_message(&child);
    assert!(rendered.contains("source=\"user\" kind=\"later_user_messages\""));
    let minimal = Profile::Minimal.shape(&child);
    assert_eq!(minimal.recent_user_messages.len(), 3);
    assert!(minimal.later_user_messages.is_empty());
}

#[tokio::test]
async fn the_reply_a_root_message_answered_before_the_spawn_stays_credited() {
    let built = built();
    say(&built, "rebase it", MessageOrigin::Prompt, None);
    built.runtime.state.append(Record::AgentReply {
        text: "Shall I force-push?".into(),
    });
    say(&built, "yes", MessageOrigin::Prompt, None);
    spawn(&built, "agent-1", ROOT_AGENT, "push");
    built.runtime.state.append(Record::AgentReply {
        text: "Spawned.".into(),
    });
    say(&built, "yes do it", MessageOrigin::Prompt, None);
    assert_eq!(
        request(&built, "agent-1")
            .agent_message_before_reply
            .as_deref(),
        Some("Shall I force-push?")
    );
    assert_eq!(
        request(&built, ROOT_AGENT)
            .agent_message_before_reply
            .as_deref(),
        Some("Spawned.")
    );
}

#[tokio::test]
async fn a_caller_with_no_spawn_record_gets_the_whole_intent_and_no_later_block() {
    let built = built();
    say(&built, "one", MessageOrigin::Prompt, None);
    say(&built, "two", MessageOrigin::Prompt, None);
    let request = request(&built, "agent-9");
    assert_eq!(request.recent_user_messages, ["one", "two"]);
    assert!(request.later_user_messages.is_empty() && request.whole_intent.is_none());
}

#[tokio::test]
async fn a_subagents_own_dialog_answer_after_its_spawn_is_a_later_message() {
    let built = built();
    say(&built, "go", MessageOrigin::Prompt, None);
    spawn(&built, "agent-1", ROOT_AGENT, "task");
    say(
        &built,
        "Answered the agent's question",
        MessageOrigin::Dialog,
        None,
    );
    let request = request(&built, "agent-1");
    assert_eq!(request.recent_user_messages, ["go"]);
    assert_eq!(
        request.later_user_messages,
        ["Answered the agent's question"]
    );
    let screen = request.screen_intent.expect("later words exist");
    assert_eq!(screen.recent_user_messages, ["go"]);
}

#[tokio::test]
async fn a_steer_typed_to_the_child_after_the_spawn_stays_intent_and_screen_order_is_kept() {
    let built = built();
    say(&built, "go", MessageOrigin::Prompt, None);
    spawn(&built, "agent-1", ROOT_AGENT, "task");
    say(&built, "later root", MessageOrigin::Prompt, None);
    say(&built, "steer", MessageOrigin::Other, Some("agent-1"));
    let request = request(&built, "agent-1");
    assert_eq!(request.recent_user_messages, ["go", "steer"]);
    assert_eq!(request.later_user_messages, ["later root"]);
    assert_eq!(
        request
            .screen_intent
            .expect("later words exist")
            .recent_user_messages,
        ["go", "later root", "steer"]
    );
}

#[tokio::test]
async fn the_later_block_keeps_the_recent_window_whole_and_budgets_older_messages() {
    let built = built();
    say(&built, "go", MessageOrigin::Prompt, None);
    spawn(&built, "agent-1", ROOT_AGENT, "task");
    let big = "x".repeat(LATER_USER_MESSAGES_CHARS - 5);
    say(&built, "dropped old", MessageOrigin::Prompt, None);
    say(&built, &big, MessageOrigin::Prompt, None);
    for i in 0..RECENT_USER_MESSAGES {
        say(&built, &format!("recent{i}"), MessageOrigin::Prompt, None);
    }
    let later = request(&built, "agent-1").later_user_messages;
    assert_eq!(later.len(), RECENT_USER_MESSAGES + 1);
    assert_eq!(later[0], big);
    assert_eq!(later.last().map(String::as_str), Some("recent4"));
    assert!(!later.contains(&"dropped old".to_string()));
}

#[tokio::test]
async fn denials_follow_the_callers_lineage_and_the_screen_keeps_the_whole_session() {
    let built = built();
    say(&built, "go", MessageOrigin::Prompt, None);
    deny(&built, ROOT_AGENT, "root before spawn");
    spawn(&built, "agent-1", ROOT_AGENT, "one");
    spawn(&built, "agent-2", ROOT_AGENT, "two");
    deny(&built, "agent-2", "sibling");
    deny(&built, ROOT_AGENT, "root after spawn");
    deny(&built, "agent-1", "own");
    let one = request(&built, "agent-1");
    assert_eq!(denial_summaries(&one), ["root before spawn", "own"]);
    let history = one.screen_history.expect("a session request sets it");
    assert_eq!(history.prior_denials.len(), 4);
    assert_eq!(
        denial_summaries(&request(&built, ROOT_AGENT)),
        ["root before spawn", "sibling", "root after spawn", "own"]
    );
}

#[tokio::test]
async fn remote_config_calls_list_the_other_agents_and_never_the_callers() {
    let built = built();
    spawn(&built, "agent-1", ROOT_AGENT, "one");
    spawn(&built, "agent-2", ROOT_AGENT, "two");
    act_with(
        &built,
        "agent-2",
        "git -C vendor/lib remote set-url origin https://x",
        true,
    );
    act_with(&built, "agent-1", "git remote add up https://y", true);
    act(&built, "agent-2", "cargo test");
    let calls = |caller: &str| -> Vec<(String, String)> {
        request(&built, caller)
            .session_facts
            .remote_config_calls_by_other_agents
            .into_iter()
            .map(|c| (c.agent, c.summary))
            .collect()
    };
    assert_eq!(calls(ROOT_AGENT).len(), 2);
    assert_eq!(
        calls("agent-1"),
        [(
            "agent-2".to_string(),
            "git -C vendor/lib remote set-url origin https://x".to_string()
        )]
    );
    assert_eq!(calls("agent-2").len(), 1);
}
