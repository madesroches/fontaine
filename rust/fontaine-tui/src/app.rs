//! The interface state and what each input does to it. Nothing here touches the terminal or the
//! session: key handling returns an [`Action`] for the driver to carry out, so tests can feed
//! keys directly.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use fontaine_sdk::core::agent::SUGGESTION_BACKOFF;
use fontaine_sdk::core::audit::DecisionRecord;
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::permissions::{Answer, ApprovalRequest, PauseChoice, UnavailableChoice};
use fontaine_sdk::core::statusline::{RecentVerdict, Role, StatuslineState};
use fontaine_sdk::core::steering::Queued;
use fontaine_sdk::core::turn::SessionEvent;
use fontaine_sdk::tools::ask_user::{Question, QuestionReply};
use fontaine_sdk::tools::mcp::{ElicitReply, ElicitRequest};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tokio::sync::oneshot;

use crate::accounts_screen::{AccountsKey, AccountsScreen};
use crate::agent_list::{AgentList, ListKey, ListRow};
use crate::agents_panel::{AgentsPanel, PanelKey};
use crate::approval::Approval;
use crate::commands::{MenuEntry, builtin_menu, common_prefix, match_menu, parse_command};
use crate::complete::{self, Token};
use crate::config_panel::{ConfigKey, ConfigPanel};
use crate::denials::{DeniedKey, DeniedList, UnavailableAnswer};
use crate::dialogs::{Dialog, DialogKind, Dialogs};
use crate::elicitation::ElicitDialog;
use crate::history::History;
use crate::input::{
    InputBuffer, MAX_ATTACHMENT_BYTES, PendingAttachment, PendingMedia, typed_char,
};
use crate::keymap::Keymap;
use crate::model_picker::{ModelPicker, PickerKey, PickerPurpose};
use crate::notify::PromptKind;
use crate::overlay_view::{OverlayView, OverlayWidget};
use crate::overlays::Layer;
use crate::plugins_screen::{PluginsKey, PluginsScreen};
use crate::question::QuestionPanel;
use crate::resume_picker::{ResumeKey, ResumePicker};
use crate::rewind::{RewindKey, RewindPicker};
use crate::roles_screen::{RolesKey, RolesOutcome, RolesScreen};
use crate::theme::Theme;
use crate::todo_panel::TodoPanel;
use crate::transcript::{Entry, ToolStatus, Transcript};
use crate::transcript_view::{TranscriptKey, TranscriptView};
use crate::url_elicitation::{ElicitKey, UrlElicitationPanel, WarnSink};
use crate::usage_prompt::UsagePauseAnswer;
use fontaine_sdk::core::checkpoint::{RewindPlan, RewindWhat};
use fontaine_sdk::core::keybindings::TuiAction;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

pub use crate::commands::Command;

/// One thing the terminal told us.
#[derive(Clone, Debug)]
pub enum Input {
    Key(KeyEvent),
    Paste(String),
    Resize,
    /// Remote control has something for the loop: a line queued, a device answer or interrupt,
    /// a pairing to confirm, a snapshot to provide, or the endpoint finished starting. It carries
    /// nothing; the loop looks in the surface's slots and the steering queue.
    Remote,
}

/// A human's answer to a one-off dialog, or a key a dialog turned into a request.
#[derive(Clone, Debug, PartialEq)]
pub enum DialogAnswer {
    /// The human answered the unavailable-guardian prompt.
    Guardian(UnavailableAnswer),
    /// The human answered the usage-pause prompt.
    UsagePause(UsagePauseAnswer),
    /// The human answered the question about starting a repository's MCP server.
    Server(bool),
    /// The human answered the confirmation of a device pairing.
    Pairing(bool),
    /// The human answered the `/guardian-disable` confirmation.
    GuardianOff(bool),
    /// `c` in the ticket dialog: copy the ticket to the clipboard.
    CopyTicket,
    /// The human answered the `/bug` preview.
    Bug(crate::bug_prompt::BugAnswer),
    /// The human answered the `/afk review` confirmation.
    AfkReview(bool),
    /// The human answered the `/skills trust` confirmation.
    SkillTrust(bool),
    /// The answer to the `/plugin install` or `/plugin update` confirmation.
    PluginApprove(bool),
    /// The human answered the `/auto-mode-setup` review of the scan's proposals.
    SetupReview(bool),
    /// The human answered the `/auto-mode-setup` offer of the guardian composition; `None`
    /// declined.
    SetupComposition(Option<fontaine_sdk::core::composition_offer::Offer>),
}

/// A change to the session or the settings: run by a loop that holds `&mut AgentRuntime`,
/// stored for `drain_deferred` by one that does not.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionChange {
    /// The human chose `<account>/<model>` in the model picker.
    PickModel(PickerPurpose, String),
    /// The human chose a session in the `/resume` picker.
    ResumeSession(String),
    /// The accounts screen asks for something done.
    Accounts(AccountsKey),
    /// The roles screen asks for something done.
    Roles(RolesKey),
    /// The plugins screen asks for something done.
    Plugins(PluginsKey),
    /// The settings panel asks for a value to be saved or reset.
    Config(ConfigKey),
    /// The settings panel hands over to the model picker.
    OpenPicker,
    /// The settings panel hands over to the accounts screen.
    OpenAccounts,
    /// The settings panel hands over to the roles screen, on the row this names when it names
    /// one.
    OpenRoles(Option<&'static str>),
}

/// A request about a running subagent or background job, served by every loop.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentRequest {
    /// The human asked to stop a subagent.
    Kill(String),
    /// Text typed in a subagent's view, for that agent.
    Message { id: String, text: String },
    /// The human asked to kill a background job.
    KillJob(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    Submit(String, Vec<PendingAttachment>),
    /// Ctrl+V: read the clipboard image into the session scratch directory and chip it.
    AttachClipboard,
    /// Input typed while the agent works: a plain message, a skill invocation, a built-in
    /// command or a `!` line, queued as typed until the turn ends.
    Queue(Queued),
    /// A command that acts on the UI alone, run immediately even mid-turn; `raw` is the
    /// trimmed line for the history.
    Command {
        command: Command,
        raw: String,
    },
    /// Take the queued messages back into the input.
    EditQueued,
    /// A `!` command, without the `!`.
    Shell(String),
    CycleMode,
    Interrupt,
    Quit,
    /// The human approved denied call `n` (as `/denied` lists it) for one retry.
    RetryDenied(usize),
    /// The human chose a prompt in the `/rewind` picker, which waits for what a rewind to it
    /// would do.
    SelectRewind(u64),
    /// The human confirmed a rewind.
    Rewind {
        plan: RewindPlan,
        what: RewindWhat,
        overwrite_changed: bool,
    },
    /// Esc twice at an idle, empty prompt.
    OpenRewind,
    /// Esc at the idle prompt while a self-paced loop waits for its next iteration.
    CancelWakeup,
    /// A dialog's answer.
    Dialog(DialogAnswer),
    /// A change to the session or the settings.
    Session(SessionChange),
    /// A request about a subagent or background job.
    Agent(AgentRequest),
}

/// Where the device that answered a prompt is left for the approver that waits on the reply.
pub(crate) type Attribution =
    std::sync::Arc<std::sync::Mutex<Option<fontaine_sdk::core::ledger::RemoteSender>>>;

/// Why a device's answer to a dialog was not applied. The dialog stays as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceRefusal {
    /// The person at the host is typing into the dialog.
    LocalInput,
    /// The choice is not among those the dialog offers.
    NotOffered,
    /// The choice exists but a device may not make it.
    NotReachable,
    FeedbackTooLong,
    /// The answer was made against a question or option set the panel has moved past.
    Stale,
    /// No open dialog of that kind has that id.
    NoSuchDialog,
    /// The dialog is open but only the host terminal may answer it.
    LocalOnly,
}

impl DeviceRefusal {
    pub(crate) fn text(self) -> &'static str {
        match self {
            DeviceRefusal::LocalInput => {
                "the person at the host is answering this one; try again once they finish"
            }
            DeviceRefusal::NotOffered => "that choice is not offered by this dialog",
            DeviceRefusal::NotReachable => {
                "that choice changes the host's settings and can only be made at the host"
            }
            DeviceRefusal::FeedbackTooLong => "deny feedback is capped at 1 KiB",
            DeviceRefusal::Stale => "that answer was for a question that is no longer showing",
            DeviceRefusal::NoSuchDialog => "no such dialog is open",
            DeviceRefusal::LocalOnly => "this dialog can only be answered at the host",
        }
    }
}

/// What a device picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeviceAnswer {
    Approval {
        choice: String,
        feedback: Option<String>,
    },
    Question {
        index: usize,
        options: Vec<String>,
        reply: String,
    },
}

/// Ctrl-R: the query typed so far and the history entry it found.
#[derive(Clone, Debug, Default)]
pub struct HistorySearch {
    pub query: String,
    /// Index into the history of the match shown.
    pub found: Option<usize>,
}

/// A prompt suggestion being asked for. Dropping it ends the call, so a turn that starts, a quit
/// or a reset needs no further bookkeeping to stop it.
pub struct PendingSuggestion {
    task: tokio::task::JoinHandle<()>,
    pub reply: oneshot::Receiver<Option<String>>,
}

impl PendingSuggestion {
    pub fn new(
        task: tokio::task::JoinHandle<()>,
        reply: oneshot::Receiver<Option<String>>,
    ) -> PendingSuggestion {
        PendingSuggestion { task, reply }
    }
}

impl Drop for PendingSuggestion {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The `@` candidates for the token under the cursor.
#[derive(Clone, Debug)]
pub struct CompletionList {
    pub mention: Token,
    pub matches: Vec<complete::Candidate>,
    pub selected: usize,
}

/// What the human sees of one subagent: its own transcript, drawn like the main chat's.
#[derive(Default)]
pub struct AgentView {
    pub transcript: Transcript,
}

/// Warnings kept for the bug report.
pub const WARNING_RING: usize = 50;

/// Human turns after which the suggestion back-off expires.
pub const SUGGESTION_BACKOFF_TURNS: u32 = 5;

/// What a view that cannot run a command tells the human.
pub const MAIN_ONLY: &str = "switch back to main to run this (↓ then Enter on main)";

/// What the conversation holds against the model's window, as the status bar shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextFigures {
    pub used: u64,
    /// `None` when the model's window is not known.
    pub window: Option<u32>,
}

/// The unaccepted rest of a partly accepted prompt suggestion, valid while the input still
/// holds exactly `anchor`.
struct SuggestionRest {
    anchor: String,
    rest: String,
}

/// How much ghost text a key takes.
enum GhostAccept {
    All,
    Word,
}

/// What the status bar shows besides the input: counts, the goal, the line a script rendered and
/// where the session is.
#[derive(Default)]
pub struct StatusFigures {
    /// Subagents running right now, for the status bar.
    pub running_agents: usize,
    /// Background shells still running, for the status bar.
    pub background_shells: usize,
    /// Monitors still running, for the status bar.
    pub background_monitors: usize,
    /// Scheduled tasks, for the status bar.
    pub scheduled: usize,
    /// The active goal's age and whether it waits for the user, for the status bar.
    pub goal: Option<(std::time::Duration, bool)>,
    /// The status bar's line as the script last rendered it; drawn as it stands, never
    /// re-evaluated by the frame. Empty until the first draw.
    pub statusline: Option<StatuslineState>,
    /// The context window as of the last refresh, for the status bar: read, never awaited, when
    /// the bar is built.
    pub context: Option<ContextFigures>,
    /// The viewed agent's own context figures, when one is on screen; `None` when it has none yet.
    pub viewed_context: Option<ContextFigures>,
    /// The last good line produced by a configured `[statusline]` command, if any.
    pub command_line: Option<String>,
    /// Last gate decisions carrying a guardian verdict, oldest first, capped at 5.
    recent_verdicts: std::collections::VecDeque<RecentVerdict>,
    /// Where the main agent's next shell call starts, for the status bar. Empty until the
    /// first draw.
    pub cwd: PathBuf,
    /// What a remote device names this session by; refreshed on every draw.
    pub session_identity: fontaine_remote::SessionIdentity,
    /// The git branch (or the short commit of a detached `HEAD`) checked out at `cwd`.
    pub branch: Option<String>,
    /// The home directory, which the status bar writes as `~`.
    pub home: Option<PathBuf>,
    /// The `HEAD` file found for a directory, so a redraw reads it again without a new walk. A
    /// directory with no repository is searched again at every draw, so a `git init` shows.
    head_cache: Option<(PathBuf, Option<PathBuf>)>,
}

