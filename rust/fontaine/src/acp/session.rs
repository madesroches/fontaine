//! One ACP session: a runtime built the way `fontaine -p` builds one, the task that runs its turns,
//! and the queue that connects the client's prompts to that task.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol_schema::v1::{
    ConfigOptionUpdate, CurrentModeUpdate, Notice, NoticeSeverity, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigSelectOption, SessionMode, SessionModeState,
    SessionNotification, SessionUpdate, StopReason,
};
use fontaine_sdk::assemble::{
    self, ConfigInputs, Environment, HeadlessStart, PrepareParams, SessionParams, SetupParams,
};
use fontaine_sdk::core::afk_report::AfkSource;
use fontaine_sdk::core::agent::{AgentRuntime, EnvLookup, TRANSITION_CAP};
use fontaine_sdk::core::config::{McpServer, PermissionMode};
use fontaine_sdk::core::dirs::Dirs;
use fontaine_sdk::core::effort::Effort;
use fontaine_sdk::core::gate::SessionState;
use fontaine_sdk::core::model_roles::Roles;
use fontaine_sdk::core::notice::Notice as SdkNotice;
use fontaine_sdk::core::permissions::HumanChannel;
use fontaine_sdk::core::scratch::Scratch;
use fontaine_sdk::core::session;
use fontaine_sdk::error::EmbedError;
use fontaine_sdk::run::{Cancel, InputFormat, InputSource, Options, OutputFormat, run_session};
use fontaine_sdk::tools::error_chain::chain;
use fontaine_sdk::tools::lock::lock;
use serde_json::Value;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use super::approver::AcpApprover;
use super::router::{Connection, RequestError};
use super::translate::AcpSink;
use super::wire::{self, RpcError};

/// What the client said it can do, which decides what Fontaine may send it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientCaps {
    /// `elicitation.form`: questions and MCP forms can be asked.
    pub elicitation_form: bool,
    /// `session.notices`: `notice` updates may be sent, which the schema forbids otherwise.
    pub notices: bool,
}

/// A session's line to the client.
#[derive(Clone)]
pub struct Channel {
    conn: Arc<Connection>,
    id: String,
    caps: ClientCaps,
}

impl Channel {
    pub fn new(conn: Arc<Connection>, id: String, caps: ClientCaps) -> Channel {
        Channel { conn, id, caps }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn caps(&self) -> ClientCaps {
        self.caps
    }

    pub fn update(&self, update: SessionUpdate) {
        let notification = SessionNotification::new(self.id.clone(), update);
        self.conn.notify(
            "session/update",
            serde_json::to_value(&notification).expect("a session update serializes"),
        );
    }

    /// Tells the person: as a `notice` when the client can show one, else on stderr, which the
    /// client keeps as the agent's log.
    pub fn notice(&self, severity: NoticeSeverity, message: &str) {
        if self.caps.notices {
            self.update(SessionUpdate::Notice(Notice::new(severity, message)));
        } else if severity == NoticeSeverity::Warning {
            eprintln!("fontaine: warning: {message}");
        } else {
            eprintln!("fontaine: {message}");
        }
    }

    /// Tells a client that can show notices, and no one else: the caller has already put the
    /// line on stderr.
    pub fn notice_update(&self, severity: NoticeSeverity, message: &str) {
        if self.caps.notices {
            self.update(SessionUpdate::Notice(Notice::new(severity, message)));
        }
    }

    /// Asks the client. Cancelling the session withdraws the request.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RequestError> {
        self.conn.request(Some(&self.id), method, params).await
    }

    pub fn conn(&self) -> &Arc<Connection> {
        &self.conn
    }
}

pub type PromptResult = Result<StopReason, RpcError>;

/// A change of model that waits for the idle runtime.
struct ModelCommand {
    model: Option<String>,
    reply: oneshot::Sender<Result<String, String>>,
}

/// The prompt that is running or about to.
struct Slot {
    reply: oneshot::Sender<PromptResult>,
    /// Present until the session loop takes it.
    text: Option<String>,
}

