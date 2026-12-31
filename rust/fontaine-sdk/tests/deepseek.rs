//! A `deepseek` account against a `wiremock` stand-in for DeepSeek's API: the registry-reachable
//! behaviour, which is what holds at either rate tier. The pinned peak and off-peak totals are the
//! module's own unit tests.

#[path = "core_common/mod.rs"]
mod common;

use std::ffi::OsString;

use common::World;
use fontaine_sdk::core::agent::build_guardian;
use fontaine_sdk::core::models::{
    self, CostBasis, FALLBACK_MAX_OUTPUT_TOKENS, GuardianModel, ModelHandle, ResolveParams,
};
use fontaine_sdk::guardian::{
    AdjudicationRequest, Decision, EnvironmentConfig, Profile, RuleConfig, SessionFacts,
    ToolCallSummary,
};
use fontaine_testkit::{guardian, openai};
use rig_core::completion::CompletionRequest;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-deepseek-test";

fn env(name: &str) -> Option<OsString> {
    (name == "DEEPSEEK_KEY").then(|| OsString::from(KEY))
}

fn world(server: &MockServer) -> World {
    let w = World::new();
    w.user_file(&format!(
        "[accounts.ds]\nkind = \"deepseek\"\nbase_url = \"{}\"\napi_key_env = \"DEEPSEEK_KEY\"\n\
models = [\"deepseek-flash\", \"deepseek-v4.1-flash\"]\n",
        server.uri()
    ));
    w
}

async fn resolve(w: &World, model: &str) -> ModelHandle {
    let config = w.load().unwrap();
    let reference = format!("ds/{model}");
    models::resolve(&ResolveParams {
        config: &config,
        data_dir: &w.data,
        env: std::sync::Arc::new(env),
        model_override: Some(&reference),
        session_id: None,
    })
    .await
    .unwrap()
    .main
}

/// A DeepSeek reply: token counts only, with cached input under DeepSeek's own counters.
fn reply() -> Value {
    json!({
        "id": "c1",
        "object": "chat.completion",
        "created": 1,
        "model": "deepseek-flash",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                     "finish_reason": "stop"}],
        "usage": {
            "prompt_tokens": 1000,
            "completion_tokens": 500,
            "total_tokens": 1500,
            "prompt_cache_hit_tokens": 200,
            "prompt_cache_miss_tokens": 800,
            "prompt_tokens_details": {"cached_tokens": 200},
            "completion_tokens_details": {"reasoning_tokens": 100}
        }
    })
}

async fn answer(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply()))
        .mount(server)
        .await;
}

fn authorization(request: &wiremock::Request) -> Option<String> {
    request
        .headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

#[tokio::test]
async fn a_token_only_reply_is_priced_from_the_catalog() {
    let server = MockServer::start().await;
    answer(&server).await;
    let handle = resolve(&world(&server), "deepseek-flash").await;
    assert!(handle.priced());
    assert_eq!(handle.cost_basis(), CostBasis::Billed);

    let reply = handle
        .completion
        .call(CompletionRequest::new("hi"))
        .await
        .unwrap();
    assert!(reply.usage.cost.is_some(), "the catalog leaves a cost");
    assert_eq!(reply.usage.cached_input_tokens, Some(200));
}

#[tokio::test]
async fn a_listed_id_takes_the_catalogs_facts_and_price() {
    let server = MockServer::start().await;
    answer(&server).await;
    let handle = resolve(&world(&server), "deepseek-flash").await;
    let spec = handle
        .completion
        .spec()
        .expect("the catalog lists deepseek-flash");
    assert_eq!(spec.context_window, Some(1_048_576));
    assert_eq!(spec.max_output_tokens, Some(393_216));
    assert!(!handle.supported_efforts().is_empty());
    assert_eq!(handle.facts_notice, None);
    assert_eq!(handle.turn_max_tokens(None), Some(393_216));

    handle
        .completion
        .call(CompletionRequest::new("hi"))
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    let request = requests
        .iter()
        .find(|r| r.url.path() == "/chat/completions")
        .expect("a request reached the endpoint");
    assert_eq!(
        authorization(request).as_deref(),
        Some("Bearer sk-deepseek-test")
    );
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], "deepseek-flash", "{body}");
}

#[tokio::test]
async fn an_unlisted_id_stays_unlisted() {
    let server = MockServer::start().await;
    let handle = resolve(&world(&server), "deepseek-v4.1-flash").await;
    assert!(handle.completion.spec().is_none());
    assert!(!handle.priced());
    assert_eq!(handle.facts_notice, None);
    assert_eq!(
        handle.turn_max_tokens(None),
        Some(FALLBACK_MAX_OUTPUT_TOKENS)
    );
}

#[tokio::test]
async fn openai_compatible_at_the_same_endpoint_stays_unpriced() {
    let server = MockServer::start().await;
    answer(&server).await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.compat]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\n\
api_key_env = \"DEEPSEEK_KEY\"\nmodels = [\"deepseek-flash\"]\n",
        server.uri()
    ));
    let config = w.load().unwrap();
    let handle = models::resolve(&ResolveParams {
        config: &config,
        data_dir: &w.data,
        env: std::sync::Arc::new(env),
        model_override: Some("compat/deepseek-flash"),
        session_id: None,
    })
    .await
    .unwrap()
    .main;
    assert!(!handle.priced());
    assert_eq!(handle.cost_basis(), CostBasis::Billed);
    let reply = handle
        .completion
        .call(CompletionRequest::new("hi"))
        .await
        .unwrap();
    assert_eq!(reply.usage.cost, None);
}

fn guardian_request() -> AdjudicationRequest {
    AdjudicationRequest {
        task_intent: "Run the tests".into(),
        recent_user_messages: vec!["Run the tests".into()],
        screen_intent: None,
        later_user_messages: Vec::new(),
        whole_intent: None,
        screen_history: None,
        agent_message_before_reply: None,
        project_instructions: None,
        environment: EnvironmentConfig::expand(&[]),
        rules: RuleConfig::expand(&[], &[], &[]),
        tool_call: ToolCallSummary {
            tool: "shell".into(),
            args_digest: "digest".into(),
            args: json!({"command": "cargo test"}),
            destructive: false,
            critical_deletions: vec![],
            annotations: None,
        },
        session_facts: SessionFacts::default(),
        hook_context: vec![],
        prior_denials: vec![],
    }
}

#[tokio::test]
async fn the_guardians_forced_call_turns_thinking_off_beside_its_tool_choice() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(openai::submit(&guardian::allow(0.95))),
        )
        .mount(&server)
        .await;
    let w = world(&server);
    let config = w.load().unwrap();
    let handle = resolve(&w, "deepseek-flash").await;
    assert_eq!(
        handle.thinking_off,
        Some(json!({"thinking": {"type": "disabled"}}))
    );

    let guardian = build_guardian(Some(&GuardianModel::Ready(handle)), &config, Profile::Full);
    let result = guardian.adjudicate(&guardian_request()).await;
    assert_eq!(result.fail_closed, None, "{}", result.explanation);
    assert_eq!(result.decision, Decision::Allow);

    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["thinking"]["type"], "disabled", "{body}");
    assert_eq!(body["tool_choice"], "required", "{body}");
}
