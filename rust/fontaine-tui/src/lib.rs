//! The interactive terminal UI. [`run`] takes over the terminal; [`drive`] is the same session
//! loop with the terminal swapped for an input channel and a render callback, which is how the
//! tests exercise it.

pub mod accessibility;
pub mod accounts_screen;
pub mod agent_list;
pub mod agents_panel;
pub mod app;
pub mod approval;
pub mod bug_prompt;
pub mod clipboard;
pub mod commands;
pub mod complete;
pub mod config_panel;
pub mod confirm_prompt;
pub mod console;
pub mod denials;
pub mod dialogs;
pub mod diff;
pub mod elicitation;
pub mod guardian_prompt;
pub mod history;
mod host;
mod hyperlink;
pub mod input;
pub mod keymap;
pub mod linear;
mod markdown;
pub mod model_match;
pub mod model_picker;
mod notify;
mod overlay_view;
mod overlays;
mod paste_burst;
pub mod picker;
pub mod plugin_prompt;
pub mod plugins_screen;
pub(crate) mod qr;
pub mod question;
pub mod recent;
pub mod remote;
pub mod reports;
pub mod resume_picker;
pub mod rewind;
pub mod roles_screen;
pub mod screen;
pub mod server_prompt;
pub mod setup;
pub mod setup_prompt;
pub mod shutdown;
pub mod skill_trust_prompt;
pub mod spinner;
pub mod statusbar;
mod text;
mod text_field;
pub mod theme;
pub mod ticket_prompt;
pub mod todo_panel;
pub mod transcript;
pub mod transcript_view;
pub mod trust_prompt;
mod ui;
mod updates;
pub mod url_elicitation;
pub mod usage_prompt;
pub mod view;
mod welcome;

use crate::config_panel::ConfigKey;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fontaine_sdk::core::RuntimeError;
use fontaine_sdk::core::agent::{AgentRuntime, AgentSetup, EnvLookup};
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::gate::AgentViewEvent;
use fontaine_sdk::core::notice::{Notice, Severity};
use fontaine_sdk::core::permissions::{
    Answer, ApprovalRequest, Approver, GuardianUnavailable, PauseChoice, UnavailableChoice,
};
use fontaine_sdk::core::statusline::{StatuslineCommand, StatuslineProgram};
use fontaine_sdk::core::usage_pause::PauseInfo;
use fontaine_sdk::tools::ask_user::{Question, QuestionReply};
use fontaine_sdk::tools::mcp::{ElicitReply, ElicitRequest, ElicitUrl};
use futures::future::BoxFuture;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event};
use ratatui::crossterm::terminal::{EndSynchronizedUpdate, disable_raw_mode, enable_raw_mode};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

pub use app::{Action, App, Input};
pub use commands::{Command, MenuEntry, builtin_menu, parse_command};
pub use denials::UnavailableAnswer;
pub use shutdown::{DriveOptions, ExitWatchdog, FINAL_SHUTDOWN_BUDGET};
pub use updates::{UpdateState, Updater};

use accounts_screen::AccountsKey;
use model_picker::PickerPurpose;
use plugins_screen::PluginsKey;
use recent::RecentModels;
use reports::McpState;
use roles_screen::RolesKey;
use screen::{Anchored, ExitTop, FrameWriter, Screen, Tty};
use theme::Theme;

/// The session a `/resume` or `/branch` asks the caller to start in place of this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTarget {
    /// The id of the session to open, which already exists on disk.
    pub source: String,
    /// Whether opening it appends a `Resumed` record. A copy made by `/branch` has its own.
    pub record_resume: bool,
}

/// What [`run`] hands the binary: how the session ended, and the watchdog still armed when it
/// ended for good, which the caller keeps alive past its own teardown and disarms last.
pub struct RunOutcome {
    pub outcome: DriveOutcome,
    pub watchdog: Option<ExitWatchdog>,
}

/// How [`drive`] ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriveOutcome {
    Exit,
    Switch(SessionTarget),
}

/// What the `fontaine` binary knows about its own build; `env!` values exist only there.
#[derive(Clone, Debug)]
pub struct BuildInfo {
    pub version: &'static str,
    pub git_sha: &'static str,
    pub target: &'static str,
}

pub(crate) static BUILD_INFO: std::sync::OnceLock<BuildInfo> = std::sync::OnceLock::new();

/// The version `--version` shows; the package version when no build was recorded (tests).
pub fn build_version() -> &'static str {
    version_or_package(BUILD_INFO.get())
}

fn version_or_package(info: Option<&BuildInfo>) -> &'static str {
    info.map_or(env!("CARGO_PKG_VERSION"), |b| b.version)
}

/// Records the build for `/bug`; the first call wins.
pub fn set_build_info(info: BuildInfo) {
    let _ = BUILD_INFO.set(info);
}

