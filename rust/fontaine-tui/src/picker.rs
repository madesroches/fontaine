//! The list navigation the filterable overlay pickers share. The rows and what Enter picks
//! differ too much for a common widget, so these are plain functions.

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::input::typed_char;

/// The most rows a picker body shows at once.
pub(crate) const MAX_ROWS: usize = 14;

/// A wrapping selection over a list whose length the caller passes on each call, since the
/// lists filter and grow under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ListCursor {
    selected: usize,
}

/// What a candidate-list key decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Back,
    Chosen(usize),
}

impl ListCursor {
    pub(crate) fn at(selected: usize) -> ListCursor {
        ListCursor { selected }
    }

    pub(crate) fn get(self) -> usize {
        self.selected
    }

    pub(crate) fn set(&mut self, selected: usize) {
        self.selected = selected;
    }

    /// One row up or down, wrapping; an empty list leaves it where it is.
    pub(crate) fn step(&mut self, len: usize, up: bool) {
        if len == 0 {
            return;
        }
        self.selected = if up {
            (self.selected + len - 1) % len
        } else {
            (self.selected + 1) % len
        };
    }

    /// Moves by `page` rows, clamped to the ends rather than wrapping.
    pub(crate) fn page(&mut self, len: usize, page: usize, up: bool) {
        if len == 0 {
            return;
        }
        let page = page.max(1);
        self.selected = if up {
            self.selected.saturating_sub(page)
        } else {
            (self.selected + page).min(len - 1)
        };
    }

    pub(crate) fn home(&mut self) {
        self.selected = 0;
    }

    pub(crate) fn end(&mut self, len: usize) {
        if len > 0 {
            self.selected = len - 1;
        }
    }

    /// PgUp/PgDn/Home/End; true when the key was one of them.
    pub(crate) fn jump_key(&mut self, key: &KeyEvent, len: usize, page: usize) -> bool {
        match key.code {
            KeyCode::PageUp => self.page(len, page, true),
            KeyCode::PageDown => self.page(len, page, false),
            KeyCode::Home => self.home(),
            KeyCode::End => self.end(len),
            _ => return false,
        }
        true
    }

    /// The first of `window` rows to show out of `total`, keeping the selection near the middle.
    pub(crate) fn window_start(self, total: usize, window: usize) -> usize {
        window_start(self.selected, total, window)
    }

    /// The index a `1`-`9` key names, if it is in the list.
    pub(crate) fn digit(c: char, len: usize) -> Option<usize> {
        let index = match c {
            '1'..='9' => c as usize - '1' as usize,
            _ => return None,
        };
        (index < len).then_some(index)
    }

    /// The candidate-list keys: Esc goes back; ↑/k and ↓/j/Tab move; Enter or a digit chooses.
    pub(crate) fn pick_key(&mut self, key: &KeyEvent, len: usize) -> Option<Pick> {
        match key.code {
            KeyCode::Esc => return Some(Pick::Back),
            KeyCode::Up | KeyCode::Char('k') => self.step(len, true),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.step(len, false),
            KeyCode::Enter if self.selected < len => return Some(Pick::Chosen(self.selected)),
            KeyCode::Char(c) => return Self::digit(c, len).map(Pick::Chosen),
            _ => {}
        }
        None
    }
}

/// Applies Backspace or a typed character (shifted is fine, Ctrl and Alt are not) to the filter
/// and moves the selection back to the first match. Other keys leave both untouched.
pub(crate) fn edit_query(query: &mut String, selected: &mut ListCursor, key: &KeyEvent) {
    match key.code {
        KeyCode::Backspace => {
            query.pop();
        }
        KeyCode::Char(_) => {
            let Some(c) = typed_char(key) else {
                return;
            };
            query.push(c);
        }
        _ => return,
    }
    selected.set(0);
}

