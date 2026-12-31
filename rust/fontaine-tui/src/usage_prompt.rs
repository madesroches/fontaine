//! The prompt shown while the run is held for a spent usage window: resume now, cancel, or
//! switch the exhausted role to another account. Keys only count here, never in the message box,
//! because the prompt owns the keyboard while it is open.

use std::time::Instant;

use fontaine_sdk::core::models::ModelRef;
use fontaine_sdk::core::permissions::PauseChoice;
use fontaine_sdk::core::quota::UsageRole;
use fontaine_sdk::core::usage_pause::PauseInfo;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use tokio::sync::oneshot;

use crate::confirm_prompt::ANSWER_GRACE;
use crate::overlay_view::{
    OverlayView, OverlayWidget, PromptBlock, PromptKeyLine, PromptTone, PromptView,
};
use crate::picker::{ListCursor, Pick};

/// What the human picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsagePauseAnswer {
    /// Go on now.
    Resume,
    Cancel,
    /// Use this model, `<account>/<model>`, for the exhausted role.
    Pick(String),
}

pub struct UsagePausePrompt {
    pub info: PauseInfo,
    /// The models the exhausted role could move to, other accounts' first. Empty when the
    /// pause is for an account that cannot be switched from here.
    candidates: Vec<ModelRef>,
    /// The live countdown line, set by the app from the session snapshot each tick.
    status: String,
    picking: bool,
    selected: ListCursor,
    reply: Option<oneshot::Sender<PauseChoice>>,
    opened: Instant,
    /// Set by `Dialogs::begin`; tells two openings of this prompt apart.
    pub id: u64,
}

impl UsagePausePrompt {
    pub fn new(
        info: PauseInfo,
        candidates: Vec<ModelRef>,
        reply: oneshot::Sender<PauseChoice>,
    ) -> UsagePausePrompt {
        UsagePausePrompt {
            info,
            candidates,
            status: String::new(),
            picking: false,
            selected: ListCursor::default(),
            reply: Some(reply),
            opened: Instant::now(),
            id: 0,
        }
    }

    pub fn set_status(&mut self, status: &str) {
        self.status = status.to_string();
    }

    /// Whether the pause stopped waiting for an answer, because it ended on its own.
    pub fn is_closed(&self) -> bool {
        self.reply.as_ref().is_none_or(|reply| reply.is_closed())
    }

    pub fn is_picking(&self) -> bool {
        self.picking
    }

    pub fn handle_key_at(&mut self, key: KeyEvent, now: Instant) -> Option<UsagePauseAnswer> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        if self.picking {
            return self.pick_key(key);
        }
        let answers = matches!(key.code, KeyCode::Char(_) | KeyCode::Esc);
        if answers
            && (key.kind == KeyEventKind::Repeat
                || now.saturating_duration_since(self.opened) < ANSWER_GRACE)
        {
            return None;
        }
        match key.code {
            KeyCode::Char('r') => Some(UsagePauseAnswer::Resume),
            KeyCode::Char('s') if !self.candidates.is_empty() => {
                self.picking = true;
                None
            }
            KeyCode::Char('c') | KeyCode::Esc => Some(UsagePauseAnswer::Cancel),
            _ => None,
        }
    }

    fn pick_key(&mut self, key: KeyEvent) -> Option<UsagePauseAnswer> {
        match self.selected.pick_key(&key, self.candidates.len())? {
            Pick::Back => {
                self.picking = false;
                None
            }
            Pick::Chosen(i) => Some(UsagePauseAnswer::Pick(self.candidates[i].to_string())),
        }
    }

    /// Hands the choice to the pause.
    pub fn reply(&mut self, choice: PauseChoice) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(choice);
        }
    }
}

impl OverlayWidget for UsagePausePrompt {
    type Key = Option<UsagePauseAnswer>;

    fn handle_key(&mut self, key: KeyEvent) -> Option<UsagePauseAnswer> {
        self.handle_key_at(key, Instant::now())
    }

    fn view_model(&self) -> OverlayView {
        let role = match self.info.role {
            UsageRole::Main => "main",
            UsageRole::Guardian => "guardian",
        };
        let mut blocks = vec![
            PromptBlock {
                text: format!("It serves the {role} model."),
                bold: false,
                wrap: false,
            },
            PromptBlock {
                text: self.status.clone(),
                bold: false,
                wrap: true,
            },
            PromptBlock {
                text: "Nothing runs while it is paused; pending calls wait and are checked again afterwards."
                    .into(),
                bold: false,
                wrap: false,
            },
        ];
        if self.picking {
            blocks.push(PromptBlock {
                text: "Switch to another model".into(),
                bold: true,
                wrap: false,
            });
        }
        let options = if self.picking {
            self.candidates.iter().map(ModelRef::to_string).collect()
        } else {
            Vec::new()
        };
        let keys = if self.picking {
            vec![PromptKeyLine {
                text: "up/down or a number, Enter picks · Esc goes back".into(),
                dim: true,
            }]
        } else {
            let mut keys = vec![PromptKeyLine {
                text: "[r] resume now".into(),
                dim: false,
            }];
            if !self.candidates.is_empty() {
                keys.push(PromptKeyLine {
                    text: "[s] switch to another account".into(),
                    dim: false,
                });
            }
            keys.push(PromptKeyLine {
                text: "[c] cancel the run".into(),
                dim: false,
            });
            keys
        };
        OverlayView::Prompt(PromptView {
            heading: format!("The {} usage window is spent", self.info.account),
            tone: PromptTone::Error,
            blocks,
            shown_rows: None,
            options,
            selected: self.picking.then(|| self.selected.get()),
            keys,
        })
    }
}

