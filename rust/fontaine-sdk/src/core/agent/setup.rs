//! The steps that assemble a session's shared parts, in the order a new runtime runs them.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use crate::agents::mode::ModeSetting;
use crate::agents::registry::{AgentType, AgentTypes, ModelSpec, TypeOrigin};
use crate::agents::tasks::{Boards, Teams};
use crate::agents::tree::{AgentTree, Limits, NotificationKind, RebuildRecord, revivable_ids};
use crate::core::gate::UsageRecord;
use crate::core::usage_ledger::UsageSource;
use crate::guardian::composition::Composition;
use crate::guardian::{
    BackendKind, Guardian, ModeNotice, Profile, Reader, ReaderSettings,
    Settings as GuardianSettings, SystemOneSettings,
};
use crate::tools::error_chain::chain;
use crate::tools::gate::ROOT_AGENT;
use crate::tools::jobs::{JobNote, JobSink};
use crate::tools::kills::KillSwitches;
use crate::tools::live::Live;
use crate::tools::lsp::DiagnosticsStage;
use crate::tools::result_pipeline::{ResultPipeline, StageKind};
use crate::tools::shell_cwd::ShellCwd;
use rig_agent::tool::server::{ToolServer, ToolServerHandle};

use super::{AgentSetup, Setup};
use crate::agents::spawn::LifecycleGate;
use crate::core::adjudication::project_instructions;
use crate::core::child_runner::{ChildContext, CoreChildRunner, MainModel, NotificationStage};
use crate::core::config::{Account, AgentMode, Config};
use crate::core::extensions::Extensions;
use crate::core::fork_context::ParentContext;
use crate::core::gate::{
    AutoContext, AutoEdits, CompositionStage, ModeCell, SessionState, StateParams, mode_cell,
    no_guardian, root_mode_source,
};
use crate::core::instructions::{self, InstructionStage, Sources};
use crate::core::model_roles::{RoleChains, Roles};
use crate::core::models::{GuardianModel, ModelHandle, Models};
use crate::core::notice::Notice;
use crate::core::permissions::{AfkApprover, Approver, PermissionPipeline, PipelineParams};
use crate::core::prompt::{self, PromptParts};
use crate::core::providers::PromptCaching;
use crate::core::providers::cache_minimum::min_cacheable_tokens;
use crate::core::runtime_error::RuntimeError;
use crate::core::scanner_stage::{Backend, ScannerStage};
use crate::core::session::Session;
use crate::core::skills::{self, SkillRuntime};
use crate::core::steering::Steering;
use crate::core::tasks::SessionTasks;
use crate::core::tools;
use crate::core::usage_ledger::Served;
use crate::core::user_hooks::{
    self, HookDeps, HookLayer, HookProcess, LifecycleHooks, LivePlugins, PostHookStage,
    SubagentGate, TeamGate, UserHook,
};
use crate::cost::CostBasis;

/// The guardian a session runs with, from the model that was resolved for it.
pub fn build_guardian(
    model: Option<&GuardianModel>,
    config: &Config,
    profile: Profile,
) -> Guardian {
    build_guardian_telling(model, config, profile, None)
}

/// [`build_guardian`] whose first resolution of the model's output transport is reported
/// through `approver`.
pub fn build_guardian_telling(
    model: Option<&GuardianModel>,
    config: &Config,
    profile: Profile,
    approver: Option<&Arc<dyn Approver>>,
) -> Guardian {
    let settings = GuardianSettings {
        timeout: std::time::Duration::from_secs(config.guardian.timeout_secs),
        confidence_threshold: config.guardian.confidence_threshold,
        cache: config.guardian.cache,
        profile,
        cost: model.map_or(CostBasis::Billed, GuardianModel::cost_basis),
    };
    match model {
        Some(GuardianModel::Ready(handle)) => {
            let label = handle.reference.to_string();
            let mut guardian = Guardian::new(handle.completion.clone(), label.clone(), settings)
                .with_additional_params(handle.thinking_off.clone());
            if let Some(probe) = &handle.output_probe {
                guardian = guardian.with_output_probe(probe.clone());
            }
            match approver {
                Some(approver) => {
                    if let Some(notice) = cache_floor_notice(handle, config, profile) {
                        approver.notice(&notice);
                    }
                    guardian.with_notifier(mode_notifier(approver.clone(), label))
                }
                None => guardian,
            }
        }
        Some(GuardianModel::Unavailable {
            reference,
            reason,
            not_signed_in: true,
        }) => Guardian::not_signed_in(reference.to_string(), reason, settings),
        Some(GuardianModel::Unavailable {
            reference, reason, ..
        }) => Guardian::unavailable(reference.to_string(), reason, settings),
        None => {
            let guardian = no_guardian();
            Guardian::unavailable(
                guardian.label().to_string(),
                guardian
                    .unavailable_reason()
                    .unwrap_or_default()
                    .to_string(),
                settings,
            )
        }
    }
}

/// Approximate token sizes of the guardian's static prefix, its system prompt, per profile.
fn guardian_prefix_tokens(profile: Profile) -> u32 {
    match profile {
        Profile::Minimal => 1500,
        Profile::Full => 6000,
    }
}

/// Says so when the guardian's model caches nothing below a length its prefix does not reach,
/// which would leave the cache markers a silent no-op.
fn cache_floor_notice(handle: &ModelHandle, config: &Config, profile: Profile) -> Option<String> {
    if !handle.kind.provider().accepts_prompt_caching() {
        return None;
    }
    let account = config.accounts.get(&handle.reference.account)?;
    if !PromptCaching::of(account).enabled {
        return None;
    }
    let minimum = min_cacheable_tokens(handle.kind.as_str(), &handle.reference.model)?;
    (minimum > guardian_prefix_tokens(profile)).then(|| {
        format!(
            "guardian model {} caches prompts of {minimum} tokens or more, longer than its \
             prefix, so its cache markers have no effect; a model with a lower minimum caches it",
            handle.reference
        )
    })
}