#[derive(Default)]
struct Inbox {
    slot: Option<Slot>,
    commands: VecDeque<ModelCommand>,
    eof: bool,
    /// Why no prompt can run any more.
    ended: Option<String>,
}

/// What the client's requests and the session loop share.
pub struct Shared {
    pub channel: Channel,
    pub cancel: Cancel,
    inbox: Mutex<Inbox>,
    wake: Notify,
    /// The model the session is on, as the client last chose it or as it started.
    model: Mutex<String>,
}

impl Shared {
    pub fn new(channel: Channel, model: String) -> Arc<Shared> {
        Arc::new(Shared {
            channel,
            cancel: Cancel::default(),
            inbox: Mutex::default(),
            wake: Notify::new(),
            model: Mutex::new(model),
        })
    }

    pub fn model(&self) -> String {
        lock(&self.model, "session model").clone()
    }

    /// Queues a prompt. One runs at a time: a second asks for what the protocol cannot pair.
    pub fn begin_prompt(&self, text: String) -> Result<oneshot::Receiver<PromptResult>, RpcError> {
        let (reply, answer) = oneshot::channel();
        {
            let mut inbox = lock(&self.inbox, "session inbox");
            if let Some(why) = &inbox.ended {
                return Err(wire::internal(why.clone()));
            }
            if inbox.slot.is_some() {
                return Err(wire::invalid_params("a prompt is already running"));
            }
            inbox.slot = Some(Slot {
                reply,
                text: Some(text),
            });
        }
        self.wake.notify_waiters();
        Ok(answer)
    }

    /// `session/cancel`: stops the running turn and withdraws what it waits on. A prompt the loop
    /// has not taken yet is answered cancelled without running.
    pub fn cancel_prompt(&self) {
        let queued = {
            let mut inbox = lock(&self.inbox, "session inbox");
            match &inbox.slot {
                Some(slot) if slot.text.is_some() => inbox.slot.take(),
                Some(_) => {
                    self.cancel.trigger();
                    None
                }
                None => return,
            }
        };
        if let Some(slot) = queued {
            let _ = slot.reply.send(Ok(StopReason::Cancelled));
        }
        self.channel.conn().cancel_scope(self.channel.id());
    }

    /// The turn's answer, once its updates are queued.
    pub fn finish_prompt(&self, result: PromptResult) {
        let slot = lock(&self.inbox, "session inbox").slot.take();
        if let Some(slot) = slot {
            // The client may have dropped the request.
            let _ = slot.reply.send(result);
        }
    }

    /// No prompt runs after this, and the one waiting for the loop gets the reason.
    pub fn end(&self, why: String) {
        let slot = {
            let mut inbox = lock(&self.inbox, "session inbox");
            inbox.ended.get_or_insert_with(|| why.clone());
            inbox.slot.take()
        };
        if let Some(slot) = slot {
            let _ = slot.reply.send(Err(wire::internal(why)));
        }
        self.wake.notify_waiters();
    }

    /// Ends the input: the loop stops after the turn that is running, which is cancelled.
    pub fn close(&self) {
        lock(&self.inbox, "session inbox").eof = true;
        self.cancel.trigger();
        self.channel.conn().cancel_scope(self.channel.id());
        self.wake.notify_waiters();
    }

    fn command(
        &self,
        model: Option<String>,
    ) -> Result<oneshot::Receiver<Result<String, String>>, RpcError> {
        let (reply, answer) = oneshot::channel();
        {
            let mut inbox = lock(&self.inbox, "session inbox");
            if let Some(why) = &inbox.ended {
                return Err(wire::internal(why.clone()));
            }
            inbox.commands.push_back(ModelCommand { model, reply });
        }
        self.wake.notify_waiters();
        Ok(answer)
    }
}

/// The session loop's input: the prompts the client sends, and the model changes it asks for,
/// which wait for the runtime to be idle.
pub struct AcpInput {
    shared: Arc<Shared>,
}

enum Step {
    Prompt(String),
    Model(ModelCommand),
    End,
    Wait,
}

impl InputSource for AcpInput {
    fn is_exhausted(&self) -> bool {
        false
    }

