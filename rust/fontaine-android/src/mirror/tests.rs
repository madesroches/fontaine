use fontaine_remote::{ClientEvent, ClientMsg, Level, MAX_MESSAGE_BYTES, Reason};
use serde_json::json;

use crate::app::fixtures::*;
use crate::app::{Action, App, DialogView, Screen};
use fontaine_remote::device::{self, mode_label};
use fontaine_remote::mirror::Entry;

use super::*;
use crate::composer_images::{ComposerImages, ImageOutcome, Thumb};

#[test]
fn the_transcript_epoch_bumps_only_when_the_transcript_is_replaced_or_cut() {
    let mut app = paired();
    let base = app.view().epoch;
    app.on_client_event(event(
        json!({ "kind": "set", "at": 0, "entry": { "User": "hi" } }),
    ));
    assert_eq!(app.view().epoch, base);
    app.on_client_event(event(
        json!({ "kind": "append", "at": 0, "text": " there", "streaming": false }),
    ));
    assert_eq!(app.view().epoch, base);
    app.on_client_event(event(json!({ "kind": "truncate", "len": 1 })));
    assert_eq!(app.view().epoch, base + 1);
    app.on_client_event(event(json!({ "kind": "agent_gone", "agent": "a1" })));
    assert_eq!(app.view().epoch, base + 2);
    app.on_client_event(snapshot(json!({ "entries": [] })));
    assert_eq!(app.view().epoch, base + 3);
}

#[test]
fn the_view_carries_the_selected_session_and_none_on_the_idle_mirror() {
    let app = paired();
    assert_eq!(app.view().session, Some(session_key(9)));
    let idle = App::new();
    assert_eq!(idle.view().session, None);
}

#[test]
fn the_view_carries_the_hosts_repository_and_a_later_snapshot_clears_it() {
    let mut app = paired();
    assert_eq!(app.view().github, None);
    app.on_client_event(snapshot(json!({ "entries": [], "github": "acme/proj" })));
    assert_eq!(app.view().github, Some(("acme", "proj")));
    app.on_client_event(event(
        json!({ "kind": "set", "at": 0, "entry": { "User": "hi" } }),
    ));
    assert_eq!(app.view().github, Some(("acme", "proj")));
    app.on_client_event(snapshot(json!({ "entries": [] })));
    assert_eq!(app.view().github, None);
    for bad in ["acmeproj", "/proj", "acme/", "/", ""] {
        app.on_client_event(snapshot(json!({ "entries": [], "github": bad })));
        assert_eq!(app.view().github, None, "{bad:?}");
    }
}

#[test]
fn the_transcript_follows_the_snapshot_and_its_events() {
    let mut app = paired();
    app.on_client_event(snapshot(json!({
        "entries": [{ "User": "hi" }, { "Assistant": { "text": "he", "streaming": true } }],
        "status": { "mode": "manual", "model": "m", "running": true, "branch": "main" },
        "dialog": null,
    })));
    app.on_client_event(event(
        json!({ "kind": "append", "at": 1, "text": "llo", "streaming": false }),
    ));
    app.on_client_event(event(
        json!({ "kind": "set", "at": 2, "entry": { "Error": "bad" } }),
    ));
    app.on_client_event(event(
        json!({ "kind": "set", "at": 9, "entry": { "Error": "gap" } }),
    ));
    let view = app.view();
    assert_eq!(view.entries.len(), 3);
    assert!(
        matches!(&view.entries[1], Entry::Assistant { text, streaming: false } if text == "hello")
    );
    assert_eq!(view.model, "m");
    assert_eq!(view.branch, Some("main"));
    assert_eq!(view.mode.as_ref().map(|m| m.label), Some("manual"));
    assert!(view.running);
    app.on_client_event(event(json!({ "kind": "truncate", "len": 1 })));
    assert_eq!(app.view().entries.len(), 1);
}

#[test]
fn mode_choices_keep_cycle_order_and_mark_the_current_mode() {
    let mut app = paired();
    assert!(app.mode_choices().is_empty());
    with_modes(&mut app, "auto", CYCLE);
    let choices = app.mode_choices();
    let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, CYCLE);
    assert_eq!(
        choices
            .iter()
            .filter(|c| c.current)
            .map(|c| &*c.name)
            .collect::<Vec<_>>(),
        ["auto"]
    );
    assert_eq!(choices[1].label, "⏵⏵ accept edits");
    assert_eq!(mode_label("someNewMode"), "someNewMode");
}

