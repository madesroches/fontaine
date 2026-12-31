//! `--tools` and `--bare` through `fontaine -p`: what the model is sent when nothing the user or
//! project adds may reach it, and what still gates.

mod common;

use common::{Endpoint, Route, Sandbox, Turn, Wire};
use fontaine_testkit::example_bin;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn init_of(lines: &[Value]) -> &Value {
    lines.iter().find(|l| l["type"] == "init").expect("an init")
}

fn result_of(lines: &[Value]) -> &Value {
    lines.iter().rev().find(|l| l["type"] == "result").unwrap()
}

fn append_config(s: &Sandbox, extra: &str) {
    let config = std::fs::read_to_string(s.config.join("config.toml")).unwrap();
    s.user_config(&format!("{config}\n{extra}\n"));
}

fn hook(s: &Sandbox, event: &str, matcher: Option<&str>, reply: &Value) {
    let matcher = matcher.map_or(String::new(), |m| format!("matcher = \"{m}\"\n"));
    append_config(
        s,
        &format!(
            "[[hooks.{event}]]\n{matcher}command = '''\n'{}' '{}' '{}'\n'''\n",
            example_bin("fontaine", "hook_marker").to_string_lossy(),
            s.work.join(format!("{event}-marker.json")).display(),
            reply
        ),
    );
}

fn context_reply(event: &str, text: &str) -> Value {
    json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}})
}

