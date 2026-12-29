//! A startup message for the user, with enough structure for a surface to style it: how serious
//! it is, a short headline, and what to do about it.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
}

/// Which notices a headless run in a mode that never reaches the guardian still prints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// A notice only a run that can reach the guardian is owed.
    #[default]
    General,
    /// A model-list entry skipped as unusable.
    SkippedEntry,
    /// A model whose facts were derived or are missing: a subagent stays quiet for it in the
    /// expectation that the run states it.
    ModelFacts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub severity: Severity,
    pub headline: String,
    pub hint: Option<String>,
    pub kind: Kind,
}

impl Notice {
    pub fn info(text: impl Into<String>) -> Self {
        Notice {
            severity: Severity::Info,
            headline: text.into(),
            hint: None,
            kind: Kind::General,
        }
    }

    pub fn warning(headline: impl Into<String>, hint: Option<String>) -> Self {
        Notice {
            severity: Severity::Warning,
            headline: headline.into(),
            hint,
            kind: Kind::General,
        }
    }

    pub fn with_kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    pub fn contains(&self, needle: &str) -> bool {
        self.headline.contains(needle) || self.hint.as_deref().is_some_and(|h| h.contains(needle))
    }
}

impl fmt::Display for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.hint {
            Some(hint) => write!(f, "{} — {hint}", self.headline),
            None => f.write_str(&self.headline),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_joins_headline_and_hint() {
        let n = Notice::warning("head", Some("do this".into()));
        assert_eq!(n.to_string(), "head — do this");
        assert_eq!(n.severity, Severity::Warning);
        assert!(n.contains("do this") && n.contains("head") && !n.contains("zzz"));
    }

    #[test]
    fn info_has_no_hint() {
        let n = Notice::info("just so");
        assert_eq!(n.severity, Severity::Info);
        assert_eq!(n.to_string(), "just so");
        assert_eq!(n.hint, None);
    }
}
