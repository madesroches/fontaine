//! What a hook said, read into one shape for every handler type.

use serde_json::{Map, Value};

use super::CONTEXT_CAP_CHARS;
use crate::core::config::HookEvent;
use crate::core::permissions::HookError;

/// What a handler said, in one shape for every handler type.
#[derive(Debug, Default, Clone)]
pub struct Answer {
    /// Exit code 2 (the stderr), JSON `decision: "block"` (its `reason`), or a prompt's
    /// `ok: false` (its `reason`). May be empty text: the event supplies its default.
    pub blocked: Option<String>,
    /// The top-level JSON object, when there is one.
    pub json: Option<Map<String, Value>>,
    /// Non-JSON stdout on exit 0 (command only).
    pub plain: Option<String>,
    /// A prompt hook says more work can never satisfy it.
    pub impossible: bool,
}

impl Answer {
    pub(super) fn from_object(object: Map<String, Value>) -> Answer {
        let blocked =
            (object.get("decision").and_then(Value::as_str) == Some("block")).then(|| {
                object
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string()
            });
        Answer {
            blocked,
            json: Some(object),
            ..Answer::default()
        }
    }

    /// Plain text where only JSON is an answer: the events that decide a call read nothing else.
    pub(super) fn require_json(&self) -> Result<(), HookError> {
        let Some(text) = &self.plain else {
            return Ok(());
        };
        Err(match serde_json::from_str::<Value>(text) {
            Err(e) => HookError::malformed_by("stdout is not JSON", e),
            Ok(_) => HookError::malformed("stdout is not a JSON object"),
        })
    }

    /// The block reason, when it has text.
    pub fn reason(&self) -> Option<String> {
        self.blocked
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_string)
    }

    /// `hookSpecificOutput`, checked against the event name.
    pub(super) fn specific(
        &self,
        event: HookEvent,
    ) -> Result<Option<&Map<String, Value>>, HookError> {
        let Some(specific) = self.json.as_ref().and_then(|o| o.get("hookSpecificOutput")) else {
            return Ok(None);
        };
        let Some(map) = specific.as_object() else {
            return Err(HookError::malformed(
                "`hookSpecificOutput` is not an object",
            ));
        };
        if let Some(name) = map.get("hookEventName").and_then(Value::as_str)
            && name != event.wire_name()
        {
            return Err(HookError::malformed(format!(
                "`hookEventName` is `{name}`, not `{}`",
                event.wire_name()
            )));
        }
        Ok(Some(map))
    }

    /// `additionalContext`, capped.
    pub(super) fn context(&self, event: HookEvent) -> Result<Option<String>, HookError> {
        Ok(self
            .specific(event)?
            .and_then(|s| s.get("additionalContext"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(cap_context))
    }

    /// The model context an event that takes plain stdout gets: `additionalContext`, else the
    /// plain text.
    pub(super) fn context_or_plain(&self, event: HookEvent) -> Result<Option<String>, HookError> {
        if let Some(context) = self.context(event)? {
            return Ok(Some(context));
        }
        Ok(self
            .plain
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(cap_context))
    }
}

/// Cuts text a hook added for the model at [`CONTEXT_CAP_CHARS`], with a marker.
pub fn cap_context(text: &str) -> String {
    if text.chars().count() <= CONTEXT_CAP_CHARS {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(CONTEXT_CAP_CHARS).collect();
    cut.push_str("\n[hook output truncated at 10000 characters]");
    cut
}

/// Context a hook added, framed so the model knows it is not the user speaking.
pub fn hook_note(event: HookEvent, text: &str) -> String {
    format!(
        "[Hook context from {}, not the user's words: {text}]",
        event.config_key()
    )
}

/// The events whose `systemMessage` Claude Code discards.
pub(super) fn discards_system_message(event: HookEvent) -> bool {
    matches!(
        event,
        HookEvent::Notification
            | HookEvent::ActivityChanged
            | HookEvent::SessionEnd
            | HookEvent::StopFailure
            | HookEvent::PreCompact
            | HookEvent::PostCompact
    )
}