    async fn next(
        &mut self,
        runtime: &mut AgentRuntime,
    ) -> Result<Option<String>, fontaine_sdk::run::InputError> {
        loop {
            let woken = self.shared.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            let step = {
                let mut inbox = lock(&self.shared.inbox, "session inbox");
                if inbox.eof {
                    Step::End
                } else if let Some(command) = inbox.commands.pop_front() {
                    Step::Model(command)
                } else if let Some(text) = inbox.slot.as_mut().and_then(|slot| slot.text.take()) {
                    // An interrupt is never cleared by the loop itself.
                    self.shared.cancel.reset();
                    Step::Prompt(text)
                } else {
                    Step::Wait
                }
            };
            match step {
                Step::Prompt(text) => return Ok(Some(text)),
                Step::End => return Ok(None),
                Step::Model(command) => {
                    let switched = runtime
                        .switch_main_model_for_session(command.model.as_deref())
                        .await
                        .map(|switched| switched.reference)
                        .map_err(|e| chain(&e));
                    if let Ok(reference) = &switched {
                        *lock(&self.shared.model, "session model") =
                            command.model.clone().unwrap_or_else(|| reference.clone());
                    }
                    // The client may have stopped waiting.
                    let _ = command.reply.send(switched);
                }
                Step::Wait => woken.await,
            }
        }
    }

    // A queued model change must not make notification turns hold back.
    fn pending(&self) -> bool {
        false
    }

    fn queued_count(&self) -> usize {
        0
    }

    fn failure_code(&self) -> u8 {
        1
    }

    fn long_lived(&self) -> bool {
        true
    }
}

/// The modes a client may pick. AFK is not among them: a client cannot turn it on.
const MODES: [(PermissionMode, &str, &str); 4] = [
    (
        PermissionMode::Manual,
        "Manual",
        "Ask before anything that is not pre-approved",
    ),
    (
        PermissionMode::AcceptEdits,
        "Accept edits",
        "Edits inside the workspace run; everything else asks",
    ),
    (
        PermissionMode::Auto,
        "Auto",
        "The guardian decides, and asks only when it denies",
    ),
    (
        PermissionMode::DontAsk,
        "Don't ask",
        "Deny whatever is not pre-approved",
    ),
];

const DEFAULT_EFFORT: &str = "default";

fn parse_mode(text: &str) -> Result<PermissionMode, RpcError> {
    if text == PermissionMode::Afk.as_str() {
        return Err(wire::invalid_params(
            "AFK mode cannot be turned on from a client",
        ));
    }
    MODES
        .iter()
        .find(|(mode, ..)| mode.as_str() == text)
        .map(|(mode, ..)| *mode)
        .ok_or_else(|| wire::invalid_params(format!("`{text}` is not a mode of this session")))
}

fn select(
    id: &str,
    name: &str,
    category: SessionConfigOptionCategory,
    current: &str,
    options: Vec<(String, String, Option<String>)>,
) -> SessionConfigOption {
    let options: Vec<SessionConfigSelectOption> = options
        .into_iter()
        .map(|(value, name, description)| {
            SessionConfigSelectOption::new(value, name).description(description)
        })
        .collect();
    SessionConfigOption::select(
        id.to_string(),
        name.to_string(),
        current.to_string(),
        options,
    )
    .category(category)
}

/// One live session, as the server holds it.
pub struct AcpSession {
    pub id: String,
    pub shared: Arc<Shared>,
    pub roots: Vec<PathBuf>,
    state: Arc<SessionState>,
    roles: Vec<String>,
    task: Mutex<Option<JoinHandle<()>>>,
    go: Mutex<Option<oneshot::Sender<()>>>,
    closed: AtomicBool,
}

impl AcpSession {
    fn current_mode(&self) -> PermissionMode {
        match self.state.mode() {
            // ACP sessions never start in AFK; the match keeps the report total.
            PermissionMode::Afk => PermissionMode::Auto,
            mode => mode,
        }
    }

    pub fn modes(&self) -> SessionModeState {
        SessionModeState::new(
            self.current_mode().as_str(),
            MODES
                .iter()
                .map(|(mode, name, description)| {
                    SessionMode::new(mode.as_str(), *name).description(*description)
                })
                .collect(),
        )
    }