/// The prompt suggestion, its back-off and the turn bookkeeping that drives both.
#[derive(Default)]
pub struct SuggestionState {
    /// The model's proposed next prompt, drawn dimmed in the empty input until the human types,
    /// presses Esc or starts a turn.
    pub suggestion: Option<String>,
    /// What is left of a partly accepted suggestion, shown while the input is still `anchor`.
    suggestion_rest: Option<SuggestionRest>,
    /// Suggestions dismissed unused since one was last accepted.
    pub unused_suggestions: u32,
    /// Human turns that ended while the back-off held; it expires after
    /// `SUGGESTION_BACKOFF_TURNS`.
    pub backed_off_turns: u32,
    /// The next turn is started by the harness, not typed by the human.
    pub automatic_next: bool,
    /// The turn running or last run was started by the harness.
    pub automatic_turn: bool,
    /// The suggestion call in flight; dropping it ends the call.
    pub pending_suggestion: Option<PendingSuggestion>,
    /// A turn ended and the next idle moment may ask for a suggestion.
    pub suggestion_due: bool,
    /// The last turn ended in an answer, not an error or an interrupt.
    pub last_turn_finished: bool,
    /// Model turns that ended in an answer in this conversation.
    pub completed_turns: u32,
}

/// The `/` menu and the `@` completion list with what keeps them closed or current.
#[derive(Default)]
pub struct SlashState {
    /// The commands and user-invocable skills the `/` menu lists.
    pub menu: Vec<MenuEntry>,
    /// The MCP prompt rows the menu was last built with, which a divergence rebuilds it.
    pub menu_prompts: Vec<(String, Option<String>, String)>,
    /// Prompt shadowing notices already shown, so a rebuild does not repeat them.
    hidden_prompt_notices: std::collections::HashSet<String>,
    /// Where the `/` token starts and the name typed after it, which the menu selection applies
    /// to, and the selected row. A different token reads as row 0, so typing needs no reset.
    slash_selected: (usize, String, usize),
    /// The input text the human closed the `/` menu on, which keeps it closed until it changes.
    slash_dismissed: Option<String>,
    pub completion: Option<CompletionList>,
    /// The mention whose list the human closed, which stays closed until the token changes.
    dismissed: Option<(usize, String)>,
    /// The workspace files `@` completes, as paths under the roots.
    files: Arc<Vec<String>>,
    /// The MCP resources `@` completes, copied from the runtime each draw.
    mcp_mentions: Arc<Vec<fontaine_sdk::core::agent::McpResourceSummary>>,
}

/// The status bar's `remote` segment: what it reads and the role it is drawn in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteIndicator {
    pub text: String,
    pub role: Role,
}

impl RemoteIndicator {
    pub fn dim(text: impl Into<String>) -> RemoteIndicator {
        RemoteIndicator {
            text: text.into(),
            role: Role::Dim,
        }
    }

    pub fn warning(text: impl Into<String>) -> RemoteIndicator {
        RemoteIndicator {
            text: text.into(),
            role: Role::Warning,
        }
    }
}

pub struct App {
    /// The main conversation.
    pub transcript: Transcript,
    /// The subagents' transcripts, by agent id, filled as their events arrive.
    pub agent_views: HashMap<String, AgentView>,
    /// Every subagent of the tree, listed or not, as devices see them; written with the list
    /// below the status line.
    pub(crate) agent_summaries: Vec<crate::remote::AgentSummary>,
    /// The user-invocable skills a device may offer after `/`; set with the menu's skill rows.
    pub(crate) device_skills: Vec<crate::remote::SkillSummary>,
    /// Whether the session has a scratch directory a device's images can be saved in.
    pub(crate) device_images: bool,
    /// The agent whose transcript is on screen; `None` is the main conversation.
    pub viewing: Option<String>,
    /// The next render erases the screen and its scrollback and writes the shown transcript
    /// again from the top.
    pub reprint: bool,
    /// A one-line reason Enter did nothing, shown in the status bar until the next input event or
    /// the end of the turn. Kept out of the transcript so repeated Enters add no history.
    pub refusal: Option<String>,
    /// A one-line result (a clipboard notice, the model-capability warning, or that there is no
    /// card to open), shown in the status bar until the next input event or the start or end of
    /// a turn. Kept apart from `refusal`, which shows only while a turn runs.
    pub attach_notice: Option<String>,
    /// The screen wrote transcript rows into scrollback while an overlay covered the live
    /// area, which leaves the last messages out of sight when it closes.
    pub committed_under_overlay: bool,
    /// The agents listed below the status line.
    pub agent_list: AgentList,
    /// The linear renderer draws no agent list, so the keyboard must never move onto it.
    pub linear: bool,
    pub(crate) links: crate::hyperlink::Links,
    /// What the surface shows of the session, refreshed whole.
    pub session: SessionSnapshot,
    pub input: InputBuffer,
    /// The keystroke→action table in force; built from `[keybindings]` over the defaults.
    pub keymap: Keymap,
    pub running: bool,
    /// When the main conversation's current model turn began; see [`App::set_running`].
    pub turn_started: Option<std::time::Instant>,
    /// `turn_started` as of the last redraw, so rendering reads no clock.
    pub turn_elapsed: Option<std::time::Duration>,
    /// The working indicator's animation step, set from the clock by each redraw.
    pub spinner_frame: u64,
    pub turn_tokens: crate::spinner::TurnTokens,
    pub approval: Option<Approval>,
    /// Approvals waiting behind the open one: several agents can ask at once.
    pub queued_approvals: VecDeque<Approval>,
    /// The model's questions for the human, the one being answered first. They wait behind an
    /// open approval, which can come from a subagent while the root asks.
    pub questions: VecDeque<QuestionPanel>,
    /// MCP servers' requests for input, the one being answered first. They wait behind the
    /// model's questions and behind each other.
    pub elicitations: VecDeque<ElicitDialog>,
    /// Where a warning about a link open failure is reported; the driver points it at the
    /// prompt channel so the warning reaches the transcript and the bug report's ring buffer.
    warn_sink: WarnSink,
    /// The `/agents` panel while it is open.
    pub agents: Option<AgentsPanel>,
    /// The model's task list, shown above the input.
    pub todos: TodoPanel,
    /// The full transcript view while it is open.
    pub transcript_view: Option<TranscriptView>,
    /// The next render of the linear renderer prints the settled transcript in full; it opens
    /// no overlay.
    pub transcript_print: bool,
    /// The next render of the linear renderer prints the latest tool call or reasoning card in
    /// full.
    pub card_print: bool,
    /// The one-off dialogs: the ticket, the unavailable-guardian and usage-pause prompts, and the
    /// confirmations. Only the host terminal answers a pairing.
    pub dialogs: Dialogs,
    /// The status-bar figures.
    pub status: StatusFigures,
    /// The prompt suggestion, its back-off and the turn bookkeeping that drives both.
    pub suggest: SuggestionState,
    /// The `/` menu and the `@` completion list with what keeps them closed or current.
    pub slash: SlashState,
    /// What the status bar says of remote control and attached devices; `None` when it is off.
    pub remote_indicator: Option<RemoteIndicator>,
    /// This UI is a `fontaine attach` device: the panel and its keys are the host's alone.
    pub attached_device: bool,
    /// Warnings shown this session, newest last, for the bug report. Display-only state.
    pub recent_warnings: std::collections::VecDeque<String>,
    /// Bug-report drafts the model queued, for the footer; `None` keeps the footer silent.
    pub bug_drafts: Option<usize>,
    /// The subscription quota of each account that has a source, from the pollers' last
    /// snapshots.
    pub usage: Vec<fontaine_sdk::core::quota::AccountUsage>,
    /// When `usage` was taken: a draw reads no clock and does no I/O.
    pub usage_as_of: std::time::SystemTime,
    /// What the updater last learned about this install, as the welcome block shows it.
    pub update: crate::UpdateState,
    /// The `/model` picker, or a roles dialog's entry picker, while it is open.
    pub models: Option<ModelPicker>,
    /// The `/resume` picker while it is open.
    pub resume: Option<ResumePicker>,
    /// The `/rewind` picker while it is open.
    pub rewind: Option<RewindPicker>,
    /// When an Esc nothing else claimed was pressed, for the second of a double press.
    pub(crate) last_esc: Option<std::time::Instant>,
    /// The `/config` panel while it is open.
    pub config: Option<ConfigPanel>,
    /// The accounts screen while it is open.
    pub accounts: Option<AccountsScreen>,
    /// The roles screen while it is open.
    pub roles: Option<RolesScreen>,
    /// The plugins screen while it is open.
    pub plugins: Option<PluginsScreen>,
    /// `/denied` while it is open.
    pub denied: Option<DeniedList>,
    /// Harness notes the next message to the agent carries, such as a retry the human approved.
    /// They are not the user's words and never enter the ledger as such.
    pub pending_notices: Vec<String>,
    /// Set as the session ends: the next render writes out everything still held back.
    pub flush: bool,
    /// How long a new prompt ignores answer keys. Tests set it to zero.
    pub answer_grace: std::time::Duration,
    /// A `!` command is running; nothing can be queued or sent until it ends.
    pub shell_running: bool,
    pub history: History,
    /// Show the most recent history entry that extends the typed text as ghost text.
    pub history_completion: bool,
    pub search: Option<HistorySearch>,
    /// The exact input whose `!` shell ghost Esc dismissed; it stays hidden until the text changes.
    ghost_dismissed: Option<String>,
    pub primary_root: PathBuf,
    pub theme: Theme,
}

/// What the surface shows of the session, refreshed whole from the runtime (or, on a device,
/// from the host's status) so no field is newer than another.
#[derive(Clone, Debug)]
pub struct SessionSnapshot {
    pub mode: PermissionMode,
    /// The escape hatch is on; the status bar says so for as long as it stays on.
    pub guardian_off: bool,
    /// AFK mode is on; the status bar says so.
    pub afk: bool,
    /// A temperature stop waits for `/afk review`; the status bar says so.
    pub afk_stopped: bool,
    pub model: String,
    /// The session's reasoning effort; `None` is the model's own default.
    pub effort: Option<fontaine_sdk::core::effort::Effort>,
    /// Whether the current model's catalog row says it takes images, for the attach warning.
    pub model_accepts_images: bool,
    /// Messages waiting for the agent's next tool result, copied from the session.
    pub queued: Vec<String>,
    /// What the human typed to the viewed agent that it has not read yet.
    pub queued_agent: Vec<String>,
    /// A self-paced loop has its next iteration pending, which Esc at the idle prompt cancels.
    pub wakeup_pending: bool,
    /// `paused — work usage window spent, resets 14:30 (in 2h 14m)` while a pause is in force,
    /// as of the last redraw so rendering reads no clock.
    pub usage_pause_text: Option<String>,
}

/// The `/` menu while it is open.
pub struct SlashMenu<'a> {
    /// The `/token` under the cursor; `token.query` is the typed name.
    pub token: Token,
    /// Whether the token is the whole input, the only place Enter belongs to the menu.
    pub bare: bool,
    pub matches: Vec<&'a MenuEntry>,
    pub selected: usize,
}

