use std::sync::Arc;

use crate::tools::ask_user::{Question, QuestionReply};
use crate::tools::mcp::{ElicitForm, ElicitReply, ElicitUrl};
use futures::future::BoxFuture;
use serde_json::Value;

use crate::core::config::PermissionMode;
use crate::core::gate::SessionState;
use crate::core::ledger::RemoteSender;
use crate::core::permission_rules::Rule;
use crate::core::preview::DiffPreview;
use crate::core::tier::Tier;
use crate::core::usage_pause::PauseInfo;

/// What the human is asked at an approval prompt.
#[derive(Clone, Debug)]
pub struct ApprovalRequest {
    pub tool: String,
    pub agent: String,
    /// The subagent's name; empty for the root.
    pub agent_name: String,
    pub tool_use_id: Option<String>,
    pub args: Value,
    /// The call: the full command, path or URL.
    pub summary: String,
    /// The call's other arguments, one `key: value` row per line, redacted and capped, so a prompt
    /// shows the whole call; empty when the summary shows them all or from a device that was sent
    /// none.
    pub arg_rows: String,
    /// Which part of the pipeline asked.
    pub tier: Tier,
    /// Why the call needs approval.
    pub reason: String,
    pub offers: Offers,
    /// The exact rule "allow session" and "always allow" would add.
    pub proposed_rule: Option<String>,
    /// The change an `edit` or `write` call would make, for the human to see.
    pub preview: Option<DiffPreview>,
}

/// Which answers beyond "allow once" and "deny" the prompt offers. Prompts forced by the floor
/// and shell calls that are not one literal simple command offer neither, because no allow rule
/// can act there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    pub session: bool,
    pub always: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    AllowOnce,
    AllowSession,
    AllowAlways,
    /// An answer from a host that can also change the call: the session allows and the mode it
    /// asks for hold from the next call, and new `args` send the call back through the whole
    /// pipeline.
    AllowUpdated {
        args: Option<Value>,
        grants: Vec<Rule>,
        mode: Option<PermissionMode>,
    },
    Deny {
        feedback: Option<String>,
    },
}

/// Who answers a prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HumanChannel {
    /// A person at the terminal.
    Present,
    /// Nobody: every would-prompt outcome becomes a denial.
    #[default]
    Absent,
    /// A host program answers for the person. It is asked exactly where a person would be, but it
    /// is never offered "always allow": nothing it says outlives the session.
    Delegate,
}

impl HumanChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            HumanChannel::Present => "present",
            HumanChannel::Absent => "absent",
            HumanChannel::Delegate => "delegate",
        }
    }
}

/// The human-approval callback.
pub trait Approver: Send + Sync {
    fn approve<'a>(&'a self, request: ApprovalRequest) -> BoxFuture<'a, Answer>;

    /// `approve` with the remote device that gave the answer, when one did. The pipeline calls
    /// this one, so the identity reaches the ledger and the audit log.
    fn approve_as<'a>(
        &'a self,
        request: ApprovalRequest,
    ) -> BoxFuture<'a, (Answer, Option<RemoteSender>)> {
        Box::pin(async move { (self.approve(request).await, None) })
    }

    /// Something the human should know that is not an answer to a prompt, such as a settings
    /// file that could not be written.
    fn notice(&self, _message: &str) {}

    /// A warning about the session itself. Defaults to stderr; a full-screen frontend must
    /// override it, since a stray line corrupts the screen.
    fn warn(&self, message: &str) {
        eprintln!("fontaine: warning: {message}");
    }

    /// The pinned guardian cannot be used at all (no credential, unknown account). Nothing is
    /// substituted silently: the human chooses whether to try again, to run with `manual`
    /// instead, or to leave the call denied.
    fn guardian_unavailable<'a>(
        &'a self,
        _info: GuardianUnavailable,
    ) -> BoxFuture<'a, UnavailableChoice> {
        Box::pin(async { UnavailableChoice::Deny })
    }

    /// The run is on hold because an account's usage window is spent. A frontend with a dialog
    /// offers resuming now, cancelling and switching account, and returns the choice; every
    /// other approver waits for the reset.
    fn usage_paused<'a>(&'a self, _info: PauseInfo) -> BoxFuture<'a, PauseChoice> {
        Box::pin(async { PauseChoice::Wait })
    }

    /// The model's multiple-choice questions for the human. Only a frontend with a dialog
    /// answers; every other approver reports that nobody can.
    fn ask_user<'a>(
        &'a self,
        _agent: &'a str,
        _questions: Vec<Question>,
    ) -> BoxFuture<'a, QuestionReply> {
        Box::pin(async { QuestionReply::Unavailable })
    }

    /// `ask_user` with the remote device that answered, when one did.
    fn ask_user_as<'a>(
        &'a self,
        agent: &'a str,
        questions: Vec<Question>,
    ) -> BoxFuture<'a, (QuestionReply, Option<RemoteSender>)> {
        Box::pin(async move { (self.ask_user(agent, questions).await, None) })
    }

    /// An MCP server's request for input. Only a frontend with a dialog answers; every other
    /// approver cancels, as Claude Code does in a non-interactive session.
    fn elicit<'a>(&'a self, _form: ElicitForm) -> BoxFuture<'a, ElicitReply> {
        Box::pin(async { ElicitReply::Cancel })
    }

    /// An MCP server's request to open a link. Only a frontend with a dialog answers; every
    /// other approver cancels, like every other unattended elicitation.
    fn elicit_url<'a>(&'a self, request: ElicitUrl) -> BoxFuture<'a, ElicitReply> {
        let _ = request;
        Box::pin(async { ElicitReply::Cancel })
    }
}