    pub fn config_options(&self) -> Vec<SessionConfigOption> {
        let mode = select(
            "mode",
            "Mode",
            SessionConfigOptionCategory::Mode,
            self.current_mode().as_str(),
            MODES
                .iter()
                .map(|(mode, name, description)| {
                    (
                        mode.as_str().to_string(),
                        (*name).to_string(),
                        Some((*description).to_string()),
                    )
                })
                .collect(),
        );
        let current = self.shared.model();
        let mut models: Vec<(String, String, Option<String>)> = self
            .roles
            .iter()
            .map(|role| (role.clone(), role.clone(), Some("a model role".to_string())))
            .collect();
        if !models.iter().any(|(value, ..)| *value == current) {
            models.insert(0, (current.clone(), current.clone(), None));
        }
        let model = select(
            "model",
            "Model",
            SessionConfigOptionCategory::Model,
            &current,
            models,
        );
        let effort = self
            .state
            .effort()
            .map_or(DEFAULT_EFFORT, |effort| effort.as_str());
        let mut efforts = vec![(
            DEFAULT_EFFORT.to_string(),
            "Default".to_string(),
            Some("the model's own default".to_string()),
        )];
        efforts.extend(
            Effort::ALL
                .iter()
                .map(|e| (e.as_str().to_string(), e.as_str().to_string(), None)),
        );
        let effort = select(
            "effort",
            "Effort",
            SessionConfigOptionCategory::ThoughtLevel,
            effort,
            efforts,
        );
        vec![mode, model, effort]
    }

    /// Sends both notices a mode change needs: clients that know config options read those and
    /// the others read the mode.
    fn announce_mode(&self) {
        self.shared
            .channel
            .update(SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new(
                self.current_mode().as_str(),
            )));
        self.announce_options();
    }

    fn announce_options(&self) {
        self.shared
            .channel
            .update(SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
                self.config_options(),
            )));
    }

    pub fn set_mode(&self, text: &str) -> Result<(), RpcError> {
        let mode = parse_mode(text)?;
        self.state
            .set_mode(mode, AfkSource::Sdk, None)
            .map_err(wire::invalid_params)?;
        self.announce_mode();
        Ok(())
    }

    fn set_effort(&self, text: &str) -> Result<(), RpcError> {
        let effort = if text == DEFAULT_EFFORT {
            None
        } else {
            Some(text.parse::<Effort>().map_err(wire::invalid_params)?)
        };
        self.state.set_effort(effort);
        self.announce_options();
        Ok(())
    }

    /// `session/set_config_option`. Mode and effort apply now; a model change waits for the
    /// runtime to be idle, and the returned receiver says when it has.
    pub fn set_option(
        &self,
        id: &str,
        value: &str,
    ) -> Result<Option<oneshot::Receiver<Result<String, String>>>, RpcError> {
        match id {
            "mode" => self.set_mode(value).map(|()| None),
            "effort" => self.set_effort(value).map(|()| None),
            "model" => self.shared.command(Some(value.to_string())).map(Some),
            other => Err(wire::invalid_params(format!(
                "`{other}` is not a config option of this session"
            ))),
        }
    }

    /// Called once the model change was applied, to tell clients that read config options.
    pub fn model_changed(&self) {
        self.announce_options();
    }

    /// Ends the session: the running turn is cancelled, the loop stops and `SessionEnd` fires.
    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.shared.close();
        // A session whose response was never written has not started its loop.
        drop(lock(&self.go, "session start").take());
        let task = lock(&self.task, "session task").take();
        if let Some(task) = task
            && let Err(e) = task.await
        {
            eprintln!("fontaine: a session task failed: {}", chain(&e));
        }
    }

    /// Starts the loop; called once the response that announces the session is written.
    pub fn start(&self) {
        if let Some(go) = lock(&self.go, "session start").take() {
            let _ = go.send(());
        }
    }
}

/// What the server hands a session's assembly.
pub struct Context {
    pub dirs: Dirs,
    pub env: EnvLookup,
    pub env_names: Vec<std::ffi::OsString>,
    pub settings_file: Option<PathBuf>,
}

