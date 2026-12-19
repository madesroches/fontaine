//! The `initialize` answer: the model rows and context it carries, and reading it off a child.

use std::time::Duration;

use serde_json::{Value, json};

use super::child::{CliChild, protocol};
use super::cli::parse_version;
use super::protocol::{Event, Failure, Reader};
use super::transport::{next, rejected};
use super::{ClaudeError, ErrorKind};
use crate::core::line_reader::ReadFail;
use crate::core::providers::derived_facts::Capabilities;

/// One model the CLI's `initialize` answer lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRow {
    /// The id a user selects (`sonnet`).
    pub id: String,
    /// The id both rig and the CLI receive (`claude-sonnet-5-5`).
    pub canonical: String,
    /// Whether the row says the model draws from paid usage credits.
    pub credits: bool,
    /// What the row says about the model's reasoning controls.
    pub capabilities: Capabilities,
}

pub(crate) fn initialize_id() -> String {
    format!("fontaine-{}", uuid::Uuid::new_v4())
}

pub(crate) fn initialize_request(request_id: &str) -> Value {
    json!({
        "type": "control_request",
        "request_id": request_id,
        "request": { "subtype": "initialize" },
    })
}

/// What an `initialize` answer says about the account and the CLI. Missing or malformed fields
/// are `None`, never an error: they only select a cache layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliContext {
    pub email: Option<String>,
    pub version: Option<(u32, u32, u32)>,
}

/// The rows of an `initialize` answer with the context it carried.
#[derive(Debug)]
pub struct Listing {
    pub rows: Vec<ModelRow>,
    pub context: CliContext,
}

pub fn cli_context(response: &Value) -> CliContext {
    CliContext {
        email: response
            .get("account")
            .and_then(|account| account.get("email"))
            .and_then(Value::as_str)
            .filter(|email| !email.is_empty())
            .map(str::to_string),
        version: response
            .get("claude_code_version")
            .and_then(Value::as_str)
            .and_then(parse_version),
    }
}

/// The rows of an `initialize` answer. A credit marker that is anything but `false` counts as a
/// credit-billed model, so an unfamiliar marker fails closed.
pub fn model_rows(response: &Value) -> Result<Vec<ModelRow>, ClaudeError> {
    let models = response
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol("the Claude CLI's model listing has no models"))?;
    let mut rows = Vec::new();
    for model in models {
        let id = model
            .get("value")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| protocol("a model in the Claude CLI's listing has no id"))?;
        let canonical = ["resolvedModel", "resolved_model"]
            .iter()
            .find_map(|key| model.get(*key).and_then(Value::as_str))
            .filter(|c| !c.is_empty())
            .unwrap_or(id);
        let credits = [
            "usesUsageCredits",
            "usageCredits",
            "usage_credits",
            "billedToCredits",
        ]
        .iter()
        .filter_map(|key| model.get(*key))
        .any(|marker| !matches!(marker, Value::Null | Value::Bool(false)));
        rows.push(ModelRow {
            id: id.to_string(),
            canonical: canonical.to_string(),
            credits,
            capabilities: capabilities(model),
        });
    }
    Ok(rows)
}

/// The capability flags of one row; a field of the wrong type reads as absent, because the flags
/// are only an overlay on a listed sibling's facts.
fn capabilities(model: &Value) -> Capabilities {
    Capabilities {
        effort_levels: model
            .get("supportedEffortLevels")
            .and_then(Value::as_array)
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(|level| level.as_str().map(str::to_string))
                    .collect()
            }),
        adaptive_thinking: model
            .get("supportsAdaptiveThinking")
            .and_then(Value::as_bool),
        thinking_off: model.get("supportsThinkingOff").and_then(Value::as_bool),
    }
}