async fn all_requests(endpoint: &Endpoint) -> String {
    endpoint
        .requests()
        .await
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn no_tools_advertised(request: &Value) {
    assert!(
        request
            .get("tools")
            .is_none_or(|t| t.as_array().is_some_and(Vec::is_empty)),
        "{request}"
    );
    assert!(request.get("tool_choice").is_none(), "{request}");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_tools_means_no_tool_definitions_on_the_chat_wire() {
    let endpoint = Endpoint::start(Wire::Chat, vec![Turn::text("just an answer")]).await;
    let s = Sandbox::compatible(&endpoint.url());
    let out = s
        .headless(&[
            "--tools",
            "",
            "--max-turns",
            "1",
            "--output-format",
            "stream-json",
            "hi",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    assert_eq!(init_of(&lines)["tools"], json!([]));
    assert_eq!(result_of(&lines)["subtype"], "success");
    assert_eq!(result_of(&lines)["result"], "just an answer");
    no_tools_advertised(&endpoint.requests().await[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_tools_means_no_tool_definitions_on_the_responses_wire() {
    let endpoint = Endpoint::start(Wire::Responses, vec![Turn::text("just an answer")]).await;
    let s = Sandbox::new();
    s.user_config(&format!(
        "[accounts.paid]\nkind = \"openai\"\nbase_url = \"{}\"\napi_key_env = \"PAID_KEY\"\nmodels = [\"gpt-4o-mini\"]\n\n[model]\nmodel = \"paid/gpt-4o-mini\"\n",
        endpoint.url()
    ));
    let mut s = s;
    s.set_env("PAID_KEY", "sk-test-not-a-real-key");
    let out = s
        .headless(&[
            "--tools",
            "",
            "--max-turns",
            "1",
            "--output-format",
            "stream-json",
            "hi",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    assert_eq!(init_of(&lines)["tools"], json!([]));
    assert_eq!(result_of(&lines)["subtype"], "success");
    no_tools_advertised(&endpoint.requests().await[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_tools_means_no_tool_definitions_on_the_anthropic_wire() {
    let server = MockServer::start().await;
    let frame = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let body = [
        frame(
            "message_start",
            json!({"type": "message_start", "message": {
                "id": "msg_1", "type": "message", "role": "assistant", "model": "m1",
                "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 1, "output_tokens": 1}}}),
        ),
        frame(
            "content_block_start",
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text", "text": ""}}),
        ),
        frame(
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "just an answer"}}),
        ),
        frame(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        frame(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn",
                   "stop_sequence": null}, "usage": {"output_tokens": 3}}),
        ),
        frame("message_stop", json!({"type": "message_stop"})),
    ]
    .concat();
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(body.into_bytes(), "text/event-stream"),
        )
        .mount(&server)
        .await;
    let mut s = Sandbox::new();
    s.user_config(&format!(
        "[accounts.main]\nkind = \"anthropic\"\nbase_url = \"{}\"\napi_key_env = \"MAIN_KEY\"\nmodels = [\"claude-haiku-5-5\"]\n\n[model]\nmodel = \"main/claude-haiku-5-5\"\n",
        server.uri()
    ));
    s.set_env("MAIN_KEY", "sk-test-not-a-real-key");
    let out = s
        .headless(&[
            "--tools",
            "",
            "--max-turns",
            "1",
            "--output-format",
            "stream-json",
            "hi",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert_eq!(result_of(&out.lines())["subtype"], "success");
    let requests = server.received_requests().await.unwrap();
    let request: Value = serde_json::from_slice(&requests[0].body).unwrap();
    no_tools_advertised(&request);
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_names_exactly_the_built_ins_advertised() {
    let endpoint = Endpoint::start(Wire::Chat, vec![Turn::text("ok")]).await;
    let s = Sandbox::compatible(&endpoint.url());
    let out = s
        .headless(&[
            "--tools",
            "read,grep",
            "--output-format",
            "stream-json",
            "hi",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let mut init: Vec<String> = init_of(&out.lines())["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_string())
        .collect();
    init.sort();
    assert_eq!(init, ["grep", "read"]);
    let request = &endpoint.requests().await[0];
    let mut advertised: Vec<&str> = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    advertised.sort();
    assert_eq!(advertised, ["grep", "read"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_flag_values_are_usage_errors() {
    let endpoint = Endpoint::start(Wire::Chat, vec![Turn::text("ok")]).await;
    let s = Sandbox::compatible(&endpoint.url());
    for args in [
        vec!["-p", "--tools", "Nope", "hi"],
        vec!["-p", "--tools", "read(src/*)", "hi"],
        vec!["-p", "--tools", "mcp__repo__x", "hi"],
        vec!["-p", "--tools", "subagent_handback", "hi"],
        vec!["--bare", "hi"],
    ] {
        let out = s.run(&args).await;
        assert_eq!(out.code, Some(2), "{args:?}: {}", out.stderr);
    }
    assert!(endpoint.requests().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bare_run_sends_the_model_only_what_the_caller_gave() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "read", json!({"path": "notes.txt"})),
            Turn::tool("c2", "read", json!({"path": "secret.txt"})),
            Turn::text("done"),
        ],
    )
    .await;
    let mut s = Sandbox::compatible(&endpoint.url());
    let home = s.work.parent().unwrap().join("home");
    s.set_env("HOME", home.to_str().unwrap());
    common::write(&home.join(".claude/CLAUDE.md"), "MARK-HOME-CLAUDE");
    common::write(&s.work.join("CLAUDE.md"), "MARK-PROJECT-CLAUDE");
    common::write(&s.config.join("FONTAINE.md"), "MARK-CONFIG-FONTAINE");
    common::write(
        &s.config.join("skills/probe-skill/SKILL.md"),
        "---\ndescription: MARK-SKILL\n---\nbody\n",
    );
    s.add_file("notes.txt", "plain notes\n");
    s.add_file("secret.txt", "TOP-SECRET-BODY\n");
    let memory = fontaine_sdk::core::memory::dir(&s.data, &s.work);
    common::write(&memory.join("MEMORY.md"), "- MARK-MEMORY\n");
    append_config(
        &s,
        &format!(
            "[mcp.servers.repo]\ncommand = '{}'\n\n[permissions]\ndeny = [\"read(secret.txt)\"]\n",
            example_bin("fontaine", "repo_mcp_server").to_string_lossy()
        ),
    );
    hook(
        &s,
        "session_start",
        None,
        &context_reply("SessionStart", "MARK-SESSION-START"),
    );
    hook(
        &s,
        "post_tool_use",
        Some("read"),
        &context_reply("PostToolUse", "MARK-POST-TOOL"),
    );
    let out = s
        .headless(&[
            "--bare",
            "--system-prompt",
            "PROBE-PROMPT",
            "--tools",
            "read",
            "--allowed-tools",
            "read",
            "--output-format",
            "stream-json",
            "look",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let init = init_of(&lines);
    assert_eq!(init["bare"], json!(true));
    assert_eq!(init["prompt_layers"], json!([{"layer": "system_prompt"}]));
    assert_eq!(init["tools"], json!(["read"]));
    assert_eq!(init["provider_context"], json!([]));

    let sent = all_requests(&endpoint).await;
    assert!(sent.contains("PROBE-PROMPT"), "{sent}");
    assert!(sent.contains("look"), "{sent}");
    for marker in [
        "MARK-HOME-CLAUDE",
        "MARK-PROJECT-CLAUDE",
        "MARK-CONFIG-FONTAINE",
        "MARK-SKILL",
        "MARK-MEMORY",
        "MARK-SESSION-START",
        "MARK-POST-TOOL",
        "mcp__repo",
    ] {
        assert!(!sent.contains(marker), "{marker} reached the model: {sent}");
    }
    // The hooks still ran, and the settings' deny rule still denied.
    assert!(s.work.join("session_start-marker.json").exists());
    assert!(s.work.join("post_tool_use-marker.json").exists());
    let results: Vec<&Value> = lines
        .iter()
        .filter(|l| l["type"] == "tool_result")
        .collect();
    assert_eq!(results[0]["success"], json!(true), "{}", results[0]);
    assert_eq!(results[1]["success"], json!(false), "{}", results[1]);
    assert!(!sent.contains("TOP-SECRET-BODY"), "{sent}");
    assert!(
        out.stderr.contains("context added by hooks is not sent"),
        "{}",
        out.stderr
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_bare_the_same_context_reaches_the_model() {
    let endpoint = Endpoint::start(Wire::Chat, vec![Turn::text("ok")]).await;
    let mut s = Sandbox::compatible(&endpoint.url());
    let home = s.work.parent().unwrap().join("home");
    s.set_env("HOME", home.to_str().unwrap());
    common::write(&s.work.join("CLAUDE.md"), "MARK-PROJECT-CLAUDE");
    hook(
        &s,
        "session_start",
        None,
        &context_reply("SessionStart", "MARK-SESSION-START"),
    );
    let out = s
        .headless(&[
            "--system-prompt",
            "PROBE-PROMPT",
            "--output-format",
            "stream-json",
            "look",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let init = init_of(&out.lines()).clone();
    assert_eq!(init["bare"], json!(false));
    let layers = init["prompt_layers"].as_array().unwrap();
    assert_eq!(layers[0], json!({"layer": "system_prompt"}));
    assert!(layers.iter().any(|l| l["layer"] == "instructions"
        && l["path"].as_str().is_some_and(|p| p.ends_with("CLAUDE.md"))));
    let sent = all_requests(&endpoint).await;
    assert!(sent.contains("MARK-PROJECT-CLAUDE"), "{sent}");
    assert!(sent.contains("MARK-SESSION-START"), "{sent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bare_subagent_is_not_told_what_its_start_hook_adds() {
    let endpoint = Endpoint::start_routed(
        Wire::Chat,
        vec![
            Route::new(
                "root task",
                vec![
                    Turn::tool(
                        "c1",
                        "agent",
                        json!({"agent_type": "explore", "prompt": "child-Q: later"}),
                    ),
                    Turn::text("launched Q"),
                    Turn::text("Q reported"),
                ],
            ),
            Route::new("child-Q", vec![Turn::text("Q is done")])
                .slow(std::time::Duration::from_millis(200)),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    hook(
        &s,
        "subagent_start",
        None,
        &context_reply("SubagentStart", "MARK-SUBAGENT-START"),
    );
    let out = s
        .headless(&[
            "--bare",
            "--tools",
            "read,agent",
            "--allowed-tools",
            "agent",
            "--output-format",
            "stream-json",
            "root task",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let sent = all_requests(&endpoint).await;
    assert!(sent.contains("child-Q"), "the child ran: {sent}");
    assert!(!sent.contains("MARK-SUBAGENT-START"), "{sent}");
    assert!(s.work.join("subagent_start-marker.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_context_only_stop_hook_does_not_continue_a_bare_turn() {
    let reply = context_reply("Stop", "MARK-STOP-CONTEXT");
    let turns = || vec![Turn::text("first answer"), Turn::text("second answer")];

    let endpoint = Endpoint::start(Wire::Chat, turns()).await;
    let s = Sandbox::compatible(&endpoint.url());
    hook(&s, "stop", None, &reply);
    let out = s.headless(&["go"]).await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert!(
        endpoint.requests().await.len() > 1,
        "without --bare the hook's context continues the turn"
    );

    let endpoint = Endpoint::start(Wire::Chat, turns()).await;
    let s = Sandbox::compatible(&endpoint.url());
    hook(&s, "stop", None, &reply);
    let out = s.headless(&["--bare", "go"]).await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(endpoint.requests().await.len(), 1);
    assert!(!all_requests(&endpoint).await.contains("MARK-STOP-CONTEXT"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocking_stop_hook_still_holds_a_bare_turn() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![Turn::text("first answer"), Turn::text("final answer")],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    append_config(
        &s,
        &format!(
            "[[hooks.stop]]\ncommand = '''\n'{}' --append --block-first 1 --stderr 'run the tests first' '{}'\n'''\n",
            example_bin("fontaine", "hook_marker").to_string_lossy(),
            s.work.join("stops.jsonl").display()
        ),
    );
    let out = s.headless(&["--bare", "go"]).await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(endpoint.requests().await.len(), 2);
}
