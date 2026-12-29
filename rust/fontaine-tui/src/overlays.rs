//! The one statement of overlay precedence. Key and paste routing, drawing, the "covered" checks
//! and the pending prompt all read [`App::layers`], so they cannot disagree about which overlay is
//! on top.

use crate::app::App;
use crate::dialogs::DialogKind;
use crate::notify::PromptKind;

/// An open overlay: what sits above the message box and has the keyboard while it is on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layer {
    Dialog(DialogKind),
    Denied,
    Models,
    Resume,
    Rewind,
    Config,
    Accounts,
    Roles,
    Plugins,
    Agents,
    Approval,
    Question,
    Elicitation,
    Transcript,
}

impl Layer {
    /// The prompt kind it waits on the human as; `None` for a panel or the ticket.
    pub(crate) fn prompt_kind(self) -> Option<PromptKind> {
        match self {
            Layer::Dialog(kind) => kind.prompt_kind(),
            Layer::Approval => Some(PromptKind::Approval),
            Layer::Question => Some(PromptKind::Question),
            Layer::Elicitation => Some(PromptKind::Elicitation),
            Layer::Denied
            | Layer::Models
            | Layer::Resume
            | Layer::Rewind
            | Layer::Config
            | Layer::Accounts
            | Layer::Roles
            | Layer::Plugins
            | Layer::Agents
            | Layer::Transcript => None,
        }
    }

    /// One of the per-call prompts: an approval, a question or an MCP request for input.
    pub(crate) fn per_call(self) -> bool {
        match self {
            Layer::Approval | Layer::Question | Layer::Elicitation => true,
            Layer::Dialog(_)
            | Layer::Denied
            | Layer::Models
            | Layer::Resume
            | Layer::Rewind
            | Layer::Config
            | Layer::Accounts
            | Layer::Roles
            | Layer::Plugins
            | Layer::Agents
            | Layer::Transcript => false,
        }
    }
}

impl App {
    /// The open overlays, top first.
    pub(crate) fn layers(&self) -> impl Iterator<Item = Layer> + '_ {
        // The ticket is the first `DialogKind`, so it leads `dialogs.open()`; it is taken apart
        // because the denied list ranks between it and the other dialogs.
        let ticket = self
            .dialogs
            .is_open(DialogKind::Ticket)
            .then_some(Layer::Dialog(DialogKind::Ticket));
        let denied = self.denied.is_some().then_some(Layer::Denied);
        let dialogs = self
            .dialogs
            .open()
            .map(|d| d.kind())
            .filter(|kind| *kind != DialogKind::Ticket)
            .map(Layer::Dialog);
        let rest = [
            (Layer::Models, self.models.is_some()),
            (Layer::Resume, self.resume.is_some()),
            (Layer::Rewind, self.rewind.is_some()),
            (Layer::Config, self.config.is_some()),
            (Layer::Accounts, self.accounts.is_some()),
            (Layer::Roles, self.roles.is_some()),
            (Layer::Plugins, self.plugins.is_some()),
            (Layer::Agents, self.agents.is_some()),
            (Layer::Approval, self.approval.is_some()),
            (Layer::Question, !self.questions.is_empty()),
            (Layer::Elicitation, !self.elicitations.is_empty()),
            (Layer::Transcript, self.transcript_view.is_some()),
        ]
        .into_iter()
        .filter(|(_, open)| *open)
        .map(|(layer, _)| layer);
        ticket.into_iter().chain(denied).chain(dialogs).chain(rest)
    }

    pub(crate) fn top_layer(&self) -> Option<Layer> {
        self.layers().next()
    }

    /// The id the notifier and devices know the prompt by; `None` for a layer that is no prompt.
    pub(crate) fn prompt_id(&self, layer: Layer) -> Option<u64> {
        match layer {
            Layer::Dialog(kind) => self.dialogs.get(kind).map(|d| d.id()),
            Layer::Approval => self.approval.as_ref().map(|p| p.id),
            Layer::Question => self.questions.front().map(|p| p.id),
            Layer::Elicitation => self.elicitations.front().map(|p| p.id()),
            Layer::Denied
            | Layer::Models
            | Layer::Resume
            | Layer::Rewind
            | Layer::Config
            | Layer::Accounts
            | Layer::Roles
            | Layer::Plugins
            | Layer::Agents
            | Layer::Transcript => None,
        }
    }
}