/// How soon the second Esc must follow the first to open `/rewind`.
const ESC_DOUBLE_PRESS: std::time::Duration = std::time::Duration::from_millis(600);

/// What a pasted file path becomes: an attachment when the paste is one line naming an
/// existing PDF; `None` for anything else, which stays typed text. Terminals deliver a
/// dropped file as a paste of its path.
fn dropped_pdf(text: &str) -> Option<PendingAttachment> {
    use std::io::Read as _;

    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains(['\n', '\r']) {
        return None;
    }
    let path = PathBuf::from(trimmed.trim_matches(['"', '\'']));
    // Stat before opening: metadata does not block on a FIFO or device, but
    // opening and reading one on the UI thread would.
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut head = [0u8; 5];
    std::fs::File::open(&path)
        .ok()?
        .read_exact(&mut head)
        .ok()?;
    if &head != b"%PDF-" {
        return None;
    }
    let size = metadata.len();
    let label = path.file_name()?.to_string_lossy().into_owned();
    Some(PendingAttachment {
        label,
        path,
        media: PendingMedia::Pdf,
        size,
    })
}

impl App {
    pub fn new(mode: PermissionMode, model: String) -> App {
        App {
            transcript: Transcript::default(),
            agent_views: HashMap::new(),
            agent_summaries: Vec::new(),
            device_skills: Vec::new(),
            device_images: false,
            viewing: None,
            reprint: false,
            refusal: None,
            attach_notice: None,
            committed_under_overlay: false,
            agent_list: AgentList::default(),
            linear: false,
            links: crate::hyperlink::Links::default(),
            session: SessionSnapshot {
                mode,
                guardian_off: false,
                afk: false,
                afk_stopped: false,
                model,
                effort: None,
                model_accepts_images: false,
                queued: Vec::new(),
                queued_agent: Vec::new(),
                wakeup_pending: false,
                usage_pause_text: None,
            },
            input: InputBuffer::default(),
            keymap: Keymap::default(),
            running: false,
            turn_started: None,
            turn_elapsed: None,
            spinner_frame: 0,
            turn_tokens: Default::default(),
            approval: None,
            queued_approvals: VecDeque::new(),
            questions: VecDeque::new(),
            elicitations: VecDeque::new(),
            agents: None,
            todos: TodoPanel::default(),
            transcript_view: None,
            transcript_print: false,
            card_print: false,
            dialogs: Dialogs::default(),
            status: StatusFigures::default(),
            suggest: SuggestionState::default(),
            slash: SlashState {
                menu: builtin_menu(),
                ..Default::default()
            },
            remote_indicator: None,
            attached_device: false,
            recent_warnings: Default::default(),
            warn_sink: Arc::new(|message| eprintln!("fontaine: warning: {message}")),
            bug_drafts: None,
            usage: Vec::new(),
            usage_as_of: std::time::SystemTime::UNIX_EPOCH,
            update: crate::UpdateState::Idle,
            models: None,
            resume: None,
            rewind: None,
            last_esc: None,
            config: None,
            accounts: None,
            roles: None,
            plugins: None,
            denied: None,
            pending_notices: Vec::new(),
            flush: false,
            answer_grace: crate::confirm_prompt::ANSWER_GRACE,
            shell_running: false,
            history: History::in_memory(""),
            history_completion: true,
            search: None,
            ghost_dismissed: None,
            primary_root: PathBuf::new(),
            theme: Theme::default(),
        }
    }

    /// The transcript on screen.
    pub fn shown(&self) -> &Transcript {
        self.viewing
            .as_ref()
            .and_then(|id| self.agent_views.get(id))
            .map_or(&self.transcript, |view| &view.transcript)
    }

    pub fn shown_mut(&mut self) -> &mut Transcript {
        match &self.viewing {
            Some(id) => &mut self.view_of(id.clone()).transcript,
            None => &mut self.transcript,
        }
    }

    /// The shown transcript beside the theme it is drawn with.
    pub(crate) fn shown_with_theme(&mut self) -> (&mut Transcript, &Theme) {
        let App {
            transcript,
            agent_views,
            viewing,
            theme,
            ..
        } = self;
        let shown = match viewing.as_ref().and_then(|id| agent_views.get_mut(id)) {
            Some(view) => &mut view.transcript,
            None => transcript,
        };
        (shown, theme)
    }

    /// The view of `id`, started empty the first time it is asked for.
    pub fn view_of(&mut self, id: String) -> &mut AgentView {
        let glyphs = self.transcript.glyphs;
        let show_reasoning = self.transcript.show_reasoning;
        self.agent_views.entry(id).or_insert_with(|| {
            let mut view = AgentView::default();
            view.transcript.glyphs = glyphs;
            view.transcript.show_reasoning = show_reasoning;
            view
        })
    }

