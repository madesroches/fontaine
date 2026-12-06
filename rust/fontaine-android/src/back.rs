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

/// Pairs each Back key-up with its key-down. The system acts on Back at the key-up, and only when
/// it was handed the key-down too, so both halves must get the same answer: a key-up kept from the
/// system after a key-down left to it leaves Back doing nothing at all.
#[derive(Debug, Default)]
pub struct BackKey {
    down_consumed: bool,
}

impl BackKey {
    /// A Back key-down routed to `action`; true when the app takes it.
    pub fn down(&mut self, action: BackAction) -> bool {
        self.down_consumed = action != BackAction::System;
        self.down_consumed
    }

    /// A repeat of a held Back key-down; it keeps the first key-down's answer and acts on nothing,
    /// since by now that key-down may have moved the screen.
    pub fn repeat(&self) -> bool {
        self.down_consumed
    }

    /// A Back key-up; true when the app takes it, which it does exactly when it took the key-down.
    /// Decided by the key-down, not by the screen now: a key-down that left a session for home
    /// must not have its key-up handed to the system, which would then see Back on home.
    pub fn up(&mut self) -> bool {
        std::mem::take(&mut self.down_consumed)
    }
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

    // Back on home did nothing: the key-down was left to the system but every key-up was kept.
    #[test]
    fn a_back_left_to_the_system_leaves_both_halves_to_it() {
        let mut key = BackKey::default();
        assert!(!key.down(BackAction::System));
        assert!(!key.up());
    }

    #[test]
    fn a_back_the_app_takes_takes_both_halves() {
        for action in [BackAction::CloseChrome, BackAction::Home] {
            let mut key = BackKey::default();
            assert!(key.down(action));
            assert!(key.up());
        }
    }

    #[test]
    fn a_key_up_follows_its_own_key_down_not_the_previous_one() {
        let mut key = BackKey::default();
        assert!(key.down(BackAction::Home));
        assert!(key.up());
        assert!(!key.down(BackAction::System));
        assert!(!key.up());
    }

    #[test]
    fn a_held_back_keeps_its_first_answer() {
        let mut key = BackKey::default();
        assert!(key.down(BackAction::Home));
        assert!(key.repeat());
        assert!(key.up());
        let mut key = BackKey::default();
        assert!(!key.down(BackAction::System));
        assert!(!key.repeat());
        assert!(!key.up());
    }

    #[test]
    fn a_key_up_without_a_key_down_is_left_to_the_system() {
        assert!(!BackKey::default().up());
    }
}
