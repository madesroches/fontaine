//! What the accounts screen's operations do to a running session: a credential stored or removed
//! reaches the main model and the guardian, an account added mid-session is listed, and an
//! account in use cannot be removed.

#[path = "core_common/mod.rs"]
mod common;

use std::sync::Arc;

use common::World;
use common::runtime::{build, build_with_models};
use fontaine_sdk::core::accounts::AccountsError;
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::config::PermissionMode::Manual;
use fontaine_sdk::core::config::{Account, AccountKind, PermissionMode};
use fontaine_sdk::core::credentials;
use fontaine_sdk::core::models::{self, CostBasis, ResolveParams, Switcher};
use fontaine_sdk::guardian::{
    AdjudicationRequest, Decision, EnvironmentConfig, RuleConfig, SessionFacts, ToolCallSummary,
};
use rig_core::completion::CompletionRequest;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn gateway() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": [{"id": "m1", "object": "model", "created": 0, "owned_by": "x"}],
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json({
            let mut body = fontaine_testkit::openai::text("hello");
            body["id"] = json!("c1");
            body["model"] = json!("m1");
            body["usage"] = json!({"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2});
            body
        }))
        .mount(&server)
        .await;
    server
}

async fn session(w: &World) -> AgentRuntime {
    let config = w.load().unwrap();
    let env: fontaine_sdk::core::agent::EnvLookup = Arc::new(|_| None);
    let resolved = models::resolve(&ResolveParams {
        config: &config,
        data_dir: &w.data,
        env: env.clone(),
        model_override: None,
        session_id: None,
    })
    .await
    .unwrap();
    let switcher = Switcher::new(config, w.data.clone(), env, None);
    build_with_models(
        w,
        PermissionMode::Manual,
        resolved,
        Some(switcher),
        false,
        Default::default(),
        None,
    )
}

fn bearer_of_last_completion(requests: &[wiremock::Request]) -> Option<String> {
    requests
        .iter()
        .rev()
        .find(|r| r.url.path() == "/chat/completions")
        .and_then(|r| r.headers.get("authorization"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

#[tokio::test]
async fn a_key_stored_for_the_main_models_account_reaches_the_live_model() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.main]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\n\n[model]\nmodel = \"main/m1\"\n",
        server.uri()
    ));
    let mut runtime = session(&w).await;
    runtime
        .models
        .main
        .completion
        .call(CompletionRequest::new("hi"))
        .await
        .unwrap();
    assert_eq!(
        bearer_of_last_completion(&server.received_requests().await.unwrap()),
        None
    );

    credentials::store(&w.data, "main", "sk-new").unwrap();
    let effect = runtime.credentials_changed("main").await;
    assert!(effect.main_rebuilt, "{effect:?}");
    assert_eq!(effect.main_error, None);

    runtime
        .models
        .main
        .completion
        .call(CompletionRequest::new("hi"))
        .await
        .unwrap();
    assert_eq!(
        bearer_of_last_completion(&server.received_requests().await.unwrap()).as_deref(),
        Some("Bearer sk-new")
    );
}

#[tokio::test]
async fn a_credential_removed_from_the_main_account_keeps_the_live_client_and_says_so() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.main]\nkind = \"anthropic\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n[model]\nmodel = \"main/m1\"\n",
        server.uri()
    ));
    credentials::store(&w.data, "main", "sk-old").unwrap();
    let mut runtime = session(&w).await;
    credentials::remove(&w.data, "main").unwrap();
    let effect = runtime.credentials_changed("main").await;
    assert!(!effect.main_rebuilt);
    assert!(
        effect
            .main_error
            .as_deref()
            .is_some_and(|e| e.contains("/login main")),
        "{effect:?}"
    );
    assert_eq!(runtime.models.main.reference.to_string(), "main/m1");
}

fn request() -> AdjudicationRequest {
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
async fn a_guardian_whose_key_is_removed_is_unavailable_and_denies() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.main]\nkind = \"openai-compatible\"\nbase_url = \"{uri}\"\n\n[accounts.judge]\nkind = \"anthropic\"\nbase_url = \"{uri}\"\nmodels = [\"g1\"]\n\n[model]\nmodel = \"main/m1\"\n\n[guardian]\nmodel = \"judge/g1\"\n",
        uri = server.uri()
    ));
    credentials::store(&w.data, "judge", "sk-judge").unwrap();
    let mut runtime = session(&w).await;
    assert_eq!(runtime.state.guardian().unavailable_reason(), None);

    assert!(credentials::remove(&w.data, "judge").unwrap());
    let effect = runtime.credentials_changed("judge").await;
    assert_eq!(effect.guardian_ready, Some(false));
    assert!(!effect.main_rebuilt);

    let guardian = runtime.state.guardian();
    assert!(guardian.unavailable_reason().is_some());
    let adjudication = guardian.adjudicate(&request()).await;
    assert_eq!(adjudication.decision, Decision::Deny);
    assert!(adjudication.fail_closed.is_some());

    credentials::store(&w.data, "judge", "sk-judge").unwrap();
    let effect = runtime.credentials_changed("judge").await;
    assert_eq!(effect.guardian_ready, Some(true));
    assert_eq!(runtime.state.guardian().unavailable_reason(), None);
}