    /// The last rows of the subagent a pending `job_output` waits on, dim behind the live
    /// gutter, for the card to show while it waits. `None` for any other entry and for an agent
    /// that has no transcript yet.
    pub(crate) fn live_tail(&self, entry: &Entry, width: usize) -> Option<Vec<Line<'static>>> {
        let Entry::Tool {
            tool,
            call,
            status: ToolStatus::Pending,
            ..
        } = entry
        else {
            return None;
        };
        // Job ids share the id space with subagents; a subagent name never starts with `job-`.
        if tool != "job_output" || call.starts_with("job-") {
            return None;
        }
        let id = call.trim();
        let view = self.agent_views.get(id).or_else(|| {
            let summary = self
                .agent_summaries
                .iter()
                .find(|summary| summary.name == id)?;
            self.agent_views.get(summary.id.as_deref()?)
        })?;
        let glyphs = self.transcript.glyphs;
        let gutter = format!("  {}", glyphs.live_gutter);
        let body = width.saturating_sub(4).max(1);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let rows = view
            .transcript
            .tail_rows(body, &self.theme, crate::transcript::REASONING_ROWS);
        if rows.is_empty() {
            return None;
        }
        Some(
            rows.into_iter()
                .map(|row| {
                    let mut spans = vec![Span::styled(gutter.clone(), dim)];
                    spans.extend(row.spans.into_iter().map(|mut span| {
                        span.style = span.style.add_modifier(Modifier::DIM);
                        span
                    }));
                    Line::from(spans)
                })
                .collect(),
        )
    }

    /// Shows `target`'s transcript, `None` for the main conversation. The screen is erased and
    /// the transcript written again on the next render.
    pub fn view(&mut self, target: Option<String>) {
        if let Some(id) = &target {
            self.view_of(id.clone());
        }
        self.viewing = target;
        self.reprint = true;
        self.committed_under_overlay = false;
        self.agent_list.focused = false;
    }

    /// The list row of the agent on screen, for the input box's header.
    pub fn viewed_row(&self) -> Option<&ListRow> {
        let id = self.viewing.as_deref()?;
        self.agent_list
            .rows()
            .iter()
            .find(|row| row.id.as_deref() == Some(id))
    }

    /// Notes where the main transcript ends, when an agent is on screen: what a command writes
    /// there meanwhile belongs in the view the human is looking at.
    pub(crate) fn notice_mark(&self) -> Option<usize> {
        self.viewing.as_ref().map(|_| self.transcript.entries.len())
    }

    /// Moves what was written to the main transcript since `mark` into the shown one.
    pub(crate) fn move_notices_to_shown(&mut self, mark: Option<usize>) {
        let Some(mark) = mark else {
            return;
        };
        if self.transcript.entries.len() <= mark {
            return;
        }
        let moved = self.transcript.entries.split_off(mark);
        self.transcript.touch();
        self.shown_mut().touch();
        self.shown_mut().entries.extend(moved);
    }

    /// Puts `text` in front of what is already in the input, as when queued messages come back.
    pub fn restore_to_input(&mut self, text: &str) {
        let current = self.input.text();
        if current.is_empty() {
            self.input.set_text(text);
        } else {
            self.input.set_text(&format!("{text}\n\n{current}"));
        }
        self.history.reset();
        self.refresh_slash();
    }

    /// Whether the input is in a state where ghost text may be shown and accepted: the main
    /// conversation's box, nothing open over or beside it, and not vim Normal mode.
    fn ghost_allowed(&self) -> bool {
        !self.linear
            && self.viewing.is_none()
            && !self.covered()
            && self.search.is_none()
            && self.slash.completion.is_none()
            && !self.history.navigating()
            && !self.input.has_attachments()
            && !matches!(self.input.vim, crate::input::VimState::Normal { .. })
            && self.slash_menu().is_none()
    }

    /// The dimmed text after the cursor: the model's suggestion in an empty input, or what
    /// the newest matching history entry adds to the typed text. Never part of the input.
    pub fn ghost_text(&self) -> Option<&str> {
        if !self.ghost_allowed() {
            return None;
        }
        if self.input.is_empty() {
            return self.suggest.suggestion.as_deref();
        }
        if let Some(rest) = &self.suggest.suggestion_rest
            && self.input.cursor() == self.input.text().chars().count()
            && self.input.text() == rest.anchor
        {
            return Some(&rest.rest);
        }
        if !self.history_completion {
            return None;
        }
        let text = self.input.text();
        if self.input.cursor() != text.chars().count() {
            return None;
        }
        if self.ghost_dismissed.as_deref() == Some(&text) {
            return None;
        }
        self.history.completion(&text)
    }

    /// Shows `text` as the next prompt suggestion, unless the human has already moved on.
    pub fn set_suggestion(&mut self, text: String) {
        if !self.running && self.input.is_empty() {
            self.suggest.suggestion = Some(text);
        }
    }

    /// Drops the suggestion because the human went another way, which counts toward the
    /// back-off.
    pub fn dismiss_suggestion(&mut self) {
        if self.suggest.suggestion.take().is_some() {
            self.suggest.unused_suggestions += 1;
        }
    }

    /// Forgets everything about suggestions because the conversation they were made for is
    /// gone.
    pub fn reset_suggestions(&mut self) {
        self.suggest.suggestion = None;
        self.suggest.suggestion_rest = None;
        self.suggest.pending_suggestion = None;
        self.suggest.suggestion_due = false;
        self.suggest.completed_turns = 0;
        self.suggest.unused_suggestions = 0;
        self.suggest.backed_off_turns = 0;
    }

    /// A turn ended: while the back-off holds, human turns count toward its expiry, so a
    /// few ignored suggestions silence the feature for a while and not for the session.
    pub fn note_turn_settled(&mut self) {
        if self.suggest.automatic_turn || self.suggest.unused_suggestions < SUGGESTION_BACKOFF {
            return;
        }
        self.suggest.backed_off_turns += 1;
        if self.suggest.backed_off_turns >= SUGGESTION_BACKOFF_TURNS {
            self.suggest.unused_suggestions = 0;
            self.suggest.backed_off_turns = 0;
        }
    }

    /// How a key accepts ghost text: Tab or Right takes all of it, the forward-word keys the
    /// next word. A key the user bound is theirs, not ours.
    fn ghost_accept_kind(&self, key: KeyEvent) -> Option<GhostAccept> {
        let mods = key.modifiers;
        let kind = match key.code {
            KeyCode::Tab | KeyCode::Right
                if !mods.intersects(
                    KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL,
                ) =>
            {
                GhostAccept::All
            }
            KeyCode::Right
                if !mods.contains(KeyModifiers::SHIFT)
                    && mods.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) =>
            {
                GhostAccept::Word
            }
            KeyCode::Char('f' | 'F') if mods == KeyModifiers::ALT => GhostAccept::Word,
            _ => return None,
        };
        self.keymap.lookup(key).is_none().then_some(kind)
    }

    /// Writes the ghost text, or its next word, into the input.
    fn accept_ghost(&mut self, key: KeyEvent) -> bool {
        let Some(kind) = self.ghost_accept_kind(key) else {
            return false;
        };
        let Some(ghost) = self.ghost_text().map(str::to_string) else {
            return false;
        };
        let take = match kind {
            GhostAccept::All => ghost.chars().count(),
            GhostAccept::Word => match crate::input::next_word_len(&ghost) {
                0 => ghost.chars().count(),
                n => n,
            },
        };
        let accepted: String = ghost.chars().take(take).collect();
        let rest: String = ghost.chars().skip(take).collect();
        let from_rest = self
            .suggest
            .suggestion_rest
            .take()
            .is_some_and(|r| r.rest == ghost && self.input.text() == r.anchor);
        let from_suggestion = self.suggest.suggestion.take().is_some();
        if from_suggestion {
            self.suggest.unused_suggestions = 0;
            self.suggest.backed_off_turns = 0;
        }
        for c in accepted.chars() {
            self.input.insert(c);
        }
        // A history completion needs no bookkeeping: its entry still extends the longer text.
        // A suggestion is dropped once the input is non-empty, so its rest is kept apart.
        if !rest.is_empty() && (from_suggestion || from_rest) {
            self.suggest.suggestion_rest = Some(SuggestionRest {
                anchor: self.input.text(),
                rest,
            });
        }
        self.history.reset();
        true
    }

    /// Whether the input is a `!` shell command.
    pub fn shell_mode(&self) -> bool {
        self.input.first_char() == Some('!')
    }

    /// Sets the directory the status bar shows and reads the branch checked out there. The
    /// `HEAD` file is found once per directory; its content is read on every call, so a
    /// `git switch` from another terminal shows at the next redraw.
    pub fn set_cwd(&mut self, cwd: &std::path::Path) {
        let known = self
            .status
            .head_cache
            .as_ref()
            .is_some_and(|(dir, head)| dir == cwd && head.is_some());
        if !known {
            self.status.head_cache = Some((
                cwd.to_path_buf(),
                fontaine_sdk::core::git_head::discover(cwd),
            ));
        }
        if self.status.cwd != cwd {
            self.status.cwd = cwd.to_path_buf();
        }
        let head = self
            .status
            .head_cache
            .as_ref()
            .and_then(|(_, head)| head.as_deref())
            .and_then(fontaine_sdk::core::git_head::parse);
        self.status.branch = head.map(|head| head.label().to_string());
    }

    /// Relative paths in the transcript resolve against the primary root, as file tools and the
    /// `!` shell do, not the model shell's cwd, which moves on every `cd`.
    pub fn set_link_root(&mut self, root: &std::path::Path) {
        self.links.set_context(root);
    }

    pub fn set_files(&mut self, files: Arc<Vec<String>>) {
        if !Arc::ptr_eq(&self.slash.files, &files) {
            self.slash.files = files;
            self.refresh_completion();
        }
    }

    /// Copies the runtime's resource mention list, re-ranking an open `@` list when it
    /// changed. The completion index is advisory: a stale list only misses a suggestion.
    pub fn set_mentions(
        &mut self,
        mentions: Arc<Vec<fontaine_sdk::core::agent::McpResourceSummary>>,
    ) {
        if !Arc::ptr_eq(&self.slash.mcp_mentions, &mentions) {
            self.slash.mcp_mentions = mentions;
            self.refresh_completion();
        }
    }

    /// Whether a prompt shadowing notice for `name` was shown already.
    pub fn noticed_hidden_prompt(&self, name: &str) -> bool {
        self.slash.hidden_prompt_notices.contains(name)
    }

    /// Remembers that the prompt shadowing notice for `name` was shown.
    pub fn mark_hidden_prompt_noticed(&mut self, name: &str) {
        self.slash.hidden_prompt_notices.insert(name.to_string());
    }

    /// Search and completion yield to anything that needs an answer.
    fn refresh_completion(&mut self) {
        let previous = self.slash.completion.take();
        if self.search.is_some() || self.covered() {
            return;
        }
        let Some(mention) = complete::mention_at(&self.input.text(), self.input.cursor()) else {
            self.slash.dismissed = None;
            return;
        };
        if self
            .slash
            .dismissed
            .as_ref()
            .is_some_and(|(start, query)| *start == mention.start && *query == mention.query)
        {
            return;
        }
        self.slash.dismissed = None;
        let matches = complete::rank(
            &mention.query,
            &self.slash.files,
            &self.slash.mcp_mentions,
            &self.primary_root,
        );
        if matches.is_empty() {
            return;
        }
        let selected = previous
            .filter(|list| list.mention.query == mention.query)
            .map_or(0, |list| list.selected.min(matches.len() - 1));
        self.slash.completion = Some(CompletionList {
            mention,
            matches,
            selected,
        });
    }

    fn accept_completion(&mut self) {
        let Some(list) = self.slash.completion.take() else {
            return;
        };
        let candidate = &list.matches[list.selected];
        // A directory gets no space so the list reopens on its children; a resource, like a
        // file, ends the token.
        let space = match candidate {
            complete::Candidate::File(path) if path.ends_with('/') => "",
            _ => " ",
        };
        self.input.replace_range(
            list.mention.start,
            list.mention.end,
            &format!("@{}{space}", candidate.accepted(&self.slash.mcp_mentions)),
        );
        self.history.reset();
        self.refresh_completion();
    }

    fn dismiss_completion(&mut self) {
        if let Some(list) = self.slash.completion.take() {
            self.slash.dismissed = Some((list.mention.start, list.mention.query));
        }
    }

    fn search_step(&mut self, older_than_found: bool) {
        let Some(search) = &mut self.search else {
            return;
        };
        let before = match (older_than_found, search.found) {
            (true, Some(found)) => found,
            _ => self.history.len(),
        };
        match self.history.search(&search.query, before) {
            Some((at, _)) => search.found = Some(at),
            // Stepping past the oldest match keeps it; a changed query with none shows none.
            None if older_than_found && search.found.is_some() => {}
            None => search.found = None,
        }
    }

    fn search_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('r') if control => self.search_step(true),
            KeyCode::Enter | KeyCode::Tab => {
                let found = self.search.take().and_then(|search| search.found);
                if let Some(at) = found
                    && let Some(text) = self.history.get(at)
                {
                    let text = text.to_string();
                    self.input.set_text(&text);
                    self.history.reset();
                }
                self.refresh_completion();
            }
            KeyCode::Backspace => {
                if let Some(search) = &mut self.search {
                    search.query.pop();
                }
                self.search_step(false);
            }
            KeyCode::Char(_) => {
                let Some(c) = typed_char(&key) else {
                    return;
                };
                if let Some(search) = &mut self.search {
                    search.query.push(c);
                }
                self.search_step(false);
            }
            _ => {}
        }
    }

    /// The history entry the search currently shows.
    pub fn search_match(&self) -> Option<&str> {
        self.history.get(self.search.as_ref()?.found?)
    }

    pub fn on_event(&mut self, event: SessionEvent) {
        self.transcript.on_event(event);
    }

    /// Records a decision that carried a guardian verdict for the custom status line payload.
    pub fn push_verdict(&mut self, record: &DecisionRecord) {
        if record.guardian_verdict.is_none() {
            return;
        }
        if self.status.recent_verdicts.len() >= 5 {
            self.status.recent_verdicts.pop_front();
        }
        self.status
            .recent_verdicts
            .push_back(RecentVerdict::from(record));
    }

    /// The recent verdicts, oldest first, for the status-line payload.
    pub fn recent_verdicts(&self) -> Vec<RecentVerdict> {
        self.status.recent_verdicts.iter().cloned().collect()
    }

    /// Shows the approval, or queues it behind the one the human is answering.
    pub fn begin_approval(&mut self, request: ApprovalRequest, reply: oneshot::Sender<Answer>) {
        self.begin_approval_with(request, reply, None);
    }

    pub(crate) fn begin_approval_with(
        &mut self,
        request: ApprovalRequest,
        reply: oneshot::Sender<Answer>,
        attribution: Option<Attribution>,
    ) {
        let mut approval = Approval::new(request, reply);
        if let Some(slot) = attribution {
            approval = approval.with_attribution(slot);
        }
        approval.id = self.dialogs.next_id(Layer::Approval);
        if self.approval.is_none() {
            self.approval = Some(approval);
        } else {
            self.queued_approvals.push_back(approval);
        }
    }

    /// Shows the questions, or queues them behind the ones the human is answering.
    pub fn begin_question(
        &mut self,
        agent: String,
        questions: Vec<Question>,
        reply: oneshot::Sender<QuestionReply>,
    ) {
        self.begin_question_with(agent, questions, reply, None);
    }

    pub(crate) fn begin_question_with(
        &mut self,
        agent: String,
        questions: Vec<Question>,
        reply: oneshot::Sender<QuestionReply>,
        attribution: Option<Attribution>,
    ) {
        let mut panel = QuestionPanel::new(agent, questions, reply);
        if let Some(slot) = attribution {
            panel = panel.with_attribution(slot);
        }
        panel.id = self.dialogs.next_id(Layer::Question);
        self.questions.push_back(panel);
    }

    /// Shows an MCP server's request for input, or queues it behind the ones the human is
    /// answering.
    pub fn begin_elicitation(
        &mut self,
        request: ElicitRequest,
        reply: oneshot::Sender<ElicitReply>,
    ) {
        let id = self.dialogs.next_id(Layer::Elicitation);
        let panel = match request {
            ElicitRequest::Form(form) => {
                let mut panel = crate::elicitation::ElicitationPanel::new(form, reply);
                panel.id = id;
                ElicitDialog::Form(Box::new(panel))
            }
            ElicitRequest::Url(request) => {
                let mut panel = UrlElicitationPanel::new(request, reply, self.warn_sink.clone());
                panel.id = id;
                ElicitDialog::Url(panel)
            }
        };
        self.elicitations.push_back(panel);
    }

    /// Drops the approvals whose call is gone, such as those of an agent that was killed, and
    /// opens the next one when the open one went away.
    pub fn prune_closed(&mut self) {
        self.queued_approvals
            .retain(|approval| !approval.is_closed());
        if self.approval.as_ref().is_some_and(Approval::is_closed) {
            self.approval = None;
        }
        if self.approval.is_none() {
            self.approval = self.queued_approvals.pop_front();
        }
        self.questions.retain(|panel| !panel.is_closed());
        self.elicitations.retain(|panel| !panel.is_closed());
        if matches!(
            self.dialogs.get(DialogKind::UsagePause),
            Some(Dialog::UsagePause(prompt)) if prompt.is_closed()
        ) {
            self.dialogs.close(DialogKind::UsagePause);
        }
    }

    /// Points warnings a dialog raises, such as a link the browser refused, at the prompt
    /// channel; `drive` sets this, tests keep the stderr default.
    pub fn set_warn_sink(&mut self, warn: WarnSink) {
        self.warn_sink = warn;
    }

    /// Remembers a warning for the bug report; the last [`WARNING_RING`] are kept.
    pub fn remember_warning(&mut self, message: &str) {
        if self.recent_warnings.len() == WARNING_RING {
            self.recent_warnings.pop_front();
        }
        self.recent_warnings.push_back(message.to_string());
    }

    /// Keeps the open usage-pause prompt's countdown line in step with the session snapshot.
    pub fn sync_usage_pause(&mut self) {
        let text = self.session.usage_pause_text.as_deref().unwrap_or_default();
        if let Some(Dialog::UsagePause(prompt)) = self.dialogs.get_mut(DialogKind::UsagePause) {
            prompt.set_status(text);
        }
    }

    /// The view model of the overlay `layer` names, when it is open.
    pub(crate) fn overlay_view(&self, layer: Layer) -> Option<OverlayView> {
        match layer {
            Layer::Models => self.models.as_ref().map(OverlayWidget::view_model),
            Layer::Resume => self.resume.as_ref().map(OverlayWidget::view_model),
            Layer::Rewind => self.rewind.as_ref().map(OverlayWidget::view_model),
            Layer::Denied => self.denied.as_ref().map(OverlayWidget::view_model),
            Layer::Agents => self.agents.as_ref().map(OverlayWidget::view_model),
            Layer::Dialog(kind) => match self.dialogs.get(kind)? {
                Dialog::Server(p)
                | Dialog::Pairing(p)
                | Dialog::GuardianOff(p)
                | Dialog::AfkReview(p)
                | Dialog::SkillTrust(p)
                | Dialog::Plugin(p)
                | Dialog::SetupReview(p) => Some(p.view_model()),
                Dialog::Unavailable(p) => Some(p.view_model()),
                Dialog::UsagePause(p) => Some(p.view_model()),
                Dialog::SetupComposition(p) => Some(p.view_model()),
                Dialog::Ticket(_) | Dialog::Bug(_) => None,
            },
            _ => None,
        }
    }

    /// The first prompt that waits for an answer, in [`App::layers`] order, with its id. It
    /// looks at pending state rather than the displayed overlay, so a prompt under a panel that
    /// outranks it still counts.
    pub(crate) fn pending_prompt(&self) -> Option<(PromptKind, u64)> {
        self.layers()
            .find_map(|layer| Some((layer.prompt_kind()?, self.prompt_id(layer)?)))
    }

    /// Answers every open or queued prompt the way `AfkApprover` would, because nobody is asked
    /// during AFK mode: approvals and the unavailable-guardian dialog are denied, questions are
    /// unavailable. Returns how many prompts it closed.
    pub fn answer_for_afk(&mut self) -> usize {
        let mut closed = 0;
        for mut approval in self
            .approval
            .take()
            .into_iter()
            .chain(self.queued_approvals.drain(..))
        {
            approval.reply(Answer::Deny { feedback: None });
            closed += 1;
        }
        if let Some(Dialog::Unavailable(mut prompt)) = self.dialogs.close(DialogKind::Unavailable) {
            prompt.reply(UnavailableChoice::Deny);
            closed += 1;
        }
        if let Some(Dialog::UsagePause(mut prompt)) = self.dialogs.close(DialogKind::UsagePause) {
            // Nobody can answer while AFK: the pause runs to its deadline.
            prompt.reply(PauseChoice::Wait);
            closed += 1;
        }
        for mut panel in self.questions.drain(..) {
            panel.reply(QuestionReply::Unavailable);
            closed += 1;
        }
        for mut panel in self.elicitations.drain(..) {
            panel.reply(ElicitReply::Cancel);
            closed += 1;
        }
        closed
    }

    /// Answers the open prompts of the main conversation with a denial, as when its turn is
    /// interrupted. A subagent's prompts stay: its run goes on.
    pub fn deny_pending(&mut self) {
        let root =
            |approval: &Approval| fontaine_sdk::tools::gate::is_main(&approval.request.agent);
        let mut kept: VecDeque<Approval> = VecDeque::new();
        for mut approval in self
            .approval
            .take()
            .into_iter()
            .chain(self.queued_approvals.drain(..))
        {
            if root(&approval) {
                approval.reply(Answer::Deny { feedback: None });
            } else {
                kept.push_back(approval);
            }
        }
        self.approval = kept.pop_front();
        self.queued_approvals = kept;
        if let Some(Dialog::Unavailable(mut prompt)) = self.dialogs.close(DialogKind::Unavailable) {
            prompt.reply(UnavailableChoice::Deny);
        }
        let (root, background): (VecDeque<_>, VecDeque<_>) = self
            .questions
            .drain(..)
            .partition(|panel| fontaine_sdk::tools::gate::is_main(&panel.agent));
        for mut panel in root {
            panel.reply(QuestionReply::Declined);
        }
        self.questions = background;
        // An elicitation names no agent, and a call of a subagent's is cancelled before it gets
        // here, so every open one belongs to the conversation that was interrupted.
        for mut panel in self.elicitations.drain(..) {
            panel.reply(ElicitReply::Cancel);
        }
    }

    /// Tells the pause what the human chose.
    pub fn finish_usage_pause(&mut self, choice: PauseChoice) {
        if let Some(Dialog::UsagePause(mut prompt)) = self.dialogs.close(DialogKind::UsagePause) {
            prompt.reply(choice);
        }
    }

    /// Tells the waiting pipeline what the human chose about the unavailable guardian.
    pub fn finish_unavailable(&mut self, choice: UnavailableChoice) {
        if let Some(Dialog::Unavailable(mut prompt)) = self.dialogs.close(DialogKind::Unavailable) {
            prompt.reply(choice);
        }
    }

    pub fn handle_input(&mut self, input: Input) -> Action {
        // Before dispatch: the refusal is set by the dispatch itself. Key releases (sent for
        // every key on Windows) are dropped by dispatch and must not wipe the hint.
        if !matches!(&input, Input::Key(key) if key.kind == KeyEventKind::Release) {
            self.refusal = None;
            self.attach_notice = None;
        }
        let action = self.dispatch_input(input);
        // Paste and history-search accept change the text outside handle_key's tails.
        self.refresh_slash();
        // Any path that put text in the box (paste, history recall, a menu) ends the suggestion.
        if !self.input.is_empty() {
            self.dismiss_suggestion();
        }
        action
    }

    fn dispatch_input(&mut self, input: Input) -> Action {
        match input {
            Input::Key(key) if key.kind != KeyEventKind::Release => self.handle_key(key),
            Input::Paste(text) => {
                // A pasted key lands in the dialog's masked field, never in the message box: the
                // overlay that has the keys owns the paste.
                match self.top_layer() {
                    Some(Layer::Accounts) => {
                        if let Some(dialog) = &mut self.accounts {
                            dialog.handle_paste(&text);
                        }
                    }
                    Some(Layer::Roles) => {
                        if let Some(screen) = &mut self.roles {
                            screen.handle_paste(&text);
                        }
                    }
                    Some(Layer::Plugins) => {
                        if let Some(screen) = &mut self.plugins {
                            screen.handle_paste(&text);
                        }
                    }
                    Some(Layer::Question) => {
                        if let Some(panel) = self.questions.front_mut() {
                            panel.handle_paste(&text);
                        }
                    }
                    // Only the MCP form takes a paste, into its focused field.
                    Some(Layer::Elicitation) => {
                        if let Some(panel) = self.elicitations.front_mut() {
                            panel.handle_paste(&text);
                        }
                    }
                    Some(_) => {}
                    None => {
                        if let Some(search) = &mut self.search {
                            search.query.push_str(&text.replace(['\r', '\n'], " "));
                            self.search_step(false);
                        } else if let Some(pending) = dropped_pdf(&text) {
                            // A terminal delivers a dropped file as a paste of its path; a PDF
                            // becomes an attachment, other paths stay typed text.
                            if pending.size > MAX_ATTACHMENT_BYTES {
                                self.attach_notice = Some(format!(
                                    "{} is {} and was not attached: attachments are capped at {}",
                                    pending.label,
                                    fontaine_sdk::tools::notebook::human_size(pending.size),
                                    fontaine_sdk::tools::notebook::human_size(MAX_ATTACHMENT_BYTES),
                                ));
                            } else {
                                self.input.attach(pending);
                                self.history.reset();
                            }
                        } else {
                            self.input.insert_str(&text);
                            self.history.reset();
                            self.refresh_completion();
                        }
                    }
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    /// Every start of main-conversation work goes through here so the spinner's clock and token
    /// count begin with it.
    pub fn set_running(&mut self, running: bool) {
        if running {
            self.suggest.suggestion_rest = None;
            self.suggest.pending_suggestion = None;
            if self.suggest.automatic_turn {
                // Nobody saw it to ignore it.
                self.suggest.suggestion = None;
            } else {
                self.dismiss_suggestion();
            }
        }
        self.running = running;
        self.turn_tokens = Default::default();
        self.turn_started = running.then(std::time::Instant::now);
        if !running {
            self.turn_elapsed = None;
        }
    }

    /// Shows or hides the expanded task list; with no tasks it says so rather than do nothing
    /// visible.
    pub fn toggle_todos(&mut self) {
        self.todos.toggle();
        if self.todos.items().is_empty() {
            self.shown_mut().notice("no tasks");
        }
    }

    /// Opens the transcript view, or closes it. The screen-reader renderer has no overlay and
    /// prints the transcript instead.
    pub fn toggle_transcript(&mut self) {
        if self.linear {
            self.transcript_print = true;
        } else if self.transcript_view.is_some() {
            self.close_transcript();
        } else {
            self.transcript_view = Some(TranscriptView::new());
        }
    }

    /// Opens the transcript view on the latest tool call or reasoning card; the screen-reader
    /// renderer prints that card instead. With no card it says so.
    fn open_latest_card(&mut self) {
        const NONE: &str = "no tool call or reasoning yet";
        let Some((card, _)) = self.shown().latest_card() else {
            if self.linear {
                self.shown_mut().notice(NONE);
            } else {
                self.attach_notice = Some(NONE.to_string());
            }
            return;
        };
        if self.linear {
            self.card_print = true;
        } else {
            self.transcript_view = Some(TranscriptView::focus_latest(card));
        }
    }

    fn close_transcript(&mut self) {
        self.transcript_view = None;
        // Rows the screen wrote into scrollback while the view was tall left the last messages
        // out of sight; the transcript is written again in full.
        if std::mem::take(&mut self.committed_under_overlay) {
            self.view(self.viewing.clone());
        }
    }

    /// Whether an overlay has the keyboard.
    pub fn covered(&self) -> bool {
        self.layers().next().is_some()
    }

    /// Whether a one-off dialog covers the live area. The per-call dialogs are left out: closing
    /// one purges scrollback and reprints, which would happen on nearly every approval.
    /// A one-off dialog counts even with a per-call dialog pending: it is drawn ahead of it. The
    /// transcript view is the exception to "drawn": it is hidden while one is pending, yet counts.
    pub(crate) fn overlay_open(&self) -> bool {
        self.layers().any(|layer| !layer.per_call())
    }

    /// Whether an overlay other than the ticket dialog has the keyboard.
    pub(crate) fn covered_by_other_than_ticket(&self) -> bool {
        self.layers()
            .any(|layer| layer != Layer::Dialog(DialogKind::Ticket))
    }

    /// The instant prompts compare against their answer grace. A shorter `answer_grace` is
    /// modelled by presenting a time already that much later; only a grace at or below
    /// `ANSWER_GRACE` is supported.
    fn key_now(&self) -> std::time::Instant {
        std::time::Instant::now()
            + crate::confirm_prompt::ANSWER_GRACE.saturating_sub(self.answer_grace)
    }

    fn handle_key(&mut self, mut key: KeyEvent) -> Action {
        let mut control = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code != KeyCode::Esc {
            self.last_esc = None;
        }
        // The remappable global actions, looked up once; arms below test `mapped` at the same
        // points the hardcoded keys used to live. Ctrl+C is reserved, so the interrupt lookup
        // keeps working even if every other binding is changed.
        let mapped = self.keymap.lookup(key);
        if mapped == Some(TuiAction::CycleMode) {
            return Action::CycleMode;
        }
        if mapped == Some(TuiAction::Interrupt) {
            if crate::view::transcript_has_keys(self) {
                self.close_transcript();
                return Action::None;
            }
            if !self.covered() && self.close_palette() {
                return Action::None;
            }
            return if self.running {
                Action::Interrupt
            } else {
                Action::Quit
            };
        }
        let typing_reason = self
            .approval
            .as_ref()
            .is_some_and(Approval::is_typing_feedback);
        match self.top_layer() {
            Some(Layer::Dialog(DialogKind::Ticket)) => {
                let Some(Dialog::Ticket(prompt)) = self.dialogs.get_mut(DialogKind::Ticket) else {
                    unreachable!("the ticket is the top layer, so it is open")
                };
                return match prompt.handle_key(key) {
                    crate::ticket_prompt::TicketKey::None => Action::None,
                    crate::ticket_prompt::TicketKey::Copy => {
                        Action::Dialog(DialogAnswer::CopyTicket)
                    }
                    crate::ticket_prompt::TicketKey::Dismiss => {
                        self.dialogs.close(DialogKind::Ticket);
                        Action::None
                    }
                };
            }
            Some(Layer::Denied) => {
                let Some(list) = &mut self.denied else {
                    unreachable!("the denied list is the top layer, so it is open")
                };
                return match OverlayWidget::handle_key(list, key) {
                    DeniedKey::None => Action::None,
                    DeniedKey::Close => {
                        self.denied = None;
                        Action::None
                    }
                    DeniedKey::Retry(index) => Action::RetryDenied(index),
                };
            }
            Some(Layer::Dialog(_)) => {
                let now = self.key_now();
                let Some(dialog) = self.dialogs.front_mut() else {
                    unreachable!("a dialog is the top layer, so it is open")
                };
                let kind = dialog.kind();
                let (action, close) = match dialog {
                    // The driver's `finish_*` closes these once the answer is carried out.
                    Dialog::Unavailable(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::Guardian(a))),
                        false,
                    ),
                    Dialog::UsagePause(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::UsagePause(a))),
                        false,
                    ),
                    Dialog::Server(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::Server(a))),
                        true,
                    ),
                    Dialog::Pairing(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::Pairing(a))),
                        true,
                    ),
                    Dialog::GuardianOff(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::GuardianOff(a))),
                        true,
                    ),
                    Dialog::Bug(p) => match p.handle_key_at(key, now) {
                        Some(answer) => {
                            let close = !matches!(answer, crate::bug_prompt::BugAnswer::Level(_));
                            (Some(Action::Dialog(DialogAnswer::Bug(answer))), close)
                        }
                        None => (None, false),
                    },
                    Dialog::AfkReview(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::AfkReview(a))),
                        true,
                    ),
                    Dialog::SkillTrust(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::SkillTrust(a))),
                        true,
                    ),
                    Dialog::Plugin(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::PluginApprove(a))),
                        true,
                    ),
                    Dialog::SetupReview(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::SetupReview(a))),
                        true,
                    ),
                    Dialog::SetupComposition(p) => (
                        p.handle_key_at(key, now)
                            .map(|a| Action::Dialog(DialogAnswer::SetupComposition(a))),
                        true,
                    ),
                    // The ticket's branch above returns whenever it is open.
                    Dialog::Ticket(_) => (None, false),
                };
                // A key the dialog ignores must not dismiss it: the answer grace depends on this.
                if close && action.is_some() {
                    self.dialogs.close(kind);
                }
                return action.unwrap_or(Action::None);
            }
            Some(Layer::Models) => {
                let Some(picker) = &mut self.models else {
                    unreachable!("models is the top layer, so it is open")
                };
                let purpose = picker.purpose();
                return match picker.handle_key(key) {
                    PickerKey::None => Action::None,
                    PickerKey::Close => {
                        self.models = None;
                        Action::None
                    }
                    PickerKey::Pick(
                        PickerPurpose::RoleEntry | PickerPurpose::GuardianEntry,
                        entry,
                    ) => {
                        // The roles screen stays open under the picker and takes the entry.
                        self.models = None;
                        if let Some(screen) = &mut self.roles {
                            screen.finish(RolesOutcome::Picked(entry));
                        }
                        Action::None
                    }
                    PickerKey::Pick(_, reference) => {
                        self.models = None;
                        Action::Session(SessionChange::PickModel(purpose, reference))
                    }
                    PickerKey::ManageAccounts => {
                        self.models = None;
                        Action::Session(SessionChange::OpenAccounts)
                    }
                };
            }
            Some(Layer::Resume) => {
                let Some(picker) = &mut self.resume else {
                    unreachable!("resume is the top layer, so it is open")
                };
                return match picker.handle_key(key) {
                    ResumeKey::None => Action::None,
                    ResumeKey::Close => {
                        self.resume = None;
                        Action::None
                    }
                    ResumeKey::Pick(id) => {
                        self.resume = None;
                        Action::Session(SessionChange::ResumeSession(id))
                    }
                };
            }
            Some(Layer::Rewind) => {
                let Some(picker) = &mut self.rewind else {
                    unreachable!("rewind is the top layer, so it is open")
                };
                return match picker.handle_key(key) {
                    RewindKey::None => Action::None,
                    RewindKey::Close => {
                        self.rewind = None;
                        Action::None
                    }
                    RewindKey::Select(turn) => Action::SelectRewind(turn),
                    RewindKey::Run {
                        plan,
                        what,
                        overwrite_changed,
                    } => {
                        self.rewind = None;
                        Action::Rewind {
                            plan,
                            what,
                            overwrite_changed,
                        }
                    }
                };
            }
            Some(Layer::Config) => {
                let Some(panel) = &mut self.config else {
                    unreachable!("config is the top layer, so it is open")
                };
                return match panel.handle_key(key) {
                    ConfigKey::None => Action::None,
                    ConfigKey::Close => {
                        self.config = None;
                        Action::None
                    }
                    ConfigKey::OpenPicker => {
                        self.config = None;
                        Action::Session(SessionChange::OpenPicker)
                    }
                    ConfigKey::OpenAccounts => {
                        self.config = None;
                        Action::Session(SessionChange::OpenAccounts)
                    }
                    ConfigKey::OpenRoles(target) => {
                        self.config = None;
                        Action::Session(SessionChange::OpenRoles(target))
                    }
                    change @ (ConfigKey::Save { .. } | ConfigKey::Reset(_)) => {
                        Action::Session(SessionChange::Config(change))
                    }
                };
            }
            Some(Layer::Accounts) => {
                let Some(dialog) = &mut self.accounts else {
                    unreachable!("accounts is the top layer, so it is open")
                };
                return match dialog.handle_key(key) {
                    AccountsKey::None => Action::None,
                    AccountsKey::Close => {
                        self.accounts = None;
                        Action::None
                    }
                    // The model picker takes the screen the dialog had.
                    request @ AccountsKey::PickModel(_) => {
                        self.accounts = None;
                        Action::Session(SessionChange::Accounts(request))
                    }
                    request => Action::Session(SessionChange::Accounts(request)),
                };
            }
            Some(Layer::Roles) => {
                let Some(screen) = &mut self.roles else {
                    unreachable!("roles is the top layer, so it is open")
                };
                return match screen.handle_key(key) {
                    RolesKey::None => Action::None,
                    RolesKey::Close => {
                        self.roles = None;
                        Action::None
                    }
                    request => Action::Session(SessionChange::Roles(request)),
                };
            }
            Some(Layer::Plugins) => {
                let Some(screen) = &mut self.plugins else {
                    unreachable!("plugins is the top layer, so it is open")
                };
                return match screen.handle_key(key) {
                    PluginsKey::None => Action::None,
                    PluginsKey::Close => {
                        self.plugins = None;
                        Action::None
                    }
                    request => Action::Session(SessionChange::Plugins(request)),
                };
            }
            // The panel can be open over a pending approval, and takes the keys while it is.
            Some(Layer::Agents) => {
                let Some(panel) = &mut self.agents else {
                    unreachable!("agents is the top layer, so it is open")
                };
                return match OverlayWidget::handle_key(panel, key) {
                    PanelKey::None => Action::None,
                    PanelKey::Close => {
                        self.agents = None;
                        // Rows the screen wrote into scrollback while the panel was tall left the
                        // last messages out of sight; the transcript is written again in full.
                        if std::mem::take(&mut self.committed_under_overlay) {
                            self.view(self.viewing.clone());
                        }
                        Action::None
                    }
                    PanelKey::View(id) => {
                        self.agents = None;
                        if self.viewing.as_deref() != Some(id.as_str()) {
                            self.view(Some(id));
                        } else if std::mem::take(&mut self.committed_under_overlay) {
                            self.view(self.viewing.clone());
                        }
                        Action::None
                    }
                    PanelKey::Kill(id) => Action::Agent(AgentRequest::Kill(id)),
                    PanelKey::KillJob(id) => Action::Agent(AgentRequest::KillJob(id)),
                };
            }
            Some(Layer::Transcript) => {
                let closed = self
                    .transcript_view
                    .as_mut()
                    .is_some_and(|open| open.handle_key(key, mapped) == TranscriptKey::Close);
                if closed {
                    self.close_transcript();
                }
                return Action::None;
            }
            Some(Layer::Question) => {
                self.question_key(key);
                return Action::None;
            }
            Some(Layer::Elicitation) => {
                self.elicitation_key(key);
                return Action::None;
            }
            // The approval's own keys come after the global arms below, which must see keys
            // while it is up.
            Some(Layer::Approval) | None => {}
        }
        if control
            && matches!(key.code, KeyCode::Char('p' | 'n'))
            && !key.modifiers.contains(KeyModifiers::ALT)
            && !self.covered()
            && self.search.is_none()
            // An explicit binding of Ctrl+P/Ctrl+N wins over the Up/Down alias; only the
            // unbound keys fall through to the alias.
            && mapped.is_none()
        {
            let code = if key.code == KeyCode::Char('p') {
                KeyCode::Up
            } else {
                KeyCode::Down
            };
            key = KeyEvent::new(code, key.modifiers - KeyModifiers::CONTROL);
            control = false;
        }
        if self.agent_list.focused
            && (!control || (typed_char(&key).is_some() && mapped.is_none()))
            && !self.covered()
        {
            return self.list_key(key);
        }
        if mapped == Some(TuiAction::AgentsPanel) && !typing_reason {
            self.agent_list.focused = false;
            self.agents = Some(AgentsPanel::new());
            return Action::None;
        }
        if mapped == Some(TuiAction::AttachClipboard) && !typing_reason {
            return Action::AttachClipboard;
        }
        if mapped == Some(TuiAction::Todos) && !typing_reason {
            self.toggle_todos();
            return Action::None;
        }
        // An approval or question is drawn over the view, so a toggle would change what the human
        // cannot see.
        if mapped == Some(TuiAction::Transcript)
            && !typing_reason
            && self.approval.is_none()
            && self.questions.is_empty()
            && self.elicitations.is_empty()
        {
            self.toggle_transcript();
            return Action::None;
        }
        if matches!(
            mapped,
            Some(TuiAction::CardPrevious | TuiAction::ScrollBack)
        ) && !typing_reason
            && self.approval.is_none()
            && self.questions.is_empty()
            && self.elicitations.is_empty()
            && self.transcript_view.is_none()
        {
            if mapped == Some(TuiAction::CardPrevious) {
                self.open_latest_card();
            } else if !self.linear {
                self.transcript_view = Some(TranscriptView::page_back());
            }
            return Action::None;
        }
        if mapped == Some(TuiAction::Reprint) && !typing_reason {
            self.reprint = true;
            return Action::None;
        }
        if key.code == KeyCode::Esc && self.approval.is_none() && self.close_palette() {
            return Action::None;
        }
        // With no palette open, vim Insert claims Esc for the switch to Normal; the
        // interrupt, cancel-wakeup and double-Esc arms below see Esc only from Normal
        // state (or from emacs mode).
        if key.code == KeyCode::Esc && self.approval.is_none() && self.input.esc_leaves_insert() {
            return Action::None;
        }
        // The main turn is out of sight in an agent's view, and Esc there must not stop what the
        // human cannot see.
        if key.code == KeyCode::Esc && self.running && !typing_reason && self.viewing.is_none() {
            return Action::Interrupt;
        }
        if self.approval.is_some() {
            self.approval_key(key);
            return Action::None;
        }
        if self.search.is_some() {
            self.search_key(key);
            return Action::None;
        }
        if self.slash.completion.is_some() && self.completion_key(key) {
            return Action::None;
        }
        if let Some(action) = self.slash_key(key) {
            self.refresh_slash();
            return action;
        }
        if key.code == KeyCode::Esc && self.session.wakeup_pending && !self.running {
            return Action::CancelWakeup;
        }
        if key.code == KeyCode::Esc && self.ghost_text().is_some() && self.input.is_empty() {
            self.dismiss_suggestion();
            return Action::None;
        }
        if key.code == KeyCode::Esc
            && self.suggest.suggestion_rest.is_some()
            && self.ghost_text().is_some()
        {
            self.suggest.suggestion_rest = None;
            return Action::None;
        }
        if key.code == KeyCode::Esc
            && !self.running
            && self.shell_mode()
            && self.ghost_text().is_some()
        {
            self.ghost_dismissed = Some(self.input.text());
            return Action::None;
        }
        if key.code == KeyCode::Esc
            && !self.running
            && !self.shell_running
            && self.viewing.is_none()
            && self.input.is_empty()
            && !self.history.navigating()
        {
            // Only an Esc nothing above claimed counts, so closing a menu or cancelling a
            // wakeup never starts the double press.
            let now = std::time::Instant::now();
            let double = self
                .last_esc
                .take()
                .is_some_and(|before| now.duration_since(before) <= ESC_DOUBLE_PRESS);
            if double {
                return Action::OpenRewind;
            }
            self.last_esc = Some(now);
            return Action::None;
        }
        // Quit fires on an empty input under whichever keystroke names it (Ctrl+D is
        // reserved, so `mapped` is its binding too). With text, Ctrl+D alone falls through
        // to the input's delete-char; any other quit key does nothing.
        if mapped == Some(TuiAction::Quit) && self.input.is_empty() {
            return Action::Quit;
        }
        if self.accept_ghost(key) {
            self.refresh_completion();
            self.refresh_slash();
            return Action::None;
        }
        let action = self.message_key(key);
        self.refresh_completion();
        self.refresh_slash();
        action
    }

    /// Keys while the agent list below the status line has the keyboard.
    fn list_key(&mut self, key: KeyEvent) -> Action {
        match self.agent_list.handle_key(key, self.viewing.as_deref()) {
            ListKey::None => Action::None,
            ListKey::Blur { typed } => {
                if typed {
                    let action = self.message_key(key);
                    self.refresh_completion();
                    self.refresh_slash();
                    return action;
                }
                Action::None
            }
            ListKey::View(target) => {
                // Showing what is already shown would only erase the terminal's history.
                if target != self.viewing {
                    self.view(target);
                }
                Action::None
            }
            ListKey::Kill(id) => Action::Agent(AgentRequest::Kill(id)),
        }
    }

    /// Forgets the menu's dismissal and selection once the text they were made for is gone,
    /// so neither resurfaces when the same text is typed again.
    fn refresh_slash(&mut self) {
        let text = self.input.text();
        if self.slash.slash_dismissed.as_deref() != Some(&text) {
            self.slash.slash_dismissed = None;
        }
        if self.ghost_dismissed.as_deref() != Some(&text) {
            self.ghost_dismissed = None;
        }
        if self
            .suggest
            .suggestion_rest
            .as_ref()
            .is_some_and(|r| r.anchor != text)
        {
            self.suggest.suggestion_rest = None;
        }
        let token = complete::token_at(&text, '/', self.input.cursor());
        let current = token.as_ref().map(|t| (t.start, t.query.as_str()));
        if current
            != Some((
                self.slash.slash_selected.0,
                self.slash.slash_selected.1.as_str(),
            ))
        {
            self.slash.slash_selected = (0, String::new(), 0);
        }
    }

    /// Closes an open history search, completion list or slash menu; false when none was open.
    fn close_palette(&mut self) -> bool {
        if self.search.take().is_some() {
            self.refresh_completion();
            return true;
        }
        if self.slash.completion.is_some() {
            self.dismiss_completion();
            return true;
        }
        if self.slash_menu().is_some() {
            self.slash.slash_dismissed = Some(self.input.text());
            return true;
        }
        false
    }

    /// The `/` menu, when the cursor is in a `/token` at the start of the input or after
    /// whitespace and nothing else wants the keys.
    pub fn slash_menu(&self) -> Option<SlashMenu<'_>> {
        if self.covered()
            || self.search.is_some()
            || self.slash.completion.is_some()
            || self.history.navigating()
            || self.shell_mode()
        {
            return None;
        }
        let text = self.input.text();
        let token = complete::token_at(&text, '/', self.input.cursor())?;
        if self.slash.slash_dismissed.as_deref() == Some(&text) {
            return None;
        }
        let matches = match_menu(&self.slash.menu, &token.query);
        if matches.is_empty() {
            return None;
        }
        let selected = if self.slash.slash_selected.0 == token.start
            && self.slash.slash_selected.1 == token.query
        {
            self.slash.slash_selected.2.min(matches.len() - 1)
        } else {
            0
        };
        let bare = token.start == 0 && token.end == text.chars().count();
        Some(SlashMenu {
            token,
            bare,
            matches,
            selected,
        })
    }

    /// Keys the `/` menu takes; `None` when the key is for the input.
    fn slash_key(&mut self, key: KeyEvent) -> Option<Action> {
        let menu = self.slash_menu()?;
        let (token, bare, count, selected) = (
            menu.token.clone(),
            menu.bare,
            menu.matches.len(),
            menu.selected,
        );
        let entry = menu.matches[selected];
        let name = entry.name.clone();
        let argument = entry.hint.is_some();
        let required = entry.requires_argument();
        let prefix = common_prefix(
            &menu
                .matches
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
        );
        let narrows = count > 1
            && prefix.chars().count() > token.query.chars().count()
            && prefix
                .to_lowercase()
                .starts_with(&token.query.to_lowercase());
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Up if plain => {
                self.slash.slash_selected = (token.start, token.query, selected.saturating_sub(1));
            }
            KeyCode::Down if plain => {
                self.slash.slash_selected =
                    (token.start, token.query, (selected + 1).min(count - 1));
            }
            KeyCode::Tab if plain && narrows => {
                self.input
                    .replace_range(token.start, token.end, &format!("/{prefix}"));
                self.history.reset();
            }
            KeyCode::Tab if plain => self.accept_slash(&token, bare, &name, argument),
            KeyCode::Enter if plain && bare => {
                if required {
                    self.accept_slash(&token, bare, &name, argument);
                } else {
                    self.accept_slash(&token, bare, &name, false);
                    return Some(self.enter(false));
                }
            }
            _ => return None,
        }
        Some(Action::None)
    }

    /// Writes the chosen name over the typed one: the whole input when the token is bare, else
    /// only the token, with a space after it unless one is already there.
    fn accept_slash(&mut self, token: &Token, bare: bool, name: &str, argument: bool) {
        if bare {
            let space = if argument { " " } else { "" };
            self.input.set_text(&format!("/{name}{space}"));
        } else {
            let followed_by_space = self
                .input
                .text()
                .chars()
                .nth(token.end)
                .is_some_and(char::is_whitespace);
            let space = if followed_by_space { "" } else { " " };
            self.input
                .replace_range(token.start, token.end, &format!("/{name}{space}"));
        }
        self.history.reset();
    }

    /// Keys the completion list takes; false when the key is for the input.
    fn completion_key(&mut self, key: KeyEvent) -> bool {
        let Some(list) = &mut self.slash.completion else {
            return false;
        };
        match key.code {
            KeyCode::Up => list.selected = list.selected.saturating_sub(1),
            KeyCode::Down => list.selected = (list.selected + 1).min(list.matches.len() - 1),
            KeyCode::Tab => {
                let names: Vec<&str> = list
                    .matches
                    .iter()
                    .map(|candidate| candidate.insertion())
                    .collect();
                let prefix = common_prefix(&names);
                let canonical = |text: &str| text.to_lowercase().replace('\\', "/");
                let narrows = list.matches.len() > 1
                    && prefix.chars().count() > list.mention.query.chars().count()
                    && canonical(&prefix).starts_with(&canonical(&list.mention.query));
                if narrows {
                    let (start, end) = (list.mention.start, list.mention.end);
                    self.input.replace_range(start, end, &format!("@{prefix}"));
                    self.history.reset();
                    self.refresh_completion();
                } else {
                    self.accept_completion();
                }
            }
            KeyCode::Enter
                if !key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                self.accept_completion();
            }
            _ => return false,
        }
        true
    }

    fn question_key(&mut self, key: KeyEvent) {
        let now = self.key_now();
        let Some(panel) = self.questions.front_mut() else {
            return;
        };
        let Some(reply) = panel.handle_key_at(key, now) else {
            return;
        };
        let declined = reply == QuestionReply::Declined;
        panel.reply(reply);
        self.questions.pop_front();
        if declined {
            self.transcript.notice("question declined".to_string());
        }
    }

    fn elicitation_key(&mut self, key: KeyEvent) {
        let now = self.key_now();
        let Some(panel) = self.elicitations.front_mut() else {
            return;
        };
        let (reply, note) = match panel.handle_key_at(key, now) {
            ElicitKey::Open => return,
            ElicitKey::Pending => (None, None),
            ElicitKey::Done(reply) => {
                let note = match &reply {
                    ElicitReply::Accept(_) => None,
                    ElicitReply::Decline => Some(match panel {
                        ElicitDialog::Form(_) => "input declined",
                        ElicitDialog::Url(_) => "link declined",
                    }),
                    ElicitReply::Cancel => Some("input cancelled"),
                };
                (Some(reply), note)
            }
        };
        if let Some(reply) = reply {
            panel.reply(reply);
        }
        self.elicitations.pop_front();
        if let Some(note) = note {
            self.transcript.notice(note.to_string());
        }
    }

    fn approval_key(&mut self, key: KeyEvent) {
        let now = self.key_now();
        let Some(approval) = &mut self.approval else {
            return;
        };
        let Some(answer) = approval.handle_key_at(key, now) else {
            return;
        };
        self.finish_approval(answer);
    }

    /// Hands `answer` to the call that asked, shows it, and opens the next waiting approval.
    fn finish_approval(&mut self, answer: Answer) {
        self.finish_approval_by(answer, None);
    }

    fn finish_approval_by(
        &mut self,
        answer: Answer,
        by: Option<(fontaine_sdk::core::ledger::RemoteSender, String)>,
    ) {
        let Some(approval) = &mut self.approval else {
            return;
        };
        let note = match &answer {
            Answer::AllowOnce => "allowed once".to_string(),
            Answer::AllowSession => "allowed for this session".to_string(),
            Answer::AllowAlways => "always allowed".to_string(),
            Answer::AllowUpdated { .. } => "allowed with changes".to_string(),
            Answer::Deny { feedback: None } => "denied".to_string(),
            Answer::Deny {
                feedback: Some(why),
            } => format!("denied: {why}"),
        };
        let tool = approval.request.tool.clone();
        let agent = if approval.request.agent_name.is_empty() {
            approval.request.agent.clone()
        } else {
            format!(
                "{} ({})",
                approval.request.agent_name, approval.request.agent
            )
        };
        let is_root = fontaine_sdk::tools::gate::is_main(&approval.request.agent);
        approval.reply_by(answer, by.as_ref().map(|(sender, _)| sender.clone()));
        self.approval = self.queued_approvals.pop_front();
        let note = match &by {
            Some((_, name)) => format!("{note} ({name})"),
            None => note,
        };
        if is_root {
            self.transcript.notice(format!("{tool} {note}"));
        } else {
            self.transcript.notice(format!("{agent}: {tool} {note}"));
        }
    }

    /// Applies a device's answer to the open approval or question, as if the person had picked
    /// it. It is matched against the dialog's kind together with its id: ids count per kind, so
    /// an answer with the right id and the wrong kind finds nothing. Elicitations, the
    /// confirmations and every other prompt are the host's alone.
    pub(crate) fn device_answer(
        &mut self,
        id: u64,
        answer: DeviceAnswer,
        by: (fontaine_sdk::core::ledger::RemoteSender, String),
    ) -> Result<(), DeviceRefusal> {
        let front = self.pending_prompt();
        match answer {
            DeviceAnswer::Approval { choice, feedback } => {
                let open = self.approval.as_ref().filter(|a| a.id == id);
                let Some(approval) = open else {
                    return Err(self.dialog_refusal(id));
                };
                if front != Some((PromptKind::Approval, id)) {
                    return Err(DeviceRefusal::LocalOnly);
                }
                let answer = approval.device_answer(&choice, feedback.as_deref())?;
                self.finish_approval_by(answer, Some(by));
                Ok(())
            }
            DeviceAnswer::Question {
                index,
                options,
                reply,
            } => {
                let open = self.questions.front().filter(|q| q.id == id);
                if open.is_none() {
                    return Err(self.dialog_refusal(id));
                }
                if front != Some((PromptKind::Question, id)) {
                    return Err(DeviceRefusal::LocalOnly);
                }
                let panel = self
                    .questions
                    .front_mut()
                    .expect("the open question was just found");
                match panel.device_reply(index, &options, &reply)? {
                    Some(reply) => {
                        panel.reply_by(reply, Some(by.0));
                        self.questions.pop_front();
                    }
                    None => panel.note_device(by.0),
                }
                Ok(())
            }
        }
    }

    /// The one dialog a device is shown: the first prompt that waits for an answer. Only an
    /// approval and a question carry what a device needs to answer; everything else reaches it as
    /// a line saying the host is busy with it.
    pub(crate) fn device_dialog(&self) -> Option<crate::remote::Dialog> {
        use crate::remote::Dialog;
        let (kind, id) = self.pending_prompt()?;
        if let Some(what) = host_only_what(kind) {
            return Some(Dialog::HostOnly { what: what.into() });
        }
        Some(match kind {
            PromptKind::Approval => {
                let approval = self.approval.as_ref()?;
                Dialog::Approval {
                    id,
                    tool: approval.request.tool.clone(),
                    agent: approval.request.agent.clone(),
                    agent_name: approval.request.agent_name.clone(),
                    summary: approval.request.summary.clone(),
                    args: approval.request.arg_rows.clone(),
                    reason: approval.request.reason.clone(),
                    choices: approval.device_choices(),
                    preview: approval
                        .request
                        .preview
                        .as_ref()
                        .map(crate::remote::preview_to_wire),
                    proposed_rule: approval.request.proposed_rule.clone(),
                }
            }
            PromptKind::Question => {
                let panel = self.questions.front()?;
                Dialog::Question {
                    id,
                    agent: panel.agent.clone(),
                    index: panel.current_index(),
                    questions: panel
                        .all_questions()
                        .iter()
                        .map(crate::remote::question_to_wire)
                        .collect(),
                }
            }
            PromptKind::Elicitation
            | PromptKind::Server
            | PromptKind::GuardianOff
            | PromptKind::Pairing
            | PromptKind::Bug
            | PromptKind::AfkReview
            | PromptKind::Unavailable
            | PromptKind::UsagePause
            | PromptKind::Skills
            | PromptKind::Plugin
            | PromptKind::SetupReview
            | PromptKind::SetupComposition => {
                unreachable!("`host_only_what` names every kind a device cannot answer")
            }
        })
    }

    /// Why no dialog of the answered kind matched: another prompt may hold that id.
    fn dialog_refusal(&self, id: u64) -> DeviceRefusal {
        match self.pending_prompt() {
            Some((kind, open))
                if open == id && !matches!(kind, PromptKind::Approval | PromptKind::Question) =>
            {
                DeviceRefusal::LocalOnly
            }
            _ => DeviceRefusal::NoSuchDialog,
        }
    }

    fn message_key(&mut self, key: KeyEvent) -> Action {
        match self.keymap.lookup(key) {
            Some(TuiAction::Submit) => return self.enter(false),
            Some(TuiAction::Newline) => {
                self.input.insert('\n');
                self.history.reset();
            }
            Some(TuiAction::HistorySearch) => {
                self.search = Some(HistorySearch::default());
                self.slash.completion = None;
                self.search_step(false);
            }
            // The guarded history arms: Up recalls on the first line, Down walks the recalled
            // entry on the last. Unbinding the actions leaves the cursor roles below intact.
            Some(TuiAction::HistoryPrevious) if self.input.cursor_position().0 == 0 => {
                return self.up();
            }
            Some(TuiAction::HistoryNext) if self.on_last_line() && self.history.navigating() => {
                if let Some(text) = self.history.newer() {
                    self.input.set_text(&text);
                }
            }
            _ => {
                // Whether the cursor sat on the last line before the key moved it, which is
                // what focuses the agent list on Down.
                let was_on_last_line = self.on_last_line();
                let before = self.input.text();
                self.input.handle_key(key);
                if self.input.text() != before {
                    self.history.reset();
                }
                // Down on the last line moves the keyboard onto the agent list, hardcoded as
                // before; cursor movement inside a multi-line input stays on Down as well.
                if key.code == KeyCode::Down
                    && was_on_last_line
                    && self.agent_list.has_rows()
                    && !self.linear
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL)
                {
                    self.agent_list.focus();
                }
            }
        }
        Action::None
    }

    fn on_last_line(&self) -> bool {
        self.input.cursor_position().0 + 1 == self.input.lines().len()
    }

    /// Up on the first line: the queued messages if there are any to take back, else older
    /// history.
    fn up(&mut self) -> Action {
        // What is queued for the main conversation is out of sight in an agent's view.
        if self.viewing.is_none() && !self.session.queued.is_empty() && !self.shell_running {
            return Action::EditQueued;
        }
        self.recall_older();
        Action::None
    }

    pub(crate) fn recall_older(&mut self) {
        if let Some(text) = self.history.older(&self.input.text()) {
            self.input.set_text(&text);
        }
    }

    fn enter(&mut self, newline: bool) -> Action {
        let text = self.input.text();
        // A trailing backslash continues the message on a new line, for terminals that cannot
        // tell Shift+Enter from Enter. A `!` or `/` line is a command, where a trailing
        // backslash is literal (a Windows path) and a newline would rewrite it.
        let command_line = self.shell_mode() || text.trim_start().starts_with('/');
        if newline || (text.ends_with('\\') && !command_line) {
            if !newline {
                self.input.backspace();
            }
            self.input.insert('\n');
            return Action::None;
        }
        // Chips alone still submit: the text is allowed to be empty when the message
        // carries attachments.
        if text.trim().is_empty() && !self.input.has_attachments() {
            return Action::None;
        }
        if let Some(id) = self.viewing.clone() {
            return self.enter_in_view(id, &text);
        }
        if self.shell_running {
            if let Some(exit) = self.exit_now(text.trim()) {
                return exit;
            }
            self.transcript
                .notice("a shell command is running; wait for it or press Esc to interrupt");
            return Action::None;
        }
        if let Some(rest) = text.strip_prefix('!') {
            let command = rest.trim();
            if command.is_empty() {
                return Action::None;
            }
            self.input.take();
            if self.running {
                return Action::Queue(Queued::Shell(text.trim().to_string()));
            }
            return Action::Shell(command.to_string());
        }
        if self.running {
            if self.input.has_attachments() {
                // Queued steering carries text only; the chips wait for the turn to end.
                self.refusal =
                    Some("attachments cannot be queued mid-turn; wait for the turn to end".into());
                return Action::None;
            }
            return self.queue_during_turn(text.trim());
        }
        let text = self.input.take();
        let attachments = self.input.take_attachments();
        Action::Submit(text.trim().to_string(), attachments)
    }

    /// Enter in an agent's view: plain text goes to that agent. A built-in command runs against
    /// the main conversation as usual, unless it would change that conversation, which the human
    /// cannot see from here; skills and `!` lines are refused too, and the text stays in the
    /// input.
    fn enter_in_view(&mut self, id: String, text: &str) -> Action {
        let text = text.trim();
        if self.input.has_attachments() {
            self.shown_mut()
                .notice("attachments can only be sent from the main conversation");
            return Action::None;
        }
        if text.starts_with('!') {
            self.shown_mut().notice(MAIN_ONLY);
            return Action::None;
        }
        match parse_command(text) {
            None => {
                self.input.take();
                Action::Agent(AgentRequest::Message {
                    id,
                    text: text.to_string(),
                })
            }
            Some(command) if command.main_only() => {
                self.shown_mut().notice(MAIN_ONLY);
                Action::None
            }
            Some(Command::Other { name, .. })
                if self.slash.menu.iter().any(|entry| entry.name == name) =>
            {
                self.shown_mut().notice(MAIN_ONLY);
                Action::None
            }
            Some(_) => {
                if self.running {
                    return self.queue_during_turn(text);
                }
                if self.shell_running {
                    if let Some(exit) = self.exit_now(text) {
                        return exit;
                    }
                    self.shown_mut().notice(
                        "a shell command is running; wait for it or press Esc to interrupt",
                    );
                    return Action::None;
                }
                let text = self.input.take();
                Action::Submit(text.trim().to_string(), Vec::new())
            }
        }
    }

    /// `/exit` and `/quit` typed while work runs leave at once, even where everything else typed
    /// is refused.
    fn exit_now(&mut self, text: &str) -> Option<Action> {
        (parse_command(text) == Some(Command::Exit)).then(|| {
            self.input.take();
            Action::Command {
                command: Command::Exit,
                raw: text.to_string(),
            }
        })
    }

    /// What Enter does on input typed while a turn runs: a known skill or any built-in but
    /// `/loop` queues as typed; the synchronous UI commands and `/exit` run at once; unknown slash names
    /// and every `/loop` form keep the existing refusal.
    fn queue_during_turn(&mut self, text: &str) -> Action {
        match parse_command(text) {
            // Leaving does not wait behind the turn or whatever was queued before it.
            Some(command) if command.runs_mid_turn() || command == Command::Exit => {
                self.input.take();
                Action::Command {
                    command,
                    raw: text.to_string(),
                }
            }
            Some(Command::Other { name, argument })
                if self.slash.menu.iter().any(|entry| entry.name == name) =>
            {
                self.input.take();
                Action::Queue(Queued::Skill {
                    raw: text.to_string(),
                    name,
                    argument,
                })
            }
            Some(Command::Loop(_)) | Some(Command::Other { .. }) => {
                let hint = "a turn is running; wait for it or press Esc to interrupt";
                if self.linear {
                    // The line renderer has no status bar to show the transient hint.
                    self.transcript.notice(hint);
                } else {
                    self.refusal = Some(hint.into());
                }
                Action::None
            }
            Some(_) => {
                self.input.take();
                Action::Queue(Queued::Command(text.to_string()))
            }
            None => {
                self.input.take();
                Action::Queue(Queued::Message(text.to_string()))
            }
        }
    }
}

/// What a device is told the host is waiting on, for every prompt it cannot answer; `None` for
/// the two it can, which `device_dialog` builds as their own dialogs. Exhaustive, so a new kind
/// must be named here.
fn host_only_what(kind: PromptKind) -> Option<&'static str> {
    match kind {
        PromptKind::Approval | PromptKind::Question => None,
        PromptKind::Elicitation => Some("an MCP server's request for input"),
        PromptKind::Server => Some("an MCP server decision"),
        PromptKind::GuardianOff | PromptKind::AfkReview => Some("a confirmation"),
        PromptKind::Pairing => Some("a device pairing"),
        PromptKind::Bug => Some("a bug report confirmation"),
        PromptKind::Unavailable => Some("the guardian is unavailable"),
        PromptKind::UsagePause => Some("a spent usage window"),
        PromptKind::Skills => Some("a skill trust decision"),
        PromptKind::Plugin => Some("a plugin approval"),
        PromptKind::SetupReview | PromptKind::SetupComposition => {
            Some("the auto-mode setup review")
        }
    }
}

#[cfg(test)]
mod tests;
