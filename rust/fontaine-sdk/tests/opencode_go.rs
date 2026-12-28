//! An `opencode-go` account against a `wiremock` stand-in for the gateway and the Console:
//! each wire's path and credential placement, listing, billing and the device sign-in.

#[path = "core_common/mod.rs"]
mod common;

use common::{World, no_env};
use fontaine_sdk::core::agent::build_guardian;
use fontaine_sdk::core::config::AccountKind;
use fontaine_sdk::core::credentials::{self, Credentials, OAuthTokens, StoredCredential};
use fontaine_sdk::core::models::{self, GuardianModel, ModelHandle, ResolveParams};
use fontaine_sdk::core::providers::SignInStep;
use fontaine_sdk::core::providers::opencode_go::sign_in_at;
use fontaine_sdk::core::providers::token_source::now_unix;
use fontaine_sdk::core::scanner_stage::{Backend, llm_backend};
use fontaine_sdk::guardian::{
    AdjudicationRequest, Decision, EnvironmentConfig, Profile, RuleConfig, Scan, SessionFacts,
    ToolCallSummary,
};
use fontaine_testkit::{guardian, openai};
use rig_core::completion::CompletionRequest;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SESSION: &str = "11111111-2222-4333-8444-555555555555";

const USAGE: &str = r#"{"usage": {
    "rolling": {"status": "ok", "percent": 12, "resetsAt": "2026-08-12T15:09:04.847Z"},
    "weekly":  {"status": "ok", "percent": 8,  "resetsAt": "2026-08-17T00:00:00.847Z"},
    "monthly": {"status": "rate-limited", "percent": 100, "resetsAt": "2026-08-19T00:31:53.847Z"}
}}"#;

fn signed_in_world(server: &MockServer) -> World {
    signed_in_world_with(server, "")
}

fn signed_in_world_with(server: &MockServer, extra: &str) -> World {
    let w = World::new();
    w.user_file(&format!(
        "[accounts.go]\nkind = \"opencode-go\"\nbase_url = \"{}/\"\n{extra}",
        server.uri()
    ));
    credentials::store_oauth(
        &w.data,
        "go",
        &OAuthTokens {
            access: "at-1".to_string(),
            refresh: "rt-1".to_string(),
            expires_at: now_unix() + 3600,
            extra: Default::default(),
        },
    )
    .unwrap();
    w
}

async fn resolve(w: &World, model: &str) -> Result<ModelHandle, models::ModelError> {
    let config = w.load().unwrap();
    let model = format!("go/{model}");
    models::resolve(&ResolveParams {
        config: &config,
        data_dir: &w.data,
        env: std::sync::Arc::new(no_env),
        model_override: Some(&model),
        session_id: Some(SESSION.to_string()),
    })
    .await
    .map(|resolved| resolved.main)
}

async fn say_hi(handle: &ModelHandle) -> String {
    handle
        .completion
        .call(CompletionRequest::new("hi"))
        .await
        .unwrap()
        .text()
}

async fn gateway() -> MockServer {
    let server = MockServer::start().await;
    let ids: Vec<_> = [
        "kimi-k3",
        "gpt-5.6-luna",
        "claude-haiku-5-5",
        "gemini-4-argon-contributor",
        "deepseek-v4.1-flash",
        "qwen3.7-plus",
        "claude-opus-5-5",
    ]
    .iter()
    .map(|id| json!({"id": id, "object": "model", "created": 1, "owned_by": "go"}))
    .collect();
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": ids,
        })))
        .expect(1)
        .mount(&server)
        .await;
    server
}

async fn only_request(server: &MockServer, route: &str) -> wiremock::Request {
    let all = server.received_requests().await.unwrap();
    let mut hits = all.into_iter().filter(|r| r.url.path() == route);
    let first = hits
        .next()
        .unwrap_or_else(|| panic!("no request reached {route}"));
    assert!(hits.next().is_none(), "{route} was hit twice");
    first
}

fn header<'a>(request: &'a wiremock::Request, name: &str) -> Option<&'a str> {
    request.headers.get(name).and_then(|v| v.to_str().ok())
}

