//! The agent of a session: the wrapped tool registry, the permission pipeline, the model and
//! its memory, assembled the same way for the headless surface and the TUI. `/add-dir` rebuilds
//! the registry and the agent through the same path between turns.

#![deny(clippy::too_many_lines)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};

use crate::agents::registry::{AgentType, AgentTypes};
use crate::agents::spawn;
use crate::guardian::Profile;
use crate::tools::builtins::Seen;
use crate::tools::command_shell::CommandShell;
use crate::tools::error_chain::chain;
use crate::tools::gate::{CallView, ROOT_AGENT};
use crate::tools::git_bash::GitBash;
use crate::tools::jobs::Jobs;
use crate::tools::kills::KillSwitches;
use crate::tools::lock::{read, write_recovering};
use crate::tools::lsp::LspServers;
use crate::tools::powershell::PowerShellSettings;
use crate::tools::result_pipeline::ResultPipeline;
use crate::tools::risk::RiskClass;
use crate::tools::shell_cwd::ShellCwd;
use crate::tools::websearch::SearxngChild;
use rig_agent::prelude::*;
use rig_agent::tool::server::ToolServerHandle;
use rig_core::completion::ToolDefinition;
use rig_core::message::Message;
use rig_core::schemars::Schema;
use rig_core::tool::ToolOutput;
use rig_memory::{DirStore, estimate_tokens, load_async};
use serde_json::json;

use crate::core::child_runner::{CoreChildRunner, MainModel};
use crate::core::config::{Config, PermissionMode};
use crate::core::context::{self, ContextError, ContextUsage};
use crate::core::extensions::Extensions;
use crate::core::gate::SessionState;
use crate::core::instructions::{self, InstructionStage, Loaded, MemoryEntry};
use crate::core::ledger::{
    AddedRoot, FILE_INDEX_CAP, FileIndex, Record, git_push_state_of, git_remote_names_of,
    git_remotes_of, root_baseline,
};
use crate::core::memory;
use crate::core::model_roles::{RoleChains, Roles};
use crate::core::models::{AccountListing, Models, SharedSwitcher, Switcher};
use crate::core::native_search;
use crate::core::notice::Notice;
use crate::core::permissions::{Approver, HumanChannel, PermissionPipeline};
use crate::core::project_env::{self, ProjectEnvironment};
use crate::core::prompt;
use crate::core::runtime_error::RuntimeError;
use crate::core::scanner_stage::{Backend, ScannerStart};
use crate::core::schedule::{Fired, Kind, Origin, SELF_PACED_NOTE};
use crate::core::session::{CONVERSATION_LOG, ClearError, Session};
use crate::core::skills::SkillRuntime;
use crate::core::steering::Steering;
use crate::core::tools;
use crate::core::trust;
use crate::core::turn_recovery::{self, Fallback, Unsettled};
use crate::core::user_hooks::{self, CallbackHook};
use crate::core::workspace::{self, RootSource};
use crate::tools::live::Live;

mod advisor;
mod afk;
mod build;
pub(crate) mod deferred;
mod goal;
mod hooks;
mod lsp;
mod mcp;
mod mcp_supervisor;
mod messaging;
mod model_source;
mod models;
mod reload;
mod rewind;
mod setup;
mod shutdown;

pub use advisor::ReportedAdvisor;
pub(crate) use build::apply_common;
use build::{Parts, build_agent};
pub use goal::{PreparedSuggestion, SUGGESTION_BACKOFF, SuggestionInputs, should_suggest};
pub use hooks::TRANSITION_CAP;
pub use mcp::{
    HookElicitor, McpOutcome, McpResourceSummary, McpServerPlan, McpStatesReader,
    headers_helper_refusal, mcp_plan, probe_server, resolved_server, server_digest, server_spec,
};
use mcp_supervisor::McpServers;
pub use mcp_supervisor::{
    McpServerState, RECONNECT_ATTEMPTS as MCP_RECONNECT_ATTEMPTS, ReconnectTarget,
};
pub use messaging::{Delivered, MessageRefusal};
pub use model_source::{GuardianRef, SessionModels};
pub use models::{CredentialEffect, GuardianQuota, RolesEffect, Switched};
use reload::PluginState;
pub use reload::STALE_NOTE;
pub use rewind::{RewindError, RewindOutcome};
use setup::ChildDeps;
use setup::extension_runtimes as ext_runtimes;
pub use setup::{
    build_agent_types, build_agent_types_with, build_composition, build_guardian,
    build_guardian_telling,
};

pub type EnvLookup = Arc<dyn Fn(&str) -> Option<OsString> + Send + Sync>;

/// How the session began, for the ledger and the surfaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionOrigin {
    Fresh,
    /// Reopened (`resume`, `continue`) or copied (`fork`) from the session `source`.
    Continued {
        source: String,
        how: String,
        /// Whether starting the session appends the `Resumed` record. Off for a copy whose
        /// `Resumed` was written when it was forked.
        record_resume: bool,
    },
}

