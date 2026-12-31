#![allow(dead_code)]

//! A whole `AgentRuntime` over scripted models, for tests that need the agent itself.

use std::sync::Arc;

use fontaine_sdk::core::agent::{AgentRuntime, AgentSetup, SessionOrigin};
use fontaine_sdk::core::config::{AccountKind, PermissionMode};
use fontaine_sdk::core::extensions::{self, LoadParams};
use fontaine_sdk::core::models::{
    CostBasis, GuardianChoice, GuardianModel, ModelHandle, ModelRef, Models, Switcher,
};
use fontaine_sdk::core::permissions::DenyAll;
use fontaine_sdk::core::session::Session;
use fontaine_sdk::core::turn::{Flow, TurnOutcome, TurnParams, run_turn};
use rig_core::completion::Usage;
use rig_core::driver::{Exchange, Model, Opening, Transport};
use rig_core::test_utils::{
    MockCompletionModel, MockFrame, MockRuntime, MockScript, MockStreamEvent, mock_final,
};

use super::World;

static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// A session id no other runtime in this process has used.
fn session_id() -> String {
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    format!("00000000-0000-4000-8000-{n:012}")
}

pub struct Built {
    pub runtime: AgentRuntime,
    pub main: MockCompletionModel,
}

/// Usage reported by a scripted mock turn.
pub fn usage() -> Usage {
    let mut usage = Usage::new();
    usage.input_tokens = Some(100);
    usage.output_tokens = Some(50);
    usage
}

/// A scripted turn that answers `words` and calls no tool.
pub fn text_turn(words: &str) -> Vec<MockStreamEvent> {
    vec![
        MockStreamEvent::Text(words.to_string()),
        MockStreamEvent::FinalResponse(mock_final(usage())),
    ]
}

/// A scripted root turn that starts a `worker` child with the task "dig into it".
pub fn spawn_call() -> Vec<MockStreamEvent> {
    vec![
        MockStreamEvent::ToolCall {
            id: "call-agent".into(),
            name: "agent".into(),
            arguments: serde_json::json!({"agent_type": "worker", "prompt": "dig into it"}),
            call_id: None,
        },
        MockStreamEvent::FinalResponse(mock_final(usage())),
    ]
}

/// A scripted child turn that hands `report` back, after `closing` text when it has some.
pub fn handback_turn(closing: Option<&str>, report: &str) -> Vec<MockStreamEvent> {
    let mut turn = Vec::new();
    if let Some(closing) = closing {
        turn.push(MockStreamEvent::Text(closing.to_string()));
    }
    turn.push(MockStreamEvent::ToolCall {
        id: "call-handback".into(),
        name: "subagent_handback".into(),
        arguments: serde_json::json!({"message": report}),
        call_id: None,
    });
    turn.push(MockStreamEvent::FinalResponse(mock_final(usage())));
    turn
}

/// Runs one headless root turn and asserts it ends with an answer.
pub async fn run_root_turn(built: &Built, prompt: &str) {
    built.runtime.begin_turn(prompt, false);
    let outcome = run_turn(
        TurnParams {
            served: Default::default(),
            can_fall_through: false,
            agent: &built.runtime.agent,
            state: &built.runtime.state,
            prompt: prompt.to_string(),
            attachments: Vec::new(),
            modalities: rig_core::catalog::Modalities::default(),
            max_turns: Some(5),
            cost: CostBasis::Billed,
            model: "scripted".to_string(),
            provider: "mock".to_string(),
            native_search: false,
            deferral: None,
            generation_options: None,
            max_tokens: None,
        },
        &mut |_| Flow::Continue,
    )
    .await;
    assert!(matches!(outcome, TurnOutcome::Answer(_)), "{outcome:?}");
}

/// The names of the tools advertised by a model request.
pub fn advertised(request: &rig_core::completion::CompletionRequest) -> Vec<String> {
    request
        .tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect()
}

