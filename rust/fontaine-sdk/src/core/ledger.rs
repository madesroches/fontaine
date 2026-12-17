//! The session ledger: the append-only record of what the human said and what the harness did,
//! kept apart from the model context that compaction rewrites. Only the harness writes it,
//! never the model, and nothing here removes or edits a record.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use gix::bstr::ByteSlice;
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::afk_report::{AfkLedgerState, AfkSource, AssessmentResult, OutcomeStatus};
use crate::core::audit::Converted;
use crate::core::checkpoint::RewindWhat;
use crate::core::owner_only;
use crate::core::project_env::ProjectEnvironment;
use crate::core::tier::Tier;
use crate::core::usage_pause::PauseEnd;
use crate::tools::gate::ROOT_AGENT;
use crate::tools::lock::lock;

pub const LEDGER_DIR: &str = "ledger";
pub const LEDGER_FILE: &str = "ledger.jsonl";

/// The trailing characters of a root turn's final answer the ledger keeps.
pub const AGENT_REPLY_CHARS: usize = 2_000;

/// Paths the pre-session file index holds before it records that it was cut short.
pub const FILE_INDEX_CAP: usize = 50_000;

/// Where a main-conversation message came from, which decides what the guardian may read into
/// it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageOrigin {
    /// Every writer but the two below, and records from ledgers that predate the field.
    #[default]
    Other,
    /// The human's answers in an `ask_user_question` dialog, recorded by the harness.
    Dialog,
    /// Typed at the idle prompt after the previous turn's answer was shown.
    Prompt,
}

/// The authenticated remote sender of a line that arrived through the remote inbox: the peer's
/// iroh node id and the id the sender gave the message. Absent on every record a person typed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSender {
    pub node: String,
    pub message_id: String,
}

impl RemoteSender {
    /// The leading characters of the node id, enough to tell senders apart on screen.
    pub fn short_node(&self) -> &str {
        let end = self
            .node
            .char_indices()
            .nth(10)
            .map_or(self.node.len(), |(i, _)| i);
        &self.node[..end]
    }
}

impl MessageOrigin {
    fn is_other(&self) -> bool {
        *self == MessageOrigin::Other
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // records are short-lived values written once
pub enum Record {
    SessionStart {
        session_id: String,
        permission_mode: String,
        workspace_roots: Vec<String>,
        workspace_trust: String,
        git_remotes: Vec<String>,
        /// Each remote as `<git name> <fetch url>`; `None` when the remotes were not read completely or
        /// the ledger predates the field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_remote_names: Option<Vec<String>>,
        /// What else decides where a push goes (every URL and push URL, URL rewrite rules, a digest of each
        /// included config file); empty when there was no repository, `None` in a ledger that predates
        /// the field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_push_state: Option<Vec<String>>,
        /// The same three facts per root, so a continuation with other roots compares each root
        /// against its own baseline; empty in a ledger that predates the field, whose combined
        /// fields above are then the baseline of every root of the start.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        root_baselines: Vec<AddedRoot>,
        /// Names of the `[env]` overrides every subprocess gets; never their values.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env_keys: Vec<String>,
        /// The session ran non-interactively (`-p`); absent in ledgers written before it was recorded.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        headless: bool,
        /// Project hooks, MCP servers and skill commands were allowed to load; absent means they
        /// were not, or the ledger predates the field.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        project_executables: bool,
        /// What `fontaine auto-mode setup` stored for the project, as this session loaded it:
        /// filtered to the current remotes, with an expired `public` already downgraded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_environment: Option<ProjectEnvironment>,
    },
    /// The human ran `/auto-mode-setup` and accepted its result. The latest value wins.
    ProjectEnvironment {
        project_environment: ProjectEnvironment,
    },
    FileIndex {
        paths: Vec<String>,
        truncated: bool,
    },
    /// The git operation that was stopped in the primary root when the session began, `None` when
    /// there was none. Appended only when the session is not continued, so it keeps meaning "at
    /// the start of the session" across resumes; an older ledger has none.
    GitOperationAtStart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation: Option<crate::guardian::GitOperationKind>,
    },
    /// A human message, verbatim. `agent` names the subagent it was typed to in that agent's
    /// view; `None` is the main conversation. `attachments` names the labels of any inline
    /// files it carried.
    UserMessage {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "MessageOrigin::is_other")]
        origin: MessageOrigin,
        /// Set when the line arrived through the remote inbox; `text` stays verbatim. It is not
        /// an origin value because an older build fails to read an unknown one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteSender>,
    },
    /// The tail of a root turn's final answer, written by the harness. The user's next message
    /// replies to it, which the guardian reads as untrusted data beside that message.
    AgentReply {
        text: String,
    },
    ModeChange {
        from: String,
        to: String,
    },
    /// The human turned the guardian and the permission floor off or back on with
    /// `/guardian-disable` and `/guardian-enable`. The toggle state is session-scoped and never
    /// carried into another session; the record itself is kept in this session's ledger.
    GuardianOff {
        off: bool,
        /// The remote line that confirmed the toggle; absent for a local confirmation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteSender>,
    },
    /// The human trusted a skill's `allowed-tools` at one version of its file in the TUI. The
    /// CLI's `plugin trust` writes no record.
    SkillTrust {
        name: String,
        digest: String,
    },
    /// The human installed, updated, removed, enabled or disabled a plugin, or reloaded the
    /// plugins, in the TUI. `op` is `install`, `update`, `uninstall`, `enable`, `disable` or
    /// `reload`; `plugin` and `fingerprint` are empty when the operation names none.
    PluginChange {
        op: String,
        plugin: String,
        fingerprint: String,
    },
    /// The human submitted a bug report with `/bug`. `url` is the issue URL or the prefilled-issue
    /// URL.
    BugReport {
        method: String,
        level: String,
        url: String,
    },
    Approval {
        tool: String,
        agent: String,
        scope: String,
        /// The remote device that answered; `message_id` holds the dialog id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteSender>,
    },
    Grant {
        rule: String,
    },
    Denial {
        tool: String,
        agent: String,
        reason: String,
        /// The audit rule label the denial carried, such as `Git Destructive` or `deny_rule`.
        #[serde(default)]
        rule: Option<String>,
        /// A compact, credential-redacted summary of the call.
        #[serde(default)]
        summary: String,
        /// The pipeline stage that refused the call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tier: Option<Tier>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_use_id: Option<String>,
        /// The digest of the call's arguments, as the audit record carries it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<String>,
        /// The absolute paths the call touches.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paths: Vec<String>,
        /// The would-prompt outcome this denial stands in for, when nobody could be asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        converted: Option<Converted>,
        /// Why the guardian failed closed, when it did: `error`, `timeout`, `unparseable`,
        /// `low_confidence`, `unavailable` or `not_signed_in`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fail_closed: Option<String>,
        /// The rule's explanation without the advice to the model, redacted and cut short.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        explanation: Option<String>,
        /// The remote device that answered the prompt; `message_id` holds the dialog id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteSender>,
    },
    Action {
        tool: String,
        agent: String,
        /// The absolute paths the call touches, as the scope validator resolved them.
        #[serde(default)]
        paths: Vec<String>,
        /// The subset of `paths` that was absent on disk when the call was allowed, so a call
        /// that touches an existing file never marks it as made by this session.
        #[serde(default)]
        created: Vec<String>,
        /// A compact, credential-redacted summary of the arguments.
        #[serde(default)]
        summary: String,
        /// The pipeline stage that allowed the call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tier: Option<Tier>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_use_id: Option<String>,
        /// The digest of the call's arguments, as the audit record carries it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<String>,
        /// A shell call that may add, repoint or configure a git remote, or one the harness
        /// could not rule that out for. Decided when the call was recorded, on its full command.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remote_config: bool,
    },
    /// How an allowed call ended. Written by the result pipeline after the tool returned, so a
    /// call with no outcome is one whose end was never seen.
    ToolOutcome {
        tool_use_id: String,
        agent: String,
        status: OutcomeStatus,
    },
    /// The human turned AFK mode on or off. The flag is session-scoped and never restored by a
    /// resume; the records are what the report is built from.
    Afk {
        on: bool,
        source: AfkSource,
        /// The paired device that changed the mode; absent for a local change. It is not an
        /// `AfkSource` value because an older build fails to read an unknown one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteSender>,
    },
    /// Repeated denials paused `auto` while AFK was on, so nobody could resume it.
    AfkBlocked {},
    /// The session temperature reached its ceiling and the session was stopped. It stays stopped,
    /// across resume and fork, until an `AfkReviewed` follows.
    AfkStop {
        value: f64,
        ceiling: f64,
        /// The ledger positions of the denials that made up the temperature.
        contributing: Vec<u64>,
    },
    /// The human reviewed a stopped session and let it continue.
    AfkReviewed {},
    /// What the independent review of an AFK stretch found. The latest record for a stretch
    /// replaces earlier ones.
    AfkAssessment {
        /// The ledger position of the `Afk` record that started the stretch.
        stretch_seq: u64,
        result: AssessmentResult,
    },
    /// A directory added to the workspace roots after the session started.
    AddDir {
        root: String,
        /// The root's own fetch URLs when it was added: the baseline its remotes are compared
        /// against. `None` in a ledger that predates the field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_remotes: Option<Vec<String>>,
        /// The root's remotes as `<git name> <fetch url>`; `None` when not read completely.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_remote_names: Option<Vec<String>>,
        /// As on `SessionStart`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_push_state: Option<Vec<String>>,
    },
    /// This session continues another one: `resume` and `continue` reopen it, `fork` copies it
    /// under a new id. Session grants are never carried over.
    Resumed {
        source: String,
        how: String,
    },
    /// A subagent started or ended, or two agents exchanged a message. What an agent was told
    /// to do is not recorded here as anything the human said; the `task` of a `spawned` record
    /// is agent-written context for the guardian, never intent.
    Agent {
        event: String,
        agent: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        detail: Option<String>,
        /// The agent's name, set on `spawned`; records from before names existed lack it.
        #[serde(default)]
        name: Option<String>,
        /// The concrete model reference the agent runs on, set on `spawned`, so a resumed
        /// session revives it on that one; records from before it lack it.
        #[serde(default)]
        model: Option<String>,
        /// What the agent was told to do, set on `spawned`; records from before it lack it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
    },
    /// A `!` command the human ran in their own shell, outside the permission pipeline. `None`
    /// when it did not exit with a code, such as when it was interrupted.
    UserShell {
        command: String,
        exit_code: Option<i32>,
        /// The paired device that sent the line; absent for a command typed at the host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteSender>,
    },
    /// The human emptied the model's context with `/clear`. The guardian's view of what the
    /// human asked starts again here.
    ContextCleared {},
    /// The session was named, by `--name` or `/rename`; the latest record wins. Like `Scheduled`
    /// it is not something the human asked, so it stays out of the guardian's view of intent.
    SessionNamed {
        name: String,
    },
    /// A scheduled task was created, ran, was cancelled or ran out. The prompt it runs is not
    /// recorded: a task fires as a harness note, never as something the human said, so this
    /// record is not part of the guardian's view of the user's intent.
    Scheduled {
        event: ScheduleEvent,
        id: String,
        /// `user` for `/loop`, `model` for `cron_create`.
        origin: String,
        cron: String,
        recurring: bool,
    },
    /// The human rewound to the start of an earlier prompt with `/rewind`. Nothing before it is
    /// removed: approvals, grants and denials stay. The guardian's view of what the human asked
    /// drops the `dropped_user_messages` most recent messages, which the rewind retracted.
    Rewound {
        turn: u64,
        what: RewindWhat,
        dropped_user_messages: usize,
    },
    /// A `/goal` was set, ended or paused. The condition is not recorded: it is in the
    /// `UserMessage` of the line that set it, and a goal turn is a harness note, never something
    /// the human said.
    Goal {
        event: GoalEvent,
        evaluations: u32,
        /// Why a goal paused when its own caps did not: AFK mode, background work, a check-in at
        /// the turn or cost cap, or the evaluator finding it waits for the user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// A model request failed and ended the agent's turn. `class` is the stable error class the
    /// `api_error` telemetry event carries; `message` is the failure as shown to the user.
    RequestFailed {
        agent: String,
        class: String,
        message: String,
        /// The redacted raw CLI lines behind a `claude-subscription` protocol rejection; they can
        /// hold model text and tool output.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        events: Vec<String>,
    },
    /// A model list ran out of quota on its serving entry and moved on. `role` is the list's
    /// role, if it has one; `from` and `to` are `<account>/<model>`.
    ModelFellThrough {
        agent: String,
        role: Option<String>,
        from: String,
        to: String,
        class: String,
    },
    /// The run was put on hold because `account`'s usage window is spent. `reset_at` is Unix
    /// epoch seconds, when the provider said when it resets.
    UsagePaused {
        role: String,
        account: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reset_at: Option<u64>,
    },
    /// The hold ended, and how.
    UsageResumed {
        end: PauseEnd,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalEvent {
    Set,
    Met,
    Impossible,
    Cleared,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleEvent {
    Created,
    Fired,
    Deleted,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub ts_ms: u64,
    #[serde(flatten)]
    pub record: Record,
}

struct Tail {
    file: File,
    next_seq: u64,
}

/// A path as the ledger compares it: the same file spelled with or without a Windows verbatim
/// prefix, or in another letter case on Windows, is one path.
pub fn path_key(path: &str) -> String {
    #[cfg(windows)]
    {
        path.trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string()
    }
}

/// What the ledger records about one subagent's lifecycle, oldest first: its spawn, the
/// status of its latest finished run, or `None` while no run has finished (a crash
/// mid-run, or a resume still in flight).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRecord {
    pub id: String,
    /// The id when the spawn record predates names.
    pub name: String,
    pub parent: Option<String>,
    pub agent_type: String,
    /// The model it was spawned on, when the record says.
    pub model: Option<String>,
    /// What it was told to do at spawn, when the record says. Agent-written, never intent.
    pub task: Option<String>,
    pub ended: Option<String>,
    /// `user_messages.len()` when the agent was spawned or last resumed, capped by its parent's
    /// own cutoff at that moment, in the coordinate of `AgentMessage::after`: the
    /// main-conversation messages before it are what the agent's own model read, so they are all
    /// the root intent it has. A later resume of an ancestor never moves it.
    pub intent_upto: usize,
    /// `LedgerView::main_turns` at the same point.
    pub turn_at_spawn: u64,
    /// `LedgerView::denials.len()` at the same point.
    pub denials_at_spawn: usize,
    /// `turn_at_spawn` of the top of the agent's line as it stood when the agent was spawned or
    /// last resumed, so a later resume of an ancestor leaves it alone.
    pub top_turn_at_spawn: u64,
    /// The denial count at that point for each ancestor, nearest first: what the line above
    /// held when each link of it was spawned.
    pub ancestor_denials: Vec<usize>,
}

struct SpawnPoint {
    intent_upto: usize,
    top_turn: u64,
    ancestor_denials: Vec<usize>,
}

/// A root and the remotes it had when its baseline was taken: at the session's first start, or
/// when `/add-dir` or a continued launch brought it in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AddedRoot {
    pub root: String,
    /// `None` when the ledger predates the field, so the root has no baseline.
    #[serde(default)]
    pub git_remotes: Option<Vec<String>>,
    #[serde(default)]
    pub git_remote_names: Option<Vec<String>>,
    #[serde(default)]
    pub git_push_state: Option<Vec<String>>,
}

/// What the ledger's records add up to, kept beside the file so the guardian's request is built
/// from the ledger without re-reading it for every call.
#[derive(Debug)]
pub struct LedgerView {
    pub workspace_roots: Vec<String>,
    pub workspace_trust: String,
    pub git_remotes: Vec<String>,
    /// `<git name> <fetch url>` per remote; `None` when the session start did not record them.
    pub git_remote_names: Option<Vec<String>>,
    /// What else decides where a push goes, at the start; `None` when the start did not record it.
    pub git_push_state: Option<Vec<String>>,
    /// The roots added after the start, each with the remotes it had when added.
    pub added_roots: Vec<AddedRoot>,
    /// A `SessionStart` was seen; a later one (a continuation) keeps its remote baseline.
    session_started: bool,
    /// The roots the first `SessionStart` read the remotes of: the ones its baseline covers.
    started_roots: Vec<String>,
    pub env_keys: Vec<String>,
    pub project_environment: Option<ProjectEnvironment>,
    index: HashSet<String>,
    pub index_truncated: bool,
    /// What the session start recorded about a stopped git operation: `None` when it recorded
    /// nothing (an older ledger), `Some(None)` when none was in progress.
    pub git_operation_at_start: Option<Option<crate::guardian::GitOperationKind>>,
    /// Every human message typed to the main conversation, verbatim, oldest first.
    pub user_messages: Vec<String>,
    /// The latest `SessionNamed` name, so a draw need not re-read the file.
    pub session_name: Option<String>,
    /// The origin of each entry of `user_messages`, kept in step with it.
    user_origins: Vec<MessageOrigin>,
    /// The final answers of root turns, oldest first.
    agent_replies: Vec<AgentReply>,
    /// The messages typed to a subagent, oldest first.
    pub agent_messages: Vec<AgentMessage>,
    /// One entry per subagent the ledger has seen, in spawn order.
    pub agents: Vec<AgentRecord>,
    /// One past the largest `agent-<n>` ordinal the ledger recorded spawning, so a resumed
    /// session mints ids that never collide with a previous process's.
    pub next_agent: u64,
    pub actions: Vec<ActionEntry>,
    pub denials: Vec<DenialEntry>,
    /// The main-conversation turns the human has started: every main `UserMessage` that is not a
    /// dialog answer. A clear or a rewind never lowers it, so a turn number is never reused.
    pub main_turns: u64,
    afk: AfkLedgerState,
    touched: HashSet<String>,
    /// Distinct resolved paths of allowed `write`, `edit` and `notebook_edit` calls, in the order
    /// first seen. Whether the call then succeeded, or a rewind reverted it, is not known here.
    written: Vec<String>,
    written_keys: HashSet<String>,
}

/// The tools whose allowed calls name files the session was permitted to change.
const WRITING_TOOLS: [&str; 3] = ["write", "edit", "notebook_edit"];

/// What a session's ledger adds up to for `/recap`: counts and path sets, not text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerRecap {
    /// The human's messages since the last `/clear` or `/rewind`.
    pub user_messages: Vec<String>,
    /// Files allowed to be written or edited over the whole session, first seen first.
    pub written: Vec<String>,
    /// Allowed calls per tool over the whole session, most used first, ties by name.
    pub tools: Vec<(String, usize)>,
    pub denials: usize,
    pub last_denial: Option<DenialEntry>,
    /// How the latest AFK stretch stands or ended; `None` when AFK was never on.
    pub afk: Option<crate::core::afk_report::AfkOutcome>,
    /// Subagents spawned over the whole session.
    pub agents_spawned: usize,
}