fn late_account() -> Account {
    let mut account = Account::new(
        AccountKind::named("openai-compatible"),
        Some("http://127.0.0.1:9".to_string()),
    );
    account.models = Some(vec!["z1".to_string()]);
    account
}

#[tokio::test]
async fn an_account_added_mid_session_is_listed_and_a_removed_one_is_dropped() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.main]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\n\n[model]\nmodel = \"main/m1\"\n",
        server.uri()
    ));
    let mut runtime = session(&w).await;
    let first = runtime.model_listings(None).await.unwrap();
    assert_eq!(first.len(), 1);

    runtime.account_added("late", late_account());
    let all = runtime.model_listings(None).await.unwrap();
    let names: Vec<&str> = all.iter().map(|l| l.account.as_str()).collect();
    assert_eq!(names, ["late", "main"]);

    let only = runtime.model_listings(Some("late")).await.unwrap();
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].models, Ok(vec!["z1".to_string()]));

    runtime.account_removed("late");
    assert!(!runtime.config.accounts.contains_key("late"));
    let after = runtime.model_listings(None).await.unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].account, "main");
}

#[tokio::test]
async fn an_account_in_use_cannot_be_removed() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.main]\nkind = \"openai-compatible\"\nbase_url = \"{uri}\"\n\n[accounts.judge]\nkind = \"openai-compatible\"\nbase_url = \"{uri}\"\nmodels = [\"g1\"]\n\n[accounts.eyes]\nkind = \"ollama\"\n\n[accounts.spare]\nkind = \"ollama\"\n\n[model]\nmodel = \"main/m1\"\n\n[guardian]\nmodel = \"judge/g1\"\n\n[guardian.composition]\npreset = \"screen\"\nmodel = \"eyes/screen\"\n",
        uri = server.uri()
    ));
    let runtime = session(&w).await;
    assert!(matches!(
        runtime.removable("main"),
        Err(AccountsError::InUse {
            by: "the main model"
        })
    ));
    assert!(matches!(
        runtime.removable("judge"),
        Err(AccountsError::InUse { by: "the guardian" })
    ));
    assert!(matches!(
        runtime.removable("eyes"),
        Err(AccountsError::InUse {
            by: "the guardian's composition"
        })
    ));
    assert!(runtime.removable("spare").is_ok());
}

async fn messages_gateway() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "m1",
            "content": [{"type": "text", "text": "hello"}],
            "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 1, "output_tokens": 1},
        })))
        .mount(&server)
        .await;
    server
}

fn caching_request() -> CompletionRequest {
    CompletionRequest::new("hi")
        .preamble("You are a test.")
        .max_tokens(64)
        .tools([
            rig_core::completion::ToolDefinition::new(
                rig_core::message::ToolName::new("first").unwrap(),
                "one",
                json!({"type": "object", "properties": {}}),
            ),
            rig_core::completion::ToolDefinition::new(
                rig_core::message::ToolName::new("last").unwrap(),
                "two",
                json!({"type": "object", "properties": {}}),
            ),
        ])
}

/// The JSON body of the last request the gateway saw.
async fn last_body(server: &MockServer) -> serde_json::Value {
    let requests = server.received_requests().await.unwrap();
    serde_json::from_slice(&requests.last().expect("a request").body).unwrap()
}

async fn anthropic_session(w: &World, server: &MockServer, extra: &str) -> AgentRuntime {
    w.user_file(&format!(
        "[accounts.main]\nkind = \"anthropic\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n{extra}\n[accounts.judge]\nkind = \"anthropic\"\nbase_url = \"{}\"\nmodels = [\"g1\"]\n{extra}\n[model]\nmodel = \"main/m1\"\n\n[guardian]\nmodel = \"judge/g1\"\n",
        server.uri(),
        server.uri()
    ));
    credentials::store(&w.data, "main", "sk-main").unwrap();
    credentials::store(&w.data, "judge", "sk-judge").unwrap();
    session(w).await
}

fn markers(body: &serde_json::Value) -> (serde_json::Value, serde_json::Value, serde_json::Value) {
    let tools = body["tools"].as_array().unwrap();
    (
        tools[0]["cache_control"].clone(),
        tools[tools.len() - 1]["cache_control"].clone(),
        body["system"].as_array().unwrap().last().unwrap()["cache_control"].clone(),
    )
}

#[tokio::test]
async fn an_anthropic_account_marks_the_prefix_and_the_tail_by_default() {
    let server = messages_gateway().await;
    let w = World::new();
    let runtime = anthropic_session(&w, &server, "").await;
    runtime
        .models
        .main
        .completion
        .call(caching_request())
        .await
        .unwrap();
    let body = last_body(&server).await;
    let (first, last, system) = markers(&body);
    assert!(first.is_null(), "{body}");
    assert_eq!(last, json!({"type": "ephemeral"}), "{body}");
    assert_eq!(system, json!({"type": "ephemeral"}), "{body}");
    let message = body["messages"].as_array().unwrap().last().unwrap();
    assert!(
        message["content"].as_array().unwrap().last().unwrap()["cache_control"].is_object(),
        "{body}"
    );
}

