//! What the system Back does: the key, the button and the gesture-navigation edge swipe all arrive
//! as one Back key. Pure so the routing is tested on the host; the activity only acts on it.

use crate::app::Screen;
use crate::chrome::Chrome;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackAction {
    /// Close the drawer or the composer.
    CloseChrome,
    /// Go to the home screen, as the Leave tile and the scan view's Back button do.
    Home,
    /// Left to the system: the app goes to the background.
    System,
}

/// No wildcard arm: a new screen must be routed explicitly.
pub fn route(screen: &Screen, chrome: Chrome) -> BackAction {
    if chrome.handles_back() {
        return BackAction::CloseChrome;
    }
    match screen {
        Screen::Scan
        | Screen::Confirm { .. }
        | Screen::Pairing { .. }
        | Screen::Session
        | Screen::Error(_) => BackAction::Home,
        Screen::Home => BackAction::System,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_back_goes_home() {
        assert_eq!(route(&Screen::Session, Chrome::Reading), BackAction::Home);
    }

    #[test]
    fn open_chrome_closes_first() {
        for chrome in [Chrome::Composing, Chrome::Drawer] {
            assert_eq!(route(&Screen::Session, chrome), BackAction::CloseChrome);
        }
    }

    #[test]
    fn other_screens_go_home() {
        let screens = [
            Screen::Scan,
            Screen::Confirm { host: "h".into() },
            Screen::Pairing {
                host: "h".into(),
                bound: false,
            },
            Screen::Error("e".into()),
        ];
        for screen in screens {
            assert_eq!(route(&screen, Chrome::Reading), BackAction::Home);
        }
    }

    #[test]
    fn home_is_left_to_the_system() {
        assert_eq!(route(&Screen::Home, Chrome::Reading), BackAction::System);
    }
}
