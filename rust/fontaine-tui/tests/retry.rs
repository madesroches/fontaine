//! Retry budgets in the terminal UI: with no model list entry left to fall through to, a
//! transient throttle spends the full `[retry]` policy, while a list with another entry keeps the
//! short quota budget.

mod common;

use common::World;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn throttling_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).set_body_string("scripted"))
        .mount(&server)
        .await;
    server
}

fn config(url: &str, model: &str) -> String {
    format!(
        "[accounts.mock]\n\
         kind = \"openai-compatible\"\n\
         base_url = \"{url}\"\n\
         models = [\"a\", \"b\"]\n\
         \n\
         [model]\n\
         model = {model}\n\
         \n\
         [retry]\n\
         max_retries = 3\n\
         base_delay_ms = 1\n\
         max_delay_secs = 1\n"
    )
}

async fn requested_models(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).ok()?;
            body["model"].as_str().map(str::to_string)
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_single_model_on_a_throttle_spends_the_full_retry_policy() {
    let server = throttling_server().await;
    let w = World::routed(&server.uri(), "").with_config(&config(&server.uri(), "\"mock/a\""));
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("hello");
        ui.wait_for("scripted").await;
        ui.idle().await;
        assert!(!ui.screen().contains("every model in"), "{}", ui.screen());
    })
    .await;
    let models = requested_models(&server).await;
    assert_eq!(
        models,
        vec!["a"; 4],
        "the single model gets the configured policy: the first attempt and three retries"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_two_entry_list_keeps_the_short_budget_then_spends_the_full_policy() {
    let server = throttling_server().await;
    let w = World::routed(&server.uri(), "")
        .with_config(&config(&server.uri(), "[\"mock/a\", \"mock/b\"]"));
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("hello");
        ui.wait_for("every model in main failed").await;
        ui.idle().await;
        assert!(
            ui.screen()
                .contains("status 429 Too Many Requests: scripted"),
            "{}",
            ui.screen()
        );
    })
    .await;
    let models = requested_models(&server).await;
    assert_eq!(
        models.iter().filter(|m| *m == "a").count(),
        3,
        "the first entry gets the short quota budget: {models:?}"
    );
    assert_eq!(
        models.iter().filter(|m| *m == "b").count(),
        4,
        "the last entry gets the configured policy in full: {models:?}"
    );
}
