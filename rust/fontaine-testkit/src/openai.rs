//! Non-streaming OpenAI chat-completion bodies. Callers that need another id, model or usage
//! overwrite those fields on the returned value.

use serde_json::{Value, json};

pub fn tool_call(id: &str, name: &str, arguments: &Value) -> Value {
    json!({
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()},
    })
}

pub fn completion(message: Value, finish_reason: &str) -> Value {
    json!({
        "id": "chatcmpl-scripted",
        "object": "chat.completion",
        "created": 1,
        "model": "scripted",
        "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}],
        "usage": {"prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120},
    })
}

pub fn text(content: &str) -> Value {
    completion(json!({"role": "assistant", "content": content}), "stop")
}

pub fn tool_calls(calls: Vec<Value>) -> Value {
    completion(
        json!({"role": "assistant", "content": null, "tool_calls": calls}),
        "tool_calls",
    )
}

/// The model calls `submit` with `verdict`.
pub fn submit(verdict: &Value) -> Value {
    tool_calls(vec![tool_call("call_1", "submit", verdict)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_call_arguments_are_a_string() {
        let c = tool_call("c1", "submit", &json!({"a": 1}));
        assert_eq!(c["type"], "function");
        assert_eq!(c["function"]["name"], "submit");
        assert_eq!(c["function"]["arguments"], "{\"a\":1}");
    }

    #[test]
    fn text_completion_shape() {
        let b = text("hi");
        assert_eq!(b["object"], "chat.completion");
        assert_eq!(b["choices"][0]["message"]["content"], "hi");
        assert_eq!(b["choices"][0]["finish_reason"], "stop");
        assert_eq!(b["usage"]["total_tokens"], 120);
    }

    #[test]
    fn submit_carries_the_verdict() {
        let b = submit(&json!({"decision": "allow"}));
        let msg = &b["choices"][0]["message"];
        assert!(msg["content"].is_null());
        assert_eq!(b["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(msg["tool_calls"][0]["id"], "call_1");
        assert_eq!(
            msg["tool_calls"][0]["function"]["arguments"],
            "{\"decision\":\"allow\"}"
        );
    }
}
