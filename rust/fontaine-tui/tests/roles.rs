//! The roles screen driven through the whole interface: a role saved from the screen reaches the
//! user file, the running session and the next request, against scratch directories and a
//! `wiremock` endpoint.

mod common;

use common::routed::{Route, Turn, start};
use common::{Ui, World};
use ratatui::crossterm::event::KeyCode;

async fn screen_open(ui: &Ui) {
    ui.wait_until("the roles screen", |_| {
        ui.live().contains("+ add role") && ui.live().contains("built-in")
    })
    .await;
}

async fn screen_closed(ui: &Ui) {
    ui.wait_until("the roles screen to close", |_| {
        !ui.live().contains("+ add role")
    })
    .await;
}

/// Whether any request the endpoint got offers the `advisor` tool.
async fn advisor_offered(server: &wiremock::MockServer, since: usize) -> bool {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .skip(since)
        .filter(|r| r.url.path() == "/chat/completions")
        .any(|r| {
            let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap_or_default();
            body["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|tool| tool["function"]["name"] == "advisor" || tool["name"] == "advisor")
        })
}

async fn completions(server: &wiremock::MockServer) -> usize {
    server.received_requests().await.unwrap_or_default().len()
}

#[tokio::test(flavor = "multi_thread")]
async fn defining_and_deleting_advisor_reaches_the_file_and_the_next_request() {
    let server = start(vec![Route::new(
        "first",
        vec![Turn::text("one"), Turn::text("two")],
    )])
    .await;
    let w = World::routed(&server.uri(), "");
    let after_first = std::cell::Cell::new(0usize);
    w.run(|ui| {
        let server = &server;
        let after_first = &after_first;
        async move {
            ui.idle().await;
            ui.send("/roles");
            screen_open(&ui).await;
            let shown = ui.live();
            assert!(
                shown.contains("advisor") && shown.contains("not defined"),
                "{shown}"
            );
            // The guardian's row, then main, critique, setup, compaction, advisor.
            for _ in 0..5 {
                ui.press(KeyCode::Down);
            }
            ui.press(KeyCode::Tab);
            ui.wait_for("+ add entry   defines the role").await;
            ui.press(KeyCode::Char('a'));
            ui.wait_for("add an entry to advisor").await;
            ui.type_text("scripted");
            ui.press(KeyCode::Enter);
            ui.wait_until("the entry", |_| ui.live().contains("new"))
                .await;
            ui.press(KeyCode::Enter);
            ui.wait_for("saved role `advisor`").await;
            ui.press(KeyCode::Esc);
            screen_closed(&ui).await;

            ui.send("first");
            ui.wait_for("one").await;
            after_first.set(completions(server).await);
            assert!(
                advisor_offered(server, 0).await,
                "the advisor tool is offered"
            );

            ui.send("/roles advisor");
            ui.wait_for("+ add entry").await;
            ui.press(KeyCode::Esc);
            ui.press(KeyCode::Char('d'));
            ui.wait_for("Delete role `advisor`?").await;
            ui.press(KeyCode::Char('y'));
            ui.wait_for("deleted role `advisor`; the advisor tool is off")
                .await;
            ui.press(KeyCode::Esc);
            screen_closed(&ui).await;
            ui.send("again");
            ui.wait_for("two").await;
        }
    })
    .await;
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(!settings.contains("advisor"), "{settings}");
    assert!(
        !advisor_offered(&server, after_first.get()).await,
        "the advisor tool is gone from the next request"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_role_lands_in_the_user_file() {
    let server = start(vec![]).await;
    let w = World::routed(&server.uri(), "");
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/roles");
        screen_open(&ui).await;
        ui.press(KeyCode::Char('a'));
        ui.type_text("fast");
        ui.press(KeyCode::Enter);
        ui.wait_for("+ add entry").await;
        ui.press(KeyCode::Char('a'));
        ui.wait_for("add an entry to fast").await;
        ui.type_text("scripted");
        ui.press(KeyCode::Enter);
        ui.press(KeyCode::Enter);
        ui.wait_for("saved role `fast`").await;
    })
    .await;
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(
        settings.contains("[models.roles]") && settings.contains("fast = [\"mock/scripted\"]"),
        "{settings}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_config_panel_row_for_the_roles_opens_the_screen() {
    let server = start(vec![]).await;
    let w = World::routed(&server.uri(), "");
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/config");
        ui.wait_for("Settings · key").await;
        ui.type_text("models.roles");
        ui.wait_until("the filtered row", |_| {
            ui.live().contains("models.roles  none")
        })
        .await;
        ui.press(KeyCode::Enter);
        screen_open(&ui).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_only_the_files_model_key_names_is_not_deleted() {
    let server = start(vec![]).await;
    let w = World::routed(
        &server.uri(),
        "\n[models.roles]\ncoding = [\"mock/scripted\"]\n",
    );
    let path = w.user_config.clone();
    w.run(|ui| {
        let path = path.clone();
        async move {
            ui.idle().await;
            // The file changes under the session, as `/model` leaves it: the merged
            // configuration does not know.
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(
                &path,
                text.replace("model = \"mock/scripted\"\n", "model = \"coding\"\n"),
            )
            .unwrap();
            ui.send("/roles");
            screen_open(&ui).await;
            // The guardian's row, then main, critique, setup, compaction, advisor, fallback,
            // coding.
            for _ in 0..7 {
                ui.press(KeyCode::Down);
            }
            ui.press(KeyCode::Char('d'));
            ui.wait_for("Delete role `coding`?").await;
            ui.press(KeyCode::Char('y'));
            ui.wait_for("is still named by").await;
            assert!(ui.live().contains("[model] model"), "{}", ui.live());
        }
    })
    .await;
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(
        settings.contains("coding = [\"mock/scripted\"]"),
        "{settings}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cycle_through_main_after_the_model_command_is_refused_and_the_file_is_untouched() {
    let server = start(vec![]).await;
    let w = World::routed(
        &server.uri(),
        "\n[models.roles]\ncoding = [\"mock/scripted\"]\n",
    );
    let before = std::cell::RefCell::new(String::new());
    w.run(|ui| {
        let before = &before;
        let path = w.user_config.clone();
        async move {
            ui.idle().await;
            ui.send("/model coding");
            ui.wait_for("model is now mock/scripted").await;
            *before.borrow_mut() = std::fs::read_to_string(&path).unwrap();
            assert!(
                before.borrow().contains("model = \"coding\""),
                "{}",
                before.borrow()
            );
            ui.send("/roles coding");
            ui.wait_for("+ add entry").await;
            ui.press(KeyCode::Char('a'));
            ui.wait_for("add an entry to coding").await;
            ui.type_text("$main");
            ui.press(KeyCode::Enter);
            ui.press(KeyCode::Enter);
            ui.wait_for("reaches itself").await;
        }
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(&w.user_config).unwrap(),
        *before.borrow()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_roles_dialog_pins_and_unsets_the_guardians_model() {
    let server = start(vec![Route::new("first", vec![Turn::text("one")])]).await;
    let w = World::routed(&server.uri(), "");
    let path = w.user_config.clone();
    w.run(|ui| {
        let path = path.clone();
        async move {
            ui.idle().await;
            ui.send("/roles");
            screen_open(&ui).await;
            let shown = ui.live();
            assert!(shown.contains("session"), "{shown}");
            assert!(shown.contains("guardian model"), "{shown}");
            // The dialog opens on the guardian's row, which holds no model yet.
            ui.press(KeyCode::Tab);
            ui.wait_for("unset: the validated default").await;
            ui.press(KeyCode::Char('a'));
            ui.wait_for("the guardian's model · running").await;
            ui.type_text("scripted");
            ui.press(KeyCode::Enter);
            ui.wait_for("1  mock/scripted").await;
            ui.press(KeyCode::Enter);
            ui.wait_for("guardian is now mock/scripted").await;
            ui.press(KeyCode::Esc);
            screen_closed(&ui).await;
            ui.send("/status");
            ui.wait_for("guardian: mock/scripted").await;
            let settings = std::fs::read_to_string(&path).unwrap();
            assert!(settings.contains("model = \"mock/scripted\""), "{settings}");

            // `u` on the guardian's draft clears `[guardian] model` again.
            ui.send("/roles");
            screen_open(&ui).await;
            ui.press(KeyCode::Tab);
            ui.wait_for("+ choose a model").await;
            ui.press(KeyCode::Char('u'));
            ui.wait_for(
                "removed `[guardian] model` from your settings; the guardian runs on mock/scripted",
            )
            .await;
            ui.press(KeyCode::Esc);
            screen_closed(&ui).await;
        }
    })
    .await;
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(!settings.contains("guardian"), "{settings}");
}