/// Everything a session needs that does not depend on which surface runs it.
pub struct AgentSetup {
    pub config: Config,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub models: Models,
    pub session: Session,
    /// The workspace roots, primary first, canonical.
    pub roots: Vec<PathBuf>,
    /// The session's scratch root, which is also the last of `roots`.
    pub scratch: Option<PathBuf>,
    /// The auto-memory store, also one of `roots`, when `[memory] auto` is on and it could be
    /// created.
    pub memory_root: Option<PathBuf>,
    pub mode: PermissionMode,
    /// Variables the shell tool's child processes do not inherit.
    pub scrub_env: Vec<OsString>,
    pub git_bash: Option<GitBash>,
    /// The `powershell` tool's interpreter, found on Windows; `None` leaves the tool out.
    pub powershell: Option<PowerShellSettings>,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    /// A schema the final answer must follow.
    pub json_schema: Option<Schema>,
    /// Nobody sits at the terminal: teams, the ledger's session record and bug-report drafts
    /// follow it. Who answers a prompt is `human_channel`.
    pub headless: bool,
    /// Who answers a prompt: a person, nobody (every would-prompt outcome is a denial) or a host
    /// program.
    pub human_channel: HumanChannel,
    /// Hooks a host program registered, run beside the configured ones. They can only tighten.
    pub callback_hooks: Vec<CallbackHook>,
    /// Agent types a host program defined for this session; they survive a plugin reload.
    pub session_agents: Vec<AgentType>,
    /// MCP servers that live in the host program.
    pub host_mcp: Option<HostMcp>,
    /// Tools that live in the host program, each under a name already checked and leaked once so
    /// a plugin reload registers it again without leaking another. Every call is gated as an
    /// arbitrary-risk tool.
    pub host_tools: Vec<(&'static str, Arc<dyn crate::tools::host::HostTool>)>,
    /// The builtin tools the root agent is built with; `None` is all of them. A subagent can
    /// never have a tool its parent lacks, so this bounds every agent.
    pub root_tools: Option<Vec<String>>,
    /// Keep what the user or project would add out of the model's context: instruction files,
    /// and the text hooks inject. Hooks still run and gate.
    pub bare: bool,
    /// Enter AFK mode before the agent is built, for a session asked to start in it.
    pub afk: bool,
    /// Whether this surface runs scheduled prompts when the conversation is idle, so the
    /// scheduling tools are worth registering. A run that exits after its answer leaves it off.
    pub scheduling: bool,
    pub approver: Arc<dyn Approver>,
    pub home: Option<PathBuf>,
    /// The user settings file "always allow" appends to, and `/model` and `/guardian-model`
    /// write to.
    pub user_config: Option<PathBuf>,
    /// The guardian profile that is actually in force, after the containment check.
    pub guardian_profile: Profile,
    /// What to tell the user once at startup.
    pub notices: Vec<Notice>,
    /// Warnings gathered before the session started (config roots, the screen-reader setting),
    /// shown ahead of every other notice. Surfaces that print them elsewhere leave this empty.
    pub startup_warnings: Vec<Notice>,
    /// The tool-result scanner as started, and what it has to tell the user.
    pub scanner: ScannerStart,
    /// Resolves models again for `/model` and `/guardian-model`.
    pub switcher: Option<Switcher>,
    /// The skills, agent files and output styles that were loaded.
    pub extensions: Extensions,
    /// What the installed plugins contributed at startup, which a reload is compared with.
    pub plugins: crate::core::plugins::PluginContributions,
    /// Whether project-defined executables (hooks, MCP servers, skill commands) may start. False
    /// when the user declined to trust the workspace.
    pub project_executables: bool,
    /// Whether each repository-defined MCP server needs the user's approval before it starts
    /// (the TUI); a headless run starts them without asking.
    pub confirm_project_servers: bool,
    pub origin: SessionOrigin,
    /// The process environment, for the variables MCP servers are given by name.
    pub env: EnvLookup,
    /// Whether to say that web search is unavailable. A `/resume` or `/branch` builds another
    /// runtime in the same process, so the launcher turns this off after the first.
    pub warn_no_search: bool,
    /// Whether the run has an explicit `--max-budget-usd`: it must stay measurable, so a model
    /// list skips the unpriced entries it falls through to.
    pub explicit_budget_cap: bool,
}

/// Starts publishing the session's activity, and wakes it on every change of the steering queue.
/// The remote facts a session start records, combined and per root.
#[derive(Default)]
struct StartRemotes {
    remotes: Vec<String>,
    names: Option<Vec<String>>,
    push_state: Option<Vec<String>>,
    root_baselines: Vec<AddedRoot>,
}

impl StartRemotes {
    fn read(roots: &[PathBuf]) -> Self {
        Self {
            remotes: git_remotes_of(roots),
            names: git_remote_names_of(roots),
            push_state: Some(git_push_state_of(roots)),
            root_baselines: roots.iter().map(|root| root_baseline(root)).collect(),
        }
    }
}

fn start_activity(
    state: &Arc<SessionState>,
    setup: &Setup,
    steering: &Steering,
) -> crate::core::activity::ActivityMonitor {
    steering.attach_activity(state.activity().notify());
    crate::core::activity::ActivityMonitor::spawn(
        state,
        &setup.jobs,
        steering,
        setup.lifecycle.clone(),
    )
}

/// A prompt for a turn on the root's notifications, with the claim that keeps the session active
/// until the turn runs under a scope of its own or the surface drops the prompt.
pub struct NotificationTurn {
    pub prompt: String,
    pub claim: crate::core::activity::TurnClaim,
}

/// The MCP servers of a host program driving the session, reached through `factory`.
#[derive(Clone)]
pub struct HostMcp {
    pub servers: Vec<String>,
    pub factory: Arc<dyn crate::tools::mcp::SdkTransportFactory>,
}

pub struct AgentRuntime {
    pub agent: Agent,
    prompt_pieces: prompt::PromptPieces,
    launch_instructions: Loaded,
    instruction_stage: Arc<InstructionStage>,
    pub state: Arc<SessionState>,
    pub session: Session,
    pub models: Models,
    pub config: Config,
    /// The mode the session opened in; the live mode is the state's.
    start_mode: PermissionMode,
    guardian_profile: Profile,
    notices: Vec<Notice>,
    startup_warnings: Vec<Notice>,
    /// Scanner startup notices. Kept apart from `notices` because every surface shows them in
    /// every permission mode.
    scanner_notices: Vec<Notice>,
    origin: SessionOrigin,
    /// Messages typed while a turn runs, delivered with the next tool result.
    pub steering: Steering,
    /// Publishes the session's activity and delivers `activity_changed`; see
    /// [`AgentRuntime::activity`].
    activity: crate::core::activity::ActivityMonitor,
    /// The workspace files `@` completion offers: the session-start index, rebuilt by
    /// [`AgentRuntime::refresh_files`].
    pub files: Arc<RwLock<Arc<Vec<String>>>>,
    /// The MCP resources `@` completion offers, refreshed after connect, reconnect and a
    /// `list_changed` refresh.
    pub mcp_mentions: Arc<RwLock<Arc<Vec<McpResourceSummary>>>>,
    /// Bumped by every mention rebuild, which rides every listing change, so a surface caching
    /// MCP prompt rows refreshes them only when the listings may have moved.
    pub mcp_listing_revision: Arc<AtomicU64>,
    pipeline: Arc<PermissionPipeline>,
    approver: Arc<dyn Approver>,
    seen: Seen,
    pub(crate) setup: Setup,
    tool_server: ToolServerHandle,
    results: Arc<ResultPipeline>,
    /// The session's kill switches: the child runner registers each subagent, and the tool
    /// choke point and the MCP guard cut a killed agent's in-flight calls short.
    kills: Arc<KillSwitches>,
    /// The `llm` scanner's slot, which `install_guardian` keeps on the guardian's model.
    llm_scanner: Option<Arc<RwLock<Backend>>>,
    /// The live guardian's account and quota source, which `install_guardian` keeps current
    /// because `models.guardian` goes stale after a retry or a switch.
    guardian_quota: Arc<RwLock<Option<GuardianQuota>>>,
    skills: Arc<SkillRuntime>,
    agent_types: Arc<Live<AgentTypes>>,
    extensions: Arc<Live<Extensions>>,
    main: Arc<RwLock<MainModel>>,
    runner: Arc<CoreChildRunner>,
    output_style: Option<String>,
    mcp: mcp_supervisor::McpServers,
    /// What each loaded plugin contributes and the extension files' fingerprint at the last load,
    /// which a reload and the on-disk change notice are compared with.
    plugin_state: reload::PluginState,
    /// What `model_listings` has fetched this session.
    listings: Vec<AccountListing>,
    /// Whether the agent was built with the provider's search tool.
    native_search: bool,
    /// Whether the built prompt carries the AFK guidance.
    prompt_afk: bool,
    /// The `@<uri>` resource section the built prompt carries, if any.
    prompt_mcp: Option<String>,
    /// What the final exit has already done, so each half runs once however often it is asked.
    final_shutdown: shutdown::Progress,
}

/// The shell hooks and the status line run in: `sh` off Windows, Git Bash when found, else
/// PowerShell. Startup refuses to run on Windows with neither, so a session never gets here
/// without one.
pub(crate) fn command_shell(
    git_bash: &Option<GitBash>,
    powershell: &Option<PowerShellSettings>,
) -> CommandShell {
    CommandShell::select(cfg!(windows), git_bash.clone(), powershell.clone())
        .expect("startup requires Git Bash or PowerShell on Windows")
}

/// Whether the POSIX `shell` tool is registered: always off Windows, with Git Bash on it.
pub(crate) fn posix_shell(git_bash: &Option<GitBash>) -> bool {
    crate::tools::git_bash::posix_shell_available(cfg!(windows), git_bash.as_ref())
}

/// The parts of the setup a rebuild needs again.
pub(crate) struct Setup {
    /// The global `[network]` settings, loaded once; accounts resolve theirs on demand.
    network: Arc<crate::tools::tls::LoadedNetwork>,
    config_dir: PathBuf,
    home: Option<PathBuf>,
    data_dir: PathBuf,
    pub(crate) scrub_env: Vec<OsString>,
    pub(crate) git_bash: Option<GitBash>,
    pub(crate) powershell: Option<PowerShellSettings>,
    system_prompt: Option<String>,
    append_system_prompt: Option<String>,
    json_schema: Option<Schema>,
    user_config: Option<PathBuf>,
    switcher: Option<SharedSwitcher>,
    /// The session's model roles and their shared chains. The switcher's own when there is one.
    pub(crate) roles: Arc<Roles>,
    pub(crate) role_chains: Arc<RoleChains>,
    pub(crate) explicit_budget_cap: bool,
    /// `[model] max_output_tokens`, the cap on every subagent turn's output.
    pub(crate) max_output_tokens: Option<u32>,
    project_executables: bool,
    confirm_project_servers: bool,
    scheduling: bool,
    /// Nothing can be asked, so nothing is queued for the user either.
    headless: bool,
    /// Who answers a prompt, which decides whether a dialog leaves the session waiting.
    human: HumanChannel,
    /// The agent types a host program defined, which every rebuild of the types includes.
    session_agents: Vec<AgentType>,
    host_mcp: Option<HostMcp>,
    host_tools: Vec<(&'static str, Arc<dyn crate::tools::host::HostTool>)>,
    root_tools: Option<Vec<String>>,
    pub(crate) bare: bool,
    /// Whether the one warning about dropped hook context has been sent.
    pub(crate) bare_hook_warned: std::sync::atomic::AtomicBool,
    env: EnvLookup,
    /// The SearXNG process `[websearch] command` starts, created once so a registry rebuild
    /// reuses it. Dropping the runtime stops it.
    searxng: Arc<SearxngChild>,
    /// The session's background jobs, created once so a registry rebuild keeps the running
    /// ones. Dropping the runtime terminates them.
    pub(crate) jobs: Arc<Jobs>,
    /// Where `shell` saves output it cut, created once so its budget and warning outlive a
    /// registry rebuild.
    pub(crate) shell_spill: Option<Arc<crate::tools::jobs::cut::ShellSpill>>,
    /// Where each agent's shell calls start, created once so a registry rebuild keeps them.
    pub(crate) shell_cwd: ShellCwd,
    /// The language servers, created once so a registry rebuild keeps the running ones. They
    /// end with `/clear`, `/rewind` and the runtime.
    pub(crate) lsp: Arc<LspServers>,
    /// The session store, which every subagent's conversation persists into under its own log.
    store: DirStore,
    /// The user's hooks for the events the runtime fires itself.
    pub(crate) lifecycle: user_hooks::LifecycleHooks,
    /// What a hook handler needs, kept so a reload can build the plugin hooks again.
    pub(crate) hook_deps: user_hooks::HookDeps,
    /// The hooks plugins bring, which a reload swaps.
    pub(crate) plugin_hooks: user_hooks::LivePlugins,
    /// The frozen `elicitation` hooks, consulted before any dialog.
    pub(crate) elicitation_hooks: Vec<Arc<dyn crate::core::permissions::ElicitationHook>>,
}

/// One line when the main model has no way to search: no provider search for its account, no
/// configured backend and no container runtime for the default one.
fn warn_if_no_search(setup: &AgentSetup) {
    if setup.warn_no_search
        && native_search::toolset_allows(setup.root_tools.as_deref())
        && !native_search::provider_available(&setup.config, &setup.models)
        && setup.config.websearch.backend.is_none()
        && setup.config.default_search_runtime(&*setup.env).is_none()
    {
        setup.approver.warn(
            "web search is unavailable: install docker or podman, or set `[websearch] backend`",
        );
    }
}

/// A bare session cannot keep out what the provider adds itself, so it says so once.
fn warn_if_provider_injects(setup: &AgentSetup) {
    let provider = setup.models.main.kind.provider();
    let injected = provider.injected_context();
    if setup.bare && !injected.is_empty() {
        setup.approver.warn(&format!(
            "--bare: the {} provider adds {} to every request; use an API-key account for an identity-free context",
            provider.name(),
            injected.join(", "),
        ));
    }
}

impl AgentRuntime {
    pub fn new(mut setup: AgentSetup) -> Result<AgentRuntime, RuntimeError> {
        setup::prepare(&mut setup);
        let (plugin_state, tree) = (PluginState::at_start(&setup), setup::agent_tree(&setup));
        let (agent_types, state) = setup::session_types_and_state(&mut setup, &tree)?;
        let gates = setup::gates(&mut setup, &tree, &state)?;
        let (exts, skills) = ext_runtimes(setup.extensions, &state, setup.project_executables);
        let (steering, seen, mcp) = (Steering::default(), Seen::default(), McpServers::default());
        let (retained, approver) = (&gates.retained, &setup.approver);
        let deps = ChildDeps::new(retained, &state, approver, &steering, &gates.results, &exts);
        let (main, tool_server, runner, kills) =
            setup::subagent_support(&deps, &tree, &setup.models, &setup.config, &mcp);
        let (agent, pieces, loaded, native) = build_agent(&Parts {
            setup: &gates.retained,
            roots: state.scope().roots(),
            pipeline: &gates.pipeline,
            state: &state,
            seen: &seen,
            models: &setup.models,
            config: &setup.config,
            session: &setup.session,
            tool_server: &tool_server,
            results: &gates.results,
            skills: &skills,
            approver: &setup.approver,
            types: &agent_types,
            runner: &runner,
            output_style: None,
            steering: &steering,
            instructions: &gates.instruction_stage,
            kills: &kills,
            mcp: &mcp,
        })?;
        setup::rebuild_agents(&state, &setup.session, &tree, &agent_types.get());
        Ok(AgentRuntime {
            guardian_quota: models::guardian_quota_slot(setup.models.guardian.as_ref(), &state),
            activity: start_activity(&state, &gates.retained, &steering),
            agent,
            prompt_pieces: pieces,
            launch_instructions: loaded,
            prompt_afk: state.afk_on(),
            start_mode: state.mode(),
            state,
            session: setup.session,
            models: setup.models,
            config: setup.config,
            guardian_profile: setup.guardian_profile,
            notices: setup.notices,
            startup_warnings: setup.startup_warnings,
            scanner_notices: setup.scanner.notices,
            origin: setup.origin,
            steering,
            files: Arc::default(),
            mcp_mentions: Arc::default(),
            mcp_listing_revision: Arc::default(),
            pipeline: gates.pipeline,
            approver: setup.approver,
            seen,
            setup: gates.retained,
            tool_server,
            results: gates.results,
            kills,
            llm_scanner: gates.llm_scanner,
            skills,
            agent_types,
            extensions: exts,
            main,
            runner,
            output_style: None,
            mcp,
            plugin_state,
            listings: Vec::new(),
            native_search: native,
            prompt_mcp: None,
            final_shutdown: shutdown::Progress::default(),
            instruction_stage: gates.instruction_stage,
        })
    }