#[tokio::test]
async fn prompt_caching_false_sends_no_cache_control() {
    let server = messages_gateway().await;
    let w = World::new();
    let runtime =
        anthropic_session(&w, &server, "prompt_caching = false\ncache_ttl = \"1h\"\n").await;
    runtime
        .models
        .main
        .completion
        .call(caching_request())
        .await
        .unwrap();
    let body = last_body(&server).await;
    assert!(!body.to_string().contains("cache_control"), "{body}");
}

#[tokio::test]
async fn the_one_hour_ttl_applies_only_when_the_account_asks_for_it() {
    let server = messages_gateway().await;
    let w = World::new();
    let runtime = anthropic_session(&w, &server, "cache_ttl = \"1h\"\n").await;
    runtime
        .models
        .main
        .completion
        .call(caching_request())
        .await
        .unwrap();
    let (_, last, system) = markers(&last_body(&server).await);
    let hour = json!({"type": "ephemeral", "ttl": "1h"});
    assert_eq!(last, hour);
    assert_eq!(system, hour);
}

#[tokio::test]
async fn the_guardian_handle_marks_only_its_static_prefix() {
    let server = messages_gateway().await;
    let w = World::new();
    let runtime = anthropic_session(&w, &server, "").await;
    let Some(fontaine_sdk::core::models::GuardianModel::Ready(handle)) = &runtime.models.guardian
    else {
        panic!("the guardian is ready");
    };
    handle.completion.call(caching_request()).await.unwrap();
    let body = last_body(&server).await;
    let (_, last, system) = markers(&body);
    assert!(last.is_object() && system.is_object(), "{body}");
    let message = body["messages"].as_array().unwrap().last().unwrap();
    assert!(
        !message.to_string().contains("cache_control"),
        "the per-call message carries no marker: {body}"
    );
}

#[tokio::test]
async fn a_guardian_on_the_main_model_marks_only_its_static_prefix() {
    let server = messages_gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.main]\nkind = \"anthropic\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n[model]\nmodel = \"main/m1\"\n",
        server.uri()
    ));
    credentials::store(&w.data, "main", "sk-main").unwrap();
    let runtime = session(&w).await;
    assert_eq!(
        runtime.models.guardian_choice,
        fontaine_sdk::core::models::GuardianChoice::MainFallback
    );
    let Some(fontaine_sdk::core::models::GuardianModel::Ready(handle)) = &runtime.models.guardian
    else {
        panic!("the guardian is ready");
    };
    handle.completion.call(caching_request()).await.unwrap();
    let body = last_body(&server).await;
    let (_, last, system) = markers(&body);
    assert!(last.is_object() && system.is_object(), "{body}");
    let message = body["messages"].as_array().unwrap().last().unwrap();
    assert!(!message.to_string().contains("cache_control"), "{body}");
}

const ROUTED_MODEL: &str = "anthropic/claude-haiku-4.5";

async fn openrouter_session(w: &World, server: &MockServer, extra: &str) -> AgentRuntime {
    w.user_file(&format!(
        "[accounts.main]\nkind = \"openrouter\"\nbase_url = \"{uri}\"\nmodels = [\"{ROUTED_MODEL}\"]\n{extra}\n[accounts.judge]\nkind = \"openrouter\"\nbase_url = \"{uri}\"\nmodels = [\"{ROUTED_MODEL}\"]\n{extra}\n[model]\nmodel = \"main/{ROUTED_MODEL}\"\n\n[guardian]\nmodel = \"judge/{ROUTED_MODEL}\"\n",
        uri = server.uri()
    ));
    credentials::store(&w.data, "main", "sk-main").unwrap();
    credentials::store(&w.data, "judge", "sk-judge").unwrap();
    session(w).await
}

#[tokio::test]
async fn an_openrouter_account_sends_the_cache_marker_by_default() {
    let server = gateway().await;
    let w = World::new();
    let runtime = openrouter_session(&w, &server, "").await;
    runtime
        .models
        .main
        .completion
        .call(caching_request())
        .await
        .unwrap();
    let body = last_body(&server).await;
    assert_eq!(
        body["cache_control"],
        json!({"type": "ephemeral"}),
        "{body}"
    );
}

#[tokio::test]
async fn an_openrouter_account_with_prompt_caching_false_sends_no_marker() {
    let server = gateway().await;
    let w = World::new();
    let runtime = openrouter_session(&w, &server, "prompt_caching = false\n").await;
    runtime
        .models
        .main
        .completion
        .call(caching_request())
        .await
        .unwrap();
    let body = last_body(&server).await;
    assert!(!body.to_string().contains("cache_control"), "{body}");
}

