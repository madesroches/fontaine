//! Remote control driven end to end: `/remote-control-session` in the terminal UI, a client pairing and
//! attaching over loopback (relay disabled, no external service), and what the session does with
//! what the device sends.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Ui, World, text_turn, tool_turn};
use fontaine_remote::mirror::{Dialog, RemoteEvent};
use fontaine_remote::{
    AttachOptions, Client, ClientEvent, ClientMsg, MemoryClientStore, Reason, RelayMode, Ticket,
    WireAnswer,
};
use fontaine_sdk::core::config::PermissionMode;
use fontaine_tui::DriveOptions;
use ratatui::crossterm::event::KeyCode;
use serde_json::{Value, json};

const DIRECT_ONLY: &str =
    "[remote]\nrelay = \"disabled\"\n[permissions]\nallow = [\"shell(sleep *)\"]\n";

/// Turns remote control on and returns the ticket, read from the clipboard through the dialog's
/// `c`.
async fn enable(ui: &Ui) -> Ticket {
    let seen = ui.clipboard().len();
    ui.send("/remote-control-session");
    ui.wait_for("Remote ticket (shown once)").await;
    ui.press(KeyCode::Char('c'));
    ui.wait_until("a copied ticket", |_| ui.clipboard().len() > seen)
        .await;
    let ticket = ui.clipboard().pop().unwrap();
    ui.press(KeyCode::Enter);
    ui.wait_until("the dialog to close", |_| {
        !ui.live().contains("Remote ticket")
    })
    .await;
    Ticket::parse(&ticket).expect("the copied text is a ticket")
}

/// Runs `line`, copies the ticket its dialog shows and leaves the dialog open.
async fn open_ticket_dialog(ui: &Ui, line: &str) -> Ticket {
    let seen = ui.clipboard().len();
    ui.send(line);
    ui.wait_until("the ticket dialog", |_| ui.live().contains("Remote ticket"))
        .await;
    ui.press(KeyCode::Char('c'));
    ui.wait_until("a copied ticket", |_| ui.clipboard().len() > seen)
        .await;
    Ticket::parse(&ui.clipboard().pop().unwrap()).expect("the copied text is a ticket")
}

fn options() -> AttachOptions {
    AttachOptions {
        relay: Some(RelayMode::Disabled),
        ..AttachOptions::new("test-laptop")
    }
}