fn common_headers(request: &wiremock::Request) {
    assert!(
        header(request, "user-agent").is_some_and(|ua| ua.starts_with("fontaine/")),
        "{:?}",
        request.headers
    );
    assert_eq!(header(request, "x-opencode-session"), Some(SESSION));
}

#[tokio::test]
async fn chat_models_use_the_chat_route_with_a_bearer_token() {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_body(
            openai::text("hi from chat"),
            "kimi-k3",
            json!({"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3, "cost": 0.4}),
        )))
        .expect(1)
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, "kimi-k3").await.unwrap();
    assert_eq!(handle.kind, AccountKind::named("opencode-go"));
    assert!(
        !handle.priced(),
        "Go is billed against subscription allowances"
    );
    assert!(!handle.catalog_billed());
    assert_eq!(say_hi(&handle).await, "hi from chat");

    let request = only_request(&server, "/openai/v1/chat/completions").await;
    assert_eq!(header(&request, "authorization"), Some("Bearer at-1"));
    common_headers(&request);
}

#[tokio::test]
async fn responses_models_use_the_responses_route_with_a_bearer_token() {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "resp_1", "object": "response", "status": "completed",
            "output": [{"type": "message", "id": "msg_1", "role": "assistant",
                        "status": "completed",
                        "content": [{"type": "output_text", "text": "hi from responses",
                                     "annotations": []}]}],
            "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7},
        })))
        .expect(1)
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, "gpt-5.6-luna").await.unwrap();
    assert_eq!(say_hi(&handle).await, "hi from responses");

    let request = only_request(&server, "/openai/v1/responses").await;
    assert_eq!(header(&request, "authorization"), Some("Bearer at-1"));
    common_headers(&request);
}

#[tokio::test]
async fn messages_models_use_the_anthropic_route_with_an_api_key_header() {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
            "content": [{"type": "text", "text": "hi from messages"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 3, "output_tokens": 4},
        })))
        .expect(1)
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, "claude-haiku-5-5").await.unwrap();
    assert_eq!(say_hi(&handle).await, "hi from messages");

    let request = only_request(&server, "/anthropic/v1/messages").await;
    assert_eq!(header(&request, "x-api-key"), Some("at-1"));
    assert!(header(&request, "authorization").is_none());
    common_headers(&request);
}

#[tokio::test]
async fn gemini_models_use_the_google_route_with_a_key_header_and_no_key_in_the_url() {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path(
            "/google/v1beta/models/gemini-4-argon-contributor:generateContent",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "candidates": [{"content": {"role": "model", "parts": [{"text": "hi from gemini"}]},
                            "finishReason": "STOP"}],
            "usageMetadata": {"promptTokenCount": 1, "candidatesTokenCount": 2,
                              "totalTokenCount": 3},
        })))
        .expect(1)
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, "gemini-4-argon-contributor").await.unwrap();
    assert_eq!(say_hi(&handle).await, "hi from gemini");

    let request = only_request(
        &server,
        "/google/v1beta/models/gemini-4-argon-contributor:generateContent",
    )
    .await;
    assert_eq!(header(&request, "x-goog-api-key"), Some("at-1"));
    assert!(
        request.url.query_pairs().all(|(k, _)| k != "key"),
        "{}",
        request.url
    );
    assert!(header(&request, "authorization").is_none());
    common_headers(&request);
}

#[tokio::test]
async fn listing_goes_to_the_models_route_with_a_bearer_token_and_checks_the_model() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": [{"id": "kimi-k3", "object": "model", "created": 1, "owned_by": "go"}],
        })))
        .expect(1)
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let err = resolve(&w, "not-a-go-model").await.unwrap_err();
    assert!(err.to_string().contains("does not offer model"), "{err}");
    assert!(err.to_string().contains("kimi-k3"), "{err}");
    let request = only_request(&server, "/v1/models").await;
    assert_eq!(header(&request, "authorization"), Some("Bearer at-1"));
}

