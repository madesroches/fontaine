//! The wrapped tool registry for a session.

use std::ffi::OsString;
use std::sync::Arc;

use crate::tools::builtins::{self, BuiltinEnv, Registered, Seen, ShellSettings};
use crate::tools::checkpoint::PreImages;
use crate::tools::command_shell::PosixShell;
use crate::tools::gate::ToolGate;
use crate::tools::git_bash::GitBash;
use crate::tools::guarded::{Guard, GuardedTool, guard_callback};
use crate::tools::host::HostTool;
use crate::tools::jobs::{AgentKills, AgentWaits, Jobs, WaitWake};
use crate::tools::kills::KillSwitches;
use crate::tools::mcp::McpResourceQueries;
use crate::tools::mcp::output::OutputLimits;
use crate::tools::powershell::PowerShellSettings;
use crate::tools::result_pipeline::ResultPipeline;
use crate::tools::risk::{RiskClass, ToolSource, registered_risk};
use crate::tools::scope::Scope;
use crate::tools::shell_cwd::ShellCwd;
use crate::tools::tls::LoadedNetwork;
use crate::tools::webfetch::WebfetchConfig;
use crate::tools::websearch::{SearxngChild, WebsearchConfig};
use rig_core::tool::Tool;

use crate::core::config::Config;

/// The variables the `shell` tool's child processes must not inherit: telemetry credentials,
/// every configured account's API key variable and the scanner's token variable.
/// `process_env_names` are the names present in the process environment, which is how the
/// `MICROMEGAS_*` family and the OTLP header variables are found.
pub fn scrubbed_env(
    config: &Config,
    process_env_names: impl IntoIterator<Item = OsString>,
) -> Vec<OsString> {
    let mut names: Vec<OsString> = Vec::new();
    for name in process_env_names {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        let otlp_headers = upper.starts_with("OTEL_EXPORTER_OTLP_") && upper.ends_with("HEADERS");
        if upper.starts_with("MICROMEGAS_") || otlp_headers {
            names.push(name);
        }
    }
    names.push(OsString::from("OTEL_EXPORTER_OTLP_HEADERS"));
    let configured = config
        .telemetry
        .api_key_env
        .iter()
        .chain(
            config
                .accounts
                .values()
                .filter_map(|a| a.api_key_env.as_ref()),
        )
        .chain(std::iter::once(&config.guardian.scanner_hf_token_env));
    names.extend(configured.map(OsString::from));
    names.sort();
    names.dedup();
    names
}

/// The `[env]` overrides every tool and extension subprocess gets, in name order.
pub fn subprocess_env(config: &Config) -> Vec<(OsString, OsString)> {
    config
        .env
        .iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value.as_str())))
        .collect()
}

/// One tool beyond the built-ins, built by the caller (it needs session state) and registered
/// under the class its descriptor row gives it.
pub struct ExtensionTool(Box<dyn FnOnce(&Guard) -> Registered>);

impl ExtensionTool {
    pub fn new<T: Tool + 'static>(tool: T) -> Self {
        Self(Box::new(move |guard| register_extension(tool, guard)))
    }
}

/// The tools beyond the built-ins: the subagent tools, the skill loader, the question dialog and
/// the task list.
pub struct ExtensionTools(pub Vec<ExtensionTool>);

