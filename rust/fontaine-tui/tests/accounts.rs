//! The accounts screen driven through the whole interface: listing, adding, signing in with a
//! key, logging out and removing, all against scratch directories and `wiremock` endpoints.

mod common;

use common::routed::{Route, Turn, start};
use common::{Ui, World};
use ratatui::crossterm::event::KeyCode;
use serde_json::json;

async fn dialog_open(ui: &Ui) {
    ui.wait_until("the accounts screen", |_| ui.live().contains("accounts"))
        .await;
}

async fn dialog_closed(ui: &Ui) {
    ui.wait_until("the accounts screen to close", |_| {
        !ui.live().contains("Enter log in")
    })
    .await;
}

fn credentials(w: &World) -> String {
    std::fs::read_to_string(w.data.join("credentials.toml")).unwrap_or_default()
}

const WORK: &str = "\n[accounts.work]\nkind = \"anthropic\"\n";

#[tokio::test(flavor = "multi_thread")]
async fn the_dialog_lists_the_accounts_and_stores_a_key_without_showing_it() {
    let w = World::routed("http://127.0.0.1:9", WORK);
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/login");
        dialog_open(&ui).await;
        let shown = ui.live();
        assert!(
            shown.contains("mock") && shown.contains("openai-compatible"),
            "{shown}"
        );
        assert!(
            shown.contains("work") && shown.contains("not signed in"),
            "{shown}"
        );
        assert!(shown.contains("+ add account"), "{shown}");

        ui.press(KeyCode::Down);
        ui.press(KeyCode::Enter);
        ui.wait_for("API key for `work`").await;
        ui.type_text("sk-secret-1");
        ui.wait_for("•••••••••••").await;
        assert!(!ui.screen().contains("sk-secret"), "{}", ui.screen());
        ui.press(KeyCode::Enter);
        ui.wait_for("stored the key for `work`").await;
        assert!(!ui.screen().contains("sk-secret"), "{}", ui.screen());
        ui.press(KeyCode::Char(' '));
        ui.wait_until("the list", |_| ui.live().contains("key stored"))
            .await;
        ui.press(KeyCode::Esc);
        dialog_closed(&ui).await;
        // Nothing the dialog took went to the message box.
        assert!(!ui.live().contains("sk-"), "{}", ui.live());
    })
    .await;
    let stored = credentials(&w);
    assert!(
        stored.contains("[accounts.work]") && stored.contains("sk-secret-1"),
        "{stored}"
    );
    assert!(!w.ledger_text().contains("sk-secret"));
    assert!(
        !std::fs::read_to_string(&w.user_config)
            .unwrap()
            .contains("sk-secret"),
        "the settings file never holds a key"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_external_cli_account_checks_the_cli_and_never_asks_for_a_key() {
    let missing = if cfg!(windows) {
        "C:\\\\nonexistent\\\\claude.exe"
    } else {
        "/nonexistent/claude"
    };
    let account =
        format!("\n[accounts.claude]\nkind = \"claude-subscription\"\ncli_path = \"{missing}\"\n");
    let w = World::routed("http://127.0.0.1:9", &account);
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/login");
        dialog_open(&ui).await;
        let shown = ui.live();
        assert!(shown.contains("external CLI"), "{shown}");
        ui.press(KeyCode::Esc);
        dialog_closed(&ui).await;
        ui.send("/login claude");
        // The check runs the CLI; its failure is shown as a sentence, with no key prompt.
        ui.wait_for("could not be started").await;
        let shown = ui.screen();
        assert!(!shown.contains("API key for"), "{shown}");
        assert!(!shown.contains("RequestError"), "{shown}");
    })
    .await;
    assert!(
        credentials(&w).is_empty(),
        "an external-login account stores nothing"
    );
}