fn mode_notifier(approver: Arc<dyn Approver>, label: String) -> crate::guardian::Notifier {
    Arc::new(move |notice| {
        match notice {
            ModeNotice::Schema => approver.notice(&format!(
                "guardian model {label} has no tool support, so its verdicts use the schema-constrained output path"
            )),
            ModeNotice::Incapable(reason) => approver.warn(&format!(
                "guardian model {label} {reason}: every guardian-gated call is denied until the guardian model is changed"
            )),
        }
    })
}

/// Resolves the guardian's output transport in the background so a notice reaches the user at
/// startup. A call never waits on this: it resolves the transport itself when it needs it.
pub(crate) fn warm_output_mode(guardian: &Arc<Guardian>) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        let guardian = guardian.clone();
        runtime.spawn(async move {
            // The outcome is reported through the notifier and re-derived per call.
            let _ = guardian.resolve_mode().await;
        });
    }
}

/// The default address of a local Ollama daemon.
const OLLAMA_URL: &str = "http://localhost:11434";

/// What a reader is built from: the config and the places a hosted account's key comes from.
struct ReaderSources<'a> {
    config: &'a Config,
    env: crate::core::config::EnvLookup<'a>,
    data_dir: &'a std::path::Path,
    profile: Profile,
    timeout: std::time::Duration,
}

/// The reader of one `<account>/<model>`: an account of kind `ollama` is a daemon to ask by its
/// `base_url`, one of kind `openrouter` a hosted `/v1/systemone` model asked with its key.
fn build_reader(sources: &ReaderSources<'_>, reference: &str) -> Result<Reader, RuntimeError> {
    let ReaderSources {
        config,
        env,
        data_dir,
        profile,
        timeout,
    } = sources;
    let (account, model) = reference
        .split_once('/')
        .ok_or_else(|| RuntimeError::new(format!("`{reference}` is not `<account>/<model>`")))?;
    let account_config = config.accounts.get(account);
    let network = config.loaded_network(Some(account)).map_err(|e| {
        RuntimeError::caused(format!("the network settings of account `{account}`"), e)
    })?;
    let client = crate::core::transport::reqwest_client(&network)?;
    if let Some(hosted) = account_config
        .filter(|a| crate::core::config::backend_of(a.kind) == Some(BackendKind::SystemOne))
    {
        let endpoint = crate::core::config::systemone_endpoint(hosted)
            .map_err(|e| RuntimeError::new(format!("the base_url of account `{account}`: {e}")))?;
        let stored = crate::core::credentials::Credentials::load(data_dir)
            .map_err(|e| RuntimeError::caused("the stored credentials", e))?;
        let key = crate::core::config::screen_key(account, hosted, env, &stored, true)
            .map_err(RuntimeError::new)?;
        return Ok(Reader::systemone(
            client,
            SystemOneSettings {
                endpoint,
                model: model.to_string(),
                api_key: key.into(),
                profile: *profile,
                timeout: *timeout,
            },
        ));
    }
    let context_tokens = account_config.map_or(
        crate::core::config::DEFAULT_OLLAMA_CONTEXT_TOKENS,
        Account::ollama_context_tokens,
    );
    let base = account_config
        .and_then(|a| a.base_url.as_deref())
        .filter(|url| !url.is_empty())
        .unwrap_or(OLLAMA_URL);
    // `join` replaces the last path segment unless the base ends in a slash.
    let endpoint = url::Url::parse(&format!("{}/", base.trim_end_matches('/'))).map_err(|e| {
        RuntimeError::caused(
            format!("the base_url of account `{account}` is not a URL"),
            e,
        )
    })?;
    Ok(Reader::new(
        client,
        ReaderSettings {
            endpoint,
            model: model.to_string(),
            context_tokens,
            profile: *profile,
            timeout: *timeout,
        },
    ))
}

/// The composition `[guardian.composition]` configures, or `None` when it is not configured.
pub fn build_composition(
    config: &Config,
    profile: Profile,
    env: crate::core::config::EnvLookup<'_>,
    data_dir: &std::path::Path,
) -> Result<Option<CompositionStage>, RuntimeError> {
    let Some(composition) = &config.guardian.composition else {
        return Ok(None);
    };
    let spec = composition
        .spec(&config.accounts)
        .map_err(|e| RuntimeError::caused("the guardian composition is not valid", e))?;
    let timeout = std::time::Duration::from_millis(composition.timeout_ms);
    let models = spec
        .read_models()
        .map_err(|e| RuntimeError::caused("the guardian composition is not valid", e))?;
    let sources = ReaderSources {
        config,
        env,
        data_dir,
        profile,
        timeout,
    };
    let readers = models
        .iter()
        .map(|model| Ok((model.clone(), build_reader(&sources, model)?)))
        .collect::<Result<Vec<_>, RuntimeError>>()?;
    let label = if models.is_empty() {
        "script".to_owned()
    } else {
        models.into_iter().collect::<Vec<_>>().join(",")
    };
    let shadow = spec.shadow;
    let compiled = Composition::compile(spec, readers)
        .map_err(|e| RuntimeError::caused("the guardian composition is not valid", e))?;
    Ok(Some(CompositionStage {
        composition: Arc::new(compiled),
        label,
        shadow,
    }))
}

/// Every agent type a session has: the built-in ones, user agent files, `[agents.types]`
/// entries, and a repository's agent files last. Later definitions of a name replace earlier
/// ones, and a repository's can only have narrowed.
///
/// A role a type names must be one the user defined. In a user file or `[agents.types]` an
/// undefined one is an error; in a repository's or a plugin's file it is a warning, and the type
/// runs on the session model, since a role names no endpoint and the repository cannot define it.
pub fn build_agent_types(
    config: &Config,
    extensions: &Extensions,
    roles: &Roles,
) -> Result<(AgentTypes, Vec<Notice>), RuntimeError> {
    build_agent_types_with(config, extensions, roles, &[])
}

