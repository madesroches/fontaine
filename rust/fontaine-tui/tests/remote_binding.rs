//! Bindings end to end: `/remote-control-project` and `/remote-control-session` in the terminal UI
//! with a controller (the Android app's side) pairing and being dialed back over loopback. The
//! host finds the controller through an in-memory address lookup, standing in for the relay's.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Ui, World};
use fontaine_remote::{
    BindingScope, ClientEvent, Controller, ControllerBinding, ControllerEvent, ControllerStore,
    HostBinding, MemoryControllerStore, MemoryLookup, RelayMode, ResumePoints, SessionKey,
    StoredBinding, Ticket,
};
use fontaine_tui::DriveOptions;
use fontaine_tui::remote::FileStore;
use ratatui::crossterm::event::KeyCode;

const DIRECT_ONLY: &str = "[remote]\nrelay = \"disabled\"\n";

fn project_of(w: &World) -> String {
    std::fs::canonicalize(&w.work)
        .unwrap()
        .display()
        .to_string()
}

fn rules(w: &World) -> Vec<String> {
    w.audit()
        .iter()
        .filter(|r| r["tool"] == "remote")
        .filter_map(|r| r["rule"].as_str().map(String::from))
        .collect()
}

async fn controller_in(store: Arc<MemoryControllerStore>, lookup: &MemoryLookup) -> Controller {
    let controller =
        Controller::start(store, RelayMode::Disabled, "Pixel", ResumePoints::default())
            .await
            .expect("the controller starts");
    lookup.set_endpoint_info(controller.addr());
    controller
}

async fn next_event(controller: &mut Controller) -> ControllerEvent {
    tokio::time::timeout(Duration::from_secs(40), controller.events.recv())
        .await
        .expect("a controller event in time")
        .expect("the controller is running")
}

async fn until_up(controller: &mut Controller) -> SessionKey {
    loop {
        if let ControllerEvent::SessionUp { session, .. } = next_event(controller).await {
            return session;
        }
    }
}

async fn until_down(controller: &mut Controller) {
    loop {
        if matches!(
            next_event(controller).await,
            ControllerEvent::SessionDown(_)
        ) {
            return;
        }
    }
}

/// Runs `line`, copies the ticket its dialog shows and closes the dialog.
async fn ticket_from(ui: &Ui, line: &str) -> Ticket {
    let seen = ui.clipboard().len();
    ui.send(line);
    ui.wait_until("the ticket dialog", |_| ui.live().contains("Remote ticket"))
        .await;
    ui.press(KeyCode::Char('c'));
    ui.wait_until("a copied ticket", |_| ui.clipboard().len() > seen)
        .await;
    let ticket = Ticket::parse(&ui.clipboard().pop().unwrap()).expect("a ticket");
    ui.press(KeyCode::Enter);
    ui.wait_until("the dialog to close", |_| {
        !ui.live().contains("Remote ticket")
    })
    .await;
    ticket
}

/// Pairs the controller on the ticket the line shows, confirming at the host.
async fn bind_with(ui: &Ui, controller: &mut Controller, line: &str) -> SessionKey {
    let ticket = ticket_from(ui, line).await;
    controller.pair(ticket);
    ui.wait_for_live_prompt("Pair this device?").await;
    ui.press(KeyCode::Char('y'));
    until_up(controller).await
}

/// A controller store that knows `host`'s binding, as it would after pairing.
fn known_to(store: &MemoryControllerStore, host: &HostBinding, project: &str) {
    store
        .update_bindings(&mut |list| {
            list.upsert(ControllerBinding {
                id: host.id,
                public_key: host.public_key(),
                host_label: "box".into(),
                project: "work".into(),
                project_path: project.into(),
                scope: BindingScope::Project,
                created_at: 1,
                last_seen: 1,
            })
        })
        .unwrap();
}

/// Writes a project binding for `controller` straight into the host's file.
fn seed(w: &World, project: &str, controller: &Controller) -> HostBinding {
    let binding = HostBinding::mint(
        controller.node_id(),
        "Pixel".into(),
        BindingScope::Project,
        1,
    );
    FileStore::new(&w.data)
        .update_bindings(&mut |list| list.replace(StoredBinding::new(project, &binding)))
        .unwrap();
    binding
}