/// A world with a `claude` account on the double, signed out unless `scenario` says otherwise,
/// and the CLI profile directory that holds the scenario and the log.
fn signed_out_claude(scenario: serde_json::Value) -> (World, tempfile::TempDir) {
    let profile = tempfile::tempdir().unwrap();
    std::fs::write(profile.path().join("double.json"), scenario.to_string()).unwrap();
    let account = format!(
        "\n[accounts.claude]\nkind = \"claude-subscription\"\ncli_path = {:?}\nclaude_config_dir = {:?}\n",
        common::claude_double().to_string_lossy(),
        profile.path().to_string_lossy()
    );
    (World::routed("http://127.0.0.1:9", &account), profile)
}

#[tokio::test(flavor = "multi_thread")]
async fn accepting_the_offer_runs_the_login_and_checks_again() {
    let (w, profile) = signed_out_claude(json!({"auth": {"loggedIn": false}}));
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/login claude");
        ui.wait_for("is not signed in. Run").await;
        ui.press(KeyCode::Char('y'));
        // The re-probe finds the signed-in state the login left, so the model picker opens.
        ui.wait_for("sonnet").await;
    })
    .await;
    assert_eq!(common::logins(profile.path()), 1);
    let log = std::fs::read_to_string(profile.path().join("log.jsonl")).unwrap();
    assert!(
        log.contains(r#""argv":["auth","login","--claudeai"]"#),
        "{log}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn declining_the_offer_starts_no_login() {
    let (w, profile) = signed_out_claude(json!({"auth": {"loggedIn": false}}));
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/login claude");
        ui.wait_for("is not signed in. Run").await;
        ui.press(KeyCode::Char('n'));
        ui.wait_for("offers to sign in").await;
    })
    .await;
    assert_eq!(common::logins(profile.path()), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_that_fails_or_changes_nothing_ends_with_one_attempt_and_no_second_offer() {
    for scenario in [
        json!({"auth": {"loggedIn": false}, "login_exit": 1}),
        json!({"auth": {"loggedIn": false}, "login_keeps_signed_out": true}),
    ] {
        let (w, profile) = signed_out_claude(scenario);
        w.run(|ui| async move {
            ui.idle().await;
            ui.send("/login claude");
            ui.wait_for("is not signed in. Run").await;
            ui.press(KeyCode::Char('y'));
            ui.wait_for("the login ended without signing").await;
            assert!(!ui.live().contains("Run `"), "{}", ui.live());
        })
        .await;
        assert_eq!(common::logins(profile.path()), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_can_be_pasted_into_the_masked_field() {
    let w = World::routed("http://127.0.0.1:9", WORK);
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/login work");
        ui.wait_for("API key for `work`").await;
        ui.paste("sk-pasted-9\n");
        ui.wait_for("•••••••••••").await;
        assert!(!ui.screen().contains("sk-pasted"), "{}", ui.screen());
        ui.press(KeyCode::Enter);
        ui.wait_for("stored the key for `work`").await;
    })
    .await;
    assert!(credentials(&w).contains("sk-pasted-9"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_account_opens_the_list_with_an_error_line() {
    let w = World::routed("http://127.0.0.1:9", WORK);
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/login nobody");
        ui.wait_for("unknown account `nobody`").await;
        assert!(ui.live().contains("mock, work"), "{}", ui.live());
    })
    .await;
}

fn openai_models(ids: &[&str]) -> wiremock::ResponseTemplate {
    let data: Vec<_> = ids
        .iter()
        .map(|id| json!({"id": id, "object": "model", "created": 0, "owned_by": "x"}))
        .collect();
    wiremock::ResponseTemplate::new(200).set_body_json(json!({"object": "list", "data": data}))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_added_account_is_saved_logged_in_and_offers_its_models() {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer};
    let gateway = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer k-gw"))
        .respond_with(openai_models(&["gw-small", "gw-large"]))
        .mount(&gateway)
        .await;
    let w = World::routed("http://127.0.0.1:9", "");
    let url = gateway.uri();
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/login");
        dialog_open(&ui).await;
        ui.press(KeyCode::Char('a'));
        ui.wait_for("kind of account").await;
        // Registry order: anthropic, openai, gemini, openai-compatible.
        for _ in 0..3 {
            ui.press(KeyCode::Down);
        }
        ui.press(KeyCode::Enter);
        ui.wait_for("new openai-compatible account").await;
        ui.type_text("gw");
        ui.press(KeyCode::Enter);
        ui.wait_for("base URL:").await;
        ui.press(KeyCode::Enter);
        ui.wait_for("a base URL is required").await;
        ui.type_text(&url);
        ui.press(KeyCode::Enter);
        ui.wait_for("API key for `gw`").await;
        ui.wait_for("added account `gw`").await;
        ui.type_text("k-gw");
        ui.press(KeyCode::Enter);
        ui.wait_for("stored the key for `gw`").await;
        ui.wait_until("the picker", |_| ui.live().contains("type to filter"))
            .await;
        let shown = ui.live();
        assert!(
            shown.contains("gw-small") && shown.contains("gw-large"),
            "{shown}"
        );
        ui.type_text("large");
        ui.press(KeyCode::Enter);
        ui.wait_for("model is now gw/gw-large").await;
    })
    .await;
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(settings.contains("[accounts.gw]"), "{settings}");
    assert!(
        settings.contains(&format!("base_url = \"{}\"", gateway.uri())),
        "{settings}"
    );
    assert!(settings.contains("model = \"gw/gw-large\""), "{settings}");
    assert!(!settings.contains("k-gw"));
    assert!(credentials(&w).contains("k-gw"));
}

#[tokio::test(flavor = "multi_thread")]
async fn log_out_and_remove_ask_first_and_remove_is_refused_for_the_main_account() {
    let w = World::routed("http://127.0.0.1:9", WORK);
    std::fs::write(
        w.data.join("credentials.toml"),
        "[accounts.work]\napi_key = \"sk-work\"\n",
    )
    .unwrap();
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/login");
        dialog_open(&ui).await;
        ui.wait_for("key stored").await;
        ui.press(KeyCode::Down);
        ui.press(KeyCode::Char('o'));
        ui.wait_for("Log out of `work`?").await;
        ui.press(KeyCode::Char('n'));
        ui.wait_until("the list", |_| ui.live().contains("key stored"))
            .await;
        ui.press(KeyCode::Char('o'));
        ui.press(KeyCode::Char('y'));
        ui.wait_for("logged out of `work`").await;
        ui.press(KeyCode::Char(' '));
        ui.wait_until("the list", |_| ui.live().contains("not signed in"))
            .await;

        ui.press(KeyCode::Up);
        ui.press(KeyCode::Char('d'));
        ui.wait_for("Remove account `mock`?").await;
        ui.press(KeyCode::Char('y'));
        ui.wait_for("in use by the main model").await;
        ui.press(KeyCode::Char(' '));

        ui.press(KeyCode::Down);
        ui.press(KeyCode::Char('d'));
        ui.wait_for("Remove account `work`?").await;
        ui.press(KeyCode::Char('y'));
        ui.wait_for("removed account `work`").await;
    })
    .await;
    assert!(!credentials(&w).contains("sk-work"));
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(
        !settings.contains("accounts.work") && settings.contains("accounts.mock"),
        "{settings}"
    );
}