#[tokio::test]
async fn an_openrouter_guardian_disables_reasoning_unless_the_account_opts_out() {
    for (extra, off) in [
        ("thinking_off = true\n", true),
        ("", true),
        ("thinking_off = false\n", false),
    ] {
        let server = gateway().await;
        let w = World::new();
        let runtime = openrouter_session(&w, &server, extra).await;
        let Some(fontaine_sdk::core::models::GuardianModel::Ready(handle)) =
            &runtime.models.guardian
        else {
            panic!("the guardian is ready");
        };
        if off {
            assert_eq!(
                handle.thinking_off,
                Some(json!({"reasoning": {"enabled": false}}))
            );
        } else {
            assert!(handle.thinking_off.is_none());
        }
        handle
            .completion
            .call(caching_request().additional_params(handle.thinking_off.clone()))
            .await
            .unwrap();
        let body = last_body(&server).await;
        if off {
            assert_eq!(body["reasoning"]["enabled"], json!(false), "{body}");
        } else {
            assert!(body.get("reasoning").is_none(), "{body}");
        }
    }
}

#[tokio::test]
async fn the_openrouter_guardian_marks_its_system_prompt_only() {
    let server = gateway().await;
    let w = World::new();
    let runtime = openrouter_session(&w, &server, "").await;
    let Some(fontaine_sdk::core::models::GuardianModel::Ready(handle)) = &runtime.models.guardian
    else {
        panic!("the guardian is ready");
    };
    handle.completion.call(caching_request()).await.unwrap();
    let body = last_body(&server).await;
    assert!(body.get("cache_control").is_none(), "{body}");
    let messages = body["messages"].as_array().unwrap();
    assert!(
        messages[0]["content"][0]["cache_control"].is_object(),
        "{body}"
    );
    assert!(
        !messages
            .last()
            .unwrap()
            .to_string()
            .contains("cache_control"),
        "{body}"
    );
}

#[derive(Debug)]
struct NoQuota;

impl fontaine_sdk::core::quota::QuotaSource for NoQuota {
    fn name(&self) -> &str {
        "fake"
    }

    fn fetch(
        &self,
    ) -> futures::future::BoxFuture<
        '_,
        Result<fontaine_sdk::core::quota::Quota, fontaine_sdk::core::RuntimeError>,
    > {
        Box::pin(async { Err(fontaine_sdk::core::RuntimeError::new("unused")) })
    }
}

#[tokio::test]
async fn the_guardian_quota_slot_follows_install_guardian() {
    use fontaine_sdk::core::config::AccountKind;
    use fontaine_sdk::core::models::{GuardianModel, ModelHandle, ModelRef};
    use rig_core::test_utils::{MockCompletionModel, MockTurn};

    let world = World::new();
    let built = build(&world, Manual, Vec::new(), false);
    let mut handle = ModelHandle::new(
        ModelRef::parse("moon/m").unwrap(),
        AccountKind::named("openai-compatible"),
        MockCompletionModel::from_turns(vec![MockTurn::text("x")]).into(),
    );
    handle.quota = Some(Arc::new(NoQuota));

    built
        .runtime
        .install_guardian(&GuardianModel::Ready(handle.clone()));
    let (account, source) = built.runtime.guardian_quota().expect("a source");
    assert_eq!(account, "moon");
    assert_eq!(source.name(), "fake");

    handle.quota = None;
    built
        .runtime
        .install_guardian(&GuardianModel::Ready(handle));
    assert!(built.runtime.guardian_quota().is_none());

    built.runtime.install_guardian(&GuardianModel::Unavailable {
        reference: ModelRef::parse("moon/m").unwrap(),
        reason: "gone".into(),
        not_signed_in: false,
    });
    assert!(built.runtime.guardian_quota().is_none());
}

const CONTEXT_BETA: &str = "context-management-2025-06-27";
const LISTED: &str = "claude-sonnet-4-6";

fn messages_sse() -> String {
    let events = [
        json!({"type": "message_start", "message": {
            "id": "msg_1", "type": "message", "role": "assistant", "model": "m1",
            "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": 1, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0,
               "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0,
               "delta": {"type": "text_delta", "text": "hello"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta",
               "delta": {"stop_reason": "end_turn", "stop_sequence": null},
               "usage": {"output_tokens": 1}}),
        json!({"type": "message_stop"}),
    ];
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

async fn streaming_messages_gateway() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(messages_sse(), "text/event-stream"))
        .mount(&server)
        .await;
    server
}

async fn message_requests(server: &MockServer) -> Vec<wiremock::Request> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/v1/messages")
        .collect()
}

fn beta_of(request: &wiremock::Request) -> Option<String> {
    request
        .headers
        .get("anthropic-beta")
        .map(|v| v.to_str().unwrap().to_string())
}

/// One `anthropic` account on a model the catalog lists, so the request has its `max_tokens`.
async fn editing_session(w: &World, server: &MockServer, account_extra: &str) -> AgentRuntime {
    w.user_file(&format!(
        "[accounts.main]\nkind = \"anthropic\"\nbase_url = \"{}\"\nmodels = [\"{LISTED}\"]\n\
         {account_extra}\n[model]\nmodel = \"main/{LISTED}\"\n",
        server.uri()
    ));
    credentials::store(&w.data, "main", "sk-main").unwrap();
    session(w).await
}

