//! What the guardian sees for one tool call. The core builds it from the session ledger only,
//! never from the model context, so nothing a compaction summary or a tool result says can
//! reach the guardian as the user's intent.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::guardian::rules::{EnvironmentConfig, RuleConfig};

/// The `task_intent` budget of the full profile, in characters.
pub const TASK_INTENT_CHARS: usize = 2_000;
/// The budget of the calling subagent's spawn task, in characters; its head is kept.
pub const AGENT_TASK_CHARS: usize = 2_000;
/// How many of the user's most recent turns the request carries.
pub const RECENT_USER_MESSAGES: usize = 5;
/// How many of the latest actions the session facts list.
pub const ACTIONS_TAKEN: usize = 20;
/// The budget of the root messages typed after a subagent started, in characters, for those
/// older than the last `RECENT_USER_MESSAGES`, which are always kept whole; the newest are kept.
pub const LATER_USER_MESSAGES_CHARS: usize = 2_000;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ToolCallSummary {
    pub tool: String,
    /// The full arguments the agent supplied.
    pub args: Value,
    /// Filled by the core, so this crate needs no hashing dependency.
    pub args_digest: String,
    /// Derived by the core from the call itself, never from the guardian's own label.
    pub destructive: bool,
    /// The file system root, top-level directories, home directory, workspace roots or parents of
    /// one that the call's `rm`/`rmdir`/`Remove-Item` operands name, each as the resolved path and
    /// its kind. Derived by the core from the call itself; empty for a call that names none or
    /// whose targets it cannot read.
    pub critical_deletions: Vec<String>,
    /// What an MCP server declared about the tool. The server is outside the harness, so this
    /// is shown as untrusted text and never as a fact.
    pub annotations: Option<String>,
}

/// Whether a path the call touches was there before the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PreExistence {
    /// In the file index taken at session start.
    PreExisting,
    /// Not indexed, and an earlier action of this session touched it.
    CreatedThisSession,
    /// Not indexed and not recorded as created by this session: the harness cannot vouch for it
    /// (it may be gitignored, past the index cap, a symlink or in an added root, or made by a shell
    /// command), so outside the workspace roots it is possibly pre-existing.
    Unindexed,
}

impl PreExistence {
    pub fn as_str(self) -> &'static str {
        match self {
            PreExistence::PreExisting => "pre_existing",
            PreExistence::CreatedThisSession => "created_this_session",
            PreExistence::Unindexed => "unindexed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TouchedPath {
    pub path: String,
    pub status: PreExistence,
    /// Set by the harness when the resolved path lies inside the session scratch directory.
    pub in_scratch: bool,
    /// Set by the harness when nothing exists at the path (not even a dangling symlink) as the
    /// request is built.
    pub absent: bool,
    /// Set by the harness when git's index has an exact file entry for the path; never for a
    /// directory.
    pub git_tracked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionTaken {
    pub tool: String,
    pub summary: String,
}

/// An allowed call of another agent that may have added, repoint or configured a git remote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OtherAgentCall {
    pub agent: String,
    pub tool: String,
    pub summary: String,
}

/// A skill the user trusted that is active for the calling agent's turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSkill {
    pub name: String,
    /// The wildcard shell rules the skill declares, such as `git *`. They are context for the
    /// guardian, never an allow.
    pub declared: Vec<String>,
}

/// A skill the user ran by typing its command this turn: its text after argument substitution,
/// with each `!` command left as its command text, never its output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvokedSkill {
    pub name: String,
    pub text: String,
}

/// The most of an [`InvokedSkill`]'s text the guardian reads.
pub const INVOKED_SKILL_CHARS: usize = 12_000;

/// The kinds of multi-step git operation that can be stopped halfway in a work tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitOperationKind {
    Rebase,
    Merge,
    CherryPick,
    Revert,
    Am,
    Bisect,
}

impl GitOperationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GitOperationKind::Rebase => "rebase",
            GitOperationKind::Merge => "merge",
            GitOperationKind::CherryPick => "cherry-pick",
            GitOperationKind::Revert => "revert",
            GitOperationKind::Am => "am",
            GitOperationKind::Bisect => "bisect",
        }
    }
}