/// Waits until the agent `id` is no longer running.
pub async fn until_ended(built: &Built, id: &str) {
    let tree = built.runtime.state.agents();
    for _ in 0..500 {
        if !tree.is_running(id) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{id} never ended");
}

/// A runtime in `world` whose main model answers `turns` and whose guardian is the main model.
pub fn build(
    world: &World,
    mode: PermissionMode,
    turns: Vec<Vec<MockStreamEvent>>,
    project_executables: bool,
) -> Built {
    build_with_scanner(world, mode, turns, project_executables, Default::default())
}

/// `build`, with the tool-result scanner as started.
pub fn build_with_scanner(
    world: &World,
    mode: PermissionMode,
    turns: Vec<Vec<MockStreamEvent>>,
    project_executables: bool,
    scanner: fontaine_sdk::core::scanner_stage::ScannerStart,
) -> Built {
    build_with_lookup(
        world,
        mode,
        turns,
        project_executables,
        scanner,
        Arc::new(|_| None),
    )
}

/// `build_with_scanner`, with the environment the runtime looks variables up in.
pub fn build_with_lookup(
    world: &World,
    mode: PermissionMode,
    turns: Vec<Vec<MockStreamEvent>>,
    project_executables: bool,
    scanner: fontaine_sdk::core::scanner_stage::ScannerStart,
    env: fontaine_sdk::core::agent::EnvLookup,
) -> Built {
    let main = MockCompletionModel::from_stream_turns(turns);
    let handle = ModelHandle::new(
        ModelRef::parse("test/mock").unwrap(),
        AccountKind::named("openai-compatible"),
        main.clone().into(),
    );
    let models = Models {
        main_chain: fontaine_sdk::core::model_roles::ModelChain::single(
            handle.clone().reference.clone(),
        ),
        main: handle.clone(),
        main_listing: fontaine_sdk::core::models::Listing::default(),
        guardian: Some(GuardianModel::Ready(handle)),
        guardian_choice: GuardianChoice::MainFallback,
        notices: Vec::new(),
    };
    let runtime = build_with_env(
        world,
        mode,
        models,
        None,
        project_executables,
        scanner,
        None,
        Arc::new(DenyAll),
        false,
        env,
    );
    Built { runtime, main }
}

/// The scripted transport with a reply document attached to every reply, as a provider's
/// transport that kept the reply body supplies it.
#[derive(Clone)]
pub struct DocumentRuntime {
    inner: MockRuntime,
    document: serde_json::Value,
}

impl Transport<MockScript> for DocumentRuntime {
    fn send(
        &self,
        request: <MockScript as rig_core::wire::Wire>::Payload,
        exchange: Exchange,
    ) -> Opening<MockFrame> {
        let opening = self.inner.send(request, exchange);
        let document = self.document.clone();
        Opening::new(async move { Ok(opening.await?.with_document(document)) })
    }
}

/// [`build`] whose every reply carries `document` as its raw reply document.
pub fn build_with_document(
    world: &World,
    mode: PermissionMode,
    turns: Vec<Vec<MockStreamEvent>>,
    document: serde_json::Value,
) -> Built {
    let main = MockCompletionModel::from_stream_turns(turns);
    let documented = Model::new(
        MockScript::default(),
        DocumentRuntime {
            inner: main.transport.clone(),
            document,
        },
    );
    let handle = ModelHandle::new(
        ModelRef::parse("test/mock").unwrap(),
        AccountKind::named("openai-compatible"),
        documented.into(),
    );
    let models = Models {
        main_chain: fontaine_sdk::core::model_roles::ModelChain::single(
            handle.clone().reference.clone(),
        ),
        main: handle.clone(),
        main_listing: fontaine_sdk::core::models::Listing::default(),
        guardian: Some(GuardianModel::Ready(handle)),
        guardian_choice: GuardianChoice::MainFallback,
        notices: Vec::new(),
    };
    let runtime = build_with_models(world, mode, models, None, true, Default::default(), None);
    Built { runtime, main }
}

/// A scripted transport that serves two conversations from separate scripts, so agents that ask
/// concurrently each get their own turns whatever order they ask in. A request whose first
/// message mentions `marker` belongs to the child; every other is the root's.
#[derive(Clone)]
pub struct KeyedRuntime {
    marker: String,
    root: MockRuntime,
    child: MockRuntime,
}

impl Transport<MockScript> for KeyedRuntime {
    fn send(
        &self,
        request: <MockScript as rig_core::wire::Wire>::Payload,
        exchange: Exchange,
    ) -> Opening<MockFrame> {
        let first = request
            .chat_history
            .iter()
            .find(|m| matches!(m.as_ref(), rig_core::message::Message::User { .. }))
            .map(|m| format!("{m:?}"))
            .unwrap_or_default();
        let runtime = if first.contains(&self.marker) {
            &self.child
        } else {
            &self.root
        };
        runtime.send(request, exchange)
    }
}

/// [`build`] over two scripts: `root` answers the main conversation, `child` every conversation
/// whose first message mentions `marker`. Returns the child's model beside the root's.
pub fn build_keyed(
    world: &World,
    mode: PermissionMode,
    marker: &str,
    root: Vec<Vec<MockStreamEvent>>,
    child: Vec<Vec<MockStreamEvent>>,
) -> (Built, MockCompletionModel) {
    build_keyed_with(world, mode, marker, root, child, None, true)
}

/// [`build_keyed`] over an existing `session` (a restart) or a new one, `headless` as a `-p` run
/// is and the TUI is not.
pub fn build_keyed_with(
    world: &World,
    mode: PermissionMode,
    marker: &str,
    root: Vec<Vec<MockStreamEvent>>,
    child: Vec<Vec<MockStreamEvent>>,
    session: Option<Session>,
    headless: bool,
) -> (Built, MockCompletionModel) {
    let main = MockCompletionModel::from_stream_turns(root);
    let children = MockCompletionModel::from_stream_turns(child);
    let keyed = Model::new(
        MockScript::default(),
        KeyedRuntime {
            marker: marker.to_string(),
            root: main.transport.clone(),
            child: children.transport.clone(),
        },
    );
    let handle = ModelHandle::new(
        ModelRef::parse("test/mock").unwrap(),
        AccountKind::named("openai-compatible"),
        keyed.into(),
    );
    let models = Models {
        main_chain: fontaine_sdk::core::model_roles::ModelChain::single(
            handle.clone().reference.clone(),
        ),
        main: handle.clone(),
        main_listing: fontaine_sdk::core::models::Listing::default(),
        guardian: Some(GuardianModel::Ready(handle)),
        guardian_choice: GuardianChoice::MainFallback,
        notices: Vec::new(),
    };
    let runtime = match session {
        None if headless => {
            build_with_models(world, mode, models, None, false, Default::default(), None)
        }
        session => build_with_env_session(
            world,
            mode,
            models,
            None,
            false,
            Default::default(),
            None,
            Arc::new(DenyAll),
            false,
            Arc::new(|_| None),
            session.unwrap_or_else(|| Session::create(&world.data, &session_id()).unwrap()),
            headless,
        ),
    };
    (Built { runtime, main }, children)
}

/// A runtime in `world` over resolved models, with a switcher to resolve more of them and the
/// user settings file `/model` and the accounts screen write to.
pub fn build_with_models(
    world: &World,
    mode: PermissionMode,
    models: Models,
    switcher: Option<Switcher>,
    project_executables: bool,
    scanner: fontaine_sdk::core::scanner_stage::ScannerStart,
    user_config: Option<std::path::PathBuf>,
) -> AgentRuntime {
    build_with_approver(
        world,
        mode,
        models,
        switcher,
        project_executables,
        scanner,
        user_config,
        Arc::new(DenyAll),
    )
}

/// `build_with_models`, with the session's approver.
#[allow(clippy::too_many_arguments)]
pub fn build_with_approver(
    world: &World,
    mode: PermissionMode,
    models: Models,
    switcher: Option<Switcher>,
    project_executables: bool,
    scanner: fontaine_sdk::core::scanner_stage::ScannerStart,
    user_config: Option<std::path::PathBuf>,
    approver: Arc<dyn fontaine_sdk::core::permissions::Approver>,
) -> AgentRuntime {
    build_scheduling(
        world,
        mode,
        models,
        switcher,
        project_executables,
        scanner,
        user_config,
        approver,
        false,
    )
}

/// Like [`build_with_approver`], with the scheduling tools on when `scheduling` is set.
#[allow(clippy::too_many_arguments)]
pub fn build_scheduling(
    world: &World,
    mode: PermissionMode,
    models: Models,
    switcher: Option<Switcher>,
    project_executables: bool,
    scanner: fontaine_sdk::core::scanner_stage::ScannerStart,
    user_config: Option<std::path::PathBuf>,
    approver: Arc<dyn fontaine_sdk::core::permissions::Approver>,
    scheduling: bool,
) -> AgentRuntime {
    build_with_env(
        world,
        mode,
        models,
        switcher,
        project_executables,
        scanner,
        user_config,
        approver,
        scheduling,
        Arc::new(|_| None),
    )
}

/// `build`, over an existing session: a restart simulation reopens the session and runs a
/// new runtime on it.
pub fn build_over_session(
    world: &World,
    mode: PermissionMode,
    turns: Vec<Vec<MockStreamEvent>>,
    project_executables: bool,
    session: Session,
) -> Built {
    let main = MockCompletionModel::from_stream_turns(turns);
    let handle = ModelHandle::new(
        ModelRef::parse("test/mock").unwrap(),
        AccountKind::named("openai-compatible"),
        main.clone().into(),
    );
    let models = Models {
        main_chain: fontaine_sdk::core::model_roles::ModelChain::single(
            handle.clone().reference.clone(),
        ),
        main: handle.clone(),
        main_listing: fontaine_sdk::core::models::Listing::default(),
        guardian: Some(GuardianModel::Ready(handle)),
        guardian_choice: GuardianChoice::MainFallback,
        notices: Vec::new(),
    };
    let runtime = build_with_env_session(
        world,
        mode,
        models,
        None,
        project_executables,
        Default::default(),
        None,
        Arc::new(DenyAll),
        false,
        Arc::new(|_| None),
        session,
        true,
    );
    Built { runtime, main }
}

/// [`build_over_session`] with the surface's approver and the scheduling tools on when
/// `scheduling` is set: what a runtime opened over a saved session does with the warnings its
/// stores raised while loading.
pub fn build_over_session_with_approver(
    world: &World,
    session: Session,
    approver: Arc<dyn fontaine_sdk::core::permissions::Approver>,
    scheduling: bool,
) -> AgentRuntime {
    let main = MockCompletionModel::from_stream_turns(Vec::<Vec<MockStreamEvent>>::new());
    let handle = ModelHandle::new(
        ModelRef::parse("test/mock").unwrap(),
        AccountKind::named("openai-compatible"),
        main.into(),
    );
    let models = Models {
        main_chain: fontaine_sdk::core::model_roles::ModelChain::single(
            handle.clone().reference.clone(),
        ),
        main: handle.clone(),
        main_listing: fontaine_sdk::core::models::Listing::default(),
        guardian: Some(GuardianModel::Ready(handle)),
        guardian_choice: GuardianChoice::MainFallback,
        notices: Vec::new(),
    };
    build_with_env_session(
        world,
        PermissionMode::Manual,
        models,
        None,
        false,
        Default::default(),
        None,
        approver,
        scheduling,
        Arc::new(|_| None),
        session,
        true,
    )
}

/// Like [`build_scheduling`], with the process environment the runtime looks variables up in.
#[allow(clippy::too_many_arguments)]
pub fn build_with_env(
    world: &World,
    mode: PermissionMode,
    models: Models,
    switcher: Option<Switcher>,
    project_executables: bool,
    scanner: fontaine_sdk::core::scanner_stage::ScannerStart,
    user_config: Option<std::path::PathBuf>,
    approver: Arc<dyn fontaine_sdk::core::permissions::Approver>,
    scheduling: bool,
    env: fontaine_sdk::core::agent::EnvLookup,
) -> AgentRuntime {
    let session = Session::create(&world.data, &session_id()).unwrap();
    build_with_env_session(
        world,
        mode,
        models,
        switcher,
        project_executables,
        scanner,
        user_config,
        approver,
        scheduling,
        env,
        session,
        true,
    )
}

/// `build_with_approver` with prompting enabled, for a test of a permission wait a kill must
/// cut short; the usual harness is headless, where a would-prompt outcome is a denial.
#[allow(clippy::too_many_arguments)]
pub fn build_prompting(
    world: &World,
    mode: PermissionMode,
    models: Models,
    approver: Arc<dyn fontaine_sdk::core::permissions::Approver>,
) -> AgentRuntime {
    let session = Session::create(&world.data, &session_id()).unwrap();
    build_with_env_session(
        world,
        mode,
        models,
        None,
        false,
        Default::default(),
        None,
        approver,
        false,
        Arc::new(|_| None),
        session,
        false,
    )
}

/// A headless runtime over `models` and a reopened `session`, started as a resume of it.
pub fn build_resumed(
    world: &World,
    mode: PermissionMode,
    models: Models,
    session: Session,
) -> AgentRuntime {
    let source = session.id.clone();
    build_with_origin(
        world,
        mode,
        models,
        None,
        false,
        Default::default(),
        None,
        Arc::new(DenyAll),
        false,
        Arc::new(|_| None),
        session,
        true,
        SessionOrigin::Continued {
            source,
            how: "resume".to_string(),
            record_resume: true,
        },
    )
}

/// [`build_with_env`] over the session the caller hands in. `headless` is the setup's: a
/// headless run denies what would ask, a prompting one asks the approver.
#[allow(clippy::too_many_arguments)]
fn build_with_env_session(
    world: &World,
    mode: PermissionMode,
    models: Models,
    switcher: Option<Switcher>,
    project_executables: bool,
    scanner: fontaine_sdk::core::scanner_stage::ScannerStart,
    user_config: Option<std::path::PathBuf>,
    approver: Arc<dyn fontaine_sdk::core::permissions::Approver>,
    scheduling: bool,
    env: fontaine_sdk::core::agent::EnvLookup,
    session: Session,
    headless: bool,
) -> AgentRuntime {
    build_with_origin(
        world,
        mode,
        models,
        switcher,
        project_executables,
        scanner,
        user_config,
        approver,
        scheduling,
        env,
        session,
        headless,
        SessionOrigin::Fresh,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_with_origin(
    world: &World,
    mode: PermissionMode,
    models: Models,
    switcher: Option<Switcher>,
    project_executables: bool,
    scanner: fontaine_sdk::core::scanner_stage::ScannerStart,
    user_config: Option<std::path::PathBuf>,
    approver: Arc<dyn fontaine_sdk::core::permissions::Approver>,
    scheduling: bool,
    env: fontaine_sdk::core::agent::EnvLookup,
    session: Session,
    headless: bool,
    origin: SessionOrigin,
) -> AgentRuntime {
    let config = world.load().unwrap();
    let servers: Vec<String> = config.mcp_servers.keys().cloned().collect();
    let loaded = extensions::load(&mut LoadParams {
        config_dir: &world.config,
        project_root: &world.work,
        servers: &servers,
        plugins: &[],
        warnings: &mut Vec::new(),
    })
    .unwrap();
    let memory_root = world
        .memory_dir()
        .is_dir()
        .then(|| std::fs::canonicalize(world.memory_dir()).unwrap());
    let scratch = world
        .root
        .join("scratch")
        .is_dir()
        .then(|| world.root.join("scratch"));
    let setup = AgentSetup {
        config,
        config_dir: world.config.clone(),
        data_dir: world.data.clone(),
        models,
        session,
        roots: std::iter::once(world.work.clone())
            .chain(memory_root.clone())
            .chain(scratch.clone())
            .collect(),
        scratch,
        memory_root,
        mode,
        scrub_env: world.scrub_env.lock().unwrap().clone(),
        posix: world.posix.clone(),
        git_bash: super::git_bash(),
        powershell: None,
        system_prompt: None,
        append_system_prompt: None,
        json_schema: None,
        headless,
        human_channel: if headless {
            fontaine_sdk::core::permissions::HumanChannel::Absent
        } else {
            fontaine_sdk::core::permissions::HumanChannel::Present
        },
        callback_hooks: Vec::new(),
        session_agents: Vec::new(),
        host_mcp: None,
        host_tools: Vec::new(),
        root_tools: None,
        bare: false,
        afk: false,
        scheduling,
        approver,
        home: None,
        user_config,
        guardian_profile: fontaine_sdk::guardian::Profile::Full,
        notices: Vec::new(),
        startup_warnings: Vec::new(),
        scanner,
        switcher,
        extensions: loaded,
        plugins: Default::default(),
        project_executables,
        confirm_project_servers: false,
        origin,
        env,
        warn_no_search: true,
        explicit_budget_cap: world
            .explicit_budget_cap
            .load(std::sync::atomic::Ordering::Relaxed),
    };
    AgentRuntime::new(setup).unwrap()
}