#[test]
fn set_mode_sends_only_a_listed_different_mode_on_a_connected_session() {
    let mut app = paired();
    assert!(app.set_mode("auto").is_none(), "no status yet");
    with_modes(&mut app, "manual", CYCLE);
    let Some(Action::Send(ClientMsg::SetMode { message_id, mode })) = app.set_mode("auto") else {
        panic!("a SetMode");
    };
    assert_eq!(mode, "auto");
    assert!(!message_id.is_empty());
    assert!(app.set_mode("manual").is_none(), "the current mode");
    assert!(app.set_mode("dontAsk").is_none(), "an unlisted mode");
    // No optimistic update: the control moves when the host says so.
    assert_eq!(app.view().mode.unwrap().name, "manual");
    with_modes(&mut app, "auto", CYCLE);
    assert_eq!(app.view().mode.unwrap().name, "auto");
}

#[test]
fn an_older_host_shows_the_mode_and_never_receives_a_set_mode() {
    let mut app = paired();
    with_modes(&mut app, "manual", &[]);
    assert!(app.set_mode("auto").is_none());
    let mode = app.view().mode.expect("the mode is shown");
    assert!(!mode.settable);
    assert_eq!(mode.label, "manual");
}

#[test]
fn the_mode_is_not_settable_while_reconnecting() {
    let mut app = paired();
    with_modes(&mut app, "manual", CYCLE);
    assert!(app.view().mode.unwrap().settable);
    app.on_client_event(ClientEvent::Reconnecting { after_ms: 2000 });
    assert!(!app.view().mode.unwrap().settable);
    assert!(app.set_mode("auto").is_none());
}

#[test]
fn an_approval_never_offers_always_allow_and_refuses_it() {
    let mut app = paired();
    app.on_client_event(event(json!({
        "kind": "dialog",
        "dialog": approval(&["allow once", "allow session", "always allow", "deny"]),
    })));
    let Some(DialogView::Approval { choices, .. }) = app.view().dialog else {
        panic!("an approval");
    };
    assert_eq!(choices, ["allow once", "allow session", "deny"]);
    assert!(app.answer_approval("always allow", None).is_none());
    assert!(app.answer_approval("ALWAYS ALLOW", None).is_none());
    assert!(app.answer_approval("allow forever", None).is_none());
    let Some(Action::Send(ClientMsg::ApprovalAnswer { id, answer })) =
        app.answer_approval("deny", Some("no".into()))
    else {
        panic!("an answer");
    };
    assert_eq!(
        (id, answer.choice.as_str(), answer.feedback.as_deref()),
        (7, "deny", Some("no"))
    );
    assert!(
        app.answer_approval("allow once", None).is_none(),
        "answers once"
    );
}

#[test]
fn the_approvals_argument_rows_reach_the_view_and_default_empty_from_an_old_host() {
    let mut app = paired();
    app.on_client_event(event(json!({
        "kind": "dialog",
        "dialog": {
            "dialog": "approval", "id": 1, "tool": "bash", "agent": "",
            "agent_name": "", "summary": "cargo build",
            "args": "timeout_secs: 300", "reason": "r",
            "choices": ["allow once", "deny"], "preview": null, "proposed_rule": null,
        },
    })));
    let Some(DialogView::Approval { args, .. }) = app.view().dialog else {
        panic!("an approval");
    };
    assert_eq!(args, "timeout_secs: 300");

    // A dialog from a host that predates the field decodes with no rows.
    let mut old = paired();
    old.on_client_event(event(json!({
        "kind": "dialog", "dialog": approval(&["allow once", "deny"]),
    })));
    let Some(DialogView::Approval { args, .. }) = old.view().dialog else {
        panic!("an approval");
    };
    assert!(args.is_empty());
}

#[test]
fn a_disconnect_mid_approval_sends_no_answer_and_the_snapshot_reopens_it() {
    let mut app = paired();
    app.on_client_event(event(json!({
        "kind": "dialog", "dialog": approval(&["allow once", "deny"]),
    })));
    app.on_client_event(ClientEvent::Reconnecting { after_ms: 500 });
    assert!(app.view().reconnecting);
    assert!(app.answer_approval("allow once", None).is_none());
    let Some(DialogView::Approval { answerable, .. }) = app.view().dialog else {
        panic!("the dialog stays visible");
    };
    assert!(!answerable);
    app.on_client_event(ClientEvent::Connected);
    app.on_client_event(snapshot(json!({
        "entries": [], "status": null, "dialog": approval(&["allow once", "deny"]),
    })));
    assert!(!app.view().reconnecting);
    assert!(matches!(
        app.answer_approval("allow once", None),
        Some(Action::Send(ClientMsg::ApprovalAnswer { .. }))
    ));
}