#[tokio::test]
async fn a_resolved_handle_carries_the_go_quota_source() {
    let server = gateway().await;
    Mock::given(method("GET"))
        .and(path("/v1/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_string(USAGE))
        .expect(1)
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, "kimi-k3").await.unwrap();
    let source = handle
        .quota
        .expect("the account shows its Go subscription quota");
    assert_eq!(source.name(), "opencode-go");
    let quota = source.fetch().await.unwrap();
    let labels: Vec<&str> = quota.windows.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(labels, ["month", "7d", "5h"]);
    assert_eq!(quota.windows[0].used_ratio, 1.0);
    assert_eq!(quota.windows[1].used_ratio, 0.08);
    assert_eq!(quota.windows[2].used_ratio, 0.12);

    let request = only_request(&server, "/v1/usage").await;
    assert_eq!(header(&request, "authorization"), Some("Bearer at-1"));
    common_headers(&request);
}

#[tokio::test]
async fn an_account_that_never_signed_in_says_how_to() {
    let server = MockServer::start().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.go]\nkind = \"opencode-go\"\nbase_url = \"{}\"\n",
        server.uri()
    ));
    let err = resolve(&w, "kimi-k3").await.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("/login go"), "{err}");
}

#[tokio::test]
async fn an_override_sends_a_model_over_the_wire_it_names() {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "kimi-k3",
            "content": [{"type": "text", "text": "hi over messages"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 3, "output_tokens": 4},
        })))
        .expect(1)
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    w.user_file(&format!(
        "[accounts.go]\nkind = \"opencode-go\"\nbase_url = \"{}\"\n\n[accounts.go.wires]\n\"kimi-k3\" = \"messages\"\n",
        server.uri()
    ));
    let handle = resolve(&w, "kimi-k3").await.unwrap();
    assert_eq!(say_hi(&handle).await, "hi over messages");
}

#[tokio::test(start_paused = true)]
async fn sign_in_stores_the_tokens_and_names_the_account() {
    let console = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/auth/device/code"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_code": "dc-1",
            "user_code": "ABCD-1234",
            "verification_uri_complete": "/console/device?user_code=ABCD-1234&client_id=opencode-cli",
            "expires_in": 600,
            "interval": 1,
        })))
        .expect(1)
        .mount(&console)
        .await;
    Mock::given(method("POST"))
        .and(path("/auth/device/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-new",
            "refresh_token": "rt-new",
            "expires_in": 3600,
            "org_id": "org_9",
        })))
        .expect(1)
        .mount(&console)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "usr_1", "email": "me@example.com",
        })))
        .expect(1)
        .mount(&console)
        .await;

    let w = World::new();
    let steps = std::sync::Mutex::new(Vec::new());
    let progress = |step: SignInStep| steps.lock().unwrap().push(step);
    let summary = sign_in_at(
        &console.uri(),
        "go",
        &w.data,
        &Default::default(),
        None,
        &progress,
    )
    .await
    .unwrap();
    assert_eq!(summary, "signed in to OpenCode Go as me@example.com");
    let code = SignInStep::Code {
        verification_url: format!(
            "{}/console/device?user_code=ABCD-1234&client_id=opencode-cli",
            console.uri()
        ),
        user_code: "ABCD-1234".to_string(),
    };
    assert_eq!(*steps.lock().unwrap(), [code, SignInStep::Waiting]);

    let Some(StoredCredential::OAuth(tokens)) = Credentials::load(&w.data).unwrap().account("go")
    else {
        panic!("expected an oauth entry");
    };
    assert_eq!(
        (tokens.access.as_str(), tokens.refresh.as_str()),
        ("at-new", "rt-new")
    );
    assert_eq!(tokens.extra["server"], console.uri());
    assert_eq!(tokens.extra["org_id"], "org_9");
    assert_eq!(tokens.extra["email"], "me@example.com");

    let user = only_request(&console, "/api/user").await;
    assert_eq!(header(&user, "authorization"), Some("Bearer at-new"));
}