async fn root_turn(runtime: &AgentRuntime) {
    use fontaine_sdk::core::turn::{Flow, TurnOutcome, TurnParams, run_turn};
    runtime.begin_turn("go", false);
    let outcome = run_turn(
        TurnParams {
            served: Default::default(),
            can_fall_through: false,
            agent: &runtime.agent,
            state: &runtime.state,
            prompt: "go".to_string(),
            attachments: Vec::new(),
            modalities: rig_core::catalog::Modalities::default(),
            max_turns: Some(3),
            cost: CostBasis::Billed,
            model: LISTED.to_string(),
            provider: "anthropic".to_string(),
            native_search: false,
            deferral: None,
            generation_options: runtime.turn_generation_options(),
            max_tokens: runtime.turn_max_tokens(),
        },
        &mut |_| Flow::Continue,
    )
    .await;
    assert!(matches!(outcome, TurnOutcome::Answer(_)), "{outcome:?}");
}

#[tokio::test]
async fn context_editing_rides_the_main_agents_request_with_the_beta_header() {
    let server = streaming_messages_gateway().await;
    let w = World::new();
    let runtime = editing_session(
        &w,
        &server,
        "[accounts.main.context_editing]\nenabled = true\nkeep = 5\n",
    )
    .await;
    root_turn(&runtime).await;
    let requests = message_requests(&server).await;
    let request = requests.last().expect("a request");
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    let edit = &body["context_management"]["edits"][0];
    assert_eq!(edit["type"], "clear_tool_uses_20250919", "{body}");
    assert_eq!(
        edit["trigger"],
        json!({"type": "input_tokens", "value": 100000})
    );
    assert_eq!(edit["keep"], json!({"type": "tool_uses", "value": 5}));
    assert_eq!(
        edit["clear_at_least"],
        json!({"type": "input_tokens", "value": 20000})
    );
    assert_eq!(
        edit["exclude_tools"],
        json!([
            "board_show",
            "board_update",
            "memory",
            "todo_write",
            "tool_search"
        ])
    );
    assert!(
        beta_of(request).is_some_and(|b| b.contains(CONTEXT_BETA)),
        "{:?}",
        request.headers
    );
}

#[tokio::test]
async fn a_disabled_context_editing_sends_neither_body_field_nor_header() {
    for extra in ["", "[accounts.main.context_editing]\nenabled = false\n"] {
        let server = streaming_messages_gateway().await;
        let w = World::new();
        let runtime = editing_session(&w, &server, extra).await;
        root_turn(&runtime).await;
        let requests = message_requests(&server).await;
        let request = requests.last().expect("a request");
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        assert!(body.get("context_management").is_none(), "{body}");
        assert!(beta_of(request).is_none_or(|b| !b.contains(CONTEXT_BETA)));
    }
}

#[tokio::test]
async fn the_guardian_never_carries_context_management() {
    let server = messages_gateway().await;
    let w = World::new();
    // Both accounts opt in: the guardian's own account still sends no edit in the body.
    w.user_file(&format!(
        "[accounts.main]\nkind = \"anthropic\"\nbase_url = \"{0}\"\nmodels = [\"m1\"]\n\
         [accounts.main.context_editing]\nenabled = true\n\
         [accounts.judge]\nkind = \"anthropic\"\nbase_url = \"{0}\"\nmodels = [\"g1\"]\n\
         [accounts.judge.context_editing]\nenabled = true\n\
         [model]\nmodel = \"main/m1\"\n\n[guardian]\nmodel = \"judge/g1\"\n",
        server.uri(),
    ));
    credentials::store(&w.data, "main", "sk-main").unwrap();
    credentials::store(&w.data, "judge", "sk-judge").unwrap();
    let runtime = session(&w).await;
    let Some(fontaine_sdk::core::models::GuardianModel::Ready(handle)) = &runtime.models.guardian
    else {
        panic!("the guardian is ready");
    };
    handle.completion.call(caching_request()).await.unwrap();
    let body = last_body(&server).await;
    assert!(body.get("context_management").is_none(), "{body}");
}

