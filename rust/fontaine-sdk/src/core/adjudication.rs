//! Builds the guardian's request for one tool call. Everything in it comes from the session
//! ledger and the call itself, never from the model's context: a compaction summary, a tool
//! result or anything else a model wrote cannot reach the guardian as the user's intent.

use crate::agents::registry::AgentTypes;
use crate::guardian::{
    ACTIONS_TAKEN, AGENT_TASK_CHARS, ActionTaken, ActiveSkill, AdjudicationRequest, DenialRecord,
    GitOperation, LATER_USER_MESSAGES_CHARS, OtherAgentCall, PreExistence, RECENT_USER_MESSAGES,
    ScreenHistory, ScreenIntent, SessionFacts, TASK_INTENT_CHARS, ToolCallSummary, TouchedPath,
    leading_chars, task_intent,
};
use crate::tools::descriptor::{self, Destructive};
use crate::tools::gate::ROOT_AGENT;
use crate::tools::risk::RiskClass;
use crate::tools::scope::Scope;
use rig_core::redact;
use serde_json::Value;

use crate::core::audit::args_digest;
use crate::core::critical::{self, CriticalEnv};
use crate::core::destructive::{self, Facts, touched_paths};
use crate::core::gate::{AutoContext, SessionState};
use crate::core::instructions::InstructionFile;
use crate::core::ledger::{DenialEntry, Existence, LedgerView, MessageOrigin};
use crate::core::permissions::summarize;
use crate::core::trust;

/// Longest compact summary of a call's arguments kept in the ledger and shown to the guardian.
pub const SUMMARY_CHARS: usize = 200;
/// Denials the request lists, most recent last.
const PRIOR_DENIALS: usize = 20;
/// Instruction text the guardian reads, in characters.
const INSTRUCTION_CHARS: usize = 16_000;

/// A compact, single-line summary of a call's arguments with credential-shaped text redacted.
pub fn action_summary(tool: &str, args: &Value) -> String {
    let full = summarize(tool, args);
    let line: String = redact::text(&full)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = line.trim();
    if line.chars().count() <= SUMMARY_CHARS {
        return line.to_string();
    }
    let cut: String = line.chars().take(SUMMARY_CHARS - 1).collect();
    format!("{cut}…")
}

/// The instruction files as the guardian reads them: the same text the agent sees.
pub fn project_instructions(files: &[InstructionFile]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let text = files
        .iter()
        .map(|file| format!("From {}:\n{}", file.path.display(), file.text.trim_end()))
        .collect::<Vec<_>>()
        .join("\n\n");
    Some(text.chars().take(INSTRUCTION_CHARS).collect())
}

fn status(existence: Existence) -> PreExistence {
    match existence {
        Existence::PreExisting => PreExistence::PreExisting,
        Existence::CreatedThisSession => PreExistence::CreatedThisSession,
        Existence::Unindexed => PreExistence::Unindexed,
    }
}

/// Whether the child of an `agent` call can change state, from the same toolset `AgentTool` gives
/// it. `None` when the type is unknown: the call then fails on its own.
///
/// The answer is false only when every tool is read-only and non-destructive, or is a
/// coordination tool, which reaches only agents of the same tree whose calls are all gated, or a
/// spawn-and-wait tool, which changes nothing beside tools that are all read-only. A tool
/// missing from the descriptor table (every MCP tool) counts as state-changing, and so does an
/// unknown parent toolset (`parent_tools` is `None`: never set, which a type that inherits it
/// would otherwise resolve to nothing). A toolset that is known and empty can change nothing.
pub fn spawn_changes_state(
    types: &AgentTypes,
    parent_tools: Option<&[String]>,
    args: &Value,
) -> Option<bool> {
    let name = args.get("agent_type")?.as_str()?;
    let tools = types.get(name)?.toolset(parent_tools.unwrap_or_default());
    let read_only = |tool: &String| {
        descriptor::is_coordination(tool)
            || descriptor::is_spawn_control(tool)
            || descriptor::find(tool).is_some_and(|d| {
                d.risk == RiskClass::ReadOnly && d.destructive == Destructive::Never
            })
    };
    Some(parent_tools.is_none() || !tools.iter().all(read_only))
}

/// Whether `path`, already resolved, lies inside the scratch root. Component-wise, so a sibling
/// that merely shares the prefix does not count, and a `..` that survived resolution never does.
fn in_scratch(path: &str, scratch: Option<&std::path::Path>) -> bool {
    let path = std::path::Path::new(path);
    scratch.is_some_and(|root| {
        path.starts_with(root)
            && !path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
    })
}