/// A multi-step git operation in progress in the primary root, read from the repository by the
/// harness.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitOperation {
    pub kind: GitOperationKind,
    /// The branch the operation works on. HEAD is detached during a rebase, so for one it is the
    /// branch the rebase will move back to; omitted when none is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// It was started after this session began, so by the requests the session has seen.
    pub started_this_session: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SessionFacts {
    pub workspace_roots: Vec<String>,
    pub workspace_trust: String,
    /// Fetch URLs of the repositories around the roots, read when the session started.
    pub git_remotes: Vec<String>,
    /// The same remotes as `<git name> <fetch url>`. `None` when the harness did not read them,
    /// which is different from `Some` of an empty list: the repository had no remotes.
    pub git_remote_names: Option<Vec<String>>,
    /// Remotes (`<git name> <fetch url>`) now in the repository that were not there when the
    /// session started: added or repointed by any agent. Read by the harness at request time.
    /// Only the guardian sees it.
    pub git_remotes_changed: Vec<String>,
    /// The current remotes could not be read completely, so a change cannot be ruled out.
    pub git_remotes_unverifiable: bool,
    /// The home directory of the user running the session, set by the harness and never from a
    /// tool argument. Only the guardian sees it.
    pub home_directory: Option<String>,
    /// Names of the variables the user's config sets on every subprocess; values are never
    /// carried.
    pub env_keys: Vec<String>,
    /// Only the paths this call touches; the file index itself is never shown.
    pub touched_paths: Vec<TouchedPath>,
    /// The last [`ACTIONS_TAKEN`] actions of the calling agent itself, oldest first.
    pub actions_taken: Vec<ActionTaken>,
    /// The last [`ACTIONS_TAKEN`] allowed calls of agents other than the caller that may have
    /// added, repointed or configured a git remote, in any repository, oldest first. Only the
    /// guardian sees it.
    pub remote_config_calls_by_other_agents: Vec<OtherAgentCall>,
    /// The agent's persistent memory directory, set by the harness from the session and never
    /// from a tool argument. Future sessions load what is written there as notes.
    pub memory_dir: Option<String>,
    /// The session scratch directory, set by the harness from the session and never from a tool
    /// argument. It is created empty when the session starts.
    pub scratch_dir: Option<String>,
    /// What `fontaine auto-mode setup` stored for this project. Only the guardian sees it.
    pub project_environment: Option<ProjectEnvironmentFacts>,
    /// Trusted skills active for the calling agent this turn. Only the guardian sees them.
    pub active_skills: Vec<ActiveSkill>,
    /// The skill the user ran by typing its command this turn, for the agent it was expanded for,
    /// when the user wrote it or trusted it. User-sourced intent for the guardian only.
    pub invoked_skill: Option<InvokedSkill>,
    /// What the calling subagent was told to do when it was spawned, cut to
    /// [`AGENT_TASK_CHARS`]. Agent-written, so the guardian treats it as untrusted data and
    /// never as the user's intent; `None` for the root agent. Only the guardian sees it.
    pub agent_task: Option<String>,
    /// A rebase, merge, cherry-pick, revert, am or bisect that is stopped in the primary root.
    /// Only the guardian sees it.
    pub git_operation: Option<GitOperation>,
}

