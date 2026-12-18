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
use fontaine_sdk::core::statusline::{RecentVerdict, StatuslineState};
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
use fontaine_sdk::core::config_catalog::ModelSlot;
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
    /// The settings panel asks for a value to be saved or reset.
    Config(ConfigKey),
    /// The settings panel hands over to the picker for a model setting.
    OpenPicker(ModelSlot),
    /// The settings panel hands over to the accounts screen.
    OpenAccounts,
    /// The settings panel hands over to the roles screen.
    OpenRoles,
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
    pub remote_indicator: Option<String>,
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
    /// The `/model` or `/guardian-model` picker while it is open.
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
            models: None,
            resume: None,
            rewind: None,
            last_esc: None,
            config: None,
            accounts: None,
            roles: None,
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

    /// The view model of the picker `layer` names, when it is open.
    pub(crate) fn list_overlay(&self, layer: Layer) -> Option<OverlayView> {
        match layer {
            Layer::Models => self.models.as_ref().map(OverlayWidget::view_model),
            Layer::Resume => self.resume.as_ref().map(OverlayWidget::view_model),
            Layer::Rewind => self.rewind.as_ref().map(OverlayWidget::view_model),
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
                return match list.handle_key(key) {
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
                    PickerKey::Pick(PickerPurpose::RoleEntry, entry) => {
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
                    ConfigKey::OpenPicker(slot) => {
                        self.config = None;
                        Action::Session(SessionChange::OpenPicker(slot))
                    }
                    ConfigKey::OpenAccounts => {
                        self.config = None;
                        Action::Session(SessionChange::OpenAccounts)
                    }
                    ConfigKey::OpenRoles => {
                        self.config = None;
                        Action::Session(SessionChange::OpenRoles)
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
            // The panel can be open over a pending approval, and takes the keys while it is.
            Some(Layer::Agents) => {
                let Some(panel) = &mut self.agents else {
                    unreachable!("agents is the top layer, so it is open")
                };
                return match panel.handle_key(key) {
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
        // tell Shift+Enter from Enter.
        if newline || text.ends_with('\\') {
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
mod tests {
    use super::*;
    use crate::confirm_prompt::ConfirmPrompt;
    use crate::denials::UnavailablePrompt;
    use crate::usage_prompt::UsagePausePrompt;

    #[test]
    fn every_prompt_kind_a_device_cannot_answer_is_named() {
        let kinds = [
            PromptKind::Approval,
            PromptKind::Question,
            PromptKind::Elicitation,
            PromptKind::Server,
            PromptKind::GuardianOff,
            PromptKind::Pairing,
            PromptKind::Bug,
            PromptKind::AfkReview,
            PromptKind::Unavailable,
            PromptKind::UsagePause,
            PromptKind::Skills,
            PromptKind::Plugin,
            PromptKind::SetupReview,
            PromptKind::SetupComposition,
        ];
        // Only Approval and Question are answerable on a device; every other kind
        // must have a specific description.
        for kind in kinds {
            match kind {
                PromptKind::Approval | PromptKind::Question => {
                    assert_eq!(host_only_what(kind), None, "{kind:?}");
                }
                _ => {
                    let what = host_only_what(kind).unwrap_or_else(|| panic!("{kind:?}"));
                    assert!(!what.is_empty() && what != "a prompt", "{kind:?}: {what}");
                }
            }
        }
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Input {
        Input::Key(KeyEvent::new(code, modifiers))
    }

    fn app() -> App {
        App::new(PermissionMode::Manual, "m".into())
    }

    fn decision(
        tool: &str,
        guardian_verdict: Option<&str>,
    ) -> fontaine_sdk::core::audit::DecisionRecord {
        fontaine_sdk::core::audit::DecisionRecord {
            ts: "t".into(),
            session_id: "s".into(),
            agent_id: "a".into(),
            agent_name: None,
            tool_use_id: None,
            tool: tool.into(),
            args_digest: "d".into(),
            original_args_digest: None,
            tier: fontaine_sdk::core::tier::Tier::Guardian,
            decision: fontaine_sdk::core::audit::Decision::Allow,
            rule: Some("rule".into()),
            confidence: None,
            guardian_model: None,
            latency_ms: 0,
            guardian_profile: None,
            guardian_verdict: guardian_verdict.map(Into::into),
            guardian_cache_hit: None,
            verdict_transport: None,
            guardian_latency_ms: None,
            fail_closed_reason: None,
            screen_risk: None,
            screen_allow_risk: None,
            screen_steering: None,
            screen_scores: None,
            screen_model: None,
            screen_outcome: None,
            screen_latency_ms: None,
            guardian_dropped_input_tokens: None,
            guardian_dropped_provider: None,
            guardian_dropped_model: None,
            guardian_dropped_priced: None,
            permission_mode: "manual".into(),
            headless: false,
            human_channel: "present".into(),
            explanation: None,
            instead: None,
            afk: false,
            converted: None,
        }
    }

    #[test]
    fn a_decision_with_a_guardian_verdict_enters_the_ring() {
        let mut app = app();
        app.push_verdict(&decision("shell", Some("allow")));
        let verdicts = app.recent_verdicts();
        assert_eq!(verdicts.len(), 1);
        assert_eq!(verdicts[0].tool, "shell");
        assert_eq!(verdicts[0].guardian_verdict, "allow");
    }

    #[test]
    fn a_decision_without_a_guardian_verdict_is_skipped() {
        let mut app = app();
        app.push_verdict(&decision("shell", None));
        assert!(app.recent_verdicts().is_empty());
    }

    #[test]
    fn the_verdict_ring_caps_at_five() {
        let mut app = app();
        for i in 0..7 {
            app.push_verdict(&decision(&format!("tool-{i}"), Some("allow")));
        }
        let tools: Vec<String> = app.recent_verdicts().into_iter().map(|v| v.tool).collect();
        assert_eq!(
            tools,
            vec!["tool-2", "tool-3", "tool-4", "tool-5", "tool-6"]
        );
    }

    fn dialog_on_key_screen() -> AccountsScreen {
        use fontaine_sdk::core::accounts::{AccountRow, SignInState};
        let rows = vec![AccountRow {
            name: "work".into(),
            kind: fontaine_sdk::core::config::AccountKind::named("anthropic"),
            endpoint: "default".into(),
            state: SignInState::NotSignedIn,
        }];
        AccountsScreen::new(rows, Some("work")).0
    }

    fn roles_screen() -> RolesScreen {
        use fontaine_sdk::core::roles::{DefinedIn, RoleRow};
        let row = RoleRow {
            name: "coding".into(),
            builtin: false,
            used_for: None,
            when_undefined: None,
            entries: vec!["a/x".into()],
            resolved: vec!["a/x".into()],
            defined_in: DefinedIn::UserFile,
            used_by: Vec::new(),
            fallback_files: Vec::new(),
            session_on: false,
        };
        RolesScreen::new(vec![row], Some("coding"), None)
    }

    #[test]
    fn a_role_entry_pick_reaches_the_roles_screen_and_leaves_it_open() {
        let mut app = app();
        app.roles = Some(roles_screen());
        assert!(app.covered());
        app.models = Some(ModelPicker::new(
            PickerPurpose::RoleEntry,
            "entry".into(),
            None,
            Vec::new(),
            vec![crate::model_picker::Group::new(
                "b".into(),
                fontaine_sdk::core::config::AccountKind::named("openai-compatible"),
                Ok(vec!["y".into()]),
                Vec::new(),
            )],
        ));
        let action = press(&mut app, KeyCode::Enter);
        assert!(matches!(action, Action::None), "{action:?}");
        assert!(app.models.is_none() && app.roles.is_some());
        let action = press(&mut app, KeyCode::Char('s'));
        assert!(
            matches!(
                &action,
                Action::Session(SessionChange::Roles(RolesKey::Save(fontaine_sdk::core::roles::RoleChange::Set {
                    name,
                    entries,
                }))) if name == "coding" && entries == &["a/x", "b/y"]
            ),
            "{action:?}"
        );
    }

    #[test]
    fn the_roles_screen_takes_pastes_into_its_name_field_and_closes_with_escape() {
        let mut app = app();
        app.roles = Some(roles_screen());
        // Opened on the entries: the first Esc goes back to the list.
        press(&mut app, KeyCode::Esc);
        assert!(app.roles.is_some());
        press(&mut app, KeyCode::Char('a'));
        app.handle_input(Input::Paste("fast\n".into()));
        assert!(app.input.is_empty() && app.history.is_empty());
        assert_eq!(
            app.roles.as_ref().unwrap().field(),
            Some(("name: ", "fast".to_string()))
        );
        press(&mut app, KeyCode::Esc);
        assert!(app.roles.is_some());
        press(&mut app, KeyCode::Esc);
        assert!(app.roles.is_none());
    }

    #[test]
    fn the_accounts_screen_takes_the_keyboard_and_pastes() {
        let mut app = app();
        app.accounts = Some(dialog_on_key_screen());
        assert!(app.covered());
        type_text(&mut app, "sk-");
        app.handle_input(Input::Paste("abc\n".into()));
        assert!(app.input.is_empty());
        assert!(app.history.is_empty());
        let action = press(&mut app, KeyCode::Enter);
        assert_eq!(
            action,
            Action::Session(SessionChange::Accounts(AccountsKey::StoreKey {
                account: "work".into(),
                key: crate::accounts_screen::Secret::new("sk-abc"),
            }))
        );
        assert!(app.input.is_empty());
        assert!(app.transcript.entries.is_empty());
    }

    #[test]
    fn the_dialog_closes_on_escape_and_hands_over_to_the_picker() {
        let mut app = app();
        let (dialog, _) = AccountsScreen::new(Vec::new(), None);
        app.accounts = Some(dialog);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert!(app.accounts.is_none());
        assert!(!app.covered());

        let mut app = self::app();
        app.accounts = Some(dialog_on_key_screen());
        press(&mut app, KeyCode::Esc);
        assert_eq!(
            press(&mut app, KeyCode::Char('m')),
            Action::Session(SessionChange::Accounts(AccountsKey::PickModel(
                "work".into()
            )))
        );
        assert!(app.accounts.is_none());
    }

    #[test]
    fn enter_submits_and_alt_enter_adds_a_line() {
        let mut app = app();
        for c in "hi".chars() {
            app.handle_input(key(KeyCode::Char(c), KeyModifiers::NONE));
        }
        app.handle_input(key(KeyCode::Enter, KeyModifiers::ALT));
        app.handle_input(key(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(
            app.handle_input(key(KeyCode::Enter, KeyModifiers::NONE)),
            Action::Submit("hi\nx".into(), Vec::new())
        );
    }

    #[test]
    fn ctrl_c_interrupts_a_turn_and_quits_when_idle() {
        let mut app = app();
        let ctrl_c = || key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(app.handle_input(ctrl_c()), Action::Quit);
        app.running = true;
        assert_eq!(app.handle_input(ctrl_c()), Action::Interrupt);
        assert_eq!(
            app.handle_input(key(KeyCode::Esc, KeyModifiers::NONE)),
            Action::Interrupt
        );
    }

    #[test]
    fn a_rebound_cycle_key_cycles_and_an_unbound_key_does_nothing() {
        use fontaine_sdk::core::config::EditorMode;

        let mut rebound = app();
        rebound.keymap = Keymap::resolve(
            &[
                ("f2".to_string(), "cycle_mode".to_string()),
                ("shift+tab".to_string(), String::new()),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
        assert_eq!(press(&mut rebound, KeyCode::F(2)), Action::CycleMode);
        // Unbound: the default cycle key now does nothing.
        assert_eq!(press(&mut rebound, KeyCode::BackTab), Action::None);

        let mut unbound = app();
        unbound.keymap = Keymap::resolve(
            &[("ctrl+t".to_string(), String::new())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        assert_eq!(ctrl(&mut unbound, 't'), Action::None);
        assert!(!unbound.todos.expanded);

        // Sanity: vim's Esc-switch still reaches the input, not the keymap.
        let mut vim_app = app();
        vim_app.input.mode = EditorMode::Vim;
        type_text(&mut vim_app, "x");
        assert_eq!(press(&mut vim_app, KeyCode::Esc), Action::None);
    }

    #[test]
    fn vim_mode_treats_esc_as_a_mode_switch_and_enter_submits() {
        use fontaine_sdk::core::config::EditorMode;

        let mut app = app();
        app.input.mode = EditorMode::Vim;
        type_text(&mut app, "hi");
        app.running = true;
        // Esc from Insert switches to Normal; it must not interrupt the turn.
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert!(matches!(
            app.input.vim,
            crate::input::VimState::Normal { .. }
        ));
        assert_eq!(app.input.text(), "hi");
        // Esc from Normal reaches the App-level arms, as in emacs mode.
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
        app.running = false;
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Submit("hi".into(), Vec::new())
        );
        assert!(app.input.is_empty());
    }

    fn running_row(id: &str) -> ListRow {
        ListRow {
            id: Some(id.into()),
            name: "worker-1".into(),
            depth: 1,
            agent_type: "worker".into(),
            model: String::new(),
            effort: None,
            status: Some(fontaine_sdk::agents::runner::ChildStatus::Running),
            elapsed: std::time::Duration::from_secs(3),
            spend: "10 tok".into(),
            unpriced: false,
            writing: 0,
            idle: false,
        }
    }

    fn with_agent_list() -> App {
        let mut app = app();
        let main = ListRow {
            id: None,
            name: "main".into(),
            depth: 0,
            agent_type: String::new(),
            model: String::new(),
            effort: None,
            status: None,
            elapsed: std::time::Duration::ZERO,
            spend: String::new(),
            unpriced: false,
            writing: 0,
            idle: false,
        };
        app.agent_list.set_rows(vec![main, running_row("agent-1")]);
        app
    }

    #[test]
    fn down_on_the_last_line_focuses_the_agent_list_and_enter_views_the_agent() {
        let mut app = with_agent_list();
        press(&mut app, KeyCode::Down);
        assert!(app.agent_list.focused);
        press(&mut app, KeyCode::Down);
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(app.viewing.as_deref(), Some("agent-1"));
        assert!(app.reprint);
        assert!(!app.agent_list.focused);
        // Back on main.
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.viewing, None);
    }

    #[test]
    fn down_does_not_focus_the_list_from_a_line_that_is_not_the_last() {
        let mut app = with_agent_list();
        type_text(&mut app, "a");
        app.handle_input(key(KeyCode::Enter, KeyModifiers::ALT));
        type_text(&mut app, "b");
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Down);
        assert!(!app.agent_list.focused);
        // Nor while the list is empty.
        let mut plain = self::app();
        press(&mut plain, KeyCode::Down);
        assert!(!plain.agent_list.focused);
    }

    #[test]
    fn ctrl_down_does_not_focus_the_agent_list() {
        let mut app = with_agent_list();
        app.handle_input(key(KeyCode::Down, KeyModifiers::CONTROL));
        assert!(!app.agent_list.focused);
    }

    #[test]
    fn shift_enter_with_the_list_focused_inserts_a_newline_and_does_not_view() {
        let mut app = with_agent_list();
        type_text(&mut app, "a");
        press(&mut app, KeyCode::Down);
        assert!(app.agent_list.focused);
        press(&mut app, KeyCode::Down);
        app.handle_input(key(KeyCode::Enter, KeyModifiers::SHIFT));
        assert!(!app.agent_list.focused);
        assert_eq!(app.viewing, None);
        assert_eq!(app.input.text(), "a\n");
    }

    #[test]
    fn down_does_not_focus_the_agent_list_in_linear_mode() {
        let mut app = with_agent_list();
        app.linear = true;
        press(&mut app, KeyCode::Down);
        assert!(!app.agent_list.focused);
    }

    #[test]
    fn down_while_walking_history_goes_to_newer_entries_not_the_list() {
        let mut app = with_agent_list();
        app.history.push("older");
        press(&mut app, KeyCode::Up);
        assert!(app.history.navigating());
        press(&mut app, KeyCode::Down);
        assert!(!app.agent_list.focused);
    }

    #[test]
    fn a_printable_key_with_the_list_focused_is_typed_in_the_prompt() {
        let mut app = with_agent_list();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('h'));
        assert!(!app.agent_list.focused);
        assert_eq!(app.input.text(), "h");
    }

    #[test]
    fn x_on_a_running_row_stops_it() {
        let mut app = with_agent_list();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        assert_eq!(
            press(&mut app, KeyCode::Char('x')),
            Action::Agent(AgentRequest::Kill("agent-1".into()))
        );
    }

    fn viewing_app() -> App {
        let mut app = with_agent_list();
        app.view(Some("agent-1".into()));
        app.slash.menu.push(MenuEntry {
            name: "review".into(),
            description: String::new(),
            hint: None,
            aliases: Vec::new(),
        });
        app
    }

    fn submit(app: &mut App, text: &str) -> Action {
        type_text(app, text);
        press(app, KeyCode::Enter)
    }

    #[test]
    fn text_typed_in_an_agents_view_goes_to_that_agent() {
        let mut app = viewing_app();
        assert_eq!(
            submit(&mut app, "also count the lines"),
            Action::Agent(AgentRequest::Message {
                id: "agent-1".into(),
                text: "also count the lines".into()
            })
        );
        assert!(app.input.is_empty());
        // Even while the main turn runs, which the human cannot see.
        app.running = true;
        assert_eq!(
            submit(&mut app, "and the words"),
            Action::Agent(AgentRequest::Message {
                id: "agent-1".into(),
                text: "and the words".into()
            })
        );
    }

    #[test]
    fn commands_that_change_the_main_conversation_are_refused_and_the_text_stays() {
        for line in [
            "/clear",
            "/compact",
            "/rewind",
            "/branch",
            "/resume",
            "/model",
            "/model a/b",
            "/output-style concise",
            "/goal the build is green",
            "/loop 5m check",
            "/init",
            "/review",
            "!ls",
        ] {
            let mut app = viewing_app();
            assert_eq!(submit(&mut app, line), Action::None, "{line}");
            assert_eq!(app.input.text(), line, "{line}");
            let shown: String = app
                .shown()
                .lines(80, &app.theme)
                .iter()
                .map(ToString::to_string)
                .collect();
            assert!(shown.contains(MAIN_ONLY), "{line}: {shown}");
            assert!(app.transcript.entries.is_empty(), "{line}");
        }
    }

    #[test]
    fn ui_commands_still_run_in_a_view() {
        let mut app = viewing_app();
        assert_eq!(
            submit(&mut app, "/status"),
            Action::Submit("/status".into(), Vec::new())
        );
        app.running = true;
        assert!(matches!(
            submit(&mut app, "/status"),
            Action::Command { .. }
        ));
    }

    #[test]
    fn escape_in_a_view_never_interrupts_the_main_turn_and_never_opens_rewind() {
        let mut app = viewing_app();
        app.running = true;
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        app.running = false;
        press(&mut app, KeyCode::Esc);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        // On main the same presses do both.
        app.view(None);
        app.running = true;
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
        app.running = false;
        press(&mut app, KeyCode::Esc);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::OpenRewind);
    }

    #[test]
    fn ctrl_c_still_interrupts_the_main_turn_from_a_view() {
        let mut app = viewing_app();
        app.running = true;
        assert_eq!(
            app.handle_input(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Interrupt
        );
    }

    #[test]
    fn the_panel_views_an_agent_and_closing_it_after_a_commit_reprints() {
        let mut app = app();
        let mut panel = AgentsPanel::new();
        panel.set_rows(vec![crate::agents_panel::PanelRow {
            id: "agent-1".into(),
            name: "worker-1".into(),
            agent_type: "worker".into(),
            model: "m".into(),
            status: fontaine_sdk::agents::runner::ChildStatus::Done,
            tokens: 1,
            token_budget: None,
            cost_usd: None,
            cost_budget: None,
            unpriced_tokens: 0,
            estimated: false,
            depth: 1,
            writing: 0,
            idle: false,
            stopped_because: None,
        }]);
        app.agents = Some(panel);
        press(&mut app, KeyCode::Esc);
        assert!(
            !app.reprint,
            "closing a panel that committed nothing keeps the screen"
        );
        app.agents = Some(AgentsPanel::new());
        app.committed_under_overlay = true;
        press(&mut app, KeyCode::Esc);
        assert!(app.reprint);
        assert!(!app.committed_under_overlay);
        assert_eq!(app.viewing, None);
    }

    #[test]
    fn what_a_command_wrote_while_an_agent_is_shown_moves_to_that_agents_view() {
        let mut app = viewing_app();
        let mark = app.notice_mark();
        app.transcript.notice("a notice");
        app.move_notices_to_shown(mark);
        assert!(app.transcript.entries.is_empty());
        let shown: String = app
            .shown()
            .lines(80, &app.theme)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(shown.contains("a notice"), "{shown}");
        // On main nothing moves.
        app.view(None);
        let mark = app.notice_mark();
        app.transcript.notice("kept");
        app.move_notices_to_shown(mark);
        assert_eq!(app.transcript.entries.len(), 1);
    }

    fn press(app: &mut App, code: KeyCode) -> Action {
        app.handle_input(key(code, KeyModifiers::NONE))
    }

    fn ctrl(app: &mut App, c: char) -> Action {
        app.handle_input(key(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn last_notice(app: &App) -> Option<&str> {
        match app.transcript.entries.last() {
            Some(crate::transcript::Entry::Notice { headline, .. }) => Some(headline),
            _ => None,
        }
    }

    fn approval() -> Approval {
        let (reply, _answer) = oneshot::channel();
        let request = ApprovalRequest {
            tool: "shell".into(),
            agent: "main".into(),
            agent_name: String::new(),
            tool_use_id: None,
            args: serde_json::json!({}),
            summary: "ls".into(),
            tier: fontaine_sdk::core::tier::Tier::AllowRule,
            reason: "r".into(),
            offers: fontaine_sdk::core::permissions::Offers::default(),
            proposed_rule: None,
            preview: None,
        };
        Approval::new(request, reply)
    }

    fn ask(multi: bool) -> Question {
        use fontaine_sdk::tools::ask_user::QuestionOption;
        let option = |label: &str| QuestionOption {
            label: label.into(),
            description: "d".into(),
        };
        Question {
            question: "Which?".into(),
            header: "Pick".into(),
            options: vec![option("a"), option("b")],
            multi_select: multi,
        }
    }

    /// A question dialog past its grace period, and the receiver of its reply.
    fn open_question(app: &mut App, agent: &str, multi: bool) -> oneshot::Receiver<QuestionReply> {
        let (tx, rx) = oneshot::channel();
        app.begin_question(agent.into(), vec![ask(multi)], tx);
        app.questions.back_mut().unwrap().settle();
        rx
    }

    #[test]
    fn a_second_question_waits_behind_the_first_and_neither_is_dropped() {
        let mut app = app();
        let mut first = open_question(&mut app, "root", false);
        let mut second = open_question(&mut app, "root", false);
        assert_eq!(app.questions.len(), 2);
        assert!(first.try_recv().is_err());
        press(&mut app, KeyCode::Enter);
        assert!(matches!(
            first.try_recv(),
            Ok(QuestionReply::Answered(answers)) if answers[0].selected == ["a"]
        ));
        assert!(second.try_recv().is_err());
        assert_eq!(app.questions.len(), 1);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert!(matches!(
            second.try_recv(),
            Ok(QuestionReply::Answered(answers)) if answers[0].selected == ["b"]
        ));
        assert!(app.questions.is_empty());
    }

    #[test]
    fn esc_with_a_question_open_while_running_declines_instead_of_interrupting() {
        let mut app = app();
        app.running = true;
        let mut rx = open_question(&mut app, "root", false);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert_eq!(rx.try_recv().unwrap(), QuestionReply::Declined);
        assert!(app.questions.is_empty());
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
    }

    #[test]
    fn esc_leaving_the_other_row_does_not_answer_and_esc_elsewhere_declines() {
        let mut app = app();
        app.running = true;
        let mut rx = open_question(&mut app, "root", false);
        press(&mut app, KeyCode::Char('m'));
        type_text(&mut app, "ine");
        let highlighted = |app: &App| -> Option<String> {
            app.questions[0]
                .body(80, 20, &Theme::default())
                .iter()
                .find(|line| {
                    line.style
                        .add_modifier
                        .contains(ratatui::style::Modifier::REVERSED)
                })
                .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
        };
        assert_eq!(
            highlighted(&app).as_deref(),
            Some("3. Other: mine▏"),
            "typing landed on the Other row"
        );
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert_eq!(
            highlighted(&app).as_deref(),
            Some("1. a"),
            "Esc moves the highlight back to the options without answering"
        );
        assert!(rx.try_recv().is_err());
        press(&mut app, KeyCode::Esc);
        assert_eq!(rx.try_recv().unwrap(), QuestionReply::Declined);
    }

    #[test]
    fn an_interrupt_declines_the_root_questions_and_keeps_a_background_one() {
        let mut app = app();
        let mut root = open_question(&mut app, "root", false);
        let mut other = open_question(&mut app, "worker", false);
        app.deny_pending();
        assert_eq!(root.try_recv().unwrap(), QuestionReply::Declined);
        assert!(other.try_recv().is_err());
        assert_eq!(app.questions.len(), 1);
    }

    #[test]
    fn an_open_approval_takes_the_keys_before_a_waiting_question() {
        let mut app = app();
        let mut rx = open_question(&mut app, "root", false);
        app.approval = Some(approval());
        let before = app.approval.as_ref().unwrap().selected();
        press(&mut app, KeyCode::Down);
        assert_ne!(app.approval.as_ref().unwrap().selected(), before);
        app.answer_grace = std::time::Duration::ZERO;
        press(&mut app, KeyCode::Enter);
        assert!(rx.try_recv().is_err(), "the question is still waiting");
        assert_eq!(app.questions.len(), 1);
        let overlay = crate::view::overlay(&app, 60, 30, false);
        assert_eq!(overlay.title, "approval");
        app.approval = None;
        assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "question");
    }

    fn device() -> (fontaine_sdk::core::ledger::RemoteSender, String) {
        (
            fontaine_sdk::core::ledger::RemoteSender {
                node: "devicenode0123456789".into(),
                message_id: "1".into(),
            },
            "Pixel 6a".into(),
        )
    }

    fn open_approval(
        app: &mut App,
        offers: fontaine_sdk::core::permissions::Offers,
    ) -> oneshot::Receiver<Answer> {
        let (tx, rx) = oneshot::channel();
        let request = ApprovalRequest {
            tool: "shell".into(),
            agent: "main".into(),
            agent_name: String::new(),
            tool_use_id: None,
            args: serde_json::json!({}),
            summary: "ls".into(),
            tier: fontaine_sdk::core::tier::Tier::AllowRule,
            reason: "r".into(),
            offers,
            proposed_rule: None,
            preview: None,
        };
        app.begin_approval(request, tx);
        rx
    }

    #[test]
    fn a_zero_answer_grace_answers_on_the_first_key_and_the_default_ignores_it() {
        let mut app = app();
        let mut rx = open_approval(&mut app, Default::default());
        press(&mut app, KeyCode::Char('y'));
        assert!(
            rx.try_recv().is_err(),
            "the default grace ignores a key at once"
        );

        let mut app = self::app();
        app.answer_grace = std::time::Duration::ZERO;
        let mut rx = open_approval(&mut app, Default::default());
        press(&mut app, KeyCode::Char('y'));
        assert!(
            rx.try_recv().is_ok(),
            "a zero grace answers on the first key"
        );
    }

    fn pick(choice: &str) -> DeviceAnswer {
        DeviceAnswer::Approval {
            choice: choice.into(),
            feedback: None,
        }
    }

    #[test]
    fn a_device_answer_is_refused_while_the_local_approval_is_typing_feedback() {
        let mut app = app();
        let mut rx = open_approval(&mut app, Default::default());
        app.answer_grace = std::time::Duration::ZERO;
        // Enter on the deny row opens the reason field.
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        type_text(&mut app, "half a reas");
        assert!(app.approval.as_ref().unwrap().is_typing_feedback());
        assert_eq!(
            app.device_answer(1, pick("allow once"), device()),
            Err(DeviceRefusal::LocalInput)
        );
        assert!(
            app.approval.is_some() && rx.try_recv().is_err(),
            "left pending"
        );
        assert_eq!(
            app.approval.as_ref().unwrap().field().unwrap().1,
            "half a reas",
            "the person's half-typed text is intact"
        );
    }

    #[test]
    fn a_device_answer_is_refused_while_the_question_panel_is_mid_edit() {
        let mut app = app();
        let mut rx = open_question(&mut app, "root", true);
        let options = vec!["a".to_string(), "b".to_string()];
        press(&mut app, KeyCode::Char(' '));
        let answer = || DeviceAnswer::Question {
            index: 0,
            options: options.clone(),
            reply: "a".into(),
        };
        assert_eq!(
            app.device_answer(1, answer(), device()),
            Err(DeviceRefusal::LocalInput),
            "a box is checked"
        );
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(
            app.device_answer(1, answer(), device()),
            Err(DeviceRefusal::LocalInput),
            "Other holds text"
        );
        assert!(rx.try_recv().is_err() && app.questions.len() == 1);
    }

    #[test]
    fn a_choice_the_approval_did_not_offer_is_refused_and_leaves_it_pending() {
        let mut app = app();
        let mut rx = open_approval(&mut app, Default::default());
        for choice in [
            "allow session",
            "allow always",
            "always allow",
            "nonsense",
            "",
        ] {
            let refused = app.device_answer(1, pick(choice), device());
            assert!(
                matches!(refused, Err(DeviceRefusal::NotOffered)),
                "{choice}: {refused:?}"
            );
        }
        assert!(app.approval.is_some() && rx.try_recv().is_err());
    }

    #[test]
    fn a_device_cannot_make_the_always_allow_choice_even_when_it_is_offered() {
        let mut app = app();
        let mut rx = open_approval(
            &mut app,
            fontaine_sdk::core::permissions::Offers {
                session: true,
                always: true,
            },
        );
        assert_eq!(
            app.device_answer(1, pick("always allow"), device()),
            Err(DeviceRefusal::NotReachable)
        );
        assert!(rx.try_recv().is_err());
        let dialog = app.device_dialog().expect("a dialog");
        let crate::remote::Dialog::Approval { choices, .. } = dialog else {
            panic!("an approval");
        };
        assert_eq!(choices, ["allow once", "allow session", "deny"]);
    }

    #[test]
    fn deny_feedback_over_a_kibibyte_is_refused_and_a_short_one_travels() {
        let mut app = app();
        let mut rx = open_approval(&mut app, Default::default());
        let long = DeviceAnswer::Approval {
            choice: "deny".into(),
            feedback: Some("x".repeat(1025)),
        };
        assert_eq!(
            app.device_answer(1, long, device()),
            Err(DeviceRefusal::FeedbackTooLong)
        );
        assert!(rx.try_recv().is_err());
        let short = DeviceAnswer::Approval {
            choice: "deny".into(),
            feedback: Some("not now".into()),
        };
        app.device_answer(1, short, device()).unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            Answer::Deny {
                feedback: Some("not now".into())
            }
        );
    }

    #[test]
    fn the_first_answer_wins_and_the_device_is_left_for_the_approver() {
        let mut app = app();
        let by = Attribution::default();
        let (tx, mut rx) = oneshot::channel();
        let request = ApprovalRequest {
            tool: "shell".into(),
            agent: "main".into(),
            agent_name: String::new(),
            tool_use_id: None,
            args: serde_json::json!({}),
            summary: "ls".into(),
            tier: fontaine_sdk::core::tier::Tier::AllowRule,
            reason: "r".into(),
            offers: Default::default(),
            proposed_rule: None,
            preview: None,
        };
        app.begin_approval_with(request, tx, Some(by.clone()));
        app.device_answer(1, pick("allow once"), device()).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Answer::AllowOnce);
        assert_eq!(
            fontaine_sdk::tools::lock::lock(&by, "test").take(),
            Some(device().0)
        );
        assert_eq!(
            last_notice(&app),
            Some("main: shell allowed once (Pixel 6a)")
        );
        // The dialog is gone: a second device finds nothing to answer.
        assert_eq!(
            app.device_answer(1, pick("deny"), device()),
            Err(DeviceRefusal::NoSuchDialog)
        );
    }

    #[test]
    fn an_answer_with_the_right_id_but_another_kind_is_refused() {
        let mut app = app();
        let mut approval_rx = open_approval(&mut app, Default::default());
        // Ids count per kind: question 1 and approval 1 coexist.
        let mut question_rx = open_question(&mut app, "root", false);
        let q = DeviceAnswer::Question {
            index: 0,
            options: vec!["a".into(), "b".into()],
            reply: "a".into(),
        };
        // The approval is in front, so the question is not the dialog a device may answer.
        assert_eq!(
            app.device_answer(1, q.clone(), device()),
            Err(DeviceRefusal::LocalOnly)
        );
        assert!(approval_rx.try_recv().is_err() && question_rx.try_recv().is_err());
        app.device_answer(1, pick("allow once"), device()).unwrap();
        app.device_answer(1, q, device()).unwrap();
        assert!(matches!(
            question_rx.try_recv(),
            Ok(QuestionReply::Answered(_))
        ));
        // An approval answer naming a question's id finds no approval.
        let _rx = open_question(&mut app, "root", false);
        assert_eq!(
            app.device_answer(2, pick("allow once"), device()),
            Err(DeviceRefusal::NoSuchDialog)
        );
    }

    #[test]
    fn a_stale_question_index_or_option_set_is_refused() {
        let mut app = app();
        let mut rx = open_question(&mut app, "root", false);
        let mismatched = |index: usize, options: &[&str]| DeviceAnswer::Question {
            index,
            options: options.iter().map(|o| o.to_string()).collect(),
            reply: "a".into(),
        };
        assert_eq!(
            app.device_answer(1, mismatched(1, &["a", "b"]), device()),
            Err(DeviceRefusal::Stale)
        );
        assert_eq!(
            app.device_answer(1, mismatched(0, &["a"]), device()),
            Err(DeviceRefusal::Stale)
        );
        assert_eq!(
            app.device_answer(1, mismatched(0, &["b", "a"]), device()),
            Err(DeviceRefusal::Stale)
        );
        assert!(rx.try_recv().is_err() && app.questions.len() == 1);
        app.device_answer(1, mismatched(0, &["a", "b"]), device())
            .unwrap();
        assert!(matches!(rx.try_recv(), Ok(QuestionReply::Answered(_))));
    }

    #[test]
    fn the_host_only_confirmations_cannot_be_answered_by_a_device() {
        let mut app = app();
        app.dialogs
            .begin(Dialog::Pairing(crate::guardian_prompt::pairing(
                "node", "label", None,
            )));
        let id = app.dialogs.get(DialogKind::Pairing).unwrap().id();
        assert_eq!(
            app.device_answer(id, pick("allow once"), device()),
            Err(DeviceRefusal::LocalOnly)
        );
        assert!(app.dialogs.is_open(DialogKind::Pairing), "left pending");
        app.dialogs.close(DialogKind::Pairing);
        app.dialogs
            .begin(Dialog::GuardianOff(crate::guardian_prompt::new()));
        let id = app.dialogs.get(DialogKind::GuardianOff).unwrap().id();
        assert_eq!(
            app.device_answer(id, pick("allow once"), device()),
            Err(DeviceRefusal::LocalOnly)
        );
        assert!(app.dialogs.is_open(DialogKind::GuardianOff));
        let dialog = app.device_dialog().expect("something is pending");
        assert!(matches!(dialog, crate::remote::Dialog::HostOnly { .. }));
    }

    #[test]
    fn a_closed_question_is_pruned() {
        let mut app = app();
        let rx = open_question(&mut app, "root", false);
        drop(rx);
        app.prune_closed();
        assert!(app.questions.is_empty());
    }

    fn elicit_form() -> fontaine_sdk::tools::mcp::ElicitForm {
        fontaine_sdk::tools::mcp::ElicitForm {
            server: "srv".into(),
            id: String::new(),
            message: "Who?".into(),
            schema: fontaine_sdk::tools::mcp::elicitation::ElicitationSchema::builder()
                .required_string("name")
                .build()
                .unwrap(),
        }
    }

    /// An elicitation dialog past its grace period, and the receiver of its answer.
    fn open_elicitation(app: &mut App) -> oneshot::Receiver<ElicitReply> {
        let (tx, rx) = oneshot::channel();
        app.begin_elicitation(ElicitRequest::Form(elicit_form()), tx);
        app.elicitations.back_mut().unwrap().settle();
        rx
    }

    /// A URL-mode dialog past its grace period, and the receiver of its answer.
    fn open_url_elicitation(app: &mut App) -> oneshot::Receiver<ElicitReply> {
        let (tx, rx) = oneshot::channel();
        app.begin_elicitation(
            ElicitRequest::Url(fontaine_sdk::tools::mcp::ElicitUrl {
                server: "srv".into(),
                id: String::new(),
                message: "Sign in".into(),
                url: "https://example.com".into(),
            }),
            tx,
        );
        app.elicitations.back_mut().unwrap().settle();
        rx
    }

    #[test]
    fn an_elicitation_takes_the_keys_and_what_is_typed_stays_out_of_the_message_box() {
        let mut app = app();
        let mut rx = open_elicitation(&mut app);
        assert!(app.covered());
        assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "MCP input");
        type_text(&mut app, "Ada");
        assert!(app.input.is_empty());
        let Action::None = press(&mut app, KeyCode::Enter) else {
            panic!("a key is not an action");
        };
        match rx.try_recv() {
            Ok(ElicitReply::Accept(answer)) => assert_eq!(answer["name"], "Ada"),
            other => panic!("{other:?}"),
        }
        assert!(app.elicitations.is_empty());
    }

    #[test]
    fn a_paste_goes_to_the_accounts_screen_not_a_queued_elicitation() {
        let mut app = app();
        let mut rx = open_elicitation(&mut app);
        app.accounts = Some(dialog_on_key_screen());
        app.handle_input(Input::Paste("sk-abc".into()));
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Session(SessionChange::Accounts(AccountsKey::StoreKey {
                account: "work".into(),
                key: crate::accounts_screen::Secret::new("sk-abc"),
            }))
        );
        app.accounts = None;
        // The required field is still empty, so the form does not accept.
        press(&mut app, KeyCode::Enter);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn esc_cancels_an_elicitation_while_running_and_ctrl_d_declines() {
        let mut app = app();
        app.running = true;
        let mut rx = open_elicitation(&mut app);
        press(&mut app, KeyCode::Esc);
        assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);
        assert!(app.running, "Esc answered the dialog and did not interrupt");
        assert_eq!(last_notice(&app), Some("input cancelled"));

        let mut rx = open_elicitation(&mut app);
        ctrl(&mut app, 'd');
        assert_eq!(rx.try_recv().unwrap(), ElicitReply::Decline);
        assert_eq!(last_notice(&app), Some("input declined"));
    }

    #[test]
    fn a_paste_goes_to_the_forms_focused_field_not_the_message_box() {
        let mut app = app();
        let mut rx = open_elicitation(&mut app);
        app.handle_input(Input::Paste("Ada Lovelace".into()));
        assert!(app.input.is_empty());
        press(&mut app, KeyCode::Enter);
        match rx.try_recv() {
            Ok(ElicitReply::Accept(answer)) => assert_eq!(answer["name"], "Ada Lovelace"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_open_elicitation_blocks_the_transcript_toggle() {
        let mut app = app();
        let _rx = open_elicitation(&mut app);
        ctrl(&mut app, 'o');
        assert!(app.transcript_view.is_none());
    }

    #[test]
    fn a_question_is_answered_before_a_waiting_elicitation() {
        let mut app = app();
        let _elicit = open_elicitation(&mut app);
        let _question = open_question(&mut app, "root", false);
        assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "question");
        press(&mut app, KeyCode::Enter);
        assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "MCP input");
    }

    #[test]
    fn a_closed_elicitation_is_pruned() {
        let mut app = app();
        let rx = open_elicitation(&mut app);
        drop(rx);
        app.prune_closed();
        assert!(app.elicitations.is_empty());
    }

    #[test]
    fn afk_and_an_interrupt_cancel_an_open_elicitation() {
        let mut app = app();
        let mut rx = open_elicitation(&mut app);
        assert_eq!(app.answer_for_afk(), 1);
        assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);

        let mut rx = open_elicitation(&mut app);
        app.deny_pending();
        assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);
        assert!(app.elicitations.is_empty());
    }

    #[test]
    fn afk_and_an_interrupt_cancel_an_open_url_elicitation() {
        let mut app = app();
        let mut rx = open_url_elicitation(&mut app);
        assert_eq!(app.answer_for_afk(), 1);
        assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);

        let mut rx = open_url_elicitation(&mut app);
        app.deny_pending();
        assert_eq!(rx.try_recv().unwrap(), ElicitReply::Cancel);
        assert!(app.elicitations.is_empty());
    }

    #[test]
    fn a_url_elicitation_is_a_pending_prompt_and_declining_notes_it() {
        let mut app = app();
        let mut rx = open_url_elicitation(&mut app);
        let (kind, _) = app.pending_prompt().expect("a prompt is waiting");
        assert_eq!(kind, crate::notify::PromptKind::Elicitation);
        assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "MCP link");
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(rx.try_recv().unwrap(), ElicitReply::Decline);
        assert!(app.elicitations.is_empty());
        assert_eq!(last_notice(&app), Some("link declined"));
    }

    #[test]
    fn an_open_elicitation_is_a_pending_prompt_and_stops_the_spinner() {
        let mut app = app();
        assert!(app.pending_prompt().is_none());
        let _rx = open_elicitation(&mut app);
        let (kind, _) = app.pending_prompt().expect("a prompt is waiting");
        assert_eq!(kind, crate::notify::PromptKind::Elicitation);
        app.running = true;
        assert!(!crate::spinner::active(&app));
        assert!(crate::view::overlay(&app, 60, 30, false).needs_answer());
    }

    #[test]
    fn a_short_terminal_keeps_the_selected_option_in_view() {
        let mut app = app();
        let _rx = open_question(&mut app, "root", false);
        press(&mut app, KeyCode::Down);
        let overlay = crate::view::overlay(&app, 40, 14, false);
        let shown: Vec<String> = overlay
            .body
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(shown.iter().any(|row| row.starts_with("2. b")), "{shown:?}");
    }

    #[test]
    fn a_message_during_a_turn_is_queued_and_an_unknown_command_is_refused() {
        let mut app = app();
        app.running = true;
        app.slash.menu.push(MenuEntry {
            name: "review".into(),
            hint: Some("[pr-number]".into()),
            description: "Review a pull request".into(),
            aliases: Vec::new(),
        });

        type_text(&mut app, "also this");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Queue(Queued::Message("also this".into()))
        );
        assert!(app.input.is_empty());

        type_text(&mut app, "/review 42");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Queue(Queued::Skill {
                raw: "/review 42".into(),
                name: "review".into(),
                argument: "42".into(),
            })
        );
        assert!(app.input.is_empty());

        type_text(&mut app, "/rename later");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Queue(Queued::Command("/rename later".into()))
        );
        assert!(app.input.is_empty());

        type_text(&mut app, "!echo hi");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Queue(Queued::Shell("!echo hi".into()))
        );
        assert!(app.input.is_empty());

        // A bare `!` is ignored either way.
        type_text(&mut app, "!");
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(app.input.text(), "!");
        app.input.take();

        // The immediate UI set runs at once.
        type_text(&mut app, "/todos");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Command {
                command: Command::Todos,
                raw: "/todos".into(),
            }
        );
        assert!(app.input.is_empty());

        let entries = app.transcript.entries.len();
        for refused in ["/nope with args", "/loop watch CI"] {
            type_text(&mut app, refused);
            assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
            assert_eq!(
                app.refusal.as_deref(),
                Some("a turn is running; wait for it or press Esc to interrupt")
            );
            assert_eq!(app.transcript.entries.len(), entries);
            assert_eq!(app.input.text(), refused);
            app.input.take();
        }
    }

    #[test]
    fn the_refusal_is_one_transient_status_cleared_by_the_next_input() {
        let mut app = app();
        app.running = true;
        let entries = app.transcript.entries.len();
        type_text(&mut app, "/nope");
        for _ in 0..3 {
            assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
            assert!(app.refusal.is_some());
        }
        assert_eq!(app.transcript.entries.len(), entries);
        let mut release = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        app.handle_input(Input::Key(release));
        assert!(app.refusal.is_some());
        press(&mut app, KeyCode::Left);
        assert_eq!(app.refusal, None);

        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert!(app.refusal.is_some());
        app.handle_input(Input::Paste("x".into()));
        assert_eq!(app.refusal, None);
    }

    #[test]
    fn the_refusal_is_a_transcript_notice_in_line_mode() {
        let mut app = app();
        app.running = true;
        app.linear = true;
        type_text(&mut app, "/nope");
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(app.refusal, None);
        assert_eq!(
            last_notice(&app),
            Some("a turn is running; wait for it or press Esc to interrupt")
        );
    }

    #[test]
    fn both_exit_aliases_run_at_once_during_a_turn_and_a_shell_run() {
        for (shell, text) in [(false, "/exit"), (false, "/quit"), (true, "/exit")] {
            let mut app = app();
            app.running = true;
            app.shell_running = shell;
            app.session.queued = vec!["older".into()];
            type_text(&mut app, text);
            assert!(
                matches!(
                    press(&mut app, KeyCode::Enter),
                    Action::Command {
                        command: Command::Exit,
                        ..
                    }
                ),
                "{text}"
            );
            assert!(app.input.is_empty());
        }
    }

    #[test]
    fn exit_stays_out_of_the_commands_that_only_touch_the_screen() {
        assert!(!Command::Exit.runs_mid_turn());
    }

    #[test]
    fn nothing_is_sent_or_queued_during_a_shell_run() {
        let mut app = app();
        app.running = true;
        app.shell_running = true;
        app.session.queued = vec!["old".into()];
        for text in ["hello", "/denied", "!ls"] {
            app.input.take();
            type_text(&mut app, text);
            assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
            assert_eq!(
                last_notice(&app),
                Some("a shell command is running; wait for it or press Esc to interrupt")
            );
            assert_eq!(app.input.text(), text);
        }
        assert_eq!(press(&mut app, KeyCode::Up), Action::None);
    }

    #[test]
    fn up_takes_back_queued_messages() {
        let mut app = app();
        app.running = true;
        app.session.queued = vec!["one".into()];
        assert_eq!(press(&mut app, KeyCode::Up), Action::EditQueued);
        app.restore_to_input("one\n\ntwo");
        assert_eq!(app.input.text(), "one\n\ntwo");
        type_text(&mut app, "!");
        app.restore_to_input("back");
        assert_eq!(app.input.text(), "back\n\none\n\ntwo!");
    }

    #[test]
    fn a_bang_input_runs_a_shell_command() {
        let mut app = app();
        type_text(&mut app, "!");
        assert!(app.shell_mode());
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(app.input.text(), "!");
        type_text(&mut app, "  echo hi ");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Shell("echo hi".into())
        );
        assert!(app.input.is_empty());
        assert!(!app.shell_mode());
    }

    #[test]
    fn up_and_down_walk_the_history_on_the_edge_lines_only() {
        let mut app = app();
        app.history.push("first");
        app.history.push("second\nline");
        type_text(&mut app, "draft");
        press(&mut app, KeyCode::Up);
        assert_eq!(app.input.text(), "second\nline");
        // On the entry's last line Up moves the cursor, not the history.
        app.input.set_text("second\nline");
        press(&mut app, KeyCode::Up);
        assert_eq!(app.input.text(), "second\nline");
        assert_eq!(app.input.cursor_position().0, 0);
        press(&mut app, KeyCode::Up);
        assert_eq!(app.input.text(), "first");
        press(&mut app, KeyCode::Down);
        assert_eq!(app.input.text(), "second\nline");
        press(&mut app, KeyCode::Down);
        assert_eq!(app.input.text(), "draft");
        press(&mut app, KeyCode::Down);
        assert_eq!(app.input.text(), "draft");
    }

    #[test]
    fn ctrl_d_deletes_with_text_and_quits_only_on_an_empty_idle_input() {
        let mut app = app();
        type_text(&mut app, "abc");
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Left);
        assert_eq!(ctrl(&mut app, 'd'), Action::None);
        assert_eq!(app.input.text(), "ac");
        app.input.take();
        assert_eq!(ctrl(&mut app, 'd'), Action::Quit);
        app.running = true;
        assert_eq!(ctrl(&mut app, 'd'), Action::Quit);
        type_text(&mut app, "abc");
        press(&mut app, KeyCode::Left);
        assert_eq!(ctrl(&mut app, 'd'), Action::None);
        assert_eq!(app.input.text(), "ab");
    }

    #[test]
    fn a_rebound_quit_key_quits_only_on_an_empty_input() {
        let mut app = app();
        app.keymap = Keymap::resolve(
            &[("f2".to_string(), "quit".to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        type_text(&mut app, "abc");
        assert_eq!(press(&mut app, KeyCode::F(2)), Action::None);
        assert_eq!(app.input.text(), "abc");
        app.input.take();
        assert_eq!(press(&mut app, KeyCode::F(2)), Action::Quit);
        app.running = true;
        assert_eq!(press(&mut app, KeyCode::F(2)), Action::Quit);
        type_text(&mut app, "abc");
        assert_eq!(press(&mut app, KeyCode::F(2)), Action::None);
        assert_eq!(app.input.text(), "abc");
    }

    #[test]
    fn an_explicit_ctrl_p_binding_wins_over_the_up_alias() {
        let mut app = app();
        app.keymap = Keymap::resolve(
            &[("ctrl+p".to_string(), "submit".to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        type_text(&mut app, "hi");
        assert_eq!(ctrl(&mut app, 'p'), Action::Submit("hi".into(), Vec::new()));
        // Unbound, Ctrl+P keeps its Up alias.
        let mut plain = self::app();
        plain.history.push("older");
        type_text(&mut plain, "draft");
        ctrl(&mut plain, 'p');
        assert_eq!(plain.input.text(), "older");
    }

    #[test]
    fn ctrl_p_and_ctrl_n_walk_the_history_like_up_and_down() {
        let mut app = app();
        app.history.push("first");
        app.history.push("second");
        type_text(&mut app, "draft");
        ctrl(&mut app, 'p');
        assert_eq!(app.input.text(), "second");
        ctrl(&mut app, 'p');
        assert_eq!(app.input.text(), "first");
        ctrl(&mut app, 'n');
        assert_eq!(app.input.text(), "second");
        ctrl(&mut app, 'n');
        assert_eq!(app.input.text(), "draft");
    }

    #[test]
    fn ctrl_n_and_ctrl_p_move_the_focused_agent_list_selection() {
        let mut app = with_agent_list();
        press(&mut app, KeyCode::Down);
        assert!(app.agent_list.focused);
        ctrl(&mut app, 'n');
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(app.viewing.as_deref(), Some("agent-1"));
        press(&mut app, KeyCode::Down);
        ctrl(&mut app, 'n');
        ctrl(&mut app, 'p');
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.viewing, None);
    }

    #[test]
    fn ctrl_l_reprints_the_screen() {
        let mut app = app();
        app.reprint = false;
        assert_eq!(ctrl(&mut app, 'l'), Action::None);
        assert!(app.reprint);
    }

    #[test]
    fn ctrl_left_moves_the_message_box_cursor_by_word() {
        let mut app = app();
        type_text(&mut app, "one two three");
        app.handle_input(key(KeyCode::Left, KeyModifiers::CONTROL));
        app.handle_input(key(KeyCode::Left, KeyModifiers::CONTROL));
        assert_eq!(app.input.cursor(), 4);
    }

    #[test]
    fn editing_a_recalled_entry_stops_the_walk() {
        let mut app = app();
        app.history.push("one");
        app.history.push("two");
        press(&mut app, KeyCode::Up);
        type_text(&mut app, "!");
        press(&mut app, KeyCode::Down);
        assert_eq!(app.input.text(), "two!");
    }

    #[test]
    fn ctrl_r_searches_and_enter_fills_without_sending() {
        let mut app = app();
        for entry in ["fix parser", "run tests", "parser docs"] {
            app.history.push(entry);
        }
        type_text(&mut app, "keep");
        ctrl(&mut app, 'r');
        assert!(app.search.is_some());
        type_text(&mut app, "pars");
        assert_eq!(app.search_match(), Some("parser docs"));
        ctrl(&mut app, 'r');
        assert_eq!(app.search_match(), Some("fix parser"));
        ctrl(&mut app, 'r');
        assert_eq!(app.search_match(), Some("fix parser"));
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert!(app.search.is_none());
        assert_eq!(app.input.text(), "fix parser");

        ctrl(&mut app, 'r');
        type_text(&mut app, "tests");
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert!(app.search.is_none());
        assert_eq!(app.input.text(), "fix parser");

        ctrl(&mut app, 'r');
        type_text(&mut app, "zzz");
        assert_eq!(app.search_match(), None);
        app.handle_input(Input::Paste("tests".into()));
        assert_eq!(app.search.as_ref().unwrap().query, "zzztests");
        assert_eq!(ctrl(&mut app, 'c'), Action::None);
        assert!(app.search.is_none());
    }

    fn app_with_files() -> App {
        let mut app = app();
        app.primary_root = PathBuf::from("/w");
        app.set_files(Arc::new(vec![
            "/w/src/main.rs".to_string(),
            "/w/src/manual.md".to_string(),
            "/w/README.md".to_string(),
        ]));
        app
    }

    #[test]
    fn a_completion_list_inserts_the_selected_path() {
        let mut app = app_with_files();
        type_text(&mut app, "read @ma");
        let list = app.slash.completion.as_ref().expect("a list");
        assert_eq!(
            list.matches,
            vec![
                complete::Candidate::File("src/main.rs".into()),
                complete::Candidate::File("src/manual.md".into()),
            ]
        );
        press(&mut app, KeyCode::Down);
        assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
        assert_eq!(app.input.text(), "read @src/manual.md ");
        assert!(app.slash.completion.is_none());

        app.input.take();
        type_text(&mut app, "@read");
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(app.input.text(), "@README.md ");
    }

    #[test]
    fn a_resource_completes_like_a_file_and_inserts_the_uri() {
        let mut app = app_with_files();
        app.set_mentions(Arc::new(vec![
            fontaine_sdk::core::agent::McpResourceSummary {
                server: "repo".to_string(),
                uri: "repo://info".to_string(),
                name: "repo_info".to_string(),
                description: Some("Repository information".to_string()),
            },
        ]));
        type_text(&mut app, "read @repo");
        let list = app.slash.completion.as_ref().expect("a list");
        assert_eq!(
            list.matches,
            vec![complete::Candidate::Resource {
                server: "repo".to_string(),
                uri: "repo://info".to_string(),
                name: "repo_info".to_string(),
                description: Some("Repository information".to_string()),
            }],
            "the file index holds nothing matching; the resource does"
        );
        assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
        assert_eq!(app.input.text(), "read @repo://info ");

        // A refresh that changes the resources re-ranks the open list.
        app.input.take();
        app.set_mentions(Arc::new(vec![
            fontaine_sdk::core::agent::McpResourceSummary {
                server: "repo".to_string(),
                uri: "repo://new".to_string(),
                name: String::new(),
                description: None,
            },
        ]));
        type_text(&mut app, "@new");
        let list = app.slash.completion.as_ref().expect("the refreshed list");
        assert_eq!(list.matches.len(), 1, "{list:?}");
        assert_eq!(list.matches[0].insertion(), "repo://new");
    }

    #[test]
    fn a_resource_mention_two_servers_share_carries_the_selected_server() {
        let mut app = app_with_files();
        let mention = |server: &str, uri: &str| fontaine_sdk::core::agent::McpResourceSummary {
            server: server.to_string(),
            uri: uri.to_string(),
            name: String::new(),
            description: None,
        };
        app.set_mentions(Arc::new(vec![
            mention("alpha", "shared://doc"),
            mention("beta", "shared://doc"),
            mention("alpha", "only://here"),
        ]));
        type_text(&mut app, "@shared");
        press(&mut app, KeyCode::Down);
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(
            app.input.text(),
            "@shared://doc@beta ",
            "an ambiguous uri must name the selected server so the reader can resolve it"
        );

        // A uri only one server lists stays the plain `@<uri>`.
        app.input.take();
        type_text(&mut app, "@only");
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(app.input.text(), "@only://here ");
    }

    #[test]
    fn esc_closes_the_list_without_interrupting_until_the_token_changes() {
        let mut app = app_with_files();
        app.running = true;
        type_text(&mut app, "@ma");
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert!(app.slash.completion.is_none());
        assert_eq!(app.input.text(), "@ma");
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
        type_text(&mut app, "i");
        assert!(app.slash.completion.is_some());
    }

    #[test]
    fn a_paste_edits_the_input_and_refreshes_the_list() {
        let mut app = app_with_files();
        app.handle_input(Input::Paste("see @READ".into()));
        assert_eq!(app.input.text(), "see @READ");
        assert!(app.slash.completion.is_some());
    }

    #[test]
    fn ctrl_v_asks_for_a_clipboard_attach() {
        let mut app = app();
        assert_eq!(
            app.handle_input(Input::Key(KeyEvent::new(
                KeyCode::Char('v'),
                KeyModifiers::CONTROL,
            ))),
            Action::AttachClipboard
        );
        // A terminal that swallows Ctrl+V delivers its paste through the bracketed path.
        app.handle_input(Input::Paste("typed text".into()));
        assert_eq!(app.input.text(), "typed text");
    }

    #[test]
    fn a_multi_line_paste_is_inserted_and_does_not_submit() {
        let mut app = app();
        let action = app.handle_input(Input::Paste("a\nb".into()));
        assert_eq!(action, Action::None);
        assert_eq!(app.input.text(), "a\nb");
        assert!(app.history.is_empty());
    }

    #[test]
    fn a_dropped_pdf_pastes_as_an_attachment_and_other_paths_stay_text() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("notes.pdf");
        std::fs::write(&pdf, b"%PDF-1.7\nbody").unwrap();
        let text = dir.path().join("plain.txt");
        std::fs::write(&text, b"hello").unwrap();

        let mut app = app();
        app.handle_input(Input::Paste(pdf.to_string_lossy().into_owned()));
        assert_eq!(app.input.text(), "");
        assert_eq!(app.input.attachments().len(), 1);
        let pending = &app.input.attachments()[0];
        assert_eq!(pending.label, "notes.pdf");
        assert!(matches!(pending.media, PendingMedia::Pdf));

        app.handle_input(Input::Paste(text.to_string_lossy().into_owned()));
        assert_eq!(app.input.text(), text.to_string_lossy());
        assert_eq!(app.input.attachments().len(), 1);
    }

    #[test]
    fn a_dropped_non_regular_path_stays_text() {
        let dir = tempfile::tempdir().unwrap();
        let not_a_file = dir.path().join("dir");
        std::fs::create_dir(&not_a_file).unwrap();

        let mut app = app();
        app.handle_input(Input::Paste(not_a_file.to_string_lossy().into_owned()));
        assert_eq!(app.input.text(), not_a_file.to_string_lossy());
        assert!(!app.input.has_attachments());
    }

    #[test]
    fn a_dropped_pdf_over_the_cap_is_refused_with_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("big.pdf");
        let mut body = b"%PDF-".to_vec();
        body.resize((MAX_ATTACHMENT_BYTES + 1) as usize, b'x');
        std::fs::write(&pdf, body).unwrap();

        let mut app = app();
        app.handle_input(Input::Paste(pdf.to_string_lossy().into_owned()));
        assert!(!app.input.has_attachments());
        assert!(
            app.attach_notice
                .as_deref()
                .is_some_and(|why| why.contains("capped at 5.0 MB")),
            "{:?}",
            app.attach_notice
        );
    }

    #[test]
    fn enter_carries_the_chips_and_mid_turn_sending_refuses() {
        let mut idle = app();
        idle.input.attach(crate::input::PendingAttachment {
            label: "shot.png".into(),
            path: std::path::PathBuf::from("/scratch/shot.png"),
            media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
            size: 1024,
        });
        type_text(&mut idle, "look at this");
        let action = press(&mut idle, KeyCode::Enter);
        let Action::Submit(text, attachments) = action else {
            panic!("a submit, got {action:?}");
        };
        assert_eq!(text, "look at this");
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].label, "shot.png");
        assert!(!idle.input.has_attachments());

        // Mid-turn, a message with attachments is not queued: the chips stay.
        let mut mid = app();
        mid.running = true;
        mid.input.attach(crate::input::PendingAttachment {
            label: "shot.png".into(),
            path: std::path::PathBuf::from("/scratch/shot.png"),
            media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
            size: 1024,
        });
        type_text(&mut mid, "later");
        assert_eq!(press(&mut mid, KeyCode::Enter), Action::None);
        assert!(mid.input.has_attachments());
        assert!(
            mid.refusal
                .as_deref()
                .is_some_and(|why| why.contains("mid-turn")),
            "{:?}",
            mid.refusal
        );
    }

    #[test]
    fn enter_with_only_chips_submits_an_empty_prompt() {
        let mut only = app();
        only.input.attach(crate::input::PendingAttachment {
            label: "shot.png".into(),
            path: std::path::PathBuf::from("/scratch/shot.png"),
            media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
            size: 1024,
        });
        let action = press(&mut only, KeyCode::Enter);
        let Action::Submit(text, attachments) = action else {
            panic!("a submit, got {action:?}");
        };
        assert_eq!(text, "");
        assert_eq!(attachments.len(), 1);
        assert!(!only.input.has_attachments());

        // No text and no chips is still a no-op.
        let mut bare = app();
        assert_eq!(press(&mut bare, KeyCode::Enter), Action::None);
    }

    #[test]
    fn chips_are_refused_in_an_agents_view() {
        let mut app = viewing_app();
        app.input.attach(crate::input::PendingAttachment {
            label: "shot.png".into(),
            path: std::path::PathBuf::from("/scratch/shot.png"),
            media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
            size: 1024,
        });
        type_text(&mut app, "look");
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert!(app.input.has_attachments());
        assert!(
            app.shown()
                .entries
                .iter()
                .any(|e| matches!(e, crate::transcript::Entry::Notice { headline, .. } if headline.contains("main conversation")))
        );
    }

    fn unavailable() -> UnavailablePrompt {
        let (reply, _choice) = oneshot::channel();
        let info = fontaine_sdk::core::permissions::GuardianUnavailable {
            model: "a/b".into(),
            reason: "no key".into(),
            tool: "shell".into(),
        };
        UnavailablePrompt::new(info, Vec::new(), reply)
    }

    #[test]
    fn an_open_prompt_keeps_its_keys_from_the_completion_list() {
        for open in ["approval", "denied", "unavailable", "question"] {
            let mut app = app_with_files();
            type_text(&mut app, "@ma");
            assert!(app.slash.completion.is_some());
            match open {
                "approval" => app.approval = Some(approval()),
                "denied" => app.denied = Some(DeniedList::new(Vec::new())),
                "question" => {
                    app.begin_question("root".into(), vec![ask(false)], oneshot::channel().0);
                }
                _ => app.dialogs.begin(Dialog::Unavailable(unavailable())),
            }
            for code in [
                KeyCode::Down,
                KeyCode::Tab,
                KeyCode::Enter,
                KeyCode::Char('y'),
            ] {
                let action = press(&mut app, code);
                assert!(matches!(action, Action::None), "{open}: {action:?}");
                assert_eq!(app.input.text(), "@ma", "{open}");
                assert_eq!(app.slash.completion.as_ref().unwrap().selected, 0, "{open}");
            }
        }
    }

    fn usage_pause_prompt() -> (UsagePausePrompt, oneshot::Receiver<PauseChoice>) {
        let (reply, choice) = oneshot::channel();
        let info = fontaine_sdk::core::usage_pause::PauseInfo::new(
            fontaine_sdk::core::quota::UsageRole::Main,
            "work",
            None,
        );
        (UsagePausePrompt::new(info, Vec::new(), reply), choice)
    }

    #[test]
    fn an_open_usage_pause_prompt_owns_the_keys_so_typing_never_reaches_the_message_box() {
        let mut app = app();
        let (prompt, _choice) = usage_pause_prompt();
        app.dialogs.begin(Dialog::UsagePause(prompt));
        app.session.usage_pause_text =
            Some("paused — work usage window spent, reset time unknown".into());
        let overlay = crate::view::overlay(&app, 80, 24, false);
        assert_eq!(overlay.title, "usage paused");
        assert!(overlay.needs_answer());
        type_text(&mut app, "rcs");
        assert!(app.input.is_empty());
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(
            app.pending_prompt().map(|(kind, _)| kind),
            Some(PromptKind::UsagePause)
        );
        app.finish_usage_pause(PauseChoice::Resume);
        assert!(!app.dialogs.is_open(DialogKind::UsagePause));
    }

    #[test]
    fn a_pause_that_ends_on_its_own_closes_its_prompt() {
        let mut app = app();
        let (prompt, choice) = usage_pause_prompt();
        app.dialogs.begin(Dialog::UsagePause(prompt));
        app.prune_closed();
        assert!(app.dialogs.is_open(DialogKind::UsagePause));
        drop(choice);
        app.prune_closed();
        assert!(!app.dialogs.is_open(DialogKind::UsagePause));
    }

    #[test]
    fn afk_leaves_the_pause_to_run_to_its_deadline() {
        let mut app = app();
        let (prompt, mut choice) = usage_pause_prompt();
        app.dialogs.begin(Dialog::UsagePause(prompt));
        assert_eq!(app.answer_for_afk(), 1);
        assert_eq!(choice.try_recv(), Ok(PauseChoice::Wait));
    }

    #[test]
    fn an_open_approval_keeps_its_keys_from_the_search() {
        let mut app = app();
        app.history.push("earlier");
        ctrl(&mut app, 'r');
        app.approval = Some(approval());
        let before = app.approval.as_ref().unwrap().selected();
        press(&mut app, KeyCode::Down);
        type_text(&mut app, "x");
        assert_ne!(app.approval.as_ref().unwrap().selected(), before);
        assert_eq!(app.search.as_ref().unwrap().query, "");
        assert!(app.input.is_empty());
    }

    #[test]
    fn esc_with_the_denied_list_open_closes_it_and_leaves_the_completion() {
        let mut app = app_with_files();
        app.running = true;
        type_text(&mut app, "@ma");
        app.denied = Some(DeniedList::new(Vec::new()));
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert!(app.denied.is_none());
        assert!(app.slash.completion.is_some());
    }

    #[test]
    fn esc_with_an_approval_open_while_running_interrupts() {
        let mut app = app();
        app.running = true;
        app.approval = Some(approval());
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
    }

    fn menu_names(app: &App) -> Vec<String> {
        app.slash_menu()
            .map(|m| m.matches.iter().map(|e| e.name.clone()).collect())
            .unwrap_or_default()
    }

    fn selected_name(app: &App) -> String {
        let menu = app.slash_menu().expect("menu is open");
        menu.matches[menu.selected].name.clone()
    }

    #[test]
    fn the_slash_menu_opens_for_a_name_being_typed() {
        let mut app = app();
        assert!(app.slash_menu().is_none());
        type_text(&mut app, "/");
        assert!(app.slash_menu().is_some());
        type_text(&mut app, "model");
        assert_eq!(menu_names(&app), ["model", "guardian-model"]);
        type_text(&mut app, " x");
        assert!(app.slash_menu().is_none());
        app.input.set_text("/zzz");
        assert!(app.slash_menu().is_none());
    }

    fn with_zork(app: &mut App) {
        for name in ["zork-alpha", "zork-alphabet", "zork-beta"] {
            app.slash.menu.push(MenuEntry {
                name: name.into(),
                hint: None,
                description: "d".into(),
                aliases: Vec::new(),
            });
        }
    }

    #[test]
    fn the_menu_opens_for_a_slash_token_after_whitespace() {
        let mut app = app();
        type_text(&mut app, "hello /model");
        assert_eq!(menu_names(&app), ["model", "guardian-model"]);
        assert!(!app.slash_menu().unwrap().bare);
        app.input.set_text("a/model");
        assert!(app.slash_menu().is_none());
        app.input.set_text("hello /model x");
        assert!(app.slash_menu().is_none());
        app.input.set_text("a\n/add");
        assert!(app.slash_menu().is_some());
    }

    #[test]
    fn the_menu_stays_shut_in_shell_mode() {
        let mut app = app();
        type_text(&mut app, "!ls /u");
        assert!(app.slash_menu().is_none());
        app.input.set_text("!cd /p");
        assert!(app.slash_menu().is_none());
    }

    #[test]
    fn inline_tab_replaces_only_the_token() {
        let mut app = app();
        type_text(&mut app, "please run /add");
        assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
        assert_eq!(app.input.text(), "please run /add-dir ");
        assert!(app.slash_menu().is_none());

        app.input.set_text("run /cle now");
        for _ in 0.." now".len() {
            press(&mut app, KeyCode::Left);
        }
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "run /clear now");
        assert!(app.slash_menu().is_some());
    }

    #[test]
    fn tab_extends_to_the_common_prefix_before_accepting() {
        let mut app = app();
        with_zork(&mut app);
        type_text(&mut app, "/zork-al");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/zork-alpha");
        assert_eq!(menu_names(&app), ["zork-alpha", "zork-alphabet"]);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/zork-alpha");
        assert_eq!(selected_name(&app), "zork-alpha");

        app.input.set_text("/zork-");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/zork-alpha");

        app.input.set_text("go /zork-al");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "go /zork-alpha");
    }

    #[test]
    fn tab_through_a_contains_match_does_not_narrow() {
        let mut app = app();
        type_text(&mut app, "/mod");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/model ");
    }

    #[test]
    fn inline_enter_submits_the_text_as_typed() {
        let mut app = app();
        type_text(&mut app, "go /mod");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Submit("go /mod".into(), Vec::new())
        );
    }

    #[test]
    fn the_selection_is_keyed_on_the_token() {
        let mut app = app();
        type_text(&mut app, "/model /model");
        press(&mut app, KeyCode::Down);
        assert_eq!(selected_name(&app), "guardian-model");
        for _ in 0..7 {
            press(&mut app, KeyCode::Left);
        }
        assert_eq!(selected_name(&app), "model");
    }

    #[test]
    fn esc_dismisses_an_inline_menu_until_the_text_changes() {
        let mut app = app();
        type_text(&mut app, "go /mod");
        press(&mut app, KeyCode::Esc);
        assert!(app.slash_menu().is_none());
        type_text(&mut app, "e");
        assert!(app.slash_menu().is_some());
    }

    #[test]
    fn up_and_down_move_the_selection_and_clamp() {
        let mut app = app();
        type_text(&mut app, "/model");
        assert_eq!(selected_name(&app), "model");
        press(&mut app, KeyCode::Up);
        assert_eq!(selected_name(&app), "model");
        press(&mut app, KeyCode::Down);
        assert_eq!(selected_name(&app), "guardian-model");
        press(&mut app, KeyCode::Down);
        assert_eq!(selected_name(&app), "guardian-model");
        // Typing another character starts over at the top.
        press(&mut app, KeyCode::Backspace);
        assert_eq!(selected_name(&app), "model");
    }

    #[test]
    fn completion_list_down_clamps_at_the_last_match() {
        let mut app = app_with_many_files();
        type_text(&mut app, "@f");
        let list = app.slash.completion.as_ref().expect("completion is open");
        let total = list.matches.len();
        assert!(total > 8, "need more than 8 matches, got {total}");
        // Press Down more times than there are entries.
        for _ in 0..total + 5 {
            press(&mut app, KeyCode::Down);
        }
        assert_eq!(
            app.slash.completion.as_ref().unwrap().selected,
            total - 1,
            "selected must clamp at the last match"
        );
    }

    fn app_with_many_files() -> App {
        let mut app = app();
        app.primary_root = PathBuf::from("/w");
        let files: Vec<String> = (0..20).map(|i| format!("/w/file{i:02}.rs")).collect();
        app.set_files(Arc::new(files));
        app
    }

    #[test]
    fn tab_narrows_to_the_common_prefix_before_accepting() {
        let mut app = app_with_files();
        type_text(&mut app, "@src/m");
        assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
        assert_eq!(app.input.text(), "@src/ma");
        assert_eq!(
            app.slash.completion.as_ref().unwrap().mention.query,
            "src/ma"
        );
        assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
        assert_eq!(app.input.text(), "@src/main.rs ");
        assert!(app.slash.completion.is_none());
    }

    #[test]
    fn tab_narrowing_treats_backslash_as_a_separator() {
        let mut app = app();
        app.primary_root = PathBuf::from("/w");
        app.set_files(Arc::new(vec![
            "/w/src\\main.rs".to_string(),
            "/w/src\\manual.md".to_string(),
        ]));
        type_text(&mut app, "@src/m");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "@src\\ma");
    }

    fn app_with_directories() -> App {
        let mut app = app();
        app.primary_root = PathBuf::from("/w");
        app.set_files(Arc::new(vec![
            "/w/tasks/".to_string(),
            "/w/tasks/plan.md".to_string(),
            "/w/rust/core/src/tasks.rs".to_string(),
        ]));
        app
    }

    #[test]
    fn tab_on_a_directory_inserts_it_without_a_space_and_lists_its_children() {
        let mut app = app_with_directories();
        type_text(&mut app, "@task");
        assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
        assert_eq!(app.input.text(), "@tasks/");
        let list = app
            .slash
            .completion
            .as_ref()
            .expect("the children are listed");
        assert_eq!(
            list.matches,
            vec![complete::Candidate::File("tasks/plan.md".into())]
        );
    }

    #[test]
    fn a_child_file_completes_into_a_message_that_submits() {
        let mut app = app_with_directories();
        type_text(&mut app, "@task");
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "@tasks/plan.md ");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Submit("@tasks/plan.md".into(), Vec::new())
        );
    }

    #[test]
    fn tab_completes_with_a_space_only_when_there_is_an_argument() {
        let mut app = app();
        type_text(&mut app, "/add");
        assert_eq!(press(&mut app, KeyCode::Tab), Action::None);
        assert_eq!(app.input.text(), "/add-dir ");
        assert!(app.slash_menu().is_none());

        app.input.take();
        type_text(&mut app, "/cle");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/clear");
        assert!(app.slash_menu().is_some());
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/clear");
    }

    #[test]
    fn tab_on_an_alias_match_substitutes_the_canonical_name() {
        let mut app = app();
        type_text(&mut app, "/reset");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input.text(), "/clear");
    }

    #[test]
    fn enter_runs_a_command_without_a_required_argument_and_completes_one_with() {
        let mut app = app();
        type_text(&mut app, "/rese");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Submit("/clear".into(), Vec::new())
        );
        assert!(app.input.is_empty());

        type_text(&mut app, "/permissions");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Submit("/permissions".into(), Vec::new())
        );

        type_text(&mut app, "/add");
        assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        assert_eq!(app.input.text(), "/add-dir ");
    }

    #[test]
    fn esc_dismisses_the_menu_until_the_text_changes_and_does_not_interrupt() {
        let mut app = app();
        app.running = true;
        type_text(&mut app, "/mod");
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert!(app.slash_menu().is_none());
        type_text(&mut app, "e");
        assert!(app.slash_menu().is_some());
        // With the menu closed, the next Esc interrupts the turn.
        press(&mut app, KeyCode::Esc);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
    }

    #[test]
    fn a_paste_clears_the_menu_dismissal() {
        let mut app = app();
        type_text(&mut app, "/mod");
        press(&mut app, KeyCode::Esc);
        app.handle_input(Input::Paste("e".into()));
        press(&mut app, KeyCode::Backspace);
        assert!(app.slash_menu().is_some());
    }

    #[test]
    fn a_dismissed_menu_reopens_for_the_same_text_in_a_later_message() {
        let mut app = app();
        type_text(&mut app, "/");
        press(&mut app, KeyCode::Esc);
        assert!(app.slash_menu().is_none());
        press(&mut app, KeyCode::Backspace);
        type_text(&mut app, "/");
        assert!(app.slash_menu().is_some());
    }

    #[test]
    fn the_menu_selection_does_not_return_with_the_same_typed_name() {
        let mut app = app();
        type_text(&mut app, "/mod");
        press(&mut app, KeyCode::Down);
        let moved = selected_name(&app);
        press(&mut app, KeyCode::Char('e'));
        press(&mut app, KeyCode::Backspace);
        assert_ne!(selected_name(&app), moved);
    }

    fn some_todos() -> Vec<fontaine_sdk::tools::todo::TodoItem> {
        vec![fontaine_sdk::tools::todo::TodoItem {
            content: "write".into(),
            status: fontaine_sdk::tools::todo::TodoStatus::Pending,
        }]
    }

    #[test]
    fn ctrl_t_toggles_the_task_list_unless_the_agents_panel_has_the_keys() {
        let mut app = app();
        app.todos.set_items(some_todos());
        assert_eq!(ctrl(&mut app, 't'), Action::None);
        assert!(app.todos.expanded);
        app.agents = Some(AgentsPanel::new());
        ctrl(&mut app, 't');
        assert!(app.todos.expanded);
        app.agents = None;
        ctrl(&mut app, 't');
        assert!(!app.todos.expanded);
    }

    #[test]
    fn ctrl_t_toggles_the_task_list_while_the_agent_list_is_focused() {
        let mut app = app();
        app.todos.set_items(some_todos());
        app.agent_list.focused = true;
        ctrl(&mut app, 't');
        assert!(app.todos.expanded);
    }

    #[test]
    fn the_agents_panel_has_no_default_key() {
        let mut unbound = app();
        ctrl(&mut unbound, 't');
        assert!(unbound.agents.is_none());
        let mut bound = app();
        bound.keymap = Keymap::resolve(
            &[("f2".to_string(), "agents_panel".to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        press(&mut bound, KeyCode::F(2));
        assert!(bound.agents.is_some());
    }

    #[test]
    fn the_todos_key_says_so_when_there_are_no_tasks() {
        let mut app = app();
        ctrl(&mut app, 't');
        assert!(app.todos.expanded);
        assert_eq!(last_notice(&app), Some("no tasks"));
    }

    #[test]
    fn the_no_tasks_notice_goes_to_the_viewed_agents_transcript() {
        let mut app = app();
        app.view(Some("a1".into()));
        ctrl(&mut app, 't');
        assert!(app.transcript.entries.is_empty());
        assert!(matches!(
            app.shown().entries.last(),
            Some(crate::transcript::Entry::Notice { headline, .. }) if headline == "no tasks"
        ));
    }

    #[test]
    fn ctrl_o_opens_and_closes_the_transcript_view() {
        let mut app = app();
        assert_eq!(ctrl(&mut app, 'o'), Action::None);
        assert!(app.transcript_view.is_some());
        assert!(app.covered());
        ctrl(&mut app, 'o');
        assert!(app.transcript_view.is_none());
        for closing in [KeyCode::Esc, KeyCode::Char('q')] {
            ctrl(&mut app, 'o');
            assert_eq!(press(&mut app, closing), Action::None);
            assert!(app.transcript_view.is_none(), "{closing:?}");
        }
    }

    #[test]
    fn ctrl_c_closes_the_transcript_view_without_interrupting_or_quitting() {
        let mut app = app();
        app.running = true;
        ctrl(&mut app, 'o');
        assert_eq!(ctrl(&mut app, 'c'), Action::None);
        assert!(app.transcript_view.is_none());
        assert_eq!(ctrl(&mut app, 'c'), Action::Interrupt);
    }

    #[test]
    fn ctrl_c_leaves_an_overlay_above_the_transcript_view_to_its_own_path() {
        let mut app = app();
        app.running = true;
        ctrl(&mut app, 'o');
        app.dialogs.begin(Dialog::Unavailable(unavailable()));
        assert_eq!(ctrl(&mut app, 'c'), Action::Interrupt);
        assert!(app.transcript_view.is_some());
    }

    #[test]
    fn the_transcript_view_ignores_typing_and_the_other_global_keys() {
        let mut app = app();
        ctrl(&mut app, 'o');
        type_text(&mut app, "hello");
        assert_eq!(app.input.text(), "");
        let panels_before = app.agents.is_none();
        ctrl(&mut app, 't');
        ctrl(&mut app, 'v');
        ctrl(&mut app, 'l');
        ctrl(&mut app, 't');
        assert!(panels_before && app.agents.is_none());
        assert!(!app.todos.expanded);
        assert!(!app.reprint);
        assert!(app.transcript_view.is_some());
        app.handle_input(Input::Paste("pasted".into()));
        assert_eq!(app.input.text(), "");
    }

    #[test]
    fn the_transcript_key_is_ignored_while_the_agents_panel_has_the_keys() {
        let mut app = app();
        app.agents = Some(AgentsPanel::new());
        ctrl(&mut app, 'o');
        assert!(app.transcript_view.is_none());
    }

    #[test]
    fn the_transcript_key_does_not_open_a_view_under_an_approval() {
        let mut app = app();
        app.approval = Some(approval());
        ctrl(&mut app, 'o');
        assert!(app.transcript_view.is_none());
    }

    #[test]
    fn an_approval_takes_precedence_and_the_view_is_still_open_after_it_closes() {
        let mut app = app();
        ctrl(&mut app, 'o');
        app.approval = Some(approval());
        assert_eq!(crate::view::overlay(&app, 60, 30, false).title, "approval");
        ctrl(&mut app, 'o');
        assert!(app.transcript_view.is_some());
        // The view does not take Esc while the approval is up.
        press(&mut app, KeyCode::Esc);
        assert!(app.transcript_view.is_some());
        app.approval = None;
        assert_eq!(
            crate::view::overlay(&app, 60, 30, false).title,
            "transcript"
        );
    }

    #[test]
    fn the_transcript_key_prints_in_linear_mode_and_opens_nothing() {
        let mut app = app();
        app.linear = true;
        ctrl(&mut app, 'o');
        assert!(app.transcript_view.is_none());
        assert!(app.transcript_print);
    }

    #[test]
    fn a_rebound_transcript_key_closes_the_view() {
        let mut app = app();
        app.keymap = Keymap::resolve(
            &[("f4".to_string(), "transcript".to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        press(&mut app, KeyCode::F(4));
        assert!(app.transcript_view.is_some());
        press(&mut app, KeyCode::F(4));
        assert!(app.transcript_view.is_none());
    }

    fn alt(app: &mut App, code: KeyCode) -> Action {
        app.handle_input(key(code, KeyModifiers::ALT))
    }

    fn with_a_call(app: &mut App) {
        app.transcript.on_event(SessionEvent::ToolCall {
            id: "a".into(),
            tool: "shell".into(),
            args: serde_json::json!({ "command": "go" }),
        });
        app.transcript.on_event(SessionEvent::ToolResult {
            id: "a".into(),
            tool: "shell".into(),
            success: true,
            text: "out".into(),
        });
    }

    #[test]
    fn alt_pageup_opens_a_view_focused_on_the_latest_card() {
        let mut app = app();
        with_a_call(&mut app);
        assert_eq!(alt(&mut app, KeyCode::PageUp), Action::None);
        assert!(app.transcript_view.is_some());
        // Alt+PgUp inside the view moves focus rather than closing or opening another view.
        alt(&mut app, KeyCode::PageUp);
        assert!(app.transcript_view.is_some());
    }

    #[test]
    fn alt_pageup_with_no_card_says_so_until_the_next_input() {
        let mut app = app();
        alt(&mut app, KeyCode::PageUp);
        assert!(app.transcript_view.is_none());
        assert_eq!(
            app.attach_notice.as_deref(),
            Some("no tool call or reasoning yet")
        );
        app.running = true;
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(app.attach_notice, None);
    }

    #[test]
    fn alt_pageup_with_no_card_is_a_transcript_notice_in_linear_mode() {
        let mut app = app();
        app.linear = true;
        alt(&mut app, KeyCode::PageUp);
        assert_eq!(app.attach_notice, None);
        assert!(matches!(
            app.transcript.entries.last(),
            Some(crate::transcript::Entry::Notice { headline, .. })
                if headline == "no tool call or reasoning yet"
        ));
    }

    #[test]
    fn alt_pageup_in_linear_mode_prints_the_card_and_opens_no_view() {
        let mut app = app();
        app.linear = true;
        with_a_call(&mut app);
        alt(&mut app, KeyCode::PageUp);
        assert!(app.transcript_view.is_none());
        assert!(app.card_print);
    }

    #[test]
    fn pageup_opens_a_view_one_page_up_and_the_card_keys_ignore_an_approval() {
        let mut app = app();
        press(&mut app, KeyCode::PageUp);
        assert!(app.transcript_view.is_some());
        let mut app = App::new(PermissionMode::Manual, "m".into());
        app.approval = Some(approval());
        with_a_call(&mut app);
        press(&mut app, KeyCode::PageUp);
        alt(&mut app, KeyCode::PageUp);
        assert!(app.transcript_view.is_none());
        assert_eq!(app.attach_notice, None);
    }

    #[test]
    fn rebinding_card_previous_moves_the_behavior() {
        let mut app = app();
        with_a_call(&mut app);
        app.keymap = Keymap::resolve(
            &[("f6".to_string(), "card_previous".to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        press(&mut app, KeyCode::F(6));
        assert!(app.transcript_view.is_some());
    }

    fn job_output_call(app: &mut App, call: &str) -> Entry {
        app.transcript.on_event(SessionEvent::ToolCall {
            id: "j".into(),
            tool: "job_output".into(),
            args: serde_json::json!({ "id": call }),
        });
        app.transcript.entries.last().cloned().expect("the call")
    }

    fn agent_says(app: &mut App, id: &str, lines: usize) {
        for i in 0..lines {
            app.view_of(id.into())
                .transcript
                .notice(format!("said {i}"));
        }
    }

    fn texts(lines: &[Line<'static>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn a_pending_job_output_tails_its_agent_by_id_and_by_name() {
        let mut app = app();
        agent_says(&mut app, "agent-7", 12);
        let by_id = job_output_call(&mut app, "agent-7");
        let rows = texts(&app.live_tail(&by_id, 40).expect("a tail"));
        assert_eq!(rows.len(), crate::transcript::REASONING_ROWS);
        assert_eq!(rows[0], "  ┊ · said 7");
        assert_eq!(rows[4], "  ┊ · said 11");

        app.agent_summaries = vec![crate::remote::AgentSummary {
            id: Some("agent-7".into()),
            name: "plan-review".into(),
            parent: None,
            agent_type: String::new(),
            model: String::new(),
            status: "running".into(),
            depth: 1,
            spend: String::new(),
            idle: false,
        }];
        let by_name = job_output_call(&mut app, "plan-review");
        assert_eq!(app.live_tail(&by_name, 40).expect("a tail").len(), 5);
        let unknown = job_output_call(&mut app, "nobody");
        assert!(app.live_tail(&unknown, 40).is_none());
    }

    #[test]
    fn a_job_id_a_settled_call_and_a_quiet_agent_get_no_tail() {
        let mut app = app();
        agent_says(&mut app, "job-1", 3);
        let job = job_output_call(&mut app, "job-1");
        assert!(app.live_tail(&job, 40).is_none());
        app.view_of("quiet".into());
        let quiet = job_output_call(&mut app, "quiet");
        assert!(app.live_tail(&quiet, 40).is_none());
        agent_says(&mut app, "quiet", 2);
        let mut settled = job_output_call(&mut app, "quiet");
        if let Entry::Tool { status, .. } = &mut settled {
            *status = ToolStatus::Done;
        }
        assert!(app.live_tail(&settled, 40).is_none());
    }

    #[test]
    fn ctrl_c_closes_the_menu_before_it_quits() {
        let mut app = app();
        type_text(&mut app, "/mod");
        assert_eq!(ctrl(&mut app, 'c'), Action::None);
        assert!(app.slash_menu().is_none());
        assert_eq!(ctrl(&mut app, 'c'), Action::Quit);
    }

    #[test]
    fn the_menu_stays_shut_and_keyless_under_every_panel() {
        let panels: Vec<fn(&mut App)> = vec![
            |a| a.approval = Some(approval()),
            |a| a.agents = Some(AgentsPanel::new()),
            |a| a.accounts = Some(dialog_on_key_screen()),
            |a| {
                a.dialogs
                    .begin(Dialog::Server(crate::server_prompt::new("s", "d")))
            },
            |a| a.denied = Some(DeniedList::new(Vec::new())),
            |a| a.begin_question("root".into(), vec![ask(false)], oneshot::channel().0),
        ];
        for open in panels {
            let mut app = app();
            type_text(&mut app, "/add");
            open(&mut app);
            assert!(app.covered());
            assert!(app.slash_menu().is_none());
            press(&mut app, KeyCode::Tab);
            assert_eq!(app.input.text(), "/add");
        }
    }

    #[test]
    fn the_menu_yields_to_history_search_and_the_file_list() {
        let mut app = app_with_files();
        type_text(&mut app, "/mod");
        ctrl(&mut app, 'r');
        assert!(app.slash_menu().is_none());
        press(&mut app, KeyCode::Esc);
        assert!(app.slash_menu().is_some());

        app.input.set_text("/mod @ma");
        app.refresh_completion();
        assert!(app.slash.completion.is_some());
        assert!(app.slash_menu().is_none());

        let mut app = app_with_files();
        type_text(&mut app, "hi /mod");
        ctrl(&mut app, 'r');
        assert!(app.slash_menu().is_none());
        press(&mut app, KeyCode::Esc);
        assert!(app.slash_menu().is_some());
    }

    #[test]
    fn with_the_menu_closed_the_keys_behave_as_before() {
        let mut app = app();
        app.history.push("older");
        assert_eq!(press(&mut app, KeyCode::Up), Action::None);
        assert_eq!(app.input.text(), "older");
        app.input.take();
        type_text(&mut app, "hello");
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Action::Submit("hello".into(), Vec::new())
        );
    }

    #[test]
    fn recalling_a_slash_entry_does_not_hand_the_next_up_to_the_menu() {
        let mut app = app();
        app.history.push("older");
        app.history.push("/mod");
        press(&mut app, KeyCode::Up);
        assert_eq!(app.input.text(), "/mod");
        assert!(app.slash_menu().is_none());
        press(&mut app, KeyCode::Up);
        assert_eq!(app.input.text(), "older");
    }

    #[test]
    fn two_escapes_at_an_idle_empty_prompt_open_the_rewind_picker() {
        let mut app = app();
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::OpenRewind);
        // The press is spent: a third starts over.
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    }

    #[test]
    fn a_slow_second_escape_or_a_key_between_does_not_open_it() {
        let mut app = app();
        press(&mut app, KeyCode::Esc);
        app.last_esc = Some(std::time::Instant::now() - ESC_DOUBLE_PRESS * 2);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Left);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    }

    #[test]
    fn escapes_other_meanings_win_and_do_not_start_the_double_press() {
        // Typed text: Esc has nothing to cancel, but the prompt is not empty.
        let mut app = app();
        type_text(&mut app, "draft");
        press(&mut app, KeyCode::Esc);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);

        // A running turn: Esc interrupts, twice.
        let mut app = self::app();
        app.running = true;
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);

        // A pending loop wakeup: Esc cancels it even with a suggestion shown.
        let mut app = self::app();
        app.session.wakeup_pending = true;
        app.suggest.suggestion = Some("next".into());
        assert_eq!(press(&mut app, KeyCode::Esc), Action::CancelWakeup);
        assert_eq!(app.suggest.unused_suggestions, 0);
        app.suggest.suggestion = None;
        // The second Esc is a first press.
        let mut app = self::app();
        app.session.wakeup_pending = true;
        assert_eq!(press(&mut app, KeyCode::Esc), Action::CancelWakeup);
        app.session.wakeup_pending = false;
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
        assert_eq!(press(&mut app, KeyCode::Esc), Action::OpenRewind);

        // The slash menu closes on Esc without arming.
        let mut app = self::app();
        type_text(&mut app, "/");
        assert!(app.slash_menu().is_some());
        press(&mut app, KeyCode::Esc);
        assert!(app.slash_menu().is_none());
        app.input.set_text("");
        assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
    }

    #[test]
    fn the_rewind_picker_takes_the_keyboard_and_a_confirmed_rewind_closes_it() {
        use fontaine_sdk::core::checkpoint::{RewindPlan, TurnSummary};
        let mut app = app();
        app.rewind = Some(RewindPicker::new(vec![TurnSummary {
            turn: 1,
            prompt: "first".into(),
            files: 0,
        }]));
        assert!(app.covered());
        type_text(&mut app, "ignored");
        assert!(app.input.is_empty());
        assert_eq!(press(&mut app, KeyCode::Enter), Action::SelectRewind(1));
        app.rewind.as_mut().unwrap().offer(RewindPlan {
            turn: 1,
            prompt: "first".into(),
            conv_n: 0,
            user_messages_before: 0,
            files: Vec::new(),
        });
        press(&mut app, KeyCode::Down);
        let action = press(&mut app, KeyCode::Enter);
        assert!(matches!(
            action,
            Action::Rewind {
                what: RewindWhat::Conversation,
                ..
            }
        ));
        assert!(app.rewind.is_none());
        app.restore_to_input("first");
        assert_eq!(app.input.text(), "first");
    }

    #[test]
    fn an_altgr_character_blurs_the_focused_list_and_is_typed_into_the_prompt() {
        crate::input::with_altgr(true, || {
            let mut app = with_agent_list();
            app.agent_list.focused = true;
            app.handle_input(key(
                KeyCode::Char('@'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ));
            assert!(!app.agent_list.focused);
            assert_eq!(app.input.text(), "@");
        });
    }

    #[test]
    fn a_bound_ctrl_alt_chord_still_fires_with_the_list_focused() {
        crate::input::with_altgr(true, || {
            let mut app = with_agent_list();
            app.keymap = Keymap::resolve(
                &[("ctrl+alt+@".to_string(), "todos".to_string())]
                    .into_iter()
                    .collect(),
            )
            .unwrap();
            app.todos.set_items(some_todos());
            app.agent_list.focused = true;
            app.handle_input(key(
                KeyCode::Char('@'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ));
            assert!(app.todos.expanded);
            assert_eq!(app.input.text(), "");
        });
    }

    #[test]
    fn an_altgr_character_is_typed_into_the_history_search() {
        crate::input::with_altgr(true, || {
            let mut app = app();
            ctrl(&mut app, 'r');
            app.handle_input(key(
                KeyCode::Char('@'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ));
            assert_eq!(app.search.as_ref().map(|s| s.query.as_str()), Some("@"));
        });
    }

    mod ghost {
        use super::*;
        use crate::input::{PendingAttachment, PendingMedia};
        use fontaine_sdk::core::config::EditorMode;

        fn with_history(entries: &[&str]) -> App {
            let mut app = app();
            for entry in entries {
                app.history.push(entry);
            }
            app
        }

        fn suggesting(text: &str) -> App {
            let mut app = app();
            app.set_suggestion(text.into());
            app
        }

        #[test]
        fn tab_and_right_fill_the_input_from_a_suggestion_and_enter_then_submits() {
            for code in [KeyCode::Tab, KeyCode::Right] {
                let mut app = suggesting("run the tests");
                assert_eq!(app.ghost_text(), Some("run the tests"));
                app.suggest.unused_suggestions = 2;
                assert_eq!(press(&mut app, code), Action::None);
                assert_eq!(app.input.text(), "run the tests");
                assert!(app.suggest.suggestion.is_none());
                assert_eq!(
                    app.suggest.unused_suggestions, 0,
                    "accepting resets the back-off"
                );
                assert_eq!(
                    press(&mut app, KeyCode::Enter),
                    Action::Submit("run the tests".into(), Vec::new())
                );
            }
        }

        #[test]
        fn typing_dismisses_the_suggestion_and_counts_it_unused() {
            let mut app = suggesting("run the tests");
            type_text(&mut app, "x");
            assert_eq!(app.input.text(), "x");
            assert!(app.suggest.suggestion.is_none());
            assert_eq!(app.suggest.unused_suggestions, 1);
            press(&mut app, KeyCode::Backspace);
            assert_eq!(app.ghost_text(), None, "it does not come back");
        }

        #[test]
        fn escape_dismisses_the_suggestion() {
            let mut app = suggesting("run the tests");
            assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
            assert!(app.suggest.suggestion.is_none());
            assert_eq!(app.suggest.unused_suggestions, 1);
            assert!(
                app.last_esc.is_none(),
                "it is not the first of a double press"
            );
        }

        #[test]
        fn starting_a_turn_drops_the_suggestion() {
            let mut app = suggesting("run the tests");
            app.set_running(true);
            assert!(app.suggest.suggestion.is_none());
            app.set_running(false);
            assert_eq!(app.ghost_text(), None);
        }

        #[test]
        fn an_automatic_turn_start_does_not_count_the_unseen_suggestion() {
            let mut app = suggesting("run the tests");
            app.suggest.automatic_turn = true;
            app.set_running(true);
            assert!(app.suggest.suggestion.is_none());
            assert_eq!(app.suggest.unused_suggestions, 0);
        }

        #[test]
        fn the_back_off_expires_after_human_turns_only() {
            let mut app = app();
            app.suggest.unused_suggestions = SUGGESTION_BACKOFF;
            app.suggest.automatic_turn = true;
            for _ in 0..SUGGESTION_BACKOFF_TURNS {
                app.note_turn_settled();
            }
            assert_eq!(app.suggest.unused_suggestions, SUGGESTION_BACKOFF);
            app.suggest.automatic_turn = false;
            for _ in 0..SUGGESTION_BACKOFF_TURNS {
                assert_eq!(app.suggest.unused_suggestions, SUGGESTION_BACKOFF);
                app.note_turn_settled();
            }
            assert_eq!(app.suggest.unused_suggestions, 0);
        }

        #[test]
        fn a_suggestion_arriving_after_the_human_moved_on_is_not_shown() {
            let mut busy = app();
            type_text(&mut busy, "abc");
            busy.set_suggestion("late".into());
            assert!(busy.suggest.suggestion.is_none());
            let mut running = app();
            running.set_running(true);
            running.set_suggestion("late".into());
            assert!(running.suggest.suggestion.is_none());
        }

        #[test]
        fn the_suggestion_is_neither_shown_nor_accepted_in_linear_mode() {
            let mut app = suggesting("run the tests");
            app.linear = true;
            assert_eq!(app.ghost_text(), None);
            press(&mut app, KeyCode::Tab);
            assert!(app.input.is_empty());
        }

        #[test]
        fn the_suggestion_is_hidden_behind_menus_overlays_attachments_and_views() {
            let mut app = suggesting("run the tests");
            app.search = Some(HistorySearch::default());
            assert_eq!(app.ghost_text(), None);
            app.search = None;
            app.viewing = Some("agent-1".into());
            assert_eq!(app.ghost_text(), None);
            app.viewing = None;
            app.attach_notice = None;
            app.input.attach(PendingAttachment {
                label: "a.png".into(),
                path: PathBuf::from("a.png"),
                media: PendingMedia::Pdf,
                size: 1,
            });
            assert_eq!(app.ghost_text(), None);
            app.input.take_attachments();
            assert_eq!(app.ghost_text(), Some("run the tests"));
            app.dialogs.begin(Dialog::Server(ConfirmPrompt::new(
                "t".into(),
                Vec::new(),
                "",
            )));
            assert_eq!(app.ghost_text(), None);
            // Tab does not fill an input the ghost is hidden behind.
            press(&mut app, KeyCode::Tab);
            assert!(app.input.is_empty());
        }

        #[test]
        fn shift_right_and_mapped_keys_do_not_accept_and_ctrl_alt_right_take_a_word() {
            let mut app = suggesting("run the tests");
            app.handle_input(key(KeyCode::Right, KeyModifiers::SHIFT));
            assert!(app.input.is_empty());
            for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
                let mut app = suggesting("run the tests");
                app.handle_input(key(KeyCode::Right, modifiers));
                assert_eq!(app.input.text(), "run", "{modifiers:?}");
            }
            let mut app = suggesting("run the tests");
            app.keymap = Keymap::resolve(
                &[("ctrl+right".to_string(), "todos".to_string())]
                    .into_iter()
                    .collect(),
            )
            .unwrap();
            app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
            assert!(app.input.is_empty());
        }

        #[test]
        fn a_word_of_a_history_completion_leaves_the_rest_dimmed() {
            let mut app = with_history(&["fix the parser"]);
            type_text(&mut app, "fix");
            app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
            assert_eq!(app.input.text(), "fix the");
            assert_eq!(app.ghost_text(), Some(" parser"));
            app.handle_input(key(KeyCode::Char('f'), KeyModifiers::ALT));
            assert_eq!(app.input.text(), "fix the parser");
            assert_eq!(app.ghost_text(), None);
        }

        #[test]
        fn a_word_of_a_suggestion_counts_as_using_it_and_keeps_the_rest() {
            for history_completion in [true, false] {
                let mut app = suggesting("run the tests");
                app.history_completion = history_completion;
                app.suggest.unused_suggestions = 2;
                app.handle_input(key(KeyCode::Right, KeyModifiers::ALT));
                assert_eq!(app.input.text(), "run");
                assert_eq!(app.ghost_text(), Some(" the tests"));
                assert!(app.suggest.suggestion.is_none());
                assert_eq!(app.suggest.unused_suggestions, 0);
                app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
                assert_eq!(app.input.text(), "run the");
                assert_eq!(app.ghost_text(), Some(" tests"));
                press(&mut app, KeyCode::Tab);
                assert_eq!(app.input.text(), "run the tests");
                assert_eq!(app.ghost_text(), None);
                assert_eq!(
                    press(&mut app, KeyCode::Enter),
                    Action::Submit("run the tests".into(), Vec::new())
                );
            }
        }

        #[test]
        fn the_suggestion_rest_dies_on_an_edit_without_counting_as_unused() {
            let mut app = suggesting("run the tests");
            app.handle_input(key(KeyCode::Right, KeyModifiers::ALT));
            type_text(&mut app, "x");
            assert!(app.suggest.suggestion_rest.is_none());
            press(&mut app, KeyCode::Backspace);
            assert_eq!(app.ghost_text(), None);
            assert_eq!(app.suggest.unused_suggestions, 0);
        }

        #[test]
        fn escape_and_a_turn_start_clear_the_suggestion_rest() {
            let mut app = suggesting("run the tests");
            app.handle_input(key(KeyCode::Right, KeyModifiers::ALT));
            assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
            assert!(app.suggest.suggestion_rest.is_none());
            assert_eq!(app.ghost_text(), None);

            let mut app = suggesting("run the tests");
            app.handle_input(key(KeyCode::Right, KeyModifiers::ALT));
            app.set_running(true);
            assert!(app.suggest.suggestion_rest.is_none());
        }

        #[test]
        fn ctrl_right_without_ghost_text_still_moves_by_word() {
            let mut app = app();
            type_text(&mut app, "one two three");
            app.input.buffer_start();
            app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
            assert_eq!(app.input.cursor(), 3);
            assert_eq!(app.input.text(), "one two three");
        }

        #[test]
        fn vim_normal_mode_neither_shows_nor_accepts_and_insert_does() {
            let mut app = suggesting("run the tests");
            app.input.mode = EditorMode::Vim;
            app.input.vim = crate::input::VimState::Normal { pending: None };
            assert_eq!(app.ghost_text(), None);
            press(&mut app, KeyCode::Right);
            press(&mut app, KeyCode::Tab);
            assert!(app.input.is_empty());
            app.input.vim = crate::input::VimState::Insert;
            assert_eq!(app.ghost_text(), Some("run the tests"));
            press(&mut app, KeyCode::Right);
            assert_eq!(app.input.text(), "run the tests");

            let mut app = suggesting("run the tests");
            app.input.mode = EditorMode::Vim;
            app.input.vim = crate::input::VimState::Insert;
            app.handle_input(key(KeyCode::Right, KeyModifiers::CONTROL));
            assert_eq!(app.input.text(), "run");
        }

        #[test]
        fn history_completion_appends_the_remainder_on_tab_or_right() {
            for code in [KeyCode::Tab, KeyCode::Right] {
                let mut app = with_history(&["fix the parser", "fix the lexer"]);
                type_text(&mut app, "fix the p");
                assert_eq!(app.ghost_text(), Some("arser"));
                assert_eq!(press(&mut app, code), Action::None);
                assert_eq!(app.input.text(), "fix the parser");
                assert_eq!(app.ghost_text(), None, "nothing longer is left");
            }
        }

        #[test]
        fn history_completion_follows_the_cursor_the_switch_and_the_menus() {
            let mut app = with_history(&["fix the parser"]);
            type_text(&mut app, "fix");
            assert_eq!(app.ghost_text(), Some(" the parser"));
            press(&mut app, KeyCode::Left);
            assert_eq!(app.ghost_text(), None, "only at the end of the buffer");
            press(&mut app, KeyCode::End);
            assert_eq!(app.ghost_text(), Some(" the parser"));
            app.history_completion = false;
            assert_eq!(app.ghost_text(), None);

            let mut app = with_history(&["/model x", "!ls -la"]);
            type_text(&mut app, "/mo");
            assert_eq!(app.ghost_text(), None);
        }

        #[test]
        fn shell_history_completion_follows_typing_and_deleting() {
            let mut app = with_history(&["!git status", "!ls -la"]);
            type_text(&mut app, "!");
            assert_eq!(app.ghost_text(), None, "a bare ! pre-fills nothing");
            type_text(&mut app, "gi");
            assert_eq!(app.ghost_text(), Some("t status"));
            press(&mut app, KeyCode::Backspace);
            assert_eq!(app.ghost_text(), Some("it status"));
            type_text(&mut app, "i");
            assert_eq!(app.ghost_text(), Some("t status"));
            type_text(&mut app, "x");
            assert_eq!(app.ghost_text(), None);
        }

        #[test]
        fn shell_ghost_is_accepted_by_tab_or_right_and_submits_as_typed() {
            for code in [KeyCode::Tab, KeyCode::Right] {
                let mut app = with_history(&["!git status"]);
                type_text(&mut app, "!gi");
                assert_eq!(press(&mut app, code), Action::None);
                assert_eq!(app.input.text(), "!git status");
                assert_eq!(
                    press(&mut app, KeyCode::Enter),
                    Action::Shell("git status".into())
                );
            }
        }

        #[test]
        fn escape_dismisses_the_shell_ghost_until_the_text_changes() {
            let mut app = with_history(&["!git status"]);
            type_text(&mut app, "!gi");
            assert_eq!(press(&mut app, KeyCode::Esc), Action::None);
            assert_eq!(app.ghost_text(), None);
            assert_eq!(app.input.text(), "!gi");
            assert!(app.last_esc.is_none());
            type_text(&mut app, "t");
            assert_eq!(app.ghost_text(), Some(" status"));

            press(&mut app, KeyCode::Backspace);
            assert_eq!(app.ghost_text(), Some("t status"));
            press(&mut app, KeyCode::Esc);
            assert_eq!(app.ghost_text(), None);
            type_text(&mut app, "x");
            press(&mut app, KeyCode::Backspace);
            assert_eq!(app.ghost_text(), Some("t status"), "typing away revives it");
        }

        #[test]
        fn escape_still_interrupts_a_running_turn_with_a_shell_ghost() {
            let mut app = with_history(&["!git status"]);
            type_text(&mut app, "!gi");
            app.running = true;
            assert_eq!(press(&mut app, KeyCode::Esc), Action::Interrupt);
        }

        #[test]
        fn the_shell_ghost_is_off_with_the_switch_and_never_crosses_modes() {
            let mut app = with_history(&["!git status", "git push"]);
            app.history_completion = false;
            type_text(&mut app, "!gi");
            assert_eq!(app.ghost_text(), None);
            let mut app = with_history(&["!git status", "git push"]);
            type_text(&mut app, "gi");
            assert_eq!(app.ghost_text(), Some("t push"));
        }

        #[test]
        fn history_completion_is_off_while_navigating_history_and_in_vim_normal() {
            let mut app = with_history(&["fix the parser", "fix"]);
            press(&mut app, KeyCode::Up);
            assert_eq!(app.input.text(), "fix");
            assert_eq!(app.ghost_text(), None, "the recalled text is not a draft");

            let mut app = with_history(&["fix the parser"]);
            type_text(&mut app, "fix");
            app.input.mode = EditorMode::Vim;
            app.input.vim = crate::input::VimState::Normal { pending: None };
            assert_eq!(app.ghost_text(), None);
        }

        #[test]
        fn ghost_text_is_never_part_of_the_input() {
            let mut app = with_history(&["fix the parser"]);
            type_text(&mut app, "fix");
            assert_eq!(app.input.text(), "fix");
            let mut app = suggesting("run the tests");
            assert_eq!(app.input.text(), "");
            assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
        }

        #[test]
        fn a_reset_forgets_the_suggestion_and_the_counts() {
            let mut app = suggesting("run the tests");
            app.suggest.completed_turns = 4;
            app.suggest.unused_suggestions = 2;
            app.suggest.suggestion_due = true;
            app.reset_suggestions();
            assert!(app.suggest.suggestion.is_none() && !app.suggest.suggestion_due);
            assert_eq!(
                (app.suggest.completed_turns, app.suggest.unused_suggestions),
                (0, 0)
            );
        }
    }

    fn hosted() -> fontaine_sdk::core::composition_offer::Candidate {
        fontaine_sdk::core::composition_offer::Candidate::Jev {
            account: "a".into(),
        }
    }

    #[test]
    fn the_plugin_and_setup_composition_dialogs_cover_the_input_like_every_other() {
        let plugin = Dialog::Plugin(ConfirmPrompt::new("t".into(), Vec::new(), ""));
        let composition =
            Dialog::SetupComposition(crate::setup_prompt::CompositionPrompt::new(vec![hosted()]));
        for dialog in [plugin, composition] {
            let mut app = app();
            assert!(!app.covered() && !app.covered_by_other_than_ticket());
            app.dialogs.begin(dialog);
            assert!(app.covered());
            assert!(app.covered_by_other_than_ticket());
            assert!(app.overlay_open());
        }
    }

    #[test]
    fn a_one_off_confirmation_stays_open_on_keys_it_does_not_answer() {
        // Pins #891: the dialog closed on any key, answered or not.
        let confirm = || ConfirmPrompt::new("t".into(), Vec::new(), "");
        let mut cases = vec![
            (DialogKind::Server, Dialog::Server(confirm())),
            (DialogKind::Pairing, Dialog::Pairing(confirm())),
            (DialogKind::GuardianOff, Dialog::GuardianOff(confirm())),
            (DialogKind::AfkReview, Dialog::AfkReview(confirm())),
            (DialogKind::SkillTrust, Dialog::SkillTrust(confirm())),
            (DialogKind::Plugin, Dialog::Plugin(confirm())),
            (DialogKind::SetupReview, Dialog::SetupReview(confirm())),
            (
                DialogKind::SetupComposition,
                Dialog::SetupComposition(crate::setup_prompt::CompositionPrompt::new(vec![
                    hosted(),
                ])),
            ),
        ]
        .into_iter()
        .map(|(kind, dialog)| {
            let mut app = app();
            app.dialogs.begin(dialog);
            (kind, app)
        })
        .collect::<Vec<_>>();
        for (kind, app) in &mut cases {
            assert!(matches!(press(app, KeyCode::Char('y')), Action::None));
            assert!(
                app.dialogs.is_open(*kind),
                "{kind:?} closed inside the grace"
            );
        }
        for (_, app) in &mut cases {
            app.answer_grace = std::time::Duration::ZERO;
        }
        for (kind, app) in &mut cases {
            assert!(matches!(press(app, KeyCode::Char('p')), Action::None));
            assert!(matches!(press(app, KeyCode::Enter), Action::None));
            assert!(matches!(ctrl(app, 'y'), Action::None));
            assert!(
                app.dialogs.is_open(*kind),
                "{kind:?} closed on a non-answer"
            );
            assert!(!matches!(press(app, KeyCode::Char('n')), Action::None));
            assert!(
                !app.dialogs.is_open(*kind),
                "{kind:?} stayed open on an answer"
            );
        }
    }

    #[test]
    fn pending_prompts_and_overlays_step_through_the_dialogs_in_one_priority_order() {
        let confirm = || ConfirmPrompt::new("t".into(), Vec::new(), "");
        let mut app = app();
        let (pause, _choice) = usage_pause_prompt();
        for dialog in [
            Dialog::SetupComposition(crate::setup_prompt::CompositionPrompt::new(vec![hosted()])),
            Dialog::SetupReview(confirm()),
            Dialog::Plugin(confirm()),
            Dialog::SkillTrust(confirm()),
            Dialog::AfkReview(confirm()),
            Dialog::Bug(crate::bug_prompt::BugPrompt::new(
                "t".into(),
                "b".into(),
                fontaine_sdk::core::bug_report::Level::Minimal,
                false,
            )),
            Dialog::GuardianOff(confirm()),
            Dialog::Pairing(confirm()),
            Dialog::Server(confirm()),
            Dialog::UsagePause(pause),
            Dialog::Unavailable(unavailable()),
            Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
                "t".into(),
                "q".into(),
                "1m".into(),
            )),
        ] {
            app.dialogs.begin(dialog);
        }
        for kind in DialogKind::ALL {
            assert_eq!(app.dialogs.front().map(Dialog::kind), Some(kind));
            assert_eq!(
                crate::view::overlay(&app, 80, 40, false).title,
                kind.title()
            );
            if let Some(prompt) = kind.prompt_kind() {
                assert_eq!(app.pending_prompt().map(|(k, _)| k), Some(prompt));
            }
            app.dialogs.close(kind);
        }
        assert!(app.pending_prompt().is_none());
    }

    fn all_dialogs_but_ticket(app: &mut App) {
        let confirm = || ConfirmPrompt::new("t".into(), Vec::new(), "");
        let (pause, _choice) = usage_pause_prompt();
        for dialog in [
            Dialog::SetupComposition(crate::setup_prompt::CompositionPrompt::new(vec![hosted()])),
            Dialog::SetupReview(confirm()),
            Dialog::Plugin(confirm()),
            Dialog::SkillTrust(confirm()),
            Dialog::AfkReview(confirm()),
            Dialog::Bug(crate::bug_prompt::BugPrompt::new(
                "t".into(),
                "b".into(),
                fontaine_sdk::core::bug_report::Level::Minimal,
                false,
            )),
            Dialog::GuardianOff(confirm()),
            Dialog::Pairing(confirm()),
            Dialog::Server(confirm()),
            Dialog::UsagePause(pause),
            Dialog::Unavailable(unavailable()),
        ] {
            app.dialogs.begin(dialog);
        }
    }

    fn model_picker() -> ModelPicker {
        ModelPicker::new(
            PickerPurpose::Main,
            "model".into(),
            None,
            Vec::new(),
            Vec::new(),
        )
    }

    fn config_panel() -> ConfigPanel {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let config = fontaine_sdk::core::config::load(&fontaine_sdk::core::config::LoadParams {
            launch_dir: &work,
            config_dir: &config_dir,
            data_dir: dir.path(),
            settings_file: None,
            cli_rules: Default::default(),
            env: &|_| None,
        })
        .unwrap();
        let running = fontaine_sdk::core::config_catalog::Running {
            theme: config.tui.theme.as_str(),
            main_model: "work/opus",
            guardian_model: None,
            effort: None,
        };
        ConfigPanel::new(&config, &running, None, &Default::default())
    }

    fn open_picker_layers(app: &mut App) {
        app.models = Some(model_picker());
        app.resume = Some(ResumePicker::new(Vec::new(), std::time::SystemTime::now()));
        app.rewind = Some(RewindPicker::new(Vec::new()));
        app.config = Some(config_panel());
        app.accounts = Some(dialog_on_key_screen());
        app.roles = Some(roles_screen());
        app.agents = Some(AgentsPanel::new());
    }

    /// Closes the top layer by emptying its slot.
    fn close_layer(app: &mut App, layer: Layer) {
        match layer {
            Layer::Dialog(kind) => {
                app.dialogs.close(kind);
            }
            Layer::Denied => app.denied = None,
            Layer::Models => app.models = None,
            Layer::Resume => app.resume = None,
            Layer::Rewind => app.rewind = None,
            Layer::Config => app.config = None,
            Layer::Accounts => app.accounts = None,
            Layer::Roles => app.roles = None,
            Layer::Agents => app.agents = None,
            Layer::Approval => app.approval = None,
            Layer::Question => {
                app.questions.pop_front();
            }
            Layer::Elicitation => {
                app.elicitations.pop_front();
            }
            Layer::Transcript => app.transcript_view = None,
        }
    }

    #[test]
    fn layers_list_every_open_overlay_in_one_order() {
        let mut app = app();
        all_dialogs_but_ticket(&mut app);
        app.dialogs
            .begin(Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
                "t".into(),
                "q".into(),
                "1m".into(),
            )));
        app.denied = Some(DeniedList::new(Vec::new()));
        open_picker_layers(&mut app);
        app.approval = Some(approval());
        app.begin_question("root".into(), vec![ask(false)], oneshot::channel().0);
        let _rx = open_elicitation(&mut app);
        app.transcript_view = Some(TranscriptView::new());

        let mut expected = vec![Layer::Dialog(DialogKind::Ticket), Layer::Denied];
        expected.extend(
            DialogKind::ALL
                .into_iter()
                .filter(|kind| *kind != DialogKind::Ticket)
                .map(Layer::Dialog),
        );
        expected.extend([
            Layer::Models,
            Layer::Resume,
            Layer::Rewind,
            Layer::Config,
            Layer::Accounts,
            Layer::Roles,
            Layer::Agents,
            Layer::Approval,
            Layer::Question,
            Layer::Elicitation,
            Layer::Transcript,
        ]);
        assert_eq!(app.layers().collect::<Vec<_>>(), expected);

        while let Some(top) = app.top_layer() {
            let title = crate::view::overlay(&app, 80, 40, false).title;
            let expected_title = match top {
                Layer::Dialog(kind) => kind.title(),
                Layer::Denied => "denied",
                Layer::Models => "model",
                Layer::Resume => "resume",
                Layer::Rewind => "rewind",
                Layer::Config => "config",
                Layer::Accounts => "accounts",
                Layer::Roles => "roles",
                Layer::Agents => "agents",
                Layer::Approval => "approval",
                Layer::Question => "question",
                Layer::Elicitation => "MCP input",
                Layer::Transcript => "transcript",
            };
            assert_eq!(title, expected_title, "{top:?}");
            // Every overlay here was opened once, so each prompt's id is 1 (a hand-built
            // approval keeps 0).
            use crate::notify::PromptKind as P;
            let first_prompt = app.layers().find_map(|l| match l {
                Layer::Dialog(DialogKind::Ticket) => None,
                Layer::Dialog(DialogKind::Unavailable) => Some((P::Unavailable, 1)),
                Layer::Dialog(DialogKind::UsagePause) => Some((P::UsagePause, 1)),
                Layer::Dialog(DialogKind::Server) => Some((P::Server, 1)),
                Layer::Dialog(DialogKind::Pairing) => Some((P::Pairing, 1)),
                Layer::Dialog(DialogKind::GuardianOff) => Some((P::GuardianOff, 1)),
                Layer::Dialog(DialogKind::Bug) => Some((P::Bug, 1)),
                Layer::Dialog(DialogKind::AfkReview) => Some((P::AfkReview, 1)),
                Layer::Dialog(DialogKind::SkillTrust) => Some((P::Skills, 1)),
                Layer::Dialog(DialogKind::Plugin) => Some((P::Plugin, 1)),
                Layer::Dialog(DialogKind::SetupReview) => Some((P::SetupReview, 1)),
                Layer::Dialog(DialogKind::SetupComposition) => Some((P::SetupComposition, 1)),
                Layer::Approval => Some((P::Approval, 0)),
                Layer::Question => Some((P::Question, 1)),
                Layer::Elicitation => Some((P::Elicitation, 1)),
                _ => None,
            });
            assert_eq!(app.pending_prompt(), first_prompt, "{top:?}");
            assert_eq!(
                crate::view::transcript_has_keys(&app),
                top == Layer::Transcript,
                "{top:?}"
            );
            close_layer(&mut app, top);
        }
        assert!(app.pending_prompt().is_none());
        assert!(!app.covered());
    }

    #[test]
    fn a_paste_follows_the_top_layer() {
        let mut app = app();
        app.accounts = Some(dialog_on_key_screen());
        app.models = Some(model_picker());
        app.handle_input(Input::Paste("sk-abc".into()));
        assert!(app.input.is_empty());
        app.models = None;
        assert_eq!(
            {
                app.handle_input(Input::Paste("sk-abc".into()));
                press(&mut app, KeyCode::Enter)
            },
            Action::Session(SessionChange::Accounts(AccountsKey::StoreKey {
                account: "work".into(),
                key: crate::accounts_screen::Secret::new("sk-abc"),
            }))
        );

        let mut app = self::app();
        let mut rx = open_elicitation(&mut app);
        app.agents = Some(AgentsPanel::new());
        app.handle_input(Input::Paste("Ada".into()));
        assert!(app.input.is_empty());
        app.agents = None;
        press(&mut app, KeyCode::Enter);
        assert!(
            rx.try_recv().is_err(),
            "the dropped paste left the field empty"
        );
    }

    #[test]
    fn every_prompt_layer_draws_an_overlay_that_needs_an_answer() {
        let check = |app: &App, layer: Layer| {
            let overlay = crate::view::overlay(app, 80, 40, false);
            assert_eq!(app.top_layer(), Some(layer));
            assert_eq!(overlay.prompt, layer.prompt_kind(), "{layer:?}");
            assert_eq!(
                overlay.needs_answer(),
                layer.prompt_kind().is_some(),
                "{layer:?}"
            );
        };
        for kind in DialogKind::ALL {
            let mut app = app();
            if kind == DialogKind::Ticket {
                app.dialogs
                    .begin(Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
                        "t".into(),
                        "q".into(),
                        "1m".into(),
                    )));
            } else {
                all_dialogs_but_ticket(&mut app);
                for other in DialogKind::ALL {
                    if other != kind && other != DialogKind::Ticket {
                        app.dialogs.close(other);
                    }
                }
            }
            check(&app, Layer::Dialog(kind));
            assert_eq!(kind.prompt_kind().is_some(), kind != DialogKind::Ticket);
        }
        let mut app = self::app();
        app.approval = Some(approval());
        check(&app, Layer::Approval);
        let mut app = self::app();
        app.begin_question("root".into(), vec![ask(false)], oneshot::channel().0);
        check(&app, Layer::Question);
        let mut app = self::app();
        let _rx = open_elicitation(&mut app);
        check(&app, Layer::Elicitation);

        type Open = fn(&mut App);
        let panels: [(Layer, Open); 8] = [
            (Layer::Denied, |a| {
                a.denied = Some(DeniedList::new(Vec::new()))
            }),
            (Layer::Models, |a| a.models = Some(model_picker())),
            (Layer::Resume, |a| {
                a.resume = Some(ResumePicker::new(Vec::new(), std::time::SystemTime::now()));
            }),
            (Layer::Rewind, |a| {
                a.rewind = Some(RewindPicker::new(Vec::new()))
            }),
            (Layer::Config, |a| a.config = Some(config_panel())),
            (Layer::Accounts, |a| {
                a.accounts = Some(dialog_on_key_screen())
            }),
            (Layer::Roles, |a| a.roles = Some(roles_screen())),
            (Layer::Agents, |a| a.agents = Some(AgentsPanel::new())),
        ];
        for (layer, open) in panels {
            let mut app = self::app();
            open(&mut app);
            check(&app, layer);
        }
        let mut app = self::app();
        app.transcript_view = Some(TranscriptView::new());
        check(&app, Layer::Transcript);
    }

    #[test]
    fn covered_and_overlay_open_tell_per_call_prompts_from_one_off_overlays() {
        let mut app = app();
        app.approval = Some(approval());
        assert!(app.covered() && !app.overlay_open());

        let mut app = self::app();
        app.transcript_view = Some(TranscriptView::new());
        assert!(app.covered() && app.overlay_open());

        let mut app = self::app();
        app.dialogs
            .begin(Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
                "t".into(),
                "q".into(),
                "1m".into(),
            )));
        assert!(app.covered() && !app.covered_by_other_than_ticket());
    }
}