#[tokio::test]
async fn a_subagent_gets_context_editing_through_its_own_account() {
    use fontaine_sdk::core::model_roles::ModelChain;
    use fontaine_sdk::core::models::{GuardianChoice, Listing, ModelHandle, ModelRef, Models};
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent, mock_final};

    let server = streaming_messages_gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.paid]\nkind = \"anthropic\"\nbase_url = \"{}\"\nmodels = [\"{LISTED}\"]\n\
         [accounts.paid.context_editing]\nenabled = true\ntrigger_tokens = 60000\n\n\
         [permissions]\nallow = [\"agent\"]\n\
         [agents.types.scout]\ntools = [\"read\"]\nmodel = \"paid/{LISTED}\"\n",
        server.uri()
    ));
    credentials::store(&w.data, "paid", "sk-paid").unwrap();
    let config = w.load().unwrap();
    let switcher = Switcher::new(config, w.data.clone(), Arc::new(|_| None), None);
    let main = MockCompletionModel::from_stream_turns(vec![
        vec![
            MockStreamEvent::ToolCall {
                id: "call-agent".into(),
                name: "agent".into(),
                arguments: json!({"agent_type": "scout", "prompt": "look around"}),
                call_id: None,
            },
            MockStreamEvent::FinalResponse(mock_final(rig_core::completion::Usage::new())),
        ],
        vec![
            MockStreamEvent::Text("root done".into()),
            MockStreamEvent::FinalResponse(mock_final(rig_core::completion::Usage::new())),
        ],
    ]);
    let handle = ModelHandle::new(
        ModelRef::parse("test/main").unwrap(),
        AccountKind::named("openai-compatible"),
        main.into(),
    );
    let models = Models {
        main_chain: ModelChain::single(handle.reference.clone()),
        main: handle,
        main_listing: Listing::default(),
        guardian: None,
        guardian_choice: GuardianChoice::Pinned,
        notices: Vec::new(),
    };
    let runtime = build_with_models(
        &w,
        Manual,
        models,
        Some(switcher),
        false,
        Default::default(),
        None,
    );
    root_turn(&runtime).await;
    let mut requests = Vec::new();
    for _ in 0..100 {
        requests = message_requests(&server).await;
        if !requests.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let request = requests.first().expect("the child made a request");
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        body["context_management"]["edits"][0]["trigger"],
        json!({"type": "input_tokens", "value": 60000}),
        "{body}"
    );
    assert!(beta_of(request).is_some_and(|b| b.contains(CONTEXT_BETA)));
}

// ---- editing and renaming accounts in a live session ----

fn gateway_account(uri: &str, extra: &str) -> String {
    format!("[accounts.work]\nkind = \"openai-compatible\"\nbase_url = \"{uri}\"\n{extra}")
}

#[tokio::test]
async fn probe_ignores_the_models_list_and_drops_the_cached_listing() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}\n[accounts.main]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\n\n[model]\nmodel = \"main/m1\"\n",
        gateway_account(&server.uri(), "models = [\"only\"]\n"),
        server.uri()
    ));
    let mut runtime = session(&w).await;
    let cached = runtime.model_listings(Some("work")).await.unwrap();
    assert_eq!(cached[0].models, Ok(vec!["only".to_string()]));
    match runtime
        .probe_account("work", std::time::Duration::from_secs(5))
        .await
        .unwrap()
    {
        models::Probe::Listed(listing) => assert_eq!(listing.models, ["m1"]),
        other => panic!("{other:?}"),
    }
    assert!(
        runtime
            .model_listings(None)
            .await
            .unwrap()
            .iter()
            .any(|l| l.account == "work"),
        "the next listing refills it"
    );
}

#[tokio::test]
async fn probe_reports_unauthorized_and_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
        .mount(&server)
        .await;
    let w = World::new();
    w.user_file(&format!(
        "{}\n[model]\nmodel = \"work/m1\"\n",
        gateway_account(&server.uri(), "models = [\"m1\"]\n")
    ));
    let config = w.load().unwrap();
    let env: fontaine_sdk::core::agent::EnvLookup = Arc::new(|_| None);
    let switcher = Switcher::new(config, w.data.clone(), env, None);
    assert_eq!(
        switcher
            .probe("work", std::time::Duration::from_secs(5))
            .await,
        models::Probe::Unauthorized
    );

    let slow = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(2)))
        .mount(&slow)
        .await;
    w.user_file(&gateway_account(&slow.uri(), ""));
    let env: fontaine_sdk::core::agent::EnvLookup = Arc::new(|_| None);
    let switcher = Switcher::new(w.load().unwrap(), w.data.clone(), env, None);
    assert_eq!(
        switcher
            .probe("work", std::time::Duration::from_millis(50))
            .await,
        models::Probe::TimedOut
    );
}

#[tokio::test]
async fn a_renamed_account_moves_the_main_model_roles_and_the_guardian() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}\n[accounts.judge]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"g1\"]\n\n[model]\nmodel = \"work/m1\"\n\n[guardian]\nmodel = \"judge/g1\"\n\n[models.roles]\nadvisor = [\"work/m1\"]\ncoding = [\"work/m1\"]\n\n[agents.types.scout]\ntools = [\"read\"]\nmodel = \"work/m1\"\n",
        gateway_account(&server.uri(), ""),
        server.uri()
    ));
    let mut runtime = session(&w).await;
    let path = w.config.join("config.toml");
    let renamed =
        fontaine_sdk::core::accounts::rename(&path, &w.data, "work", "home", &runtime.config, &[])
            .unwrap();
    let effect = runtime
        .account_renamed("work", "home", renamed.account)
        .await;
    assert!(effect.main_rebuilt, "{effect:?}");
    assert_eq!(effect.main_error, None);
    assert_eq!(runtime.models.main.reference.to_string(), "home/m1");
    assert_eq!(runtime.models.main_chain.entries[0].to_string(), "home/m1");
    assert!(!runtime.config.accounts.contains_key("work"));
    assert_eq!(runtime.config.roles["coding"], ["home/m1"]);
    let chain = runtime.role_chain("coding").expect("the role resolves");
    assert_eq!(chain.entries[0].to_string(), "home/m1");
    assert_eq!(
        runtime.role_chain("advisor").unwrap().entries[0].to_string(),
        "home/m1"
    );
    runtime
        .models
        .main
        .completion
        .call(CompletionRequest::new("hi"))
        .await
        .unwrap();
    let listings = runtime.model_listings(None).await.unwrap();
    assert!(listings.iter().all(|l| l.account != "work"));
    assert!(listings.iter().any(|l| l.account == "home"));
    let types = runtime.agent_types();
    assert_eq!(
        types.get("scout").unwrap().model,
        Some(fontaine_sdk::agents::registry::ModelSpec::Model(
            "home/m1".to_string()
        ))
    );
}

