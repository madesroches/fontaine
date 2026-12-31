//! The built-in tool registry and the file-tool wrappers, each tool wrapped in the gate. File
//! tools are rig's own, configured rather than forked: one confined instance per workspace root.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rig_core::completion::ToolAnnotations;
use rig_core::tool::{DynamicTool, Tool, ToolContext, ToolExecutionError, args_schema};
pub use rig_tools::Seen;
use rig_tools::workspace::{Local, Root};
use rig_tools::{Edit, List, MAX_FILES, MAX_MATCHES, OutputLimit, Read, Search, SearchArgs, Write};
use serde::Deserialize;
use serde_json::json;

use crate::tools::email::{EmailConfig, SendEmail};
use crate::tools::guarded::{Guard, GuardedTool};
use crate::tools::jobs::cut::ShellSpill;
use crate::tools::jobs::tools::{JobCancelTool, JobOutputTool, MonitorTool};
use crate::tools::jobs::{AgentKills, AgentWaits, Jobs, WaitWake};
use crate::tools::mcp::McpResourceQueries;
use crate::tools::mcp::output::OutputLimits;
pub use crate::tools::mcp::resources::{
    ListMcpResources, ListMcpResourcesArgs, ReadMcpResource, ReadMcpResourceArgs,
};
use crate::tools::notebook::{NOTEBOOK_STEER, NotebookEdit, ReadView};
use crate::tools::risk::{RiskClass, ToolSource, registered_risk};
use crate::tools::scope::{Scope, glob_target};
use crate::tools::search::{GrepArgs, LsArgs, footprint, run_grep, run_ls};
use crate::tools::shell_cwd::ShellCwd;
pub use crate::tools::shell_tool::{
    GitFastPathRunner, PowerShellTool, ShellCall, ShellSettings, ShellTool, Tracking,
    powershell_for, shell_for,
};
use crate::tools::tls::LoadedNetwork;
use crate::tools::webfetch::{Webfetch, WebfetchConfig};
use crate::tools::websearch::{SearxngChild, Websearch, WebsearchConfig};

/// The directory listing tool; the model sees it as `ls`.
#[derive(Clone, Debug)]
pub struct Ls {
    pub list: List,
    /// Whether `shell` is registered; the description names `powershell` when it is not.
    pub posix_shell: bool,
}

impl Tool for Ls {
    const NAME: &'static str = "ls";
    type Args = LsArgs;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        format!(
            "List the files under a directory, sorted, one path per line below it. Skips files \
             ignored by git and, unless `hidden` is set or the glob names one, hidden files. With \
             `depth`, directories below that depth are listed once as `dir/`. `ignore` takes globs \
             of files and directories to leave out: `node_modules` names one at any depth, \
             `src/gen` a path below the listed directory. Use it to see what a directory holds, \
             not {}.",
            if self.posix_shell {
                "`ls` or `find` in `shell`"
            } else {
                "`Get-ChildItem` in `powershell`"
            }
        )
    }

    fn parameters(&self) -> serde_json::Value {
        args_schema::<LsArgs>()
    }

    fn annotations(&self) -> ToolAnnotations {
        self.list.annotations()
    }

    fn footprint(&self, args: &LsArgs) -> rig_core::tool::Touches {
        footprint(
            &self.list.root.workspace,
            self.list.root.base.as_deref(),
            args.path.as_deref(),
        )
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: LsArgs,
    ) -> Result<String, ToolExecutionError> {
        run_ls(&self.list, context, args).await
    }
}

/// rig's `write`, pointed away from notebooks in its description.
#[derive(Clone, Debug)]
pub struct WriteTool {
    pub write: Write,
}

impl Tool for WriteTool {
    const NAME: &'static str = Write::NAME;
    type Args = <Write as Tool>::Args;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        self.write.description() + NOTEBOOK_STEER
    }

    fn parameters(&self) -> serde_json::Value {
        self.write.parameters()
    }

    fn annotations(&self) -> ToolAnnotations {
        self.write.annotations()
    }

    fn footprint(&self, args: &Self::Args) -> rig_core::tool::Touches {
        self.write.footprint(args)
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<String, ToolExecutionError> {
        self.write.call(context, args).await
    }
}

