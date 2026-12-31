//! The two lists the guardian puts in front of the human: the calls it denied, which the human
//! can approve for one retry, and the choice to make when the pinned guardian model cannot be
//! used at all.

use std::time::Instant;

use fontaine_sdk::core::gate::DeniedCall;
use fontaine_sdk::core::models::ModelRef;
use fontaine_sdk::core::permissions::{GuardianUnavailable, UnavailableChoice};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tokio::sync::oneshot;

use crate::confirm_prompt::ANSWER_GRACE;
use crate::overlay_view::{
    OverlayView, OverlayWidget, PanelLine, PanelText, PanelView, PromptBlock, PromptKeyLine,
    PromptTone, PromptView,
};
use crate::picker::{ListCursor, Pick};

/// What the human did with the denied list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeniedKey {
    None,
    Close,
    /// Approve entry `n` once, as `/denied` lists it.
    Retry(usize),
}

/// `/denied`: every call the guardian denied this session, oldest first.
pub struct DeniedList {
    entries: Vec<DeniedCall>,
    selected: ListCursor,
}

impl DeniedList {
    pub fn new(entries: Vec<DeniedCall>) -> DeniedList {
        let selected = ListCursor::at(entries.len().saturating_sub(1));
        DeniedList { entries, selected }
    }

    pub fn entries(&self) -> &[DeniedCall] {
        &self.entries
    }

    pub fn mark_retried(&mut self, index: usize) {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.retried = true;
        }
    }
}

impl OverlayWidget for DeniedList {
    type Key = DeniedKey;

    fn handle_key(&mut self, key: KeyEvent) -> DeniedKey {
        if key.kind == KeyEventKind::Release {
            return DeniedKey::None;
        }
        let n = self.entries.len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return DeniedKey::Close,
            KeyCode::Up | KeyCode::Char('k') => self.selected.step(n, true),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.selected.step(n, false),
            KeyCode::Char('r')
                if n > 0
                    && !self.entries[self.selected.get()].retried
                    && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                return DeniedKey::Retry(self.selected.get());
            }
            _ => {}
        }
        DeniedKey::None
    }

    fn view_model(&self) -> OverlayView {
        let mut rows = Vec::new();
        let mut selected = None;
        if !self.entries.is_empty() {
            rows.push(PanelLine::Heading {
                text: "Calls the guardian denied".into(),
            });
        }
        for (i, entry) in self.entries.iter().enumerate() {
            if i == self.selected.get() {
                selected = Some(rows.len());
            }
            let state = if entry.retried {
                " (approved once)"
            } else {
                ""
            };
            rows.push(PanelLine::Entry {
                head: format!("{}. {} [{}]{state}", i + 1, entry.tool, entry.rule),
                dim_tag: None,
                details: vec![
                    PanelText {
                        text: format!("    {}", entry.summary),
                        dim: false,
                    },
                    PanelText {
                        text: format!("    {}", entry.explanation),
                        dim: true,
                    },
                ],
            });
        }
        let keys = if self.entries.is_empty() {
            "Esc closes"
        } else {
            "up/down select · r approves it once so the agent may retry · Esc closes"
        };
        OverlayView::Panel(PanelView {
            rows,
            selected,
            empty: Some("The guardian has denied nothing this session.".into()),
            keys: keys.into(),
        })
    }
}

/// What the human picked at the unavailable-guardian prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnavailableAnswer {
    /// Try the pinned model again.
    Retry,
    /// Use this guardian model, `<account>/<model>`, for the session.
    Pick(String),
    /// Switch the session to `manual`.
    Manual,
    Deny,
}

/// The pinned guardian cannot be used: retry, pick another, or leave `auto`.
pub struct UnavailablePrompt {
    pub info: GuardianUnavailable,
    candidates: Vec<ModelRef>,
    picking: bool,
    selected: ListCursor,
    reply: Option<oneshot::Sender<UnavailableChoice>>,
    opened: Instant,
    /// Set by `Dialogs::begin`; tells two openings of this prompt apart.
    pub id: u64,
}

impl UnavailablePrompt {
    pub fn new(
        info: GuardianUnavailable,
        candidates: Vec<ModelRef>,
        reply: oneshot::Sender<UnavailableChoice>,
    ) -> UnavailablePrompt {
        UnavailablePrompt {
            info,
            candidates,
            picking: false,
            selected: ListCursor::default(),
            reply: Some(reply),
            opened: Instant::now(),
            id: 0,
        }
    }

    pub fn is_picking(&self) -> bool {
        self.picking
    }