#[test]
fn a_question_is_answered_with_one_option_and_a_multi_select_is_left_to_the_host() {
    let mut app = paired();
    let question = |multi: bool| {
        json!({ "dialog": "question", "id": 3, "agent": "", "index": 0, "questions": [{
            "question": "which?", "header": "h", "multiSelect": multi,
            "options": [{ "label": "a", "description": "" }, { "label": "b", "description": "" }],
        }]})
    };
    app.on_client_event(event(json!({ "kind": "dialog", "dialog": question(true) })));
    assert!(app.answer_question(0).is_none());
    let Some(DialogView::Question { host_only_note, .. }) = app.view().dialog else {
        panic!("a question");
    };
    assert!(host_only_note.is_some());
    app.on_client_event(event(
        json!({ "kind": "dialog", "dialog": question(false) }),
    ));
    assert!(app.answer_question(5).is_none());
    let Some(Action::Send(ClientMsg::QuestionReply {
        id,
        index,
        options,
        reply,
    })) = app.answer_question(1)
    else {
        panic!("a reply");
    };
    assert_eq!(
        (id, index, options, reply.as_str()),
        (3, 0, vec!["a".to_string(), "b".to_string()], "b")
    );
}

#[test]
fn a_host_only_dialog_says_the_host_is_waiting() {
    let mut app = paired();
    app.on_client_event(event(json!({
        "kind": "dialog", "dialog": { "dialog": "host_only", "what": "a device pairing" },
    })));
    assert!(
        matches!(app.view().dialog, Some(DialogView::HostWaiting(w)) if w == "a device pairing")
    );
    assert!(app.answer_approval("deny", None).is_none());
}

#[test]
fn a_slash_line_is_a_slash_and_other_text_a_prompt() {
    let mut app = paired();
    assert!(matches!(
        app.send_prompt("  hello ", &mut ComposerImages::default()),
        Some(Action::Send(ClientMsg::Prompt { text, .. })) if text == "hello"
    ));
    assert!(matches!(
        app.send_prompt("/cost", &mut ComposerImages::default()),
        Some(Action::Send(ClientMsg::Slash { line, .. })) if line == "/cost"
    ));
    assert!(
        app.send_prompt("   ", &mut ComposerImages::default())
            .is_none()
    );
    assert!(
        app.send_prompt(
            &"x".repeat(MAX_MESSAGE_BYTES + 1),
            &mut ComposerImages::default()
        )
        .is_none()
    );
    assert!(app.view().notice.expect("a notice").contains("limit"));
    assert!(matches!(
        app.interrupt(),
        Some(Action::Send(ClientMsg::Interrupt))
    ));
}

fn with_lines(app: &mut App) {
    app.on_client_event(event(json!({
        "kind": "status",
        "status": { "mode": "manual", "model": "m", "lines": true },
    })));
}

#[test]
fn a_host_that_classifies_lines_gets_every_line_as_a_line() {
    let mut app = paired();
    with_lines(&mut app);
    for (typed, sent) in [("  hello ", "hello"), ("/cost", "/cost"), ("!ls", "!ls")] {
        assert!(
            matches!(
                app.send_prompt(typed, &mut ComposerImages::default()),
                Some(Action::Send(ClientMsg::Line { text, .. })) if text == sent
            ),
            "{typed}"
        );
    }
}

#[test]
fn a_shell_line_to_an_older_host_is_refused_locally() {
    let mut app = paired();
    assert!(
        app.send_prompt("!ls", &mut ComposerImages::default())
            .is_none()
    );
    assert_eq!(app.view().notice, Some(device::OLD_HOST_SHELL));
}

#[test]
fn message_ids_differ() {
    let mut app = paired();
    let id = |a: Option<Action>| match a {
        Some(Action::Send(ClientMsg::Prompt { message_id, .. })) => message_id,
        _ => panic!("a prompt"),
    };
    let first = id(app.send_prompt("a", &mut ComposerImages::default()));
    assert_ne!(
        first,
        id(app.send_prompt("b", &mut ComposerImages::default()))
    );
}

