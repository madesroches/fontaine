//! What the session screen shows over the transcript: nothing, the composer, or the drawer. A pure
//! state machine so the transitions are tested on the host; the ImGui layer only reads it and
//! forwards taps.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Chrome {
    /// Only the status pill and the floating buttons float over the transcript.
    #[default]
    Reading,
    /// The composer is open on the keyboard.
    Composing,
    /// The drawer is pulled down over the transcript.
    Drawer,
}

impl Chrome {
    /// A touch on the status pill: opens the drawer, or closes it when it is open. From
    /// `Composing` the caller also hides the keyboard; the draft stays in the field.
    pub fn pill_tap(self) -> Chrome {
        match self {
            Chrome::Drawer => Chrome::Reading,
            Chrome::Reading | Chrome::Composing => Chrome::Drawer,
        }
    }

    /// The drawer's handle, the scrim or an agent picked from the dropdown: closes the drawer.
    /// Anything else is left as it is.
    pub fn dismiss_drawer(self) -> Chrome {
        match self {
            Chrome::Drawer => Chrome::Reading,
            other => other,
        }
    }

    /// The message button, or a command put in the field: opens the composer.
    pub fn compose(self) -> Chrome {
        Chrome::Composing
    }

    /// A line was sent.
    pub fn sent(self) -> Chrome {
        Chrome::Reading
    }

    /// The system Back key: closes the drawer or the composer.
    pub fn back(self) -> Chrome {
        Chrome::Reading
    }

    /// Whether Back is taken by the chrome; otherwise it behaves as it does with nothing open.
    pub fn handles_back(self) -> bool {
        self != Chrome::Reading
    }

    /// The keyboard went from shown to hidden. Only the composer follows it: a drawer opened over
    /// a composer hid the keyboard itself and stays open.
    pub fn keyboard_edge(self, was_visible: bool, visible: bool) -> Chrome {
        if self == Chrome::Composing && was_visible && !visible {
            Chrome::Reading
        } else {
            self
        }
    }

    /// The session screen was left.
    pub fn left_session(self) -> Chrome {
        Chrome::Reading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pill_touch_opens_the_drawer_and_another_closes_it() {
        assert_eq!(Chrome::Reading.pill_tap(), Chrome::Drawer);
        assert_eq!(Chrome::Drawer.pill_tap(), Chrome::Reading);
    }

    #[test]
    fn a_pill_touch_while_composing_opens_the_drawer() {
        assert_eq!(Chrome::Composing.pill_tap(), Chrome::Drawer);
    }

    #[test]
    fn the_handle_the_scrim_and_an_agent_row_close_only_the_drawer() {
        assert_eq!(Chrome::Drawer.dismiss_drawer(), Chrome::Reading);
        assert_eq!(Chrome::Composing.dismiss_drawer(), Chrome::Composing);
        assert_eq!(Chrome::Reading.dismiss_drawer(), Chrome::Reading);
    }

    #[test]
    fn the_message_button_and_an_inserted_command_open_the_composer() {
        assert_eq!(Chrome::Reading.compose(), Chrome::Composing);
        assert_eq!(Chrome::Drawer.compose(), Chrome::Composing);
    }

    #[test]
    fn sending_returns_to_reading() {
        assert_eq!(Chrome::Composing.sent(), Chrome::Reading);
    }

    #[test]
    fn back_closes_what_is_open_and_is_unhandled_when_nothing_is() {
        assert_eq!(Chrome::Drawer.back(), Chrome::Reading);
        assert_eq!(Chrome::Composing.back(), Chrome::Reading);
        assert!(Chrome::Drawer.handles_back());
        assert!(Chrome::Composing.handles_back());
        assert!(!Chrome::Reading.handles_back());
    }

    #[test]
    fn the_keyboard_closing_ends_only_the_composer() {
        assert_eq!(
            Chrome::Composing.keyboard_edge(true, false),
            Chrome::Reading
        );
        // Not yet shown: opening the composer is not a closing edge.
        assert_eq!(
            Chrome::Composing.keyboard_edge(false, false),
            Chrome::Composing
        );
        assert_eq!(
            Chrome::Composing.keyboard_edge(false, true),
            Chrome::Composing
        );
        assert_eq!(Chrome::Drawer.keyboard_edge(true, false), Chrome::Drawer);
        assert_eq!(Chrome::Reading.keyboard_edge(true, false), Chrome::Reading);
    }

    #[test]
    fn a_drawer_opened_over_the_composer_stays_open_when_the_keyboard_hides() {
        let chrome = Chrome::Composing.pill_tap();
        let chrome = chrome.keyboard_edge(true, false);
        assert_eq!(chrome, Chrome::Drawer);
        assert_eq!(chrome.pill_tap(), Chrome::Reading);
    }

    #[test]
    fn leaving_the_session_resets() {
        for chrome in [Chrome::Reading, Chrome::Composing, Chrome::Drawer] {
            assert_eq!(chrome.left_session(), Chrome::Reading);
        }
    }
}
