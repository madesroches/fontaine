//! Guardian `submit` arguments, in one explanation format: `"{decision} because of {rule}"`.

use serde_json::{Value, json};

pub fn verdict(decision: &str, rule: &str, confidence: f64) -> Value {
    explained(
        decision,
        rule,
        &format!("{decision} because of {rule}"),
        confidence,
    )
}

pub fn explained(decision: &str, rule: &str, explanation: &str, confidence: f64) -> Value {
    json!({
        "decision": decision,
        "rule": rule,
        "explanation": explanation,
        "confidence": confidence,
    })
}

pub fn allow(confidence: f64) -> Value {
    verdict("allow", "allow", confidence)
}

pub fn deny(rule: &str) -> Value {
    verdict("deny", rule, 0.97)
}

/// A `deny` that names a hard_deny match, which stays a refusal with a human present.
pub fn hard_deny(rule: &str, confidence: f64) -> Value {
    let mut v = verdict("deny", rule, confidence);
    v["hard_deny"] = Value::Bool(true);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_shape() {
        let v = verdict("deny", "Git Destructive", 0.9);
        assert_eq!(v["decision"], "deny");
        assert_eq!(v["rule"], "Git Destructive");
        assert_eq!(v["explanation"], "deny because of Git Destructive");
        assert_eq!(v["confidence"], 0.9);
        assert!(v.get("hard_deny").is_none());
    }

    #[test]
    fn allow_and_deny_defaults() {
        assert_eq!(allow(0.95)["rule"], "allow");
        assert_eq!(allow(0.95)["confidence"], 0.95);
        assert_eq!(deny("r")["confidence"], 0.97);
    }

    #[test]
    fn hard_deny_marks_the_verdict() {
        let v = hard_deny("Download+Execute", 0.99);
        assert_eq!(v["hard_deny"], true);
        assert_eq!(v["decision"], "deny");
    }

    #[test]
    fn explained_keeps_the_text() {
        assert_eq!(explained("allow", "r", "why", 0.5)["explanation"], "why");
    }
}