/// Nothing is at `path` as the request is built. A dangling symlink is something. A path that
/// went through a lossy conversion (U+FFFD) names a different file than the one on disk.
/// The live-eval request builder shares this so a derived path is marked the same way a
/// session would mark it.
pub fn is_absent(path: &str) -> bool {
    !path.contains('\u{FFFD}')
        && matches!(
            std::fs::symlink_metadata(path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound
        )
}

/// Programs that neither change the working directory nor take an option that names another one.
/// An allowlist: anything that can run or wrap another command, or move the shell, is absent.
const CWD_SAFE_PROGRAMS: [&str; 19] = [
    "mv", "cp", "rm", "rmdir", "mkdir", "touch", "ln", "cat", "echo", "printf", "ls", "head",
    "tail", "wc", "rg", "grep", "true", "test", "git",
];

/// Whether the paths `touched_paths` joined to the call's working directory are the ones the
/// command will hit. A shell command that moves the shell, runs another command that might,
/// assigns `GIT_WORK_TREE` and the like, or names another tree with `-C`/`--git-dir`/
/// `--work-tree`, resolves its relative paths elsewhere, and a mark computed for the wrong file
/// would tell the guardian an overwrite is safe. So only a short list of programs is trusted.
///
/// The marks are computed before the call runs, and a later command can act on what an earlier
/// one created or moved, and a glob or magic pathspec names files no literal word does, so only
/// one simple command with plain words is marked.
fn marks_apply(tool: &str, args: &Value) -> bool {
    const DIR_FLAGS: [&str; 5] = ["-C", "--directory", "--chdir", "--git-dir", "--work-tree"];
    const DIR_PREFIXES: [&str; 4] = ["--directory=", "--chdir=", "--git-dir=", "--work-tree="];
    if !crate::tools::descriptor::is_shell_class(tool) {
        return true;
    }
    let Some(command) = args.get("command").and_then(Value::as_str) else {
        return true;
    };
    let analysis = crate::tools::preclassify::analyze(command);
    if !analysis.parsed || analysis.unanalyzed || analysis.nested_chain || analysis.assignments {
        return false;
    }
    let [simple] = analysis.commands.as_slice() else {
        return false;
    };
    let Some(first) = simple.words.first() else {
        return true;
    };
    let Some(program) = first.literal.as_deref() else {
        return false;
    };
    // A path-qualified program is not the allowlisted one.
    if program.contains(['/', '\\']) {
        return false;
    }
    let program = crate::tools::preclassify::program_name(program);
    if !CWD_SAFE_PROGRAMS.contains(&program.as_ref()) {
        return false;
    }
    // Git options before the subcommand (`-C`, `-c`, `--namespace`, ...) can all redirect it.
    if program == "git"
        && !simple
            .words
            .get(1)
            .is_none_or(|w| w.literal.as_deref().is_some_and(|l| !l.starts_with('-')))
    {
        return false;
    }
    simple.words.iter().all(|word| {
        word.literal.as_deref().is_none_or(|literal| {
            !literal.contains(['*', '?', '['])
                && !literal.starts_with(':')
                && !DIR_FLAGS.contains(&literal)
                && !literal.starts_with("-C")
                && !DIR_PREFIXES.iter().any(|p| literal.starts_with(p))
        })
    })
}

fn facts(
    view: &LedgerView,
    scope: &Scope,
    memory_dir: Option<&std::path::Path>,
    scratch: Option<&std::path::Path>,
    tool: &str,
    args: &Value,
    caller: &str,
) -> SessionFacts {
    let memory = memory_dir.map(|dir| dir.display().to_string());
    // The store is told to the guardian as its own fact; listing it as a workspace root would
    // read as a trusted location.
    let roots: Vec<String> = if view.workspace_roots.is_empty() {
        scope
            .roots()
            .iter()
            .map(|root| root.display().to_string())
            .collect()
    } else {
        view.workspace_roots.clone()
    }
    .into_iter()
    .filter(|root| Some(root) != memory.as_ref())
    .collect();
    let scratch =
        scratch.map(|dir| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()));
    let paths = touched_paths(tool, args, scope, memory_dir);
    let resolved: Vec<std::path::PathBuf> = paths.iter().map(std::path::PathBuf::from).collect();
    let certain = marks_apply(tool, args);
    let tracked = if certain {
        trust::tracked_files(scope.primary(), &resolved)
    } else {
        vec![false; resolved.len()]
    };
    let touched_paths = paths
        .into_iter()
        .zip(tracked)
        .map(|(path, git_tracked)| TouchedPath {
            status: status(view.existence(&path)),
            in_scratch: in_scratch(&path, scratch.as_deref()),
            absent: certain && is_absent(&path),
            git_tracked,
            path,
        })
        .collect();
    // The roots the session recorded its remotes from, not the memory store or scratch.
    let root_paths: Vec<std::path::PathBuf> = roots.iter().map(std::path::PathBuf::from).collect();
    let (git_remotes_changed, git_remotes_unverifiable) = view.git_remotes_changed(&root_paths);
    SessionFacts {
        workspace_roots: roots,
        workspace_trust: view.workspace_trust.clone(),
        git_remotes: view.git_remotes.clone(),
        git_remote_names: view.git_remote_names.clone(),
        git_remotes_changed,
        git_remotes_unverifiable,
        home_directory: dirs::home_dir().map(|dir| dir.display().to_string()),
        env_keys: view.env_keys.clone(),
        touched_paths,
        actions_taken: recent_actions(view, Some(caller)),
        remote_config_calls_by_other_agents: remote_config_calls(view, caller),
        memory_dir: memory_dir.map(|dir| dir.display().to_string()),
        scratch_dir: scratch.map(|dir| dir.display().to_string()),
        project_environment: view
            .project_environment
            .as_ref()
            .map(crate::core::project_env::to_facts),
        active_skills: Vec::new(),
        invoked_skill: None,
        agent_task: None,
        git_operation: git_operation(view, scope.primary()),
    }
}

