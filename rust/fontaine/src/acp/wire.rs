//! JSON-RPC 2.0 framing of the Agent Client Protocol: one JSON object per line, requests and
//! notifications in both directions. The payloads are the schema crate's types; this module only
//! tells the four kinds of line apart and builds the envelopes around them.

use agent_client_protocol_schema::v1::Error;
use serde_json::{Value, json};

pub type RpcError = Error;

/// A line read from the client.
#[derive(Debug, PartialEq)]
pub enum Inbound {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    /// The client's answer to a request of ours.
    Response {
        id: Value,
        outcome: Result<Value, RpcError>,
    },
}

/// A line that is not a JSON-RPC message, with the error to answer it with. `id` is the request's
/// when it could be read, else null, as JSON-RPC asks.
#[derive(Debug, PartialEq)]
pub struct Malformed {
    pub id: Value,
    pub error: RpcError,
}

// The error is the cold path and is consumed at once to write one reply line.
#[allow(clippy::result_large_err)]
pub fn parse_line(line: &[u8]) -> Result<Inbound, Malformed> {
    let value: Value = serde_json::from_slice(line).map_err(|e| Malformed {
        id: Value::Null,
        error: RpcError::parse_error().data(e.to_string()),
    })?;
    let invalid = |id: Value, why: &str| Malformed {
        id,
        error: RpcError::invalid_request().data(why),
    };
    let Value::Object(mut message) = value else {
        return Err(invalid(Value::Null, "a message is a JSON object"));
    };
    let id = message.remove("id");
    if let Some(id) = &id
        && !matches!(id, Value::Null | Value::Number(_) | Value::String(_))
    {
        return Err(invalid(Value::Null, "`id` is a string, a number or null"));
    }
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(invalid(
            id.unwrap_or(Value::Null),
            "`jsonrpc` must be \"2.0\"",
        ));
    }
    let method = match message.remove("method") {
        Some(Value::String(method)) => Some(method),
        None => None,
        Some(_) => {
            return Err(invalid(id.unwrap_or(Value::Null), "`method` is a string"));
        }
    };
    let params = message.remove("params").unwrap_or(Value::Null);
    match (method, id) {
        (Some(method), Some(id)) => Ok(Inbound::Request { id, method, params }),
        (Some(method), None) => Ok(Inbound::Notification { method, params }),
        (None, Some(id)) => {
            let outcome = match (message.remove("result"), message.remove("error")) {
                (_, Some(error)) => Err(serde_json::from_value(error).unwrap_or_else(|e| {
                    RpcError::internal_error().data(format!("the error object is malformed: {e}"))
                })),
                (Some(result), None) => Ok(result),
                (None, None) => {
                    return Err(invalid(id, "a response has a `result` or an `error`"));
                }
            };
            Ok(Inbound::Response { id, outcome })
        }
        (None, None) => Err(invalid(Value::Null, "a message has a `method` or an `id`")),
    }
}

pub fn request(id: &str, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

pub fn response(id: &Value, outcome: &Result<Value, RpcError>) -> Value {
    match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
    }
}

/// `$/cancel_request`: the asker stopped waiting for the request `id`.
pub fn cancel_request(id: &str) -> Value {
    notification("$/cancel_request", json!({ "requestId": id }))
}

pub fn invalid_params(why: impl std::fmt::Display) -> RpcError {
    RpcError::invalid_params().data(why.to_string())
}

/// The JSON-RPC error for a failure on our side, carrying `why` as its message.
pub fn internal(why: impl Into<String>) -> RpcError {
    RpcError::new(-32603, why)
}

/// The session id names no live session (`-32002`).
pub fn session_not_found(id: &str) -> RpcError {
    RpcError::session_not_found(id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::result_large_err)]
    fn parse(text: &str) -> Result<Inbound, Malformed> {
        parse_line(text.as_bytes())
    }

    #[test]
    fn the_three_kinds_of_line_are_told_apart() {
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"a":1}}"#),
            Ok(Inbound::Request {
                id: json!(1),
                method: "initialize".into(),
                params: json!({"a": 1}),
            })
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","method":"session/cancel","params":{}}"#),
            Ok(Inbound::Notification {
                method: "session/cancel".into(),
                params: json!({}),
            })
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":"fontaine-3","result":{"ok":true}}"#),
            Ok(Inbound::Response {
                id: json!("fontaine-3"),
                outcome: Ok(json!({"ok": true})),
            })
        );
        let Ok(Inbound::Response {
            outcome: Err(error),
            ..
        }) = parse(
            r#"{"jsonrpc":"2.0","id":"fontaine-3","error":{"code":-32800,"message":"cancelled"}}"#,
        )
        else {
            panic!("an error response");
        };
        assert_eq!(error.message, "cancelled");
    }

    #[test]
    fn a_line_that_is_not_json_is_a_parse_error_with_a_null_id() {
        let bad = parse("{not json").unwrap_err();
        assert_eq!(bad.id, Value::Null);
        assert_eq!(serde_json::to_value(&bad.error).unwrap()["code"], -32700);
    }

    #[test]
    fn a_json_line_that_is_no_message_is_an_invalid_request() {
        for text in [
            "[1,2]",
            r#"{"id":1,"method":"x"}"#,
            r#"{"jsonrpc":"1.0","id":1,"method":"x"}"#,
            r#"{"jsonrpc":"2.0","id":1}"#,
            r#"{"jsonrpc":"2.0"}"#,
            r#"{"jsonrpc":"2.0","id":{"a":1},"method":"x"}"#,
        ] {
            let bad = parse(text).unwrap_err();
            assert_eq!(
                serde_json::to_value(&bad.error).unwrap()["code"],
                -32600,
                "{text}"
            );
        }
        // The id is kept when it could be read.
        assert_eq!(
            parse(r#"{"jsonrpc":"1.0","id":9,"method":"x"}"#)
                .unwrap_err()
                .id,
            json!(9)
        );
    }

    #[test]
    fn envelopes_carry_the_version_and_the_id() {
        assert_eq!(
            request("fontaine-1", "session/request_permission", json!({})),
            json!({"jsonrpc":"2.0","id":"fontaine-1","method":"session/request_permission","params":{}})
        );
        assert_eq!(
            response(&json!(4), &Ok(json!({"x": 1}))),
            json!({"jsonrpc":"2.0","id":4,"result":{"x":1}})
        );
        let failed = response(&json!(4), &Err(session_not_found("abc")));
        assert_eq!(failed["error"]["code"], -32002);
        assert_eq!(
            cancel_request("fontaine-2")["params"]["requestId"],
            "fontaine-2"
        );
    }
}