/// [`build_agent_types`] with the agents a host program defined for the session, which replace a
/// type of the same name from any file.
pub fn build_agent_types_with(
    config: &Config,
    extensions: &Extensions,
    roles: &Roles,
    session: &[AgentType],
) -> Result<(AgentTypes, Vec<Notice>), RuntimeError> {
    let mut types = AgentTypes::builtin();
    let mut warnings = Vec::new();
    if config.agents.teams {
        types.enable_teams();
    }
    for agent in extensions
        .agent_types
        .iter()
        .filter(|t| matches!(t.origin, TypeOrigin::UserFile(_)))
    {
        check_type_roles(agent, roles)?;
        types.insert(agent.clone());
    }
    for (name, ty) in &config.agents.types {
        let model = match &ty.model {
            Some(model) => Some(ModelSpec::from_entries(model.entries()).map_err(|why| {
                RuntimeError::new(format!("[agents.types.{name}] `model`: {why}"))
            })?),
            None => None,
        };
        let agent = AgentType {
            name: name.clone(),
            description: format!("{name} (configured)"),
            prompt: None,
            tools: ty.tools.clone(),
            disallowed: Vec::new(),
            model,
            mode: match ty.mode {
                None | Some(AgentMode::Inherit) => ModeSetting::Inherit,
                Some(AgentMode::Manual) => ModeSetting::Manual,
                Some(AgentMode::DontAsk) => ModeSetting::DontAsk,
            },
            effort: ty.effort,
            origin: TypeOrigin::Config,
            inherits_context: false,
        };
        check_type_roles(&agent, roles)?;
        types.insert(agent);
    }
    for agent in extensions.agent_types.iter().filter(|t| {
        matches!(
            t.origin,
            TypeOrigin::ProjectFile(_) | TypeOrigin::PluginFile(_)
        )
    }) {
        let mut agent = agent.clone();
        if let Err(why) = check_type_roles(&agent, roles) {
            let file = match &agent.origin {
                TypeOrigin::ProjectFile(path) | TypeOrigin::PluginFile(path) => {
                    path.display().to_string()
                }
                _ => agent.name.clone(),
            };
            warnings.push(Notice::warning(
                format!("Agent file {file} names a model role you have not defined"),
                Some(format!(
                    "{why}; the agent runs on the session model until you define it"
                )),
            ));
            agent.model = None;
        }
        types.insert(agent);
    }
    for agent in session {
        check_type_roles(agent, roles)?;
        types.insert(agent.clone());
    }
    Ok((types, warnings))
}

/// The session's agent types and its state, one after the other: the state derives from the
/// types, so `new` gets both from one call.
pub(super) fn session_types_and_state(
    setup: &mut AgentSetup,
    tree: &Arc<AgentTree>,
    mode: ModeCell,
) -> Result<(Arc<Live<AgentTypes>>, Arc<SessionState>), RuntimeError> {
    let agent_types = session_agent_types(setup)?;
    let state = session_state(setup, tree, mode, &agent_types);
    Ok((agent_types, state))
}

/// The session's agent types, built against its model roles. The warnings about a repository's
/// agent files join the startup warnings.
pub(super) fn session_agent_types(
    setup: &mut AgentSetup,
) -> Result<Arc<Live<AgentTypes>>, RuntimeError> {
    let roles = Roles::from_config(&setup.config)
        .map_err(|e| RuntimeError::caused("invalid model roles", e))?;
    let (types, warnings) = build_agent_types_with(
        &setup.config,
        &setup.extensions,
        &roles,
        &setup.session_agents,
    )?;
    setup.startup_warnings.extend(warnings);
    Ok(Arc::new(Live::new(types)))
}

/// Whether the role or list a type's `model` names resolves against the user's roles.
fn check_type_roles(agent: &AgentType, roles: &Roles) -> Result<(), RuntimeError> {
    match &agent.model {
        Some(spec @ (ModelSpec::Named(_) | ModelSpec::List(_))) => roles
            .entries_of(spec)
            .map(|_| ())
            .map_err(|why| RuntimeError::new(format!("agent type `{}`: {why}", agent.name))),
        _ => Ok(()),
    }
}