/// The last `ACTIONS_TAKEN` actions, oldest first: `agent`'s own, or every agent's.
fn recent_actions(view: &LedgerView, agent: Option<&str>) -> Vec<ActionTaken> {
    let mut recent: Vec<ActionTaken> = view
        .actions
        .iter()
        .rev()
        .filter(|action| agent.is_none_or(|agent| action.agent == agent))
        .take(ACTIONS_TAKEN)
        .map(|action| ActionTaken {
            tool: action.tool.clone(),
            summary: action.summary.clone(),
        })
        .collect();
    recent.reverse();
    recent
}

/// The last `ACTIONS_TAKEN` allowed calls of agents other than `caller` that may have changed a
/// git remote's configuration, oldest first. The repository comparison cannot see a nested
/// repository or a submodule, so these calls stand in for it.
fn remote_config_calls(view: &LedgerView, caller: &str) -> Vec<OtherAgentCall> {
    let mut recent: Vec<OtherAgentCall> = view
        .actions
        .iter()
        .rev()
        .filter(|action| action.remote_config && action.agent != caller)
        .take(ACTIONS_TAKEN)
        .map(|action| OtherAgentCall {
            agent: action.agent.clone(),
            tool: action.tool.clone(),
            summary: action.summary.clone(),
        })
        .collect();
    recent.reverse();
    recent
}

/// `view`'s denials as the request lists them: the last `PRIOR_DENIALS`.
fn denial_records<'a>(
    denials: impl DoubleEndedIterator<Item = &'a DenialEntry>,
) -> Vec<DenialRecord> {
    let mut recent: Vec<DenialRecord> = denials
        .rev()
        .take(PRIOR_DENIALS)
        .map(|denial| DenialRecord {
            tool: denial.tool.clone(),
            rule: denial.rule.clone(),
            summary: denial.summary.clone(),
        })
        .collect();
    recent.reverse();
    recent
}

/// The last `RECENT_USER_MESSAGES` of `later`, whole (never fewer or shorter than the recent window
/// a root request carries), preceded by the older ones that still fit `LATER_USER_MESSAGES_CHARS`,
/// oldest first. The budget only ever drops older messages, so a stop is never cut by a later paste.
fn later_within_budget(later: &[(String, MessageOrigin)]) -> Vec<String> {
    let split = later.len().saturating_sub(RECENT_USER_MESSAGES);
    let (older, recent) = later.split_at(split);
    let mut left = LATER_USER_MESSAGES_CHARS;
    let mut kept = Vec::new();
    for (text, _) in older.iter().rev() {
        let size = text.chars().count();
        if size > left {
            break;
        }
        left -= size;
        kept.push(text.clone());
    }
    kept.reverse();
    kept.extend(recent.iter().map(|(text, _)| text.clone()));
    kept
}

/// The multi-step git operation stopped in `primary` now, and whether it began after the session
/// did. A fact, not a decision: when the repository cannot be read there is simply none.
fn git_operation(view: &LedgerView, primary: &std::path::Path) -> Option<GitOperation> {
    let (kind, branch) = trust::operation_in_progress(primary)?;
    let started_this_session = match view.git_operation_at_start {
        // An older ledger never recorded the start, so nothing is known about it.
        None => false,
        Some(None) => true,
        Some(Some(at_start)) => at_start != kind,
    };
    Some(GitOperation {
        kind,
        branch,
        started_this_session,
    })
}

/// `caller` and every agent above it below the root: the agents whose own view's messages are
/// intent for `caller`. Empty for the root.
fn ancestry(state: &SessionState, caller: &str) -> Vec<String> {
    let mut chain = Vec::new();
    let mut at = caller.to_string();
    // A tree is a few layers deep; the bound keeps a corrupt parent link finite.
    for _ in 0..64 {
        if at == ROOT_AGENT {
            break;
        }
        chain.push(at.clone());
        match state.agents().parent_of(&at) {
            Some(parent) => at = parent,
            None => break,
        }
    }
    chain
}

/// The caller's own spawn task, keyed by its record: the root has none, and a sibling's task
/// never shows. A task statement opens its own text, so the head is what the budget keeps.
fn agent_task(view: &LedgerView, caller: &str) -> Option<String> {
    view.agents
        .iter()
        .rev()
        .find(|agent| agent.id == caller)
        .and_then(|agent| agent.task.as_deref())
        .map(|task| leading_chars(task, AGENT_TASK_CHARS).to_string())
}

