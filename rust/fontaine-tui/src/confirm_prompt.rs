//! The y/n confirmations that share one shape: a heading, some wrapped text and a one-line
//! footer. Each kind lives in its own module as a constructor that supplies only its words.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::overlay_view::{OverlayView, OverlayWidget, PromptBlock, PromptView};

/// Keys typed ahead must not answer a prompt that appears under them.
pub(crate) const ANSWER_GRACE: Duration = Duration::from_millis(400);

pub enum Block {
    Text(String),
    Bold(String),
}

pub struct ConfirmPrompt {
    /// Set by the app; tells two consecutive prompts apart.
    pub(crate) id: u64,
    opened: Instant,
    heading: String,
    blocks: Vec<Block>,
    footer: &'static str,
    /// Rows shown before the rest is replaced by a pointer to the transcript.
    max_rows: Option<usize>,
}

impl ConfirmPrompt {
    pub fn new(heading: String, blocks: Vec<Block>, footer: &'static str) -> ConfirmPrompt {
        ConfirmPrompt {
            id: 0,
            opened: Instant::now(),
            heading,
            blocks,
            footer,
            max_rows: None,
        }
    }

    pub fn with_max_rows(mut self, rows: usize) -> ConfirmPrompt {
        self.max_rows = Some(rows);
        self
    }

    pub fn handle_key_at(&mut self, key: KeyEvent, now: Instant) -> Option<bool> {
        if key.kind != KeyEventKind::Press
            || now.saturating_duration_since(self.opened) < ANSWER_GRACE
            || key.modifiers.contains(KeyModifiers::CONTROL)
        {
            return None;
        }
        match key.code {
            KeyCode::Char('y') => Some(true),
            KeyCode::Char('n') | KeyCode::Esc => Some(false),
            _ => None,
        }
    }
}

impl OverlayWidget for ConfirmPrompt {
    /// `Some(true)` is a yes, `Some(false)` a no.
    type Key = Option<bool>;

    fn handle_key(&mut self, key: KeyEvent) -> Option<bool> {
        self.handle_key_at(key, Instant::now())
    }