/// The session's tree limits. `FONTAINE_KILL_GRACE_MS` is a test knob (positive integer
/// milliseconds, anything else ignored) that shortens how long a killed child is waited for; the
/// settle bound keeps the production ratio to the grace so it still covers it.
pub(super) fn agent_limits(config: &Config, env: crate::core::config::EnvLookup<'_>) -> Limits {
    use crate::agents::budget::Budget;
    let mut kill = Limits::default();
    if let Some(grace) = env("FONTAINE_KILL_GRACE_MS")
        .and_then(|v| v.into_string().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(std::time::Duration::from_millis)
    {
        kill.kill_grace = grace;
        kill.kill_settle = grace + grace / 6;
    }
    Limits {
        kill_grace: kill.kill_grace,
        kill_settle: kill.kill_settle,
        max_parallel: config.agents.max_parallel,
        subagent: Budget {
            tokens: config.agents.subagent_token_budget,
            cost_usd: config.agents.subagent_cost_budget_usd,
        },
        session: Budget {
            tokens: config.agents.session_token_budget,
            cost_usd: config.agents.session_cost_budget_usd,
        },
        ..Limits::default()
    }
}

/// The session's agent tree. The ledger of a resumed session anchors the id counter, so new ids
/// never collide with the per-agent logs a previous process persisted, and the taken names, so a
/// name is never reused.
///
/// The mode cell and the tool server are made first because the tree reads the root's mode and
/// tools from them; the teams, lifecycle gate and runner, which hold the session state that holds
/// the tree, are wired afterwards.
pub(super) fn agent_tree(setup: &AgentSetup) -> TreeParts {
    let view = setup.session.ledger.view();
    let mode = mode_cell(setup.mode);
    let tool_server = ToolServer::new().run();
    let child_tools = ToolServer::new().run();
    let tools = tool_server.clone();
    // The tree reports through the approver the surface gave, not the session's wrapper of it,
    // which holds the tree.
    let approver = setup.approver.clone();
    let tree = AgentTree::builder(agent_limits(&setup.config, &*setup.env), view.next_agent)
        .seed_names(view.agents.iter().map(|agent| agent.name.clone()))
        .warn(move |message| approver.warn(message))
        .root_mode(root_mode_source(&mode))
        .root_tools(move || {
            tools
                .toolset()
                .names()
                .map(str::to_owned)
                .collect::<Vec<String>>()
        })
        .root_model(setup.models.main.reference.to_string())
        .late_session_wiring()
        .build();
    TreeParts {
        tree: Arc::new(tree),
        mode,
        tool_server,
        child_tools,
    }
}

/// What `agent_tree` builds for the session around the tree.
pub(super) struct TreeParts {
    pub(super) tree: Arc<AgentTree>,
    pub(super) mode: ModeCell,
    pub(super) tool_server: ToolServerHandle,
    /// The tools only a subagent holds, cut into the child's own toolset by name.
    pub(super) child_tools: ToolServerHandle,
}

/// What the ledger says about the agents an earlier process of the session spawned, in spawn
/// order, each with whether it last ended `done`.
fn rebuild_records(session: &Session) -> Vec<(RebuildRecord, bool)> {
    session
        .ledger
        .view()
        .agents
        .iter()
        .map(|agent| {
            (
                RebuildRecord {
                    id: agent.id.clone(),
                    name: agent.name.clone(),
                    parent: agent.parent.clone(),
                    agent_type: agent.agent_type.clone(),
                    model: agent.model.clone(),
                },
                agent.ended.as_deref() == Some("done"),
            )
        })
        .collect()
}

/// Brings back the agents of an earlier process of the session that had not ended for good, as
/// idle nodes. Call once the root's tools and posture are wired.
pub(super) fn rebuild_agents(
    state: &Arc<SessionState>,
    session: &Session,
    tree: &AgentTree,
    types: &AgentTypes,
) {
    let records = rebuild_records(session);
    tree.rebuild(&records, types);
    // Restrictions guard a node from its first call, before its handle exists: an ancestor
    // still handle-less must not let the walk skip it, so they are installed at rebuild and
    // not left for handle assembly.
    let keep = revivable_ids(&records, types);
    for (record, _) in records.iter().filter(|(r, _)| keep.contains(&r.id)) {
        let Some(agent_type) = types.get(&record.agent_type) else {
            continue;
        };
        state.set_child_restrictions(
            &record.id,
            crate::core::child_runner::restrictions(agent_type),
        );
    }
}

/// The permission state of a new session: its scope, rules, guardian and the agent tree.
pub(super) fn session_state(
    setup: &AgentSetup,
    tree: &Arc<AgentTree>,
    mode: ModeCell,
    agent_types: &Arc<Live<AgentTypes>>,
) -> Arc<SessionState> {
    let permissions = &setup.config.permissions;
    let (environment, rules) = setup.config.effective_auto_mode();
    let sources = Sources::for_launch(
        setup.config_dir.clone(),
        setup.home.clone(),
        &setup.roots,
        permissions.deny.iter().map(|r| r.rule.clone()).collect(),
    );
    let scope = sources.scope.clone();
    let launch = instructions::load(&sources);
    let telemetry = &setup.config.telemetry;
    let state = Arc::new(SessionState::new(StateParams {
        session_id: setup.session.id.clone(),
        mode,
        scope,
        deny: permissions.deny.clone(),
        ask: permissions.ask.clone(),
        allow: permissions.allow.clone(),
        ledger: setup.session.ledger.clone(),
        audit: setup.session.audit.clone(),
        approver: setup.approver.clone(),
        home: setup.home.clone(),
        protected_dirs: [&setup.config_dir, &setup.data_dir]
            .into_iter()
            .map(|dir| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()))
            .collect(),
        scratch: setup.scratch.clone(),
        memory_root: setup.memory_root.clone(),
        guardian: {
            let guardian = Arc::new(build_guardian_telling(
                setup.models.guardian.as_ref(),
                &setup.config,
                setup.guardian_profile,
                Some(&setup.approver),
            ));
            warm_output_mode(&guardian);
            guardian
        },
        auto: AutoContext {
            environment,
            rules,
            project_instructions: project_instructions(&instructions::guardian_order(
                &launch.files,
            )),
        },
        agents: tree.clone(),
        agent_types: agent_types.clone(),
        reveal_mcp_names: telemetry.enabled && telemetry.log_tool_details,
        effort: setup.config.effort,
        retry: setup.config.retry.policy(),
        auto_edits: AutoEdits {
            tracked: permissions.auto_tracked_edits,
            scratch: permissions.auto_scratch_writes,
            shell: permissions.auto_shell_edits,
        },
    }));
    state.wire_usage_pause();
    state
}

/// What the session state needs before the agent is built: the AFK backstop on the approver, which
/// every approver call site after this one (the pipeline's, children's and questions') passes, the
/// AFK stretch and the composition.
fn configure_state(setup: &mut AgentSetup, state: &Arc<SessionState>) {
    setup.approver = Arc::new(AfkApprover::new(setup.approver.clone(), state.clone()));
    start_afk(setup, state);
    attach_composition(state, setup);
}

/// Sets the AFK ceiling and, for a session asked to start in AFK, enters AFK mode before the agent is built, so its
/// prompt already carries the AFK guidance.
fn start_afk(setup: &AgentSetup, state: &SessionState) {
    state.afk.set_ceiling(setup.config.afk.ceiling());
    if setup.afk
        && let Err(why) = state.set_mode(
            crate::core::config::PermissionMode::Afk,
            crate::core::afk_report::AfkSource::Cli,
            None,
        )
    {
        setup
            .approver
            .warn(&format!("starting in AFK mode was not applied: {why}"));
    }
}

