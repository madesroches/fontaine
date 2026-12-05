//! The prompt of a stream-json `user` line, shared by `fontaine -p --input-format stream-json` and
//! the Claude-compatible entry point so both read the same line the same way.

use serde_json::Value;

/// Why a line could not be accepted. It ends the run.
#[derive(Debug, PartialEq, Eq)]
pub struct Malformed(pub String);

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The prompt of a user message: a string, or the text blocks of an array joined with a newline.
pub(crate) fn user_text(value: &Value) -> Result<String, Malformed> {
    let content = value
        .pointer("/message/content")
        .ok_or_else(|| Malformed("a `user` line has no `message.content`".into()))?;
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = block.get("text").and_then(Value::as_str) {
                            parts.push(t);
                        }
                    }
                    other => {
                        return Err(Malformed(format!(
                            "a `user` message holds a `{}` content block, which is not supported; only text blocks are",
                            other.unwrap_or("untyped")
                        )));
                    }
                }
            }
            parts.join("\n")
        }
        _ => {
            return Err(Malformed(
                "`message.content` must be a string or an array of content blocks".into(),
            ));
        }
    };
    if text.trim().is_empty() {
        return Err(Malformed("a `user` line holds an empty prompt".into()));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(content: Value) -> Value {
        json!({"type": "user", "message": {"role": "user", "content": content}})
    }

    #[test]
    fn string_content_is_the_prompt() {
        assert_eq!(user_text(&line(json!("hi"))).unwrap(), "hi");
    }

    #[test]
    fn one_text_block_is_the_prompt() {
        let value = line(json!([{"type": "text", "text": "hi"}]));
        assert_eq!(user_text(&value).unwrap(), "hi");
    }

    #[test]
    fn text_blocks_join_with_a_newline() {
        let value = line(json!([
            {"type": "text", "text": "a"},
            {"type": "text", "text": "b"}
        ]));
        assert_eq!(user_text(&value).unwrap(), "a\nb");
    }

    #[test]
    fn an_image_block_is_rejected() {
        let value = line(json!([
            {"type": "text", "text": "a"},
            {"type": "image", "source": {}}
        ]));
        let err = user_text(&value).unwrap_err();
        assert!(err.0.contains("`image` content block"), "{err}");
    }

    #[test]
    fn an_untyped_block_is_rejected() {
        let err = user_text(&line(json!([{"text": "a"}]))).unwrap_err();
        assert!(err.0.contains("`untyped` content block"), "{err}");
    }

    #[test]
    fn content_that_is_neither_string_nor_array_is_rejected() {
        let err = user_text(&line(json!(3))).unwrap_err();
        assert!(err.0.contains("string or an array"), "{err}");
    }

    #[test]
    fn missing_content_is_rejected() {
        let err = user_text(&json!({"type": "user", "message": {}})).unwrap_err();
        assert!(err.0.contains("no `message.content`"), "{err}");
    }

    #[test]
    fn a_blank_prompt_is_rejected() {
        for content in [
            json!("  \n"),
            json!([]),
            json!([{"type": "text", "text": " "}]),
        ] {
            let err = user_text(&line(content)).unwrap_err();
            assert!(err.0.contains("empty prompt"), "{err}");
        }
    }
}
