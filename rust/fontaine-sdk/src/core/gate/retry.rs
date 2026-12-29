//! The guardian denials the human can review with `/denied`, and the one-shot approvals that
//! let a denied call through once. Both locks feed a permission decision, so a poisoned lock
//! panics.

use std::sync::Mutex;

use crate::tools::lock::lock;

/// A guardian denial the human can look at again with `/denied`.
#[derive(Clone, Debug, PartialEq)]
pub struct DeniedCall {
    pub tool: String,
    pub agent: String,
    pub tool_use_id: Option<String>,
    pub args: serde_json::Value,
    pub args_digest: String,
    pub summary: String,
    pub rule: String,
    pub explanation: String,
    /// Set once the human retried it with `r`.
    pub retried: bool,
}

/// Who granted a one-shot retry. The audit record names it, and only a human's grant counts as a
/// human approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetrySource {
    Human,
    /// A user `permission_denied` hook, by id.
    Hook(String),
}

/// A one-shot approval of a call the guardian denied: the same agent, tool and
/// arguments, consumed by the next matching call.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RetryApproval {
    source: RetrySource,
    agent: String,
    tool: String,
    args_digest: String,
}

/// The guardian denials the human can review with `/denied`, and the one-shot approvals that
/// let a denied call through once.
#[derive(Default)]
pub struct RetryBook {
    denied: Mutex<Vec<DeniedCall>>,
    retries: Mutex<Vec<RetryApproval>>,
}

impl RetryBook {
    pub fn record(&self, call: DeniedCall) {
        lock(&self.denied, "denied").push(call);
    }

    /// Every call the guardian denied, oldest first.
    pub fn denied(&self) -> Vec<DeniedCall> {
        lock(&self.denied, "denied").clone()
    }

    /// Records the human's one-shot approval of denied call `index` (as `/denied` lists it): the
    /// next call by the same agent with the same tool and arguments goes past the guardian.
    /// The deterministic floor still runs first. Returns the call, or `None` for a bad index or a
    /// call already approved, so one entry queues one approval.
    pub fn approve(&self, index: usize) -> Option<DeniedCall> {
        let mut denied = lock(&self.denied, "denied");
        let call = denied.get_mut(index)?;
        if call.retried {
            return None;
        }
        call.retried = true;
        let approval = RetryApproval {
            source: RetrySource::Human,
            agent: call.agent.clone(),
            tool: call.tool.clone(),
            args_digest: call.args_digest.clone(),
        };
        let call = call.clone();
        drop(denied);
        lock(&self.retries, "retries").push(approval);
        Some(call)
    }

    /// Queues a one-shot retry approval for a call by `agent` with this tool and arguments digest,
    /// the same grant `/denied` then `r` makes, without a list entry to point at.
    pub fn grant(&self, source: RetrySource, agent: &str, tool: &str, args_digest: &str) {
        lock(&self.retries, "retries").push(RetryApproval {
            source,
            agent: agent.to_string(),
            tool: tool.to_string(),
            args_digest: args_digest.to_string(),
        });
    }

    /// Consumes the retry approval matching this call, if there is one.
    pub fn take(&self, agent: &str, tool: &str, args_digest: &str) -> Option<RetrySource> {
        let mut retries = lock(&self.retries, "retries");
        retries
            .iter()
            .position(|r| r.agent == agent && r.tool == tool && r.args_digest == args_digest)
            .map(|at| retries.remove(at).source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: &str) -> DeniedCall {
        DeniedCall {
            tool: tool.to_string(),
            agent: "main".to_string(),
            tool_use_id: None,
            args: serde_json::json!({}),
            args_digest: "digest".to_string(),
            summary: format!("{tool} something"),
            rule: "destructive".to_string(),
            explanation: "why not".to_string(),
            retried: false,
        }
    }

    #[test]
    fn record_then_denied_lists_the_calls_oldest_first() {
        let book = RetryBook::default();
        book.record(call("first"));
        book.record(call("second"));
        let tools: Vec<String> = book.denied().into_iter().map(|c| c.tool).collect();
        assert_eq!(tools, ["first", "second"]);
    }

    #[test]
    fn approve_returns_the_call_and_marks_it_retried() {
        let book = RetryBook::default();
        book.record(call("first"));
        let approved = book.approve(0).unwrap();
        assert_eq!(approved.tool, "first");
        assert!(approved.retried);
        assert!(book.denied()[0].retried);
        assert!(book.approve(0).is_none());
        assert!(book.approve(5).is_none());
    }

    #[test]
    fn grant_then_take_matches_the_same_call_once() {
        let book = RetryBook::default();
        let source = RetrySource::Hook("hook-1".to_string());
        book.grant(source.clone(), "main", "shell", "digest");
        assert!(book.take("other", "shell", "digest").is_none());
        assert!(book.take("main", "read", "digest").is_none());
        assert!(book.take("main", "shell", "other").is_none());
        assert_eq!(book.take("main", "shell", "digest"), Some(source));
        assert!(book.take("main", "shell", "digest").is_none());
    }

    #[test]
    fn approve_queues_a_human_approval_for_that_call() {
        let book = RetryBook::default();
        book.record(call("shell"));
        book.approve(0).unwrap();
        assert_eq!(
            book.take("main", "shell", "digest"),
            Some(RetrySource::Human)
        );
        assert!(book.take("main", "shell", "digest").is_none());
    }
}
