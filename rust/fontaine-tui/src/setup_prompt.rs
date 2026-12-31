//! The prompts of `/auto-mode-setup`. The review comes before it saves what the repository scan
//! proposed. The proposals come from a model reading the repository, and some of them relax the
//! guardian, so nothing is saved until the user has read them and answered. The composition offer
//! prompt asks whether to write a detected local screen model into the guardian composition.

use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::confirm_prompt::{ANSWER_GRACE, Block, ConfirmPrompt};
use crate::overlay_view::{
    OverlayView, OverlayWidget, PromptBlock, PromptKeyLine, PromptTone, PromptView,
};
use fontaine_sdk::core::composition_offer::{Candidate, Offer, Posture};

/// Rows of proposals the overlay shows; the transcript above it holds the whole review.
pub(crate) const BODY_ROWS: usize = 14;

/// `Some(true)` from the prompt saves the proposals, `Some(false)` discards them.
pub fn new(review: String, count: usize) -> ConfirmPrompt {
    ConfirmPrompt::new(
        format!("Save these {count} proposals from the repository scan?"),
        review
            .lines()
            .map(|line| Block::Text(line.to_string()))
            .collect(),
        "y saves them · n discards them",
    )
    .with_max_rows(BODY_ROWS)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Posture,
    Account,
    Confirm,
}

/// The offer to write the guardian composition's allow screen: the model when several are on offer,
/// then safe or fast for a local one, then a confirmation of exactly what will be written.
/// Anything but a yes at the end writes nothing.
pub struct CompositionPrompt {
    pub(crate) id: u64,
    opened: Instant,
    candidates: Vec<Candidate>,
    stage: Stage,
    posture: Option<Posture>,
    account: usize,
}

impl CompositionPrompt {
    pub fn new(candidates: Vec<Candidate>) -> CompositionPrompt {
        let stage = if candidates.len() > 1 {
            Stage::Account
        } else {
            Self::after_account(&candidates[0])
        };
        CompositionPrompt {
            id: 0,
            opened: Instant::now(),
            candidates,
            stage,
            posture: None,
            account: 0,
        }
    }

    /// The step once the model is known: a local model asks for a posture, a hosted one has none.
    fn after_account(candidate: &Candidate) -> Stage {
        if candidate.asks_posture() {
            Stage::Posture
        } else {
            Stage::Confirm
        }
    }

    fn offer(&self) -> Offer {
        Offer::on(&self.candidates[self.account], self.posture)
            .expect("the posture is chosen before the confirmation")
    }

    /// `None` while the prompt is open; `Some(None)` declines; `Some(Some(offer))` is the
    /// confirmed offer.
    pub fn handle_key_at(&mut self, key: KeyEvent, now: Instant) -> Option<Option<Offer>> {
        if key.kind != KeyEventKind::Press
            || now.saturating_duration_since(self.opened) < ANSWER_GRACE
            || key.modifiers.contains(KeyModifiers::CONTROL)
        {
            return None;
        }
        if key.code == KeyCode::Esc {
            return Some(None);
        }
        match (self.stage, key.code) {
            (Stage::Posture, KeyCode::Char(c @ ('1' | '2'))) => {
                self.posture = Some(if c == '1' {
                    Posture::Safe
                } else {
                    Posture::Fast
                });
                self.stage = Stage::Confirm;
                None
            }
            (Stage::Account, KeyCode::Char(c)) => {
                let n = c.to_digit(10)? as usize;
                if (1..=self.candidates.len()).contains(&n) {
                    self.account = n - 1;
                    self.stage = Self::after_account(&self.candidates[self.account]);
                }
                None
            }
            (Stage::Confirm, KeyCode::Char('y')) => Some(Some(self.offer())),
            (Stage::Confirm, KeyCode::Char('n')) => Some(None),
            _ => None,
        }
    }
}

impl OverlayWidget for CompositionPrompt {
    type Key = Option<Option<Offer>>;