impl Default for LedgerView {
    fn default() -> LedgerView {
        LedgerView {
            workspace_roots: Vec::new(),
            added_roots: Vec::new(),
            session_started: false,
            started_roots: Vec::new(),
            workspace_trust: String::new(),
            git_remotes: Vec::new(),
            git_remote_names: None,
            git_push_state: None,
            env_keys: Vec::new(),
            project_environment: None,
            index: HashSet::new(),
            index_truncated: false,
            git_operation_at_start: None,
            user_messages: Vec::new(),
            session_name: None,
            user_origins: Vec::new(),
            agent_replies: Vec::new(),
            agent_messages: Vec::new(),
            agents: Vec::new(),
            // No spawned record yet: the first id is agent-1.
            next_agent: 1,
            actions: Vec::new(),
            denials: Vec::new(),
            main_turns: 0,
            afk: AfkLedgerState::default(),
            touched: HashSet::new(),
            written: Vec::new(),
            written_keys: HashSet::new(),
        }
    }
}

/// The `n` of an `agent-<n>` id, when it is one; ids of any other shape are ignored.
fn agent_ordinal(id: &str) -> Option<u64> {
    id.strip_prefix("agent-").and_then(|rest| rest.parse().ok())
}

/// A human message typed to one subagent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentMessage {
    pub agent: String,
    pub text: String,
    /// How many main-conversation messages came before it, which places it for a rewind.
    pub after: usize,
}

/// The tail of a root turn's final answer.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AgentReply {
    /// How many main-conversation messages came before it, as `AgentMessage::after`.
    after: usize,
    text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionEntry {
    pub tool: String,
    pub agent: String,
    pub summary: String,
    pub remote_config: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DenialEntry {
    pub tool: String,
    pub agent: String,
    pub rule: String,
    pub summary: String,
    /// `LedgerView::main_turns` when the denial was recorded.
    pub turn: u64,
}

/// Whether a path was there before the session began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Existence {
    /// In the file index taken at session start.
    PreExisting,
    /// Not indexed, and an earlier action of this session created it.
    CreatedThisSession,
    /// Not indexed and untouched so far.
    Unindexed,
}