/// Puts the configured composition on the state. One that cannot be built is reported and left
/// off.
fn attach_composition(state: &SessionState, setup: &AgentSetup) {
    match build_composition(
        &setup.config,
        setup.guardian_profile,
        &*setup.env,
        &setup.data_dir,
    ) {
        Ok(stage) => {
            // Best-effort: a reader that never loads already reaches the user as an
            // unavailable warning on its first call.
            if let (Some(stage), Ok(runtime)) = (&stage, tokio::runtime::Handle::try_current()) {
                let composition = stage.composition.clone();
                runtime.spawn(async move {
                    let _ = composition.warm_up().await;
                });
            }
            state.set_composition(stage)
        }
        Err(e) => setup
            .approver
            .warn(&format!("the guardian composition is off: {}", chain(&e))),
    }
}

/// What stands between the model and its tools, built together because the result pipeline
/// carries the instruction stage.
pub(super) struct Gates {
    pub(super) pipeline: Arc<PermissionPipeline>,
    pub(super) retained: Setup,
    pub(super) instruction_stage: Arc<InstructionStage>,
    pub(super) results: Arc<ResultPipeline>,
    pub(super) llm_scanner: Option<Arc<RwLock<Backend>>>,
    /// `None` when `[agents] teams = false`.
    pub(super) teams: Option<Arc<Teams>>,
    pub(super) subagents: Arc<dyn LifecycleGate>,
}

pub(super) fn gates(
    setup: &mut AgentSetup,
    tree: &Arc<AgentTree>,
    state: &Arc<SessionState>,
) -> Result<Gates, RuntimeError> {
    configure_state(setup, state);
    super::warn_if_no_search(setup);
    super::warn_if_provider_injects(setup);
    let mut retained = retained(setup, state)?;
    let HookStages {
        pipeline,
        post,
        post_failure,
        lifecycle,
        plugins,
        elicitation,
        teams,
        subagents,
    } = permission_pipeline(setup, state, &retained.hook_deps)?;
    retained.lifecycle = lifecycle;
    retained.plugin_hooks = plugins.clone();
    retained.elicitation_hooks = elicitation;
    retained
        .jobs
        .set_sink(Arc::new(TreeJobs { tree: tree.clone() }));
    let instruction_stage = instruction_stage(setup, state);
    let (results, llm_scanner) = result_pipeline(
        setup.scanner.backend.take(),
        &setup.config,
        tree,
        state,
        PostHookStage::new(post, state.clone())
            .with_failure_hooks(post_failure)
            .with_plugins(plugins)
            .bare(setup.bare),
        // A bare session never attaches nested instruction files to a result.
        (!setup.bare).then_some(&instruction_stage),
        retained.lsp.is_active().then(|| DiagnosticsStage {
            servers: retained.lsp.clone(),
            workspace: super::lsp::workspace(state),
        }),
    );
    Ok(Gates {
        pipeline,
        retained,
        instruction_stage,
        results,
        llm_scanner,
        teams,
        subagents,
    })
}

/// Queues a job's news in the inbox of the agent that started it; for the main conversation,
/// that is where the surface that runs turns finds it.
struct TreeJobs {
    tree: Arc<AgentTree>,
}

impl JobSink for TreeJobs {
    fn post(&self, note: JobNote) {
        if note.owner == ROOT_AGENT {
            self.tree
                .post_to_root(&note.job, NotificationKind::Job, note.text);
        } else {
            self.tree
                .push(&note.owner, &note.job, NotificationKind::Job, note.text);
        }
    }
}

/// The stage that brings nested instruction files into tool results, wired to the session's
/// `/clear` and compaction so the main agent receives them again afterwards.
pub(super) fn instruction_stage(
    setup: &AgentSetup,
    state: &Arc<SessionState>,
) -> Arc<InstructionStage> {
    let stage = Arc::new(InstructionStage::new(
        Sources::for_state(state, &setup.config_dir, setup.home.as_deref()),
        setup.approver.clone(),
    ));
    let on_reset = stage.clone();
    setup
        .session
        .on_context_reset(Arc::new(move || on_reset.reset_main()));
    stage
}

/// Turns teams on: the task board, loaded from an earlier process of the session if it saved
/// one, and the quality gates over the user's hooks.
fn start_teams(
    setup: &AgentSetup,
    state: &Arc<SessionState>,
    revivable: &HashSet<String>,
    task_completed: Vec<UserHook>,
    task_created: Vec<UserHook>,
    teammate_idle: Vec<UserHook>,
    plugins: &LivePlugins,
) -> Arc<Teams> {
    let store = Arc::new(SessionTasks::new(
        &setup.session.dir,
        setup.approver.clone(),
    ));
    let boards = Boards::restore(Some(store.clone()), store.load(), revivable);
    let gate = Arc::new(
        TeamGate::new(
            task_completed,
            teammate_idle,
            state.clone(),
            setup.approver.clone(),
        )
        .with_task_created(task_created)
        .with_plugins(plugins.clone()),
    );
    Arc::new(Teams::new(boards, gate).headless(setup.headless))
}

/// What the user's hooks build: the pre-tool pipeline, the post-tool hooks the result pipeline
/// runs, and the lifecycle hooks the runtime fires.
pub(super) struct HookStages {
    pub(super) pipeline: Arc<PermissionPipeline>,
    pub(super) post: Vec<UserHook>,
    pub(super) post_failure: Vec<UserHook>,
    pub(super) lifecycle: LifecycleHooks,
    /// The hooks plugins bring, which a reload swaps.
    pub(super) plugins: LivePlugins,
    pub(super) elicitation: Vec<Arc<dyn crate::core::permissions::ElicitationHook>>,
    /// The task boards and quality gates; `None` when teams are off.
    pub(super) teams: Option<Arc<Teams>>,
    /// The subagent lifecycle hooks, which the session wires into the agent tree.
    pub(super) subagents: Arc<dyn LifecycleGate>,
}