const OTHER: &str = "\n[accounts.other]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9\"\nmodels = [\"second\"]\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_request_made_during_a_notification_turn_is_held_until_the_turn_ends() {
    let server = start(vec![
        Route::new(
            "root task",
            vec![
                Turn::tool(
                    "c1",
                    "agent",
                    json!({"agent_type": "worker", "prompt": "child-A: finish"}),
                ),
                Turn::text("launched"),
                Turn::text("noted the report"),
            ],
        )
        .delay(2, 3000),
        Route::new("child-A", vec![Turn::text("child done")]).delay(0, 1500),
    ])
    .await;
    let w = World::routed(
        &server.uri(),
        &format!("{OTHER}{WORK}\n[permissions]\nallow = [\"agent\"]\n"),
    );
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("root task");
        ui.wait_for("launched").await;
        ui.idle().await;
        ui.send("/login work");
        ui.wait_for("API key for `work`").await;
        ui.wait_for("an agent reported back").await;
        ui.type_text("sk-held");
        ui.press(KeyCode::Enter);
        // A turn is running and a modal is open: nothing the idle loop could do, so only a fixed
        // window shows the key was held.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !ui.screen().contains("stored the key"),
            "the turn is still running:\n{}",
            ui.screen()
        );
        ui.wait_for("stored the key for `work`").await;
        assert!(ui.screen().contains("noted the report"), "{}", ui.screen());
    })
    .await;
    assert!(credentials(&w).contains("sk-held"));
}