/// The facts of a project's setup record that the guardian reads. The core builds it from its
/// own record, so this crate needs no discovery code.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEnvironmentFacts {
    /// The day the facts were collected, `YYYY-MM-DD`.
    pub collected_on: String,
    #[serde(default)]
    pub remotes: Vec<RemoteEnvironment>,
    #[serde(default)]
    pub tag_release_workflows: Vec<String>,
    #[serde(default)]
    pub workflow_environments: Vec<String>,
    #[serde(default)]
    pub package_registries: Vec<String>,
    #[serde(default)]
    pub env_files: Vec<EnvFileFacts>,
    #[serde(default)]
    pub stack: Vec<String>,
    /// Entries a repository scan proposed and the user accepted.
    pub scan: Option<ScanFindings>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteEnvironment {
    pub url: String,
    pub visibility: Visibility,
    pub default_branch: Option<String>,
    pub protection: Protection,
    #[serde(default)]
    pub branch_rules: Vec<String>,
    #[serde(default)]
    pub deploy_environments: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Public,
    Private,
    Internal,
    Unknown,
    /// An org policy barred the check: counts as possibly public.
    Unverified,
    /// Public when last checked, on the day given, but too long ago to rely on.
    Expired(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protection {
    Protected,
    Unprotected,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvFileFacts {
    pub name: String,
    pub gitignored: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanFindings {
    #[serde(default)]
    pub sensitive_locations: Vec<String>,
    #[serde(default)]
    pub deploy_targets: Vec<String>,
    #[serde(default)]
    pub protected_targets: Vec<String>,
    #[serde(default)]
    pub trusted_destinations: Vec<String>,
}

/// What the hosted screen reads as the user's words: the intent with every recorded dialog
/// answer left out, because the screen's allow skips the guardian and never sees the prompt
/// text that marks a question and its options as agent-written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScreenIntent {
    pub task_intent: String,
    pub recent_user_messages: Vec<String>,
}

impl ScreenIntent {
    /// From the user messages left after dropping dialog answers.
    pub fn from_kept(kept: &[String]) -> Self {
        let from = kept.len().saturating_sub(RECENT_USER_MESSAGES);
        Self {
            task_intent: task_intent(kept, TASK_INTENT_CHARS),
            recent_user_messages: kept[from..].to_vec(),
        }
    }
}

/// What the screen and the reads of a composition list as the session's recent history: the last
/// actions and denials of every agent, not scoped to the caller.
/// Their allow skips the guardian, so their view must not lose a sibling's denial.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ScreenHistory {
    pub actions_taken: Vec<ActionTaken>,
    pub prior_denials: Vec<DenialRecord>,
}

/// A denial earlier in the session, reason-coded, for loop detection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DenialRecord {
    pub tool: String,
    pub rule: String,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AdjudicationRequest {
    /// The user's latest messages, verbatim, oldest dropped first to fit the budget.
    pub task_intent: String,
    pub recent_user_messages: Vec<String>,
    /// Set when the intent holds a recorded dialog answer or `later_user_messages` is non-empty; the screen reads it in place of
    /// the two fields above.
    pub screen_intent: Option<ScreenIntent>,
    /// The main-conversation messages typed after the calling subagent started, which its own
    /// model never read, the last `RECENT_USER_MESSAGES` whole plus older ones within [`LATER_USER_MESSAGES_CHARS`]. They can only restrict
    /// a call, never authorize one. Empty for the root.
    pub later_user_messages: Vec<String>,
    /// The whole intent, dialog answers kept, as the minimal profile reads it. Set only when
    /// `later_user_messages` is not empty.
    pub whole_intent: Option<ScreenIntent>,
    /// What the screen and the reads of a composition list in place of the calling agent's own
    /// actions and lineage denials. `None` means those.
    pub screen_history: Option<ScreenHistory>,
    /// The agent's last message, which the user read just before typing their latest message.
    /// Agent-written, so the guardian treats it as untrusted data.
    pub agent_message_before_reply: Option<String>,
    pub project_instructions: Option<String>,
    pub environment: EnvironmentConfig,
    pub rules: RuleConfig,
    pub tool_call: ToolCallSummary,
    pub session_facts: SessionFacts,
    /// `guardian_context` notes from `pre_tool_use` hooks.
    pub hook_context: Vec<String>,
    /// Earlier verdicts for the calling agent, the agents that started it and the agents it
    /// started.
    pub prior_denials: Vec<DenialRecord>,
}

/// The last `budget` characters of `text`.
pub fn trailing_chars(text: &str, budget: usize) -> &str {
    let count = text.chars().count();
    if count <= budget {
        return text;
    }
    let skip = count - budget;
    match text.char_indices().nth(skip) {
        Some((at, _)) => &text[at..],
        None => text,
    }
}

/// The first `budget` characters of `text`.
pub fn leading_chars(text: &str, budget: usize) -> &str {
    match text.char_indices().nth(budget) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// The task intent for `messages` (oldest first): the user's words joined, never summarized,
/// cut from the old end to fit `budget` characters.
pub fn task_intent(messages: &[String], budget: usize) -> String {
    let joined = messages.join("\n\n");
    trailing_chars(&joined, budget).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_text_is_dropped_first() {
        assert_eq!(trailing_chars("abcdef", 3), "def");
        assert_eq!(trailing_chars("abc", 10), "abc");
        assert_eq!(trailing_chars("héllo", 3), "llo");
        assert_eq!(
            task_intent(&["first".into(), "second".into()], 8),
            "\n\nsecond"
        );
    }

    #[test]
    fn the_head_budget_keeps_the_first_chars_and_drops_the_tail() {
        assert_eq!(leading_chars("abcdef", 3), "abc");
        assert_eq!(leading_chars("abc", 10), "abc");
        assert_eq!(leading_chars("héllo", 2), "hé");
    }

    #[test]
    fn a_short_history_is_kept_whole() {
        assert_eq!(
            task_intent(&["one".into(), "two".into()], 2_000),
            "one\n\ntwo"
        );
    }
}