/// Why the guardian could not be asked, for the human who has to decide what to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardianUnavailable {
    /// `<account>/<model>`.
    pub model: String,
    pub reason: String,
    /// The call that needed it.
    pub tool: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnavailableChoice {
    /// Ask the guardian again; the surface has re-resolved or replaced it.
    Retry,
    /// Switch the session to `manual` and prompt for this call.
    Manual,
    /// Leave the call denied.
    Deny,
}

/// What the human chose while the run waits for a usage window to reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseChoice {
    /// Nothing: keep waiting.
    Wait,
    /// Go on now. The first request to meet the limit again pauses the run anew. A surface that
    /// switched to another account answers this too.
    Resume,
    /// Give up: waiting calls fail and pending gated calls are denied.
    Cancel,
}

/// An approver that denies everything, for runs where nobody can answer.
pub struct DenyAll;

impl Approver for DenyAll {
    fn approve<'a>(&'a self, _request: ApprovalRequest) -> BoxFuture<'a, Answer> {
        Box::pin(async { Answer::Deny { feedback: None } })
    }

    /// With no interface to show it on, a notice goes to stderr.
    fn notice(&self, message: &str) {
        eprintln!("fontaine: {message}");
    }
}

/// Wraps the session's approver so that nothing can reach the user while AFK mode is on: a
/// prompt is denied, a question goes unanswered and the guardian-unavailable dialog is skipped.
/// The pipeline already converts every would-prompt outcome with the right words and audit
/// fields; this is the backstop for any call site that asks anyway.
pub struct AfkApprover {
    inner: Arc<dyn Approver>,
    state: Arc<SessionState>,
}

impl AfkApprover {
    pub fn new(inner: Arc<dyn Approver>, state: Arc<SessionState>) -> AfkApprover {
        AfkApprover { inner, state }
    }
}

impl Approver for AfkApprover {
    fn approve<'a>(&'a self, request: ApprovalRequest) -> BoxFuture<'a, Answer> {
        if self.state.afk_on() {
            return Box::pin(async { Answer::Deny { feedback: None } });
        }
        self.inner.approve(request)
    }

    fn approve_as<'a>(
        &'a self,
        request: ApprovalRequest,
    ) -> BoxFuture<'a, (Answer, Option<RemoteSender>)> {
        if self.state.afk_on() {
            return Box::pin(async { (Answer::Deny { feedback: None }, None) });
        }
        self.inner.approve_as(request)
    }

    fn notice(&self, message: &str) {
        self.inner.notice(message);
    }

    fn warn(&self, message: &str) {
        self.inner.warn(message);
    }

    fn guardian_unavailable<'a>(
        &'a self,
        info: GuardianUnavailable,
    ) -> BoxFuture<'a, UnavailableChoice> {
        if self.state.afk_on() {
            return Box::pin(async { UnavailableChoice::Deny });
        }
        self.inner.guardian_unavailable(info)
    }

    fn usage_paused<'a>(&'a self, info: PauseInfo) -> BoxFuture<'a, PauseChoice> {
        // Nobody can answer while AFK, so the pause runs to its deadline.
        if self.state.afk_on() {
            return Box::pin(async { PauseChoice::Wait });
        }
        self.inner.usage_paused(info)
    }

    fn ask_user<'a>(
        &'a self,
        agent: &'a str,
        questions: Vec<Question>,
    ) -> BoxFuture<'a, QuestionReply> {
        if self.state.afk_on() {
            return Box::pin(async { QuestionReply::Unavailable });
        }
        self.inner.ask_user(agent, questions)
    }

    fn ask_user_as<'a>(
        &'a self,
        agent: &'a str,
        questions: Vec<Question>,
    ) -> BoxFuture<'a, (QuestionReply, Option<RemoteSender>)> {
        if self.state.afk_on() {
            return Box::pin(async { (QuestionReply::Unavailable, None) });
        }
        self.inner.ask_user_as(agent, questions)
    }

    fn elicit<'a>(&'a self, form: ElicitForm) -> BoxFuture<'a, ElicitReply> {
        if self.state.afk_on() {
            return Box::pin(async { ElicitReply::Cancel });
        }
        self.inner.elicit(form)
    }

    fn elicit_url<'a>(&'a self, request: ElicitUrl) -> BoxFuture<'a, ElicitReply> {
        if self.state.afk_on() {
            return Box::pin(async { ElicitReply::Cancel });
        }
        self.inner.elicit_url(request)
    }
}