/// Waits for the client event `pick` accepts, failing on an attach failure.
async fn until<T>(client: &mut Client, mut pick: impl FnMut(&ClientEvent) -> Option<T>) -> T {
    let wait = async {
        loop {
            let event = client.events.recv().await.expect("the client is running");
            if let Some(found) = pick(&event) {
                return found;
            }
            if let ClientEvent::Failed(error) = &event {
                panic!("the attach failed: {error:?}");
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("a client event in time")
}

/// Waits for both events, in either order: an ack and an effect the session loop produces race
/// for the device's queue.
async fn until_both<A, B>(
    client: &mut Client,
    mut first: impl FnMut(&ClientEvent) -> Option<A>,
    mut second: impl FnMut(&ClientEvent) -> Option<B>,
) -> (A, B) {
    let (mut a, mut b) = (None, None);
    until(client, |e| {
        if a.is_none() {
            a = first(e);
        }
        if b.is_none() {
            b = second(e);
        }
        (a.is_some() && b.is_some()).then_some(())
    })
    .await;
    (
        a.expect("the first event arrived"),
        b.expect("the second event arrived"),
    )
}

async fn failure(client: &mut Client) -> String {
    let wait = async {
        loop {
            let event = client.events.recv().await.expect("the client is running");
            if let ClientEvent::Failed(error) = event {
                return format!("{error:?}");
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("a failure in time")
}

/// Pairs a device: the host shows the confirmation and the person answers it.
async fn pair(ui: &Ui, ticket: Ticket, answer: char) -> Client {
    let client = Client::start(
        fontaine_remote::Target::Ticket(Box::new(ticket)),
        options(),
        Arc::new(MemoryClientStore::default()),
    );
    ui.wait_for_live_prompt("Pair this device?").await;
    ui.press(KeyCode::Char(answer));
    client
}

async fn attach(ui: &Ui) -> Client {
    let ticket = enable(ui).await;
    let mut client = pair(ui, ticket, 'y').await;
    until(&mut client, |e| {
        matches!(e, ClientEvent::Connected).then_some(())
    })
    .await;
    client
}

fn prompt(id: &str, text: &str) -> ClientMsg {
    ClientMsg::Prompt {
        message_id: id.into(),
        text: text.into(),
    }
}

fn dialog_of(event: &ClientEvent) -> Option<Dialog> {
    match event {
        ClientEvent::Event {
            event: RemoteEvent::Dialog {
                dialog: Some(dialog),
            },
            ..
        } => Some(dialog.clone()),
        _ => None,
    }
}

fn rules(w: &World) -> Vec<String> {
    w.audit()
        .iter()
        .filter(|r| r["tool"] == "remote")
        .filter_map(|r| r["rule"].as_str().map(String::from))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_prompts_the_session_and_the_ticket_is_never_recorded() {
    let w = World::new(vec![text_turn("got it")]).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        client.send(prompt("m1", "hello from afar"));
        until(&mut client, |e| match e {
            ClientEvent::Accepted { message_id } => (message_id == "m1").then_some(()),
            _ => None,
        })
        .await;
        ui.wait_for("got it").await;
        let screen = ui.screen();
        assert!(
            screen.contains("[remote test-laptop] hello from afar"),
            "{screen}"
        );
        assert!(screen.contains("hello from afar"), "{screen}");
        assert!(screen.contains("⇄ 1 device"), "{screen}");
        ui.idle().await;
        client.stop();
    })
    .await;
    let requests = w.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(requests[0].contains("hello from afar"));
    let ledger = w.ledger_text();
    let message = ledger
        .lines()
        .find(|l| l.contains("hello from afar"))
        .expect("the message is in the ledger");
    let record: Value = serde_json::from_str(message).unwrap();
    assert_eq!(record["text"], "hello from afar");
    assert!(record["remote"]["node"].is_string(), "{record}");
    assert_eq!(record["remote"]["message_id"], "m1");
    assert!(record.get("origin").is_none(), "{record}");
    // The ticket reaches no durable record.
    let audit = std::fs::read_to_string(
        w.data
            .join("audit")
            .join(format!("{}.jsonl", w.session_id())),
    )
    .unwrap();
    let history = std::fs::read_to_string(w.data.join("history.jsonl")).unwrap_or_default();
    for text in [&audit, &ledger, &history] {
        assert!(!text.to_lowercase().contains("fontaine-attach1"), "{text}");
    }
    assert!(
        w.requests()
            .iter()
            .all(|r| !r.to_lowercase().contains("fontaine-attach1"))
    );
    let rules = rules(&w);
    for expected in [
        "enabled",
        "pairing_confirmed",
        "device_paired",
        "message_accepted",
    ] {
        assert!(rules.iter().any(|r| r == expected), "{rules:?}");
    }
    assert!(!w.data.join("paired_devices.json").exists());
    assert!(!w.data.join("remote_host.key").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_attached_terminals_count_in_the_remote_segment() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let first = attach(&ui).await;
        ui.wait_for("⇄ 1 device").await;
        let second = attach(&ui).await;
        ui.wait_for("⇄ 2 devices").await;
        first.stop();
        second.stop();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_control_session_turns_remote_on_and_a_second_run_revokes_the_earlier_ticket() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let first = open_ticket_dialog(&ui, "/remote-control-session").await;
        assert!(ui.live().contains("good for one pairing"), "{}", ui.live());
        ui.press(KeyCode::Enter);
        ui.wait_until("the dialog to close", |_| {
            !ui.live().contains("Remote ticket")
        })
        .await;
        let second = open_ticket_dialog(&ui, "/remote-control-session --ttl 2h").await;
        assert_ne!(first, second);
        ui.press(KeyCode::Enter);
        let mut stale = Client::start(
            fontaine_remote::Target::Ticket(Box::new(first)),
            options(),
            Arc::new(MemoryClientStore::default()),
        );
        let error = failure(&mut stale).await;
        assert!(
            error.contains(&format!("{:?}", Reason::BadTicket)),
            "{error}"
        );
        ui.idle().await;
    })
    .await;
    let rules = rules(&w);
    assert!(rules.iter().any(|r| r == "enabled"), "{rules:?}");
    assert!(rules.iter().any(|r| r == "ticket_minted"), "{rules:?}");
    assert!(rules.iter().any(|r| r == "device_refused"), "{rules:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_pairing_while_the_ticket_dialog_is_open_closes_it_and_gets_confirmed() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let ticket = open_ticket_dialog(&ui, "/remote-control-session").await;
        let mut client = Client::start(
            fontaine_remote::Target::Ticket(Box::new(ticket)),
            options(),
            Arc::new(MemoryClientStore::default()),
        );
        ui.wait_for_live_prompt("Pair this device?").await;
        assert!(!ui.live().contains("Remote ticket"), "{}", ui.live());
        ui.press(KeyCode::Char('y'));
        until(&mut client, |e| {
            matches!(e, ClientEvent::Connected).then_some(())
        })
        .await;
        client.stop();
    })
    .await;
    assert!(rules(&w).iter().any(|r| r == "device_paired"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_pairing_stores_nothing_and_tells_the_device() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let ticket = enable(&ui).await;
        let mut client = pair(&ui, ticket, 'n').await;
        let error = failure(&mut client).await;
        assert!(error.contains("PairingDeclined"), "{error}");
        ui.idle().await;
    })
    .await;
    assert!(!w.data.join("remote_bindings.json").exists());
    assert!(rules(&w).iter().any(|r| r == "pairing_declined"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_left_before_the_answer_is_never_recorded_as_confirmed() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    // Long enough that the dialog is always seen before it can expire.
    let pairing = DriveOptions {
        remote_pairing_timeout: Duration::from_secs(3),
        ..DriveOptions::default()
    };
    w.run_with(pairing, |ui, _| async move {
        let ticket = enable(&ui).await;
        let client = Client::start(
            fontaine_remote::Target::Ticket(Box::new(ticket)),
            options(),
            Arc::new(MemoryClientStore::default()),
        );
        ui.wait_for_live_prompt("Pair this device?").await;
        client.stop();
        // The transport's idle timeout is about 30 s, so closing inside the wait below proves
        // the 3 s pairing timeout fired; the dialog must close without a key press.
        let closed = async {
            while ui.live().contains("Pair this device?") {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(15), closed)
            .await
            .expect("the stale dialog closes by itself");
        ui.press(KeyCode::Char('y'));
        ui.idle().await;
    })
    .await;
    let rules = rules(&w);
    assert!(rules.iter().any(|r| r == "pairing_cancelled"), "{rules:?}");
    assert!(!rules.iter().any(|r| r == "pairing_confirmed"), "{rules:?}");
    assert!(!rules.iter().any(|r| r == "device_paired"), "{rules:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_answers_an_approval_and_its_node_reaches_the_ledger_and_audit() {
    let w = World::new(vec![
        tool_turn(
            "c1",
            "write",
            json!({"path": "notes.txt", "content": "hello"}),
        ),
        text_turn("all done"),
    ])
    .with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        ui.send("make a note");
        ui.wait_for_prompt("Allow write?").await;
        let dialog = until(&mut client, |e| {
            dialog_of(e).filter(|d| matches!(d, Dialog::Approval { .. }))
        })
        .await;
        let Dialog::Approval { id, choices, .. } = dialog else {
            panic!("an approval");
        };
        assert!(
            choices.iter().any(|c| c == "allow once")
                && !choices.iter().any(|c| c == "always allow")
        );
        client.send(ClientMsg::ApprovalAnswer {
            id,
            answer: WireAnswer {
                choice: "allow once".into(),
                feedback: None,
            },
        });
        ui.wait_for("all done").await;
        ui.idle().await;
        client.stop();
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(w.work.join("notes.txt")).unwrap(),
        "hello"
    );
    let approval = w
        .ledger_text()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|r| r["kind"] == "approval")
        .expect("the approval is in the ledger");
    assert!(approval["remote"]["node"].is_string(), "{approval}");
    assert!(
        w.audit().iter().any(|r| r["explanation"]
            .as_str()
            .is_some_and(|e| e.contains("answered by remote device"))),
        "{:?}",
        w.audit()
    );
    assert!(rules(&w).iter().any(|r| r == "dialog_answer"));
    // The answer is a dialog answer, not a message the model read.
    assert!(w.requests().iter().all(|r| !r.contains("allow once")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_drops_leaves_the_approval_pending_for_someone_else() {
    let w = World::new(vec![
        tool_turn(
            "c1",
            "write",
            json!({"path": "notes.txt", "content": "hello"}),
        ),
        text_turn("all done"),
    ])
    .with_config(DIRECT_ONLY);
    let work = w.work.clone();
    w.run(|ui| async move {
        let client = attach(&ui).await;
        ui.send("make a note");
        ui.wait_for_prompt("Allow write?").await;
        client.stop();
        // The approval is open and the host's reaction to a stopped client is a network event.
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(ui.live().contains("Allow write?"), "{}", ui.live());
        assert!(!work.join("notes.txt").exists());
        ui.press(KeyCode::Char('y'));
        ui.wait_for("all done").await;
        ui.idle().await;
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(w.work.join("notes.txt")).unwrap(),
        "hello"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_prompt_while_a_dialog_is_open_is_queued_and_never_answers_it() {
    let w = World::new(vec![
        tool_turn(
            "c1",
            "write",
            json!({"path": "notes.txt", "content": "hello"}),
        ),
        text_turn("all done"),
    ])
    .with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let client = attach(&ui).await;
        ui.send("make a note");
        ui.wait_for_prompt("Allow write?").await;
        client.send(prompt("m2", "y"));
        client.send(prompt("m3", "allow once"));
        // The approval is open, so the idle loop never parks; the client messages have no ack.
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(ui.live().contains("Allow write?"), "{}", ui.live());
        assert!(
            ui.live().contains("[remote test-laptop] allow once"),
            "{}",
            ui.live()
        );
        ui.press(KeyCode::Char('y'));
        ui.wait_for("all done").await;
        ui.idle().await;
        client.stop();
    })
    .await;
    assert!(
        w.requests().iter().any(|r| r.contains("allow once")),
        "the queued line is delivered as a message"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_cannot_run_guardian_disable_and_the_refusal_is_audited() {
    let w = World::new(Vec::new())
        .in_mode(PermissionMode::Manual)
        .with_config(DIRECT_ONLY);
    let w = &w;
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        for line in [
            "/guardian-disable",
            "/guardian-enable",
            "/remote on",
            "/remote-control-session",
            "/remote-control-project",
            "/afk review",
        ] {
            client.send(ClientMsg::Slash {
                message_id: format!("s-{line}"),
                line: line.into(),
            });
            let text = until(&mut client, |e| match e {
                ClientEvent::Notice { text, .. } if text.contains("host terminal") => {
                    Some(text.clone())
                }
                _ => None,
            })
            .await;
            assert!(
                text.contains(line.split_whitespace().next().unwrap()),
                "{text}"
            );
        }
        ui.quiesce().await;
        // Nothing opened a confirmation and nothing was toggled.
        assert!(
            !ui.live().contains("Turn the guardian off"),
            "{}",
            ui.live()
        );
        client.stop();
    })
    .await;
    assert!(w.audit().iter().all(|r| r["rule"] != "guardian_off"));
    let refused = rules(w).iter().filter(|r| *r == "command_refused").count();
    assert_eq!(refused, 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_shell_line_runs_at_the_host_without_a_model_turn() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let w = &w;
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        client.send(ClientMsg::Line {
            message_id: "l1".into(),
            text: "!echo hi-from-device".into(),
        });
        until(&mut client, |e| {
            matches!(e, ClientEvent::Accepted { message_id } if message_id == "l1").then_some(())
        })
        .await;
        ui.wait_for("hi-from-device").await;
        ui.idle().await;
        assert!(
            ui.screen().contains("!echo hi-from-device"),
            "{}",
            ui.screen()
        );
        client.stop();
    })
    .await;
    assert!(w.requests().is_empty(), "no model turn started");
    assert!(w.ledger_text().contains("user_shell"));
    assert!(rules(w).iter().any(|r| r == "shell_accepted"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_shell_line_runs_while_afk_is_on() {
    let w = World::new(Vec::new())
        .in_mode(PermissionMode::Afk)
        .with_config(DIRECT_ONLY);
    let w = &w;
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        client.send(ClientMsg::Line {
            message_id: "l1".into(),
            text: "!echo hi-from-device".into(),
        });
        until(&mut client, |e| {
            matches!(e, ClientEvent::Accepted { message_id } if message_id == "l1").then_some(())
        })
        .await;
        ui.wait_for("hi-from-device").await;
        ui.idle().await;
        assert!(
            ui.screen().contains("!echo hi-from-device"),
            "{}",
            ui.screen()
        );
        client.stop();
    })
    .await;
    assert!(w.requests().is_empty(), "no model turn started");
    let ledger = w.ledger_text();
    assert!(ledger.contains("user_shell"), "{ledger}");
    assert!(ledger.contains(r#""message_id":"l1""#), "{ledger}");
    let rules = rules(w);
    assert!(rules.iter().any(|r| r == "shell_accepted"), "{rules:?}");
    assert!(!rules.iter().any(|r| r == "message_dropped"), "{rules:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_or_stop_for_an_unknown_agent_is_refused_with_a_notice_and_audited() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let w = &w;
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        client.send(ClientMsg::AgentMessage {
            message_id: "am1".into(),
            agent: "no-such-agent".into(),
            text: "hello".into(),
        });
        let ((), text) = until_both(
            &mut client,
            |e| {
                matches!(e, ClientEvent::Accepted { message_id } if message_id == "am1")
                    .then_some(())
            },
            |e| match e {
                ClientEvent::Notice { text, .. } if text.contains("no agent") => Some(text.clone()),
                _ => None,
            },
        )
        .await;
        assert!(text.contains("no-such-agent"), "{text}");
        client.send(ClientMsg::StopAgent {
            agent: "no-such-agent".into(),
        });
        until(&mut client, |e| match e {
            ClientEvent::Notice { text, .. } if text.contains("cannot be stopped") => Some(()),
            _ => None,
        })
        .await;
        // Neither reached the main conversation or the host's own view.
        assert!(!ui.screen().contains("hello"), "{}", ui.screen());
        client.stop();
    })
    .await;
    let rules = rules(w);
    for expected in ["agent_message_refused", "agent_stop_refused"] {
        assert!(rules.iter().any(|r| r == expected), "{rules:?}");
    }
    assert!(w.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_afk_session_asks_no_device_and_tells_it_so() {
    let w = World::new(Vec::new())
        .in_mode(PermissionMode::Afk)
        .with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        let notice = until(&mut client, |e| match e {
            ClientEvent::Notice { text, .. } if text.contains("AFK mode is on") => {
                Some(text.clone())
            }
            _ => None,
        })
        .await;
        assert!(notice.contains("unattended"), "{notice}");
        client.stop();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_terminal_device_closes_its_connection() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        ui.send("/remote devices");
        ui.wait_for("test-laptop").await;
        ui.send("/remote revoke test-laptop");
        let error = failure(&mut client).await;
        assert!(error.contains("Revoked"), "{error}");
        ui.wait_for("revoked test-laptop").await;
        let screen = ui.screen();
        assert!(!screen.contains("test-laptop detached"), "{screen}");
    })
    .await;
    assert!(rules(&w).iter().any(|r| r == "device_revoked"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_clear_clears_the_host_and_keeps_the_device_attached() {
    let w = World::new(vec![text_turn("got it"), text_turn("and again")]).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        client.send(prompt("m1", "hello from afar"));
        ui.wait_for("got it").await;
        ui.idle().await;
        client.send(ClientMsg::Slash {
            message_id: "s1".into(),
            line: "/clear".into(),
        });
        until_both(
            &mut client,
            |e| {
                matches!(e, ClientEvent::Accepted { message_id } if message_id == "s1")
                    .then_some(())
            },
            |e| match e {
                ClientEvent::Bye => panic!("the clear ended the endpoint"),
                ClientEvent::Event {
                    event: RemoteEvent::Truncate { len: 0, .. },
                    ..
                } => Some(()),
                _ => None,
            },
        )
        .await;
        ui.wait_for("cleared the conversation").await;
        ui.idle().await;
        assert!(ui.screen().contains("⇄ 1 device"), "{}", ui.screen());
        client.send(prompt("m2", "still here"));
        until(&mut client, |e| match e {
            ClientEvent::Bye => panic!("the clear ended the endpoint"),
            ClientEvent::Accepted { message_id } => (message_id == "m2").then_some(()),
            _ => None,
        })
        .await;
        ui.wait_for("and again").await;
        client.stop();
    })
    .await;
    assert!(w.ledger_text().contains("context_cleared"));
    let rules = rules(&w);
    assert_eq!(rules.iter().filter(|r| *r == "device_paired").count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_clear_drops_the_remote_messages_queued_behind_it() {
    let w = World::new(vec![
        tool_turn("c1", "shell", json!({"command": "sleep 3"})),
        text_turn("all done"),
    ])
    .with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let client = attach(&ui).await;
        ui.send("wait a bit");
        ui.wait_until("a running shell", |s| s.contains("sleep 3"))
            .await;
        client.send(ClientMsg::Slash {
            message_id: "s1".into(),
            line: "/clear".into(),
        });
        client.send(prompt("m1", "after the clear"));
        ui.wait_for("dropped 1 queued remote message(s)").await;
        client.stop();
    })
    .await;
    assert!(rules(&w).iter().any(|r| r == "message_dropped"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_enable_while_on_mints_a_new_ticket_and_status_shows_it_is_on() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        enable(&ui).await;
        ui.send("/remote status");
        ui.wait_for("remote control is on").await;
        let second = open_ticket_dialog(&ui, "/remote-control-session").await;
        assert!(!second.node.id.to_string().is_empty());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_sessions_can_be_remote_hosts_at_once() {
    let first = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let second = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let nodes = std::sync::Mutex::new(Vec::new());
    let nodes = &nodes;
    tokio::join!(
        first.run(|ui| async move {
            let ticket = enable(&ui).await;
            ui.wait_for("⇄ ticket").await;
            nodes.lock().unwrap().push(ticket.node.id.to_string());
        }),
        second.run(|ui| async move {
            let ticket = enable(&ui).await;
            ui.wait_for("⇄ ticket").await;
            nodes.lock().unwrap().push(ticket.node.id.to_string());
        }),
    );
    let nodes = nodes.lock().unwrap();
    assert_eq!(nodes.len(), 2, "both sessions started remote control");
    assert_ne!(nodes[0], nodes[1], "each endpoint has its own key");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_confirmed_during_the_auto_mode_setup_scan_is_answered() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let ticket = enable(&ui).await;
        ui.send("/auto-mode-setup");
        let mut client = pair(&ui, ticket, 'y').await;
        until(&mut client, |e| {
            matches!(e, ClientEvent::Connected).then_some(())
        })
        .await;
        ui.idle().await;
        client.stop();
    })
    .await;
    let rules = rules(&w);
    assert!(rules.iter().any(|r| r == "pairing_confirmed"), "{rules:?}");
    assert!(!rules.iter().any(|r| r == "pairing_cancelled"), "{rules:?}");
}

fn set_mode(id: &str, mode: &str) -> ClientMsg {
    ClientMsg::SetMode {
        message_id: id.into(),
        mode: mode.into(),
    }
}

/// The mode label the status bar shows last.
fn mode_line_of(screen: &str) -> String {
    screen.lines().last().unwrap_or("").to_string()
}

fn mode_line(ui: &Ui) -> String {
    mode_line_of(&ui.screen())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_sets_the_mode_like_shift_tab_and_the_change_is_announced_and_audited() {
    let w = World::new(Vec::new())
        .in_mode(PermissionMode::Manual)
        .with_config("[remote]\nrelay = \"disabled\"\n[permissions]\nallow = [\"shell\"]\n");
    let w = &w;
    w.run(|ui| async move {
        let client = attach(&ui).await;
        client.send(set_mode("sm1", "auto"));
        ui.wait_until("auto mode", |s| {
            s.lines().last().unwrap_or("").contains("auto mode on")
        })
        .await;
        ui.wait_for("mode set to auto mode from test-laptop").await;
        ui.wait_for("auto mode sets aside these broad allow rules")
            .await;
        // Asking for the mode it already has says nothing more.
        client.send(set_mode("sm2", "auto"));
        client.send(set_mode("sm3", "acceptEdits"));
        ui.wait_for("mode set to accept edits from test-laptop")
            .await;
        assert_eq!(
            ui.screen().matches("mode set to auto").count(),
            1,
            "{}",
            ui.screen()
        );
        client.stop();
    })
    .await;
    let rules = rules(w);
    assert_eq!(rules.iter().filter(|r| *r == "mode_change").count(), 2);
    let ledger = w.ledger_text();
    assert!(ledger.contains(r#""to":"auto""#), "{ledger}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_cannot_enter_afk_while_the_guardian_is_off_and_the_mode_never_moves() {
    let w = World::new(Vec::new())
        .in_mode(PermissionMode::Auto)
        .with_config(DIRECT_ONLY);
    let w = &w;
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        ui.send("/guardian-disable");
        ui.wait_for_live_prompt("Turn the guardian off for this session?")
            .await;
        ui.type_text("y");
        ui.wait_for("guardian off for this session").await;
        client.send(set_mode("sm1", "afk"));
        let text = until(&mut client, |e| match e {
            ClientEvent::Notice { text, .. } if text.contains("re-enable it at the host") => {
                Some(text.clone())
            }
            _ => None,
        })
        .await;
        assert!(text.contains("guardian is disabled"), "{text}");
        ui.idle().await;
        assert!(mode_line(&ui).contains("auto mode on"), "{}", ui.screen());
        client.stop();
    })
    .await;
    let rules = rules(w);
    assert!(
        rules.iter().any(|r| r == "mode_change_refused"),
        "{rules:?}"
    );
    assert!(!rules.iter().any(|r| r == "mode_change"), "{rules:?}");
    assert!(!w.ledger_text().contains(r#""to":"afk""#));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_cannot_pick_dont_ask_or_an_unknown_mode() {
    let w = World::new(Vec::new())
        .in_mode(PermissionMode::Manual)
        .with_config(DIRECT_ONLY);
    let w = &w;
    w.run(|ui| async move {
        let mut client = attach(&ui).await;
        for (id, mode) in [("a", "dontAsk"), ("b", "bogus")] {
            client.send(set_mode(id, mode));
            until(&mut client, |e| match e {
                ClientEvent::Notice { text, .. } if text.contains("not a mode a device") => {
                    Some(())
                }
                _ => None,
            })
            .await;
        }
        // The current mode is a no-op with no notice.
        client.send(set_mode("c", "manual"));
        // The wake-up comes from the network task; the no-op has no event to await.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!ui.screen().contains("mode set to"), "{}", ui.screen());
        assert!(mode_line(&ui).contains("manual"), "{}", ui.screen());
        client.stop();
    })
    .await;
    let refused = rules(w)
        .iter()
        .filter(|r| *r == "mode_change_refused")
        .count();
    assert_eq!(refused, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_entering_afk_denies_the_open_dialog_and_leaving_it_is_reviewed() {
    let w = World::new(vec![
        tool_turn(
            "c1",
            "write",
            json!({"path": "notes.txt", "content": "hello"}),
        ),
        text_turn("all done"),
    ])
    .in_mode(PermissionMode::Manual)
    .with_config(DIRECT_ONLY);
    let w = &w;
    w.run(|ui| async move {
        let client = attach(&ui).await;
        ui.send("make a note");
        ui.wait_for_prompt("Allow write?").await;
        client.send(set_mode("sm1", "afk"));
        ui.wait_for("open prompt(s) answered as denied").await;
        ui.wait_for("all done").await;
        ui.idle().await;
        assert!(mode_line(&ui).contains("AFK mode on"), "{}", ui.screen());
        client.send(set_mode("sm2", "manual"));
        ui.wait_for("AFK mode off. Reviewing what happened").await;
        ui.wait_until("manual", |s| {
            let last = s.lines().last().unwrap_or("");
            last.contains("manual") && !last.contains("AFK mode on")
        })
        .await;
        client.stop();
    })
    .await;
    assert!(!w.work.join("notes.txt").exists());
    let ledger = w.ledger_text();
    assert!(ledger.contains(r#""kind":"afk","on":true"#), "{ledger}");
    assert!(ledger.contains(r#""remote":{"node""#), "{ledger}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_leaving_afk_mid_turn_defers_the_review_to_the_turn_end() {
    let w = World::new(vec![
        tool_turn("c1", "shell", json!({"command": "sleep 5"})),
        text_turn("all done"),
    ])
    .in_mode(PermissionMode::Manual)
    .with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        let client = attach(&ui).await;
        client.send(set_mode("sm0", "afk"));
        ui.wait_until("AFK mode", |s| mode_line_of(s).contains("AFK mode on"))
            .await;
        ui.send("wait a bit");
        ui.wait_until("a running shell", |s| s.contains("sleep 5"))
            .await;
        client.send(set_mode("sm1", "manual"));
        ui.wait_for("the stretch is reviewed when this work ends")
            .await;
        ui.wait_for("AFK mode off. Reviewing what happened").await;
        ui.wait_for("all done").await;
        client.stop();
    })
    .await;
}