/// The one client every `http` hook posts with. Always built, so a plugin loaded later in the
/// session can bring an `http` hook; a failure is told only when a hook needs the client now.
fn hook_client(
    setup: &AgentSetup,
    network: &crate::tools::tls::LoadedNetwork,
) -> Option<reqwest::Client> {
    match crate::tools::tls::build_client(network, reqwest::Client::builder) {
        Ok(client) => Some(client),
        Err(e) => {
            if setup
                .config
                .hooks
                .all()
                .any(|hook| hook.kind == crate::core::config::HandlerKind::Http)
            {
                setup.approver.warn(&format!(
                    "http hooks cannot run: the HTTP client could not be built: {}",
                    chain(&e)
                ));
            }
            None
        }
    }
}

/// What a hook handler needs, kept for the session so a reload can build the plugin hooks again.
fn hook_deps(
    setup: &AgentSetup,
    state: &Arc<SessionState>,
    network: &crate::tools::tls::LoadedNetwork,
) -> HookDeps {
    let hook_process = Arc::new(HookProcess {
        scrub_env: setup.scrub_env.clone(),
        set_env: tools::subprocess_env(&setup.config),
        shell: super::command_shell(&setup.posix, &setup.git_bash, &setup.powershell),
        project_dir: setup.roots[0].clone(),
    });
    let usage_state = state.clone();
    HookDeps {
        process: hook_process,
        http: hook_client(setup, network),
        env: setup.env.clone(),
        guardian: Arc::new(RwLock::new(setup.models.guardian.clone())),
        approver: setup.approver.clone(),
        usage: Some(Arc::new(move |agent, usage, answered| {
            let guardian = usage_state.guardian();
            usage_state.usage.record(
                UsageRecord::new(
                    UsageSource::Guardian,
                    agent,
                    usage,
                    &Served::direct(guardian.label()),
                    guardian.settings().cost,
                )
                .answered(answered),
            );
        })),
        pause: Some(state.usage.pause().clone()),
    }
}

pub(super) fn permission_pipeline(
    setup: &AgentSetup,
    state: &Arc<SessionState>,
    deps: &HookDeps,
) -> Result<HookStages, RuntimeError> {
    let guardian = &deps.guardian;
    let plugins: LivePlugins = Arc::new(Live::new(
        user_hooks::build_layer(
            &setup.config,
            setup.project_executables,
            deps,
            HookLayer::Plugin,
        )
        .map_err(|e| RuntimeError::caused("invalid [[hooks]] settings", e))?,
    ));
    let mut hooks = user_hooks::build_layer(
        &setup.config,
        setup.project_executables,
        deps,
        HookLayer::Frozen,
    )
    .map_err(|e| RuntimeError::caused("invalid [[hooks]] settings", e))?;
    // The host's hooks join the frozen ones; they are never trusted to allow, so they tighten.
    for callback in &setup.callback_hooks {
        hooks.add(
            callback.event,
            user_hooks::UserHook::callback(callback, deps),
        );
    }
    let teams = setup.config.agents.teams;
    for warning in hooks.warnings(teams) {
        setup.approver.warn(&warning);
    }
    let teams = teams.then(|| {
        let revivable = revivable_ids(&rebuild_records(&setup.session), &state.agent_types())
            .into_iter()
            .collect();
        start_teams(
            setup,
            state,
            &revivable,
            std::mem::take(&mut hooks.task_completed),
            std::mem::take(&mut hooks.task_created),
            std::mem::take(&mut hooks.teammate_idle),
            &plugins,
        )
    });
    // Installed even when no hook exists yet: a plugin loaded later can bring one.
    let subagents = SubagentGate::new(
        std::mem::take(&mut hooks.subagent_start),
        std::mem::take(&mut hooks.subagent_stop),
        state.clone(),
        setup.approver.clone(),
    )
    .with_plugins(plugins.clone())
    .bare(setup.bare);
    let subagents: Arc<dyn LifecycleGate> = Arc::new(subagents);
    let pipeline = Arc::new(PermissionPipeline::new(PipelineParams {
        state: state.clone(),
        approver: setup.approver.clone(),
        human: setup.human_channel,
        hooks: hooks.pre,
        denied_hooks: hooks.denied,
        plugin_hooks: plugins.clone(),
        allow_extra: setup.config.shell_preclassifier_allow_extra.clone(),
        user_config: setup.user_config.clone(),
    }));
    Ok(HookStages {
        pipeline,
        post: hooks.post,
        post_failure: hooks.post_failure,
        lifecycle: LifecycleHooks::builder(
            std::mem::take(&mut hooks.lifecycle),
            state.clone(),
            setup.approver.clone(),
        )
        .with_plugins(plugins.clone())
        .with_guardian(guardian.clone())
        .bare(setup.bare)
        .build(),
        plugins,
        elicitation: std::mem::take(&mut hooks.elicitation),
        teams,
        subagents,
    })
}

/// The stages every tool result passes through, and the `llm` scanner's slot when that is the
/// scanner in use.
pub(super) fn result_pipeline(
    backend: Option<Backend>,
    config: &Config,
    tree: &Arc<AgentTree>,
    state: &Arc<SessionState>,
    post_hooks: PostHookStage,
    instructions: Option<&Arc<InstructionStage>>,
    diagnostics: Option<DiagnosticsStage>,
) -> (Arc<ResultPipeline>, Option<Arc<RwLock<Backend>>>) {
    let mut results = ResultPipeline::new().with_stage(
        StageKind::Notifications,
        Arc::new(NotificationStage { tree: tree.clone() }),
    );
    if let Some(instructions) = instructions {
        results = results.with_stage(StageKind::Instructions, instructions.clone());
    }
    if let Some(stage) = diagnostics {
        results = results.with_stage(StageKind::Diagnostics, Arc::new(stage));
    }
    let mut llm_scanner = None;
    if let Some(backend) = backend {
        let mut stage = ScannerStage::new(backend);
        if config.guardian.scanner == crate::core::config::Scanner::Llm {
            llm_scanner = Some(stage.handle());
            stage = stage.with_pause(state.usage.pause().clone());
        }
        results = results.with_stage(StageKind::Scanner, Arc::new(stage));
    }
    if !post_hooks.is_empty() {
        results = results.with_stage(StageKind::PostToolUse, Arc::new(post_hooks));
    }
    let results = results.with_stage(
        StageKind::Outcome,
        Arc::new(crate::core::tool_outcome::OutcomeStage {
            state: state.clone(),
        }),
    );
    (Arc::new(results), llm_scanner)
}