#[tokio::test(start_paused = true)]
async fn a_refused_sign_in_stores_nothing() {
    let console = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/auth/device/code"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_code": "dc-1",
            "user_code": "ABCD-1234",
            "verification_uri_complete": "https://opencode.ai/console/device?code=ABCD-1234",
            "expires_in": 600,
            "interval": 1,
        })))
        .mount(&console)
        .await;
    Mock::given(method("POST"))
        .and(path("/auth/device/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "access_denied"})))
        .mount(&console)
        .await;
    let w = World::new();
    let err = sign_in_at(
        &console.uri(),
        "go",
        &w.data,
        &Default::default(),
        None,
        &|_| {},
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("access_denied"), "{err}");
    assert_eq!(Credentials::load(&w.data).unwrap().account("go"), None);
}

#[tokio::test]
async fn a_stored_api_key_is_not_a_sign_in() {
    let w = World::new();
    w.user_file("[accounts.go]\nkind = \"opencode-go\"\n");
    std::fs::write(
        w.data.join("credentials.toml"),
        "[accounts.go]\napi_key = \"sk-abc123\"\n",
    )
    .unwrap();
    let Err(err) = resolve(&w, "kimi-k3").await else {
        panic!("a key is no sign-in");
    };
    assert!(err.to_string().contains("not signed in"), "{err}");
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

/// `body` as the gateway answers for `model`, with its own usage.
fn chat_body(
    mut body: serde_json::Value,
    model: &str,
    usage: serde_json::Value,
) -> serde_json::Value {
    body["id"] = json!("c1");
    body["model"] = json!(model);
    body["usage"] = usage;
    body
}

/// The upstream's refusal of a forced tool call while thinking, unless the request turned
/// thinking off; otherwise a `submit` call carrying `arguments`.
fn thinking_gate(arguments: serde_json::Value) -> impl Fn(&wiremock::Request) -> ResponseTemplate {
    move |request| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        if body["thinking"]["type"] != "disabled" {
            return ResponseTemplate::new(400).set_body_json(json!({
                "error": {"message": "Thinking mode does not support this tool_choice",
                          "type": "invalid_request_error"},
            }));
        }
        ResponseTemplate::new(200).set_body_json(chat_body(
            openai::submit(&arguments),
            "deepseek-v4.1-flash",
            json!({"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3}),
        ))
    }
}

#[tokio::test]
async fn a_thinking_chat_model_can_be_the_guardian() {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(thinking_gate(guardian::allow(0.95)))
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, "deepseek-v4.1-flash").await.unwrap();
    let config = w.load().unwrap();
    let guardian = build_guardian(Some(&GuardianModel::Ready(handle)), &config, Profile::Full);
    let result = guardian.adjudicate(&guardian_request()).await;
    assert_eq!(result.fail_closed, None, "{}", result.explanation);
    assert_eq!(result.decision, Decision::Allow);
}

#[tokio::test]
async fn a_thinking_chat_model_can_be_the_scanner() {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(thinking_gate(
            json!({"verdict": "clean", "reason": "ordinary"}),
        ))
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, "deepseek-v4.1-flash").await.unwrap();
    let Backend::Ready(scanner) = llm_backend(
        Some(&GuardianModel::Ready(handle)),
        std::time::Duration::from_secs(5),
    ) else {
        panic!("the scanner backend is ready");
    };
    assert_eq!(scanner.scan("shell", "build ok").await, Scan::Clean);
}

async fn messages_guardian_body(model: &str) -> serde_json::Value {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": model,
            // rig unforces the output tool for a model that rejects a forced choice, and asks
            // for the JSON as text instead.
            "content": if model == "claude-opus-5-5" {
                json!([{"type": "text", "text": guardian::allow(0.95).to_string()}])
            } else {
                json!([{"type": "tool_use", "id": "tu_1", "name": "submit",
                        "input": guardian::allow(0.95)}])
            },
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 3, "output_tokens": 4},
        })))
        .mount(&server)
        .await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, model).await.unwrap();
    let config = w.load().unwrap();
    let guardian = build_guardian(Some(&GuardianModel::Ready(handle)), &config, Profile::Full);
    let result = guardian.adjudicate(&guardian_request()).await;
    assert_eq!(result.fail_closed, None, "{}", result.explanation);
    let request = only_request(&server, "/anthropic/v1/messages").await;
    serde_json::from_slice(&request.body).unwrap()
}

#[tokio::test]
async fn a_non_claude_messages_model_forces_the_call_with_thinking_disabled() {
    let body = messages_guardian_body("qwen3.7-plus").await;
    assert_eq!(body["tool_choice"]["type"], "any", "{body}");
    assert_eq!(body["thinking"]["type"], "disabled", "{body}");
}

