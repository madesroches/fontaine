//! The one-off dialogs held in one ordered collection, so key routing, drawing and the "is a
//! dialog open" checks all read the same list and cannot disagree about which dialogs exist.

use crate::bug_prompt::BugPrompt;
use crate::confirm_prompt::ConfirmPrompt;
use crate::denials::UnavailablePrompt;
use crate::notify::PromptKind;
use crate::setup_prompt::CompositionPrompt;
use crate::ticket_prompt::TicketPrompt;
use crate::usage_prompt::UsagePausePrompt;

/// The one-off dialogs, in priority order: the order keys are routed in, overlays drawn in and
/// prompts signalled in. Reordering the variants reorders all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DialogKind {
    Ticket,
    Unavailable,
    UsagePause,
    Server,
    Pairing,
    GuardianOff,
    Bug,
    AfkReview,
    SkillTrust,
    Plugin,
    SetupReview,
    SetupComposition,
}

const KINDS: usize = 12;

impl DialogKind {
    pub const ALL: [DialogKind; KINDS] = [
        DialogKind::Ticket,
        DialogKind::Unavailable,
        DialogKind::UsagePause,
        DialogKind::Server,
        DialogKind::Pairing,
        DialogKind::GuardianOff,
        DialogKind::Bug,
        DialogKind::AfkReview,
        DialogKind::SkillTrust,
        DialogKind::Plugin,
        DialogKind::SetupReview,
        DialogKind::SetupComposition,
    ];

    /// The prompt kind it notifies and is reported to devices as; `None` for the ticket.
    pub(crate) fn prompt_kind(self) -> Option<PromptKind> {
        Some(match self {
            DialogKind::Ticket => return None,
            DialogKind::Unavailable => PromptKind::Unavailable,
            DialogKind::UsagePause => PromptKind::UsagePause,
            DialogKind::Server => PromptKind::Server,
            DialogKind::Pairing => PromptKind::Pairing,
            DialogKind::GuardianOff => PromptKind::GuardianOff,
            DialogKind::Bug => PromptKind::Bug,
            DialogKind::AfkReview => PromptKind::AfkReview,
            DialogKind::SkillTrust => PromptKind::Skills,
            DialogKind::Plugin => PromptKind::Plugin,
            DialogKind::SetupReview => PromptKind::SetupReview,
            DialogKind::SetupComposition => PromptKind::SetupComposition,
        })
    }

    /// The overlay title the view draws.
    pub(crate) fn title(self) -> &'static str {
        match self {
            DialogKind::Ticket => "remote",
            DialogKind::Unavailable => "guardian unavailable",
            DialogKind::UsagePause => "usage paused",
            DialogKind::Server => "MCP server",
            DialogKind::Pairing => "pairing",
            DialogKind::GuardianOff => "guardian",
            DialogKind::Bug => "bug report",
            DialogKind::AfkReview => "afk",
            DialogKind::SkillTrust => "skills",
            DialogKind::Plugin => "plugins",
            DialogKind::SetupReview | DialogKind::SetupComposition => "auto-mode setup",
        }
    }
}

/// An open one-off dialog.
pub enum Dialog {
    Ticket(TicketPrompt),
    Unavailable(UnavailablePrompt),
    UsagePause(UsagePausePrompt),
    Server(ConfirmPrompt),
    Pairing(ConfirmPrompt),
    GuardianOff(ConfirmPrompt),
    Bug(BugPrompt),
    AfkReview(ConfirmPrompt),
    SkillTrust(ConfirmPrompt),
    Plugin(ConfirmPrompt),
    SetupReview(ConfirmPrompt),
    SetupComposition(CompositionPrompt),
}

impl Dialog {
    pub fn kind(&self) -> DialogKind {
        match self {
            Dialog::Ticket(_) => DialogKind::Ticket,
            Dialog::Unavailable(_) => DialogKind::Unavailable,
            Dialog::UsagePause(_) => DialogKind::UsagePause,
            Dialog::Server(_) => DialogKind::Server,
            Dialog::Pairing(_) => DialogKind::Pairing,
            Dialog::GuardianOff(_) => DialogKind::GuardianOff,
            Dialog::Bug(_) => DialogKind::Bug,
            Dialog::AfkReview(_) => DialogKind::AfkReview,
            Dialog::SkillTrust(_) => DialogKind::SkillTrust,
            Dialog::Plugin(_) => DialogKind::Plugin,
            Dialog::SetupReview(_) => DialogKind::SetupReview,
            Dialog::SetupComposition(_) => DialogKind::SetupComposition,
        }
    }

    pub fn id(&self) -> u64 {
        match self {
            Dialog::Ticket(p) => p.id,
            Dialog::Unavailable(p) => p.id,
            Dialog::UsagePause(p) => p.id,
            Dialog::Server(p)
            | Dialog::Pairing(p)
            | Dialog::GuardianOff(p)
            | Dialog::AfkReview(p)
            | Dialog::SkillTrust(p)
            | Dialog::Plugin(p)
            | Dialog::SetupReview(p) => p.id,
            Dialog::Bug(p) => p.id,
            Dialog::SetupComposition(p) => p.id,
        }
    }