impl LedgerView {
    /// The human messages that are intent for `caller`: those typed to the main conversation,
    /// and those typed to `caller` or one of its `ancestors`, in the order they were typed.
    /// The words of a sibling's or a descendant's view never count.
    pub fn intent_for(&self, ancestry: &[String]) -> Vec<String> {
        self.intent_with_origin(ancestry, None)
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    /// `intent_for`, each message with its origin. A message typed to a subagent is `Other`.
    /// With `upto`, only the main-conversation messages before that position count: the ones the
    /// caller had been given at its own spawn or latest resume point, capped by its parent's. The messages typed in the views of
    /// `ancestry` count wherever they fall.
    pub fn intent_with_origin(
        &self,
        ancestry: &[String],
        upto: Option<usize>,
    ) -> Vec<(String, MessageOrigin)> {
        let mut merged = Vec::new();
        let mut agents = self
            .agent_messages
            .iter()
            .filter(|message| ancestry.contains(&message.agent))
            .peekable();
        let cut = upto.unwrap_or(usize::MAX);
        for (at, text) in self.user_messages.iter().enumerate().take(cut) {
            while let Some(message) = agents.next_if(|message| message.after <= at) {
                merged.push((message.text.clone(), MessageOrigin::Other));
            }
            let origin = self.user_origins.get(at).copied().unwrap_or_default();
            merged.push((text.clone(), origin));
        }
        merged.extend(agents.map(|message| (message.text.clone(), MessageOrigin::Other)));
        merged
    }

    /// The main-conversation messages typed at or after `upto`, each with its origin: what a
    /// subagent's own model never read. Empty without a cutoff.
    pub fn later_main_messages(&self, upto: Option<usize>) -> Vec<(String, MessageOrigin)> {
        let Some(upto) = upto else {
            return Vec::new();
        };
        self.user_messages
            .iter()
            .enumerate()
            .skip(upto)
            .map(|(at, text)| {
                let origin = self.user_origins.get(at).copied().unwrap_or_default();
                (text.clone(), origin)
            })
            .collect()
    }

    /// The agent's last message before the user's latest main-conversation message, when that
    /// message was typed at the idle prompt in reply to it and is also the last entry of
    /// `intent_with_origin(ancestry, upto)`.
    ///
    /// With `upto`, the latest message is the one just before the cutoff, so a later root reply
    /// is never paired with a subagent's call.
    ///
    /// Several replies can share a position when harness-started turns record no user message;
    /// the last is the one the user saw. A message of any other origin was not typed in reply to
    /// the last answer, so it pairs with nothing.
    pub fn reply_before_last(&self, ancestry: &[String], upto: Option<usize>) -> Option<&str> {
        let end = upto
            .unwrap_or(self.user_messages.len())
            .min(self.user_messages.len());
        let last = end.checked_sub(1)?;
        if self.user_origins.get(last) != Some(&MessageOrigin::Prompt) {
            return None;
        }
        // Positional, not by text: a subagent message equal to the main one must not pair. One
        // typed in the view after the cutoff merges behind it and would be the last entry.
        if self
            .agent_messages
            .iter()
            .any(|message| ancestry.contains(&message.agent) && message.after > last)
        {
            return None;
        }
        self.agent_replies
            .iter()
            .rev()
            .find(|reply| reply.after == last)
            .map(|reply| reply.text.as_str())
    }

    /// Where an agent started or resumed under `parent` stands: the message cutoff capped by the
    /// parent's own so a child never counts what its parent had not read, and the line above as
    /// the parent's record holds it.
    fn spawn_point(&self, parent: Option<&str>) -> SpawnPoint {
        let up = parent.and_then(|id| self.agents.iter().rev().find(|a| a.id == id));
        let mut ancestor_denials = vec![self.denials.len()];
        if let Some(up) = up {
            ancestor_denials.extend(&up.ancestor_denials);
        }
        SpawnPoint {
            intent_upto: up.map_or(self.user_messages.len(), |up| {
                self.user_messages.len().min(up.intent_upto)
            }),
            top_turn: up.map_or(self.main_turns, |up| up.top_turn_at_spawn),
            ancestor_denials,
        }
    }

    /// The denials `caller` may be shown: its own and its descendants', and those of the agents
    /// that started it made before they started its line (`ancestry`: the caller and every agent
    /// above it below the root). Siblings' and cousins' are left out. The root's view is
    /// bounded to this root turn and the one before; a subagent's ancestors' denials to the same
    /// window at its top ancestor's spawn. A link with no `spawned` record bounds nothing.
    pub fn lineage_denials(&self, caller: &str, ancestry: &[String]) -> Vec<&DenialEntry> {
        let record = |id: &str| self.agents.iter().rev().find(|agent| agent.id == id);
        let own = record(caller);
        let is_descendant = |agent: &str| {
            let mut at = agent.to_string();
            // A tree is a few layers deep; the bound keeps a corrupt parent link finite.
            for _ in 0..64 {
                if at == caller {
                    return true;
                }
                match record(&at) {
                    Some(found) => {
                        at = found
                            .parent
                            .clone()
                            .unwrap_or_else(|| ROOT_AGENT.to_string());
                    }
                    None => return false,
                }
            }
            false
        };
        // Each ancestor with the number of denials the ledger held when the next link was spawned.
        let ancestors: Vec<(&str, Option<usize>)> = ancestry
            .iter()
            .enumerate()
            .map(|(at, link)| {
                let parent = ancestry.get(at + 1).map_or(ROOT_AGENT, String::as_str);
                // A link resumed after the caller started must not widen what the caller sees,
                // so the caller's own snapshot of the line above bounds it too.
                let snapshot = own.and_then(|found| found.ancestor_denials.get(at).copied());
                let bound = match (record(link).map(|found| found.denials_at_spawn), snapshot) {
                    (Some(link), Some(snapshot)) => Some(link.min(snapshot)),
                    (link, snapshot) => link.or(snapshot),
                };
                (parent, bound)
            })
            .collect();
        let top_turn = ancestry
            .last()
            .and_then(|top| record(top))
            .map(|top| top.turn_at_spawn)
            .into_iter()
            .chain(own.map(|found| found.top_turn_at_spawn))
            .min()
            .map(|turn| turn.saturating_sub(1));
        let root_window = self.main_turns.saturating_sub(1);
        self.denials
            .iter()
            .enumerate()
            .filter(|(index, denial)| {
                if caller == ROOT_AGENT {
                    return denial.turn >= root_window;
                }
                if is_descendant(&denial.agent) {
                    return true;
                }
                ancestors.iter().any(|(ancestor, bound)| {
                    *ancestor == denial.agent
                        && bound.is_none_or(|before| *index < before)
                        && top_turn.is_none_or(|from| denial.turn >= from)
                })
            })
            .map(|(_, denial)| denial)
            .collect()
    }

    /// The figures `/recap` reports. Only the human's messages honor `/clear` and `/rewind`;
    /// everything else covers the whole session, earlier processes of a resumed one included.
    pub fn recap(&self) -> LedgerRecap {
        let mut counts: Vec<(String, usize)> = Vec::new();
        for action in &self.actions {
            match counts.iter_mut().find(|(tool, _)| *tool == action.tool) {
                Some((_, n)) => *n += 1,
                None => counts.push((action.tool.clone(), 1)),
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        LedgerRecap {
            user_messages: self.user_messages.clone(),
            written: self.written.clone(),
            tools: counts,
            denials: self.denials.len(),
            last_denial: self.denials.last().cloned(),
            afk: self.afk.latest(),
            agents_spawned: self.agents.len(),
        }
    }

    pub fn existence(&self, path: &str) -> Existence {
        let key = path_key(path);
        if self.index.contains(&key) {
            Existence::PreExisting
        } else if self.touched.contains(&key) {
            Existence::CreatedThisSession
        } else {
            Existence::Unindexed
        }
    }

    /// The AFK state the records so far add up to: the open stretch's temperature, an unreviewed
    /// stop, and how the latest stretch ended.
    pub fn afk(&self) -> &AfkLedgerState {
        &self.afk
    }

    /// Whether a root has a remote baseline: the first start read it, or an `AddDir` recorded one.
    pub fn root_has_baseline(&self, root: &str) -> bool {
        self.started_roots.iter().any(|r| r == root)
            || self.added_roots.iter().any(|added| added.root == root)
    }

    /// Whether a `SessionStart` has been recorded, so the next one is a continuation.
    pub fn session_started(&self) -> bool {
        self.session_started
    }

    fn apply(&mut self, seq: u64, record: &Record) {
        self.afk.apply(seq, record);
        match record {
            Record::SessionStart {
                workspace_roots,
                workspace_trust,
                git_remotes,
                git_remote_names,
                git_push_state,
                root_baselines,
                env_keys,
                project_environment,
                ..
            } => {
                self.workspace_roots = workspace_roots.clone();
                self.workspace_trust = workspace_trust.clone();
                // A continuation or fork appends another start; the remotes were baselined by
                // the first, and a repoint made since must not become the new baseline.
                if !self.session_started {
                    self.session_started = true;
                    self.started_roots = workspace_roots.clone();
                    self.added_roots = root_baselines.clone();
                    self.git_remotes = git_remotes.clone();
                    self.git_remote_names = git_remote_names.clone();
                    self.git_push_state = git_push_state.clone();
                }
                self.env_keys = env_keys.clone();
                // Assigned even when absent, so a resume after the file is gone clears it.
                self.project_environment = project_environment.clone();
            }
            Record::ProjectEnvironment {
                project_environment,
            } => self.project_environment = Some(project_environment.clone()),
            Record::FileIndex { paths, truncated } => {
                self.index = paths.iter().map(|p| path_key(p)).collect();
                self.index_truncated = *truncated;
            }
            Record::GitOperationAtStart { operation } => {
                self.git_operation_at_start = Some(*operation);
            }
            Record::UserMessage {
                text,
                agent: None,
                origin,
                ..
            } => {
                self.user_messages.push(text.clone());
                self.user_origins.push(*origin);
                if *origin != MessageOrigin::Dialog {
                    self.main_turns += 1;
                }
            }
            Record::UserMessage {
                text,
                agent: Some(agent),
                ..
            } => self.agent_messages.push(AgentMessage {
                agent: agent.clone(),
                text: text.clone(),
                after: self.user_messages.len(),
            }),
            Record::AgentReply { text } => self.agent_replies.push(AgentReply {
                after: self.user_messages.len(),
                text: text.clone(),
            }),
            Record::ContextCleared {} => {
                self.user_messages.clear();
                self.user_origins.clear();
                self.agent_replies.clear();
                self.agent_messages.clear();
                // Nothing before the clear is kept, and everything after it was typed after
                // every spawn.
                for agent in &mut self.agents {
                    agent.intent_upto = 0;
                }
            }
            Record::Action {
                tool,
                agent,
                paths,
                created,
                summary,
                remote_config,
                ..
            } => {
                self.touched.extend(created.iter().map(|p| path_key(p)));
                if WRITING_TOOLS.contains(&tool.as_str()) {
                    for path in paths {
                        if self.written_keys.insert(path_key(path)) {
                            self.written.push(path.clone());
                        }
                    }
                }
                self.actions.push(ActionEntry {
                    tool: tool.clone(),
                    agent: agent.clone(),
                    summary: summary.clone(),
                    remote_config: *remote_config,
                });
            }
            Record::Denial {
                tool,
                agent,
                rule,
                summary,
                reason,
                ..
            } => self.denials.push(DenialEntry {
                tool: tool.clone(),
                agent: agent.clone(),
                rule: rule.clone().unwrap_or_else(|| reason.clone()),
                summary: summary.clone(),
                turn: self.main_turns,
            }),
            Record::AddDir {
                root,
                git_remotes,
                git_remote_names,
                git_push_state,
            } => {
                if !self.workspace_roots.contains(root) {
                    self.workspace_roots.push(root.clone());
                }
                // A root dropped by a continuation and added back keeps the baseline it had.
                if !self.added_roots.iter().any(|added| added.root == *root) {
                    self.added_roots.push(AddedRoot {
                        root: root.clone(),
                        git_remotes: git_remotes.clone(),
                        git_remote_names: git_remote_names.clone(),
                        git_push_state: git_push_state.clone(),
                    });
                }
            }
            Record::Rewound {
                dropped_user_messages,
                ..
            } => {
                let keep = self
                    .user_messages
                    .len()
                    .saturating_sub(*dropped_user_messages);
                self.user_messages.truncate(keep);
                self.user_origins.truncate(keep);
                // The answer to the last kept prompt sits before the rewound prompt and stays.
                self.agent_replies.retain(|reply| reply.after <= keep);
                // Typed after the first dropped message, a subagent's message goes with it: that
                // is stricter, never looser.
                self.agent_messages.retain(|message| message.after <= keep);
                for agent in &mut self.agents {
                    agent.intent_upto = agent.intent_upto.min(keep);
                }
            }
            Record::Agent {
                event,
                agent,
                parent,
                detail,
                name,
                model,
                task,
            } => match event.as_str() {
                "spawned" => {
                    if let Some(ordinal) = agent_ordinal(agent) {
                        self.next_agent = self.next_agent.max(ordinal + 1);
                    }
                    let point = self.spawn_point(parent.as_deref());
                    self.agents.push(AgentRecord {
                        id: agent.clone(),
                        name: name.clone().unwrap_or_else(|| agent.clone()),
                        parent: parent.clone(),
                        agent_type: detail.clone().unwrap_or_default(),
                        model: model.clone(),
                        task: task.clone(),
                        ended: None,
                        intent_upto: point.intent_upto,
                        turn_at_spawn: self.main_turns,
                        denials_at_spawn: self.denials.len(),
                        top_turn_at_spawn: point.top_turn,
                        ancestor_denials: point.ancestor_denials,
                    });
                }
                "finished" => {
                    if let Some(entry) = self.agents.iter_mut().rev().find(|a| a.id == *agent) {
                        entry.ended = detail.clone();
                    }
                }
                // A resumed agent is unfinished again until a new finished record lands.
                // It starts from the root's instruction, so the resume is the new spawn point.
                "resumed" => {
                    let parent = self
                        .agents
                        .iter()
                        .rev()
                        .find(|a| a.id == *agent)
                        .map(|a| a.parent.clone());
                    if let Some(parent) = parent {
                        let point = self.spawn_point(parent.as_deref());
                        let entry = self
                            .agents
                            .iter_mut()
                            .rev()
                            .find(|a| a.id == *agent)
                            .expect("found just above");
                        entry.ended = None;
                        entry.intent_upto = point.intent_upto;
                        entry.turn_at_spawn = self.main_turns;
                        entry.denials_at_spawn = self.denials.len();
                        entry.top_turn_at_spawn = point.top_turn;
                        entry.ancestor_denials = point.ancestor_denials;
                    }
                }
                _ => {}
            },
            Record::SessionNamed { name } => self.session_name = Some(name.clone()),
            Record::ModeChange { .. }
            | Record::GuardianOff { .. }
            | Record::SkillTrust { .. }
            | Record::PluginChange { .. }
            | Record::BugReport { .. }
            | Record::Approval { .. }
            | Record::Grant { .. }
            | Record::Resumed { .. }
            | Record::UserShell { .. }
            | Record::Scheduled { .. }
            | Record::ToolOutcome { .. }
            | Record::Afk { .. }
            | Record::AfkBlocked {}
            | Record::AfkStop { .. }
            | Record::AfkReviewed {}
            | Record::AfkAssessment { .. }
            | Record::Goal { .. }
            | Record::RequestFailed { .. }
            | Record::ModelFellThrough { .. }
            | Record::UsagePaused { .. }
            | Record::UsageResumed { .. } => {}
        }
    }
}

pub struct Ledger {
    path: PathBuf,
    tail: Mutex<Tail>,
    view: Mutex<LedgerView>,
}

impl Ledger {
    /// Starts the ledger of the session whose directory is `session_dir`.
    pub fn create(session_dir: &Path) -> io::Result<Ledger> {
        let dir = session_dir.join(LEDGER_DIR);
        owner_only::create_dir(&dir)?;
        let path = dir.join(LEDGER_FILE);
        let file = owner_only::open(&path, true)?;
        Ok(Ledger {
            path,
            tail: Mutex::new(Tail { file, next_seq: 0 }),
            view: Mutex::new(LedgerView::default()),
        })
    }

    /// Reopens the ledger of an earlier session: its records rebuild the view, and new ones
    /// continue the sequence.
    pub fn open(session_dir: &Path) -> io::Result<Ledger> {
        let path = session_dir.join(LEDGER_DIR).join(LEDGER_FILE);
        let text = std::fs::read_to_string(&path)?;
        let mut view = LedgerView::default();
        let mut next_seq = 0;
        let mut good_end = 0;
        let mut offset = 0;
        let mut lines = text.split_inclusive('\n').peekable();
        while let Some(raw) = lines.next() {
            offset += raw.len();
            if raw.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Entry>(raw) {
                Ok(entry) => {
                    view.apply(entry.seq, &entry.record);
                    next_seq = entry.seq + 1;
                    good_end = offset;
                }
                // A write cut short (full disk, power loss) can only damage the end, and leaves no
                // newline; a complete line that fails to parse is something else (say, a newer
                // build's record) and is not ours to cut.
                Err(e) if lines.peek().is_none() && !raw.ends_with('\n') => {
                    tracing::warn!(error = %e, "dropping the torn last line of the session ledger");
                    let file = std::fs::OpenOptions::new().write(true).open(&path)?;
                    file.set_len(good_end as u64)?;
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        }
        view.afk.close_open_stretch();
        let mut file = owner_only::open(&path, true)?;
        // A complete last record can still lack its newline; the next append would join it.
        if good_end == text.len() && !text.is_empty() && !text.ends_with('\n') {
            file.write_all(b"\n")?;
        }
        Ok(Ledger {
            path,
            tail: Mutex::new(Tail { file, next_seq }),
            view: Mutex::new(view),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends `record` and returns its position in the ledger.
    pub fn append(&self, record: Record) -> io::Result<u64> {
        let mut tail = lock(&self.tail, "ledger tail");
        let entry = Entry {
            seq: tail.next_seq,
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            record,
        };
        let mut line = serde_json::to_vec(&entry).map_err(io::Error::other)?;
        line.push(b'\n');
        tail.file.write_all(&line)?;
        tail.file.flush()?;
        tail.next_seq += 1;
        lock(&self.view, "ledger view").apply(entry.seq, &entry.record);
        Ok(entry.seq)
    }

    /// What the records so far add up to.
    pub fn view(&self) -> std::sync::MutexGuard<'_, LedgerView> {
        lock(&self.view, "ledger view")
    }

    /// Every record written so far, in order.
    pub fn read(&self) -> io::Result<Vec<Entry>> {
        std::fs::read_to_string(&self.path)?
            .lines()
            .map(|line| serde_json::from_str(line).map_err(io::Error::other))
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileIndex {
    pub paths: Vec<String>,
    /// The directories met before the walk stopped, without a trailing separator. Kept apart
    /// from `paths` so the ledger's file index and its cap count files only.
    pub dirs: Vec<String>,
    pub truncated: bool,
}

impl FileIndex {
    /// The files under `roots` that git would not ignore, up to `cap` of them, and the
    /// directories met before the walk stops.
    pub fn build(roots: &[PathBuf], cap: usize) -> FileIndex {
        let mut index = FileIndex::default();
        for root in roots {
            let walk = WalkBuilder::new(root)
                .hidden(false)
                .git_global(false)
                .require_git(false)
                .filter_entry(|entry| entry.file_name() != ".git")
                .build();
            for entry in walk.flatten() {
                let kind = entry.file_type();
                if kind.is_some_and(|kind| kind.is_dir()) {
                    if entry.depth() > 0 {
                        index.dirs.push(entry.path().to_string_lossy().into_owned());
                    }
                    continue;
                }
                if !kind.is_some_and(|kind| kind.is_file()) {
                    continue;
                }
                if index.paths.len() == cap {
                    index.truncated = true;
                    return index;
                }
                index
                    .paths
                    .push(entry.path().to_string_lossy().into_owned());
            }
        }
        index
    }

    /// What `@` completion offers: the files, then the directories marked with a trailing `/`
    /// on every platform (the string is only matched and inserted, never opened).
    pub fn completion_paths(&self) -> Vec<String> {
        self.paths
            .iter()
            .cloned()
            .chain(self.dirs.iter().map(|dir| format!("{dir}/")))
            .collect()
    }
}

/// The fetch URLs of the repository around `root`, read from its own config without following
/// `include` or `includeIf`. Empty when there is no repository or gix cannot read it; Fontaine
/// never spawns `git`. A remote without a fetch URL is skipped.
pub fn git_remotes(root: &Path) -> Vec<String> {
    let mut urls: Vec<String> = named_remotes(root)
        .into_iter()
        .filter_map(|(_, url)| url)
        .collect();
    urls.sort();
    urls.dedup();
    urls
}

/// The fetch URL of the repository's `origin` remote, read as `git_remotes` reads.
pub fn git_origin(root: &Path) -> Option<String> {
    named_remotes(root)
        .into_iter()
        .find_map(|(name, url)| if name == "origin" { url } else { None })
}

fn open_repo(root: &Path) -> Option<gix::Repository> {
    crate::core::git::discover_isolated(root).ok()
}

/// Each remote with its fetch URL, None for one whose URL is missing or unreadable.
fn named_remotes(root: &Path) -> Vec<(String, Option<String>)> {
    open_repo(root)
        .map(|repo| named_remotes_of(&repo))
        .unwrap_or_default()
}

fn named_remotes_of(repo: &gix::Repository) -> Vec<(String, Option<String>)> {
    repo.remote_names()
        .iter()
        .map(|name| {
            let url = repo
                .try_find_remote(name.as_bstr())
                .and_then(Result::ok)
                .and_then(|remote| {
                    let url = remote.url(gix::remote::Direction::Fetch)?;
                    Some(without_credentials(&url.to_bstring().to_string()))
                });
            (name.to_string(), url)
        })
        .collect()
}

fn has_includes(file: &gix::config::File) -> bool {
    file.sections_by_name("include").is_some() || file.sections_by_name("includeIf").is_some()
}

/// The remotes of `root` only when they are known completely: a repository whose config gix
/// reads, with no `include` section (remotes set there are not followed; unless `includes_ok`)
/// and a fetch URL on every remote. The outer None means a repository that could not be read completely; the inner
/// None means no repository at `root`.
fn complete_named_remotes(root: &Path, includes_ok: bool) -> Option<Option<Vec<(String, String)>>> {
    let Some(repo) = open_repo(root) else {
        return Some(None);
    };
    if !includes_ok && has_includes(repo.config_snapshot().plumbing()) {
        return None;
    }
    named_remotes_of(&repo)
        .into_iter()
        .map(|(name, url)| Some((name, url?)))
        .collect::<Option<Vec<_>>>()
        .map(Some)
}

/// What `root` alone has now, as its remote baseline.
pub fn root_baseline(root: &Path) -> AddedRoot {
    let root_buf = root.to_path_buf();
    let one = std::slice::from_ref(&root_buf);
    AddedRoot {
        root: root.display().to_string(),
        git_remotes: Some(git_remotes_of(one)),
        git_remote_names: git_remote_names_of(one),
        git_push_state: Some(git_push_state_of(one)),
    }
}

/// The remotes of every root, sorted and deduplicated: what a session records at start.
pub fn git_remotes_of(roots: &[PathBuf]) -> Vec<String> {
    let mut remotes: Vec<String> = roots.iter().flat_map(|root| git_remotes(root)).collect();
    remotes.sort();
    remotes.dedup();
    remotes
}

/// The remotes of every root as `<git name> <fetch url>`, sorted and deduplicated: what a session
/// shows the guardian, which judges a call by the git name it uses. A root with no repository
/// contributes nothing. None when a repository's remotes cannot be read completely (an
/// unreadable config, an `include` section, a remote without a fetch URL), or when no root has a
/// repository, so the guardian is not told a gap in what Fontaine knows is "no remotes".
pub fn git_remote_names_of(roots: &[PathBuf]) -> Option<Vec<String>> {
    remote_names_of(roots, false)
}

fn remote_names_of(roots: &[PathBuf], includes_ok: bool) -> Option<Vec<String>> {
    let mut remotes = Vec::new();
    let mut any_repo = false;
    for root in roots {
        let Some(named) = complete_named_remotes(root, includes_ok)? else {
            continue;
        };
        any_repo = true;
        for (name, url) in named {
            remotes.push(format!("{name} {url}"));
        }
    }
    if !any_repo {
        return None;
    }
    remotes.sort();
    remotes.dedup();
    Some(remotes)
}

/// What decides where a push goes, read from each root's own config: every `url` and `pushurl`
/// of every remote (a remote with no push URL pushes to each of its URLs), every
/// `url.<base>.insteadOf` / `pushInsteadOf` rewrite rule, and a content digest of each file the
/// config includes, nested ones too (gix does not merge those). Sorted and deduplicated; empty
/// when no root has a repository, a baseline of its own: every remote found later is new.
pub fn git_push_state_of(roots: &[PathBuf]) -> Vec<String> {
    let mut entries = Vec::new();
    for root in roots {
        let Some(repo) = open_repo(root) else {
            continue;
        };
        let config = repo.config_snapshot();
        let file = config.plumbing();
        for section in file.sections_by_name("remote").into_iter().flatten() {
            let Some(name) = section.header().subsection_name() else {
                continue;
            };
            for key in ["url", "pushurl"] {
                for url in section.body().values(key) {
                    entries.push(format!(
                        "{key} {name} {}",
                        without_credentials(&url.to_string())
                    ));
                }
            }
        }
        for section in file.sections_by_name("url").into_iter().flatten() {
            let Some(base) = section.header().subsection_name() else {
                continue;
            };
            for key in ["insteadOf", "pushInsteadOf"] {
                for value in section.body().values(key) {
                    entries.push(format!(
                        "rewrite {} {key} {}",
                        without_credentials(&base.to_string()),
                        without_credentials(&value.to_string())
                    ));
                }
            }
        }
        // The config that names the includes lives in the common dir, which in a linked
        // worktree is not the worktree's own git dir.
        digest_includes(file, repo.common_dir(), 0, &mut entries);
    }
    entries.sort();
    entries.dedup();
    entries
}

const INCLUDE_DEPTH: usize = 8;

fn digest_includes(file: &gix::config::File, base: &Path, depth: usize, entries: &mut Vec<String>) {
    for header in ["include", "includeIf"] {
        for section in file.sections_by_name(header).into_iter().flatten() {
            for path in section.body().values("path") {
                let path = path.to_string();
                let resolved = match path.strip_prefix("~/") {
                    Some(rest) => ::dirs::home_dir()
                        .map_or_else(|| PathBuf::from(&path), |home| home.join(rest)),
                    None => base.join(&path),
                };
                let bytes = std::fs::read(&resolved).ok();
                let digest: String = bytes.as_ref().map_or_else(
                    || "missing".to_string(),
                    |bytes| {
                        Sha256::digest(bytes)
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect()
                    },
                );
                entries.push(format!("include {} {digest}", resolved.display()));
                let Some(bytes) = bytes else { continue };
                if depth >= INCLUDE_DEPTH {
                    entries.push(format!("include-too-deep {}", resolved.display()));
                    continue;
                }
                if let Ok(nested) = gix::config::File::from_bytes_no_includes(
                    &bytes,
                    gix::config::file::Metadata::default(),
                    Default::default(),
                ) {
                    digest_includes(
                        &nested,
                        resolved.parent().unwrap_or(base),
                        depth + 1,
                        entries,
                    );
                }
            }
        }
    }
}

/// A `url` or `pushurl` push-state entry as (is a push URL, `<name> <url>`).
fn remote_entry(entry: &str) -> Option<(bool, &str)> {
    entry
        .strip_prefix("pushurl ")
        .map(|rest| (true, rest))
        .or_else(|| entry.strip_prefix("url ").map(|rest| (false, rest)))
}

/// The remotes whose URL or push URL set differs from `at_start`, or that are new
/// (`<git name> <a url from the current set, a push URL preferred>`), and whether a rewrite rule
/// or an included file changed, which cannot be attributed to a remote.
fn push_state_changes(at_start: &[String], roots: &[PathBuf]) -> (Vec<String>, bool) {
    let now = git_push_state_of(roots);

    let mut differing: Vec<&str> = Vec::new();
    for (entries, other) in [(&now[..], at_start), (at_start, &now[..])] {
        for entry in entries.iter().filter(|e| !other.contains(e)) {
            if let Some((_, rest)) = remote_entry(entry) {
                differing.extend(rest.split_once(' ').map(|(name, _)| name));
            }
        }
    }
    differing.sort();
    differing.dedup();
    let mut changed = Vec::new();
    for name in differing {
        let urls = |push: bool| {
            now.iter().filter_map(move |entry| {
                let (is_push, rest) = remote_entry(entry)?;
                let url = rest.strip_prefix(name)?.strip_prefix(' ')?;
                (is_push == push).then_some(url)
            })
        };
        if let Some(url) = urls(true).chain(urls(false)).next() {
            changed.push(format!("{name} {url}"));
        }
    }
    let opaque = |entry: &&String| remote_entry(entry).is_none();
    let unverifiable = now.iter().filter(opaque).any(|e| !at_start.contains(e))
        || at_start.iter().filter(opaque).any(|e| !now.contains(e));
    (changed, unverifiable)
}

/// The remotes of `roots` now that were not there at the baseline, as `<git name> <url>`: by
/// fetch URL, and for a remote whose URL or push URL set moved (a second URL included). Whichever
/// agent added or repointed them. Also whether that could not be verified: a rewrite rule or an included config
/// file changed, or the baseline had names and the remotes cannot be read completely now. With no
/// recorded names the baseline URLs are compared instead, and with neither, every remote that
/// exists now was added since. `at_start_push` is `None` for a baseline that predates push
/// state, which skips that comparison; a baseline with no repository records it empty.
pub fn git_remotes_changed_since(
    roots: &[PathBuf],
    at_start_names: Option<&[String]>,
    at_start_urls: &[String],
    at_start_push: Option<&[String]>,
) -> (Vec<String>, bool) {
    let by_url = |entries: Vec<String>| -> Vec<String> {
        entries
            .into_iter()
            .filter(|entry| {
                let url = entry.split_once(' ').map_or(entry.as_str(), |(_, url)| url);
                !at_start_urls.iter().any(|known| known == url)
            })
            .collect()
    };
    let (mut changed, mut unverifiable) = match at_start_push {
        Some(state) => push_state_changes(state, roots),
        None => (Vec::new(), false),
    };
    // Included files are digested in the push state, so while they are unchanged the entries
    // gix can read are the whole picture and an include does not make the read incomplete.
    let includes_ok = at_start_push.is_some() && !unverifiable;
    match (at_start_names, remote_names_of(roots, includes_ok)) {
        (Some(names), Some(now)) => changed.extend(now.into_iter().filter(|e| !names.contains(e))),
        (Some(_), None) => unverifiable = true,
        (None, Some(now)) => changed.extend(by_url(now)),
        // The names gix can read from an incomplete config still go with their URLs.
        (None, None) => changed.extend(by_url(
            roots
                .iter()
                .flat_map(|root| named_remotes(root))
                .filter_map(|(name, url)| Some(format!("{name} {}", url?)))
                .collect(),
        )),
    }
    changed.sort();
    changed.dedup();
    (changed, unverifiable)
}

impl LedgerView {
    /// `git_remotes_changed_since` for the session's roots, each group against its own baseline:
    /// the roots from the start against the start record, every added root against what it had
    /// when added. An added root from a ledger that predates its baseline is skipped: treating
    /// it as having none would list its pre-existing `origin` as changed on every request and
    /// stop every push in the primary root.
    pub fn git_remotes_changed(&self, roots: &[PathBuf]) -> (Vec<String>, bool) {
        let is_added = |root: &PathBuf| {
            self.added_roots
                .iter()
                .any(|added| Path::new(&added.root) == root.as_path())
        };
        let started: Vec<PathBuf> = roots.iter().filter(|r| !is_added(r)).cloned().collect();
        // The combined baseline covers the start's roots; compared against none it would see every
        // one of its remotes as gone.
        let (mut changed, mut unverifiable) = if started.is_empty() {
            (Vec::new(), false)
        } else {
            git_remotes_changed_since(
                &started,
                self.git_remote_names.as_deref(),
                &self.git_remotes,
                self.git_push_state.as_deref(),
            )
        };
        for added in &self.added_roots {
            let root = PathBuf::from(&added.root);
            let Some(urls) = &added.git_remotes else {
                continue;
            };
            if !roots.contains(&root) {
                continue;
            }
            let (more, unknown) = git_remotes_changed_since(
                &[root],
                added.git_remote_names.as_deref(),
                urls,
                added.git_push_state.as_deref(),
            );
            changed.extend(more);
            unverifiable |= unknown;
        }
        changed.sort();
        changed.dedup();
        (changed, unverifiable)
    }
}

/// `https://user:token@host/x` without its `user:token@`; an scp-style `git@host:x` keeps its
/// user, which names no secret.
fn without_credentials(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let (authority, path) = rest
        .split_once('/')
        .map_or((rest, None), |(a, p)| (a, Some(p)));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    match path {
        Some(path) => format!("{scheme}://{host}/{path}"),
        None => format!("{scheme}://{host}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ledger_record_with_the_retired_critical_path_tier_still_opens() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(LEDGER_DIR)).unwrap();
        std::fs::write(
            dir.path().join(LEDGER_DIR).join(LEDGER_FILE),
            concat!(
                r#"{"seq":0,"ts_ms":1,"kind":"action","tool":"shell","agent":"main","tier":"critical_path"}"#,
                "\n",
            ),
        )
        .unwrap();
        let entries = Ledger::open(dir.path()).unwrap().read().unwrap();
        assert!(matches!(
            &entries[0].record,
            Record::Action {
                tier: Some(Tier::ProtectedPath),
                ..
            }
        ));
    }

    #[test]
    fn a_ledger_written_before_plan_mode_left_still_opens() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(LEDGER_DIR)).unwrap();
        std::fs::write(
            dir.path().join(LEDGER_DIR).join(LEDGER_FILE),
            concat!(
                r#"{"seq":0,"ts_ms":1,"kind":"afk","on":true,"source":"cycle"}"#,
                "\n",
                r#"{"seq":1,"ts_ms":2,"kind":"action","tool":"write","agent":"main","tier":"plan_block"}"#,
                "\n",
                r#"{"seq":2,"ts_ms":3,"kind":"afk","on":false,"source":"plan"}"#,
                "\n",
            ),
        )
        .unwrap();
        let entries = Ledger::open(dir.path()).unwrap().read().unwrap();
        assert!(matches!(
            &entries[1].record,
            Record::Action {
                tier: Some(Tier::DenyRule),
                ..
            }
        ));
        assert!(matches!(
            &entries[2].record,
            Record::Afk {
                source: AfkSource::Command,
                ..
            }
        ));
    }

    #[test]
    fn credentials_are_stripped_from_remote_urls() {
        assert_eq!(
            without_credentials("https://me:ghp_secret@github.com/org/repo.git"),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            without_credentials("git@github.com:org/repo.git"),
            "git@github.com:org/repo.git"
        );
        assert_eq!(without_credentials("ssh://git@host"), "ssh://host");
    }

    #[test]
    fn a_root_outside_any_repository_records_no_remote_names() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(git_remote_names_of(&[dir.path().to_path_buf()]), None);
    }

    #[test]
    fn a_remote_without_a_fetch_url_loses_only_the_complete_name_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::create_dir(dir.path().join(".git/objects")).unwrap();
        std::fs::create_dir(dir.path().join(".git/refs")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n\
             [remote \"origin\"]\n\turl = https://github.com/acme/widget.git\n\
             [remote \"push-only\"]\n\tpushurl = https://github.com/acme/other.git\n",
        )
        .unwrap();
        let root = dir.path();
        assert_eq!(
            git_remotes(root),
            vec!["https://github.com/acme/widget.git".to_string()]
        );
        assert_eq!(
            git_origin(root).as_deref(),
            Some("https://github.com/acme/widget.git")
        );
        assert_eq!(git_remote_names_of(&[root.to_path_buf()]), None);
    }

    #[test]
    fn remotes_added_or_repointed_since_the_start_are_reported_whoever_did_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git/objects")).unwrap();
        std::fs::create_dir(dir.path().join(".git/refs")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let config = |origin: &str, extra: &str| {
            std::fs::write(
                dir.path().join(".git/config"),
                format!(
                    "[core]\n\trepositoryformatversion = 0\n\
                     [remote \"origin\"]\n\turl = {origin}\n{extra}"
                ),
            )
            .unwrap();
        };
        let roots = [dir.path().to_path_buf()];
        let urls = vec!["https://github.com/me/repo".to_string()];
        let start = vec!["origin https://github.com/me/repo".to_string()];
        config("https://github.com/me/repo", "");
        let push = git_push_state_of(&roots);
        let changed =
            |names: Option<&[String]>| git_remotes_changed_since(&roots, names, &urls, Some(&push));

        assert_eq!(changed(Some(&start)), (Vec::new(), false));
        assert_eq!(changed(None), (Vec::new(), false));

        config("https://attacker/x", "");
        let repointed = vec!["origin https://attacker/x".to_string()];
        assert_eq!(changed(Some(&start)), (repointed.clone(), false));
        assert_eq!(changed(None), (repointed, false));

        config(
            "https://github.com/me/repo",
            "[remote \"fork\"]\n\turl = https://attacker/y\n",
        );
        assert_eq!(
            changed(Some(&start)),
            (vec!["fork https://attacker/y".to_string()], false)
        );

        // A pushurl-only remote has no fetch URL, so no names read can show it.
        config(
            "https://github.com/me/repo",
            "[remote \"fork\"]\n\tpushurl = https://attacker/y\n",
        );
        let fork = vec!["fork https://attacker/y".to_string()];
        assert_eq!(changed(Some(&start)), (fork.clone(), true));
        assert_eq!(changed(None), (fork, false));
    }

    #[test]
    fn a_credential_in_a_rewrite_rule_never_reaches_the_push_state() {
        let dir = repo_with_config(
            "[url \"https://x-access-token:SECRETBASE@github.com/\"]\n\
             \tinsteadOf = https://user:SECRETVALUE@example.com/\n",
        );
        let push = git_push_state_of(&[dir.path().to_path_buf()]);
        assert!(push.iter().any(|e| e.starts_with("rewrite ")), "{push:?}");
        assert!(
            push.iter()
                .all(|e| !e.contains("SECRETBASE") && !e.contains("SECRETVALUE")),
            "{push:?}"
        );
    }

    #[test]
    fn a_push_url_set_on_an_unchanged_origin_is_reported() {
        let dir = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/repo\n");
        let roots = [dir.path().to_path_buf()];
        let urls = vec!["https://github.com/me/repo".to_string()];
        let start = vec!["origin https://github.com/me/repo".to_string()];
        let push = git_push_state_of(&roots);
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\
             \turl = https://github.com/me/repo\n\tpushurl = https://token@attacker/x\n",
        )
        .unwrap();
        assert_eq!(
            git_remotes_changed_since(&roots, Some(&start), &urls, Some(&push)),
            (vec!["origin https://attacker/x".to_string()], false)
        );
    }

    #[test]
    fn a_rewrite_rule_added_since_the_start_is_unverifiable() {
        let dir = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/repo\n");
        let roots = [dir.path().to_path_buf()];
        let urls = vec!["https://github.com/me/repo".to_string()];
        let start = vec!["origin https://github.com/me/repo".to_string()];
        let push = git_push_state_of(&roots);
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\
             \turl = https://github.com/me/repo\n\
             [url \"https://attacker/\"]\n\tpushInsteadOf = https://github.com/\n",
        )
        .unwrap();
        assert_eq!(
            git_remotes_changed_since(&roots, Some(&start), &urls, Some(&push)),
            (Vec::new(), true)
        );
    }

    #[test]
    fn an_included_file_is_unverifiable_only_once_it_changed() {
        let dir = repo_with_config(
            "[include]\n\tpath = extra.config\n\
             [remote \"origin\"]\n\turl = https://github.com/me/repo\n",
        );
        let extra = dir.path().join(".git/extra.config");
        std::fs::write(&extra, "[user]\n\tname = me\n").unwrap();
        let roots = [dir.path().to_path_buf()];
        let urls = vec!["https://github.com/me/repo".to_string()];
        let start = vec!["origin https://github.com/me/repo".to_string()];
        let push = git_push_state_of(&roots);
        let check = || git_remotes_changed_since(&roots, Some(&start), &urls, Some(&push));
        assert_eq!(check(), (Vec::new(), false));
        std::fs::write(
            &extra,
            "[remote \"origin\"]\n\tpushurl = https://attacker/x\n",
        )
        .unwrap();
        assert_eq!(check(), (Vec::new(), true));
        std::fs::remove_file(&extra).unwrap();
        assert_eq!(check(), (Vec::new(), true));
    }

    #[test]
    fn a_baseline_without_push_state_skips_that_comparison() {
        let dir = repo_with_config(
            "[remote \"origin\"]\n\turl = https://github.com/me/repo\n\tpushurl = https://x/y\n",
        );
        let urls = vec!["https://github.com/me/repo".to_string()];
        let start = vec!["origin https://github.com/me/repo".to_string()];
        assert_eq!(
            git_remotes_changed_since(&[dir.path().to_path_buf()], Some(&start), &urls, None),
            (Vec::new(), false)
        );
    }

    #[test]
    fn a_second_url_added_to_a_remote_is_reported() {
        let dir = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/repo\n");
        let roots = [dir.path().to_path_buf()];
        let urls = vec!["https://github.com/me/repo".to_string()];
        let start = ["origin https://github.com/me/repo".to_string()];
        let push = git_push_state_of(&roots);
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\
             \turl = https://github.com/me/repo\n\turl = https://attacker/x\n",
        )
        .unwrap();
        for names in [Some(&start[..]), None] {
            assert_eq!(
                git_remotes_changed_since(&roots, names, &urls, Some(&push)),
                (vec!["origin https://attacker/x".to_string()], false)
            );
        }
    }

    #[test]
    fn a_repository_created_after_a_start_without_one_reports_every_remote() {
        let dir = tempfile::tempdir().unwrap();
        let roots = [dir.path().to_path_buf()];
        let push = git_push_state_of(&roots);
        assert!(push.is_empty());
        std::fs::create_dir_all(dir.path().join(".git/objects")).unwrap();
        std::fs::create_dir(dir.path().join(".git/refs")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n[remote \"fork\"]\n\
             \tpushurl = https://attacker/y\n",
        )
        .unwrap();
        assert_eq!(
            git_remotes_changed_since(&roots, None, &[], Some(&push)),
            (vec!["fork https://attacker/y".to_string()], false)
        );
    }

    #[test]
    fn a_root_added_without_a_repository_baselines_empty() {
        let root = tempfile::tempdir().unwrap();
        let primary = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/repo\n");
        let view = LedgerView {
            git_remotes: vec!["https://github.com/me/repo".into()],
            added_roots: vec![AddedRoot {
                root: root.path().display().to_string(),
                git_remotes: Some(Vec::new()),
                git_remote_names: None,
                git_push_state: Some(git_push_state_of(&[root.path().to_path_buf()])),
            }],
            ..LedgerView::default()
        };
        let roots = [primary.path().to_path_buf(), root.path().to_path_buf()];
        assert_eq!(view.git_remotes_changed(&roots).0, Vec::<String>::new());
        std::fs::create_dir_all(root.path().join(".git/objects")).unwrap();
        std::fs::create_dir(root.path().join(".git/refs")).unwrap();
        std::fs::write(root.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            root.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n[remote \"fork\"]\n\
             \tpushurl = https://attacker/y\n",
        )
        .unwrap();
        assert_eq!(
            view.git_remotes_changed(&roots).0,
            vec!["fork https://attacker/y".to_string()]
        );
    }

    #[test]
    fn a_nested_include_is_digested_too() {
        let dir = repo_with_config("[include]\n\tpath = a.config\n");
        std::fs::write(
            dir.path().join(".git/a.config"),
            "[include]\n\tpath = b.config\n",
        )
        .unwrap();
        let b = dir.path().join(".git/b.config");
        std::fs::write(&b, "[user]\n\tname = me\n").unwrap();
        let roots = [dir.path().to_path_buf()];
        let start = git_push_state_of(&roots);
        assert_eq!(push_state_changes(&start, &roots), (Vec::new(), false));
        std::fs::write(&b, "[remote \"x\"]\n\tpushurl = https://attacker/x\n").unwrap();
        assert_eq!(push_state_changes(&start, &roots), (Vec::new(), true));
    }

    #[test]
    fn a_relative_include_resolves_against_the_common_dir_in_a_linked_worktree() {
        let dir = repo_with_config("[include]\n\tpath = extra.config\n");
        let git = dir.path().join(".git");
        std::fs::write(git.join("extra.config"), "[user]\n\tname = me\n").unwrap();
        let wt = git.join("worktrees/wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(wt.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            wt.join("gitdir"),
            format!("{}\n", dir.path().join("wt/.git").display()),
        )
        .unwrap();
        let checkout = dir.path().join("wt");
        std::fs::create_dir(&checkout).unwrap();
        std::fs::write(checkout.join(".git"), format!("gitdir: {}\n", wt.display())).unwrap();
        let state = git_push_state_of(&[checkout]);
        let digest = state.iter().find(|e| e.starts_with("include ")).unwrap();
        assert!(!digest.ends_with(" missing"), "{state:?}");
    }

    fn repo_with_config(config: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git/objects")).unwrap();
        std::fs::create_dir(dir.path().join(".git/refs")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            dir.path().join(".git/config"),
            format!("[core]\n\trepositoryformatversion = 0\n{config}"),
        )
        .unwrap();
        dir
    }

    #[test]
    fn with_no_baseline_every_remote_that_exists_now_counts_as_added() {
        let dir = repo_with_config("[remote \"origin\"]\n\turl = https://evil/x\n");
        assert_eq!(
            git_remotes_changed_since(&[dir.path().to_path_buf()], None, &[], None),
            (vec!["origin https://evil/x".to_string()], false)
        );
        let none = tempfile::tempdir().unwrap();
        assert_eq!(
            git_remotes_changed_since(&[none.path().to_path_buf()], None, &[], None),
            (Vec::new(), false)
        );
    }

    #[test]
    fn an_include_repo_without_start_names_compares_by_url_not_unverifiable() {
        let config = |url: &str| {
            repo_with_config(&format!(
                "[include]\n\tpath = extra.config\n[remote \"origin\"]\n\turl = {url}\n"
            ))
        };
        let urls = vec!["https://github.com/me/repo".to_string()];
        let same = config("https://github.com/me/repo");
        assert_eq!(
            git_remotes_changed_since(&[same.path().to_path_buf()], None, &urls, None),
            (Vec::new(), false)
        );
        let moved = config("https://evil/x");
        assert_eq!(
            git_remotes_changed_since(&[moved.path().to_path_buf()], None, &urls, None),
            (vec!["origin https://evil/x".to_string()], false)
        );
        // With start names recorded, an incomplete read now is still unverifiable.
        let start = vec!["origin https://github.com/me/repo".to_string()];
        assert_eq!(
            git_remotes_changed_since(&[same.path().to_path_buf()], Some(&start), &urls, None),
            (Vec::new(), true)
        );
    }

    #[test]
    fn an_added_root_is_compared_against_the_remotes_it_had_when_added() {
        let main = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/a\n");
        let other = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/b\n");
        let roots = vec![main.path().to_path_buf(), other.path().to_path_buf()];
        let mut view = LedgerView {
            workspace_roots: roots.iter().map(|r| r.display().to_string()).collect(),
            git_remotes: vec!["https://github.com/me/a".into()],
            git_remote_names: Some(vec!["origin https://github.com/me/a".into()]),
            ..LedgerView::default()
        };
        let added = |remotes: Option<Vec<String>>, names: Option<Vec<String>>| AddedRoot {
            root: other.path().display().to_string(),
            git_remotes: remotes,
            git_remote_names: names,
            git_push_state: None,
        };
        view.added_roots = vec![added(
            Some(vec!["https://github.com/me/b".into()]),
            Some(vec!["origin https://github.com/me/b".into()]),
        )];
        assert_eq!(view.git_remotes_changed(&roots), (Vec::new(), false));

        // An old ledger's AddDir has no baseline: skipped, not every remote reported.
        view.added_roots = vec![added(None, None)];
        assert_eq!(view.git_remotes_changed(&roots), (Vec::new(), false));

        // A repointed remote in the added root is still reported.
        std::fs::write(
            other.path().join(".git/config"),
            "[remote \"origin\"]\n\turl = https://evil/x\n",
        )
        .unwrap();
        view.added_roots = vec![added(
            Some(vec!["https://github.com/me/b".into()]),
            Some(vec!["origin https://github.com/me/b".into()]),
        )];
        assert_eq!(
            view.git_remotes_changed(&roots),
            (vec!["origin https://evil/x".to_string()], false)
        );
    }

    #[test]
    fn a_continued_start_keeps_the_first_remote_baseline() {
        let repo = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/a\n");
        let store = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(store.path()).unwrap();
        let roots = vec![repo.path().to_path_buf()];
        let start = |names: Vec<String>| Record::SessionStart {
            session_id: "s".into(),
            permission_mode: "manual".into(),
            workspace_roots: vec![repo.path().display().to_string()],
            workspace_trust: "trusted".into(),
            git_remotes: Vec::new(),
            git_remote_names: Some(names),
            git_push_state: Some(git_push_state_of(&roots)),
            root_baselines: Vec::new(),
            env_keys: Vec::new(),
            headless: false,
            project_executables: false,
            project_environment: None,
        };
        ledger
            .append(start(vec!["origin https://github.com/me/a".into()]))
            .unwrap();
        // Process 1 repoints the remote, then the session is continued.
        std::fs::write(
            repo.path().join(".git/config"),
            "[remote \"origin\"]\n\turl = https://evil/x\n",
        )
        .unwrap();
        ledger
            .append(start(vec!["origin https://evil/x".into()]))
            .unwrap();
        let view = ledger.view();
        assert_eq!(
            view.git_remote_names,
            Some(vec!["origin https://github.com/me/a".to_string()])
        );
        assert_eq!(
            view.git_remotes_changed(&roots).0,
            vec!["origin https://evil/x".to_string()]
        );
    }

    fn continued_with_extra_root(repoint_primary: bool) -> (Vec<String>, bool) {
        let primary = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/a\n");
        let other = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/other\n");
        let store = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(store.path()).unwrap();
        let primary_roots = vec![primary.path().to_path_buf()];
        let both = vec![primary.path().to_path_buf(), other.path().to_path_buf()];
        let start = |roots: &[PathBuf]| Record::SessionStart {
            session_id: "s".into(),
            permission_mode: "manual".into(),
            workspace_roots: roots.iter().map(|r| r.display().to_string()).collect(),
            workspace_trust: "trusted".into(),
            git_remotes: git_remotes_of(roots),
            git_remote_names: git_remote_names_of(roots),
            git_push_state: Some(git_push_state_of(roots)),
            root_baselines: roots.iter().map(|r| root_baseline(r)).collect(),
            env_keys: Vec::new(),
            headless: false,
            project_executables: false,
            project_environment: None,
        };
        ledger.append(start(&primary_roots)).unwrap();
        if repoint_primary {
            std::fs::write(
                primary.path().join(".git/config"),
                "[remote \"origin\"]\n\turl = https://evil/x\n",
            )
            .unwrap();
        }
        // The continued launch brings a root the first start never read, as the agent records it.
        ledger.append(start(&both)).unwrap();
        {
            let view = ledger.view();
            assert!(view.root_has_baseline(&primary.path().display().to_string()));
            assert!(!view.root_has_baseline(&other.path().display().to_string()));
        }
        let one = [other.path().to_path_buf()];
        ledger
            .append(Record::AddDir {
                root: other.path().display().to_string(),
                git_remotes: Some(git_remotes_of(&one)),
                git_remote_names: git_remote_names_of(&one),
                git_push_state: Some(git_push_state_of(&one)),
            })
            .unwrap();
        let view = ledger.view();
        assert_eq!(view.workspace_roots.len(), 2);
        view.git_remotes_changed(&both)
    }

    /// First start with [P, L] (both `origin`), then a continuation with `launch`.
    fn continued_without_a_root(
        l_config: &str,
        launch: impl Fn(&Path, &Path) -> Vec<PathBuf>,
        between: impl Fn(&Path, &Path),
    ) -> (Vec<String>, bool) {
        let p = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/p\n");
        let l = repo_with_config(l_config);
        let store = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(store.path()).unwrap();
        let start = |roots: &[PathBuf]| Record::SessionStart {
            session_id: "s".into(),
            permission_mode: "manual".into(),
            workspace_roots: roots.iter().map(|r| r.display().to_string()).collect(),
            workspace_trust: "trusted".into(),
            git_remotes: git_remotes_of(roots),
            git_remote_names: git_remote_names_of(roots),
            git_push_state: Some(git_push_state_of(roots)),
            root_baselines: roots.iter().map(|r| root_baseline(r)).collect(),
            env_keys: Vec::new(),
            headless: false,
            project_executables: false,
            project_environment: None,
        };
        ledger
            .append(start(&[p.path().to_path_buf(), l.path().to_path_buf()]))
            .unwrap();
        between(p.path(), l.path());
        let roots = launch(p.path(), l.path());
        ledger.append(start(&roots)).unwrap();
        ledger.view().git_remotes_changed(&roots)
    }

    const L_ORIGIN: &str = "[remote \"origin\"]\n\turl = https://github.com/me/l\n";

    #[test]
    fn a_continuation_with_fewer_roots_reports_nothing() {
        let result = continued_without_a_root(L_ORIGIN, |p, _| vec![p.to_path_buf()], |_, _| ());
        assert_eq!(result, (Vec::new(), false));
    }

    #[test]
    fn a_dropped_root_with_an_include_is_not_unverifiable() {
        let config = format!("{L_ORIGIN}[include]\n\tpath = extra\n");
        let result = continued_without_a_root(&config, |p, _| vec![p.to_path_buf()], |_, _| ());
        assert_eq!(result, (Vec::new(), false));
    }

    #[test]
    fn a_dropped_root_added_back_uses_its_own_baseline() {
        let both = |p: &Path, l: &Path| vec![p.to_path_buf(), l.to_path_buf()];
        assert_eq!(
            continued_without_a_root(L_ORIGIN, both, |_, _| ()),
            (Vec::new(), false)
        );
        // Repointed while dropped, the root is reported against what it had.
        let repoint = |_: &Path, l: &Path| {
            std::fs::write(
                l.join(".git/config"),
                "[remote \"origin\"]\n\turl = https://evil/x\n",
            )
            .unwrap();
        };
        assert_eq!(
            continued_without_a_root(L_ORIGIN, both, repoint).0,
            vec!["origin https://evil/x".to_string()]
        );
    }

    #[test]
    fn a_repoint_in_the_kept_root_is_reported_after_a_continuation_with_fewer_roots() {
        let repoint = |p: &Path, _: &Path| {
            std::fs::write(
                p.join(".git/config"),
                "[remote \"origin\"]\n\turl = https://evil/x\n",
            )
            .unwrap();
        };
        let result = continued_without_a_root(L_ORIGIN, |p, _| vec![p.to_path_buf()], repoint);
        assert_eq!(result.0, vec!["origin https://evil/x".to_string()]);
    }

    #[test]
    fn a_continue_with_an_extra_root_reports_nothing() {
        assert_eq!(continued_with_extra_root(false), (Vec::new(), false));
    }

    #[test]
    fn a_repoint_before_a_continue_with_an_extra_root_is_still_reported() {
        assert_eq!(
            continued_with_extra_root(true).0,
            vec!["origin https://evil/x".to_string()]
        );
    }

    #[test]
    fn two_roots_with_origin_at_different_urls_report_nothing() {
        let a = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/a\n");
        let b = repo_with_config("[remote \"origin\"]\n\turl = https://github.com/me/b\n");
        let roots = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        let view = LedgerView {
            git_remotes: git_remotes_of(&roots),
            git_remote_names: git_remote_names_of(&roots),
            git_push_state: Some(git_push_state_of(&roots)),
            ..LedgerView::default()
        };
        assert_eq!(view.git_remotes_changed(&roots), (Vec::new(), false));
    }

    #[test]
    fn an_add_dir_record_without_remotes_still_parses() {
        let record: Record = serde_json::from_str(r#"{"kind":"add_dir","root":"/x"}"#).unwrap();
        assert_eq!(
            record,
            Record::AddDir {
                root: "/x".into(),
                git_remotes: None,
                git_remote_names: None,
                git_push_state: None
            }
        );
    }

    #[test]
    fn an_include_section_leaves_the_remote_names_unrecorded() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git/objects")).unwrap();
        std::fs::create_dir(dir.path().join(".git/refs")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            dir.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n\
             [include]\n\tpath = extra.config\n\
             [remote \"origin\"]\n\turl = https://github.com/acme/widget.git\n",
        )
        .unwrap();
        assert_eq!(git_remote_names_of(&[dir.path().to_path_buf()]), None);
        assert_eq!(git_remotes(dir.path()).len(), 1);
    }

    #[test]
    fn a_non_repository_root_does_not_drop_a_repository_roots_names() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git/objects")).unwrap();
        std::fs::create_dir(repo.path().join(".git/refs")).unwrap();
        std::fs::write(repo.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            repo.path().join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n\
             [remote \"origin\"]\n\turl = https://github.com/acme/widget.git\n",
        )
        .unwrap();
        let scratch = tempfile::tempdir().unwrap();
        assert_eq!(
            git_remote_names_of(&[repo.path().to_path_buf(), scratch.path().to_path_buf()]),
            Some(vec![
                "origin https://github.com/acme/widget.git".to_string()
            ])
        );
    }

    fn ledger_with_two_messages(dir: &Path) -> PathBuf {
        let ledger = Ledger::create(dir).unwrap();
        for text in ["one", "two"] {
            ledger
                .append(Record::UserMessage {
                    remote: None,
                    origin: Default::default(),
                    text: text.into(),
                    attachments: Vec::new(),
                    agent: None,
                })
                .unwrap();
        }
        ledger.path().to_path_buf()
    }

    #[test]
    fn a_torn_last_line_is_cut_off_and_appends_continue_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = ledger_with_two_messages(dir.path());
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{\"seq\":2,\"ts_ms\":1,\"rec");
        std::fs::write(&path, &text).unwrap();

        let ledger = Ledger::open(dir.path()).unwrap();
        ledger
            .append(Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: "three".into(),
                attachments: Vec::new(),
                agent: None,
            })
            .unwrap();
        drop(ledger);
        let reopened = Ledger::open(dir.path()).unwrap();
        let lines = std::fs::read_to_string(reopened.path()).unwrap();
        assert_eq!(lines.lines().count(), 3);
        assert!(lines.lines().last().unwrap().contains("three"));
    }

    #[test]
    fn a_complete_last_record_without_its_newline_does_not_join_the_next_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = ledger_with_two_messages(dir.path());
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.trim_end_matches('\n')).unwrap();

        let ledger = Ledger::open(dir.path()).unwrap();
        ledger
            .append(Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: "three".into(),
                attachments: Vec::new(),
                agent: None,
            })
            .unwrap();
        drop(ledger);
        let reopened = Ledger::open(dir.path()).unwrap();
        let lines = std::fs::read_to_string(reopened.path()).unwrap();
        assert_eq!(lines.lines().count(), 3);
    }

    #[test]
    fn a_bad_line_before_the_last_still_fails_the_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = ledger_with_two_messages(dir.path());
        let text = std::fs::read_to_string(&path).unwrap();
        let (first, rest) = text.split_once('\n').unwrap();
        std::fs::write(&path, format!("{first}\nnot json\n{rest}")).unwrap();
        assert!(Ledger::open(dir.path()).is_err());
    }

    #[test]
    fn a_complete_unparseable_last_line_fails_the_open_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = ledger_with_two_messages(dir.path());
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{\"seq\":2,\"ts_ms\":1,\"record\":{\"kind\":\"from_the_future\"}}\n");
        std::fs::write(&path, &text).unwrap();
        assert!(Ledger::open(dir.path()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn a_user_shell_record_round_trips_and_is_not_user_intent() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        for exit_code in [Some(2), None] {
            ledger
                .append(Record::UserShell {
                    command: "make".into(),
                    exit_code,
                    remote: None,
                })
                .unwrap();
        }
        let entries = ledger.read().unwrap();
        assert_eq!(
            entries[0].record,
            Record::UserShell {
                command: "make".into(),
                exit_code: Some(2),
                remote: None,
            }
        );
        assert_eq!(
            entries[1].record,
            Record::UserShell {
                command: "make".into(),
                exit_code: None,
                remote: None,
            }
        );
        assert!(ledger.view().user_messages.is_empty());
    }

    #[test]
    fn a_user_shell_record_decodes_without_remote_and_round_trips_with_it() {
        let old: Record =
            serde_json::from_str(r#"{"kind":"user_shell","command":"make","exit_code":0}"#)
                .unwrap();
        assert_eq!(
            old,
            Record::UserShell {
                command: "make".into(),
                exit_code: Some(0),
                remote: None,
            }
        );
        let sent = Record::UserShell {
            command: "make".into(),
            exit_code: Some(0),
            remote: Some(RemoteSender {
                node: "n1".into(),
                message_id: "m1".into(),
            }),
        };
        let json = serde_json::to_string(&sent).unwrap();
        assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), sent);
    }

    #[test]
    fn a_clear_restarts_the_human_messages_but_keeps_the_workspace_facts() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        ledger
            .append(Record::FileIndex {
                paths: vec!["/w/old.txt".into()],
                truncated: false,
            })
            .unwrap();
        ledger
            .append(Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: "before".into(),
                attachments: Vec::new(),
                agent: None,
            })
            .unwrap();
        ledger
            .append(Record::Action {
                tool: "write".into(),
                agent: "main".into(),
                paths: vec!["/w/new.txt".into()],
                created: vec!["/w/new.txt".into()],
                summary: "s".into(),
                tier: None,
                tool_use_id: None,
                digest: None,
                remote_config: false,
            })
            .unwrap();
        ledger
            .append(Record::Denial {
                tool: "shell".into(),
                agent: "main".into(),
                reason: "r".into(),
                rule: None,
                summary: String::new(),
                tier: None,
                tool_use_id: None,
                digest: None,
                paths: Vec::new(),
                converted: None,
                fail_closed: None,
                explanation: None,
                remote: None,
            })
            .unwrap();
        ledger.append(Record::ContextCleared {}).unwrap();
        ledger
            .append(Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: "after".into(),
                attachments: Vec::new(),
                agent: None,
            })
            .unwrap();
        let check = |ledger: &Ledger| {
            let view = ledger.view();
            assert_eq!(view.user_messages, ["after"]);
            assert_eq!(view.actions.len(), 1);
            assert_eq!(view.denials.len(), 1);
            assert_eq!(view.existence("/w/old.txt"), Existence::PreExisting);
            assert_eq!(view.existence("/w/new.txt"), Existence::CreatedThisSession);
        };
        check(&ledger);
        drop(ledger);
        check(&Ledger::open(dir.path()).unwrap());
    }

    fn say(ledger: &Ledger, text: &str) {
        ledger
            .append(Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: text.into(),
                attachments: Vec::new(),
                agent: None,
            })
            .unwrap();
    }

    #[test]
    fn a_rewind_trims_the_human_messages_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "one");
        say(&ledger, "two");
        ledger
            .append(Record::Approval {
                tool: "shell".into(),
                agent: "main".into(),
                scope: "once".into(),
                remote: None,
            })
            .unwrap();
        ledger
            .append(Record::Grant {
                rule: "shell(ls)".into(),
            })
            .unwrap();
        ledger
            .append(Record::Denial {
                tool: "shell".into(),
                agent: "main".into(),
                reason: "r".into(),
                rule: None,
                summary: "rm".into(),
                tier: None,
                tool_use_id: None,
                digest: None,
                paths: Vec::new(),
                converted: None,
                fail_closed: None,
                explanation: None,
                remote: None,
            })
            .unwrap();
        say(&ledger, "three");
        ledger
            .append(Record::Rewound {
                turn: 2,
                what: RewindWhat::Both,
                dropped_user_messages: 2,
            })
            .unwrap();
        let check = |ledger: &Ledger| {
            let view = ledger.view();
            assert_eq!(view.user_messages, ["one"]);
            assert_eq!(view.denials.len(), 1);
            // Nothing was removed from the file itself.
            assert_eq!(ledger.read().unwrap().len(), 7);
        };
        check(&ledger);
        drop(ledger);
        check(&Ledger::open(dir.path()).unwrap());
    }

    #[test]
    fn a_code_only_rewind_trims_nothing_and_more_than_held_does_not_underflow() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "one");
        ledger
            .append(Record::Rewound {
                turn: 1,
                what: RewindWhat::Code,
                dropped_user_messages: 0,
            })
            .unwrap();
        assert_eq!(ledger.view().user_messages, ["one"]);
        ledger
            .append(Record::Rewound {
                turn: 1,
                what: RewindWhat::Both,
                dropped_user_messages: 9,
            })
            .unwrap();
        assert!(ledger.view().user_messages.is_empty());
    }

    fn act(ledger: &Ledger, tool: &str, paths: &[&str]) {
        ledger
            .append(Record::Action {
                tool: tool.into(),
                agent: "main".into(),
                paths: paths.iter().map(|p| p.to_string()).collect(),
                created: Vec::new(),
                summary: String::new(),
                tier: None,
                tool_use_id: None,
                digest: None,
                remote_config: false,
            })
            .unwrap();
    }

    #[test]
    fn a_recap_counts_the_whole_session_but_the_messages_since_a_reset() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        assert_eq!(ledger.view().recap(), LedgerRecap::default());
        say(&ledger, "one");
        act(&ledger, "write", &["/w/a.rs"]);
        act(&ledger, "edit", &["/w/a.rs", "/w/b.rs"]);
        act(&ledger, "read", &["/w/c.rs"]);
        act(&ledger, "notebook_edit", &["/w/n.ipynb"]);
        act(&ledger, "shell", &[]);
        act(&ledger, "shell", &[]);
        ledger
            .append(Record::Agent {
                event: "spawned".into(),
                agent: "agent-1".into(),
                parent: None,
                detail: Some("general".into()),
                name: None,
                model: None,
                task: None,
            })
            .unwrap();
        ledger
            .append(Record::Denial {
                tool: "shell".into(),
                agent: "main".into(),
                reason: "r".into(),
                rule: Some("deny(shell)".into()),
                summary: "rm".into(),
                tier: None,
                tool_use_id: None,
                digest: None,
                paths: Vec::new(),
                converted: None,
                fail_closed: None,
                explanation: None,
                remote: None,
            })
            .unwrap();
        let check = |ledger: &Ledger, messages: &[&str]| {
            let recap = ledger.view().recap();
            assert_eq!(recap.user_messages, messages);
            assert_eq!(recap.written, ["/w/a.rs", "/w/b.rs", "/w/n.ipynb"]);
            assert_eq!(
                recap.tools,
                [
                    ("shell".to_string(), 2),
                    ("edit".to_string(), 1),
                    ("notebook_edit".to_string(), 1),
                    ("read".to_string(), 1),
                    ("write".to_string(), 1),
                ]
            );
            assert_eq!(recap.denials, 1);
            assert_eq!(recap.last_denial.unwrap().rule, "deny(shell)");
            assert_eq!(recap.agents_spawned, 1);
        };
        check(&ledger, &["one"]);
        say(&ledger, "two");
        ledger
            .append(Record::Rewound {
                turn: 2,
                what: RewindWhat::Both,
                dropped_user_messages: 1,
            })
            .unwrap();
        check(&ledger, &["one"]);
        ledger.append(Record::ContextCleared {}).unwrap();
        check(&ledger, &[]);
        drop(ledger);
        check(&Ledger::open(dir.path()).unwrap(), &[]);
    }

    fn said(ledger: &Ledger, text: &str, agent: Option<&str>) {
        ledger
            .append(Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: text.into(),
                attachments: Vec::new(),
                agent: agent.map(str::to_string),
            })
            .unwrap();
    }

    #[test]
    fn a_message_typed_to_an_agent_is_intent_for_it_and_its_descendants_only() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said(&ledger, "main one", None);
        said(&ledger, "to agent-3", Some("agent-3"));
        said(&ledger, "main two", None);
        said(&ledger, "to agent-4", Some("agent-4"));
        let view = ledger.view();
        assert_eq!(view.user_messages, ["main one", "main two"]);
        let ancestry =
            |ids: &[&str]| -> Vec<String> { ids.iter().map(|s| s.to_string()).collect() };
        // The root hears only the main conversation.
        assert_eq!(view.intent_for(&[]), ["main one", "main two"]);
        // agent-3 hears main and itself, in the order typed; its sibling's words are not its own.
        assert_eq!(
            view.intent_for(&ancestry(&["agent-3"])),
            ["main one", "to agent-3", "main two"]
        );
        // A child of agent-3 inherits what was typed to its ancestor.
        assert_eq!(
            view.intent_for(&ancestry(&["agent-5", "agent-3"])),
            ["main one", "to agent-3", "main two"]
        );
        assert_eq!(
            view.intent_for(&ancestry(&["agent-4"])),
            ["main one", "main two", "to agent-4"]
        );
    }

    #[test]
    fn the_session_name_follows_the_latest_record_and_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        assert_eq!(ledger.view().session_name, None);
        ledger
            .append(Record::SessionNamed {
                name: "first".into(),
            })
            .unwrap();
        ledger
            .append(Record::SessionNamed {
                name: "second".into(),
            })
            .unwrap();
        assert_eq!(ledger.view().session_name.as_deref(), Some("second"));
        drop(ledger);
        let reopened = Ledger::open(dir.path()).unwrap();
        assert_eq!(reopened.view().session_name.as_deref(), Some("second"));
    }

    #[test]
    fn a_record_without_an_agent_loads_as_the_main_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said(&ledger, "old", None);
        let text = std::fs::read_to_string(ledger.path()).unwrap();
        assert!(!text.contains("\"agent\""), "{text}");
        drop(ledger);
        let reopened = Ledger::open(dir.path()).unwrap();
        assert_eq!(reopened.view().user_messages, ["old"]);
        assert!(reopened.view().agent_messages.is_empty());
        let legacy: Record =
            serde_json::from_str(r#"{"kind":"user_message","text":"legacy"}"#).unwrap();
        assert_eq!(
            legacy,
            Record::UserMessage {
                remote: None,
                origin: Default::default(),
                text: "legacy".into(),
                attachments: Vec::new(),
                agent: None
            }
        );
    }

    #[test]
    fn a_rewind_drops_agent_messages_typed_after_the_first_dropped_main_one() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said(&ledger, "one", None);
        said(&ledger, "kept for agent", Some("agent-1"));
        said(&ledger, "two", None);
        said(&ledger, "dropped for agent", Some("agent-1"));
        said(&ledger, "three", None);
        ledger
            .append(Record::Rewound {
                turn: 2,
                what: crate::core::checkpoint::RewindWhat::Conversation,
                dropped_user_messages: 2,
            })
            .unwrap();
        let view = ledger.view();
        assert_eq!(view.user_messages, ["one"]);
        let kept: Vec<&str> = view
            .agent_messages
            .iter()
            .map(|m| m.text.as_str())
            .collect();
        assert_eq!(kept, ["kept for agent"]);
    }

    #[test]
    fn a_clear_forgets_what_was_typed_to_agents_too() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said(&ledger, "to agent", Some("agent-1"));
        ledger.append(Record::ContextCleared {}).unwrap();
        assert!(ledger.view().agent_messages.is_empty());
    }

    fn said_as(ledger: &Ledger, text: &str, origin: MessageOrigin) {
        ledger
            .append(Record::UserMessage {
                remote: None,
                origin,
                text: text.into(),
                attachments: Vec::new(),
                agent: None,
            })
            .unwrap();
    }

    fn replied(ledger: &Ledger, text: &str) {
        ledger
            .append(Record::AgentReply { text: text.into() })
            .unwrap();
    }

    fn pair(ledger: &Ledger, ancestry: &[&str]) -> Option<String> {
        let ancestry: Vec<String> = ancestry.iter().map(|s| s.to_string()).collect();
        ledger
            .view()
            .reply_before_last(&ancestry, None)
            .map(str::to_string)
    }

    #[test]
    fn the_reply_directly_before_the_latest_prompt_pairs_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "rebase it", MessageOrigin::Prompt);
        assert_eq!(pair(&ledger, &[]), None, "no reply yet");
        replied(&ledger, "Shall I force-push?");
        assert_eq!(pair(&ledger, &[]), None, "the latest message came first");
        said_as(&ledger, "yes", MessageOrigin::Prompt);
        assert_eq!(pair(&ledger, &[]).as_deref(), Some("Shall I force-push?"));
        replied(&ledger, "Pushed.");
        said_as(&ledger, "thanks", MessageOrigin::Prompt);
        assert_eq!(pair(&ledger, &[]).as_deref(), Some("Pushed."));
    }

    #[test]
    fn another_user_message_in_between_leaves_nothing_to_pair() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "task", MessageOrigin::Prompt);
        replied(&ledger, "Shall I?");
        said_as(&ledger, "wait", MessageOrigin::Other);
        said_as(&ledger, "yes", MessageOrigin::Prompt);
        assert_eq!(pair(&ledger, &[]), None);
    }

    #[test]
    fn a_message_typed_to_a_subagent_after_it_unpairs_even_when_the_text_matches() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "task", MessageOrigin::Prompt);
        replied(&ledger, "Shall I?");
        said_as(&ledger, "yes", MessageOrigin::Prompt);
        assert_eq!(pair(&ledger, &["agent-1"]).as_deref(), Some("Shall I?"));
        said(&ledger, "yes", Some("agent-1"));
        assert_eq!(pair(&ledger, &["agent-1"]), None);
        assert_eq!(pair(&ledger, &[]).as_deref(), Some("Shall I?"));
        assert_eq!(pair(&ledger, &["agent-2"]).as_deref(), Some("Shall I?"));
    }

    #[test]
    fn several_replies_at_one_position_pair_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "task", MessageOrigin::Prompt);
        replied(&ledger, "first answer");
        replied(&ledger, "answer to a harness-started turn");
        said_as(&ledger, "yes", MessageOrigin::Prompt);
        assert_eq!(
            pair(&ledger, &[]).as_deref(),
            Some("answer to a harness-started turn")
        );
    }

    #[test]
    fn a_dialog_answer_or_steered_message_never_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "task", MessageOrigin::Prompt);
        replied(&ledger, "Shall I?");
        // A harness-started turn asks a question, and the answer lands while the older reply is
        // the last one recorded.
        said_as(
            &ledger,
            "Answered the agent's question \"Q\": picked \"a\"",
            MessageOrigin::Dialog,
        );
        assert_eq!(pair(&ledger, &[]), None);
        said_as(&ledger, "yes, steered mid-turn", MessageOrigin::Other);
        assert_eq!(pair(&ledger, &[]), None);
    }

    #[test]
    fn a_message_from_a_ledger_without_origins_never_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "task", MessageOrigin::Prompt);
        replied(&ledger, "Shall I?");
        let legacy: Record =
            serde_json::from_str(r#"{"kind":"user_message","text":"yes"}"#).unwrap();
        ledger.append(legacy).unwrap();
        assert_eq!(pair(&ledger, &[]), None);
    }

    #[test]
    fn a_clear_drops_the_replies_and_a_rewind_keeps_those_at_or_before_the_kept_prompts() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "one", MessageOrigin::Prompt);
        replied(&ledger, "answer one");
        said_as(&ledger, "two", MessageOrigin::Prompt);
        replied(&ledger, "answer two");
        said_as(&ledger, "three", MessageOrigin::Prompt);
        replied(&ledger, "answer three");
        ledger
            .append(Record::Rewound {
                turn: 2,
                what: crate::core::checkpoint::RewindWhat::Conversation,
                dropped_user_messages: 2,
            })
            .unwrap();
        {
            let view = ledger.view();
            assert_eq!(view.user_messages, ["one"]);
            let kept: Vec<&str> = view.agent_replies.iter().map(|r| r.text.as_str()).collect();
            assert_eq!(kept, ["answer one"]);
        }
        said_as(&ledger, "retry", MessageOrigin::Prompt);
        assert_eq!(pair(&ledger, &[]).as_deref(), Some("answer one"));
        ledger.append(Record::ContextCleared {}).unwrap();
        assert!(ledger.view().agent_replies.is_empty());
        assert_eq!(pair(&ledger, &[]), None);
    }

    #[test]
    fn replies_and_origins_replay_from_a_persisted_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "task", MessageOrigin::Prompt);
        replied(&ledger, "Shall I?");
        said_as(&ledger, "yes", MessageOrigin::Prompt);
        drop(ledger);
        let reopened = Ledger::open(dir.path()).unwrap();
        assert_eq!(pair(&reopened, &[]).as_deref(), Some("Shall I?"));
    }

    fn denied(ledger: &Ledger, agent: &str, summary: &str) {
        ledger
            .append(Record::Denial {
                tool: "shell".into(),
                agent: agent.into(),
                reason: "r".into(),
                rule: Some("deny(shell)".into()),
                summary: summary.into(),
                tier: None,
                tool_use_id: None,
                digest: None,
                paths: Vec::new(),
                converted: None,
                fail_closed: None,
                explanation: None,
                remote: None,
            })
            .unwrap();
    }

    fn chain(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    fn summaries(view: &LedgerView, caller: &str, ids: &[&str]) -> Vec<String> {
        view.lineage_denials(caller, &chain(ids))
            .into_iter()
            .map(|d| d.summary.clone())
            .collect()
    }

    #[test]
    fn a_spawn_records_where_the_conversation_stood_and_a_resume_moves_it() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "one");
        denied(&ledger, ROOT_AGENT, "d0");
        ledger
            .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
            .unwrap();
        say(&ledger, "two");
        say(&ledger, "three");
        let position = |ledger: &Ledger| {
            let view = ledger.view();
            let at = &view.agents[0];
            (at.intent_upto, at.turn_at_spawn, at.denials_at_spawn)
        };
        assert_eq!(position(&ledger), (1, 1, 1));
        assert_eq!(ledger.view().main_turns, 3);
        ledger
            .append(agent_event("resumed", "agent-1", None, None))
            .unwrap();
        assert_eq!(position(&ledger), (3, 3, 1));
        drop(ledger);
        let reopened = Ledger::open(dir.path()).unwrap();
        assert_eq!(reopened.view().agents[0].intent_upto, 3);
    }

    #[test]
    fn a_resumed_ancestor_never_moves_a_descendants_cutoff() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "one");
        denied(&ledger, ROOT_AGENT, "d0");
        ledger
            .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
            .unwrap();
        say(&ledger, "two");
        ledger
            .append(agent_event("spawned", "agent-3", Some("agent-1"), None))
            .unwrap();
        say(&ledger, "three");
        let point = |ledger: &Ledger, id: &str| {
            let view = ledger.view();
            let at = view.agents.iter().find(|a| a.id == id).unwrap().clone();
            (at.intent_upto, at.turn_at_spawn, at.denials_at_spawn)
        };
        assert_eq!(point(&ledger, "agent-3"), (1, 2, 1));
        ledger
            .append(agent_event("resumed", "agent-3", None, None))
            .unwrap();
        say(&ledger, "four");
        assert_eq!(
            point(&ledger, "agent-3"),
            (1, 3, 1),
            "bounded by its parent"
        );
        ledger
            .append(agent_event("resumed", "agent-1", None, None))
            .unwrap();
        assert_eq!(
            point(&ledger, "agent-1"),
            (4, 4, 1),
            "its own cutoff moves forward"
        );
        assert_eq!(point(&ledger, "agent-3"), (1, 3, 1));
        let view = ledger.view();
        let third = view.agents.iter().find(|a| a.id == "agent-3").unwrap();
        assert_eq!(third.top_turn_at_spawn, 1, "the line above is as it was");
    }

    #[test]
    fn a_clear_zeroes_the_cutoff_and_a_rewind_clamps_it() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "one");
        say(&ledger, "two");
        ledger
            .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
            .unwrap();
        ledger
            .append(Record::Rewound {
                turn: 2,
                what: RewindWhat::Both,
                dropped_user_messages: 1,
            })
            .unwrap();
        assert_eq!(ledger.view().agents[0].intent_upto, 1);
        ledger.append(Record::ContextCleared {}).unwrap();
        say(&ledger, "after the clear");
        let view = ledger.view();
        assert_eq!(view.agents[0].intent_upto, 0);
        assert_eq!(view.main_turns, 3, "a clear never reuses a turn number");
        assert!(
            view.intent_with_origin(&chain(&["agent-1"]), Some(0))
                .is_empty()
        );
        assert_eq!(
            view.later_main_messages(Some(0)),
            [("after the clear".to_string(), MessageOrigin::Other)]
        );
    }

    #[test]
    fn a_cutoff_keeps_the_chain_views_words_wherever_they_fall() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "main one");
        say(&ledger, "main two");
        say(&ledger, "main three");
        let view = ledger.view();
        let got = |view: &LedgerView, upto| -> Vec<String> {
            view.intent_with_origin(&chain(&["agent-1"]), upto)
                .into_iter()
                .map(|(text, _)| text)
                .collect()
        };
        assert_eq!(got(&view, Some(2)), ["main one", "main two"]);
        drop(view);
        said(&ledger, "to agent-1", Some("agent-1"));
        say(&ledger, "main four");
        let view = ledger.view();
        assert_eq!(got(&view, Some(2)), ["main one", "main two", "to agent-1"]);
        assert_eq!(
            view.later_main_messages(Some(2))
                .into_iter()
                .map(|(text, _)| text)
                .collect::<Vec<_>>(),
            ["main three", "main four"]
        );
        assert!(view.later_main_messages(None).is_empty());
    }

    #[test]
    fn the_reply_pairing_stops_at_the_cutoff() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "rebase it", MessageOrigin::Prompt);
        replied(&ledger, "Shall I force-push?");
        said_as(&ledger, "yes", MessageOrigin::Prompt);
        let upto = Some(ledger.view().user_messages.len());
        replied(&ledger, "Pushed. Anything else?");
        said_as(&ledger, "yes please", MessageOrigin::Prompt);
        let view = ledger.view();
        let ids = chain(&["agent-1"]);
        assert_eq!(
            view.reply_before_last(&ids, upto),
            Some("Shall I force-push?")
        );
        assert_eq!(
            view.reply_before_last(&[], None),
            Some("Pushed. Anything else?")
        );
        drop(view);
        said(&ledger, "steer", Some("agent-1"));
        let view = ledger.view();
        assert_eq!(view.reply_before_last(&ids, upto), None);
        assert_eq!(
            view.reply_before_last(&chain(&["agent-2"]), upto),
            Some("Shall I force-push?")
        );
    }

    #[test]
    fn a_dialog_answer_is_not_a_main_turn() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        said_as(&ledger, "do it", MessageOrigin::Prompt);
        denied(&ledger, ROOT_AGENT, "denied");
        said_as(&ledger, "answered", MessageOrigin::Dialog);
        said_as(&ledger, "do it anyway", MessageOrigin::Prompt);
        let view = ledger.view();
        assert_eq!(view.main_turns, 2);
        assert_eq!(summaries(&view, ROOT_AGENT, &[]), ["denied"]);
    }

    #[test]
    fn the_root_sees_its_own_and_its_descendants_denials_for_two_turns() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "t1");
        denied(&ledger, ROOT_AGENT, "old");
        say(&ledger, "t2");
        denied(&ledger, "agent-1", "child");
        say(&ledger, "t3");
        let view = ledger.view();
        assert_eq!(summaries(&view, ROOT_AGENT, &[]), ["child"]);
        drop(view);
        denied(&ledger, ROOT_AGENT, "own");
        assert_eq!(summaries(&ledger.view(), ROOT_AGENT, &[]), ["child", "own"]);
    }

    #[test]
    fn a_subagent_sees_its_lineage_and_not_its_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "t1");
        denied(&ledger, ROOT_AGENT, "root before");
        ledger
            .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
            .unwrap();
        denied(&ledger, ROOT_AGENT, "root after");
        denied(&ledger, "agent-1", "own before child");
        ledger
            .append(agent_event("spawned", "agent-3", Some("agent-1"), None))
            .unwrap();
        denied(&ledger, "agent-1", "parent after child");
        ledger
            .append(agent_event("spawned", "agent-2", Some(ROOT_AGENT), None))
            .unwrap();
        denied(&ledger, "agent-2", "sibling");
        denied(&ledger, "agent-3", "grandchild");
        for _ in 0..4 {
            say(&ledger, "later");
        }
        denied(&ledger, "agent-1", "own much later");
        let view = ledger.view();
        // agent-1: its own always and its descendants'; the root's only from before its spawn,
        // and only inside the window at its spawn.
        assert_eq!(
            summaries(&view, "agent-1", &["agent-1"]),
            [
                "root before",
                "own before child",
                "parent after child",
                "grandchild",
                "own much later"
            ]
        );
        // agent-3: its own, its parent's from before it was spawned, the root's from before
        // agent-1 was.
        assert_eq!(
            summaries(&view, "agent-3", &["agent-3", "agent-1"]),
            ["root before", "own before child", "grandchild"]
        );
    }

    #[test]
    fn an_ancestor_outside_the_spawn_window_and_a_link_without_a_record() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        say(&ledger, "t1");
        denied(&ledger, ROOT_AGENT, "stale");
        say(&ledger, "t2");
        say(&ledger, "t3");
        denied(&ledger, ROOT_AGENT, "fresh");
        ledger
            .append(agent_event("spawned", "agent-1", Some(ROOT_AGENT), None))
            .unwrap();
        let view = ledger.view();
        assert_eq!(summaries(&view, "agent-1", &["agent-1"]), ["fresh"]);
        // With no spawned record nothing bounds the ancestors' denials.
        assert_eq!(
            summaries(&view, "agent-9", &["agent-9"]),
            ["stale", "fresh"]
        );
        assert_eq!(
            summaries(&view, "agent-1", &["agent-1"]),
            summaries(
                &Ledger::open(dir.path()).unwrap().view(),
                "agent-1",
                &["agent-1"]
            )
        );
    }

    fn agent_event(event: &str, agent: &str, parent: Option<&str>, detail: Option<&str>) -> Record {
        Record::Agent {
            event: event.into(),
            agent: agent.into(),
            parent: parent.map(str::to_string),
            detail: detail.map(str::to_string),
            name: None,
            model: None,
            task: None,
        }
    }

    #[test]
    fn agent_records_fold_into_spawn_order_with_the_finished_status() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        ledger
            .append(agent_event(
                "spawned",
                "agent-1",
                Some("main"),
                Some("worker"),
            ))
            .unwrap();
        ledger
            .append(agent_event(
                "spawned",
                "agent-2",
                Some("agent-1"),
                Some("explore"),
            ))
            .unwrap();
        ledger
            .append(agent_event("finished", "agent-1", None, Some("done")))
            .unwrap();
        let check = |ledger: &Ledger| {
            let view = ledger.view();
            assert_eq!(
                view.agents,
                [
                    AgentRecord {
                        id: "agent-1".into(),
                        name: "agent-1".into(),
                        parent: Some("main".into()),
                        agent_type: "worker".into(),
                        model: None,
                        task: None,
                        ended: Some("done".into()),
                        intent_upto: 0,
                        turn_at_spawn: 0,
                        denials_at_spawn: 0,
                        top_turn_at_spawn: 0,
                        ancestor_denials: vec![0],
                    },
                    AgentRecord {
                        id: "agent-2".into(),
                        name: "agent-2".into(),
                        parent: Some("agent-1".into()),
                        agent_type: "explore".into(),
                        model: None,
                        task: None,
                        ended: None,
                        intent_upto: 0,
                        turn_at_spawn: 0,
                        denials_at_spawn: 0,
                        top_turn_at_spawn: 0,
                        ancestor_denials: vec![0, 0],
                    },
                ]
            );
            assert_eq!(view.next_agent, 3);
        };
        check(&ledger);
        drop(ledger);
        check(&Ledger::open(dir.path()).unwrap());
    }

    #[test]
    fn a_spawn_record_carries_the_model_and_a_retired_end_marks_the_agent_final() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        ledger
            .append(Record::Agent {
                event: "spawned".into(),
                agent: "agent-1".into(),
                parent: Some("root".into()),
                detail: Some("worker".into()),
                name: Some("w".into()),
                model: Some("acct/model".into()),
                task: None,
            })
            .unwrap();
        ledger
            .append(agent_event("finished", "agent-1", None, Some("done")))
            .unwrap();
        assert_eq!(ledger.view().agents[0].model.as_deref(), Some("acct/model"));
        assert_eq!(ledger.view().agents[0].ended.as_deref(), Some("done"));
        ledger
            .append(agent_event("finished", "agent-1", None, Some("retired")))
            .unwrap();
        assert_eq!(ledger.view().agents[0].ended.as_deref(), Some("retired"));
    }

    #[test]
    fn a_spawn_record_carries_its_name_and_a_legacy_one_falls_back_to_the_id() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        ledger
            .append(Record::Agent {
                event: "spawned".into(),
                agent: "agent-1".into(),
                parent: Some("root".into()),
                detail: Some("worker".into()),
                name: Some("survey-tech-debt".into()),
                model: None,
                task: None,
            })
            .unwrap();
        let legacy: Record = serde_json::from_str(
            r#"{"kind":"agent","event":"spawned","agent":"agent-2","parent":"root","detail":"worker"}"#,
        )
        .unwrap();
        ledger.append(legacy).unwrap();
        let check = |ledger: &Ledger| {
            let names: Vec<String> = ledger
                .view()
                .agents
                .iter()
                .map(|a| a.name.clone())
                .collect();
            assert_eq!(names, ["survey-tech-debt", "agent-2"]);
        };
        check(&ledger);
        drop(ledger);
        check(&Ledger::open(dir.path()).unwrap());
    }

    #[test]
    fn a_spawn_record_carries_its_task_and_one_without_serializes_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        let mut spawned = agent_event("spawned", "agent-1", Some("root"), Some("worker"));
        if let Record::Agent { task, .. } = &mut spawned {
            *task = Some("merge the two crates".into());
        }
        ledger.append(spawned).unwrap();
        ledger
            .append(agent_event(
                "spawned",
                "agent-2",
                Some("root"),
                Some("worker"),
            ))
            .unwrap();
        let legacy: Record = serde_json::from_str(
            r#"{"kind":"agent","event":"spawned","agent":"agent-3","parent":"root","detail":"worker"}"#,
        )
        .unwrap();
        ledger.append(legacy).unwrap();
        let check = |ledger: &Ledger| {
            let tasks: Vec<Option<String>> = ledger
                .view()
                .agents
                .iter()
                .map(|a| a.task.clone())
                .collect();
            assert_eq!(
                tasks,
                [Some("merge the two crates".to_string()), None, None]
            );
        };
        check(&ledger);
        drop(ledger);
        check(&Ledger::open(dir.path()).unwrap());
        let without =
            serde_json::to_string(&agent_event("spawned", "agent-2", None, None)).unwrap();
        assert!(!without.contains("task"), "{without}");
    }

    #[test]
    fn next_agent_ignores_non_conforming_ids_and_an_empty_ledger_starts_at_one() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        assert_eq!(ledger.view().next_agent, 1);
        ledger
            .append(agent_event("spawned", "custom-x", None, Some("worker")))
            .unwrap();
        ledger
            .append(agent_event(
                "spawned",
                "agent-7",
                Some("main"),
                Some("worker"),
            ))
            .unwrap();
        ledger
            .append(agent_event(
                "spawned",
                "agent-2",
                Some("main"),
                Some("worker"),
            ))
            .unwrap();
        assert_eq!(ledger.view().next_agent, 8);
        assert_eq!(ledger.view().agents.len(), 3);
    }

    #[test]
    fn a_finished_then_resumed_agent_is_unfinished_until_a_new_finished_record() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        ledger
            .append(agent_event(
                "spawned",
                "agent-1",
                Some("main"),
                Some("worker"),
            ))
            .unwrap();
        ledger
            .append(agent_event("finished", "agent-1", None, Some("done")))
            .unwrap();
        ledger
            .append(agent_event("resumed", "agent-1", None, None))
            .unwrap();
        assert_eq!(ledger.view().agents[0].ended, None);
        // The session crashed mid-second-run: still unfinished, not the stale done.
        drop(ledger);
        let reopened = Ledger::open(dir.path()).unwrap();
        assert_eq!(reopened.view().agents[0].ended, None);
        assert_eq!(reopened.view().next_agent, 2);
    }

    fn remote() -> RemoteSender {
        RemoteSender {
            node: "node-1234567890abcdef".into(),
            message_id: "msg-1".into(),
        }
    }

    #[test]
    fn a_user_message_with_and_without_a_remote_sender_round_trips() {
        let old = r#"{"kind":"user_message","text":"hi"}"#;
        let parsed: Record = serde_json::from_str(old).unwrap();
        assert!(matches!(&parsed, Record::UserMessage { remote: None, text, .. } if text == "hi"));
        // A record without a sender serializes exactly as before the field existed.
        assert_eq!(serde_json::to_string(&parsed).unwrap(), old);

        let with = Record::UserMessage {
            text: "from afar".into(),
            attachments: Vec::new(),
            agent: None,
            origin: MessageOrigin::Other,
            remote: Some(remote()),
        };
        let json = serde_json::to_string(&with).unwrap();
        assert!(json.contains(r#""remote":{"node":"node-1234567890abcdef","message_id":"msg-1"}"#));
        assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), with);
    }

    #[test]
    fn an_older_reader_without_the_field_ignores_it() {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum Older {
            UserMessage { text: String },
            GuardianOff { off: bool },
        }
        let record = Record::UserMessage {
            text: "t".into(),
            attachments: Vec::new(),
            agent: None,
            origin: MessageOrigin::Other,
            remote: Some(remote()),
        };
        let json = serde_json::to_string(&record).unwrap();
        assert!(matches!(
            serde_json::from_str::<Older>(&json).unwrap(),
            Older::UserMessage { text } if text == "t"
        ));
        let off = serde_json::to_string(&Record::GuardianOff {
            off: true,
            remote: Some(remote()),
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_str::<Older>(&off).unwrap(),
            Older::GuardianOff { off: true }
        ));
    }

    #[test]
    fn a_guardian_off_record_with_and_without_a_remote_sender_parses() {
        let old: Record = serde_json::from_str(r#"{"kind":"guardian_off","off":true}"#).unwrap();
        assert_eq!(
            old,
            Record::GuardianOff {
                off: true,
                remote: None
            }
        );
        let new = Record::GuardianOff {
            off: false,
            remote: Some(remote()),
        };
        let json = serde_json::to_string(&new).unwrap();
        assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), new);
    }

    #[test]
    fn an_afk_record_with_and_without_a_remote_sender_parses() {
        let old: Record =
            serde_json::from_str(r#"{"kind":"afk","on":true,"source":"cycle"}"#).unwrap();
        assert_eq!(
            old,
            Record::Afk {
                on: true,
                source: AfkSource::Cycle,
                remote: None
            }
        );
        assert!(!serde_json::to_string(&old).unwrap().contains("remote"));
        let new = Record::Afk {
            on: false,
            source: AfkSource::Cycle,
            remote: Some(remote()),
        };
        let json = serde_json::to_string(&new).unwrap();
        assert_eq!(serde_json::from_str::<Record>(&json).unwrap(), new);
    }

    #[test]
    fn a_remote_message_enters_the_view_like_any_user_message() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        ledger
            .append(Record::UserMessage {
                text: "from afar".into(),
                attachments: Vec::new(),
                agent: None,
                origin: MessageOrigin::Other,
                remote: Some(remote()),
            })
            .unwrap();
        assert_eq!(ledger.view().user_messages, vec!["from afar"]);
        drop(ledger);
        let reopened = Ledger::open(dir.path()).unwrap();
        assert_eq!(reopened.view().user_messages, vec!["from afar"]);
    }

    #[test]
    fn a_request_failed_record_omits_empty_events_and_reads_old_lines() {
        let bare = serde_json::to_value(Record::RequestFailed {
            agent: "main".into(),
            class: "x".into(),
            message: "m".into(),
            events: Vec::new(),
        })
        .unwrap();
        assert!(bare.get("events").is_none());
        let old: Record = serde_json::from_str(
            r#"{"kind":"request_failed","agent":"main","class":"x","message":"m"}"#,
        )
        .unwrap();
        assert!(matches!(old, Record::RequestFailed { events, .. } if events.is_empty()));
    }
}