    fn handle_key(&mut self, key: KeyEvent) -> Option<Option<Offer>> {
        self.handle_key_at(key, Instant::now())
    }

    fn view_model(&self) -> OverlayView {
        let mut text = Vec::new();
        let (title, keys) = match self.stage {
            Stage::Posture => {
                text.push(format!("1. {}", Posture::Safe.describe()));
                text.push(format!("2. {}", Posture::Fast.describe()));
                (
                    "Set up the guardian's allow screen?",
                    "1 or 2 chooses · Esc skips",
                )
            }
            Stage::Account => {
                for (i, candidate) in self.candidates.iter().enumerate() {
                    text.push(format!("{}. {}", i + 1, candidate.model()));
                }
                (
                    "Which model runs the screen?",
                    "the number chooses · Esc skips",
                )
            }
            Stage::Confirm => {
                text.push("Write to your user settings:".to_string());
                text.extend(
                    self.offer()
                        .proposal()
                        .into_iter()
                        .map(|l| format!("  {l}")),
                );
                ("Write this composition?", "y writes it · n skips")
            }
        };
        OverlayView::Prompt(PromptView {
            heading: title.to_string(),
            tone: PromptTone::Heading,
            blocks: text
                .into_iter()
                .map(|text| PromptBlock {
                    text,
                    bold: false,
                    wrap: true,
                })
                .collect(),
            shown_rows: None,
            options: Vec::new(),
            selected: None,
            keys: vec![PromptKeyLine {
                text: keys.to_string(),
                dim: true,
            }],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use std::time::Duration;

    fn candidate(account: &str) -> Candidate {
        Candidate::Ollama {
            account: account.to_string(),
            benchmark: &fontaine_sdk::core::composition_offer::BENCHMARKS[0],
        }
    }

    fn hosted(account: &str) -> Candidate {
        Candidate::Jev {
            account: account.to_string(),
        }
    }

    fn press(prompt: &mut CompositionPrompt, c: char) -> Option<Option<Offer>> {
        let later = prompt.opened + Duration::from_millis(450);
        prompt.handle_key_at(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE), later)
    }

    fn drawn(prompt: &CompositionPrompt, width: usize) -> Vec<String> {
        crate::overlay_view::drawn(&prompt.view_model(), width)
    }

    #[test]
    fn the_posture_stage_is_drawn_exactly() {
        let prompt = CompositionPrompt::new(vec![candidate("local")]);
        assert_eq!(
            drawn(&prompt, 80),
            [
                "[BH] «Set up the guardian's allow screen?»-",
                "[-] «1. safe: the screen can only stop a call (escalate it, or deny it when nobody ca»-",
                "[-] «n answer); it never allows, so the LLM guardian still reviews every call the scr»-",
                "[-] «een did not stop»-",
                "[-] «2. fast: the screen allows the calls it is confident about; every call it does n»-",
                "[-] «ot clear goes to the LLM guardian, which decides it»-",
                "[D] «1 or 2 chooses · Esc skips»-",
            ]
        );
    }

    #[test]
    fn the_account_stage_lists_every_candidate_and_is_drawn_exactly() {
        let prompt = CompositionPrompt::new(vec![candidate("a"), candidate("b")]);
        assert_eq!(
            drawn(&prompt, 80),
            [
                "[BH] «Which model runs the screen?»-",
                "[-] «1. a/qwen3:4b-instruct-2507-q4_K_M»-",
                "[-] «2. b/qwen3:4b-instruct-2507-q4_K_M»-",
                "[D] «the number chooses · Esc skips»-",
            ]
        );
    }

    #[test]
    fn the_confirmation_stage_shows_what_will_be_written_and_is_drawn_exactly() {
        let prompt = CompositionPrompt::new(vec![hosted("or")]);
        assert_eq!(
            drawn(&prompt, 80),
            [
                "[BH] «Write this composition?»-",
                "[-] «Write to your user settings:»-",
                "[-] «  [guardian.composition] preset = \"screen\", model = \"or/typesafe/jev-1.14\", shad»-",
                "[-] «ow = false»-",
                "[-] «  no threshold is written: the preset's defaults apply, so a recalibration reach»-",
                "[-] «es you without a config change»-",
                "[-] «  data leaves this machine: for every call the guardian judges, the screen sends»-",
                "[-] « the task intent, recent user messages, the tool name and arguments, and project»-",
                "[-] « facts to OpenRouter and Typesafe (typesafe/jev-1.14)»-",
                "[-] «  the allow path is on: a call scored below 0.2 risk skips the LLM guardian; eve»-",
                "[-] «ry other call goes to it»-",
                "[-] «  to check real traffic before it acts, set `shadow = true` under [guardian.comp»-",
                "[-] «osition]; to turn the allow path off, set `allow = false` under [guardian.compos»-",
                "[-] «ition.params]»-",
                "[D] «y writes it · n skips»-",
            ]
        );
    }

    #[test]
    fn the_composition_offer_is_written_only_after_a_yes() {
        let mut prompt = CompositionPrompt::new(vec![candidate("local")]);
        assert!(press(&mut prompt, '2').is_none());
        assert!(press(&mut prompt, 'x').is_none());
        let offer = press(&mut prompt, 'y').unwrap().unwrap();
        assert_eq!(offer.account(), "local");
        assert_eq!(offer.posture(), Some(Posture::Fast));
    }

    #[test]
    fn several_accounts_are_asked_which_and_a_decline_writes_nothing() {
        let mut prompt = CompositionPrompt::new(vec![candidate("a"), candidate("b")]);
        assert!(press(&mut prompt, '3').is_none());
        assert!(press(&mut prompt, '2').is_none());
        assert!(press(&mut prompt, '1').is_none());
        let offer = press(&mut prompt, 'y').unwrap().unwrap();
        assert_eq!(
            (offer.account(), offer.posture()),
            ("b", Some(Posture::Safe))
        );

        for decline in ['n', '\u{1b}'] {
            let mut prompt = CompositionPrompt::new(vec![candidate("a")]);
            press(&mut prompt, '1');
            let key = if decline == 'n' {
                KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)
            } else {
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
            };
            let later = prompt.opened + Duration::from_millis(450);
            assert_eq!(
                prompt.handle_key_at(key, later).map(|o| o.is_none()),
                Some(true)
            );
        }
        let mut early = CompositionPrompt::new(vec![candidate("a")]);
        let y = KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE);
        assert!(early.handle_key_at(y, early.opened).is_none());
        assert_eq!(early.stage, Stage::Posture);
    }

