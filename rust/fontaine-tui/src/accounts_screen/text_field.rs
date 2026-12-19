use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::input::typed_char;

/// What a key did to a text field; the caller decides what Cancel and Submit mean.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum FieldEvent {
    /// Esc.
    Cancel,
    /// Enter.
    Submit,
    /// Backspace, or a typed character the field accepted.
    Edited,
    /// Any other key, or a character the field refused.
    Ignored,
}

/// One line of typed text and the problem shown under it.
#[derive(Default)]
pub(super) struct TextField {
    pub(super) input: String,
    pub(super) error: Option<String>,
}

impl TextField {
    pub(super) fn new(input: impl Into<String>) -> TextField {
        TextField {
            input: input.into(),
            error: None,
        }
    }

    /// Backspace pops and clears the error; a char `accept` takes is pushed and clears the error.
    pub(super) fn key(&mut self, key: &KeyEvent, accept: impl Fn(char) -> bool) -> FieldEvent {
        let event = edit_text(&mut self.input, key, accept);
        if event == FieldEvent::Edited {
            self.error = None;
        }
        event
    }

    /// Pushes pasted text and clears the error.
    pub(super) fn paste(&mut self, text: &str) {
        self.input.push_str(text);
        self.error = None;
    }
}

/// The editing core over a bare string, for a field whose error lives elsewhere (the map
/// editor's name and value share the editor's error line).
pub(super) fn edit_text(
    input: &mut String,
    key: &KeyEvent,
    accept: impl Fn(char) -> bool,
) -> FieldEvent {
    match key.code {
        KeyCode::Esc => FieldEvent::Cancel,
        KeyCode::Enter => FieldEvent::Submit,
        // Backspace reports an edit even on an empty input: it still clears the error.
        KeyCode::Backspace => {
            input.pop();
            FieldEvent::Edited
        }
        _ => match is_text(key) {
            Some(c) if accept(c) => {
                input.push(c);
                FieldEvent::Edited
            }
            _ => FieldEvent::Ignored,
        },
    }
}

fn is_text(key: &KeyEvent) -> Option<char> {
    typed_char(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn field(input: &str, error: &str) -> TextField {
        TextField {
            input: input.to_string(),
            error: Some(error.to_string()),
        }
    }

    #[test]
    fn escape_cancels_and_enter_submits_without_touching_the_input() {
        let mut f = field("ab", "bad");
        assert_eq!(f.key(&key(KeyCode::Esc), |_| true), FieldEvent::Cancel);
        assert_eq!(f.key(&key(KeyCode::Enter), |_| true), FieldEvent::Submit);
        assert_eq!(f.input, "ab");
        assert_eq!(f.error.as_deref(), Some("bad"));
    }

    #[test]
    fn backspace_pops_and_clears_the_error_even_on_an_empty_input() {
        let mut f = field("ab", "bad");
        assert_eq!(
            f.key(&key(KeyCode::Backspace), |_| true),
            FieldEvent::Edited
        );
        assert_eq!((f.input.as_str(), f.error.as_deref()), ("a", None));
        let mut f = field("", "bad");
        assert_eq!(
            f.key(&key(KeyCode::Backspace), |_| true),
            FieldEvent::Edited
        );
        assert_eq!((f.input.as_str(), f.error.as_deref()), ("", None));
    }

    #[test]
    fn an_accepted_char_is_pushed_and_clears_the_error() {
        let mut f = field("a", "bad");
        assert_eq!(
            f.key(&key(KeyCode::Char('b')), |_| true),
            FieldEvent::Edited
        );
        assert_eq!((f.input.as_str(), f.error.as_deref()), ("ab", None));
    }

    #[test]
    fn a_refused_char_is_ignored_and_changes_nothing() {
        let mut f = field("1", "bad");
        assert_eq!(
            f.key(&key(KeyCode::Char('x')), |c| c.is_ascii_digit()),
            FieldEvent::Ignored
        );
        assert_eq!((f.input.as_str(), f.error.as_deref()), ("1", Some("bad")));
    }

    #[test]
    fn a_control_letter_is_ignored() {
        let mut f = field("", "bad");
        let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(f.key(&ctrl_a, |_| true), FieldEvent::Ignored);
        assert_eq!((f.input.as_str(), f.error.as_deref()), ("", Some("bad")));
        assert_eq!(f.key(&key(KeyCode::Tab), |_| true), FieldEvent::Ignored);
    }

    #[test]
    fn paste_appends_and_clears_the_error() {
        let mut f = field("a", "bad");
        f.paste("bc");
        assert_eq!((f.input.as_str(), f.error.as_deref()), ("abc", None));
    }

    #[test]
    fn edit_text_gives_the_same_events_on_a_bare_string() {
        let mut s = String::from("a");
        assert_eq!(
            edit_text(&mut s, &key(KeyCode::Esc), |_| true),
            FieldEvent::Cancel
        );
        assert_eq!(
            edit_text(&mut s, &key(KeyCode::Enter), |_| true),
            FieldEvent::Submit
        );
        assert_eq!(
            edit_text(&mut s, &key(KeyCode::Char('b')), |_| true),
            FieldEvent::Edited
        );
        assert_eq!(
            edit_text(&mut s, &key(KeyCode::Char(' ')), |c| !c.is_whitespace()),
            FieldEvent::Ignored
        );
        assert_eq!(
            edit_text(&mut s, &key(KeyCode::Backspace), |_| true),
            FieldEvent::Edited
        );
        assert_eq!(s, "a");
    }
}