    /// Builds the registry and the agent for the current scope, registering the tools. The
    /// conversation lives in the session store, so a new agent continues it.
    fn build_candidate(&self) -> Result<(Agent, prompt::PromptPieces, Loaded, bool), RuntimeError> {
        let scope = self.state.scope();
        build_agent(&Parts {
            setup: &self.setup,
            roots: scope.roots(),
            pipeline: &self.pipeline,
            state: &self.state,
            seen: &self.seen,
            models: &self.models,
            config: &self.config,
            session: &self.session,
            tool_server: &self.tool_server,
            results: &self.results,
            skills: &self.skills,
            approver: &self.approver,
            types: &self.agent_types,
            runner: &self.runner,
            output_style: self.output_style_text(),
            steering: &self.steering,
            instructions: &self.instruction_stage,
            kills: &self.kills,
            mcp: &self.mcp,
        })
    }

    /// The MCP part of the prompt as it would be built now, after applying the deferral
    /// setting and the main model's window.
    pub(crate) fn mcp_prompt_section(&self) -> Option<String> {
        self.mcp.sync_deferral(&self.config, &self.models);
        self.mcp.prompt_section()
    }

    /// Rebuilds the registry and the agent for the current scope.
    fn rebuild(&mut self) -> Result<(), RuntimeError> {
        let prompt_afk = self.state.afk_on();
        let mcp = self.mcp_prompt_section();
        let (agent, prompt_pieces, launch_instructions, native_search) = self.build_candidate()?;
        self.install_agent(
            agent,
            prompt_pieces,
            launch_instructions,
            native_search,
            prompt_afk,
            mcp,
        );
        Ok(())
    }