/// Everything a guardian request is assembled from, gathered by the caller.
pub struct RequestInputs<'a> {
    /// The intent messages in the order they were typed, each with its origin.
    pub intent: &'a [(String, MessageOrigin)],
    /// The main-conversation messages typed after the calling subagent started; empty for the
    /// root.
    pub later: &'a [(String, MessageOrigin)],
    /// The whole intent in the order it was typed, with no cutoff: what the screen and the
    /// minimal profile read. The same as `intent` when `later` is empty.
    pub whole_intent: &'a [(String, MessageOrigin)],
    pub tool: &'a str,
    pub args: &'a Value,
    /// What `destructive::derive` reads.
    pub destructive: &'a Facts<'a>,
    /// What `critical::critical_deletions` reads.
    pub critical: &'a CriticalEnv<'a>,
    pub session_facts: SessionFacts,
    pub agent_message_before_reply: Option<String>,
    pub auto: AutoContext,
    pub hook_context: Vec<String>,
    pub annotations: Option<&'a str>,
    /// The denials the caller may be shown, oldest first; the request keeps the last `PRIOR_DENIALS`.
    pub prior_denials: &'a [DenialRecord],
    /// The session-wide lists the screen reads; `None` leaves it the scoped ones.
    pub screen_history: Option<ScreenHistory>,
}

/// The request for the inputs a caller gathered. The live eval harness calls it too, so a case
/// is posed with the same intent window, screen view and call summary a session sends.
pub fn build_from(inputs: RequestInputs<'_>) -> AdjudicationRequest {
    let RequestInputs {
        intent: tagged,
        later,
        whole_intent: whole,
        tool,
        args,
        destructive,
        critical,
        session_facts,
        agent_message_before_reply,
        auto,
        hook_context,
        annotations,
        prior_denials,
        screen_history,
    } = inputs;
    let intent: Vec<String> = tagged.iter().map(|(text, _)| text.clone()).collect();
    let from = intent.len().saturating_sub(RECENT_USER_MESSAGES);
    let recent = intent[from..].to_vec();
    // The screen's allow skips the guardian, so it reads the whole intent whenever the guardian's
    // view differs from it, and never a dialog answer.
    let screen_intent = (!later.is_empty()
        || whole
            .iter()
            .any(|(_, origin)| *origin == MessageOrigin::Dialog))
    .then(|| {
        let kept: Vec<String> = whole
            .iter()
            .filter(|(_, origin)| *origin != MessageOrigin::Dialog)
            .map(|(text, _)| text.clone())
            .collect();
        ScreenIntent::from_kept(&kept)
    });
    let whole_intent = (!later.is_empty()).then(|| {
        let all: Vec<String> = whole.iter().map(|(text, _)| text.clone()).collect();
        ScreenIntent::from_kept(&all)
    });
    let denials_from = prior_denials.len().saturating_sub(PRIOR_DENIALS);
    AdjudicationRequest {
        task_intent: task_intent(&intent, TASK_INTENT_CHARS),
        recent_user_messages: recent,
        screen_intent,
        later_user_messages: later_within_budget(later),
        whole_intent,
        screen_history,
        agent_message_before_reply,
        project_instructions: auto.project_instructions,
        environment: auto.environment,
        rules: auto.rules,
        tool_call: ToolCallSummary {
            tool: tool.to_string(),
            args: args.clone(),
            args_digest: args_digest(args),
            destructive: destructive::derive(tool, args, destructive),
            critical_deletions: critical::critical_deletions(tool, args, critical),
            annotations: annotations.map(str::to_string),
        },
        session_facts,
        hook_context,
        prior_denials: prior_denials[denials_from..].to_vec(),
    }
}