pub struct RegistryParams {
    pub gate: Arc<dyn ToolGate>,
    pub scope: Arc<Scope>,
    /// How the MCP resource tools reach the session's connected servers.
    pub mcp_resources: Arc<dyn McpResourceQueries>,
    /// The capping policy the `read_mcp_resource` tool holds its results to.
    pub mcp_limits: Arc<OutputLimits>,
    /// Reports a failed spill save from the MCP resource tools to the person.
    pub mcp_warn: Arc<dyn Fn(&str) + Send + Sync>,
    /// Read-before-edit tracking, kept across registry rebuilds.
    pub seen: Seen,
    pub scrub_env: Vec<OsString>,
    pub set_env: Vec<(OsString, OsString)>,
    /// The ceiling on a model-requested `shell` timeout, in seconds.
    pub shell_max_timeout_secs: u64,
    /// The POSIX command shell the `shell` and `monitor` tools run in.
    pub posix: PosixShell,
    pub git_bash: Option<GitBash>,
    /// The interpreter of the `powershell` tool; with none, there is no such tool.
    pub powershell: Option<PowerShellSettings>,
    /// The post-call stages every result passes.
    pub results: Arc<ResultPipeline>,
    /// Telemetry names MCP tools `third-party`.
    pub hide_mcp_names: bool,
    /// The `[network]` settings webfetch is built with.
    pub network: Arc<LoadedNetwork>,
    /// The search backend, when one is configured; without it there is no `websearch` tool.
    pub websearch: Option<WebsearchConfig>,
    /// The mail tool's settings, when `[email]` is configured; without it there is no
    /// `send_email` tool.
    pub email: Option<crate::tools::email::EmailConfig>,
    /// The SearXNG process, owned by the runtime so a rebuild does not restart it.
    pub searxng: Arc<SearxngChild>,
    /// The session's jobs, owned by the runtime so a rebuild keeps the running ones.
    pub jobs: Arc<Jobs>,
    /// Each agent's shell directory, owned by the runtime so a rebuild keeps where they are.
    pub shell_cwd: ShellCwd,
    /// The session scratch directory; with none, the shell directory never moves.
    pub scratch: Option<std::path::PathBuf>,
    /// Where `shell` saves output it cut; `None` only cuts it.
    pub shell_spill: Option<Arc<crate::tools::jobs::cut::ShellSpill>>,
    /// How `job_output` waits on a subagent; `None` refuses agent ids.
    pub agent_waits: Option<Arc<dyn AgentWaits>>,
    /// How `job_cancel` stops a subagent; `None` refuses agent ids.
    pub agent_kills: Option<Arc<dyn AgentKills>>,
    /// What ends a `job_output` wait early.
    pub wait_wake: Option<Arc<dyn WaitWake>>,
    pub extension: Option<ExtensionTools>,
    /// The embedding program's tools, by the name `AgentSetup::host_tools` leaked once.
    pub host_tools: Vec<(&'static str, Arc<dyn HostTool>)>,
    /// Saves a file before `write` or `edit` changes it; `None` saves nothing.
    pub pre_images: Option<Arc<dyn PreImages>>,
    /// The session's kill switches: every guarded tool refuses a killed agent's call.
    pub kills: Arc<KillSwitches>,
}

fn register_extension<T: Tool + 'static>(tool: T, guard: &Guard) -> Registered {
    // A tool without a descriptor row is the riskiest class, so a forgotten row only makes it
    // stricter.
    let risk = registered_risk(T::NAME).unwrap_or(RiskClass::Arbitrary);
    let guarded = GuardedTool::single(tool, risk, guard.clone());
    Registered {
        name: T::NAME,
        risk: guarded.risk(),
        source: ToolSource::Builtin,
        tool: guarded.into_dynamic(),
    }
}

/// A host tool behind the same gate as every other. Its risk is never the host's to declare, so it
/// is the riskiest class, like an MCP tool.
fn register_host(name: &'static str, tool: Arc<dyn HostTool>, guard: &Guard) -> Registered {
    let definition = rig_core::completion::ToolDefinition::new(
        rig_core::message::ToolName::new(name).expect("`build` checked the name is not empty"),
        tool.description(),
        tool.parameters(),
    );
    let callback: Arc<dyn rig_core::serve::adapters::ToolCallback> = Arc::new(
        move |_context: &mut rig_core::tool::ToolContext, args: serde_json::Value| {
            let tool = tool.clone();
            Box::pin(async move { tool.call(args).await.map(rig_core::tool::ToolOutput::text) })
                as rig_core::wasm_compat::WasmBoxedFuture<'_, _>
        },
    );
    Registered {
        name,
        risk: RiskClass::Arbitrary,
        source: ToolSource::Host,
        tool: guard_callback(
            definition,
            callback,
            RiskClass::Arbitrary,
            guard.clone(),
            false,
            ToolSource::Host,
        ),
    }
}

/// Every tool a session registers by name, each wrapped so the permission pipeline decides
/// before it runs. MCP tools join later, wrapped the same way, as their servers connect.
pub fn registry(params: RegistryParams) -> Result<Vec<Registered>, String> {
    let guard = Guard {
        gate: params.gate,
        results: params.results,
        hide_mcp_names: params.hide_mcp_names,
        pre_images: params.pre_images,
        kills: Some(params.kills),
    };
    let mut tools = builtins::build(&BuiltinEnv {
        scope: params.scope,
        mcp_resources: params.mcp_resources,
        mcp_limits: params.mcp_limits,
        mcp_warn: params.mcp_warn,
        seen: params.seen,
        guard: guard.clone(),
        shell: ShellSettings {
            scrub_env: params.scrub_env,
            set_env: params.set_env,
            posix: params.posix,
            git_bash: params.git_bash,
            max_timeout_secs: params.shell_max_timeout_secs,
            powershell: params.powershell,
        },
        webfetch: WebfetchConfig::default(),
        websearch: params.websearch,
        email: params.email,
        searxng: params.searxng,
        network: params.network,
        jobs: params.jobs,
        agent_waits: params.agent_waits,
        agent_kills: params.agent_kills,
        wait_wake: params.wait_wake,
        shell_cwd: params.shell_cwd,
        scratch: params.scratch,
        shell_spill: params.shell_spill,
        git_fast_path_runner: Some(Arc::new(|cmd, repo_root, cwd| {
            crate::core::git_fast_path::run(cmd, repo_root, cwd)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync + 'static>)
        })),
    })
    .map_err(|e| crate::tools::error_chain::chain(&e))?;
    if let Some(extension) = params.extension {
        tools.extend(extension.0.into_iter().map(|register| (register.0)(&guard)));
    }
    tools.extend(
        params
            .host_tools
            .into_iter()
            .map(|(name, tool)| register_host(name, tool, &guard)),
    );
    Ok(tools)
}