/// rig's `edit`, pointed away from notebooks in its description.
#[derive(Clone, Debug)]
pub struct EditTool {
    pub edit: Edit,
}

impl Tool for EditTool {
    const NAME: &'static str = Edit::NAME;
    type Args = <Edit as Tool>::Args;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        self.edit.description() + NOTEBOOK_STEER
    }

    fn parameters(&self) -> serde_json::Value {
        self.edit.parameters()
    }

    fn annotations(&self) -> ToolAnnotations {
        self.edit.annotations()
    }

    fn footprint(&self, args: &Self::Args) -> rig_core::tool::Touches {
        self.edit.footprint(args)
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<String, ToolExecutionError> {
        self.edit.call(context, args).await
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobArgs {
    pub pattern: String,
    pub path: Option<String>,
}

/// Finds files by name with a glob pattern.
#[derive(Clone, Debug)]
pub struct Glob {
    pub search: Search,
    /// Whether `shell` is registered; the description names `powershell` when it is not.
    pub posix_shell: bool,
}

impl Tool for Glob {
    const NAME: &'static str = "glob";
    type Args = GlobArgs;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        format!(
            "Find files whose path matches a glob pattern such as `src/**/*.rs`. Skips files \
             ignored by git and hidden files unless the pattern names one. Returns one path per \
             line, at most {MAX_FILES}. `path` is the directory to search (default: the working \
             root). Use it to find files by name, not {}.",
            if self.posix_shell {
                "`find` in `shell`"
            } else {
                "`Get-ChildItem` in `powershell`"
            }
        )
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "The glob pattern to match, such as `**/*.rs`." },
                "path": { "type": "string", "description": "The directory to search; default the working root." },
            },
            "required": ["pattern"],
            "additionalProperties": false,
        })
    }

    fn annotations(&self) -> ToolAnnotations {
        self.search.annotations()
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: GlobArgs,
    ) -> Result<String, ToolExecutionError> {
        let (base, tail) = glob_target(args.path.as_deref(), &args.pattern);
        let search = SearchArgs {
            pattern: String::new(),
            path: Some(base),
            glob: (!tail.is_empty()).then_some(tail),
            hidden: false,
            files: true,
        };
        self.search.call(context, search).await
    }
}

/// Searches file contents with a regular expression.
#[derive(Clone, Debug)]
pub struct Grep {
    pub search: Search,
    /// Whether `shell` is registered; the description names `powershell` when it is not.
    pub posix_shell: bool,
}

impl Tool for Grep {
    const NAME: &'static str = "grep";
    type Args = GrepArgs;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        format!(
            "Search file contents with a regular expression (Rust regex syntax). Skips files \
             ignored by git and, unless `hidden` is set or the glob names one, hidden files. \
             `output_mode` is `files_with_matches` (the default: the paths of the files with a \
             match, at most {MAX_FILES}), `content` (`path:line: text`, at most {MAX_MATCHES} \
             matches; `-n` false drops the line numbers, `-A`, `-B` and `-C` add lines of \
             context) or `count` (`path:N` per file). `-i` ignores case, `type` keeps one \
             file type such as `rust` or `py`, `head_limit` caps the entries returned. An \
             empty pattern with `files_with_matches` lists every file. Use it to find code, \
             not {}.",
            if self.posix_shell {
                "`grep` or `rg` in `shell`"
            } else {
                "`Select-String` in `powershell`"
            }
        )
    }

    fn parameters(&self) -> serde_json::Value {
        args_schema::<GrepArgs>()
    }

    fn annotations(&self) -> ToolAnnotations {
        self.search.annotations()
    }

    fn footprint(&self, args: &GrepArgs) -> rig_core::tool::Touches {
        footprint(
            &self.search.root.workspace,
            self.search.root.base.as_deref(),
            args.path.as_deref(),
        )
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: GrepArgs,
    ) -> Result<String, ToolExecutionError> {
        run_grep(&self.search, context, args).await
    }
}