/// What the permission pipeline sends to the interface.
enum Prompt {
    Ask(
        Box<ApprovalRequest>,
        oneshot::Sender<Answer>,
        app::Attribution,
    ),
    /// The pinned guardian cannot be used and the human has to decide what to do.
    Unavailable(Box<GuardianUnavailable>, oneshot::Sender<UnavailableChoice>),
    /// The run is held for a spent usage window; the human may resume, cancel or switch account.
    UsagePaused(Box<PauseInfo>, oneshot::Sender<PauseChoice>),
    /// The model's questions for the human, with the agent that asks. A dropped sender means
    /// nobody could answer.
    Question(
        String,
        Vec<Question>,
        oneshot::Sender<QuestionReply>,
        app::Attribution,
    ),
    /// An MCP server's request for input. A dropped sender means nobody could answer.
    Elicit(Box<ElicitRequest>, oneshot::Sender<ElicitReply>),
    Notice(Severity, String),
}

/// Notices produced outside the session, such as the plugin auto-update pass's outcomes. The
/// receiver is shared so a `/resume` or `/branch`, which ends one `drive` and starts another in
/// the same process, hands whatever was not yet shown to the next session.
pub type NoticeFeed = Arc<tokio::sync::Mutex<UnboundedReceiver<Notice>>>;

/// What the caller of [`run`] or [`drive`] shows besides the session's own notices.
#[derive(Default)]
pub struct Notices {
    /// Shown before every other notice.
    pub startup: Vec<Notice>,
    /// Shown as they arrive while the session runs.
    pub feed: Option<NoticeFeed>,
}

/// A sender for [`NoticeFeed`] and the feed that receives from it.
pub fn notice_feed() -> (UnboundedSender<Notice>, NoticeFeed) {
    let (tx, rx) = unbounded_channel();
    (tx, Arc::new(tokio::sync::Mutex::new(rx)))
}

/// Hands approval requests to the interface and waits for the human's answer. With the
/// interface gone, nobody can approve anything.
struct ChannelApprover {
    tx: UnboundedSender<Prompt>,
}

impl Approver for ChannelApprover {
    fn approve<'a>(&'a self, request: ApprovalRequest) -> BoxFuture<'a, Answer> {
        Box::pin(async move { self.approve_as(request).await.0 })
    }

    fn approve_as<'a>(
        &'a self,
        request: ApprovalRequest,
    ) -> BoxFuture<'a, (Answer, Option<fontaine_sdk::core::ledger::RemoteSender>)> {
        Box::pin(async move {
            let deny = (Answer::Deny { feedback: None }, None);
            let (reply, answer) = oneshot::channel();
            let by = app::Attribution::default();
            if self
                .tx
                .send(Prompt::Ask(Box::new(request), reply, by.clone()))
                .is_err()
            {
                return deny;
            }
            match answer.await {
                Ok(answer) => (
                    answer,
                    fontaine_sdk::tools::lock::lock(&by, "answering device").take(),
                ),
                Err(_) => deny,
            }
        })
    }

    fn ask_user<'a>(
        &'a self,
        agent: &'a str,
        questions: Vec<Question>,
    ) -> BoxFuture<'a, QuestionReply> {
        Box::pin(async move { self.ask_user_as(agent, questions).await.0 })
    }

    fn ask_user_as<'a>(
        &'a self,
        agent: &'a str,
        questions: Vec<Question>,
    ) -> BoxFuture<
        'a,
        (
            QuestionReply,
            Option<fontaine_sdk::core::ledger::RemoteSender>,
        ),
    > {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            let by = app::Attribution::default();
            if self
                .tx
                .send(Prompt::Question(
                    agent.to_string(),
                    questions,
                    reply,
                    by.clone(),
                ))
                .is_err()
            {
                return (QuestionReply::Unavailable, None);
            }
            match answer.await {
                Ok(reply) => (
                    reply,
                    fontaine_sdk::tools::lock::lock(&by, "answering device").take(),
                ),
                Err(_) => (QuestionReply::Unavailable, None),
            }
        })
    }

    fn elicit<'a>(
        &'a self,
        form: fontaine_sdk::tools::mcp::ElicitForm,
    ) -> BoxFuture<'a, ElicitReply> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            let request = ElicitRequest::Form(form);
            if self
                .tx
                .send(Prompt::Elicit(Box::new(request), reply))
                .is_err()
            {
                return ElicitReply::Cancel;
            }
            answer.await.unwrap_or(ElicitReply::Cancel)
        })
    }

    fn elicit_url<'a>(&'a self, request: ElicitUrl) -> BoxFuture<'a, ElicitReply> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            let request = ElicitRequest::Url(request);
            if self
                .tx
                .send(Prompt::Elicit(Box::new(request), reply))
                .is_err()
            {
                return ElicitReply::Cancel;
            }
            answer.await.unwrap_or(ElicitReply::Cancel)
        })
    }

    fn notice(&self, message: &str) {
        let _ = self
            .tx
            .send(Prompt::Notice(Severity::Info, message.to_string()));
    }

    fn warn(&self, message: &str) {
        // The channel carries it to the UI, which keeps the ring buffer the bug report reads.
        let _ = self
            .tx
            .send(Prompt::Notice(Severity::Warning, message.to_string()));
    }

    fn guardian_unavailable<'a>(
        &'a self,
        info: GuardianUnavailable,
    ) -> BoxFuture<'a, UnavailableChoice> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            if self
                .tx
                .send(Prompt::Unavailable(Box::new(info), reply))
                .is_err()
            {
                return UnavailableChoice::Deny;
            }
            answer.await.unwrap_or(UnavailableChoice::Deny)
        })
    }

    fn usage_paused<'a>(&'a self, info: PauseInfo) -> BoxFuture<'a, PauseChoice> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            if self
                .tx
                .send(Prompt::UsagePaused(Box::new(info), reply))
                .is_err()
            {
                return PauseChoice::Wait;
            }
            // A prompt that was dropped unanswered leaves the pause to run its course.
            answer.await.unwrap_or(PauseChoice::Wait)
        })
    }
}