/// The parts of the setup a rebuild needs again.
pub(super) fn retained(
    setup: &AgentSetup,
    state: &Arc<SessionState>,
) -> Result<Setup, RuntimeError> {
    let network = setup
        .config
        .loaded_network(None)
        .map(Arc::new)
        .map_err(|e| RuntimeError::caused("invalid [network] settings", e))?;
    let (roles, role_chains) = match &setup.switcher {
        Some(switcher) => (switcher.shared_roles(), switcher.role_chains().clone()),
        None => (
            Arc::new(
                Roles::from_config(&setup.config)
                    .map_err(|e| RuntimeError::caused("invalid model roles", e))?,
            ),
            Arc::new(RoleChains::default()),
        ),
    };
    let hook_deps = hook_deps(setup, state, &network);
    Ok(Setup {
        network,
        roles,
        role_chains,
        explicit_budget_cap: setup.explicit_budget_cap,
        max_output_tokens: setup.config.max_output_tokens,
        config_dir: setup.config_dir.clone(),
        home: setup.home.clone(),
        data_dir: setup.data_dir.clone(),
        scrub_env: setup.scrub_env.clone(),
        posix: setup.posix.clone(),
        git_bash: setup.git_bash.clone(),
        powershell: setup.powershell.clone(),
        system_prompt: setup.system_prompt.clone(),
        append_system_prompt: setup.append_system_prompt.clone(),
        json_schema: setup.json_schema.clone(),
        user_config: setup.user_config.clone(),
        switcher: setup
            .switcher
            .clone()
            .map(|switcher| Arc::new(RwLock::new(switcher))),
        project_executables: setup.project_executables,
        confirm_project_servers: setup.confirm_project_servers,
        scheduling: setup.scheduling,
        headless: setup.headless,
        human: setup.human_channel,
        session_agents: setup.session_agents.clone(),
        host_mcp: setup.host_mcp.clone(),
        host_tools: setup.host_tools.clone(),
        root_tools: setup.root_tools.clone(),
        bare: setup.bare,
        bare_hook_warned: std::sync::atomic::AtomicBool::new(false),
        env: setup.env.clone(),
        searxng: Arc::default(),
        jobs: Arc::default(),
        shell_spill: super::mcp::shell_spill(state.scratch.as_deref(), {
            let approver = setup.approver.clone();
            Arc::new(move |message: &str| approver.warn(message))
        }),
        shell_cwd: ShellCwd::default(),
        lsp: super::lsp::build(&setup.config, state, setup.env.clone()),
        store: setup.session.store(),
        hook_deps,
        // The hooks replace these once they are built.
        plugin_hooks: Arc::default(),
        elicitation_hooks: Vec::new(),
        lifecycle: LifecycleHooks::new(Default::default(), state.clone(), setup.approver.clone()),
    })
}

/// What the subagent runner borrows from the session being built.
pub(super) struct ChildDeps<'a> {
    retained: &'a Setup,
    state: &'a Arc<SessionState>,
    approver: &'a Arc<dyn Approver>,
    steering: &'a Steering,
    results: &'a Arc<ResultPipeline>,
    extensions: &'a Arc<Live<Extensions>>,
}

impl<'a> ChildDeps<'a> {
    pub(super) fn new(
        retained: &'a Setup,
        state: &'a Arc<SessionState>,
        approver: &'a Arc<dyn Approver>,
        steering: &'a Steering,
        results: &'a Arc<ResultPipeline>,
        extensions: &'a Arc<Live<Extensions>>,
    ) -> Self {
        Self {
            retained,
            state,
            approver,
            steering,
            results,
            extensions,
        }
    }
}

/// The main model slot and the tool server the root agent and its subagents share, the runner
/// that starts the subagents, and the kill switches the runner and the tools both take.
pub(super) fn subagent_support(
    deps: &ChildDeps<'_>,
    tool_server: &ToolServerHandle,
    child_tools: &ToolServerHandle,
    models: &Models,
    config: &Config,
    mcp: &super::mcp_supervisor::McpServers,
) -> (
    Arc<RwLock<MainModel>>,
    Arc<CoreChildRunner>,
    Arc<KillSwitches>,
) {
    let main = Arc::new(RwLock::new(MainModel {
        handle: models.main.clone(),
        chain: models.main_chain.clone(),
        listing: models.main_listing.clone(),
    }));
    let kills = Arc::new(KillSwitches::new());
    let runner = child_runner(
        deps,
        tool_server,
        child_tools,
        &main,
        config.telemetry.records_content(),
        &kills,
        mcp,
    );
    (main, runner, kills)
}

/// Hands the tree the collaborators that hold the session state: the teams, the lifecycle gate
/// and the runner. Nothing reads them before this runs.
pub(super) fn wire_session(tree: &AgentTree, gates: &Gates, runner: &Arc<CoreChildRunner>) {
    let revival: Arc<dyn crate::agents::runner::ChildRunner> = runner.clone();
    tree.wire_session(crate::agents::tree::SessionWiring {
        teams: gates.teams.clone(),
        lifecycle: gates.subagents.clone(),
        runner: Some(Arc::downgrade(&revival)),
    });
}

