#![allow(dead_code)]

//! The offline driver every headless test shares: a scripted `wiremock` endpoint speaking
//! the Chat Completions wire (the `openai-compatible` kind) or the Responses wire (the
//! catalog-priced `openai` kind), plus a temp config and data dir around the `fontaine`
//! binary.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use fontaine_testkit::openai;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// One scripted model reply.
#[derive(Clone, Debug)]
pub enum Turn {
    /// Answer text, streamed in two deltas.
    Text(String),
    /// Reasoning streamed as `reasoning_content` deltas, then answer text. Only the Chat wire
    /// carries the reasoning.
    Reasoned { reasoning: String, text: String },
    /// Reasoning streamed as `reasoning` content parts (an empty placeholder, then a part
    /// carrying the signature), an answer text delta, then a tool call. Only the Chat wire
    /// carries the reasoning.
    ContentReasoningThenTool {
        signature: String,
        id: String,
        name: String,
        args: Value,
    },
    /// A single tool call.
    Tool {
        id: String,
        name: String,
        args: Value,
    },
    /// An HTTP failure.
    Fail(u16),
    /// An HTTP failure with a body of the test's choosing, such as a provider's error envelope.
    Reply(u16, String),
    /// Part of a streamed answer, then the body ends without the closing frames: a cut
    /// connection, as the wire sees one.
    Cut(String),
}

impl Turn {
    pub fn text(text: &str) -> Turn {
        Turn::Text(text.to_string())
    }

    pub fn reasoned(reasoning: &str, text: &str) -> Turn {
        Turn::Reasoned {
            reasoning: reasoning.to_string(),
            text: text.to_string(),
        }
    }

    /// The turn without its reasoning, for the wires that do not carry it.
    fn answer(&self) -> Turn {
        match self {
            Turn::Reasoned { text, .. } => Turn::Text(text.clone()),
            Turn::ContentReasoningThenTool { id, name, args, .. } => {
                Turn::tool(id, name, args.clone())
            }
            other => other.clone(),
        }
    }

    pub fn tool(id: &str, name: &str, args: Value) -> Turn {
        Turn::Tool {
            id: id.to_string(),
            name: name.to_string(),
            args,
        }
    }

    pub fn content_reasoning_then_tool(signature: &str, id: &str, name: &str, args: Value) -> Turn {
        Turn::ContentReasoningThenTool {
            signature: signature.to_string(),
            id: id.to_string(),
            name: name.to_string(),
            args,
        }
    }