#[tokio::test]
async fn a_rename_moves_a_role_when_the_main_model_is_on_another_account() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}\n[accounts.main]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n[model]\nmodel = \"main/m1\"\n\n[models.roles]\nadvisor = [\"work/m1\"]\n",
        gateway_account(&server.uri(), ""),
        server.uri()
    ));
    let mut runtime = session(&w).await;
    let path = w.config.join("config.toml");
    let renamed =
        fontaine_sdk::core::accounts::rename(&path, &w.data, "work", "home", &runtime.config, &[])
            .unwrap();
    let effect = runtime
        .account_renamed("work", "home", renamed.account)
        .await;
    assert!(!effect.main_rebuilt, "{effect:?}");
    assert_eq!(effect.main_error, None);
    assert_eq!(runtime.models.main.reference.to_string(), "main/m1");
    assert_eq!(
        runtime.role_chain("advisor").unwrap().entries[0].to_string(),
        "home/m1"
    );
}

#[tokio::test]
async fn a_renamed_guardian_account_rebuilds_the_guardian_on_the_new_name() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.main]\nkind = \"openai-compatible\"\nbase_url = \"{uri}\"\n\n[accounts.judge]\nkind = \"anthropic\"\nbase_url = \"{uri}\"\nmodels = [\"g1\"]\n\n[model]\nmodel = \"main/m1\"\n\n[guardian]\nmodel = \"judge/g1\"\n",
        uri = server.uri()
    ));
    credentials::store(&w.data, "judge", "sk-judge").unwrap();
    let mut runtime = session(&w).await;
    let path = w.config.join("config.toml");
    let renamed = fontaine_sdk::core::accounts::rename(
        &path,
        &w.data,
        "judge",
        "referee",
        &runtime.config,
        &[],
    )
    .unwrap();
    let effect = runtime
        .account_renamed("judge", "referee", renamed.account)
        .await;
    assert!(!effect.main_rebuilt);
    assert_eq!(runtime.state.guardian().label(), "referee/g1");
    assert_eq!(runtime.state.guardian().unavailable_reason(), None);
}

#[tokio::test]
async fn an_edit_that_narrows_models_below_the_main_model_is_refused() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}\n[model]\nmodel = \"work/m1\"\n",
        gateway_account(&server.uri(), "")
    ));
    let runtime = session(&w).await;
    let mut after = runtime.config.accounts["work"].clone();
    after.models = Some(vec!["other".to_string()]);
    assert!(matches!(
        runtime.check_edit("work", &after),
        Err(AccountsError::InUse {
            by: "the main model"
        })
    ));
    after.models = Some(vec!["m1".to_string(), "other".to_string()]);
    runtime.check_edit("work", &after).unwrap();
}

async fn completion_hits(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/chat/completions")
        .count()
}

#[tokio::test]
async fn an_edit_of_the_endpoint_rebuilds_the_main_model_on_it() {
    let first = gateway().await;
    let second = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}\n[model]\nmodel = \"work/m1\"\n",
        gateway_account(&first.uri(), "")
    ));
    let mut runtime = session(&w).await;
    let path = w.config.join("config.toml");
    let account = fontaine_sdk::core::accounts::set_field(
        &path,
        &w.data,
        "work",
        "base_url",
        Some(second.uri().into()),
        &runtime.config,
    )
    .unwrap();
    let effect = runtime.account_changed("work", account).await;
    assert!(effect.main_rebuilt, "{effect:?}");
    runtime
        .models
        .main
        .completion
        .call(CompletionRequest::new("hi"))
        .await
        .unwrap();
    assert_eq!(completion_hits(&first).await, 0);
    assert_eq!(completion_hits(&second).await, 1);
}

const COMPOSED: &str = "[accounts.main]\nkind = \"openai-compatible\"\nbase_url = \"{uri}\"\n\n[accounts.eyes]\nkind = \"ollama\"\n\n[model]\nmodel = \"main/m1\"\n\n[guardian.composition]\npreset = \"screen\"\nmodel = \"eyes/screen\"\n";

async fn composed_session(w: &World, server: &MockServer) -> AgentRuntime {
    w.user_file(&COMPOSED.replace("{uri}", &server.uri()));
    session(w).await
}

