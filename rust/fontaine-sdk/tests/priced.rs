//! A guardian on a model billed outside per-token prices reports usage without a cost, even
//! when the provider's response carries one.

#[path = "guardian_common/mod.rs"]
mod common;

use common::{allow, guardian_at, request};
use fontaine_sdk::core::models::CostBasis;
use fontaine_sdk::guardian::Settings;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn adjudicate_with(cost: CostBasis) -> Option<f64> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json({
            let mut body = fontaine_testkit::openai::submit(&allow(0.99));
            body["usage"]["cost"] = json!(0.5);
            body
        }))
        .mount(&server)
        .await;
    let guardian = guardian_at(
        &server.uri(),
        "go/scripted",
        Settings {
            cost,
            cache: false,
            ..Settings::default()
        },
    );
    let result = guardian.adjudicate(&request("ls", false)).await;
    assert_eq!(result.usage.input_tokens, Some(100));
    result.usage.cost.map(|cost| cost.total)
}

#[tokio::test]
async fn a_priced_guardian_reports_the_cost_the_provider_sent() {
    assert_eq!(adjudicate_with(CostBasis::Billed).await, Some(0.5));
}

#[tokio::test]
async fn an_unpriced_guardian_reports_usage_without_a_cost() {
    assert_eq!(adjudicate_with(CostBasis::Unpriced).await, None);
}