#[test]
fn a_rejected_prompt_and_host_notices_reach_the_view() {
    let mut app = paired();
    app.on_client_event(ClientEvent::PromptRejected {
        message_id: "x".into(),
        reason: Reason::InboxFull,
    });
    assert_eq!(app.view().notice, Some(Reason::InboxFull.describe()));
    app.on_client_event(ClientEvent::Notice {
        severity: Level::Warning,
        text: "careful".into(),
    });
    assert_eq!(app.view().notice, Some("host: careful"));
}

#[test]
fn a_host_warning_after_an_answer_reopens_the_dialog() {
    let mut app = paired();
    app.on_client_event(event(json!({
        "kind": "dialog", "dialog": approval(&["allow once", "deny"]),
    })));
    assert!(app.answer_approval("allow once", None).is_some());
    assert!(app.answer_approval("allow once", None).is_none());
    app.on_client_event(ClientEvent::Notice {
        severity: Level::Warning,
        text: "busy".into(),
    });
    assert!(app.answer_approval("allow once", None).is_some());
}

#[test]
fn reconnecting_clears_when_the_link_is_back() {
    let mut app = paired();
    app.on_client_event(ClientEvent::Reconnecting { after_ms: 1000 });
    assert!(app.view().reconnecting);
    app.on_client_event(ClientEvent::Connected);
    assert!(!app.view().reconnecting);
    assert_eq!(*app.screen(), Screen::Session);
}

#[test]
fn a_reconnecting_session_refuses_a_message_with_a_notice() {
    let mut app = paired();
    app.on_client_event(ClientEvent::Reconnecting { after_ms: 100 });
    assert!(
        app.send_prompt("hi", &mut ComposerImages::default())
            .is_none()
    );
    assert_eq!(app.view().notice, Some(LINK_DOWN));
    app.on_client_event(ClientEvent::Connected);
    assert!(matches!(
        app.send_prompt("hi", &mut ComposerImages::default()),
        Some(Action::Send(ClientMsg::Prompt { .. }))
    ));
}

#[test]
fn the_bar_lists_main_then_running_then_failed_then_the_rest() {
    let app = with_agents();
    let names: Vec<&str> = app.view().agents.iter().map(|c| c.name).collect();
    assert_eq!(names, ["main", "two", "three", "one"]);
    assert!(app.view().agents[0].selected);
}

#[test]
fn the_bar_is_hidden_while_only_main_exists_or_the_host_is_old() {
    let mut app = paired();
    assert!(app.view().agents.is_empty());
    app.on_client_event(snapshot(json!({
        "status": { "agents": [{ "id": null, "name": "main", "status": "idle" }] },
    })));
    assert!(app.view().agents.is_empty());
}

#[test]
fn suggestions_list_on_main_and_are_empty_in_a_subagent_view() {
    let mut app = with_agents();
    let view = app.view();
    let names: Vec<&str> = view.suggestions("/co", 3).iter().map(|e| e.name).collect();
    assert_eq!(names, ["compact", "context", "cost"]);
    app.view_agent(Some("a1"));
    assert!(app.view().suggestions("/co", 3).is_empty());
}

#[test]
fn skills_from_a_status_reach_the_view_and_the_suggestions() {
    let mut app = paired();
    assert!(app.view().skills.is_empty());
    app.on_client_event(snapshot(json!({
        "status": { "skills": [{ "name": "review", "hint": "[pr]" }] },
    })));
    let view = app.view();
    assert_eq!(view.skills.len(), 1);
    let found = view.suggestions("/rev", 4);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].name, found[0].hint), ("review", "[pr]"));
}

#[test]
fn viewing_a_subagent_shows_its_transcript_and_sends_to_it() {
    let mut app = with_agents();
    assert_eq!(app.view().entries.len(), 1);
    app.view_agent(Some("a1"));
    assert_eq!(app.view().entries, [Entry::User("to a1".into())]);
    assert!(app.view().header.is_some());
    assert!(!app.view().commands_allowed);
    let Some(Action::Send(ClientMsg::AgentMessage { agent, text, .. })) =
        app.send_prompt("keep going", &mut ComposerImages::default())
    else {
        panic!("an agent message");
    };
    assert_eq!((agent.as_str(), text.as_str()), ("a1", "keep going"));
    // A line that is not a command is still a message to the agent.
    assert!(matches!(
        app.send_prompt("what is /tmp?", &mut ComposerImages::default()),
        Some(Action::Send(ClientMsg::AgentMessage { .. }))
    ));
    app.view_agent(None);
    assert!(matches!(
        app.send_prompt("hello", &mut ComposerImages::default()),
        Some(Action::Send(ClientMsg::Prompt { .. }))
    ));
    assert!(app.view().header.is_none());
}