#[cfg(test)]
mod tests {
    use fontaine_sdk::core::usage_pause::PauseInfo;
    use ratatui::crossterm::event::KeyModifiers;

    use super::*;

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn prompt(candidates: &[&str]) -> UsagePausePrompt {
        let (tx, _rx) = oneshot::channel();
        let candidates = candidates
            .iter()
            .map(|c| ModelRef::parse(c).unwrap())
            .collect();
        UsagePausePrompt::new(
            PauseInfo::new(UsageRole::Main, "work", None),
            candidates,
            tx,
        )
    }

    #[test]
    fn keys_inside_the_grace_period_answer_nothing() {
        let mut p = prompt(&[]);
        let opened = p.opened;
        assert_eq!(p.handle_key_at(key('c'), opened), None);
        assert_eq!(
            p.handle_key_at(key('c'), opened + ANSWER_GRACE),
            Some(UsagePauseAnswer::Cancel)
        );
    }

    #[test]
    fn r_resumes_and_esc_cancels() {
        let mut p = prompt(&[]);
        let later = p.opened + ANSWER_GRACE;
        assert_eq!(
            p.handle_key_at(key('r'), later),
            Some(UsagePauseAnswer::Resume)
        );
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(p.handle_key_at(esc, later), Some(UsagePauseAnswer::Cancel));
    }

    #[test]
    fn switching_needs_candidates_and_returns_the_chosen_model() {
        let mut none = prompt(&[]);
        let later = none.opened + ANSWER_GRACE;
        assert_eq!(none.handle_key_at(key('s'), later), None);
        assert!(!none.is_picking());

        let mut p = prompt(&["a/one", "b/two"]);
        let later = p.opened + ANSWER_GRACE;
        assert_eq!(p.handle_key_at(key('s'), later), None);
        assert!(p.is_picking());
        assert_eq!(
            p.handle_key(key('2')),
            Some(UsagePauseAnswer::Pick("b/two".into()))
        );
        assert_eq!(p.handle_key(key('0')), None);
    }

    #[test]
    fn typing_never_reaches_anything_but_the_prompt() {
        let mut p = prompt(&[]);
        let later = p.opened + ANSWER_GRACE;
        assert_eq!(p.handle_key_at(key('x'), later), None);
        assert_eq!(p.handle_key_at(key('s'), later), None);
    }

    const STATUS: &str = "paused — work usage window spent, reset time unknown";

    fn paused(candidates: &[&str]) -> UsagePausePrompt {
        let mut p = prompt(candidates);
        p.set_status(STATUS);
        p
    }

    fn drawn(p: &UsagePausePrompt, width: usize) -> Vec<String> {
        crate::overlay_view::drawn(&p.view_model(), width)
    }

    #[test]
    fn the_spent_window_prompt_wraps_its_status_line_and_draws_its_keys_raw() {
        assert_eq!(
            drawn(&paused(&["a/one", "b/two"]), 40),
            [
                "[BRed] «The work usage window is spent»-",
                "[-] «It serves the main model.»-",
                "[-] «paused — work usage window spent, reset »-",
                "[-] «time unknown»-",
                "[-] «Nothing runs while it is paused; pending calls wait and are checked again afterwards.»-",
                "[-] «[r] resume now»-",
                "[-] «[s] switch to another account»-",
                "[-] «[c] cancel the run»-",
            ]
        );
    }

    #[test]
    fn the_switch_list_is_drawn_under_the_prompt_with_its_selection() {
        let mut p = paused(&["a/one", "b/two"]);
        p.picking = true;
        p.selected.set(1);
        assert_eq!(
            drawn(&p, 80),
            [
                "[BRed] «The work usage window is spent»-",
                "[-] «It serves the main model.»-",
                "[-] «paused — work usage window spent, reset time unknown»-",
                "[-] «Nothing runs while it is paused; pending calls wait and are checked again afterwards.»-",
                "[B] «Switch to another model»-",
                "[-] «  1. a/one»-",
                "[BR] «> 2. b/two»-",
                "[D] «up/down or a number, Enter picks · Esc goes back»-",
            ]
        );
    }

    #[test]
    fn a_pause_with_no_candidates_offers_no_switch_key() {
        assert_eq!(
            drawn(&paused(&[]), 80),
            [
                "[BRed] «The work usage window is spent»-",
                "[-] «It serves the main model.»-",
                "[-] «paused — work usage window spent, reset time unknown»-",
                "[-] «Nothing runs while it is paused; pending calls wait and are checked again afterwards.»-",
                "[-] «[r] resume now»-",
                "[-] «[c] cancel the run»-",
            ]
        );
    }
}