/// Where `/copy` sends text; the write's result comes back to the command.
pub type ClipboardSink = Box<dyn FnMut(&str) -> std::io::Result<()>>;

/// Hands the terminal to a child process for the duration of the closure: the interface steps
/// aside, the child owns the terminal, and the interface is redrawn afterwards.
pub type Suspend = Box<dyn FnMut(&mut dyn FnMut())>;

/// A [`Suspend`] for a surface with no terminal to hand over: it just runs the closure.
pub fn no_suspend() -> Suspend {
    Box::new(|work| work())
}

/// Lets the terminal reader step aside, so a child process that owns the terminal gets every
/// key.
#[derive(Default)]
pub(crate) struct ReaderPause {
    requested: AtomicBool,
    parked: AtomicBool,
}

impl ReaderPause {
    /// Asks the reader to stop reading and waits until it has.
    fn pause(&self) {
        self.requested.store(true, Ordering::SeqCst);
        for _ in 0..100 {
            if self.parked.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn resume(&self) {
        self.requested.store(false, Ordering::SeqCst);
    }
}

struct Ui<R> {
    app: App,
    /// Sees each prompt that opens, for the `notification` hook, whatever `[tui] notify` is.
    hook_notifier: notify::Notifier,
    /// Sees each AFK temperature stop, so a stop that lands while a turn runs, or while the
    /// session is idle with a subagent working, is acted on at once.
    afk_stops: tokio::sync::watch::Receiver<u64>,
    /// Sees each published change of the session's activity, so the status line is redrawn when
    /// a job or agent ends while the loop is parked.
    activity: tokio::sync::watch::Receiver<fontaine_sdk::core::activity::SessionActivity>,
    /// The updater the shell handed the session, which `/update` starts and the welcome block
    /// reads; `None` where nothing can update this process.
    update: Option<Updater>,
    /// Sees each published change of the update state, so a check or a finished `/update` on the
    /// shell's thread redraws the frame with no key press.
    update_rx: Option<tokio::sync::watch::Receiver<UpdateState>>,
    input: UnboundedReceiver<Input>,
    prompts: UnboundedReceiver<Prompt>,
    /// What every subagent run does, for the agents' own transcripts.
    agent_events: UnboundedReceiver<(String, AgentViewEvent)>,
    render: R,
    /// Where the spinner's animation clock starts.
    spinner_epoch: std::time::Instant,
    recent: RecentModels,
    /// A model picked while a turn ran, applied once the turn is over: only the idle loop owns
    /// the runtime mutably.
    pending_pick: Option<(PickerPurpose, String)>,
    /// A model the human picked while the main model's usage window was spent; the turn applies
    /// it before it tries the request again.
    pending_usage_switch: Option<String>,
    /// The usage pause's total when the turn on screen started, so its clock leaves the waits out.
    paused_base: Duration,
    paused_base_for: Option<Instant>,
    /// A session picked in `/resume` while a turn ran, switched to once it is over.
    pending_resume: Option<String>,
    /// The AFK stretches the human left whose independent review has not run yet, by start
    /// position: a mode switch is immediate, the review waits for the end of the work in progress.
    pending_afk_review: Vec<u64>,
    /// Settings saved from `/config` that apply from the next launch, by key, as the label the
    /// panel shows; they outlive the panel so reopening it still shows them.
    config_pending: std::collections::BTreeMap<String, String>,
    /// Panel changes and picker requests made while a turn ran, carried out once it is over.
    pending_config: VecDeque<ConfigKey>,
    /// Requests the accounts screen made while a turn ran, carried out once it is over.
    pending_accounts: VecDeque<AccountsKey>,
    /// Requests the roles screen made while a turn ran, carried out once it is over.
    pending_roles: VecDeque<RolesKey>,
    /// Requests the plugins screen made while a turn ran, carried out once it is over.
    pending_plugins: VecDeque<PluginsKey>,
    data_dir: PathBuf,
    pending_drafts: fontaine_sdk::core::bug_drafts::Pending,
    user_config: Option<PathBuf>,
    env: EnvLookup,
    /// What starting each MCP server came to, for `/mcp`.
    mcp_status: Vec<(String, McpState)>,
    /// The MCP listing revision the command menu's prompt rows were built at: a move
    /// re-merges them, so the draw loop does not rebuild the rows on every frame.
    prompts_revision: Option<u64>,
    /// Where `/copy` sends text; the write's result comes back to the command.
    clipboard: ClipboardSink,
    /// Runs the editor `/memory` opens with the terminal handed over.
    suspend: Suspend,
    launcher: ui::Launcher,
    /// Set by `/resume` and `/branch`: the session the caller starts once this one has ended.
    switch: Option<SessionTarget>,
    /// Where the remote surface's network tasks wake the loop; `None` where nothing can.
    wake: Option<tokio::sync::mpsc::WeakUnboundedSender<Input>>,
    /// Remote control: off, starting, or live for this session.
    remote: ui::RemoteState,
    /// Address lookup the remote endpoint resolves controllers through; tests only.
    remote_lookup: Option<fontaine_remote::MemoryLookup>,
    /// How long the person at the host has to confirm a remote pairing.
    remote_pairing_timeout: Duration,
    /// The identity of the remote line being run, so everything it records carries it.
    current_remote: Option<fontaine_sdk::core::ledger::RemoteSender>,
    /// One poller per role, main first: the two accounts can differ.
    quota: [fontaine_sdk::core::quota::QuotaPoller; 2],
    quota_rx: [tokio::sync::watch::Receiver<fontaine_sdk::core::quota::QuotaSnapshot>; 2],
    /// Accounts whose quota failure was already reported, so a poller re-pointed by a credential
    /// rebuild does not repeat it.
    quota_warned: std::collections::HashSet<String>,
    /// How long the final exit may take, from the first quit request.
    quit_budget: Duration,
    /// Called once with the deadline when the final exit starts.
    on_quit: Option<Box<dyn FnMut(Instant)>>,
    /// Called right before the idle loop parks.
    on_park: Option<Box<dyn FnMut()>>,
    /// When the first quit request came. Latched: it never clears, and it decides every
    /// "does anything else start" question after it.
    quit_started: Option<Instant>,
    statusline: ui::StatusLineRunner,
}

/// Runs the interface until the user quits or `input` closes. `render` is called with the
/// interface state after every change; it may advance the transcript's commit cursor, and is
/// called once more with `App::flush` set so whatever is still held back reaches the terminal.
/// `notices.startup` is shown before every other notice; whatever arrives on `notices.feed`
/// while the session runs is shown as it comes.
pub async fn drive(
    mut setup: AgentSetup,
    launch_dir: PathBuf,
    notices: Notices,
    input: UnboundedReceiver<Input>,
    options: DriveOptions,
) -> Result<DriveOutcome, RuntimeError> {
    let Notices { startup, feed } = notices;
    let DriveOptions {
        budget,
        on_quit,
        wake,
        remote,
        remote_lookup,
        remote_pairing_timeout,
        render,
        clipboard,
        suspend,
        answer_grace,
        on_park,
        update,
    } = options;
    let (tx, prompts) = unbounded_channel();
    let feed_tx = tx.clone();
    let warn_tx = tx.clone();
    setup.approver = Arc::new(ChannelApprover { tx });
    let model = setup.models.main.reference.to_string();
    let mode = setup.mode;
    let primary_root = setup.roots[0].clone();
    let (history, history_error) = history::History::load(
        &setup.data_dir.join("history.jsonl"),
        &primary_root.display().to_string(),
    );
    let (recent, recent_error) = RecentModels::load(&setup.data_dir.join("recent_models.json"));
    let data_dir = setup.data_dir.clone();
    let user_config = setup.user_config.clone();
    let env = setup.env.clone();
    let env_lookup = env.clone();
    let launcher = ui::Launcher::for_platform(setup.git_bash.clone());
    let mut runtime = AgentRuntime::new(setup)?;
    let (agent_sink, agent_events) = unbounded_channel();
    runtime.state.set_agent_event_sink(agent_sink);
    // A pause waits for as long as it takes while the human can cancel it; while AFK nobody
    // can, so it gets the cap a headless run has.
    runtime
        .state
        .usage
        .set_wait(fontaine_sdk::core::gate::UsageWait {
            cap: None,
            afk_cap: Some(Duration::from_secs(
                runtime.config.headless.max_usage_wait_secs,
            )),
            exit: false,
        });
    runtime.record_session_start().await;
    // Merged into the prompts so a notice shows the way the approver's own do. Stopped with the
    // session; what it had not yet taken stays in the feed for the next one.
    let forwarder = feed.map(|feed| {
        tokio::spawn(async move {
            loop {
                let next = feed.lock().await.recv().await;
                let Some(notice) = next else {
                    return;
                };
                if feed_tx
                    .send(Prompt::Notice(notice.severity, notice.to_string()))
                    .is_err()
                {
                    return;
                }
            }
        })
    });
    let theme = Theme::preset(runtime.config.tui.theme);
    let quota = [
        fontaine_sdk::core::quota::QuotaPoller::new(),
        fontaine_sdk::core::quota::QuotaPoller::new(),
    ];
    let statusline_command = runtime.config.statusline.command.as_ref().map(|command| {
        StatuslineCommand::new(
            command,
            runtime.scrub_env().to_vec(),
            fontaine_sdk::core::tools::subprocess_env(&runtime.config),
            runtime.command_shell(),
            runtime.state.scope().primary().to_path_buf(),
        )
    });
    // The config check compiled the script once and threw the program away; compiling it again
    // here keeps the check free of what the interface holds.
    let statusline_program = runtime
        .config
        .statusline
        .script
        .as_deref()
        .map(StatuslineProgram::compile)
        .transpose()
        .expect("config validation has compiled the status line script");
    // The interface starts a turn on a note itself, between messages, and holds a scope around
    // every turn it runs.
    runtime.state.activity().set_delivers_between_messages(true);
    runtime.state.activity().require_scopes();
    let mut ui = Ui {
        hook_notifier: notify::Notifier::new(fontaine_sdk::core::config::NotifyMethod::Off),
        afk_stops: runtime.state.afk.stop_signal(),
        activity: runtime.activity(),
        update_rx: update.as_ref().map(Updater::subscribe),
        update,
        app: App::new(mode, model),
        input,
        prompts,
        agent_events,
        render,
        spinner_epoch: std::time::Instant::now(),
        recent,
        pending_usage_switch: None,
        paused_base: Duration::ZERO,
        paused_base_for: None,
        pending_pick: None,
        pending_resume: None,
        pending_afk_review: Vec::new(),
        config_pending: Default::default(),
        pending_config: VecDeque::new(),
        pending_accounts: VecDeque::new(),
        pending_roles: VecDeque::new(),
        pending_plugins: VecDeque::new(),
        data_dir,
        pending_drafts: Default::default(),
        user_config,
        env,
        mcp_status: Vec::new(),
        prompts_revision: None,
        clipboard,
        suspend,
        launcher,
        switch: None,
        wake,
        remote: ui::RemoteState::Off,
        remote_lookup,
        remote_pairing_timeout,
        current_remote: None,
        quota_rx: [quota[0].subscribe(), quota[1].subscribe()],
        quota,
        quota_warned: Default::default(),
        quit_budget: budget,
        on_quit,
        on_park,
        quit_started: None,
        statusline: ui::StatusLineRunner::new(
            statusline_command,
            statusline_program,
            statusbar::default_program().clone(),
        ),
    };
    ui.app.theme = theme;
    ui.app.answer_grace = answer_grace;
    // A link the browser refused reaches the person the way the approver's warnings do: the
    // transcript and the bug report's ring buffer.
    ui.app.set_warn_sink(Arc::new(move |message: &str| {
        let _ = warn_tx.send(Prompt::Notice(Severity::Warning, message.to_string()));
    }));
    // Config validation has parsed and scope-checked every entry, so a resolve failure here
    // would mean the merged config came from somewhere other than `config::load`.
    ui.app.keymap = keymap::Keymap::resolve(&runtime.config.keybindings)
        .expect("config validation has rejected invalid keybindings");
    ui.app.input.mode = runtime.config.tui.editor_mode;
    ui.app.transcript.glyphs = theme::Glyphs::from_env(
        (env_lookup)(theme::ASCII_GLYPHS_VAR)
            .and_then(|v| v.into_string().ok())
            .as_deref(),
    );
    ui.app.transcript.show_reasoning = runtime.config.tui.show_reasoning;
    if matches!(
        runtime.origin(),
        fontaine_sdk::core::agent::SessionOrigin::Continued { .. }
    ) {
        match fontaine_sdk::core::export::load_conversation(&runtime.session).await {
            Ok(conversation) => {
                let typed = runtime.session.ledger.view().user_messages.clone();
                ui.app.transcript.replay(&conversation, &typed);
            }
            Err(e) => ui.app.transcript.warning(
                "the earlier conversation could not be shown",
                Some(fontaine_sdk::tools::error_chain::chain(&e)),
            ),
        }
    }
    ui.app.history = history;
    ui.app.history_completion = runtime.config.tui.history_completion;
    ui.app.primary_root = primary_root;
    ui.app.todos.set_items(runtime.session.todos().root());
    for notice in startup
        .into_iter()
        .chain(runtime.startup_warnings().iter().cloned())
    {
        ui.app.transcript.push_notice(notice);
    }
    for error in [history_error, recent_error].into_iter().flatten() {
        ui.app.transcript.notice(error);
    }
    for notice in runtime
        .notices()
        .iter()
        .chain(runtime.scanner_notices())
        .cloned()
    {
        ui.app.transcript.push_notice(notice);
    }
    if let fontaine_sdk::core::agent::SessionOrigin::Continued { source, how, .. } =
        runtime.origin()
    {
        ui.app.transcript.notice(format!(
            "continuing session {source} ({how}) in {mode} mode, with no grants carried over",
            mode = mode.as_str()
        ));
    }
    let (skill_rows, hidden_skills) = commands::skill_menu(runtime.slash_skills());
    ui.app.device_skills = commands::skill_summaries(&skill_rows);
    ui.app.device_images = runtime.state.scratch.is_some();
    ui.app.slash.menu.extend(skill_rows);
    for name in hidden_skills {
        ui.app.transcript.notice(format!(
            "skill /{name} is hidden by the built-in command of the same name"
        ));
    }
    ui.app.slash.menu.sort_by(|a, b| a.name.cmp(&b.name));
    if mode.rules() == PermissionMode::Auto {
        ui.announce_auto(&runtime);
    } else {
        ui.announce_signed_out_guardian(&runtime);
    }
    if runtime.state.afk.snapshot().stopped.is_some() {
        ui.app.transcript.notice(
            "this session was stopped by the AFK temperature ceiling and no tool call will run until you review it: /afk report shows why, /afk review lets it continue",
        );
    }
    if runtime.state.afk_on() {
        ui.app.transcript.notice(
            "AFK mode is on: nothing is asked of you; each call that would have needed approval is denied. Shift+Tab leaves it.",
        );
    }
    ui.refresh_context(&runtime).await;
    // A bound project turns remote control on in every interactive session, `--resume` and
    // `--continue` included; `--remote` in one starts a single endpoint that also shows a ticket.
    match ui.startup_binding(&runtime) {
        Some(entry) => {
            ui.start_remote_bound(&runtime, entry, remote.then_some(remote::DEFAULT_TTL));
        }
        None if remote => ui.start_remote(&runtime, ui::StartPlan::ticket(remote::DEFAULT_TTL)),
        None => {}
    }
    if ui.start_mcp(&mut runtime).await {
        ui.run(&mut runtime, &launch_dir).await;
    }
    // Stopped with the session; what it had not yet taken stays in the feed for the next one.
    if let Some(forwarder) = &forwarder {
        forwarder.abort();
    }
    // Remote control goes down with the session, so a ticket cannot reach a later one; lines
    // still queued are dropped, never delivered across the boundary. A quit's deadline bounds
    // it, so an endpoint that will not close cannot hold the exit open; a switch and a closed
    // input have no deadline and wait for it.
    shutdown::within(
        ui.quit_deadline(),
        ui.remote_shutdown(&runtime, "the session ended"),
    )
    .await;
    if ui.switch.is_some() {
        // Whatever is still running is stopped with the session, before the hooks hear of the
        // end, so the final activity snapshot shows an idle session.
        runtime.state.agents().kill_all();
        runtime.state.agents().settle_killed().await;
        runtime.jobs().terminate_all().await;
        runtime.lsp().shutdown_all().await;
        runtime
            .fire_session_end("resume", fontaine_sdk::core::agent::TRANSITION_CAP)
            .await;
    } else {
        // An input that closed with no quit request still starts the clock here.
        ui.request_quit(&runtime);
        runtime
            .finish_final_shutdown(ui.quit_deadline().expect("the quit was just latched"))
            .await;
    }
    // What stays in the terminal is the main conversation, not an agent's view.
    if ui.app.viewing.is_some() {
        ui.app.view(None);
    }
    ui.app.flush = true;
    // The last frame is drawn outside `Ui::draw`, so the bar it flushes is rebuilt here.
    ui.refresh_statusline(&runtime);
    (ui.render)(&mut ui.app);
    Ok(ui
        .switch
        .take()
        .map_or(DriveOutcome::Exit, DriveOutcome::Switch))
}

type LiveScreen = Screen<Anchored<CrosstermBackend<FrameWriter>>>;

thread_local! {
    /// Set while a status-line program renders on this thread.
    static STATUSLINE_RENDERING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks a status-line render in progress on this thread for as long as it lives. The panic
/// hook leaves the terminal alone while it is set: a panic the render catches falls back to
/// the default line, and the session keeps drawing on the same terminal.
pub(crate) struct StatuslineRendering {
    was: bool,
}

impl StatuslineRendering {
    pub(crate) fn enter() -> StatuslineRendering {
        StatuslineRendering {
            was: STATUSLINE_RENDERING.with(|flag| flag.replace(true)),
        }
    }
}

impl Drop for StatuslineRendering {
    fn drop(&mut self) {
        STATUSLINE_RENDERING.with(|flag| flag.set(self.was));
    }
}

type PanicHook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync + 'static>;

/// The panic hook of a terminal session: it puts the terminal back and then runs `previous`,
/// except during a status-line render, whose panics the render catches.
pub(crate) fn terminal_panic_hook(previous: PanicHook) -> PanicHook {
    Box::new(move |info| {
        if STATUSLINE_RENDERING.with(std::cell::Cell::get) {
            return;
        }
        restore_terminal();
        previous(info);
    })
}

/// Undoes what `run` set up, apart from the live area.
pub(crate) fn restore_terminal() {
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        EndSynchronizedUpdate,
        DisableBracketedPaste,
        Show
    );
    let _ = disable_raw_mode();
}

/// The restore the exit watchdog runs: ends the synchronized update, erases the rows the
/// interface drew below the transcript and any welcome block (when there was a screen to
/// publish them) and restores the terminal's modes. The erase goes straight to stdout, since the
/// screen may still be locked by the render that kept the teardown from finishing.
fn restore_exited_terminal(exit_top: Option<ExitTop>) -> impl FnOnce() + Send + 'static {
    move || {
        let _ = ratatui::crossterm::execute!(std::io::stdout(), EndSynchronizedUpdate);
        if let Some(top) = &exit_top {
            screen::erase_live_on_stdout(top.row());
        }
        restore_terminal();
    }
}

/// Puts the terminal back however the interface exits, panics included. Only the graphical
/// renderer has a live area to clear; the linear one leaves the cursor on a fresh line.
struct TerminalGuard {
    screen: Option<Arc<Mutex<LiveScreen>>>,
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        // After a panic the hook has already restored the terminal and printed its message in
        // the live area, which clearing would erase.
        if !std::thread::panicking() {
            match &self.screen {
                Some(screen) => {
                    if let Ok(mut screen) = screen.lock() {
                        let _ = screen.clear_live();
                    }
                }
                None => {
                    use std::io::Write;
                    let mut out = std::io::stdout();
                    let _ = out.write_all(b"\r\n");
                    let _ = out.flush();
                }
            }
        }
        restore_terminal();
    }
}