#[test]
fn a_slash_line_in_a_subagent_view_is_refused_locally() {
    let mut app = with_agents();
    app.view_agent(Some("a1"));
    assert!(
        app.send_prompt("/cost", &mut ComposerImages::default())
            .is_none()
    );
    assert_eq!(app.view().notice, Some(MAIN_ONLY));
}

#[test]
fn a_shell_line_in_a_subagent_view_is_refused_locally() {
    let mut app = with_agents();
    with_lines(&mut app);
    app.view_agent(Some("a1"));
    assert!(
        app.send_prompt("!ls", &mut ComposerImages::default())
            .is_none()
    );
    assert_eq!(app.view().notice, Some(MAIN_ONLY));
}

#[test]
fn stop_names_the_viewed_subagent_and_main_has_none() {
    let mut app = with_agents();
    assert!(app.stop_agent().is_none());
    app.view_agent(Some("a2"));
    assert!(matches!(
        app.stop_agent(),
        Some(Action::Send(ClientMsg::StopAgent { agent })) if agent == "a2"
    ));
}

#[test]
fn an_unknown_agent_cannot_be_viewed() {
    let mut app = with_agents();
    app.view_agent(Some("nope"));
    assert!(app.view().header.is_none());
}

#[test]
fn agent_tagged_events_build_that_transcript_and_agent_gone_returns_to_main() {
    let mut app = with_agents();
    app.on_client_event(event(
            json!({ "kind": "set", "at": 1, "entry": { "Assistant": { "text": "he", "streaming": true } }, "agent": "a1" }),
        ));
    app.on_client_event(event(
        json!({ "kind": "append", "at": 1, "text": "llo", "streaming": false, "agent": "a1" }),
    ));
    app.view_agent(Some("a1"));
    assert!(matches!(
        &app.view().entries[1],
        Entry::Assistant { text, .. } if text == "hello"
    ));
    app.on_client_event(event(
        json!({ "kind": "truncate", "len": 1, "agent": "a1" }),
    ));
    assert_eq!(app.view().entries.len(), 1);
    // The main transcript was never touched.
    app.view_agent(None);
    assert_eq!(app.view().entries, [Entry::User("main line".into())]);
    app.view_agent(Some("a1"));
    app.on_client_event(event(json!({ "kind": "agent_gone", "agent": "a1" })));
    assert!(app.view().header.is_none());
    assert_eq!(app.view().entries, [Entry::User("main line".into())]);
}

#[test]
fn a_pending_job_output_tails_the_subagent_it_waits_on() {
    let mut app = paired();
    app.on_client_event(snapshot(json!({
        "entries": [
            { "Tool": { "tool": "job_output", "summary": "one", "call": "one",
                "status": "Pending", "output": null } },
        ],
        "agent_entries": { "a1": [{ "User": "to a1" }] },
        "status": { "mode": "manual", "agents": [
            { "id": null, "name": "main" },
            { "id": "a1", "name": "one", "status": "running" },
        ]},
        "dialog": null,
    })));
    assert_eq!(app.view().tails[&0], ["  : > to a1"]);
    app.on_client_event(event(
        json!({ "kind": "set", "at": 1, "entry": { "Error": "boom" }, "agent": "a1" }),
    ));
    assert_eq!(app.view().tails[&0], ["  : > to a1", "  : ! boom"]);
    app.on_client_event(event(json!({ "kind": "agent_gone", "agent": "a1" })));
    assert!(app.view().tails.is_empty());
}

#[test]
fn a_viewed_agent_that_left_the_list_stays_viewable() {
    let mut app = with_agents();
    app.view_agent(Some("a1"));
    app.on_client_event(event(json!({ "kind": "status", "status": {
            "agents": [
                { "id": null, "name": "main", "status": "idle" },
                { "id": "a2", "name": "two", "status": "running" },
            ] } })));
    assert_eq!(app.view().header.expect("a header").status, "not listed");
    assert_eq!(app.view().entries, [Entry::User("to a1".into())]);
    assert!(matches!(
        app.send_prompt("again", &mut ComposerImages::default()),
        Some(Action::Send(ClientMsg::AgentMessage { .. }))
    ));
}