#[tokio::test]
async fn an_account_change_rebuilds_the_guardian_composition_on_it() {
    let server = gateway().await;
    let w = World::new();
    let mut runtime = composed_session(&w, &server).await;
    assert_eq!(runtime.state.composition().unwrap().label, "eyes/screen");

    runtime.state.set_composition(None);
    let account = runtime.config.accounts["eyes"].clone();
    runtime.account_changed("eyes", account).await;
    assert_eq!(runtime.state.composition().unwrap().label, "eyes/screen");

    // An account the composition does not read leaves it as it is.
    runtime.state.set_composition(None);
    let account = runtime.config.accounts["main"].clone();
    runtime.account_changed("main", account).await;
    assert!(runtime.state.composition().is_none());
}

#[tokio::test]
async fn a_rename_rebuilds_the_guardian_composition_under_the_new_name() {
    let server = gateway().await;
    let w = World::new();
    let mut runtime = composed_session(&w, &server).await;
    let path = w.config.join("config.toml");
    let renamed =
        fontaine_sdk::core::accounts::rename(&path, &w.data, "eyes", "lens", &runtime.config, &[])
            .unwrap();
    runtime
        .account_renamed("eyes", "lens", renamed.account)
        .await;
    assert_eq!(runtime.state.composition().unwrap().label, "lens/screen");
}

#[tokio::test]
async fn a_running_agent_refuses_an_edit_but_a_shell_job_alone_does_not() {
    use fontaine_sdk::agents::mode::Ladder;
    use fontaine_sdk::tools::gate::ROOT_AGENT;
    use fontaine_sdk::tools::jobs::Start;

    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}\n[model]\nmodel = \"work/m1\"\n",
        gateway_account(&server.uri(), "")
    ));
    let runtime = session(&w).await;
    let after = runtime.config.accounts["work"].clone();

    let process = rig_tools::process::Launcher::default()
        .spawn(
            "sh",
            ["-c", "sleep 30"],
            rig_tools::process::Spawn::default(),
        )
        .expect("sh starts");
    runtime
        .jobs()
        .start(
            Start {
                owner: fontaine_sdk::tools::gate::ROOT_AGENT.to_owned(),
                command: "sleep 30".to_owned(),
                background: true,
                monitor: None,
            },
            process,
        )
        .expect("the job starts");
    runtime.check_edit("work", &after).unwrap();
    runtime.jobs().terminate_all().await;

    runtime
        .state
        .agents()
        .reserve(ROOT_AGENT, "explore", "work/m1", Vec::new(), Ladder::Auto)
        .unwrap();
    match runtime.check_edit("work", &after) {
        Err(AccountsError::Invalid(message)) => {
            assert!(message.contains("running agent"), "{message}")
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_subagent_on_a_role_resolves_to_the_new_name_after_a_rename() {
    use fontaine_sdk::core::model_roles::ModelChain;
    use fontaine_sdk::core::models::{GuardianChoice, Listing, ModelHandle, ModelRef, Models};
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent, mock_final};

    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}\n[permissions]\nallow = [\"agent\"]\n\n[models.roles]\ncoding = [\"work/m1\"]\n\n[agents.types.scout]\ntools = [\"read\"]\nmodel = \"coding\"\n",
        gateway_account(&server.uri(), "")
    ));
    let config = w.load().unwrap();
    let switcher = Switcher::new(config, w.data.clone(), Arc::new(|_| None), None);
    let main = MockCompletionModel::from_stream_turns(vec![
        vec![
            MockStreamEvent::ToolCall {
                id: "call-agent".into(),
                name: "agent".into(),
                arguments: json!({"agent_type": "scout", "prompt": "look around"}),
                call_id: None,
            },
            MockStreamEvent::FinalResponse(mock_final(rig_core::completion::Usage::new())),
        ],
        vec![
            MockStreamEvent::Text("root done".into()),
            MockStreamEvent::FinalResponse(mock_final(rig_core::completion::Usage::new())),
        ],
    ]);
    let handle = ModelHandle::new(
        ModelRef::parse("test/main").unwrap(),
        AccountKind::named("openai-compatible"),
        main.into(),
    );
    let models = Models {
        main_chain: ModelChain::single(handle.reference.clone()),
        main: handle,
        main_listing: Listing::default(),
        guardian: None,
        guardian_choice: GuardianChoice::Pinned,
        notices: Vec::new(),
    };
    let mut runtime = build_with_models(
        &w,
        Manual,
        models,
        Some(switcher),
        false,
        Default::default(),
        None,
    );
    let path = w.config.join("config.toml");
    let renamed =
        fontaine_sdk::core::accounts::rename(&path, &w.data, "work", "home", &runtime.config, &[])
            .unwrap();
    runtime
        .account_renamed("work", "home", renamed.account)
        .await;
    root_turn(&runtime).await;
    let mut hits = 0;
    for _ in 0..100 {
        hits = completion_hits(&server).await;
        if hits > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(hits > 0, "the subagent reached the renamed account");
}