pub(crate) fn read_terminal(tx: &UnboundedSender<Input>, stop: &AtomicBool, pause: &ReaderPause) {
    while !stop.load(Ordering::Relaxed) && !tx.is_closed() {
        if pause.requested.load(Ordering::SeqCst) {
            pause.parked.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        pause.parked.store(false, Ordering::SeqCst);
        // Console input mode is shared with child processes, so reclaim it before every wait.
        console::claim_input();
        match event::poll(Duration::from_millis(100)) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return,
        }
        let event = match event::read() {
            Ok(event) => event,
            Err(_) => return,
        };
        let input = match event {
            Event::Key(key) if paste_burst::enabled() && paste_burst::is_burst_key(&key) => {
                let (inputs, error) = paste_burst::coalesce(key, |gap| {
                    if stop.load(Ordering::Relaxed) || pause.requested.load(Ordering::SeqCst) {
                        return Ok(None);
                    }
                    console::claim_input();
                    if event::poll(gap)? {
                        event::read().map(Some)
                    } else {
                        Ok(None)
                    }
                });
                for input in inputs {
                    if tx.send(input).is_err() {
                        return;
                    }
                }
                if error.is_some() {
                    return;
                }
                continue;
            }
            Event::Key(key) => Input::Key(key),
            Event::Paste(text) => Input::Paste(text),
            Event::Resize(..) => Input::Resize,
            _ => continue,
        };
        if tx.send(input).is_err() {
            return;
        }
    }
}