impl CliChild {
    /// Reads until the `initialize` answer to the already-written `request_id` and returns its
    /// model rows. Without a `reader` (a process that only lists) other lines are skipped; with
    /// one (a request's own process) every other line goes through the reader and any event
    /// but nothing is a protocol error, since no frame has asked for one yet.
    pub async fn list_models(
        &mut self,
        request_id: &str,
        idle: Duration,
        mut reader: Option<&mut Reader>,
    ) -> Result<Listing, Failure> {
        let fail = |message: &str| -> Failure { protocol(message).boxed() };
        loop {
            let line = match reader.as_deref() {
                Some(reader) => next(self, reader, idle).await?,
                None => match self.next_line(idle).await {
                    Ok(Some(line)) => line,
                    Ok(None) => {
                        return Err(fail("the Claude CLI ended before it listed its models"));
                    }
                    Err(ReadFail::Idle) => {
                        return Err(ClaudeError::new(
                            ErrorKind::SetupTimeout,
                            "the Claude CLI did not list its models in time",
                        )
                        .boxed());
                    }
                    Err(ReadFail::TooLong | ReadFail::Io) => {
                        return Err(fail("the Claude CLI's model listing was unreadable"));
                    }
                },
            };
            let value: Option<Value> = serde_json::from_slice(&line).ok();
            let answer = value.as_ref().and_then(|value| {
                let response = value.get("response")?;
                (value.get("type").and_then(Value::as_str) == Some("control_response")
                    && response.get("request_id").and_then(Value::as_str) == Some(request_id))
                .then_some(response)
            });
            let Some(response) = answer else {
                match reader.as_deref_mut() {
                    Some(reader) => {
                        let event = reader
                            .accept(&line)
                            .inspect_err(|e| rejected(&line, reader, e))?;
                        if !matches!(event, Event::Nothing) {
                            return Err(fail(
                                "the Claude CLI answered before it listed its models",
                            ));
                        }
                    }
                    None if value.is_none() => {
                        return Err(fail("the Claude CLI's model listing was not JSON"));
                    }
                    None => {}
                }
                continue;
            };
            if response.get("subtype").and_then(Value::as_str) != Some("success") {
                return Err(fail("the Claude CLI refused to list its models"));
            }
            let answer = response.get("response").unwrap_or(&Value::Null);
            return model_rows(answer)
                .map(|rows| Listing {
                    rows,
                    context: cli_context(answer),
                })
                .map_err(ClaudeError::boxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::path::PathBuf;
    #[cfg(unix)]
    use std::sync::Arc;

    #[cfg(unix)]
    use crate::core::providers::claude_subscription::child::Scratch;
    #[cfg(unix)]
    use crate::core::providers::claude_subscription::claude_error;
    #[cfg(unix)]
    use crate::core::providers::claude_subscription::cli::{Cli, Timeouts};
    #[cfg(unix)]
    use crate::core::providers::warn::Warn;

    #[test]
    fn credit_markers_fail_closed() {
        let rows = model_rows(&json!({"models": [
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5"},
            {"value": "opus", "resolvedModel": "claude-opus-5", "usesUsageCredits": false},
            {"value": "fast", "resolvedModel": "claude-opus-5-fast", "usesUsageCredits": true},
            {"value": "odd", "usageCredits": "yes"},
        ]}))
        .unwrap();
        let credits: Vec<bool> = rows.iter().map(|r| r.credits).collect();
        assert_eq!(credits, [false, false, true, true]);
        assert_eq!(rows[3].canonical, "odd");
    }

    #[test]
    fn capability_flags_are_read_and_wrong_types_read_as_absent() {
        let rows = model_rows(&json!({"models": [
            {"value": "a", "supportedEffortLevels": ["low", 3, "max"],
             "supportsAdaptiveThinking": true, "supportsThinkingOff": false},
            {"value": "b"},
            {"value": "c", "supportedEffortLevels": "high",
             "supportsAdaptiveThinking": "yes", "supportsThinkingOff": 1},
        ]}))
        .unwrap();
        assert_eq!(
            rows[0].capabilities,
            Capabilities {
                effort_levels: Some(vec!["low".into(), "max".into()]),
                adaptive_thinking: Some(true),
                thinking_off: Some(false),
            }
        );
        assert_eq!(rows[1].capabilities, Capabilities::default());
        assert_eq!(rows[2].capabilities, Capabilities::default());
    }

    #[test]
    fn a_listing_without_models_is_a_protocol_error() {
        assert!(model_rows(&json!({})).is_err());
        assert!(model_rows(&json!({"models": [{"nothing": 1}]})).is_err());
    }

    #[test]
    fn the_email_is_in_no_listing_error_text() {
        let email = "someone@private.example";
        for answer in [
            json!({"account": {"email": email}}),
            json!({"account": {"email": email}, "models": [{"nothing": 1}]}),
            json!({"account": {"email": email}, "models": "none"}),
        ] {
            let error = model_rows(&answer).unwrap_err();
            assert!(!error.to_string().contains(email), "{error}");
            assert!(!format!("{error:?}").contains(email), "{error:?}");
        }
    }

    #[cfg(unix)]
    async fn listing_with(script: &str) -> Result<Listing, ClaudeError> {
        let data = tempfile::tempdir().unwrap();
        let cli = Cli::new(
            Some(PathBuf::from("/bin/sh")),
            None,
            data.path(),
            Arc::new(|_| None),
            Timeouts::default(),
            Warn::process(),
        );
        std::fs::create_dir(cli.workdir()).unwrap();
        let scratch = Scratch::new(Warn::process()).unwrap();
        let mut child = cli
            .launch(scratch, vec!["-c".into(), script.into()], true)
            .unwrap();
        child
            .list_models("req", Duration::from_secs(5), None)
            .await
            .map_err(|failure| claude_error(&failure).cloned().unwrap())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_listing_is_a_protocol_error() {
        let error = listing_with(
            r#"echo '{"type":"control_response","response":{"request_id":"req","subtype":"error"}}'"#,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Protocol);
        assert_eq!(
            error.to_string(),
            "the Claude CLI refused to list its models"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_end_before_the_answer_is_a_protocol_error() {
        let error = listing_with(
            r#"echo '{"type":"system"}'; echo '{"type":"control_response","response":{"request_id":"other","subtype":"success"}}'"#,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Protocol);
        assert_eq!(
            error.to_string(),
            "the Claude CLI ended before it listed its models"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_answer_to_the_request_is_read_past_other_lines() {
        let listing = listing_with(
            r#"echo '{"type":"system"}'; echo '{"type":"control_response","response":{"request_id":"req","subtype":"success","response":{"models":[{"value":"sonnet","resolvedModel":"claude-sonnet-5-5"}],"account":{"email":"a@b.c"},"claude_code_version":"2.1.319"}}}'"#,
        )
        .await
        .unwrap();
        assert_eq!(listing.rows.len(), 1);
        assert_eq!(listing.rows[0].id, "sonnet");
        assert_eq!(listing.context.email.as_deref(), Some("a@b.c"));
        assert_eq!(listing.context.version, Some((2, 1, 319)));
    }

    #[test]
    fn the_context_is_read_and_missing_or_malformed_fields_give_none() {
        let context = cli_context(&json!({
            "account": {"email": "a@b.c"},
            "claude_code_version": "2.1.319",
        }));
        assert_eq!(context.email.as_deref(), Some("a@b.c"));
        assert_eq!(context.version, Some((2, 1, 319)));

        for account in [json!({}), json!({"email": ""}), json!({"email": 7})] {
            assert_eq!(cli_context(&json!({"account": account})).email, None);
        }
        assert_eq!(cli_context(&json!({})).email, None);
        for version in [json!(null), json!(7), json!("2.1"), json!("x.y.z")] {
            assert_eq!(
                cli_context(&json!({"claude_code_version": version})).version,
                None
            );
        }
        assert_eq!(cli_context(&json!({})).version, None);
    }
}