/// The first of `window` rows to show out of `total`, keeping the selected row near the middle.
pub(crate) fn window_start(selected_row: usize, total: usize, window: usize) -> usize {
    if total <= window {
        0
    } else {
        selected_row.saturating_sub(window / 2).min(total - window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    #[test]
    fn stepping_wraps_and_an_empty_list_stays_put() {
        let mut c = ListCursor::at(0);
        c.step(3, true);
        assert_eq!(c.get(), 2);
        c.step(3, false);
        assert_eq!(c.get(), 0);
        c.step(3, false);
        c.step(3, false);
        assert_eq!(c.get(), 2);
        let mut c = ListCursor::at(5);
        c.step(0, true);
        c.step(0, false);
        assert_eq!(c.get(), 5);
    }

    #[test]
    fn paging_clamps_at_both_ends_and_an_empty_list_stays_put() {
        let mut c = ListCursor::at(3);
        c.page(20, 5, false);
        assert_eq!(c.get(), 8);
        c.page(20, 50, false);
        assert_eq!(c.get(), 19);
        c.page(20, 5, true);
        assert_eq!(c.get(), 14);
        c.page(20, 50, true);
        assert_eq!(c.get(), 0);
        c.page(20, 0, false);
        assert_eq!(c.get(), 1);
        c.end(20);
        assert_eq!(c.get(), 19);
        c.home();
        assert_eq!(c.get(), 0);
        let mut c = ListCursor::at(5);
        c.page(0, 5, false);
        c.end(0);
        assert_eq!(c.get(), 5);
    }

    #[test]
    fn jump_key_handles_the_paging_keys_only() {
        let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut c = ListCursor::at(10);
        assert!(c.jump_key(&press(KeyCode::PageDown), 30, 4));
        assert_eq!(c.get(), 14);
        assert!(c.jump_key(&press(KeyCode::PageUp), 30, 4));
        assert_eq!(c.get(), 10);
        assert!(c.jump_key(&press(KeyCode::End), 30, 4));
        assert_eq!(c.get(), 29);
        assert!(c.jump_key(&press(KeyCode::Home), 30, 4));
        assert_eq!(c.get(), 0);
        assert!(!c.jump_key(&press(KeyCode::Down), 30, 4));
        assert!(!c.jump_key(&press(KeyCode::Char('a')), 30, 4));
        assert_eq!(c.get(), 0);
    }

    #[test]
    fn the_cursor_window_matches_the_row_window() {
        assert_eq!(ListCursor::at(10).window_start(30, 14), 3);
        assert_eq!(ListCursor::at(29).window_start(30, 14), 16);
    }

    #[test]
    fn a_digit_names_a_row_only_inside_the_list() {
        assert_eq!(ListCursor::digit('1', 3), Some(0));
        assert_eq!(ListCursor::digit('3', 3), Some(2));
        assert_eq!(ListCursor::digit('4', 3), None);
        assert_eq!(ListCursor::digit('0', 3), None);
        assert_eq!(ListCursor::digit('a', 3), None);
    }

    #[test]
    fn pick_key_handles_each_candidate_key() {
        let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut c = ListCursor::default();
        assert_eq!(c.pick_key(&press(KeyCode::Down), 3), None);
        assert_eq!(c.get(), 1);
        assert_eq!(c.pick_key(&press(KeyCode::Char('j')), 3), None);
        assert_eq!(c.pick_key(&press(KeyCode::Tab), 3), None);
        assert_eq!(c.get(), 0);
        assert_eq!(c.pick_key(&press(KeyCode::Up), 3), None);
        assert_eq!(c.pick_key(&press(KeyCode::Char('k')), 3), None);
        assert_eq!(c.get(), 1);
        assert_eq!(c.pick_key(&press(KeyCode::Enter), 3), Some(Pick::Chosen(1)));
        assert_eq!(
            c.pick_key(&press(KeyCode::Char('3')), 3),
            Some(Pick::Chosen(2))
        );
        assert_eq!(c.pick_key(&press(KeyCode::Char('4')), 3), None);
        assert_eq!(c.pick_key(&press(KeyCode::Esc), 3), Some(Pick::Back));
        assert_eq!(c.pick_key(&press(KeyCode::Char('x')), 3), None);
        assert_eq!(c.pick_key(&press(KeyCode::Enter), 0), None);
    }

    #[test]
    fn the_window_centres_on_the_selection_and_stops_at_the_end() {
        assert_eq!(window_start(3, 5, 14), 0);
        assert_eq!(window_start(3, 30, 14), 0);
        assert_eq!(window_start(10, 30, 14), 3);
        assert_eq!(window_start(29, 30, 14), 16);
    }

    #[test]
    fn editing_resets_the_selection_and_ignores_modified_characters() {
        let mut query = String::new();
        let mut selected = ListCursor::at(4);
        let key = |code, mods| KeyEvent::new(code, mods);
        edit_query(
            &mut query,
            &mut selected,
            &key(KeyCode::Char('a'), KeyModifiers::SHIFT),
        );
        assert_eq!((query.as_str(), selected.get()), ("a", 0));
        selected = ListCursor::at(2);
        edit_query(
            &mut query,
            &mut selected,
            &key(KeyCode::Char('b'), KeyModifiers::CONTROL),
        );
        edit_query(
            &mut query,
            &mut selected,
            &key(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!((query.as_str(), selected.get()), ("a", 2));
        edit_query(
            &mut query,
            &mut selected,
            &key(KeyCode::Backspace, KeyModifiers::NONE),
        );
        assert_eq!((query.as_str(), selected.get()), ("", 0));
    }

    #[test]
    fn an_altgr_character_reaches_the_query() {
        crate::input::with_altgr(true, || {
            let mut query = String::new();
            let mut selected = ListCursor::at(3);
            edit_query(
                &mut query,
                &mut selected,
                &KeyEvent::new(
                    KeyCode::Char('@'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT,
                ),
            );
            assert_eq!((query.as_str(), selected.get()), ("@", 0));
        });
    }
}