/// Takes over the terminal and runs the session. With `screen_reader` the interface is the
/// linear one instead of the live area.
pub async fn run(
    setup: AgentSetup,
    launch_dir: PathBuf,
    screen_reader: Option<accessibility::Source>,
    notices: Notices,
    remote: bool,
    updates: Option<Updater>,
) -> Result<RunOutcome, RuntimeError> {
    enable_raw_mode().map_err(|e| RuntimeError::caused("could not start the terminal UI", e))?;
    console::claim_input();
    let _ = ratatui::crossterm::execute!(std::io::stdout(), EnableBracketedPaste);
    std::panic::set_hook(terminal_panic_hook(std::panic::take_hook()));
    let mut exit_top: Option<ExitTop> = None;
    let screen = if screen_reader.is_some() {
        None
    } else {
        match Screen::new(
            Anchored::new(CrosstermBackend::new(FrameWriter::stdout())),
            || Anchored::new(CrosstermBackend::new(FrameWriter::discarding(Tty::std()))),
        ) {
            Ok(screen) => {
                exit_top = Some(screen.exit_top());
                Some(Arc::new(Mutex::new(
                    screen.with_notify(setup.config.tui.notify),
                )))
            }
            Err(e) => {
                restore_terminal();
                return Err(RuntimeError::caused("could not start the terminal UI", e));
            }
        }
    };
    let _guard = TerminalGuard {
        screen: screen.clone(),
    };

    let (tx, rx) = unbounded_channel();
    let wake = tx.downgrade();
    let stop = Arc::new(AtomicBool::new(false));
    let pause = Arc::new(ReaderPause::default());
    let reader = {
        let (stop, pause) = (stop.clone(), pause.clone());
        tokio::task::spawn_blocking(move || read_terminal(&tx, &stop, &pause))
    };
    let suspend: Suspend = {
        let screen = screen.clone();
        let pause = pause.clone();
        Box::new(move |work| {
            pause.pause();
            match &screen {
                Some(screen) => {
                    if let Ok(mut screen) = screen.lock() {
                        let _ = screen.clear_for_child();
                    }
                }
                None => {
                    use std::io::Write;
                    let mut out = std::io::stdout();
                    let _ = out.write_all(b"\r\n");
                    let _ = out.flush();
                }
            }
            restore_terminal();
            work();
            // The editor may have left the terminal anywhere; a failure here shows as the next
            // frame failing, which ends the session like any lost terminal.
            let _ = enable_raw_mode();
            let _ = ratatui::crossterm::execute!(std::io::stdout(), EnableBracketedPaste);
            if let Some(screen) = &screen
                && let Ok(mut screen) = screen.lock()
            {
                let _ = screen.resume();
            }
            pause.resume();
        })
    };
    // A failed write means stdout is gone: ending the reader closes the input and the session
    // ends the way it does when the terminal closes.
    let on_error = stop.clone();
    let mut linear = linear::Linear::new(std::io::stdout());
    let hyperlinks = hyperlink::supported(|k| std::env::var(k).ok(), cfg!(windows));
    // Armed from inside the session at the first quit request, and kept out of it so it outlives
    // everything the caller tears down after this returns.
    let armed: Arc<Mutex<Option<ExitWatchdog>>> = Arc::default();
    let on_quit = {
        let armed = armed.clone();
        move |deadline: Instant| {
            let watchdog =
                ExitWatchdog::arm(deadline, restore_exited_terminal(exit_top.clone()), || {
                    std::process::exit(0)
                });
            // Display-only slot for the watchdog handle; a poisoned lock still holds it.
            *fontaine_sdk::tools::lock::lock_recovering(&armed) = Some(watchdog);
        }
    };
    let result = drive(
        setup,
        launch_dir,
        notices,
        rx,
        DriveOptions {
            render: Box::new(move |app| {
                let rendered = match &screen {
                    Some(screen) => {
                        app.links.enabled = hyperlinks;
                        match screen.lock() {
                            Ok(mut screen) => if app.flush {
                                screen.commit_all(app)
                            } else {
                                screen.render(app)
                            }
                            .is_ok(),
                            Err(_) => false,
                        }
                    }
                    None => {
                        app.linear = true;
                        linear.render(app).is_ok()
                    }
                };
                if !rendered {
                    on_error.store(true, Ordering::Relaxed);
                }
            }),
            clipboard: Box::new(clipboard::copy),
            suspend,
            budget: FINAL_SHUTDOWN_BUDGET,
            on_quit: Some(Box::new(on_quit)),
            wake: Some(wake),
            remote,
            remote_lookup: None,
            remote_pairing_timeout: fontaine_remote::PAIRING_TIMEOUT,
            answer_grace: confirm_prompt::ANSWER_GRACE,
            on_park: None,
            update: updates,
        },
    )
    .await;
    stop.store(true, Ordering::Relaxed);
    // The slot only holds the watchdog handle; a poisoned lock still holds it.
    let watchdog = fontaine_sdk::tools::lock::lock_recovering(&armed).take();
    // A reader stuck in a read must not hold the exit past its deadline.
    let _ = match watchdog.as_ref() {
        Some(watchdog) => tokio::time::timeout(
            watchdog
                .deadline()
                .saturating_duration_since(Instant::now()),
            reader,
        )
        .await
        .ok(),
        None => Some(reader.await),
    };
    result.map(|outcome| RunOutcome { outcome, watchdog })
}