    pub fn cut(prefix: &str) -> Turn {
        Turn::Cut(prefix.to_string())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Wire {
    Chat,
    Responses,
}

/// Token counts every scripted reply reports.
#[derive(Clone, Copy, Debug)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

impl Default for Usage {
    fn default() -> Self {
        Usage {
            input: 1000,
            output: 500,
        }
    }
}

struct Scripted {
    wire: Wire,
    turns: Vec<Turn>,
    usage: Usage,
    next: AtomicUsize,
}

fn sse(frames: impl IntoIterator<Item = String>) -> ResponseTemplate {
    let body: String = frames.into_iter().collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_raw(body.into_bytes(), "text/event-stream")
}

fn halves(text: &str) -> (String, String) {
    let mid = text.chars().count() / 2;
    let first: String = text.chars().take(mid).collect();
    let second: String = text.chars().skip(mid).collect();
    (first, second)
}

fn chat_chunk(delta: Value, finish: Option<&str>) -> String {
    let chunk = json!({
        "id": "chatcmpl-scripted",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "scripted",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
    });
    format!("data: {chunk}\n\n")
}

fn chat_response(turn: &Turn, usage: Usage) -> ResponseTemplate {
    let mut frames = Vec::new();
    match turn {
        Turn::Text(text) => {
            let (a, b) = halves(text);
            frames.push(chat_chunk(json!({"role": "assistant", "content": a}), None));
            frames.push(chat_chunk(json!({"content": b}), None));
            frames.push(chat_chunk(json!({}), Some("stop")));
        }
        Turn::Reasoned { reasoning, text } => {
            let (a, b) = halves(reasoning);
            frames.push(chat_chunk(
                json!({"role": "assistant", "reasoning_content": a}),
                None,
            ));
            frames.push(chat_chunk(json!({"reasoning_content": b}), None));
            frames.push(chat_chunk(json!({"content": text}), None));
            frames.push(chat_chunk(json!({}), Some("stop")));
        }
        Turn::ContentReasoningThenTool {
            signature,
            id,
            name,
            args,
        } => {
            let part = |signature: Option<&str>| {
                let mut entry = json!({"type": "summary_text", "text": ""});
                if let Some(signature) = signature {
                    entry["signature"] = json!(signature);
                }
                json!({"type": "reasoning", "summary": [entry]})
            };
            frames.push(chat_chunk(
                json!({"role": "assistant", "content": [part(None)]}),
                None,
            ));
            frames.push(chat_chunk(
                json!({"content": [part(Some(signature))]}),
                None,
            ));
            frames.push(chat_chunk(json!({"content": "checking"}), None));
            frames.push(chat_chunk(
                json!({"tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()},
                }]}),
                None,
            ));
            frames.push(chat_chunk(json!({}), Some("tool_calls")));
        }
        Turn::Tool { id, name, args } => {
            frames.push(chat_chunk(
                json!({"role": "assistant", "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()},
                }]}),
                None,
            ));
            frames.push(chat_chunk(json!({}), Some("tool_calls")));
        }
        Turn::Fail(status) => return ResponseTemplate::new(*status).set_body_string("scripted"),
        Turn::Reply(status, body) => {
            return ResponseTemplate::new(*status).set_body_string(body.clone());
        }
        Turn::Cut(prefix) => {
            frames.push(chat_chunk(
                json!({"role": "assistant", "content": prefix}),
                None,
            ));
            return sse(frames);
        }
    }
    let usage = json!({
        "id": "chatcmpl-scripted",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "scripted",
        "choices": [],
        "usage": {
            "prompt_tokens": usage.input,
            "completion_tokens": usage.output,
            "total_tokens": usage.input + usage.output,
        },
    });
    frames.push(format!("data: {usage}\n\n"));
    frames.push("data: [DONE]\n\n".to_string());
    sse(frames)
}

/// The reply to a Chat Completions request that did not ask for a stream, such as the
/// guardian's typed-extraction call.
fn chat_json(turn: &Turn, usage: Usage) -> ResponseTemplate {
    let message = match turn {
        Turn::Text(text) | Turn::Reasoned { text, .. } => {
            json!({"role": "assistant", "content": text})
        }
        Turn::Tool { id, name, args } | Turn::ContentReasoningThenTool { id, name, args, .. } => {
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [openai::tool_call(id, name, args)],
            })
        }
        Turn::Fail(status) => return ResponseTemplate::new(*status).set_body_string("scripted"),
        Turn::Reply(status, body) => {
            return ResponseTemplate::new(*status).set_body_string(body.clone());
        }
        Turn::Cut(_) => {
            return ResponseTemplate::new(500).set_body_string("a cut is only streamed");
        }
    };
    let mut body = openai::completion(message, "stop");
    body["usage"] = json!({
        "prompt_tokens": usage.input,
        "completion_tokens": usage.output,
        "total_tokens": usage.input + usage.output,
    });
    ResponseTemplate::new(200).set_body_json(body)
}

fn event(name: &str, data: Value) -> String {
    format!("event: {name}\ndata: {data}\n\n")
}

