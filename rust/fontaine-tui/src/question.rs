//! The question dialog: the model's multiple-choice questions, one at a time, with an "Other" row
//! that takes the human's own words.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use fontaine_sdk::core::ledger::RemoteSender;

use fontaine_sdk::tools::ask_user::{Question, QuestionAnswer, QuestionReply};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use tokio::sync::oneshot;

use crate::confirm_prompt::ANSWER_GRACE;
use crate::input::{InputBuffer, typed_char, wrap};
use crate::picker::ListCursor;
use crate::theme::Theme;

pub const OTHER_PROMPT: &str = "Other: ";

/// The model wrote every string here; control characters would move the cursor or recolor the
/// screen.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect()
}

/// `clean` for text that keeps its line breaks, such as a server's message: a tab becomes a
/// space and every other control character goes.
pub(crate) fn clean_multiline(text: &str) -> String {
    text.chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| *c == '\n' || !c.is_control())
        .collect()
}

pub struct QuestionPanel {
    pub agent: String,
    /// Set by the app; tells two consecutive dialogs apart.
    pub(crate) id: u64,
    questions: Vec<Question>,
    reply: Option<oneshot::Sender<QuestionReply>>,
    /// Where the answering device is left for the approver that waits on the reply.
    attribution: Option<Arc<Mutex<Option<RemoteSender>>>>,
    /// Every device that answered a sub-question, one per node, so a panel finished by the host
    /// or another device still credits the first of them.
    contributors: Vec<RemoteSender>,
    current: usize,
    answers: Vec<QuestionAnswer>,
    /// The highlighted row: the options, then "Other". The highlight is the mode: on the
    /// "Other" row every printable key edits the field, anywhere else the keys navigate.
    selected: ListCursor,
    checked: Vec<bool>,
    other: InputBuffer,
    opened: Instant,
}

impl QuestionPanel {
    pub fn new(
        agent: String,
        questions: Vec<Question>,
        reply: oneshot::Sender<QuestionReply>,
    ) -> QuestionPanel {
        let checked = vec![false; questions.first().map_or(0, |q| q.options.len())];
        QuestionPanel {
            agent,
            id: 0,
            questions,
            reply: Some(reply),
            attribution: None,
            contributors: Vec::new(),
            current: 0,
            answers: Vec::new(),
            selected: ListCursor::default(),
            checked,
            other: InputBuffer::default(),
            opened: Instant::now(),
        }
    }

    pub(crate) fn with_attribution(
        mut self,
        slot: Arc<Mutex<Option<RemoteSender>>>,
    ) -> QuestionPanel {
        self.attribution = Some(slot);
        self
    }

    /// Whether nobody waits for the answer any more, such as when the turn was cut short.
    pub fn is_closed(&self) -> bool {
        self.reply.as_ref().is_none_or(oneshot::Sender::is_closed)
    }

    /// The question dialog keeps its text inline on the "Other" row; there is no separate
    /// input field drawn below the overlay.
    pub fn field(&self) -> Option<(&'static str, String)> {
        None
    }

    /// Hands the reply to the waiting tool call. A reply nobody waits for is dropped.
    pub fn reply(&mut self, reply: QuestionReply) {
        self.reply_by(reply, None);
    }

    /// `reply` naming the device that answered, which the harness records.
    pub(crate) fn reply_by(&mut self, reply: QuestionReply, by: Option<RemoteSender>) {
        if let Some(by) = by {
            self.note_device(by);
        }
        if let Some(sender) = self.reply.take() {
            if let Some(slot) = &self.attribution {
                *fontaine_sdk::tools::lock::lock(slot, "answering device") =
                    self.contributors.first().cloned();
            }
            let _ = sender.send(reply);
        }
    }

    /// Remembers a device that answered a sub-question of a panel that is still open.
    pub(crate) fn note_device(&mut self, by: RemoteSender) {
        if !self.contributors.iter().any(|known| known.node == by.node) {
            self.contributors.push(by);
        }
    }