#[test]
fn the_agent_that_asks_is_badged_and_main_is_when_the_dialog_names_none() {
    let mut app = with_agents();
    let ask = |agent: &str| {
        json!({ "kind": "dialog", "dialog": { "dialog": "approval", "id": 1, "tool": "bash",
                "agent": agent, "agent_name": "two", "summary": "", "reason": "",
                "choices": ["deny"], "preview": null } })
    };
    app.on_client_event(event(ask("a2")));
    let waiting: Vec<&str> = app
        .view()
        .agents
        .iter()
        .filter(|c| c.waiting)
        .map(|c| c.name)
        .collect();
    assert_eq!(waiting, ["two"]);
    app.on_client_event(event(ask("")));
    let waiting: Vec<&str> = app
        .view()
        .agents
        .iter()
        .filter(|c| c.waiting)
        .map(|c| c.name)
        .collect();
    assert_eq!(waiting, ["main"]);
}

#[test]
fn a_new_snapshot_drops_a_view_of_an_agent_the_host_no_longer_has() {
    let mut app = with_agents();
    app.view_agent(Some("a1"));
    app.on_client_event(snapshot(json!({ "entries": [], "agent_entries": {} })));
    assert!(app.view().header.is_none());
}

#[test]
fn a_snapshot_keeps_a_view_of_an_agent_listed_without_a_transcript() {
    let mut app = with_agents();
    app.view_agent(Some("a3"));
    app.on_client_event(snapshot(json!({
        "entries": [], "agent_entries": {},
        "status": { "agents": [{ "id": "a3", "name": "three", "status": "running" }] },
    })));
    assert!(app.view().header.is_some());
}

#[test]
fn status_chips_and_queued_lines_reach_the_view() {
    let mut app = paired();
    app.on_client_event(snapshot(json!({
        "status": { "goal": [125, false], "running_agents": 2, "scheduled": 1,
            "background_shells": 1, "background_monitors": 0, "queued": ["next"],
            "todos": [{ "content": "t", "status": "pending" }] },
    })));
    let view = app.view();
    assert_eq!(
        view.chips,
        [
            "goal: 2m",
            "2 agents running",
            "1 scheduled",
            "1 background shell"
        ]
    );
    assert_eq!(view.queued, ["next"]);
    assert_eq!(view.todos.len(), 1);
}

const CYCLE: &[&str] = &["manual", "acceptEdits", "auto", "afk"];

fn with_images(app: &mut App) {
    app.on_client_event(event(json!({
        "kind": "status",
        "status": { "mode": "manual", "model": "m", "lines": true, "images": true },
    })));
}

fn one_image() -> ComposerImages {
    let mut images = ComposerImages::default();
    images.add(
        vec![1, 2, 3],
        Thumb {
            w: 1,
            h: 1,
            rgba: vec![0; 4],
        },
    );
    images
}

fn sent_id(action: Option<Action>) -> String {
    let Some(Action::SendAll(frames)) = action else {
        panic!("an image message");
    };
    assert!(matches!(frames[0], ClientMsg::ImagePart { .. }));
    match frames.last() {
        Some(ClientMsg::ImagePrompt { message_id, .. }) => message_id.clone(),
        other => panic!("the prompt last, got {other:?}"),
    }
}

#[test]
fn an_image_message_is_parts_then_the_prompt_and_locks_the_images() {
    let mut app = paired();
    with_images(&mut app);
    let mut images = one_image();
    let id = sent_id(app.send_prompt("look", &mut images));
    assert!(images.is_sending());
    assert!(!id.is_empty());
    // A second image send is refused while the first is on its way.
    assert!(app.send_prompt("again", &mut images).is_none());
    assert_eq!(
        images
            .add(
                vec![1],
                Thumb {
                    w: 1,
                    h: 1,
                    rgba: vec![0; 4]
                }
            )
            .0,
        crate::composer_images::Added::Locked
    );
    assert!(!images.remove(images.items()[0].id));
}