fn responses_response(turn: &Turn, usage: Usage, id: usize) -> ResponseTemplate {
    let mut frames = vec![event(
        "response.created",
        json!({"type": "response.created",
               "response": {"id": format!("resp_{id}"), "status": "in_progress", "output": []}}),
    )];
    let turn = &turn.answer();
    let output = match turn {
        Turn::Text(text) => {
            let (a, b) = halves(text);
            let message = |content: Value, status: &str| {
                json!({"type": "message", "id": format!("msg_{id}"), "role": "assistant",
                       "status": status, "content": content})
            };
            frames.push(event(
                "response.output_item.added",
                json!({"type": "response.output_item.added", "output_index": 0,
                       "item": message(json!([]), "in_progress")}),
            ));
            for delta in [a, b] {
                frames.push(event(
                    "response.output_text.delta",
                    json!({"type": "response.output_text.delta", "output_index": 0,
                           "content_index": 0, "item_id": format!("msg_{id}"), "delta": delta}),
                ));
            }
            let done = message(
                json!([{"type": "output_text", "text": text, "annotations": []}]),
                "completed",
            );
            frames.push(event(
                "response.output_item.done",
                json!({"type": "response.output_item.done", "output_index": 0, "item": done}),
            ));
            json!([done])
        }
        Turn::Tool {
            id: call_id,
            name,
            args,
        } => {
            let call = |arguments: &str, status: &str| {
                json!({"type": "function_call", "id": format!("fc_{id}"), "call_id": call_id,
                       "name": name, "arguments": arguments, "status": status})
            };
            frames.push(event(
                "response.output_item.added",
                json!({"type": "response.output_item.added", "output_index": 0,
                       "item": call("", "in_progress")}),
            ));
            frames.push(event(
                "response.function_call_arguments.delta",
                json!({"type": "response.function_call_arguments.delta", "output_index": 0,
                       "item_id": format!("fc_{id}"), "delta": args.to_string()}),
            ));
            let done = call(&args.to_string(), "completed");
            frames.push(event(
                "response.output_item.done",
                json!({"type": "response.output_item.done", "output_index": 0, "item": done}),
            ));
            json!([done])
        }
        Turn::Reasoned { .. } | Turn::ContentReasoningThenTool { .. } => {
            unreachable!("answer() drops the reasoning")
        }
        Turn::Fail(status) => return ResponseTemplate::new(*status).set_body_string("scripted"),
        Turn::Reply(status, body) => {
            return ResponseTemplate::new(*status).set_body_string(body.clone());
        }
        Turn::Cut(prefix) => {
            frames.push(event(
                "response.output_text.delta",
                json!({"type": "response.output_text.delta", "output_index": 0,
                       "content_index": 0, "item_id": format!("msg_{id}"), "delta": prefix}),
            ));
            return sse(frames);
        }
    };
    frames.push(event(
        "response.completed",
        json!({"type": "response.completed", "response": {
            "id": format!("resp_{id}"),
            "status": "completed",
            "output": output,
            "usage": {
                "input_tokens": usage.input,
                "output_tokens": usage.output,
                "total_tokens": usage.input + usage.output,
            },
        }}),
    ));
    sse(frames)
}

/// The reply to a request that did not ask for a stream, such as the compaction summarizer's.
fn responses_json(turn: &Turn, usage: Usage, id: usize) -> ResponseTemplate {
    let Turn::Text(text) = turn else {
        return ResponseTemplate::new(500).set_body_string("only text answers are scripted here");
    };
    ResponseTemplate::new(200).set_body_json(json!({
        "id": format!("resp_{id}"),
        "object": "response",
        "created_at": 1,
        "status": "completed",
        "model": "scripted",
        "output": [{"type": "message", "id": format!("msg_{id}"), "role": "assistant",
                    "status": "completed",
                    "content": [{"type": "output_text", "text": text, "annotations": []}]}],
        "usage": {
            "input_tokens": usage.input,
            "output_tokens": usage.output,
            "total_tokens": usage.input + usage.output,
        },
    }))
}

impl Respond for Scripted {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let at = self.next.fetch_add(1, Ordering::SeqCst);
        // Past the end of the script the last turn repeats, so a runaway loop is still served.
        let Some(turn) = self.turns.get(at).or(self.turns.last()) else {
            return ResponseTemplate::new(500).set_body_string("empty script");
        };
        let streamed = serde_json::from_slice::<Value>(&request.body)
            .is_ok_and(|body| body["stream"] == json!(true));
        match self.wire {
            Wire::Chat if !streamed => chat_json(turn, self.usage),
            Wire::Chat => chat_response(turn, self.usage),
            Wire::Responses if !streamed => responses_json(turn, self.usage, at),
            Wire::Responses => responses_response(turn, self.usage, at),
        }
    }
}