    pub fn handle_key_at(&mut self, key: KeyEvent, now: Instant) -> Option<UnavailableAnswer> {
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
            KeyCode::Char('r') => Some(UnavailableAnswer::Retry),
            KeyCode::Char('p') if !self.candidates.is_empty() => {
                self.picking = true;
                None
            }
            KeyCode::Char('m') => Some(UnavailableAnswer::Manual),
            KeyCode::Char('n') | KeyCode::Esc => Some(UnavailableAnswer::Deny),
            _ => None,
        }
    }

    fn pick_key(&mut self, key: KeyEvent) -> Option<UnavailableAnswer> {
        match self.selected.pick_key(&key, self.candidates.len())? {
            Pick::Back => {
                self.picking = false;
                None
            }
            Pick::Chosen(i) => Some(UnavailableAnswer::Pick(self.candidates[i].to_string())),
        }
    }

    /// Hands the choice to the waiting pipeline.
    pub fn reply(&mut self, choice: UnavailableChoice) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(choice);
        }
    }
}

impl OverlayWidget for UnavailablePrompt {
    type Key = Option<UnavailableAnswer>;

    fn handle_key(&mut self, key: KeyEvent) -> Option<UnavailableAnswer> {
        self.handle_key_at(key, Instant::now())
    }

    fn view_model(&self) -> OverlayView {
        let mut blocks = vec![
            PromptBlock {
                text: self.info.reason.clone(),
                bold: false,
                wrap: true,
            },
            PromptBlock {
                text: format!("It was needed for a `{}` call.", self.info.tool),
                bold: false,
                wrap: false,
            },
        ];
        if self.picking {
            blocks.push(PromptBlock {
                text: "Pick another guardian model".into(),
                bold: true,
                wrap: false,
            });
        }
        let options = if self.picking {
            self.candidates
                .iter()
                .map(|candidate| candidate.to_string())
                .collect()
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
                text: "[r] retry the pinned guardian".into(),
                dim: false,
            }];
            if !self.candidates.is_empty() {
                keys.push(PromptKeyLine {
                    text: "[p] pick another validated guardian".into(),
                    dim: false,
                });
            }
            keys.push(PromptKeyLine {
                text: "[m] switch this session to manual".into(),
                dim: false,
            });
            keys.push(PromptKeyLine {
                text: "[n] deny the call".into(),
                dim: false,
            });
            keys
        };
        OverlayView::Prompt(PromptView {
            heading: format!("The guardian {} cannot be used", self.info.model),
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
    use super::*;

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn prompt(candidates: &[&str]) -> (UnavailablePrompt, oneshot::Receiver<UnavailableChoice>) {
        let (tx, rx) = oneshot::channel();
        let candidates = candidates
            .iter()
            .map(|c| ModelRef::parse(c).unwrap())
            .collect();
        let info = GuardianUnavailable {
            model: "judge/m".into(),
            reason: "no credential".into(),
            tool: "shell".into(),
        };
        (UnavailablePrompt::new(info, candidates, tx), rx)
    }

    #[test]
    fn keys_inside_the_grace_period_answer_nothing() {
        let (mut p, _rx) = prompt(&[]);
        let opened = p.opened;
        assert_eq!(p.handle_key_at(key('m'), opened), None);
        assert_eq!(
            p.handle_key_at(key('m'), opened + ANSWER_GRACE),
            Some(UnavailableAnswer::Manual)
        );
    }

    #[test]
    fn picking_needs_candidates_and_returns_the_chosen_model() {
        let (mut none, _rx) = prompt(&[]);
        let later = none.opened + ANSWER_GRACE;
        assert_eq!(none.handle_key_at(key('p'), later), None);
        assert!(!none.is_picking());

        let (mut p, _rx) = prompt(&["a/one", "b/two"]);
        let later = p.opened + ANSWER_GRACE;
        assert_eq!(p.handle_key_at(key('p'), later), None);
        assert!(p.is_picking());
        assert_eq!(
            p.handle_key(key('2')),
            Some(UnavailableAnswer::Pick("b/two".into()))
        );
        assert_eq!(p.handle_key(key('0')), None);
    }

    #[test]
    fn the_denied_list_selects_and_retries_the_newest_first() {
        let call = |n: usize| DeniedCall {
            tool: "shell".into(),
            agent: "root".into(),
            tool_use_id: None,
            args: serde_json::json!({}),
            args_digest: format!("d{n}"),
            summary: format!("call {n}"),
            rule: "Git Destructive".into(),
            explanation: "no".into(),
            retried: false,
        };
        let mut list = DeniedList::new(vec![call(0), call(1)]);
        assert_eq!(list.handle_key(key('r')), DeniedKey::Retry(1));
        list.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(list.handle_key(key('r')), DeniedKey::Retry(0));
        list.mark_retried(0);
        assert_eq!(list.handle_key(key('r')), DeniedKey::None);
        assert_eq!(list.handle_key(key('q')), DeniedKey::Close);
        let empty = DeniedList::new(vec![]);
        assert!(drawn(&empty, 40)[0].contains("nothing"));
    }

    const EXACT: [&str; 8] = [
        "[BH] «Calls the guardian denied»-",
        "[-] «  1. shell [Git Destructive] (approved once)»-",
        "[-] «    git push --force call 0»-",
        "[D] «    it rewrites shared history»-",
        "[BR] «> 2. shell [Git Destructive]»-",
        "[-] «    git push --force call 1»-",
        "[D] «    it rewrites shared history»-",
        "[D] «up/down select · r approves it once so the agent may retry · Esc closes»-",
    ];
    const EXACT_EMPTY: [&str; 2] = [
        "[D] «The guardian has denied nothing this session.»-",
        "[D] «Esc closes»-",
    ];
    const EXACT_NARROW: [&str; 21] = [
        "[BH] «Calls the guardian denied»-",
        "[-] «  1. shell [»-",
        "[-] «Git Destruct»-",
        "[-] «ive] (approv»-",
        "[-] «ed once)»-",
        "[-] «    git push»-",
        "[-] « --force cal»-",
        "[-] «l 0»-",
        "[D] «    it rewri»-",
        "[D] «tes shared h»-",
        "[D] «istory»-",
        "[BR] «> 2. shell [»-",
        "[BR] «Git Destruct»-",
        "[BR] «ive]»-",
        "[-] «    git push»-",
        "[-] « --force cal»-",
        "[-] «l 1»-",
        "[D] «    it rewri»-",
        "[D] «tes shared h»-",
        "[D] «istory»-",
        "[D] «up/down select · r approves it once so the agent may retry · Esc closes»-",
    ];

    fn fixture() -> DeniedList {
        let call = |n: usize, retried: bool| DeniedCall {
            tool: "shell".into(),
            agent: "root".into(),
            tool_use_id: None,
            args: serde_json::json!({}),
            args_digest: format!("d{n}"),
            summary: format!("git push --force call {n}"),
            rule: "Git Destructive".into(),
            explanation: "it rewrites shared history".into(),
            retried,
        };
        DeniedList::new(vec![call(0, true), call(1, false)])
    }

    fn drawn(list: &DeniedList, width: usize) -> Vec<String> {
        crate::overlay_view::drawn(&list.view_model(), width)
    }

    fn drawn_prompt(prompt: &UnavailablePrompt, width: usize) -> Vec<String> {
        crate::overlay_view::drawn(&prompt.view_model(), width)
    }

    #[test]
    fn the_unavailable_guardian_prompt_is_drawn_exactly() {
        let (p, _rx) = prompt(&["a/one", "b/two"]);
        assert_eq!(
            drawn_prompt(&p, 80),
            [
                "[BRed] «The guardian judge/m cannot be used»-",
                "[-] «no credential»-",
                "[-] «It was needed for a `shell` call.»-",
                "[-] «[r] retry the pinned guardian»-",
                "[-] «[p] pick another validated guardian»-",
                "[-] «[m] switch this session to manual»-",
                "[-] «[n] deny the call»-",
            ]
        );
    }

    #[test]
    fn a_guardian_with_no_candidate_offers_no_pick_key() {
        let (p, _rx) = prompt(&[]);
        assert_eq!(
            drawn_prompt(&p, 80),
            [
                "[BRed] «The guardian judge/m cannot be used»-",
                "[-] «no credential»-",
                "[-] «It was needed for a `shell` call.»-",
                "[-] «[r] retry the pinned guardian»-",
                "[-] «[m] switch this session to manual»-",
                "[-] «[n] deny the call»-",
            ]
        );
    }

    #[test]
    fn the_candidate_list_is_drawn_under_the_prompt_with_its_selection() {
        let (mut p, _rx) = prompt(&["a/one", "b/two"]);
        p.picking = true;
        p.selected.set(1);
        assert_eq!(
            drawn_prompt(&p, 80),
            [
                "[BRed] «The guardian judge/m cannot be used»-",
                "[-] «no credential»-",
                "[-] «It was needed for a `shell` call.»-",
                "[B] «Pick another guardian model»-",
                "[-] «  1. a/one»-",
                "[BR] «> 2. b/two»-",
                "[D] «up/down or a number, Enter picks · Esc goes back»-",
            ]
        );
    }

    #[test]
    fn the_denied_list_is_drawn_exactly() {
        assert_eq!(drawn(&fixture(), 80), EXACT);
    }

    #[test]
    fn the_empty_denied_list_is_drawn_exactly() {
        assert_eq!(drawn(&DeniedList::new(vec![]), 80), EXACT_EMPTY);
    }

    #[test]
    fn a_wrapped_denied_head_is_drawn_exactly() {
        assert_eq!(drawn(&fixture(), 12), EXACT_NARROW);
    }
}