    /// Lets a test answer at once instead of waiting out the grace period.
    #[cfg(test)]
    pub(crate) fn settle(&mut self) {
        self.opened = self
            .opened
            .checked_sub(ANSWER_GRACE * 2)
            .unwrap_or(self.opened);
    }

    fn question(&self) -> &Question {
        &self.questions[self.current]
    }

    fn rows(&self) -> usize {
        self.question().options.len() + 1
    }

    fn on_other_row(&self) -> bool {
        self.selected.get() == self.question().options.len()
    }

    /// Whether the person has typed into "Other" or checked a box, which an answer would eat.
    pub(crate) fn is_mid_edit(&self) -> bool {
        self.other_text().is_some() || self.checked.iter().any(|on| *on)
    }

    pub(crate) fn all_questions(&self) -> &[Question] {
        &self.questions
    }

    /// Which question of the panel is showing, from 0.
    pub(crate) fn current_index(&self) -> usize {
        self.current
    }

    /// The reply a device gives by naming one option of the question it saw. A reply for another
    /// sub-question, or made against another set of options, is refused: it was meant for a
    /// panel that has since moved on. The "Other" row is the person's own. `Ok(None)` is an
    /// answer that moved the panel on to its next question.
    pub(crate) fn device_reply(
        &mut self,
        index: usize,
        options: &[String],
        reply: &str,
    ) -> Result<Option<QuestionReply>, crate::app::DeviceRefusal> {
        use crate::app::DeviceRefusal;
        if self.is_mid_edit() {
            return Err(DeviceRefusal::LocalInput);
        }
        let shown: Vec<&str> = self
            .question()
            .options
            .iter()
            .map(|option| option.label.as_str())
            .collect();
        if index != self.current || options.iter().map(String::as_str).ne(shown.iter().copied()) {
            return Err(DeviceRefusal::Stale);
        }
        let said = reply.trim().to_lowercase();
        let row = self
            .question()
            .options
            .iter()
            .position(|option| option.label.trim().to_lowercase() == said)
            .ok_or(DeviceRefusal::NotOffered)?;
        self.selected.set(row);
        if self.question().multi_select {
            self.checked = vec![false; self.question().options.len()];
            self.checked[row] = true;
        }
        Ok(self.confirm())
    }

    /// Adds pasted text to the answer field and selects the "Other" row.
    pub fn handle_paste(&mut self, text: &str) {
        let text = clean(text);
        if text.is_empty() {
            return;
        }
        self.selected.set(self.question().options.len());
        self.other.insert_str(&text);
    }

