//! The session ledger: the append-only record of what the human said and what the harness did,
//! kept apart from the model context that compaction rewrites. Only the harness writes it,
//! never the model, and nothing here removes or edits a record.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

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
    /// The human installed, updated, removed, enabled or disabled a plugin, changed or removed
    /// a marketplace, flipped an entry's auto-update, reloaded the plugins or revoked a skill's
    /// trust in the TUI. `op` is `install`, `update`, `uninstall`, `enable`, `disable`,
    /// `marketplace-add`, `marketplace-update`, `marketplace-remove`, `auto-update`, `reload`
    /// or `untrust`; `plugin` holds the plugin, marketplace or skill name, and `fingerprint` is
    /// empty when the operation names none.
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
    /// A model list moved off an entry that could not serve. `role` is the list's role, if it
    /// has one; `from` and `to` are `<account>/<model>` and `class` is why it moved.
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

/// What the ledger's records add up to, kept beside the file so the guardian's request is built
/// from the ledger without re-reading it for every call.
#[derive(Debug)]
pub struct LedgerView {
    pub workspace_roots: Vec<String>,
    pub workspace_trust: String,
    pub git_remotes: Vec<String>,
    /// `<git name> <fetch url>` per remote; `None` when the session start did not record them.
    pub git_remote_names: Option<Vec<String>>,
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
            workspace_trust: String::new(),
            git_remotes: Vec::new(),
            git_remote_names: None,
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
    /// caller's top ancestor had been given at its spawn. The messages typed in the views of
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

    fn apply(&mut self, seq: u64, record: &Record) {
        self.afk.apply(seq, record);
        match record {
            Record::SessionStart {
                workspace_roots,
                workspace_trust,
                git_remotes,
                git_remote_names,
                env_keys,
                project_environment,
                ..
            } => {
                self.workspace_roots = workspace_roots.clone();
                self.workspace_trust = workspace_trust.clone();
                self.git_remotes = git_remotes.clone();
                self.git_remote_names = git_remote_names.clone();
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
            Record::AddDir { root } => self.workspace_roots.push(root.clone()),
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

#[cfg(test)]
mod tests;