// ---- editing and renaming an account through the screen ----

async fn close_screen(ui: &Ui) {
    ui.press(KeyCode::Esc);
    dialog_closed(ui).await;
}

fn requests_to(server: &wiremock::MockServer, route: &str) -> Vec<wiremock::Request> {
    futures::executor::block_on(server.received_requests())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.url.path() == route)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_renamed_main_account_keeps_serving_turns_and_moves_the_key_and_the_settings() {
    let server = start(vec![Route::new("hello", vec![Turn::text("answered")])]).await;
    let w = World::routed(&server.uri(), "");
    std::fs::write(
        w.data.join("credentials.toml"),
        "[accounts.mock]\napi_key = \"sk-mock\"\n",
    )
    .unwrap();
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/accounts");
        dialog_open(&ui).await;
        ui.wait_for("mock · openai-compatible").await;
        ui.press(KeyCode::Char('r'));
        ui.wait_for("rename `mock`").await;
        for _ in 0..4 {
            ui.press(KeyCode::Backspace);
        }
        ui.type_text("home");
        ui.press(KeyCode::Enter);
        ui.wait_for("Rename `mock` to `home`?").await;
        ui.press(KeyCode::Char('y'));
        ui.wait_for("renamed account `mock` to `home`").await;
        close_screen(&ui).await;
        ui.send("hello");
        ui.wait_for("answered").await;
    })
    .await;
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(settings.contains("[accounts.home]"), "{settings}");
    assert!(!settings.contains("mock/"), "{settings}");
    assert!(settings.contains("model = \"home/scripted\""), "{settings}");
    let stored = credentials(&w);
    assert!(
        stored.contains("[accounts.home]") && stored.contains("sk-mock"),
        "{stored}"
    );
    assert!(!stored.contains("accounts.mock"), "{stored}");
    assert_eq!(requests_to(&server, "/chat/completions").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_base_url_drops_the_stored_key_and_the_next_request_reaches_the_new_host_without_it()
{
    let old = start(vec![]).await;
    let new = start(vec![Route::new("hello", vec![Turn::text("answered")])]).await;
    let w = World::routed(&old.uri(), "");
    std::fs::write(
        w.data.join("credentials.toml"),
        "[accounts.mock]\napi_key = \"sk-mock\"\n",
    )
    .unwrap();
    let url = new.uri();
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/accounts");
        dialog_open(&ui).await;
        ui.wait_for("mock · openai-compatible").await;
        ui.press(KeyCode::Tab);
        ui.press(KeyCode::Enter);
        ui.wait_for("base_url:").await;
        for _ in 0..60 {
            ui.press(KeyCode::Backspace);
        }
        ui.type_text(&url);
        ui.press(KeyCode::Enter);
        ui.wait_for("stored credential is removed").await;
        ui.press(KeyCode::Char('y'));
        ui.wait_for("base_url saved; the stored key was removed")
            .await;
        ui.press(KeyCode::Esc);
        close_screen(&ui).await;
        ui.send("hello");
        ui.wait_for("answered").await;
    })
    .await;
    assert!(!credentials(&w).contains("sk-mock"), "{}", credentials(&w));
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(
        settings.contains(&format!("base_url = \"{}\"", new.uri())),
        "{settings}"
    );
    assert!(requests_to(&old, "/chat/completions").is_empty());
    let sent = requests_to(&new, "/chat/completions");
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].headers.get("authorization").is_none(),
        "the old key must not reach the new host: {:?}",
        sent[0].headers
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn narrowing_the_models_in_the_editor_narrows_what_the_picker_lists() {
    use wiremock::Mock;
    use wiremock::matchers::{method, path};
    let server = start(vec![]).await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(openai_models(&["other", "scripted", "third"]))
        .mount(&server)
        .await;
    let w = World::routed(&server.uri(), "");
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/accounts");
        dialog_open(&ui).await;
        ui.wait_for("mock · openai-compatible").await;
        ui.press(KeyCode::Char('e'));
        ui.wait_for("only these").await;
        let shown = ui.live();
        assert!(
            shown.contains("[x] scripted") && shown.contains("[ ] third"),
            "{shown}"
        );
        // Two options, then `other`.
        ui.press(KeyCode::Down);
        ui.press(KeyCode::Down);
        ui.press(KeyCode::Char(' '));
        ui.press(KeyCode::Enter);
        ui.wait_for("models limited to other, scripted").await;
        close_screen(&ui).await;
        ui.send("/model");
        ui.wait_until("the picker", |_| ui.live().contains("type to filter"))
            .await;
        let shown = ui.live();
        assert!(
            shown.contains("other") && shown.contains("scripted"),
            "{shown}"
        );
        assert!(!shown.contains("third"), "{shown}");
        assert!(shown.contains("manage accounts…"), "{shown}");
    })
    .await;
    let settings = std::fs::read_to_string(&w.user_config).unwrap();
    assert!(
        settings.contains("models = [\"other\", \"scripted\"]"),
        "{settings}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_renamed_oauth_account_refreshes_and_stores_the_rotated_pair_under_the_new_name_only() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let console = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/auth/device/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-new",
            "refresh_token": "rt-new",
            "expires_in": 3600,
        })))
        .mount(&console)
        .await;
    let gateway = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(openai_models(&["kimi-k3"]))
        .mount(&gateway)
        .await;
    let main = start(vec![]).await;
    let w = World::routed(
        &main.uri(),
        &format!(
            "\n[accounts.go]\nkind = \"opencode-go\"\nbase_url = \"{}\"\n",
            gateway.uri()
        ),
    );
    std::fs::write(
        w.data.join("credentials.toml"),
        format!(
            "[accounts.go.oauth]\naccess = \"at-old\"\nrefresh = \"rt-old\"\nexpires_at = 1\nserver = \"{}\"\n",
            console.uri()
        ),
    )
    .unwrap();
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/accounts go");
        dialog_open(&ui).await;
        ui.wait_for("go · opencode-go").await;
        ui.press(KeyCode::Esc);
        ui.press(KeyCode::Char('r'));
        ui.wait_for("rename `go`").await;
        for _ in 0..2 {
            ui.press(KeyCode::Backspace);
        }
        ui.type_text("edge");
        ui.press(KeyCode::Enter);
        ui.wait_for("Rename `go` to `edge`?").await;
        ui.press(KeyCode::Char('y'));
        ui.wait_for("renamed account `go` to `edge`").await;
        close_screen(&ui).await;
        // Using the renamed account refreshes the expired pair, which is written back under the
        // new name.
        ui.send("/model edge/kimi-k3");
        ui.wait_for("model is now edge/kimi-k3").await;
    })
    .await;
    let stored = credentials(&w);
    assert!(stored.contains("[accounts.edge.oauth]"), "{stored}");
    assert!(stored.contains("rt-new"), "{stored}");
    assert!(!stored.contains("accounts.go"), "{stored}");
    assert!(!stored.contains("rt-old"), "{stored}");
    assert_eq!(requests_to(&console, "/auth/device/token").len(), 1);
    let listing = requests_to(&gateway, "/v1/models");
    assert!(
        listing.iter().any(|r| r
            .headers
            .get("authorization")
            .is_some_and(|v| v.to_str().unwrap_or("") == "Bearer at-new")),
        "{listing:?}"
    );
}