/// Whether a file tool refuses paths outside its base. `External` backs the unconfined fallback
/// for a target the gate has already adjudicated, so nothing there re-checks containment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confine {
    Root,
    External,
}

impl Confine {
    fn confined(self) -> bool {
        self == Confine::Root
    }
}

fn root_for(base: &Path, confine: Confine) -> Root {
    Root {
        workspace: Arc::new(Local),
        base: Some(base.to_path_buf()),
        confine: confine.confined(),
    }
}

pub fn read_for(base: &Path, seen: &Seen, confine: Confine) -> Read {
    Read {
        root: root_for(base, confine),
        seen: seen.clone(),
    }
}

pub fn write_for(base: &Path, seen: &Seen, confine: Confine) -> Write {
    Write {
        root: root_for(base, confine),
        seen: seen.clone(),
    }
}

pub fn edit_for(base: &Path, seen: &Seen, confine: Confine) -> Edit {
    Edit {
        root: root_for(base, confine),
        seen: seen.clone(),
    }
}

pub fn notebook_edit_for(base: &Path, seen: &Seen, confine: Confine) -> NotebookEdit {
    NotebookEdit {
        base: Some(base.to_path_buf()),
        confine: confine.confined(),
        seen: seen.clone(),
        ..NotebookEdit::default()
    }
}

pub fn list_for(base: &Path, confine: Confine) -> List {
    List {
        root: root_for(base, confine),
    }
}

pub fn search_for(base: &Path, confine: Confine) -> Search {
    Search {
        root: root_for(base, confine),
    }
}

pub struct BuiltinEnv {
    pub scope: Arc<Scope>,
    /// How the MCP resource tools reach the session's connected servers.
    pub mcp_resources: Arc<dyn McpResourceQueries>,
    /// The capping policy a resource result is held to, as for an MCP tool result.
    pub mcp_limits: Arc<OutputLimits>,
    /// Reports a failed spill save from the MCP resource tools, at most once per limits.
    pub mcp_warn: Arc<dyn Fn(&str) + Send + Sync>,
    /// Read-before-edit tracking shared by every `read` and `edit` instance. Passing the same
    /// one again when the registry is rebuilt keeps what the model has already read.
    pub seen: Seen,
    pub guard: Guard,
    pub shell: ShellSettings,
    pub webfetch: WebfetchConfig,
    /// Present only when a search backend is configured; with none, the tool does not exist.
    pub websearch: Option<WebsearchConfig>,
    /// Present only when `[email]` is configured and its credential resolved; with none, there is
    /// no `send_email` tool.
    pub email: Option<EmailConfig>,
    /// The SearXNG process a session launches. Passing the same one again when the registry is
    /// rebuilt keeps the instance running.
    pub searxng: Arc<SearxngChild>,
    pub network: Arc<LoadedNetwork>,
    /// The session's jobs. Passing the same one again when the registry is rebuilt keeps the
    /// running ones.
    pub jobs: Arc<Jobs>,
    /// How `job_output` waits on a subagent; with none, agent ids are refused.
    pub agent_waits: Option<Arc<dyn AgentWaits>>,
    /// How `job_cancel` stops a subagent; with none, agent ids are refused.
    pub agent_kills: Option<Arc<dyn AgentKills>>,
    /// What ends a `job_output` wait early.
    pub wait_wake: Option<Arc<dyn WaitWake>>,
    /// Each agent's shell directory. Passing the same one again when the registry is rebuilt
    /// keeps where the agents are.
    pub shell_cwd: ShellCwd,
    /// The session scratch directory, where a call's final directory is written. With none,
    /// the shell directory never moves.
    pub scratch: Option<PathBuf>,
    /// The gix-based runner for supported read-only git commands. With none, the shell tool
    /// falls back to normal shell execution for all git invocations.
    pub git_fast_path_runner: Option<GitFastPathRunner>,
    /// Where `shell`, `powershell` and `job_output` save output they cut; with none it is only
    /// cut.
    pub shell_spill: Option<Arc<ShellSpill>>,
}