    #[test]
    fn a_hosted_model_asks_no_posture_and_is_written_only_after_a_yes() {
        let mut prompt = CompositionPrompt::new(vec![hosted("or")]);
        assert_eq!(prompt.stage, Stage::Confirm);
        assert!(press(&mut prompt, '1').is_none());
        let body: Vec<String> = crate::overlay_view::render(
            &prompt.view_model(),
            120,
            20,
            &Theme::preset(Default::default()),
            false,
        )
        .0
        .iter()
        .map(|l| l.to_string())
        .collect();
        assert!(body.join("\n").contains("data leaves this machine"));
        let offer = press(&mut prompt, 'y').unwrap().unwrap();
        assert_eq!(
            offer,
            Offer::Jev {
                account: "or".into()
            }
        );

        let mut declined = CompositionPrompt::new(vec![hosted("or")]);
        assert_eq!(press(&mut declined, 'n'), Some(None));
    }

    #[test]
    fn the_posture_is_asked_only_of_a_local_model_among_several() {
        let mut prompt = CompositionPrompt::new(vec![hosted("or"), candidate("local")]);
        assert_eq!(prompt.stage, Stage::Account);
        assert!(press(&mut prompt, '1').is_none());
        assert_eq!(prompt.stage, Stage::Confirm);

        let mut local = CompositionPrompt::new(vec![hosted("or"), candidate("local")]);
        assert!(press(&mut local, '2').is_none());
        assert_eq!(local.stage, Stage::Posture);
    }
}
