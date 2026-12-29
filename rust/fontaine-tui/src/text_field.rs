use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::input::typed_char;

/// What a key did to a text field; the caller decides what Cancel and Submit mean.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FieldEvent {
    /// Esc.
    Cancel,
    /// Enter.
    Submit,
    /// Backspace, Delete, or a typed character the field accepted.
    Edited,
    /// Any other key, or a character the field refused.
    Ignored,
}

/// One line of typed text, where the caret sits in it, and the problem shown under it.
#[derive(Default)]
pub(crate) struct TextField {
    pub(crate) input: String,
    /// A char index, so multi-byte text and AltGr characters stay safe.
    pub(crate) cursor: usize,
    pub(crate) error: Option<String>,
}

impl TextField {
    pub(crate) fn new(input: impl Into<String>) -> TextField {
        let input = input.into();
        let cursor = input.chars().count();
        TextField {
            input,
            cursor,
            error: None,
        }
    }

    /// An edit around the caret clears the error; moving the caret does not.
    pub(crate) fn key(&mut self, key: &KeyEvent, accept: impl Fn(char) -> bool) -> FieldEvent {
        let event = edit_text(&mut self.input, &mut self.cursor, key, accept);
        if event == FieldEvent::Edited {
            self.error = None;
        }
        event
    }

    /// Inserts pasted text at the caret and clears the error.
    pub(crate) fn paste(&mut self, text: &str) {
        let byte = byte_index(&self.input, self.cursor);
        self.input.insert_str(byte, text);
        self.cursor += text.chars().count();
        self.error = None;
    }
}

/// `text` with a caret glyph at the char index `at`, clamped to the text's length.
pub(crate) fn caret(text: &str, at: usize) -> String {
    let at = at.min(text.chars().count());
    let mut out: String = text.chars().take(at).collect();
    out.push('▏');
    out.extend(text.chars().skip(at));
    out
}

fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// The editing core over a bare string and its caret, for a field whose error lives elsewhere
/// (the map editor's name and value and the models editor's added name share the editor's error).
pub(crate) fn edit_text(
    input: &mut String,
    cursor: &mut usize,
    key: &KeyEvent,
    accept: impl Fn(char) -> bool,
) -> FieldEvent {
    let len = input.chars().count();
    *cursor = (*cursor).min(len);
    match key.code {
        KeyCode::Esc => FieldEvent::Cancel,
        KeyCode::Enter => FieldEvent::Submit,
        KeyCode::Left => {
            *cursor = cursor.saturating_sub(1);
            FieldEvent::Ignored
        }
        KeyCode::Right => {
            *cursor = (*cursor + 1).min(len);
            FieldEvent::Ignored
        }
        KeyCode::Home => {
            *cursor = 0;
            FieldEvent::Ignored
        }
        KeyCode::End => {
            *cursor = len;
            FieldEvent::Ignored
        }
        // Backspace and Delete report an edit even when nothing is removed: they still clear
        // the error.
        KeyCode::Backspace => {
            if *cursor > 0 {
                let byte = byte_index(input, *cursor - 1);
                input.remove(byte);
                *cursor -= 1;
            }
            FieldEvent::Edited
        }
        KeyCode::Delete => {
            if *cursor < len {
                let byte = byte_index(input, *cursor);
                input.remove(byte);
            }
            FieldEvent::Edited
        }
        _ => match typed_char(key) {
            Some(c) if accept(c) => {
                let byte = byte_index(input, *cursor);
                input.insert(byte, c);
                *cursor += 1;
                FieldEvent::Edited
            }
            _ => FieldEvent::Ignored,
        },
    }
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
            cursor: input.chars().count(),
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
    fn arrows_and_home_and_end_move_the_caret_without_touching_the_text_or_error() {
        let mut f = field("abc", "bad");
        f.cursor = 1;
        for code in [KeyCode::Left, KeyCode::Home, KeyCode::Right, KeyCode::End] {
            assert_eq!(f.key(&key(code), |_| true), FieldEvent::Ignored);
            assert_eq!(f.error.as_deref(), Some("bad"));
            assert_eq!(f.input, "abc");
        }
        assert_eq!(f.cursor, 3);
        f.key(&key(KeyCode::Left), |_| true);
        assert_eq!(f.cursor, 2);
        f.key(&key(KeyCode::Home), |_| true);
        assert_eq!(f.cursor, 0);
        f.key(&key(KeyCode::Left), |_| true);
        assert_eq!(f.cursor, 0);
        f.key(&key(KeyCode::Right), |_| true);
        assert_eq!(f.cursor, 1);
        f.key(&key(KeyCode::End), |_| true);
        assert_eq!(f.cursor, 3);
        f.key(&key(KeyCode::Right), |_| true);
        assert_eq!(f.cursor, 3);
    }

    #[test]
    fn typing_and_paste_insert_at_the_caret() {
        let mut f = field("ac", "bad");
        f.cursor = 1;
        assert_eq!(
            f.key(&key(KeyCode::Char('b')), |_| true),
            FieldEvent::Edited
        );
        assert_eq!(
            (f.input.as_str(), f.cursor, f.error.as_deref()),
            ("abc", 2, None)
        );
        f.cursor = 1;
        f.paste("xy");
        assert_eq!((f.input.as_str(), f.cursor), ("axybc", 3));
    }

    #[test]
    fn delete_removes_at_the_caret_and_both_deletions_are_no_ops_at_the_edges() {
        let mut f = field("abc", "bad");
        f.cursor = 1;
        assert_eq!(f.key(&key(KeyCode::Delete), |_| true), FieldEvent::Edited);
        assert_eq!(
            (f.input.as_str(), f.cursor, f.error.as_deref()),
            ("ac", 1, None)
        );
        // Delete at the end leaves the text alone and still reports an edit.
        f.cursor = 2;
        assert_eq!(f.key(&key(KeyCode::Delete), |_| true), FieldEvent::Edited);
        assert_eq!((f.input.as_str(), f.cursor), ("ac", 2));
        // Backspace at the start leaves the text alone and still reports an edit.
        let mut f = field("ab", "bad");
        f.cursor = 0;
        assert_eq!(
            f.key(&key(KeyCode::Backspace), |_| true),
            FieldEvent::Edited
        );
        assert_eq!(
            (f.input.as_str(), f.cursor, f.error.as_deref()),
            ("ab", 0, None)
        );
    }

    #[test]
    fn a_multibyte_or_altgr_character_is_inserted_and_deleted_whole() {
        let mut f = field("aéb", "bad");
        f.cursor = 1;
        assert_eq!(f.key(&key(KeyCode::Delete), |_| true), FieldEvent::Edited);
        assert_eq!((f.input.as_str(), f.cursor), ("ab", 1));
        crate::input::with_altgr(true, || {
            let altgr = KeyEvent::new(
                KeyCode::Char('€'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            );
            let mut f = field("ab", "bad");
            f.cursor = 1;
            assert_eq!(f.key(&altgr, |_| true), FieldEvent::Edited);
            assert_eq!(
                (f.input.as_str(), f.cursor, f.error.as_deref()),
                ("a€b", 2, None)
            );
            assert_eq!(
                f.key(&key(KeyCode::Backspace), |_| true),
                FieldEvent::Edited
            );
            assert_eq!((f.input.as_str(), f.cursor), ("ab", 1));
        });
    }

    #[test]
    fn caret_draws_at_the_char_index_and_clamps_past_the_end() {
        assert_eq!(caret("abc", 0), "▏abc");
        assert_eq!(caret("abc", 1), "a▏bc");
        assert_eq!(caret("abc", 3), "abc▏");
        assert_eq!(caret("abc", 9), "abc▏");
        assert_eq!(caret("aéb", 2), "aé▏b");
    }

    #[test]
    fn edit_text_gives_the_same_events_on_a_bare_string() {
        let mut s = String::from("a");
        let mut cursor = 1;
        assert_eq!(
            edit_text(&mut s, &mut cursor, &key(KeyCode::Esc), |_| true),
            FieldEvent::Cancel
        );
        assert_eq!(
            edit_text(&mut s, &mut cursor, &key(KeyCode::Enter), |_| true),
            FieldEvent::Submit
        );
        assert_eq!(
            edit_text(&mut s, &mut cursor, &key(KeyCode::Char('b')), |_| true),
            FieldEvent::Edited
        );
        assert_eq!(
            edit_text(&mut s, &mut cursor, &key(KeyCode::Char(' ')), |c| !c
                .is_whitespace()),
            FieldEvent::Ignored
        );
        assert_eq!(
            edit_text(&mut s, &mut cursor, &key(KeyCode::Backspace), |_| true),
            FieldEvent::Edited
        );
        assert_eq!((s.as_str(), cursor), ("a", 1));
    }
}