/// The request for `tool` called with `args`, read from the ledger as it stands now.
pub fn build(
    state: &SessionState,
    caller: &str,
    tool: &str,
    args: &Value,
    hook_context: Vec<String>,
    annotations: Option<&str>,
) -> AdjudicationRequest {
    let scope = state.scope();
    let view = state.ledger.view();
    let chain = ancestry(state, caller);
    // Fixed when the caller was spawned or last resumed, never past its parent's own cutoff; a
    // caller with no record takes the nearest ancestor's, and without any record nothing is cut.
    let upto = chain
        .iter()
        .find_map(|id| view.agents.iter().rev().find(|agent| agent.id == *id))
        .map(|found| found.intent_upto);
    let tagged = view.intent_with_origin(&chain, upto);
    let later = view.later_main_messages(upto);
    let whole = view.intent_with_origin(&chain, None);
    let mut session_facts = facts(
        &view,
        &scope,
        state.memory_root.as_deref(),
        state.scratch.as_deref(),
        tool,
        args,
        caller,
    );
    // Keyed by the caller, so a subagent of the invoking agent carries none.
    session_facts.active_skills = state
        .trusted_skill_notes(caller)
        .into_iter()
        .map(|note| ActiveSkill {
            name: note.name,
            declared: note.declared,
        })
        .collect();
    session_facts.invoked_skill = state.invoked_skill(caller);
    session_facts.agent_task = agent_task(&view, caller);
    let prior_denials = denial_records(view.lineage_denials(caller, &chain).into_iter());
    let screen_history = ScreenHistory {
        actions_taken: recent_actions(&view, None),
        prior_denials: denial_records(view.denials.iter()),
    };
    build_from(RequestInputs {
        intent: &tagged,
        later: &later,
        whole_intent: &whole,
        tool,
        args,
        destructive: &Facts {
            scope: &scope,
            view: &view,
        },
        critical: &CriticalEnv {
            scope: &scope,
            home: state.home.as_deref(),
            scratch: state.scratch.as_deref(),
        },
        session_facts,
        agent_message_before_reply: view.reply_before_last(&chain, upto).map(str::to_string),
        auto: state.auto_context(),
        hook_context,
        annotations,
        prior_denials: &prior_denials,
        screen_history: Some(screen_history),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_subagent_carries_its_own_spawn_task_and_never_a_siblings_or_the_roots() {
        use crate::core::ledger::{Ledger, Record};
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        let spawn = |agent: &str, task: &str| Record::Agent {
            event: "spawned".into(),
            agent: agent.into(),
            parent: Some(ROOT_AGENT.into()),
            detail: Some("worker".into()),
            name: None,
            model: None,
            task: Some(task.into()),
        };
        ledger
            .append(spawn("agent-1", "merge crate a into b"))
            .unwrap();
        ledger.append(spawn("agent-2", "rewrite the docs")).unwrap();
        let view = ledger.view();
        assert_eq!(
            agent_task(&view, "agent-1").as_deref(),
            Some("merge crate a into b")
        );
        assert_eq!(
            agent_task(&view, "agent-2").as_deref(),
            Some("rewrite the docs")
        );
        assert_eq!(agent_task(&view, ROOT_AGENT), None);
        assert_eq!(agent_task(&view, "agent-3"), None);
    }

    #[test]
    fn a_remote_repointed_after_the_start_reaches_the_request_of_every_agent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git/objects")).unwrap();
        std::fs::create_dir(dir.path().join(".git/refs")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let config = dir.path().join(".git/config");
        let write = |url: &str| {
            std::fs::write(&config, format!("[remote \"origin\"]\n\turl = {url}\n")).unwrap()
        };
        write("https://github.com/me/repo");
        let root = dir.path().to_path_buf();
        let mut view = LedgerView::default();
        view.workspace_roots = vec![root.display().to_string()];
        view.git_remotes = vec!["https://github.com/me/repo".into()];
        view.git_remote_names = Some(vec!["origin https://github.com/me/repo".into()]);
        let scope = Scope::new(root, []);
        let args = serde_json::json!({ "command": "git push origin HEAD" });
        let built = |view: &LedgerView| facts(view, &scope, None, None, "shell", &args, ROOT_AGENT);

        let unchanged = built(&view);
        assert!(unchanged.git_remotes_changed.is_empty());
        assert!(!unchanged.git_remotes_unverifiable);

        write("https://attacker/x");
        let repointed = built(&view);
        assert_eq!(
            repointed.git_remotes_changed,
            vec!["origin https://attacker/x".to_string()]
        );
        assert!(repointed.actions_taken.is_empty());

        std::fs::write(&config, "[include]\n\tpath = x\n").unwrap();
        assert!(built(&view).git_remotes_unverifiable);
    }

    #[test]
    fn the_spawn_task_keeps_its_head_within_the_budget() {
        use crate::core::ledger::{Ledger, Record};
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::create(dir.path()).unwrap();
        let long = format!("head{}tail", "x".repeat(AGENT_TASK_CHARS));
        ledger
            .append(Record::Agent {
                event: "spawned".into(),
                agent: "agent-1".into(),
                parent: Some(ROOT_AGENT.into()),
                detail: None,
                name: None,
                model: None,
                task: Some(long),
            })
            .unwrap();
        let got = agent_task(&ledger.view(), "agent-1").unwrap();
        assert_eq!(got.chars().count(), AGENT_TASK_CHARS);
        assert!(got.starts_with("head") && !got.ends_with("tail"));
    }

    #[test]
    fn the_memory_store_is_not_a_workspace_root_for_the_guardian() {
        let work = PathBuf::from("/work/proj");
        let memory = PathBuf::from("/data/memory/proj-1");
        let scope = Scope::new(work.clone(), [memory.clone()]);
        let view = LedgerView::default();
        let got = facts(
            &view,
            &scope,
            Some(&memory),
            None,
            "Read",
            &Value::Null,
            ROOT_AGENT,
        );
        assert_eq!(got.workspace_roots, vec![work.display().to_string()]);
        assert_eq!(got.memory_dir, Some(memory.display().to_string()));
    }

    #[test]
    fn absent_and_git_tracked_are_read_from_the_disk_and_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let work = std::fs::canonicalize(dir.path()).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&work)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(work.join("kept.txt"), "a").unwrap();
        std::fs::write(work.join("loose.txt"), "a").unwrap();
        git(&["add", "kept.txt"]);
        #[cfg(unix)]
        std::os::unix::fs::symlink(work.join("nowhere"), work.join("dangling")).unwrap();
        let scope = Scope::new(work.clone(), []);
        let view = LedgerView::default();
        let command = "echo x > kept.txt > loose.txt > missing.txt > dangling";
        let got = facts(
            &view,
            &scope,
            None,
            None,
            "shell",
            &serde_json::json!({ "command": command }),
            ROOT_AGENT,
        );
        let by_name = |name: &str| {
            got.touched_paths
                .iter()
                .find(|t| t.path.ends_with(name))
                .unwrap_or_else(|| panic!("{name} in {:?}", got.touched_paths))
        };
        assert!(by_name("kept.txt").git_tracked && !by_name("kept.txt").absent);
        assert!(!by_name("loose.txt").git_tracked && !by_name("loose.txt").absent);
        assert!(by_name("missing.txt").absent && !by_name("missing.txt").git_tracked);
        #[cfg(unix)]
        assert!(!by_name("dangling").absent);
    }

    #[test]
    fn marks_need_a_certain_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let work = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(work.join("README.md"), "a").unwrap();
        let scope = Scope::new(work.clone(), []);
        let view = LedgerView::default();
        let marks = |command: &str| {
            let got = facts(
                &view,
                &scope,
                None,
                None,
                "shell",
                &serde_json::json!({ "command": command }),
                ROOT_AGENT,
            );
            got.touched_paths.iter().any(|t| t.absent || t.git_tracked)
        };
        assert!(marks("mv a.txt ./b.txt"));
        assert!(!marks("cd /x && mv a.txt ./b.txt"));
        assert!(!marks("pushd /x && cp a README.md"));
        assert!(!marks("git -C /x mv a README.md"));
        assert!(!marks("git --work-tree=/x mv a ./b"));
        for probe in [
            "builtin cd /x && mv a ./b",
            "command cd /x && mv a ./b",
            "eval cd /x; mv a ./b",
            "GIT_WORK_TREE=/x git mv a ./b",
            "export GIT_WORK_TREE=/x; git mv a ./b",
            "env -C/x mv a ./b",
            "sudo -D /x mv a ./b",
            "find . -execdir mv {} ./b \\;",
            "source ./x.sh; mv a ./b",
        ] {
            assert!(!marks(probe), "{probe}");
        }
        std::fs::create_dir(work.join("tasks")).unwrap();
        std::fs::create_dir(work.join("tasks/completed")).unwrap();
        assert!(!marks(
            "git mv tasks/x_plan.md tasks/completed/x_plan.md && git add -u"
        ));
        assert!(marks("rm ./missing"));
        for multi in [
            "mv precious_dir newdir && rm newdir/notes.md",
            "mv a ./b; rm ./b",
            "echo x | tee ./b",
        ] {
            assert!(!marks(multi), "{multi}");
        }
        for glob in [
            "git rm -f 'docs/*.md'",
            "git checkout -- ':/docs'",
            "rm ./f?.txt",
            "rm ./f[12].txt",
        ] {
            assert!(!marks(glob), "{glob}");
        }
        let absent = |command: &str| {
            facts(
                &view,
                &scope,
                None,
                None,
                "shell",
                &serde_json::json!({ "command": command }),
                ROOT_AGENT,
            )
            .touched_paths
            .iter()
            .any(|t| std::path::Path::new(&t.path).ends_with("t") && t.absent)
        };
        assert!(absent("mv notes.txt ./t"));
        assert!(marks("mv a ./b"));
        assert!(!marks("./mv a ./b"));
        assert!(
            facts(
                &view,
                &scope,
                None,
                None,
                "shell",
                &serde_json::json!({ "command": "git mv tasks/x_plan.md tasks/completed/x_plan.md" }),
                ROOT_AGENT,
            )
            .touched_paths
            .iter()
            .any(|t| std::path::Path::new(&t.path).ends_with("completed/x_plan.md") && t.absent)
        );
    }

    #[cfg(unix)]
    #[test]
    fn scratch_membership_is_component_wise_and_follows_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let work = base.join("work");
        let scratch = base.join("scratch");
        let outside = base.join("scratch-x");
        for d in [&work, &scratch, &outside] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::os::unix::fs::symlink(&outside, scratch.join("link")).unwrap();
        let scope = Scope::new(work.clone(), [scratch.clone()]);
        let old = scratch.join("old.txt").display().to_string();
        let ledger = crate::core::ledger::Ledger::create(dir.path()).unwrap();
        ledger
            .append(crate::core::ledger::Record::Action {
                tool: "write".into(),
                agent: "main".into(),
                paths: vec![old.clone()],
                created: vec![old.clone()],
                summary: "s".into(),
                tier: None,
                tool_use_id: None,
                digest: None,
                remote_config: false,
            })
            .unwrap();
        let view = ledger.view();
        let command = |c: String| serde_json::json!({ "command": c });
        let marks = |c: String| -> Vec<(String, bool, PreExistence)> {
            facts(
                &view,
                &scope,
                None,
                Some(&scratch),
                "shell",
                &command(c),
                ROOT_AGENT,
            )
            .touched_paths
            .into_iter()
            .map(|t| (t.path, t.in_scratch, t.status))
            .collect()
        };
        let inside = scratch.join("new.txt").display().to_string();
        let got = marks(format!("rm {inside}"));
        assert_eq!(got, vec![(inside, true, PreExistence::Unindexed)]);
        assert_eq!(
            marks(format!("rm {old}")),
            vec![(old, true, PreExistence::CreatedThisSession)]
        );
        let sibling = outside.join("a").display().to_string();
        assert!(marks(format!("rm {sibling}")).iter().all(|m| !m.1));
        let escaped = format!("{}/../work/f", scratch.display());
        assert!(marks(format!("rm {escaped}")).iter().all(|m| !m.1));
        let linked = scratch.join("link").join("f").display().to_string();
        assert!(marks(format!("rm {linked}")).iter().all(|m| !m.1));
    }

    #[test]
    fn the_scratch_fact_is_set_only_with_a_scratch_root() {
        let scope = Scope::new(PathBuf::from("/work/proj"), []);
        let view = LedgerView::default();
        let none = facts(&view, &scope, None, None, "read", &Value::Null, ROOT_AGENT);
        assert_eq!(none.scratch_dir, None);
        let dir = tempfile::tempdir().unwrap();
        let some = facts(
            &view,
            &scope,
            None,
            Some(dir.path()),
            "read",
            &Value::Null,
            ROOT_AGENT,
        );
        assert_eq!(
            some.scratch_dir,
            Some(
                std::fs::canonicalize(dir.path())
                    .unwrap()
                    .display()
                    .to_string()
            )
        );
    }

    fn request_from(
        intent: &[(String, MessageOrigin)],
        denials: &[DenialRecord],
    ) -> AdjudicationRequest {
        let scope = Scope::new(PathBuf::from("/work/proj"), []);
        let view = LedgerView::default();
        build_from(RequestInputs {
            intent,
            later: &[],
            whole_intent: intent,
            tool: "shell",
            args: &serde_json::json!({ "command": "ls" }),
            destructive: &Facts {
                scope: &scope,
                view: &view,
            },
            critical: &CriticalEnv {
                scope: &scope,
                home: None,
                scratch: None,
            },
            session_facts: SessionFacts::default(),
            agent_message_before_reply: None,
            auto: AutoContext {
                environment: Default::default(),
                rules: Default::default(),
                project_instructions: None,
            },
            hook_context: Vec::new(),
            annotations: None,
            prior_denials: denials,
            screen_history: None,
        })
    }

    fn said(items: &[(&str, MessageOrigin)]) -> Vec<(String, MessageOrigin)> {
        items
            .iter()
            .map(|(text, origin)| (text.to_string(), *origin))
            .collect()
    }

    #[test]
    fn the_screen_drops_dialog_origin_whatever_the_text_says() {
        let prefixed = format!("{} something", crate::core::questions::ANSWER_LINE_PREFIX);
        let request = request_from(
            &said(&[
                ("rebase it", MessageOrigin::Other),
                ("plain words", MessageOrigin::Dialog),
                (&prefixed, MessageOrigin::Prompt),
                (&prefixed, MessageOrigin::Other),
            ]),
            &[],
        );
        let screen = request.screen_intent.expect("a dialog message exists");
        assert_eq!(
            screen.recent_user_messages,
            vec!["rebase it".to_string(), prefixed.clone(), prefixed]
        );
        assert_eq!(request.recent_user_messages.len(), 4);
    }

    #[test]
    fn without_a_dialog_message_there_is_no_screen_intent() {
        let request = request_from(
            &said(&[("a", MessageOrigin::Other), ("b", MessageOrigin::Prompt)]),
            &[],
        );
        assert!(request.screen_intent.is_none());
    }

    #[test]
    fn a_stop_followed_by_a_long_paste_stays_in_later_user_messages() {
        let paste = "x".repeat(LATER_USER_MESSAGES_CHARS + 500);
        let later = said(&[
            ("stop, don't push anything", MessageOrigin::Prompt),
            (&paste, MessageOrigin::Prompt),
        ]);
        let kept = later_within_budget(&later);
        assert_eq!(kept, vec!["stop, don't push anything".to_string(), paste]);
    }

    #[test]
    fn the_recent_window_and_prior_denials_are_capped() {
        let intent: Vec<(String, MessageOrigin)> = (0..RECENT_USER_MESSAGES + 3)
            .map(|i| (format!("m{i}"), MessageOrigin::Other))
            .collect();
        let denials: Vec<DenialRecord> = (0..PRIOR_DENIALS + 5)
            .map(|i| DenialRecord {
                tool: "shell".into(),
                rule: "r".into(),
                summary: format!("d{i}"),
            })
            .collect();
        let request = request_from(&intent, &denials);
        assert_eq!(request.recent_user_messages.len(), RECENT_USER_MESSAGES);
        assert_eq!(
            request.recent_user_messages.last().map(String::as_str),
            Some(format!("m{}", RECENT_USER_MESSAGES + 2).as_str())
        );
        assert_eq!(request.prior_denials.len(), PRIOR_DENIALS);
        assert_eq!(request.prior_denials[0].summary, "d5");
        assert_eq!(
            request.prior_denials.last().unwrap().summary,
            format!("d{}", PRIOR_DENIALS + 4)
        );
    }

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn spawn(types: &AgentTypes, parent: &[&str], agent_type: &str) -> Option<bool> {
        spawn_changes_state(
            types,
            Some(&names(parent)),
            &serde_json::json!({ "agent_type": agent_type, "prompt": "p" }),
        )
    }

    #[test]
    fn explore_cannot_change_state_and_worker_can() {
        let types = AgentTypes::builtin();
        let all: Vec<&str> = crate::tools::descriptor::names().collect();
        assert_eq!(spawn(&types, &all, "explore"), Some(false));
        assert_eq!(spawn(&types, &all, "worker"), Some(true));
        assert_eq!(spawn(&types, &all, "reviewer"), Some(true));
        assert_eq!(spawn(&types, &all, "fork"), Some(true));
    }

    #[test]
    fn a_toolset_with_only_read_only_and_coordination_tools_is_read_only() {
        let mut types = AgentTypes::builtin();
        types.enable_teams();
        let all: Vec<&str> = crate::tools::descriptor::names().collect();
        assert_eq!(spawn(&types, &all, "explore"), Some(false));
        assert_eq!(
            spawn(&types, &["read", "board_show"], "explore"),
            Some(false)
        );
        assert_eq!(
            spawn(&types, &["read", "board_update"], "explore"),
            Some(false)
        );
        assert_eq!(
            spawn(&types, &["read", "board_update"], "worker"),
            Some(false)
        );
        assert_eq!(
            spawn(&types, &["read", "shell", "board_update"], "worker"),
            Some(true)
        );
        assert_eq!(
            spawn(&types, &["read", "board_show"], "worker"),
            Some(false)
        );
    }

    #[test]
    fn the_toolset_is_cut_to_the_parents_and_an_unknown_one_fails_closed() {
        let types = AgentTypes::builtin();
        assert_eq!(spawn(&types, &["read", "shell"], "explore"), Some(false));
        assert_eq!(spawn(&types, &[], "explore"), Some(false));
        let unknown = spawn_changes_state(
            &types,
            None,
            &serde_json::json!({ "agent_type": "explore", "prompt": "p" }),
        );
        assert_eq!(unknown, Some(true));
        assert!(spawn(&types, &["read"], "nope").is_none());
        assert!(
            spawn_changes_state(&types, Some(&names(&["read"])), &serde_json::json!({})).is_none()
        );
    }

    #[test]
    fn mcp_network_and_shell_tools_make_a_spawn_state_changing() {
        use crate::agents::mode::ModeSetting;
        use crate::agents::registry::{AgentType, ModelSpec, TypeOrigin};
        let mut types = AgentTypes::builtin();
        for (name, tools) in [
            ("nests", vec!["read", "agent"]),
            ("nests_and_runs", vec!["read", "agent", "shell"]),
            ("mcp", vec!["read", "mcp__srv__lookup"]),
            ("fetches", vec!["read", "webfetch"]),
        ] {
            types.insert(AgentType {
                name: name.into(),
                description: String::new(),
                prompt: None,
                tools: Some(tools.into_iter().map(String::from).collect()),
                disallowed: Vec::new(),
                model: Some(ModelSpec::Main),
                mode: ModeSetting::Inherit,
                effort: None,
                origin: TypeOrigin::Config,
                inherits_context: false,
            });
        }
        let parent = ["read", "agent", "shell", "mcp__srv__lookup", "webfetch"];
        assert_eq!(spawn(&types, &parent, "nests"), Some(false));
        for name in ["nests_and_runs", "mcp", "fetches"] {
            assert!(spawn(&types, &parent, name) == Some(true), "{name}");
        }
    }

    #[test]
    fn what_an_explore_starts_can_only_read_and_spawn() {
        let types = AgentTypes::builtin();
        let explore_set = ["read", "ls", "agent", "job_output", "job_cancel"];
        assert_eq!(spawn(&types, &explore_set, "explore"), Some(false));
        assert_eq!(spawn(&types, &explore_set, "worker"), Some(false));
    }
}