#[test]
fn accepted_for_the_message_delivers_and_another_id_does_nothing() {
    let mut app = paired();
    with_images(&mut app);
    let mut images = one_image();
    let id = sent_id(app.send_prompt("look", &mut images));
    app.on_client_event(ClientEvent::Accepted {
        message_id: "other".into(),
    });
    assert_eq!(app.take_image_outcome(), None);
    app.on_client_event(ClientEvent::Accepted { message_id: id });
    assert_eq!(
        app.take_image_outcome(),
        Some((session_key(9), ImageOutcome::Delivered))
    );
    assert_eq!(app.take_image_outcome(), None);
}

#[test]
fn a_rejection_keeps_the_images_and_other_ids_change_nothing() {
    let mut app = paired();
    with_images(&mut app);
    let mut images = one_image();
    let id = sent_id(app.send_prompt("look", &mut images));
    app.on_client_event(ClientEvent::PromptRejected {
        message_id: "other".into(),
        reason: Reason::InboxFull,
    });
    assert_eq!(app.take_image_outcome(), None);
    app.on_client_event(ClientEvent::PromptRejected {
        message_id: id,
        reason: Reason::InboxFull,
    });
    assert_eq!(
        app.take_image_outcome(),
        Some((session_key(9), ImageOutcome::Kept))
    );
    assert!(app.view().notice.is_some());
}

#[test]
fn a_link_that_ends_without_a_reply_keeps_the_images_and_says_so() {
    for end in ["reconnecting", "down", "session_down", "bye"] {
        let mut app = paired();
        with_images(&mut app);
        let mut images = one_image();
        sent_id(app.send_prompt("look", &mut images));
        match end {
            "reconnecting" => app.on_client_event(ClientEvent::Reconnecting { after_ms: 100 }),
            "down" => {
                app.pause();
            }
            "session_down" => {
                let key = app.selected().expect("a session");
                app.on_controller_event(fontaine_remote::ControllerEvent::SessionDown(key));
            }
            _ => app.on_client_event(ClientEvent::Bye),
        }
        assert_eq!(
            app.take_image_outcome(),
            Some((session_key(9), ImageOutcome::Kept)),
            "{end}"
        );
        if !["bye", "down"].contains(&end) {
            assert_eq!(app.view().notice, Some(IMAGES_MAYBE_LOST), "{end}");
        }
    }
}

#[test]
fn refusals_keep_the_images_unlocked() {
    // No status yet: the host may well take images, so it is told to wait.
    let mut app = paired();
    let mut images = one_image();
    assert!(app.send_prompt("", &mut images).is_none());
    assert_eq!(app.view().notice, Some(IMAGES_NOT_READY));
    assert!(!app.view().images_allowed);
    assert!(!images.is_sending() && images.len() == 1);
    // No capability.
    let mut app = paired();
    app.on_client_event(event(json!({
        "kind": "status",
        "status": { "mode": "manual", "model": "m" },
    })));
    assert!(app.send_prompt("", &mut images).is_none());
    assert_eq!(app.view().notice, Some(IMAGES_OLD_HOST));
    assert!(!app.view().images_allowed);
    assert!(!images.is_sending() && images.len() == 1);
    // A command line.
    let mut app = paired();
    with_images(&mut app);
    assert!(app.send_prompt("/cost", &mut images).is_none());
    assert_eq!(app.view().notice, Some(IMAGES_NOT_COMMANDS));
    assert!(app.send_prompt("!ls", &mut images).is_none());
    assert!(!images.is_sending() && images.len() == 1);
    // A subagent on screen.
    let mut app = with_agents();
    with_images(&mut app);
    app.view_agent(Some("a1"));
    assert!(app.send_prompt("", &mut images).is_none());
    assert_eq!(app.view().notice, Some(IMAGES_MAIN_ONLY));
    assert!(!images.is_sending() && images.len() == 1);
}

#[test]
fn text_goes_alone_where_images_are_not_taken_and_the_images_stay() {
    let mut images = one_image();
    // A host without the capability.
    let mut app = paired();
    assert!(matches!(
        app.send_prompt("look", &mut images),
        Some(Action::Send(_))
    ));
    assert!(!images.is_sending() && images.len() == 1);
    // A subagent on screen.
    let mut app = with_agents();
    with_images(&mut app);
    app.view_agent(Some("a1"));
    assert!(matches!(
        app.send_prompt("look", &mut images),
        Some(Action::Send(ClientMsg::AgentMessage { .. }))
    ));
    assert!(!images.is_sending() && images.len() == 1);
}