/// What one `session/new`, `session/load` or `session/resume` asks for.
pub struct OpenRequest {
    /// The new session's id, or the id of the session `resume` continues.
    pub id: String,
    pub resume: bool,
    /// Whether to send the stored conversation to the client before the session is announced.
    pub replay: bool,
    pub cwd: PathBuf,
    pub additional_directories: Vec<PathBuf>,
    pub mcp_servers: Vec<(String, McpServer)>,
}

pub struct Opened {
    pub session: Arc<AcpSession>,
    /// What preparing the session found, for the client once the session is announced.
    pub warnings: Vec<String>,
}

fn embed_failure(e: &EmbedError) -> RpcError {
    // The sign-in line is the whole message; the model error under it only repeats it.
    match e {
        EmbedError::Credentials(d) => wire::internal(d.message()),
        _ => wire::internal(chain(e)),
    }
}

static NO_SEARCH_WARNED: AtomicBool = AtomicBool::new(false);

/// Builds a session the way `fontaine -p` does: the same settings, workspace trust, preparation
/// and runtime, with the client standing in as the delegate that answers prompts.
pub async fn open(
    ctx: &Context,
    channel: Channel,
    request: OpenRequest,
) -> Result<Opened, RpcError> {
    if !request.cwd.is_absolute() {
        return Err(wire::invalid_params("`cwd` must be an absolute path"));
    }
    if !request.cwd.is_dir() {
        return Err(wire::invalid_params(format!(
            "`cwd` {} is not a directory",
            request.cwd.display()
        )));
    }
    let env = Environment {
        cwd: request.cwd.clone(),
        env: ctx.env.clone(),
        env_names: ctx.env_names.clone(),
    };
    let mut config = assemble::load_config(
        &env,
        &ctx.dirs,
        &ConfigInputs {
            settings_file: ctx.settings_file.as_deref(),
            allow: &[],
            deny: &[],
            afk_temperature_ceiling: None,
        },
    )
    .map_err(|e| wire::internal(chain(&e)))?;
    crate::claude_compat::inject_mcp_servers(&mut config, request.mcp_servers, false);

    let mut stderr_lines = Vec::new();
    let (project_executables, line) =
        assemble::headless_project_executables(&config, &ctx.dirs.data);
    stderr_lines.extend(line);
    let requested = assemble::requested_mode(None, &config, true);
    if requested == PermissionMode::Afk {
        stderr_lines.push(
            "the configured default mode is `afk`, which a client cannot turn on; the session starts in `auto`"
                .to_string(),
        );
    }
    if request.resume {
        // A name would resolve too, but the client holds the id.
        match session::resolve(&ctx.dirs.data, &config.workspace, &request.id) {
            Ok(id) if id == request.id => {}
            Ok(_) | Err(session::ResolveError::Missing(_)) => {
                return Err(wire::session_not_found(&request.id));
            }
            Err(e) => return Err(wire::invalid_params(e)),
        }
    }
    let mut warnings: Vec<SdkNotice> = Vec::new();
    let (prep, scratch) = assemble::prepare_session(
        &PrepareParams {
            env: &env,
            dirs: &ctx.dirs,
            add_dirs: &request.additional_directories,
            session: &if request.resume {
                SessionParams {
                    resume: Some(request.id.clone()),
                    ..SessionParams::default()
                }
            } else {
                SessionParams {
                    id: Some(request.id.clone()),
                    ..SessionParams::default()
                }
            },
            mode: assemble::session_mode(requested),
            project_executables,
            record_resume: true,
            bare: false,
        },
        &mut config,
        &mut warnings,
    )
    .map_err(|e| embed_failure(&e))?;
    let roots = prep.roots.clone();
    let primary = roots
        .first()
        .cloned()
        .unwrap_or_else(|| request.cwd.clone());
    stderr_lines.extend(prep.warnings.iter().map(ToString::to_string));
    for line in &stderr_lines {
        eprintln!("fontaine: {line}");
    }

    let approver = Arc::new(AcpApprover::new(channel.clone(), primary.clone()));
    let started = assemble::start_headless(
        HeadlessStart {
            config: &config,
            dirs: &ctx.dirs,
            env: &ctx.env,
            model_override: None,
            setup: SetupParams {
                headless: true,
                afk: false,
                in_container: false,
                warn_no_search: !NO_SEARCH_WARNED.swap(true, Ordering::Relaxed),
                ..SetupParams::default()
            },
            scanner_notice: None,
            budget_name: "--max-budget-usd",
        },
        prep,
        |setup| {
            setup.approver = approver;
            setup.human_channel = HumanChannel::Delegate;
        },
    )
    .await
    .map_err(|e| embed_failure(&e))?;
    // The provider warning sink is process-wide and the latest session wins, so concurrent
    // sessions would swap warnings between them: they go to stderr instead.
    fontaine_sdk::core::providers::warn::set_sink(|message| eprintln!("fontaine: {message}"));
    let runtime = started.runtime;
    if let Some((account, login)) = started.guardian_login
        && matches!(
            runtime.start_mode(),
            PermissionMode::Auto | PermissionMode::Afk
        )
    {
        return Err(wire::internal(format!(
            "the guardian's account `{account}` is not signed in; run `{}`, then retry",
            login.display
        )));
    }

    if request.replay {
        let conversation = fontaine_sdk::core::export::load_conversation(&runtime.session)
            .await
            .map_err(|e| wire::internal(chain(&e)))?;
        for update in super::translate::replay(&conversation, &primary) {
            channel.update(update);
        }
    }
    let shared = Shared::new(channel, runtime.models.main.reference.to_string());
    let roles: Vec<String> = Roles::from_config(&config)
        .map(|roles| roles.names().map(str::to_string).collect())
        .unwrap_or_default();
    let (go, started_loop) = oneshot::channel();
    let session = Arc::new(AcpSession {
        id: runtime.session.id.clone(),
        shared: shared.clone(),
        roots,
        state: runtime.state.clone(),
        roles,
        task: Mutex::new(None),
        go: Mutex::new(Some(go)),
        closed: AtomicBool::new(false),
    });
    let task = tokio::spawn(run_loop(
        runtime,
        shared,
        primary,
        ctx.dirs.data.clone(),
        scratch,
        started_loop,
    ));
    *lock(&session.task, "session task") = Some(task);
    Ok(Opened {
        session,
        warnings: stderr_lines,
    })
}