    /// Handles a key; the reply comes back once the human has answered every question or
    /// cancelled the call.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<QuestionReply> {
        self.handle_key_at(key, Instant::now())
    }

    /// `handle_key` with the clock supplied.
    pub fn handle_key_at(&mut self, key: KeyEvent, now: Instant) -> Option<QuestionReply> {
        // Navigation works at once; only the keys that answer or type wait.
        let answers = matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char(_));
        if answers
            && (key.kind == KeyEventKind::Repeat
                || now.saturating_duration_since(self.opened) < ANSWER_GRACE)
        {
            return None;
        }
        let rows = self.rows();
        let options = rows - 1;
        if self.on_other_row() {
            // The highlight is the mode: everything except the keys that leave the row or
            // answer goes to the field, Ctrl/Alt-modified keys included.
            match key.code {
                KeyCode::Enter => return self.confirm(),
                KeyCode::Esc => self.selected.set(0),
                KeyCode::Up => self.selected.step(rows, true),
                KeyCode::Down | KeyCode::Tab => self.selected.step(rows, false),
                _ => {
                    self.other.handle_key(key);
                }
            }
            return None;
        }
        match key.code {
            KeyCode::Esc => return Some(QuestionReply::Declined),
            KeyCode::Up => self.selected.step(rows, true),
            KeyCode::Down | KeyCode::Tab => self.selected.step(rows, false),
            KeyCode::Enter => return self.confirm(),
            KeyCode::Char(_) => {
                let c = typed_char(&key)?;
                match c {
                    'k' => self.selected.step(rows, true),
                    'j' => self.selected.step(rows, false),
                    ' ' if self.question().multi_select => {
                        let at = self.selected.get();
                        self.checked[at] = !self.checked[at];
                    }
                    '1'..='9' => {
                        let row = usize::from(c as u8 - b'1');
                        if row < rows {
                            self.selected.set(row);
                        }
                    }
                    _ => {
                        // Typing anywhere drops into the field: the highlight follows to the
                        // "Other" row and the character starts the answer.
                        self.selected.set(options);
                        self.other.insert(c);
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn confirm(&mut self) -> Option<QuestionReply> {
        if self.on_other_row() {
            let text = self.other_text()?;
            return if self.question().multi_select {
                self.finish(self.chosen(), Some(text))
            } else {
                self.finish(Vec::new(), Some(text))
            };
        }
        // Text typed alongside a chosen option rides along as a note on that choice.
        let note = self.other_text();
        if self.question().multi_select {
            return self.finish(self.chosen(), note);
        }
        let label = self.question().options[self.selected.get()].label.clone();
        self.finish(vec![label], note)
    }

    fn other_text(&self) -> Option<String> {
        let text = self.other.text();
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_string())
    }

    fn chosen(&self) -> Vec<String> {
        self.question()
            .options
            .iter()
            .zip(&self.checked)
            .filter(|(_, on)| **on)
            .map(|(option, _)| option.label.clone())
            .collect()
    }

    /// Records the answer to the current question and moves on. An answer needs at least one
    /// selected label or some typed text, so an empty multi-select answer is ignored.
    fn finish(&mut self, selected: Vec<String>, other: Option<String>) -> Option<QuestionReply> {
        if selected.is_empty() && other.is_none() {
            return None;
        }
        self.answers.push(QuestionAnswer {
            question: self.question().question.clone(),
            selected,
            other,
        });
        if self.current + 1 == self.questions.len() {
            return Some(QuestionReply::Answered(std::mem::take(&mut self.answers)));
        }
        self.current += 1;
        self.selected.set(0);
        self.checked = vec![false; self.question().options.len()];
        self.other = InputBuffer::default();
        None
    }

    /// The question and its options, windowed to `max_rows` around the highlighted option.
    pub fn body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let question = self.question();
        let mut head = vec![Line::styled(
            format!(
                "[{}] question {} of {}",
                clean(&question.header),
                self.current + 1,
                self.questions.len()
            ),
            bold.fg(theme.heading),
        )];
        for piece in wrap(&clean(&question.question), width) {
            head.push(Line::styled(piece, bold));
        }
        let max_rows = max_rows.max(1);
        head.truncate(max_rows.saturating_sub(3).max(1));

        let mut rows: Vec<Line<'static>> = Vec::new();
        let (mut sel_start, mut sel_end) = (0, 0);
        let options = question.options.len();
        for row in 0..=options {
            let selected = row == self.selected.get();
            if selected {
                sel_start = rows.len();
            }
            let mark = if row == options {
                String::new()
            } else if question.multi_select {
                format!("[{}] ", if self.checked[row] { 'x' } else { ' ' })
            } else {
                String::new()
            };
            let label = if row == options {
                // The field is always on the "Other" row; the caret shows only while the
                // highlight sits there.
                let caret = if selected { "▏" } else { "" };
                format!("{OTHER_PROMPT}{}{caret}", self.other.text())
            } else {
                clean(&question.options[row].label)
            };
            let style = if selected {
                bold.add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            let text = format!("{}. {mark}{label}", row + 1);
            // The continuation prefix is 3 columns, and the overlay clips rather than wraps.
            for (i, piece) in wrap(&text, width.saturating_sub(3).max(1))
                .into_iter()
                .enumerate()
            {
                rows.push(Line::styled(
                    if i == 0 { piece } else { format!("   {piece}") },
                    style,
                ));
            }
            if row < options {
                let description = clean(&question.options[row].description);
                let indent = "   ";
                for piece in wrap(&description, width.saturating_sub(indent.len()).max(1)) {
                    rows.push(Line::styled(format!("{indent}{piece}"), dim));
                }
            }
            if selected {
                sel_end = rows.len();
            }
        }

        let window = max_rows.saturating_sub(head.len()).max(1);
        if rows.len() > window {
            let mut start = sel_end.saturating_sub(window);
            start = start.min(sel_start);
            rows = rows.into_iter().skip(start).take(window).collect();
        }
        head.extend(rows);
        head
    }

    pub fn footer(&self) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        if self.on_other_row() {
            return vec![Line::styled(
                "Enter confirms your words · Esc back to the options",
                dim,
            )];
        }
        if self.question().multi_select {
            vec![Line::styled(
                "type to answer in your own words · ↑/↓ or number move · Space toggles · Enter confirms · Esc declines",
                dim,
            )]
        } else {
            vec![Line::styled(
                "type to answer in your own words · ↑/↓ or number move · Enter chooses · Esc declines",
                dim,
            )]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_sdk::tools::ask_user::QuestionOption;
    use ratatui::crossterm::event::KeyModifiers;

    fn option(label: &str) -> QuestionOption {
        QuestionOption {
            label: label.into(),
            description: format!("what {label} means"),
        }
    }

    fn question(text: &str, multi: bool) -> Question {
        Question {
            question: text.into(),
            header: "Pick".into(),
            options: vec![option("a"), option("b"), option("c")],
            multi_select: multi,
        }
    }

    fn panel(questions: Vec<Question>) -> (QuestionPanel, oneshot::Receiver<QuestionReply>) {
        let (tx, rx) = oneshot::channel();
        (QuestionPanel::new("root".into(), questions, tx), rx)
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn press(panel: &mut QuestionPanel, code: KeyCode) -> Option<QuestionReply> {
        let later = panel.opened + ANSWER_GRACE;
        panel.handle_key_at(key(code), later)
    }

    fn type_text(panel: &mut QuestionPanel, text: &str) {
        for c in text.chars() {
            press(panel, KeyCode::Char(c));
        }
    }

    fn answered(question: &str, selected: &[&str], other: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question: question.into(),
            selected: selected.iter().map(|s| s.to_string()).collect(),
            other: other.map(str::to_string),
        }
    }

    #[test]
    fn navigation_wraps_and_numbers_jump() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        press(&mut panel, KeyCode::Up);
        assert_eq!(panel.selected.get(), 3, "wraps to the Other row");
        press(&mut panel, KeyCode::Down);
        assert_eq!(panel.selected.get(), 0);
        press(&mut panel, KeyCode::Char('3'));
        assert_eq!(panel.selected.get(), 2);
        press(&mut panel, KeyCode::Char('9'));
        assert_eq!(
            panel.selected.get(),
            2,
            "a number past the last row is ignored"
        );
    }

    #[test]
    fn enter_chooses_in_single_select() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        press(&mut panel, KeyCode::Down);
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered("Q?", &["b"], None)]))
        );
    }

    #[test]
    fn multi_select_toggles_and_needs_a_choice() {
        let (mut panel, _rx) = panel(vec![question("Q?", true)]);
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            None,
            "nothing chosen yet"
        );
        press(&mut panel, KeyCode::Char(' '));
        press(&mut panel, KeyCode::Down);
        press(&mut panel, KeyCode::Down);
        press(&mut panel, KeyCode::Char(' '));
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered(
                "Q?",
                &["a", "c"],
                None
            )]))
        );
    }

    #[test]
    fn toggling_twice_unchecks() {
        let (mut panel, _rx) = panel(vec![question("Q?", true)]);
        press(&mut panel, KeyCode::Char(' '));
        press(&mut panel, KeyCode::Char(' '));
        assert_eq!(press(&mut panel, KeyCode::Enter), None);
    }

    #[test]
    fn typing_jumps_to_the_other_row_and_starts_the_answer() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        press(&mut panel, KeyCode::Char('m'));
        assert_eq!(
            panel.selected.get(),
            3,
            "the highlight follows the typed character"
        );
        type_text(&mut panel, "y own");
        assert_eq!(panel.other.text(), "my own");
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered(
                "Q?",
                &[],
                Some("my own")
            )]))
        );
    }

    #[test]
    fn paste_selects_other_appends_and_cleans_controls() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        panel.handle_paste("ignored?\r\n\t\u{7}tail");
        assert_eq!(panel.selected.get(), 3);
        assert_eq!(panel.other.text(), "ignored?  tail");
        panel.handle_paste("more");
        assert_eq!(panel.other.text(), "ignored?  tailmore");
    }

    #[test]
    fn an_empty_cleaned_paste_does_not_move_the_highlight() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        panel.selected.set(1);
        panel.handle_paste("\r\u{7}\u{1b}");
        assert_eq!(panel.selected.get(), 1);
        assert!(panel.other.is_empty());
    }

    #[test]
    fn a_paste_on_an_option_row_moves_to_other_but_keeps_multi_select_toggles() {
        let (mut panel, _rx) = panel(vec![question("Q?", true)]);
        panel.checked[1] = true;
        panel.selected.set(0);
        panel.handle_paste("note");
        assert_eq!(panel.selected.get(), 3);
        assert_eq!(panel.other.text(), "note");
        assert_eq!(panel.checked, [false, true, false]);
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered(
                "Q?",
                &["b"],
                Some("note")
            )]))
        );
    }

    #[test]
    fn bound_keys_keep_their_meaning_on_option_rows() {
        let (mut panel, _rx) = panel(vec![question("Q?", true)]);
        press(&mut panel, KeyCode::Char('j'));
        assert_eq!(panel.selected.get(), 1, "j still moves down");
        press(&mut panel, KeyCode::Char('k'));
        assert_eq!(panel.selected.get(), 0, "k still moves up");
        press(&mut panel, KeyCode::Char('2'));
        assert_eq!(panel.selected.get(), 1, "digits still jump");
        press(&mut panel, KeyCode::Char(' '));
        assert!(panel.checked[1], "Space still toggles");
        assert!(panel.other.is_empty(), "no text was typed");
    }

    #[test]
    fn digits_typed_on_the_other_row_stay_in_the_text() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        press(&mut panel, KeyCode::Up);
        assert_eq!(panel.selected.get(), 3);
        type_text(&mut panel, "42 jk");
        assert_eq!(
            panel.selected.get(),
            3,
            "digits and letters do not navigate here"
        );
        assert_eq!(panel.other.text(), "42 jk");
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered(
                "Q?",
                &[],
                Some("42 jk")
            )]))
        );
    }

    #[test]
    fn text_typed_alongside_a_choice_rides_as_a_note() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        type_text(&mut panel, "only if small");
        assert_eq!(panel.selected.get(), 3);
        press(&mut panel, KeyCode::Up);
        press(&mut panel, KeyCode::Up);
        press(&mut panel, KeyCode::Up);
        assert_eq!(panel.selected.get(), 0);
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered(
                "Q?",
                &["a"],
                Some("only if small")
            )]))
        );
    }

    #[test]
    fn other_takes_typed_text() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        press(&mut panel, KeyCode::Up);
        assert_eq!(panel.selected.get(), 3);
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            None,
            "empty text is not an answer"
        );
        type_text(&mut panel, "my own");
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered(
                "Q?",
                &[],
                Some("my own")
            )]))
        );
    }

    #[test]
    fn enter_on_the_other_row_with_an_empty_field_does_nothing() {
        let (mut panel, _rx) = panel(vec![question("Q?", true)]);
        press(&mut panel, KeyCode::Char(' '));
        press(&mut panel, KeyCode::Up);
        assert_eq!(panel.selected.get(), 3);
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            None,
            "even toggled options are not submitted from the Other row"
        );
        // The toggled selection submits from an option row instead.
        press(&mut panel, KeyCode::Up);
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered("Q?", &["a"], None)]))
        );
    }

    #[test]
    fn multi_select_combines_labels_with_other() {
        let (mut panel, _rx) = panel(vec![question("Q?", true)]);
        press(&mut panel, KeyCode::Char(' '));
        press(&mut panel, KeyCode::Up);
        assert_eq!(panel.selected.get(), 3);
        type_text(&mut panel, "extra");
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![answered(
                "Q?",
                &["a"],
                Some("extra")
            )]))
        );
    }

    #[test]
    fn esc_leaves_the_other_row_and_keeps_the_text() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        press(&mut panel, KeyCode::Char('x'));
        assert_eq!(panel.selected.get(), 3);
        assert_eq!(press(&mut panel, KeyCode::Esc), None);
        assert_eq!(
            panel.selected.get(),
            0,
            "Esc moves the highlight back to the options"
        );
        assert_eq!(panel.other.text(), "x", "the text stays for a later answer");
        assert_eq!(
            press(&mut panel, KeyCode::Esc),
            Some(QuestionReply::Declined)
        );
    }

    #[test]
    fn answers_advance_and_a_decline_discards_them() {
        let (mut panel, _rx) = panel(vec![question("One?", false), question("Two?", false)]);
        assert_eq!(press(&mut panel, KeyCode::Enter), None);
        assert_eq!(panel.current, 1);
        assert_eq!(panel.selected.get(), 0);
        assert_eq!(
            press(&mut panel, KeyCode::Esc),
            Some(QuestionReply::Declined)
        );

        let (mut panel, _rx) = self::panel(vec![question("One?", false), question("Two?", false)]);
        press(&mut panel, KeyCode::Enter);
        press(&mut panel, KeyCode::Down);
        assert_eq!(
            press(&mut panel, KeyCode::Enter),
            Some(QuestionReply::Answered(vec![
                answered("One?", &["a"], None),
                answered("Two?", &["b"], None),
            ]))
        );
    }

    #[test]
    fn keys_inside_the_grace_period_do_not_answer() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        let opened = panel.opened;
        assert_eq!(panel.handle_key_at(key(KeyCode::Enter), opened), None);
        assert_eq!(panel.handle_key_at(key(KeyCode::Esc), opened), None);
        assert_eq!(panel.handle_key_at(key(KeyCode::Char('2')), opened), None);
        assert_eq!(panel.selected.get(), 0);
        assert!(
            panel.other.is_empty(),
            "a character inside the grace period does not reach the field"
        );
        // Arrows are navigation, not answers.
        panel.handle_key_at(key(KeyCode::Down), opened);
        assert_eq!(panel.selected.get(), 1);
        let mut repeat = key(KeyCode::Enter);
        repeat.kind = KeyEventKind::Repeat;
        assert_eq!(panel.handle_key_at(repeat, opened + ANSWER_GRACE), None);
    }

    #[test]
    fn a_dropped_sender_closes_the_panel() {
        let (panel, rx) = panel(vec![question("Q?", false)]);
        assert!(!panel.is_closed());
        drop(rx);
        assert!(panel.is_closed());
    }

    fn device(node: &str) -> RemoteSender {
        RemoteSender {
            node: node.into(),
            message_id: "m".into(),
        }
    }

    fn slotted(questions: Vec<Question>) -> (QuestionPanel, Arc<Mutex<Option<RemoteSender>>>) {
        let (panel, _rx) = panel(questions);
        let slot = Arc::new(Mutex::new(None));
        (panel.with_attribution(slot.clone()), slot)
    }

    #[test]
    fn a_device_answer_to_an_earlier_question_is_credited_when_the_host_finishes() {
        let (mut panel, slot) = slotted(vec![question("One?", false), question("Two?", false)]);
        let options: Vec<String> = vec!["a".into(), "b".into(), "c".into()];
        assert_eq!(panel.device_reply(0, &options, "a"), Ok(None));
        panel.note_device(device("phone"));
        panel.settle();
        let reply = press(&mut panel, KeyCode::Enter).expect("the host finishes");
        panel.reply(reply);
        assert_eq!(
            slot.lock().unwrap().as_ref().map(|d| d.node.as_str()),
            Some("phone")
        );
    }

    #[test]
    fn a_device_answer_to_the_last_question_is_credited_after_a_host_answer() {
        let (mut panel, slot) = slotted(vec![question("One?", false), question("Two?", false)]);
        assert_eq!(press(&mut panel, KeyCode::Enter), None);
        let options: Vec<String> = vec!["a".into(), "b".into(), "c".into()];
        let reply = panel
            .device_reply(1, &options, "b")
            .unwrap()
            .expect("the last answer");
        panel.reply_by(reply, Some(device("phone")));
        assert_eq!(
            slot.lock().unwrap().as_ref().map(|d| d.node.as_str()),
            Some("phone")
        );
    }

    #[test]
    fn a_reply_reaches_the_waiting_call() {
        let (mut panel, mut rx) = panel(vec![question("Q?", false)]);
        panel.reply(QuestionReply::Declined);
        assert_eq!(rx.try_recv().unwrap(), QuestionReply::Declined);
    }

    #[test]
    fn a_short_window_keeps_the_selected_option_visible() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        let theme = Theme::default();
        for target in 0..4 {
            panel.selected.set(target);
            let body = panel.body(40, 6, &theme);
            assert!(body.len() <= 6, "{} rows", body.len());
            let shown: Vec<String> = body
                .iter()
                .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            let label = if target == 3 {
                "Other"
            } else {
                ["a", "b", "c"][target]
            };
            assert!(
                shown.iter().any(|row| row.starts_with(&format!("{}. ", target + 1)) && row.contains(label)),
                "option {target} is visible in {shown:?}"
            );
        }
    }

    #[test]
    fn wrapped_labels_fit_the_width() {
        let mut q = question("Q?", true);
        q.options[0].label = "a very long option label that has to wrap over several rows".into();
        let (panel, _rx) = panel(vec![q]);
        for line in panel.body(30, 40, &Theme::default()) {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(text.chars().count() <= 30, "{text:?} is too wide");
        }
    }

    #[test]
    fn the_caret_shows_only_while_the_other_row_is_highlighted() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        let text = |panel: &QuestionPanel| -> Vec<String> {
            panel
                .body(40, 20, &Theme::default())
                .iter()
                .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        assert!(
            !text(&panel).iter().any(|row| row.contains('▏')),
            "no caret before the field is highlighted"
        );
        press(&mut panel, KeyCode::Char('x'));
        assert!(
            text(&panel).iter().any(|row| row.contains("Other: x▏")),
            "the caret follows the typed text on the Other row"
        );
        press(&mut panel, KeyCode::Up);
        assert!(
            text(&panel)
                .iter()
                .any(|row| row.contains("Other: x") && !row.contains('▏')),
            "leaving the row keeps the text but drops the caret"
        );
    }

    #[test]
    fn the_inline_field_wraps_within_the_row_width() {
        let (mut panel, _rx) = panel(vec![question("Q?", false)]);
        type_text(
            &mut panel,
            "a very long custom answer that has to wrap over several rows",
        );
        let rows: Vec<String> = panel
            .body(30, 40, &Theme::default())
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        for row in &rows {
            assert!(row.chars().count() <= 30, "{row:?} is too wide");
        }
        assert!(
            rows.iter().any(|row| row.contains("Other: a very")),
            "the field opens on the Other row: {rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.ends_with('▏')),
            "the caret lands on the last wrapped piece: {rows:?}"
        );
    }

    #[test]
    fn model_written_control_characters_are_not_drawn() {
        let mut q = question("Q?\u{1b}[31m", false);
        q.options[0].label = "a\u{7}".into();
        let (panel, _rx) = panel(vec![q]);
        let body = panel.body(40, 20, &Theme::default());
        for line in body {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(!text.chars().any(char::is_control), "{text:?}");
        }
    }

    #[test]
    fn an_altgr_character_starts_the_other_answer() {
        crate::input::with_altgr(true, || {
            let (mut panel, _rx) = panel(vec![question("Q?", false)]);
            let later = panel.opened + ANSWER_GRACE;
            panel.handle_key_at(
                KeyEvent::new(
                    KeyCode::Char('@'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT,
                ),
                later,
            );
            assert_eq!(panel.selected.get(), 3);
            assert_eq!(panel.other.text(), "@");
        });
    }
}