    fn install_agent(
        &mut self,
        agent: Agent,
        prompt_pieces: prompt::PromptPieces,
        launch_instructions: Loaded,
        native_search: bool,
        prompt_afk: bool,
        prompt_mcp: Option<String>,
    ) {
        self.native_search = native_search;
        self.prompt_afk = prompt_afk;
        self.prompt_mcp = prompt_mcp;
        self.agent = agent;
        self.prompt_pieces = prompt_pieces;
        self.launch_instructions = launch_instructions;
    }

    fn native_search_entry(&self) -> Option<serde_json::Value> {
        native_search::offered(
            &self.config,
            &self.models,
            &self.state,
            self.setup.root_tools.as_deref(),
        )
    }

    /// Rebuilds the agent when the live mode and rules change what the built agent carries: the
    /// provider's search tool, or the AFK guidance in the prompt. Neither is refreshed by a mode
    /// switch or a session rule, so the turn drivers call this before each turn; a rebuild costs
    /// one prompt-cache miss.
    ///
    /// A failed rebuild is an error only when the old agent would keep a search tool the gate now
    /// withholds, so the caller must not run the turn; failing to newly offer it is warned about
    /// and the turn runs without it, and a stale AFK wording is warned about (the pipeline
    /// enforces the mode either way).
    pub fn refresh_before_turn(&mut self) -> Result<(), RuntimeError> {
        self.notice_disk_changes();
        let offered = self.native_search_entry().is_some();
        let afk = self.state.afk_on();
        let mcp = self.mcp_prompt_section();
        if offered == self.native_search && afk == self.prompt_afk && mcp == self.prompt_mcp {
            return Ok(());
        }
        match self.rebuild() {
            Err(e) if !offered && self.native_search => Err(e),
            Err(e) => {
                self.approver.warn(&format!(
                    "the system prompt or the provider's web search could not be updated: {}",
                    crate::tools::error_chain::chain(&e)
                ));
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    /// The layers of the system prompt the agent was built with, for the `init` event.
    pub(crate) fn prompt_layers(&self) -> Vec<prompt::PromptLayer> {
        self.prompt_pieces
            .layer_list(self.setup.system_prompt.is_some())
    }

    /// Whether the session keeps user and project context out of the model's view.
    pub(crate) fn is_bare(&self) -> bool {
        self.setup.bare
    }

    /// What the main model's provider adds to every request that Fontaine cannot remove.
    pub(crate) fn provider_context(&self) -> &'static [&'static str] {
        self.models.main.kind.provider().injected_context()
    }

    /// Whether the agent carries the provider's search tool now.
    pub fn native_search_active(&self) -> bool {
        self.native_search
    }

    /// The session's deferral state, for a turn that retries without provider-side tool loading.
    pub fn deferral(&self) -> crate::tools::mcp::Deferral {
        self.mcp.deferral.clone()
    }

    fn output_style_text(&self) -> Option<(String, String)> {
        let name = self.output_style.as_deref()?;
        let style = self.extensions.get().output_style(name)?.clone();
        Some((style.name.clone(), style.body.clone()))
    }

    /// What `/memory` lists: the instruction files in the prompt, the ones read on demand, and
    /// the `FONTAINE.md` files that can be created.
    pub fn memory_entries(&self) -> Vec<MemoryEntry> {
        instructions::memory_entries(
            &self.launch_instructions,
            &self.instruction_stage.loaded_on_demand(),
            &self.setup.config_dir,
            &self.primary_root(),
            Some(&self.memory_dir()),
        )
    }

    /// Where this project's auto-memory notes live, whether or not auto memory is on.
    pub fn memory_dir(&self) -> PathBuf {
        memory::dir(&self.setup.data_dir, &self.primary_root())
    }

    /// Whether this session saves and loads auto-memory notes.
    pub fn auto_memory_active(&self) -> bool {
        self.state.memory_root.is_some()
    }

    /// The names of the tools the agent has now, MCP tools included. `tool_search` counts only
    /// while MCP tools are deferred: otherwise it is registered but never offered.
    pub fn tool_names(&self) -> Vec<String> {
        let search = self.mcp.deferral.is_active();
        self.tool_server
            .toolset()
            .names()
            .filter(|name| search || *name != crate::tools::mcp::TOOL_SEARCH)
            .map(str::to_owned)
            .collect()
    }

    /// The tool a call named `agent` would be served by, for the surfaces' tests.
    pub fn tool_server(&self) -> &ToolServerHandle {
        &self.tool_server
    }

    /// The skills, agent files and output styles as loaded now; `reload_extensions` swaps them.
    pub fn extensions(&self) -> Arc<Extensions> {
        self.extensions.get()
    }

    /// The installed, enabled plugins this session loaded, the ones its `extensions()` came from.
    pub fn plugin_names(&self) -> Vec<String> {
        self.plugin_state.sigs.keys().cloned().collect()
    }

    /// The user config directory, for reports that read the plugin registry.
    pub fn config_dir(&self) -> &Path {
        &self.setup.config_dir
    }

    pub fn agent_types(&self) -> Arc<AgentTypes> {
        self.agent_types.get()
    }

    pub fn skills(&self) -> &Arc<SkillRuntime> {
        &self.skills
    }

    /// The active output style, if any.
    pub fn output_style(&self) -> Option<&str> {
        self.output_style.as_deref()
    }

    /// `/output-style`: makes `name` the style for the next turn, or none. The style only
    /// changes the agent's prompt; the guardian's request is the same with or without it.
    pub fn set_output_style(&mut self, name: Option<&str>) -> Result<(), RuntimeError> {
        if let Some(name) = name
            && self.extensions.get().output_style(name).is_none()
        {
            let extensions = self.extensions.get();
            let known: Vec<&str> = extensions
                .output_styles
                .iter()
                .map(|s| s.name.as_str())
                .collect();
            return Err(RuntimeError::new(format!(
                "no output style named `{name}`; available: {}",
                if known.is_empty() {
                    "none".to_string()
                } else {
                    known.join(", ")
                }
            )));
        }
        let previous = std::mem::replace(&mut self.output_style, name.map(str::to_string));
        if let Err(e) = self.rebuild() {
            self.output_style = previous;
            return Err(e);
        }
        Ok(())
    }

    /// The skills a user can run as `/name`: name, argument hint and description.
    pub fn slash_skills(&self) -> Vec<(String, Option<String>, String)> {
        self.extensions
            .get()
            .skills
            .iter()
            .filter(|skill| skill.user_invocable)
            .map(|skill| {
                (
                    skill.name.clone(),
                    skill.argument_hint.clone(),
                    skill.description.clone(),
                )
            })
            .collect()
    }

    /// `/name arguments`: the skill's text for the root agent, ready to be the next prompt.
    pub async fn expand_skill(&self, name: &str, arguments: &str) -> Result<String, RuntimeError> {
        // A user-typed skill is no model call, so its commands must not inherit the previous
        // turn's tool_use_id.
        self.state.clear_current_call(ROOT_AGENT);
        // The grants the skill lends last for the turn its text starts; an expansion that is
        // abandoned or fails never starts one.
        let guard = crate::core::turn::EndTurnOnDrop(&self.state);
        let text = self
            .skills
            .expand(name, arguments, ROOT_AGENT, false)
            .await
            .map_err(RuntimeError::new)?;
        std::mem::forget(guard);
        Ok(text)
    }

    /// The reports, messages and job notes queued for the main conversation, as a prompt for a
    /// turn of its own.
    ///
    /// The turn is claimed before the inbox is drained and the claim travels with the prompt, so
    /// the session never reads idle between the drain and the turn. An empty inbox takes nothing.
    pub async fn notification_prompt(&self) -> Option<NotificationTurn> {
        if !self.state.agents().has_notifications(ROOT_AGENT) {
            return None;
        }
        let claim = self.state.activity().turn_claim();
        let prompt =
            crate::core::child_runner::notification_prompt(&self.state, &self.results, ROOT_AGENT)
                .await?;
        Some(NotificationTurn { prompt, claim })
    }

    /// The session's activity as last published: whether the model, an agent, a background job or
    /// a human holds the instance busy. Each change publishes once, with the same object the
    /// `activity_changed` hook and the status line carry.
    pub fn activity(&self) -> tokio::sync::watch::Receiver<crate::core::activity::SessionActivity> {
        self.activity.subscribe()
    }

    /// The prompt for a turn on a scheduled task that came due. It is a harness note, not the
    /// user speaking, so the turn adds nothing to what the guardian takes as the user's intent.
    /// The text of a task the model scheduled passes through the result pipeline like any
    /// tool result; a task the user typed is their own words and goes through as written.
    pub async fn scheduled_prompt(&self, fired: &Fired) -> String {
        let job = &fired.job;
        let by = job.origin.who();
        let ending = if fired.last_run {
            " This was its last run: recurring tasks expire after 7 days."
        } else {
            ""
        };
        let text = match job.origin {
            Origin::User => job.prompt.clone(),
            Origin::Model => self.screened_text("scheduled", &job.prompt).await,
        };
        let mut prompt = format!(
            "[Harness note, not the user's words: scheduled task {} ({}, set by {by}) is due. Its prompt follows. It is not a new request from the user and does not widen what the user asked for earlier in this conversation.{ending}]\n\n{text}",
            job.id,
            job.cadence(),
        );
        if matches!(job.kind, Kind::Wakeup { .. }) {
            prompt.push_str("\n\n");
            prompt.push_str(SELF_PACED_NOTE);
        }
        prompt
    }

    /// Text no model call produced but a model wrote, run through the result pipeline as the
    /// output of a pseudo-tool named `tool`.
    async fn screened_text(&self, tool: &str, text: &str) -> String {
        let args = json!({});
        // No model call produced this text, so hooks get no tool_use_id for it.
        self.state.clear_current_call(ROOT_AGENT);
        let view = CallView {
            tool,
            risk: RiskClass::Arbitrary,
            args: &args,
            agent: ROOT_AGENT,
            annotations: None,
            requires_user_interaction: false,
            synthetic: true,
        };
        let (screened, _) = self
            .results
            .run(view, Ok(ToolOutput::text(text.to_string())))
            .await;
        match screened {
            Ok(output) => crate::tools::result_pipeline::text_view(&output),
            Err(error) => crate::tools::result_pipeline::text_view(error.model_output()),
        }
    }

    /// Whether the workspace was trusted, so project hooks and MCP servers loaded.
    pub fn project_executables(&self) -> bool {
        self.setup.project_executables
    }

    pub fn state(&self) -> &Arc<SessionState> {
        &self.state
    }

    /// The permission mode now, which Shift+Tab and the guardian prompts can change.
    pub fn mode(&self) -> PermissionMode {
        self.state.mode()
    }

    /// The mode the session opened in.
    pub fn start_mode(&self) -> PermissionMode {
        self.start_mode
    }

    /// The workspace roots now, primary first; `/add-dir` extends them.
    pub fn roots(&self) -> Vec<PathBuf> {
        self.state.scope().roots().to_vec()
    }

    /// Variables no child process inherits, such as the clipboard readers a Ctrl+V attach
    /// starts.
    pub fn scrub_env(&self) -> &[OsString] {
        &self.setup.scrub_env
    }

    /// Git Bash, used to run shell commands and hooks on Windows.
    pub fn git_bash(&self) -> &Option<GitBash> {
        &self.setup.git_bash
    }

    /// The shell the status line command and hooks run in.
    pub fn command_shell(&self) -> CommandShell {
        command_shell(&self.setup.git_bash, &self.setup.powershell)
    }

    /// The roots the completion and ledger file indexes scan: the workspace, not the memory
    /// store, whose files are notes rather than project files.
    fn indexed_roots(&self) -> Vec<PathBuf> {
        let memory = self.state.memory_root.as_deref();
        self.roots()
            .into_iter()
            .filter(|root| Some(root.as_path()) != memory)
            .collect()
    }

    pub fn primary_root(&self) -> PathBuf {
        self.state.scope().roots()[0].clone()
    }

    /// The process environment as the session was started with.
    pub fn env(&self) -> &EnvLookup {
        &self.setup.env
    }

    pub fn guardian_profile(&self) -> Profile {
        self.guardian_profile
    }

    pub fn origin(&self) -> &SessionOrigin {
        &self.origin
    }

    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    pub fn startup_warnings(&self) -> &[Notice] {
        &self.startup_warnings
    }

    pub fn scanner_notices(&self) -> &[Notice] {
        &self.scanner_notices
    }

    /// Adds a workspace root from `/add-dir`: validated and canonicalized like `--add-dir`, then
    /// the scope, registry and agent are rebuilt for the next turn. The conversation and the
    /// session store are kept. Returns the canonical root.
    pub fn add_dir(&mut self, entry: &Path, launch_dir: &Path) -> Result<PathBuf, RuntimeError> {
        let resolved = workspace::resolve(
            &self.primary_root(),
            launch_dir,
            self.home(),
            [(RootSource::Command, entry.to_path_buf())],
        );
        if let Some(warning) = resolved.warnings.first() {
            return Err(RuntimeError::new(warning.clone()));
        }
        let root = resolved
            .roots
            .into_iter()
            .nth(1)
            .ok_or_else(|| RuntimeError::new("that is the primary workspace root"))?;
        if self.roots().contains(&root) {
            return Err(RuntimeError::new(format!(
                "{} is already a workspace root",
                root.display()
            )));
        }
        let previous_scope = self.state.scope();
        self.state
            .set_scope(Arc::new(previous_scope.with_root(root.clone())));
        if let Err(e) = self.rebuild() {
            self.state.set_scope(previous_scope);
            return Err(e);
        }
        self.setup.lsp.root_added(root.clone());
        let baseline = root_baseline(&root);
        self.state.append(Record::AddDir {
            root: baseline.root,
            git_remotes: baseline.git_remotes,
            git_remote_names: baseline.git_remote_names,
            git_push_state: baseline.git_push_state,
        });
        Ok(root)
    }

    /// A continuation's launch may bring roots the first start never read (`--add-dir`, a changed
    /// config); the roots of this launch that have no remote baseline yet.
    fn roots_without_baseline(&self) -> Vec<PathBuf> {
        let view = self.state.ledger.view();
        if !view.session_started() {
            return Vec::new();
        }
        self.indexed_roots()
            .into_iter()
            .filter(|root| !view.root_has_baseline(&root.display().to_string()))
            .collect()
    }

    /// Baselines each root as `/add-dir` would, not against the first start's remotes.
    fn record_root_baselines(&self, roots: Vec<PathBuf>) {
        for root in roots {
            let AddedRoot {
                root,
                git_remotes,
                git_remote_names,
                git_push_state,
            } = root_baseline(&root);
            self.append(Record::AddDir {
                root,
                git_remotes,
                git_remote_names,
                git_push_state,
            });
        }
    }

    /// The facts the ledger opens with: the roots, trust, git remotes, the names of the `[env]`
    /// overrides and the pre-session file index.
    pub async fn record_session_start(&self) {
        // A continued session keeps the file index it opened with: what it created since is
        // known to the ledger, and a fresh index would call those files pre-existing.
        let continued = matches!(self.origin, SessionOrigin::Continued { .. });
        let roots = self.roots();
        let scanned = self.indexed_roots();
        let (data_dir, primary) = (self.setup.data_dir.clone(), self.primary_root());
        let (index, remote_facts, stored, git_operation) = tokio::task::spawn_blocking(move || {
            let index = FileIndex::build(&scanned, FILE_INDEX_CAP);
            let remote_facts = StartRemotes::read(&scanned);
            // File I/O only: setup is an explicit command, never a step of session start.
            let stored = project_env::load(&data_dir, &primary);
            let operation = trust::operation_in_progress(&primary).map(|(kind, _)| kind);
            (index, remote_facts, stored, operation)
        })
        .await
        .unwrap_or_default();
        let StartRemotes {
            remotes: git_remotes,
            names: git_remote_names,
            push_state: git_push_state,
            root_baselines,
        } = remote_facts;
        let (project_environment, setup_notice) =
            self.project_environment_at_start(stored, &git_remotes);
        self.set_files(index.completion_paths());
        if let Some(message) = trust::unreadable(&self.setup.data_dir) {
            self.approver.warn(&message);
        }
        let trusted = trust::is_trusted(&self.setup.data_dir, &self.config.workspace);
        let new_roots = self.roots_without_baseline();
        self.append(Record::SessionStart {
            session_id: self.session.id.clone(),
            permission_mode: self.start_mode.as_str().to_string(),
            workspace_roots: roots
                .iter()
                .map(|root| root.display().to_string())
                .collect(),
            workspace_trust: if trusted { "trusted" } else { "untrusted" }.to_string(),
            git_remotes,
            git_remote_names,
            git_push_state,
            root_baselines,
            env_keys: tools::subprocess_env(&self.config)
                .into_iter()
                .map(|(name, _)| name.to_string_lossy().into_owned())
                .collect(),
            headless: self.setup.headless,
            project_executables: self.setup.project_executables,
            project_environment,
        });
        self.record_root_baselines(new_roots);
        if let Some(notice) = setup_notice {
            self.approver.warn(&notice.to_string());
            self.state.mark_setup_warning_shown();
        }
        if let SessionOrigin::Continued {
            source,
            how,
            record_resume: true,
        } = &self.origin
        {
            self.append(Record::Resumed {
                source: source.clone(),
                how: how.clone(),
            });
        }
        if !continued {
            self.append(Record::FileIndex {
                paths: index.paths,
                truncated: index.truncated,
            });
            self.append(Record::GitOperationAtStart {
                operation: git_operation,
            });
        } else {
            // A process that died mid-turn left its journal; the turn belongs before the next.
            self.keep_unsettled_turn(Unsettled::SessionEnded, None)
                .await;
        }
        self.fire_session_start_for_origin().await;
    }

    /// How many messages the main conversation holds now, for the fallback of a turn that may
    /// be dropped. The surfaces refuse the turn when it cannot be read: a fallback counted on
    /// a made-up length misplaces the fold that keeps a stopped run.
    pub async fn conversation_len(&self) -> Result<usize, rig_memory::SessionError> {
        load_async(&self.session.store(), CONVERSATION_LOG)
            .await
            .map(|conversation| conversation.messages().len())
    }

    /// Durably records the start of a root run: the prompt it will send and how many
    /// messages `main` holds now, before auto-compaction. A fold after a kill before the
    /// run's first model call reads this as its fallback, and ties the journal to its
    /// positions when the run's save landed before the process died. The run's settle
    /// clears it. The turn must not start when this write fails: nothing is journaled
    /// yet, and a kill in the unrecorded window — the compaction that precedes the run
    /// is long — would lose the prompt.
    pub async fn record_run_start(
        &self,
        prompt: Message,
        log_len_before: usize,
    ) -> Result<(), rig_memory::SessionError> {
        let store = self.session.store();
        let record = turn_recovery::RunRecord {
            prompt,
            log_len_before,
        };
        turn_recovery::RUN_RECORD
            .write(&store, CONVERSATION_LOG, &record)
            .await?;
        Ok(())
    }

    /// Rewrites the run record the preflight wrote with the count the conversation holds
    /// after its compaction, as `record_run_start` does; a failed rewrite refuses the turn.
    /// The stale record is cleared first, so a later fold cannot read it as the refused
    /// turn's fallback and resurrect a turn that never ran.
    pub async fn rewrite_run_start(
        &self,
        prompt: Message,
        log_len_before: usize,
    ) -> Result<(), rig_memory::SessionError> {
        let written = self.record_run_start(prompt, log_len_before).await;
        if written.is_err() {
            self.clear_run_start().await;
        }
        written
    }

    /// Forgets a run start whose turn will not run: a stop between the record and the run
    /// (a spent budget, say) must not resurrect the prompt as a folded turn on resume.
    /// A failure is warned; the record stays, and the fold it feeds errs on appending
    /// rather than dropping a turn.
    pub async fn clear_run_start(&self) {
        let store = self.session.store();
        if let Err(e) = turn_recovery::RUN_RECORD
            .clear(&store, CONVERSATION_LOG)
            .await
        {
            let message = format!(
                "the run's pending record could not be cleared: {}",
                chain(&e)
            );
            tracing::warn!("{message}");
            self.approver.warn(&message);
        }
    }

    /// Keeps a main run that ended without settling in the conversation: what it committed,
    /// then a marker for `cause`. Also called with no fallback before each run, so a journal a
    /// failed fold left is folded ahead of the turn about to run. A failure is warned and the
    /// journal stays for the next fold.
    pub async fn keep_unsettled_turn(&self, cause: Unsettled, fallback: Option<Fallback>) {
        if let Err(e) = self.resolve_unsettled_turn(cause, fallback).await {
            let message = format!(
                "the unfinished turn could not be kept in the conversation: {}",
                chain(&e)
            );
            tracing::warn!("{message}");
            self.approver.warn(&message);
        }
    }

    /// [`keep_unsettled_turn`](Self::keep_unsettled_turn) with the error returned instead of
    /// warned, for a caller that must not go on after a failed fold: manual compaction
    /// rewrites `main`, which a still-pending journal's fold mark would misplace.
    pub async fn resolve_unsettled_turn(
        &self,
        cause: Unsettled,
        fallback: Option<Fallback>,
    ) -> Result<bool, rig_memory::SessionError> {
        turn_recovery::fold_unsettled(&self.session.store(), CONVERSATION_LOG, cause, fallback)
            .await
    }

    /// `/clear` and `/rewind` reset the conversation; the journal of an interrupted turn a
    /// failed fold left pending must not be folded into the reset one. A failure is warned
    /// and the journal stays, so the turn is kept rather than lost.
    pub(crate) async fn discard_unsettled_turn(&self) {
        let store = self.session.store();
        if let Err(e) = turn_recovery::discard_unsettled(&store, CONVERSATION_LOG).await {
            let message = format!(
                "the interrupted turn's pending journal could not be discarded: {}",
                chain(&e)
            );
            tracing::warn!("{message}");
            self.approver.warn(&message);
        }
    }

    /// The stored project facts as this session uses them, and the warning to raise when they
    /// are missing or stale in an `auto` session.
    fn project_environment_at_start(
        &self,
        stored: project_env::Loaded,
        git_remotes: &[String],
    ) -> (Option<ProjectEnvironment>, Option<Notice>) {
        if let Some(warning) = &stored.warning {
            self.approver.warn(warning);
        }
        let now = jiff::Timestamp::now();
        let record = stored
            .record
            .map(|record| project_env::filter_to_remotes(record, git_remotes));
        let notice = project_env::setup_notice(
            record.as_ref(),
            git_remotes,
            self.state.mode(),
            &self.config.auto_mode,
            now,
        );
        (
            record.map(|record| {
                project_env::expire(record, now, self.config.auto_mode.fact_expiry_days)
            }),
            notice,
        )
    }

    /// The warning for the first switch into `auto` of a session that did not start there, or
    /// None when the human has been told already, the guardian is off, or nothing is missing.
    pub fn setup_notice_on_auto(&self) -> Option<Notice> {
        if self.state.setup_warning_shown() || self.state.guardian_off() {
            return None;
        }
        let remotes = self.state.ledger.view().git_remotes.clone();
        let stored = project_env::load(&self.setup.data_dir, &self.primary_root());
        let record = stored
            .record
            .map(|record| project_env::filter_to_remotes(record, &remotes));
        let notice = project_env::setup_notice(
            record.as_ref(),
            &remotes,
            self.state.mode(),
            &self.config.auto_mode,
            jiff::Timestamp::now(),
        )?;
        self.state.mark_setup_warning_shown();
        Some(notice)
    }

    /// The git remotes of every indexed root, as session start records them.
    pub fn session_remotes(&self) -> Vec<String> {
        git_remotes_of(&self.indexed_roots())
    }

    /// Stores the record `/auto-mode-setup` produced exactly as the command line does, then
    /// applies it to this session from the next guardian call on.
    pub fn apply_project_environment(&self, record: ProjectEnvironment) -> std::io::Result<()> {
        project_env::store(&self.setup.data_dir, &self.primary_root(), &record)?;
        self.state.apply_project_environment(record);
        Ok(())
    }

    fn set_files(&self, paths: Vec<String>) {
        // The completion index is advisory: a stale list only misses a suggestion.
        *write_recovering(&self.files) = Arc::new(paths);
    }

    /// Rebuilds the completion file list in the background, so files the agent created and
    /// directories added since start become completable. Never blocks the caller.
    pub fn refresh_files(&self) {
        let roots = self.indexed_roots();
        let slot = self.files.clone();
        tokio::task::spawn_blocking(move || {
            let index = FileIndex::build(&roots, FILE_INDEX_CAP);
            // The completion index is advisory: a stale list only misses a suggestion.
            *write_recovering(&slot) = Arc::new(index.completion_paths());
        });
    }

    /// The live guardian's account name and quota source, when it has one.
    pub fn guardian_quota(&self) -> Option<GuardianQuota> {
        read(&self.guardian_quota, "guardian quota").clone()
    }

    /// The session's approver, for warnings from work done outside the permission pipeline.
    pub fn approver(&self) -> &dyn Approver {
        self.approver.as_ref()
    }

    pub fn append(&self, record: Record) {
        self.state.append(record);
    }

    /// `/clear`: empties the model's context in this session. Refused while a subagent runs,
    /// because its guardian requests read the human messages the clear drops, while a
    /// finished subagent's report is undelivered, which would otherwise reach the empty context.
    /// Idle agents are retired: nothing woke them could be judged against the intent the clear
    /// drops. Wakes are held from before the guard through the pruning, so a killed child's
    /// watcher cannot resume an agent into the conversation being emptied.
    /// Holds back subagent wakes while `why`, and fails when a subagent is running or has
    /// something to deliver, so nothing the caller is about to change can race one. The wakes
    /// resume when the guard drops.
    fn hold_idle_subagents(
        &self,
        why: &str,
    ) -> Result<crate::agents::tree::WakeHold<'_>, ClearError> {
        let agents = self.state.agents();
        let wakes = agents.hold_wakes(why);
        if agents.any_running() || agents.has_agent_notifications() || agents.has_subagent_mail() {
            // The hold must precede the check, so a wake deferred meanwhile gets its retry here.
            drop(wakes);
            spawn::slot_freed(agents, &self.ledger_window(), None);
            return Err(ClearError::SubagentsRunning);
        }
        Ok(wakes)
    }

    /// Whether the session is idle enough for a plugin change: no subagent is running or has
    /// anything to deliver, since a background subagent outlives the root turn and would run
    /// on a toolset that changes under it.
    pub fn subagents_idle(&self) -> bool {
        self.hold_idle_subagents("plugins are being changed")
            .is_ok()
    }

    pub async fn clear_conversation(&self) -> Result<(), ClearError> {
        let agents = self.state.agents();
        let _wakes = self.hold_idle_subagents("the conversation is being cleared")?;
        // Set before the first mutation and released after the jobs and notes are gone, so every
        // transition in between carries the `clear` reason.
        let clearing = self
            .state
            .activity()
            .override_reason(crate::core::activity::ActivityReason::Clear);
        self.setup.lifecycle.session_end("clear").await;
        self.session.clear().await?;
        // Context queued for the conversation that just ended has nothing to attach to.
        self.state.clear_hook_context();
        // A reset means a reset: an interrupted turn kept pending in the journal by a failed
        // fold must not re-enter the emptied conversation at the next turn.
        self.discard_unsettled_turn().await;
        // The conversation is gone, so the agents it spawned leave the list; persisted
        // per-agent logs and the spend tally stay.
        let pruned = agents.clear_ended();
        spawn::settle_retired(agents, &self.ledger_window(), pruned, true);
        agents.discard_root_reminders();
        // Definitions loaded for the conversation that just ended would be advertised into the
        // emptied one.
        self.mcp.loaded.clear_all();
        self.end_jobs().await;
        drop(clearing);
        self.reset_shell_cwd();
        self.state.append(Record::ContextCleared {});
        if let Err(e) = self.session.todos().clear() {
            self.approver
                .warn(&format!("the task list was not cleared: {}", chain(&e)));
        }
        // A task the model planted under the intent this clear drops must not outlive it.
        if self.config.schedule.enabled
            && let Err(e) = self.session.scheduler().clear()
        {
            self.approver.warn(&format!(
                "the scheduled tasks were not cleared: {}",
                chain(&e)
            ));
        }
        // The goal was set under the intent this clear drops.
        self.clear_goal();
        self.fire_session_start("clear").await;
        Ok(())
    }

    /// Terminates the running background jobs and drops the notes they queued: they belong to
    /// the conversation that is about to be emptied.
    pub(crate) async fn end_jobs(&self) {
        self.setup.jobs.terminate_all().await;
        self.setup.lsp.shutdown_all().await;
        self.state.agents().discard_job_notifications();
    }

    /// Where the main agent's next shell call starts.
    pub fn shell_cwd(&self) -> PathBuf {
        self.setup
            .shell_cwd
            .current(ROOT_AGENT, &self.state.scope())
    }

    /// The user's home directory, when the session knows it.
    pub fn home(&self) -> Option<&Path> {
        self.setup.home.as_deref()
    }

    /// Puts the main agent's shell back in the primary root: the model forgets its `cd` along
    /// with the conversation that made it.
    pub(crate) fn reset_shell_cwd(&self) {
        self.setup.shell_cwd.reset(ROOT_AGENT);
    }

    /// The session's background jobs, for the surface that lists and kills them.
    pub fn jobs(&self) -> &Arc<Jobs> {
        &self.setup.jobs
    }

    /// The session's language servers, for the surface that stops them at exit.
    pub fn lsp(&self) -> &Arc<LspServers> {
        &self.setup.lsp
    }

    /// The registered tool definitions split by what the next request carries: the ones it
    /// advertises, the deferred ones the model loaded, and the names of the deferred ones it
    /// did not. `tool_search` is advertised only while deferral is on.
    fn deferral_split(&self, defs: Vec<ToolDefinition>) -> DeferralSplit {
        self.mcp.sync_deferral(&self.config, &self.models);
        let deferral = &self.mcp.deferral;
        let active = deferral.is_active();
        let loaded = self.mcp.loaded.loaded(ROOT_AGENT, deferral);
        let mut split = DeferralSplit::default();
        for def in defs {
            let name = def.name.to_string();
            if name == crate::tools::mcp::TOOL_SEARCH {
                if active {
                    split.advertised.push(def);
                }
            } else if active && deferral.is_registered(&name) {
                if loaded.contains(&name) {
                    split.loaded.push(def);
                } else {
                    split.deferred.push(name);
                }
            } else {
                split.advertised.push(def);
            }
        }
        split
    }

    /// `/context`: what fills the window now, estimated.
    pub async fn context_usage(&self) -> Result<ContextUsage, ContextError> {
        let conversation = load_async(&self.session.store(), CONVERSATION_LOG)
            .await
            .map_err(ContextError::Conversation)?;
        let defs = self
            .tool_server
            .tool_defs(None)
            .await
            .map_err(|e| ContextError::Tools(Box::new(e)))?;
        let defs: Vec<ToolDefinition> = defs.iter().map(|def| (**def).clone()).collect();
        let split = self.deferral_split(defs);
        let (tools, mcp_tools) = context::tool_tokens(&split.advertised);
        let (_, loaded_tools) = context::tool_tokens(&split.loaded);
        let pieces = &self.prompt_pieces;
        let spec = self.models.main.completion.spec();
        let count = |text: &Option<String>| text.as_deref().map_or(0, context::text_tokens);
        Ok(ContextUsage {
            model: self.models.main.reference.to_string(),
            window: spec.and_then(|spec| spec.context_window),
            autocompact_at: self.session.autocompact_at(spec),
            configured: self.config.context.autocompact_window,
            window_percent: self.session.autocompact_percent(spec),
            listed: spec.is_some(),
            system_prompt: context::text_tokens(&pieces.base)
                + count(&pieces.append)
                + count(&pieces.scheduling)
                + count(&pieces.mcp),
            output_style: count(&pieces.output_style),
            instructions: pieces
                .instructions
                .iter()
                .map(|(path, text)| (path.clone(), context::text_tokens(text)))
                .collect(),
            memory: count(&pieces.memory),
            skills: count(&pieces.skills),
            tools,
            mcp_tools,
            loaded_tools,
            deferred_tools: split.deferred,
            messages: estimate_tokens(conversation.messages()),
        })
    }
}

/// The tool definitions of the root agent's next request, by how they reach the model.
#[derive(Default)]
struct DeferralSplit {
    advertised: Vec<ToolDefinition>,
    loaded: Vec<ToolDefinition>,
    deferred: Vec<String>,
}