/// The task a session's turns run on. It waits for the response that announces the session, so
/// no update reaches a client that does not know the session yet.
async fn run_loop(
    mut runtime: AgentRuntime,
    shared: Arc<Shared>,
    root: PathBuf,
    data_dir: PathBuf,
    scratch: Option<Scratch>,
    started: oneshot::Receiver<()>,
) {
    if started.await.is_ok() {
        let mut sink = AcpSink::new(shared.clone(), root);
        let options = Options {
            prompt: None,
            input_format: InputFormat::StreamJson,
            // The text and JSON formats print the result on stdout, which is the protocol's.
            output_format: OutputFormat::StreamJson,
            include_partial_messages: true,
            max_turns: None,
            max_budget_usd: None,
            on_usage_limit: None,
            max_usage_wait: None,
            json_schema: None,
        };
        run_session(
            options,
            &mut runtime,
            &data_dir,
            None,
            AcpInput {
                shared: shared.clone(),
            },
            &mut sink,
            &shared.cancel,
        )
        .await;
        runtime.fire_session_end("other", TRANSITION_CAP).await;
    }
    shared.end("the session has ended".to_string());
    drop(runtime);
    drop(scratch);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_offered_mode_parses_and_afk_and_unknown_modes_are_refused() {
        for (mode, ..) in MODES {
            assert_eq!(parse_mode(mode.as_str()).unwrap(), mode);
        }
        let afk = parse_mode("afk").unwrap_err();
        assert!(afk.data.unwrap().to_string().contains("AFK"));
        assert!(parse_mode("yolo").is_err());
    }

    #[test]
    fn afk_is_never_among_the_offered_modes() {
        assert!(MODES.iter().all(|(mode, ..)| *mode != PermissionMode::Afk));
    }
}