/// A synchronous callback fired when a request arrives at its route, with the route's
/// zero-based turn index. Test-only handoff hook: it must return promptly and must not block.
#[derive(Clone)]
pub struct ServeHook(Arc<dyn Fn(usize) + Send + Sync>);

impl ServeHook {
    pub fn new(f: impl Fn(usize) + Send + Sync + 'static) -> ServeHook {
        ServeHook(Arc::new(f))
    }

    fn fire(&self, at: usize) {
        (self.0)(at);
    }
}

impl std::fmt::Debug for ServeHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ServeHook(..)")
    }
}

/// One conversation of a routed endpoint: the requests whose first user message contains
/// `marker` are answered from `turns` in order, the last repeating, each after `delay`.
#[derive(Clone, Debug)]
pub struct Route {
    pub marker: String,
    pub turns: Vec<Turn>,
    pub delay: std::time::Duration,
    /// Match the marker against the last user message instead of the first.
    pub on_last_user: bool,
    /// Optional hook fired with the turn index before the response delay starts.
    pub on_serve: Option<ServeHook>,
}

impl Route {
    pub fn new(marker: &str, turns: Vec<Turn>) -> Route {
        Route {
            marker: marker.to_string(),
            turns,
            delay: std::time::Duration::ZERO,
            on_last_user: false,
            on_serve: None,
        }
    }

    /// Fires `hook` with the route's zero-based turn index each time a request arrives at it,
    /// before the response delay starts.
    pub fn on_serve(mut self, hook: impl Fn(usize) + Send + Sync + 'static) -> Route {
        self.on_serve = Some(ServeHook::new(hook));
        self
    }

    /// A route for a conversation told apart by its last user message, such as a fork, whose
    /// first user message is the same as its parent's.
    pub fn on_last_user(marker: &str, turns: Vec<Turn>) -> Route {
        Route {
            on_last_user: true,
            ..Route::new(marker, turns)
        }
    }

    pub fn slow(mut self, delay: std::time::Duration) -> Route {
        self.delay = delay;
        self
    }
}

/// An endpoint for tests with several agents talking at once: which conversation a request
/// belongs to is read from its first user message, so the order requests arrive in does not
/// matter.
struct Routed {
    wire: Wire,
    routes: Vec<(Route, AtomicUsize)>,
    usage: Usage,
}

fn text_of(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
        ),
        _ => None,
    }
}

/// The first user message of a request body, on either wire.
fn first_user(body: &Value) -> String {
    user_messages(body).next().unwrap_or_default()
}

/// The last user message of a request body, on either wire.
pub fn last_user(body: &Value) -> String {
    user_messages(body).last().unwrap_or_default()
}

fn user_messages(body: &Value) -> impl Iterator<Item = String> + '_ {
    body["messages"]
        .as_array()
        .or_else(|| body["input"].as_array())
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| text_of(&m["content"]))
}

impl Respond for Routed {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        let first = first_user(&body);
        let last = last_user(&body);
        let Some((route, next)) = self.routes.iter().find(|(route, _)| {
            let text = if route.on_last_user { &last } else { &first };
            text.contains(&route.marker)
        }) else {
            return ResponseTemplate::new(500).set_body_string(format!("no route for: {first}"));
        };
        let at = next.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = &route.on_serve {
            hook.fire(at);
        }
        let turn = route.turns.get(at).or(route.turns.last()).cloned();
        let streamed = body["stream"] == json!(true);
        let reply = match (self.wire, turn) {
            (_, None) => ResponseTemplate::new(500).set_body_string("empty route"),
            (Wire::Chat, Some(turn)) if !streamed => chat_json(&turn, self.usage),
            (Wire::Chat, Some(turn)) => chat_response(&turn, self.usage),
            (Wire::Responses, Some(turn)) if !streamed => responses_json(&turn, self.usage, at),
            (Wire::Responses, Some(turn)) => responses_response(&turn, self.usage, at),
        };
        if route.delay.is_zero() {
            reply
        } else {
            reply.set_delay(route.delay)
        }
    }
}