    fn set_id(&mut self, id: u64) {
        match self {
            Dialog::Ticket(p) => p.id = id,
            Dialog::Unavailable(p) => p.id = id,
            Dialog::UsagePause(p) => p.id = id,
            Dialog::Server(p)
            | Dialog::Pairing(p)
            | Dialog::GuardianOff(p)
            | Dialog::AfkReview(p)
            | Dialog::SkillTrust(p)
            | Dialog::Plugin(p)
            | Dialog::SetupReview(p) => p.id = id,
            Dialog::Bug(p) => p.id = id,
            Dialog::SetupComposition(p) => p.id = id,
        }
    }
}

/// The open dialogs, at most one per kind.
#[derive(Default)]
pub struct Dialogs {
    /// Indexed by `kind as usize`.
    slots: [Option<Dialog>; KINDS],
    /// How many of each kind were opened, which numbers the next one. Devices and the notifier
    /// match on the id within a kind, so the counters are per kind.
    opened: [u64; KINDS],
}

impl Dialogs {
    /// Opens `dialog` in its kind's slot, replacing any open one, with the next id of its kind.
    pub fn begin(&mut self, mut dialog: Dialog) {
        let at = dialog.kind() as usize;
        self.opened[at] += 1;
        dialog.set_id(self.opened[at]);
        self.slots[at] = Some(dialog);
    }

    pub fn get(&self, kind: DialogKind) -> Option<&Dialog> {
        self.slots[kind as usize].as_ref()
    }

    pub fn get_mut(&mut self, kind: DialogKind) -> Option<&mut Dialog> {
        self.slots[kind as usize].as_mut()
    }

    pub fn is_open(&self, kind: DialogKind) -> bool {
        self.slots[kind as usize].is_some()
    }

    pub fn close(&mut self, kind: DialogKind) -> Option<Dialog> {
        self.slots[kind as usize].take()
    }

    /// The open dialogs, highest priority first.
    pub fn open(&self) -> impl Iterator<Item = &Dialog> {
        self.slots.iter().flatten()
    }

    pub fn front(&self) -> Option<&Dialog> {
        self.open().next()
    }

    pub fn front_mut(&mut self) -> Option<&mut Dialog> {
        self.slots.iter_mut().flatten().next()
    }

    pub fn any_open(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn confirm() -> ConfirmPrompt {
        crate::guardian_prompt::new()
    }

    #[test]
    fn begin_gives_per_kind_ids() {
        let mut dialogs = Dialogs::default();
        dialogs.begin(Dialog::Server(confirm()));
        assert_eq!(dialogs.get(DialogKind::Server).unwrap().id(), 1);
        dialogs.begin(Dialog::Server(confirm()));
        assert_eq!(dialogs.get(DialogKind::Server).unwrap().id(), 2);
        dialogs.begin(Dialog::Pairing(confirm()));
        assert_eq!(dialogs.get(DialogKind::Pairing).unwrap().id(), 1);
    }

    #[test]
    fn begin_on_an_open_kind_replaces_it() {
        let mut dialogs = Dialogs::default();
        dialogs.begin(Dialog::Plugin(confirm()));
        dialogs.begin(Dialog::Plugin(confirm()));
        assert_eq!(dialogs.open().count(), 1);
        assert_eq!(dialogs.front().unwrap().id(), 2);
    }

    #[test]
    fn open_yields_kinds_in_priority_order() {
        let mut dialogs = Dialogs::default();
        dialogs.begin(Dialog::SetupReview(confirm()));
        dialogs.begin(Dialog::Server(confirm()));
        dialogs.begin(Dialog::AfkReview(confirm()));
        let kinds: Vec<DialogKind> = dialogs.open().map(Dialog::kind).collect();
        assert_eq!(
            kinds,
            [
                DialogKind::Server,
                DialogKind::AfkReview,
                DialogKind::SetupReview
            ]
        );
    }

    #[test]
    fn front_close_and_any_open_agree() {
        let mut dialogs = Dialogs::default();
        assert!(!dialogs.any_open());
        assert!(dialogs.front().is_none());
        dialogs.begin(Dialog::Pairing(confirm()));
        dialogs.begin(Dialog::GuardianOff(confirm()));
        assert!(dialogs.any_open());
        assert_eq!(dialogs.front().unwrap().kind(), DialogKind::Pairing);
        assert_eq!(dialogs.front_mut().unwrap().kind(), DialogKind::Pairing);
        assert!(dialogs.close(DialogKind::Pairing).is_some());
        assert!(!dialogs.is_open(DialogKind::Pairing));
        assert_eq!(dialogs.front().unwrap().kind(), DialogKind::GuardianOff);
        assert!(dialogs.close(DialogKind::GuardianOff).is_some());
        assert!(!dialogs.any_open());
        assert!(dialogs.close(DialogKind::GuardianOff).is_none());
    }

    #[test]
    fn all_lists_every_kind_in_declaration_order() {
        for (at, kind) in DialogKind::ALL.iter().enumerate() {
            assert_eq!(*kind as usize, at);
        }
        assert_eq!(
            DialogKind::SetupComposition as usize + 1,
            DialogKind::ALL.len()
        );
    }
}