/// The runner that starts subagents on the session's tools and models.
fn child_runner(
    deps: &ChildDeps<'_>,
    tool_server: &ToolServerHandle,
    child_tools: &ToolServerHandle,
    main: &Arc<RwLock<MainModel>>,
    record_content: bool,
    kills: &Arc<KillSwitches>,
    mcp: &super::mcp_supervisor::McpServers,
) -> Arc<CoreChildRunner> {
    let ChildDeps {
        retained,
        state,
        approver,
        steering,
        results,
        extensions,
    } = *deps;
    let preamble_extensions = extensions.clone();
    let preamble_state = state.clone();
    let preamble_config_dir = retained.config_dir.clone();
    let preamble_home = retained.home.clone();
    let preamble_system = retained.system_prompt.clone();
    let preamble_posix_shell = super::posix_shell(&retained.git_bash);
    let preamble_bare = retained.bare;
    Arc::new(CoreChildRunner {
        context: Arc::new(ChildContext {
            state: state.clone(),
            tool_server: tool_server.clone(),
            child_tools: child_tools.clone(),
            main: main.clone(),
            switcher: retained.switcher.clone(),
            roles: retained.roles.clone(),
            chains: retained.role_chains.clone(),
            explicit_budget_cap: retained.explicit_budget_cap,
            max_output_tokens: retained.max_output_tokens,
            preamble: Arc::new(move |agent_type: &AgentType, holds_skill: bool| {
                let roots: Vec<PathBuf> = preamble_state.scope().roots().to_vec();
                let instructions = if preamble_bare {
                    Vec::new()
                } else {
                    let sources = Sources::for_state(
                        &preamble_state,
                        &preamble_config_dir,
                        preamble_home.as_deref(),
                    );
                    instructions::load(&sources).files
                };
                let skill_index = holds_skill
                    .then(|| skills::index(&preamble_extensions.get()))
                    .flatten();
                let layer = if agent_type.inherits_context {
                    prompt::fork_layer()
                } else {
                    prompt::subagent_layer(&agent_type.name, agent_type.prompt.as_deref())
                };
                prompt::assemble(&PromptParts {
                    roots: &roots,
                    scratch: preamble_state.scratch.as_deref(),
                    memory_root: preamble_state.memory_root.as_deref(),
                    system_prompt: preamble_system.as_deref(),
                    instructions: &instructions,
                    memory: None,
                    skill_index: skill_index.as_deref(),
                    scheduling: None,
                    mcp: None,
                    output_style: None,
                    append: Some(&layer),
                    afk: preamble_state.afk_on(),
                    posix_shell: preamble_posix_shell,
                })
            }),
            approver: approver.clone(),
            record_content,
            parent_context: ParentContext::default(),
            steering: steering.clone(),
            results: results.clone(),
            store: retained.store.clone(),
            kills: kills.clone(),
            jobs: retained.jobs.clone(),
            deferral: mcp.deferral.clone(),
            loaded: mcp.loaded.clone(),
        }),
    })
}

/// The session-wide settings that apply before anything is built.
pub(super) fn prepare(setup: &mut AgentSetup) {
    setup
        .session
        .set_autocompact_window(setup.config.context.autocompact_window);
    let approver = setup.approver.clone();
    crate::core::providers::warn::set_sink(move |message| approver.warn(message));
}

/// The loaded extensions with what is derived from them: the agent types and the skills.
pub(super) fn extension_runtimes(
    extensions: Extensions,
    state: &Arc<SessionState>,
    project_executables: bool,
) -> (Arc<Live<Extensions>>, Arc<SkillRuntime>) {
    let extensions = Arc::new(Live::new(extensions));
    let skills = Arc::new(SkillRuntime::new(
        extensions.clone(),
        state.clone(),
        project_executables,
    ));
    (extensions, skills)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagents_job_note_lands_in_its_inbox_and_not_the_roots() {
        let tree = Arc::new(AgentTree::builder(crate::agents::tree::Limits::default(), 1).build());
        let child = tree
            .reserve(
                ROOT_AGENT,
                "worker",
                "m",
                vec![],
                crate::agents::mode::Ladder::Manual,
            )
            .expect("a place for the child");
        let sink = TreeJobs { tree: tree.clone() };
        sink.post(JobNote {
            job: "job-1".into(),
            owner: child.clone(),
            text: "line".into(),
        });
        assert!(!tree.has_notifications(ROOT_AGENT));
        let queued = tree.take_notifications(&child);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind, NotificationKind::Job);
        sink.post(JobNote {
            job: "job-2".into(),
            owner: ROOT_AGENT.into(),
            text: "line".into(),
        });
        assert!(tree.has_notifications(ROOT_AGENT));
        assert!(!tree.has_notifications(&child));
    }

    #[test]
    fn unset_subagent_budgets_leave_the_child_uncapped() {
        let mut config = Config::defaults(PathBuf::from("."));
        let limits = agent_limits(&config, &|_| None);
        assert_eq!(limits.subagent.tokens, None);
        assert_eq!(limits.subagent.cost_usd, None);

        config.agents.subagent_token_budget = Some(50_000);
        config.agents.subagent_cost_budget_usd = Some(0.5);
        let limits = agent_limits(&config, &|_| None);
        assert_eq!(limits.subagent.tokens, Some(50_000));
        assert_eq!(limits.subagent.cost_usd, Some(0.5));
    }

    #[test]
    fn the_kill_grace_knob_scales_the_settle_bound_and_ignores_bad_values() {
        use std::time::Duration;
        let config = Config::defaults(PathBuf::from("."));
        let with = |value: &'static str| {
            agent_limits(&config, &move |name| {
                (name == "FONTAINE_KILL_GRACE_MS").then(|| value.into())
            })
        };
        let unset = agent_limits(&config, &|_| None);
        assert_eq!(unset.kill_grace, crate::tools::kills::KILL_GRACE);
        assert_eq!(unset.kill_settle, crate::tools::kills::KILL_SETTLE);

        let set = with("2000");
        assert_eq!(set.kill_grace, Duration::from_secs(2));
        assert_eq!(
            set.kill_settle,
            Duration::from_secs(2) + Duration::from_secs(2) / 6
        );
        for bad in ["0", "abc"] {
            let limits = with(bad);
            assert_eq!(limits.kill_grace, unset.kill_grace);
            assert_eq!(limits.kill_settle, unset.kill_settle);
        }
    }
}