/// A scripted model endpoint.
pub struct Endpoint {
    pub server: MockServer,
}

impl Endpoint {
    pub async fn start(wire: Wire, turns: Vec<Turn>) -> Endpoint {
        Endpoint::start_with(wire, turns, Usage::default()).await
    }

    pub async fn start_with(wire: Wire, turns: Vec<Turn>, usage: Usage) -> Endpoint {
        Endpoint::start_under(wire, turns, usage, "").await
    }

    /// An endpoint whose route sits under `prefix`, as a gateway's does.
    pub async fn start_under(wire: Wire, turns: Vec<Turn>, usage: Usage, prefix: &str) -> Endpoint {
        let server = MockServer::start().await;
        let route = match wire {
            Wire::Chat => format!("{prefix}/chat/completions"),
            Wire::Responses => format!("{prefix}/responses"),
        };
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(Scripted {
                wire,
                turns,
                usage,
                next: AtomicUsize::new(0),
            })
            .mount(&server)
            .await;
        Endpoint { server }
    }

    /// An endpoint that answers each conversation from its own route.
    pub async fn start_routed(wire: Wire, routes: Vec<Route>) -> Endpoint {
        let server = MockServer::start().await;
        let path_for = match wire {
            Wire::Chat => "/chat/completions",
            Wire::Responses => "/responses",
        };
        Mock::given(method("POST"))
            .and(path(path_for))
            .respond_with(Routed {
                wire,
                routes: routes
                    .into_iter()
                    .map(|r| (r, AtomicUsize::new(0)))
                    .collect(),
                usage: Usage::default(),
            })
            .mount(&server)
            .await;
        Endpoint { server }
    }

    pub fn url(&self) -> String {
        self.server.uri()
    }

    /// The headers of the requests the model was sent, in order.
    pub async fn request_headers(&self) -> Vec<wiremock::http::HeaderMap> {
        self.server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .filter(|r| r.method.as_str() == "POST")
            .map(|r| r.headers.clone())
            .collect()
    }

    /// The JSON bodies of the requests the model was sent, in order.
    pub async fn requests(&self) -> Vec<Value> {
        self.server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .filter(|r| r.method.as_str() == "POST")
            .map(|r| serde_json::from_slice(&r.body).unwrap_or(Value::Null))
            .collect()
    }
}

/// A scratch world around the binary.
pub struct Sandbox {
    _tmp: TempDir,
    pub work: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
    /// Stands in for `$XDG_RUNTIME_DIR` (`%TEMP%` on Windows), where the session scratch directories go.
    pub runtime: PathBuf,
    env: Vec<(String, String)>,
    /// Variables the test host may have set that a run must not inherit.
    env_removed: Vec<String>,
}

pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The stdout lines parsed as JSON.
    pub fn lines(&self) -> Vec<Value> {
        self.stdout
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("`{l}`: {e}")))
            .collect()
    }
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let sandbox = Sandbox {
            work: root.join("work"),
            config: root.join("config"),
            data: root.join("data"),
            runtime: root.join("runtime"),
            _tmp: tmp,
            env: Vec::new(),
            env_removed: Vec::new(),
        };
        for dir in [
            &sandbox.work,
            &sandbox.config,
            &sandbox.data,
            &sandbox.runtime,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        sandbox
    }

    /// A sandbox whose only model is the scripted `openai-compatible` endpoint at `url`.
    pub fn compatible(url: &str) -> Sandbox {
        let sandbox = Sandbox::new();
        sandbox.point_at(url);
        sandbox
    }

    /// Makes the scripted `openai-compatible` endpoint at `url` the only model.
    pub fn point_at(&self, url: &str) {
        self.user_config(&format!(
            "[accounts.mock]\nkind = \"openai-compatible\"\nbase_url = \"{url}\"\nmodels = [\"scripted\"]\n\n[model]\nmodel = \"mock/scripted\"\n"
        ));
    }

    /// A sandbox whose model is a catalog-priced `openai` account at `url`.
    pub fn priced(url: &str) -> Sandbox {
        let mut sandbox = Sandbox::new();
        sandbox.user_config(&format!(
            "[accounts.paid]\nkind = \"openai\"\nbase_url = \"{url}\"\napi_key_env = \"PAID_KEY\"\nmodels = [\"gpt-4o-mini\"]\n\n[model]\nmodel = \"paid/gpt-4o-mini\"\n"
        ));
        sandbox.set_env("PAID_KEY", "sk-test-not-a-real-key");
        sandbox
    }

    /// The directory holding the session scratch directories under `runtime`.
    pub fn scratch_parent(&self) -> PathBuf {
        #[cfg(windows)]
        let name = format!(
            "fontaine-{}",
            fontaine_sdk::core::owner_only::current_user_sid().unwrap()
        );
        #[cfg(not(windows))]
        let name = "fontaine".to_string();
        self.runtime.join(name)
    }

    pub fn user_config(&self, text: &str) {
        write(&self.config.join("config.toml"), text);
    }

    /// A file next to the user's settings, such as a composition script.
    pub fn add_config_file(&self, name: &str, text: &str) {
        write(&self.config.join(name), text);
    }

    pub fn set_env(&mut self, name: &str, value: &str) {
        self.env.push((name.to_string(), value.to_string()));
    }

    /// Keeps a variable of the test host out of the runs.
    pub fn remove_env(&mut self, name: &str) {
        self.env_removed.push(name.to_string());
    }

    pub fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_fontaine"));
        cmd.args(args)
            .current_dir(&self.work)
            .env("FONTAINE_CONFIG_DIR", &self.config)
            .env("FONTAINE_DATA_DIR", &self.data)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("TMP", &self.runtime)
            .env("TEMP", &self.runtime)
            .env_remove("FONTAINE_LOG")
            .env_remove("MICROMEGAS_TELEMETRY_URL")
            .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
            .kill_on_drop(true);
        for name in &self.env_removed {
            cmd.env_remove(name);
        }
        for (name, value) in &self.env {
            cmd.env(name, value);
        }
        cmd
    }

    pub async fn run(&self, args: &[&str]) -> Output {
        self.run_with_stdin(args, "").await
    }

    pub async fn run_with_stdin(&self, args: &[&str], stdin: &str) -> Output {
        self.run_in_with_stdin(&self.work, args, stdin).await
    }

    /// A run started from `dir` instead of the sandbox's workspace.
    pub async fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        self.run_in_with_stdin(dir, args, "").await
    }

    async fn run_in_with_stdin(&self, dir: &Path, args: &[&str], stdin: &str) -> Output {
        let mut cmd = self.command(args);
        cmd.current_dir(dir);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let text = stdin.to_string();
        let writer = tokio::spawn(async move {
            let _ = input.write_all(text.as_bytes()).await;
            drop(input);
        });
        let out = child.wait_with_output().await.unwrap();
        let _ = writer.await;
        Output {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// A headless run with an explicit permission mode.
    pub async fn headless(&self, args: &[&str]) -> Output {
        let mut all = vec!["-p", "--permission-mode", "manual"];
        all.extend_from_slice(args);
        self.run(&all).await
    }

    /// Creates `relative` under the launch directory.
    pub fn add_file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.work.join(relative);
        write(&path, text);
        path
    }
}

pub use fontaine_testkit::fs::write;

/// The `bash` startup discovery finds on this host, or `None` when it finds no bash.
#[cfg(unix)]
pub fn discovered_bash() -> Option<fontaine_sdk::tools::command_shell::PosixShell> {
    let probe = fontaine_sdk::tools::git_bash::Probe {
        env: &|name| std::env::var_os(name),
        is_file: &|path| path.is_file(),
        read_file: &|path| std::fs::read_to_string(path).ok(),
    };
    match fontaine_sdk::tools::command_shell::discover(&probe) {
        Ok(found) if found.name == "bash" => Some(found),
        _ => None,
    }
}

/// The session's ledger records, oldest first.
pub fn ledger(s: &Sandbox, session: &str) -> Vec<Value> {
    let path = s
        .data
        .join("sessions")
        .join(session)
        .join("ledger")
        .join("ledger.jsonl");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