#[tokio::test]
async fn claude_guardian_requests_carry_no_thinking_parameter() {
    for model in ["claude-opus-5-5", "claude-haiku-5-5"] {
        let body = messages_guardian_body(model).await;
        assert!(body.get("thinking").is_none(), "{model}: {body}");
    }
}

fn caching_request() -> CompletionRequest {
    CompletionRequest::new("hi")
        .preamble("You are a test.")
        .max_tokens(64)
        .tools([rig_core::completion::ToolDefinition::new(
            rig_core::message::ToolName::new("first").unwrap(),
            "one",
            json!({"type": "object", "properties": {}}),
        )])
}

async fn mount_messages(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
            "content": [{"type": "text", "text": "hi"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 3, "output_tokens": 4},
        })))
        .mount(server)
        .await;
}

/// The body of the one request `handle` sends for `caching_request`, on `route`.
async fn caching_body(server: &MockServer, handle: &ModelHandle, route: &str) -> serde_json::Value {
    handle.completion.call(caching_request()).await.unwrap();
    serde_json::from_slice(&only_request(server, route).await.body).unwrap()
}

#[tokio::test]
async fn the_messages_route_sends_no_cache_control_by_default() {
    let server = gateway().await;
    mount_messages(&server).await;
    let w = signed_in_world(&server);
    let handle = resolve(&w, "claude-haiku-5-5").await.unwrap();
    let body = caching_body(&server, &handle, "/anthropic/v1/messages").await;
    assert!(!body.to_string().contains("cache_control"), "{body}");
}

#[tokio::test]
async fn the_messages_route_marks_the_request_when_prompt_caching_is_on() {
    let server = gateway().await;
    mount_messages(&server).await;
    let w = signed_in_world_with(&server, "prompt_caching = true\n");
    let handle = resolve(&w, "claude-haiku-5-5").await.unwrap();
    let body = caching_body(&server, &handle, "/anthropic/v1/messages").await;
    assert!(body["tools"][0]["cache_control"].is_object(), "{body}");
    let system = body["system"].as_array().unwrap();
    assert!(
        system.last().unwrap()["cache_control"].is_object(),
        "{body}"
    );
    let message = body["messages"].as_array().unwrap().last().unwrap();
    assert!(message.to_string().contains("cache_control"), "{body}");
}

#[tokio::test]
async fn the_messages_guardian_marks_only_its_static_prefix() {
    let server = gateway().await;
    mount_messages(&server).await;
    let w = signed_in_world(&server);
    w.user_file(&format!(
        "[accounts.go]\nkind = \"opencode-go\"\nbase_url = \"{}/\"\nprompt_caching = true\n\n[guardian]\nmodel = \"go/claude-haiku-5-5\"\n",
        server.uri()
    ));
    let config = w.load().unwrap();
    let resolved = models::resolve(&ResolveParams {
        config: &config,
        data_dir: &w.data,
        env: std::sync::Arc::new(no_env),
        model_override: Some("go/kimi-k3"),
        session_id: Some(SESSION.to_string()),
    })
    .await
    .unwrap();
    let Some(GuardianModel::Ready(handle)) = &resolved.guardian else {
        panic!("the guardian is ready");
    };
    let body = caching_body(&server, handle, "/anthropic/v1/messages").await;
    assert!(body["tools"][0]["cache_control"].is_object(), "{body}");
    assert!(
        body["system"].as_array().unwrap().last().unwrap()["cache_control"].is_object(),
        "{body}"
    );
    let message = body["messages"].as_array().unwrap().last().unwrap();
    assert!(!message.to_string().contains("cache_control"), "{body}");
}

#[tokio::test]
async fn a_chat_model_sends_no_cache_control_even_when_prompt_caching_is_on() {
    let server = gateway().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(chat_body(
            openai::text("hi"),
            "kimi-k3",
            json!({"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3}),
        )))
        .mount(&server)
        .await;
    let w = signed_in_world_with(&server, "prompt_caching = true\n");
    let handle = resolve(&w, "kimi-k3").await.unwrap();
    let body = caching_body(&server, &handle, "/openai/v1/chat/completions").await;
    assert!(!body.to_string().contains("cache_control"), "{body}");
}