#[cfg(test)]
mod statusline_rendering_tests {
    use super::*;

    fn rendering() -> bool {
        STATUSLINE_RENDERING.with(std::cell::Cell::get)
    }

    #[test]
    fn the_flag_is_set_for_the_render_and_cleared_when_the_guard_ends() {
        assert!(!rendering());
        {
            let _outer = StatuslineRendering::enter();
            assert!(rendering());
            {
                let _inner = StatuslineRendering::enter();
                assert!(rendering());
            }
            assert!(rendering(), "an inner guard leaves the outer one's flag");
        }
        assert!(!rendering());
    }

    #[test]
    fn a_render_sets_the_flag_around_the_program_and_clears_it_after_a_failure() {
        let program = fontaine_sdk::core::statusline::StatuslineProgram::compile(
            r#"pub fn statusline(ctx) { ctx.format("{nope}") }"#,
        )
        .unwrap();
        let result = statusbar::render_program(&program, &Default::default());
        assert!(result.is_err());
        assert!(!rendering());
    }
}

#[cfg(test)]
mod build_version_tests {
    use super::*;

    #[test]
    fn the_recorded_version_wins_and_the_package_version_is_the_fallback() {
        let info = BuildInfo {
            version: "9.9.9-dev+abc123",
            git_sha: "abc123",
            target: "t",
        };
        assert_eq!(version_or_package(Some(&info)), "9.9.9-dev+abc123");
        assert_eq!(version_or_package(None), env!("CARGO_PKG_VERSION"));
    }
}