pub struct Registered {
    pub name: &'static str,
    pub risk: RiskClass,
    pub source: ToolSource,
    pub tool: DynamicTool,
}

/// The risk class a built-in is registered with. A built-in missing from the table is the
/// riskiest class, so a forgotten entry can only make a tool stricter.
fn risk_of(name: &str) -> RiskClass {
    registered_risk(name).unwrap_or(RiskClass::Arbitrary)
}

fn register<T: Tool + 'static>(guarded: GuardedTool<T>) -> Registered {
    Registered {
        name: T::NAME,
        risk: guarded.risk(),
        source: ToolSource::Builtin,
        tool: guarded.into_dynamic(),
    }
}

/// Every built-in tool, wrapped. One `Seen` is shared by all `read` and `edit` instances so
/// read-before-edit tracking holds whichever root serves a call.
pub fn build(env: &BuiltinEnv) -> Result<Vec<Registered>, BuildError> {
    let scope = &env.scope;
    let guard = &env.guard;
    let seen = env.seen.clone();
    let tracking = Tracking {
        cwd: env.shell_cwd.clone(),
        scope: env.scope.clone(),
        scratch: env.scratch.clone(),
    };
    let posix_shell = env.shell.posix_shell_available(cfg!(windows));
    let mut tools = vec![
        register(GuardedTool::per_root_with_fallback(
            scope.clone(),
            risk_of(Read::NAME),
            guard.clone(),
            |root| ReadView {
                read: read_for(root, &seen, Confine::Root),
                posix_shell,
            },
            |primary| ReadView {
                read: read_for(primary, &seen, Confine::External),
                posix_shell,
            },
        )),
        register(GuardedTool::per_root_with_fallback(
            scope.clone(),
            risk_of(Ls::NAME),
            guard.clone(),
            |root| Ls {
                list: list_for(root, Confine::Root),
                posix_shell,
            },
            |primary| Ls {
                list: list_for(primary, Confine::External),
                posix_shell,
            },
        )),
        register(GuardedTool::per_root_with_fallback(
            scope.clone(),
            risk_of(Glob::NAME),
            guard.clone(),
            |root| Glob {
                search: search_for(root, Confine::Root),
                posix_shell,
            },
            |primary| Glob {
                search: search_for(primary, Confine::External),
                posix_shell,
            },
        )),
        register(GuardedTool::per_root_with_fallback(
            scope.clone(),
            risk_of(Grep::NAME),
            guard.clone(),
            |root| Grep {
                search: search_for(root, Confine::Root),
                posix_shell,
            },
            |primary| Grep {
                search: search_for(primary, Confine::External),
                posix_shell,
            },
        )),
        register(GuardedTool::per_root_with_write_fallback(
            scope.clone(),
            risk_of(Write::NAME),
            guard.clone(),
            |root| WriteTool {
                write: write_for(root, &seen, Confine::Root),
            },
            |primary| WriteTool {
                write: write_for(primary, &seen, Confine::External),
            },
        )),
        register(GuardedTool::per_root_with_write_fallback(
            scope.clone(),
            risk_of(Edit::NAME),
            guard.clone(),
            |root| EditTool {
                edit: edit_for(root, &seen, Confine::Root),
            },
            |primary| EditTool {
                edit: edit_for(primary, &seen, Confine::External),
            },
        )),
        register(GuardedTool::per_root_with_write_fallback(
            scope.clone(),
            risk_of(NotebookEdit::NAME),
            guard.clone(),
            |root| notebook_edit_for(root, &seen, Confine::Root),
            |primary| notebook_edit_for(primary, &seen, Confine::External),
        )),
    ];
    if posix_shell {
        tools.push(register(
            GuardedTool::per_root(
                scope.clone(),
                risk_of(ShellTool::NAME),
                guard.clone(),
                |root| {
                    let mut tool = shell_for(root, &env.shell, env.scope.clone());
                    tool.jobs = Some(env.jobs.clone());
                    tool.track = Some(tracking.clone());
                    tool.git_fast_path_runner = env.git_fast_path_runner.clone();
                    tool.spill = env.shell_spill.clone();
                    tool
                },
            )
            .with_pre_gate(tracking.start_in()),
        ));
    }
    tools.extend([
        register(GuardedTool::single(
            JobOutputTool {
                jobs: env.jobs.clone(),
                limit: OutputLimit::default(),
                spill: env.shell_spill.clone(),
                agents: env.agent_waits.clone(),
                wake: env.wait_wake.clone(),
                posix_shell,
            },
            risk_of(JobOutputTool::NAME),
            guard.clone(),
        )),
        register(GuardedTool::single(
            JobCancelTool {
                jobs: env.jobs.clone(),
                limit: OutputLimit::default(),
                spill: env.shell_spill.clone(),
                agents: env.agent_kills.clone(),
                posix_shell,
            },
            risk_of(JobCancelTool::NAME),
            guard.clone(),
        )),
    ]);
    if posix_shell {
        tools.push(register(GuardedTool::single(
            MonitorTool {
                shell: {
                    let mut tool = shell_for(scope.primary(), &env.shell, env.scope.clone());
                    tool.jobs = Some(env.jobs.clone());
                    tool.git_fast_path_runner = env.git_fast_path_runner.clone();
                    tool
                },
            },
            risk_of(MonitorTool::NAME),
            guard.clone(),
        )));
    }
    tools.push(register(GuardedTool::single(
        Webfetch::new(env.webfetch.clone(), &env.network).map_err(|source| BuildError {
            tool: Webfetch::NAME,
            source,
        })?,
        risk_of(Webfetch::NAME),
        guard.clone(),
    )));
    tools.push(register(GuardedTool::single(
        ListMcpResources {
            queries: env.mcp_resources.clone(),
            limits: env.mcp_limits.clone(),
            warn: env.mcp_warn.clone(),
        },
        risk_of(ListMcpResources::NAME),
        guard.clone(),
    )));
    tools.push(register(GuardedTool::single(
        ReadMcpResource {
            queries: env.mcp_resources.clone(),
            limits: env.mcp_limits.clone(),
            warn: env.mcp_warn.clone(),
        },
        risk_of(ReadMcpResource::NAME),
        guard.clone(),
    )));
    if let Some(interpreter) = &env.shell.powershell {
        tools.push(register(
            GuardedTool::per_root(
                scope.clone(),
                risk_of(PowerShellTool::NAME),
                guard.clone(),
                |root| PowerShellTool {
                    jobs: Some(env.jobs.clone()),
                    track: Some(tracking.clone()),
                    spill: env.shell_spill.clone(),
                    ..powershell_for(root, &env.shell, interpreter)
                },
            )
            .with_pre_gate(tracking.start_in()),
        ));
    }
    if let Some(config) = &env.websearch {
        let tool = Websearch::new(config.clone(), &env.network, env.searxng.clone()).map_err(
            |source| BuildError {
                tool: Websearch::NAME,
                source,
            },
        )?;
        tools.push(register(GuardedTool::single(
            tool,
            risk_of(Websearch::NAME),
            guard.clone(),
        )));
    }
    if let Some(config) = &env.email {
        tools.push(register(GuardedTool::single(
            SendEmail::new(config.clone()),
            risk_of(SendEmail::NAME),
            guard.clone(),
        )));
    }
    Ok(tools)
}

/// A built-in whose HTTP client could not be built.
#[derive(Debug)]
pub struct BuildError {
    pub tool: &'static str,
    pub source: reqwest::Error,
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cannot set up the {} tool", self.tool)
    }
}

impl std::error::Error for BuildError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}