fn options(lookup: &MemoryLookup) -> DriveOptions {
    DriveOptions {
        remote_lookup: Some(lookup.clone()),
        ..DriveOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_binding_is_stored_owner_only_audited_and_never_leaks_its_key() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let store = Arc::new(MemoryControllerStore::default());
    let mut controller = controller_in(store.clone(), &lookup).await;
    w.run_with(options(&lookup), |ui, _| async move {
        bind_with(&ui, &mut controller, "/remote-control-project").await;
        ui.wait_until("the project status", |s| s.contains("⇄ Pixel"))
            .await;
        ui.send("/remote status");
        ui.wait_for("project binding").await;
    })
    .await;
    let file = std::fs::read_to_string(w.data.join("remote_bindings.json")).unwrap();
    let project = project_of(&w);
    // The file is JSON, so a Windows path appears with its backslashes escaped.
    let escaped = project.replace('\\', "\\\\");
    assert!(file.contains(&escaped), "{file}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(w.data.join("remote_bindings.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "the bindings are owner-only");
    }
    let secret = FileStore::new(&w.data)
        .binding_for(&project)
        .unwrap()
        .unwrap()
        .signing_key;
    for text in [
        std::fs::read_to_string(
            w.data
                .join("audit")
                .join(format!("{}.jsonl", w.session_id())),
        )
        .unwrap(),
        w.ledger_text(),
    ] {
        assert!(!text.contains(&secret), "the signing key reached a record");
    }
    let rules = rules(&w);
    assert!(rules.iter().any(|r| r == "binding_created"), "{rules:?}");
    assert!(
        rules.iter().any(|r| r == "controller_connected"),
        "{rules:?}"
    );
    assert_eq!(store.bindings().unwrap().bindings.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_session_in_the_bound_project_turns_remote_control_on_by_itself() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let store = Arc::new(MemoryControllerStore::default());
    let mut controller = controller_in(store.clone(), &lookup).await;
    let binding = seed(&w, &project_of(&w), &controller);
    known_to(&store, &binding, &project_of(&w));
    w.run_with(options(&lookup), |ui, _| async move {
        ui.wait_until("the bound status", |s| {
            s.lines().any(|l| {
                let l = l.trim_end();
                l.contains("· ⇄ ·") || l.ends_with("· ⇄")
            })
        })
        .await;
        ui.wait_for("this project is bound to Pixel").await;
        until_up(&mut controller).await;
        ui.wait_until("connected", |s| s.contains("⇄ Pixel")).await;
    })
    .await;
    let rules = rules(&w);
    assert!(rules.iter().any(|r| r == "auto_enabled"), "{rules:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_in_an_unbound_path_does_not_turn_it_on() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let controller = controller_in(Arc::default(), &lookup).await;
    seed(&w, "/somewhere/else", &controller);
    w.run_with(options(&lookup), |ui, _| async move {
        ui.idle().await;
        assert!(!ui.screen().contains('⇄'), "{}", ui.screen());
    })
    .await;
    assert!(!rules(&w).iter().any(|r| r == "auto_enabled"));
}

#[tokio::test(flavor = "multi_thread")]
async fn project_off_removes_the_entry_and_closes_the_connection() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let mut controller = controller_in(Arc::default(), &lookup).await;
    w.run_with(options(&lookup), |ui, _| async move {
        bind_with(&ui, &mut controller, "/remote-control-project").await;
        ui.send("/remote-control-project off");
        ui.wait_for("removed this project's binding").await;
        ui.wait_for("remote control off").await;
        until_down(&mut controller).await;
        ui.wait_until("remote control off", |s| !s.contains('⇄'))
            .await;
    })
    .await;
    let list = FileStore::new(&w.data).bindings().unwrap();
    assert!(list.bindings.is_empty(), "{list:?}");
    assert!(rules(&w).iter().any(|r| r == "binding_removed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_address_lookup_a_controller_pairing_is_refused_with_the_relay_notice() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let store = Arc::new(MemoryControllerStore::default());
    let mut controller = controller_in(store.clone(), &MemoryLookup::new()).await;
    w.run(|ui| async move {
        let ticket = ticket_from(&ui, "/remote-control-session").await;
        controller.pair(ticket);
        ui.wait_for("controller bindings need address lookup").await;
        loop {
            if let ControllerEvent::Pairing(ClientEvent::Failed(e)) =
                next_event(&mut controller).await
            {
                assert!(format!("{e:?}").contains("ControllerNeedsRelay"), "{e:?}");
                break;
            }
        }
        assert!(!ui.live().contains("Pair this device?"), "{}", ui.live());
    })
    .await;
    assert!(store.bindings().unwrap().bindings.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bound_project_without_address_lookup_warns_and_stays_off() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let controller = controller_in(Arc::default(), &MemoryLookup::new()).await;
    seed(&w, &project_of(&w), &controller);
    w.run(|ui| async move {
        ui.wait_for("controller bindings need `[remote] relay = \"default\"`")
            .await;
        ui.idle().await;
        assert!(!ui.screen().contains('⇄'), "{}", ui.screen());
    })
    .await;
    assert!(!rules(&w).iter().any(|r| r == "auto_enabled"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_bindings_file_starts_without_remote_control_and_warns() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    std::fs::write(w.data.join("remote_bindings.json"), "{not json").unwrap();
    w.run(|ui| async move {
        ui.wait_for("could not read the project bindings").await;
        assert!(!ui.screen().contains('⇄'), "{}", ui.screen());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_by_label_removes_that_controllers_bindings_in_every_project() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let controller = controller_in(Arc::default(), &MemoryLookup::new()).await;
    seed(&w, "/one", &controller);
    seed(&w, "/two", &controller);
    w.run(|ui| async move {
        ui.send("/remote devices");
        ui.wait_for("/two").await;
        ui.send("/remote revoke Pixel");
        ui.wait_for("revoked Pixel").await;
    })
    .await;
    assert!(
        FileStore::new(&w.data)
            .bindings()
            .unwrap()
            .bindings
            .is_empty()
    );
    assert!(rules(&w).iter().any(|r| r == "binding_removed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_label_shared_by_a_file_and_a_session_controller_removes_nothing() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let mut session_controller = controller_in(Arc::default(), &lookup).await;
    let file_controller = controller_in(Arc::default(), &MemoryLookup::new()).await;
    seed(&w, "/one", &file_controller);
    let w = &w;
    w.run_with(options(&lookup), |ui, _| async move {
        bind_with(&ui, &mut session_controller, "/remote-control-session").await;
        ui.send("/remote revoke Pixel");
        ui.wait_for("controllers match").await;
    })
    .await;
    assert_eq!(
        FileStore::new(&w.data).bindings().unwrap().bindings.len(),
        1
    );
    assert!(!rules(w).iter().any(|r| r == "binding_removed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_label_shared_by_two_session_controllers_removes_nothing() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let mut first = controller_in(Arc::default(), &lookup).await;
    let mut second = controller_in(Arc::default(), &lookup).await;
    let w = &w;
    w.run_with(options(&lookup), |ui, _| async move {
        bind_with(&ui, &mut first, "/remote-control-session").await;
        bind_with(&ui, &mut second, "/remote-control-session").await;
        ui.send("/remote revoke Pixel");
        ui.wait_for("controllers match").await;
    })
    .await;
    assert!(!rules(w).iter().any(|r| r == "binding_removed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offline_revoke_closes_a_connected_controller_on_its_next_frame() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let mut controller = controller_in(Arc::default(), &lookup).await;
    let w = &w;
    w.run_with(options(&lookup), |ui, _| async move {
        let session = bind_with(&ui, &mut controller, "/remote-control-project").await;
        // What `fontaine remote revoke` does, from another process.
        FileStore::new(&w.data)
            .update_bindings(&mut |list| {
                list.remove(&project_of(w)).unwrap();
            })
            .unwrap();
        controller.send(session, fontaine_remote::ClientMsg::Interrupt);
        until_down(&mut controller).await;
        ui.wait_for("was removed").await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_pairing_makes_a_running_session_say_replaced_not_removed() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let mut controller = controller_in(Arc::default(), &lookup).await;
    let w = &w;
    w.run_with(options(&lookup), |ui, _| async move {
        let session = bind_with(&ui, &mut controller, "/remote-control-project").await;
        // Another session in the project re-paired: the file now holds a different id.
        seed(w, &project_of(w), &controller);
        controller.send(session, fontaine_remote::ClientMsg::Interrupt);
        ui.wait_for("replaced by a newer pairing; restart the session to use it")
            .await;
        ui.wait_until("the status", |s| s.contains("⇄ Pixel restart"))
            .await;
        assert!(!ui.screen().contains("was removed"), "{}", ui.screen());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clear_in_a_bound_project_keeps_the_binding_up_and_off_then_clear_stays_off() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let store = Arc::new(MemoryControllerStore::default());
    let mut controller = controller_in(store.clone(), &lookup).await;
    let binding = seed(&w, &project_of(&w), &controller);
    known_to(&store, &binding, &project_of(&w));
    w.run_with(options(&lookup), |ui, _| async move {
        until_up(&mut controller).await;
        ui.send("/clear");
        ui.wait_for("cleared the conversation").await;
        ui.wait_until("still bound", |s| {
            s.lines().any(|l| {
                let l = l.trim_end();
                l.contains("· ⇄ Pixel ·") || l.ends_with("· ⇄ Pixel")
            })
        })
        .await;
        // The endpoint was not replaced, so the controller is not dialed a second time.
        let second = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if matches!(
                    next_event(&mut controller).await,
                    ControllerEvent::SessionUp { .. }
                ) {
                    return;
                }
            }
        })
        .await;
        assert!(second.is_err(), "a clear redialed the controller");
        ui.send("/remote off");
        ui.wait_for("remote control off").await;
        ui.send("/clear");
        ui.wait_for("cleared the conversation").await;
        // Give a wrongly restarted endpoint the time it would need to show itself; its network
        // startup is no in-process event.
        tokio::time::sleep(Duration::from_secs(2)).await;
        ui.idle().await;
        assert!(!ui.live().contains('⇄'), "{}", ui.live());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_in_a_bound_project_runs_the_dialer_and_shows_a_ticket_from_one_endpoint() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let store = Arc::new(MemoryControllerStore::default());
    let mut controller = controller_in(store.clone(), &lookup).await;
    let binding = seed(&w, &project_of(&w), &controller);
    known_to(&store, &binding, &project_of(&w));
    let options = DriveOptions {
        remote: true,
        ..options(&lookup)
    };
    w.run_with(options, |ui, _| async move {
        ui.wait_for("Remote ticket (shown once)").await;
        until_up(&mut controller).await;
        ui.press(KeyCode::Enter);
        ui.wait_until("bound status", |s| {
            s.lines().any(|l| {
                let l = l.trim_end();
                l.contains("· ⇄ Pixel ·") || l.ends_with("· ⇄ Pixel")
            })
        })
        .await;
    })
    .await;
    let enabled = rules(&w)
        .iter()
        .filter(|r| *r == "enabled" || *r == "auto_enabled")
        .count();
    assert_eq!(enabled, 2, "one endpoint, recorded as enabled and as bound");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_removed_remote_verbs_are_refused_with_the_usage() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    w.run(|ui| async move {
        ui.send("/remote on");
        ui.wait_for("usage: /remote off | status").await;
        ui.send("/remote control");
        ui.wait_until("a second usage", |s| {
            s.matches("usage: /remote off | status").count() >= 2
        })
        .await;
        assert!(!ui.screen().contains("Remote ticket"), "{}", ui.screen());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_goodbye_removes_a_session_binding_and_a_project_binding_survives_it() {
    let w = World::new(Vec::new()).with_config(DIRECT_ONLY);
    let lookup = MemoryLookup::new();
    let store = Arc::new(MemoryControllerStore::default());
    let mut controller = controller_in(store.clone(), &lookup).await;
    let seen = store.clone();
    w.run_with(options(&lookup), |ui, _| async move {
        bind_with(&ui, &mut controller, "/remote-control-session").await;
        assert_eq!(seen.bindings().unwrap().bindings.len(), 1);
        ui.send("/remote off");
        until_down(&mut controller).await;
        ui.wait_for("remote control off").await;
        bind_with(&ui, &mut controller, "/remote-control-project").await;
        ui.send("/remote off");
        until_down(&mut controller).await;
    })
    .await;
    let kept = store.bindings().unwrap().bindings;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].scope, BindingScope::Project);
}