    fn view_model(&self) -> OverlayView {
        OverlayView::Prompt(PromptView {
            heading: self.heading.clone(),
            blocks: self
                .blocks
                .iter()
                .map(|block| match block {
                    Block::Text(text) => PromptBlock {
                        text: text.clone(),
                        bold: false,
                    },
                    Block::Bold(text) => PromptBlock {
                        text: text.clone(),
                        bold: true,
                    },
                })
                .collect(),
            shown_rows: self.max_rows,
            keys: self.footer.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay_view::{dump, render};
    use crate::theme::Theme;
    use ratatui::style::Modifier;
    use ratatui::text::Line;

    fn rows(lines: Vec<Line<'static>>) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    fn theme() -> Theme {
        Theme::preset(Default::default())
    }

    #[test]
    fn only_y_says_yes_and_not_before_the_grace_period() {
        let mut prompt = ConfirmPrompt::new("h".into(), Vec::new(), "f");
        let y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        let opened = prompt.opened;
        assert_eq!(prompt.handle_key_at(y, opened), None);
        let later = opened + ANSWER_GRACE;
        assert_eq!(prompt.handle_key_at(y, later), Some(true));
        for no in [KeyCode::Char('n'), KeyCode::Esc] {
            let key = KeyEvent::new(no, KeyModifiers::NONE);
            assert_eq!(prompt.handle_key_at(key, later), Some(false));
        }
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(prompt.handle_key_at(enter, later), None);
        let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert_eq!(prompt.handle_key_at(ctrl_y, later), None);
    }

    #[test]
    fn text_is_plain_and_bold_is_bold_after_the_heading() {
        let prompt = ConfirmPrompt::new(
            "Heading".into(),
            vec![
                Block::Text("plain".into()),
                Block::Text(String::new()),
                Block::Bold("strong".into()),
            ],
            "footer",
        );
        let (body, footer) = render(&prompt.view_model(), 80, 20, &theme(), false);
        assert_eq!(rows(body.clone()), ["Heading", "plain", "", "strong"]);
        assert!(body[0].style.add_modifier.contains(Modifier::BOLD));
        assert!(!body[1].style.add_modifier.contains(Modifier::BOLD));
        assert!(body[3].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(rows(footer), ["footer"]);
    }

    fn body_of(prompt: &ConfirmPrompt, width: usize) -> Vec<Line<'static>> {
        render(&prompt.view_model(), width, 20, &theme(), false).0
    }

    fn footer_of(prompt: &ConfirmPrompt) -> Vec<Line<'static>> {
        render(&prompt.view_model(), 80, 20, &theme(), false).1
    }

    fn mixed() -> ConfirmPrompt {
        ConfirmPrompt::new(
            "Heading".into(),
            vec![
                Block::Text("plain words".into()),
                Block::Text(String::new()),
                Block::Bold("strong words".into()),
            ],
            "footer",
        )
    }

    fn drawn_exactly(prompt: &ConfirmPrompt, width: usize) -> Vec<String> {
        let t = theme();
        let (body, footer) = render(&prompt.view_model(), width, 20, &t, false);
        let mut out = dump(&body, &t);
        out.extend(dump(&footer, &t));
        out
    }

    #[test]
    fn a_prompt_is_drawn_exactly() {
        assert_eq!(
            drawn_exactly(&mixed(), 80),
            [
                "[BH] «Heading»-",
                "[-] «plain words»-",
                "[-] ",
                "[B] «strong words»-",
                "[D] «footer»-"
            ]
        );
    }

    #[test]
    fn a_narrow_prompt_wraps_its_blocks() {
        assert_eq!(
            drawn_exactly(&mixed(), 6),
            [
                "[BH] «Heading»-",
                "[-] «plain »-",
                "[-] «words»-",
                "[-] ",
                "[B] «strong»-",
                "[B] « words»-",
                "[D] «footer»-"
            ]
        );
    }

    #[test]
    fn a_row_budget_cuts_wrapped_pieces_and_counts_the_rest() {
        let p = mixed().with_max_rows(2);
        assert_eq!(
            drawn_exactly(&p, 6),
            [
                "[BH] «Heading»-",
                "[-] «plain »-",
                "[-] «words»-",
                "[D] «… 3 more lines; the whole list is in the transcript above»-",
                "[D] «footer»-"
            ]
        );
    }

    #[test]
    fn a_long_review_is_cut_with_a_pointer_to_the_transcript() {
        let review = (0..40)
            .map(|i| format!("  - entry {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = crate::setup_prompt::new(review, 40);
        let body = body_of(&prompt, 80);
        let cut = 40 - crate::setup_prompt::BODY_ROWS;
        assert_eq!(body.len(), 1 + crate::setup_prompt::BODY_ROWS + 1);
        assert!(
            body.last()
                .unwrap()
                .to_string()
                .contains(&format!("{cut} more lines"))
        );
    }

    #[test]
    fn the_constructors_say_their_own_words() {
        let server = crate::server_prompt::new("gh", "gh-mcp stdio");
        let body = rows(body_of(&server, 300));
        assert_eq!(body[0], "Start the MCP server `gh`?");
        assert!(body[1].starts_with("This repository defines it."));
        assert_eq!(body[2], "gh-mcp stdio");
        assert_eq!(
            rows(footer_of(&server)),
            ["y starts it and remembers the answer for this definition · n leaves it off"]
        );

        let guardian = crate::guardian_prompt::new();
        let body = rows(body_of(&guardian, 300));
        assert_eq!(body[0], "Turn the guardian off for this session?");
        assert!(body[1].ends_with("This is a development escape hatch."));
        assert_eq!(
            rows(footer_of(&guardian)),
            ["y turns it off · n leaves it on"]
        );

        let setup = crate::setup_prompt::new("a\nb".into(), 2);
        assert_eq!(
            rows(body_of(&setup, 80)),
            ["Save these 2 proposals from the repository scan?", "a", "b"]
        );
        assert_eq!(rows(footer_of(&setup)), ["y saves them · n discards them"]);

        let skill = fontaine_sdk::core::extensions::Skill {
            name: "p:pr".into(),
            description: "d".into(),
            body: String::new(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            allowed_tools: Vec::new(),
            declared_tools: Vec::new(),
            var_entries: Vec::new(),
            plugin_root: None,
            digest: "sha256:new".into(),
            scope: fontaine_sdk::core::extensions::Scope::User,
            path: "/c/pr/SKILL.md".into(),
        };
        let trust = crate::skill_trust_prompt::new(
            &skill,
            None,
            crate::skill_trust_prompt::SkillTrustFooter::Command,
        );
        let body = rows(body_of(&trust, 300));
        assert_eq!(body[0], "Honour the allowed-tools of p:pr?");
        assert_eq!(body[4], "");
        assert_eq!(
            rows(footer_of(&trust)),
            ["y trusts it · n leaves it as it is"]
        );
    }
}
