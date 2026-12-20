//! AFK mode's own state: the running stretch, the stop that waits for a review, the temperature
//! ceiling and what the surfaces were already told. The operations that also touch the mode, the
//! ledger or the breaker stay on `SessionState` and hold the guards this hands out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use tokio::sync::watch;

use crate::core::afk_report::{AfkSource, AfkStop};
use crate::tools::lock::{read, write};

/// AFK mode as the pipeline reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AfkState {
    /// The stretch that is running: `Some` exactly while the session's mode is `afk`.
    pub stretch: Option<AfkStretch>,
    /// The temperature stop no review has cleared yet.
    pub stopped: Option<AfkStop>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AfkStretch {
    /// The ledger position of the record that started the stretch.
    pub started_seq: u64,
    pub source: AfkSource,
}

/// AFK mode's own state: the running stretch, the stop that waits for a review, the ceiling
/// that triggers it, and what surfaces were already told.
pub struct AfkControl {
    state: RwLock<AfkState>,
    ceiling: RwLock<f64>,
    /// The blocked outcome was already announced for the breaker pause now in force.
    block_announced: AtomicBool,
    /// Counts temperature stops, so a surface that holds a receiver sees each one exactly once.
    stops: watch::Sender<u64>,
}

impl AfkControl {
    pub(super) fn new(restored_stop: Option<AfkStop>) -> Self {
        AfkControl {
            state: RwLock::new(AfkState {
                stretch: None,
                stopped: restored_stop,
            }),
            ceiling: RwLock::new(crate::guardian::temperature::DEFAULT_CEILING),
            block_announced: AtomicBool::new(false),
            stops: watch::channel(0).0,
        }
    }

    /// The AFK state now.
    pub fn snapshot(&self) -> AfkState {
        self.read_state().clone()
    }

    /// The temperature at which an AFK stretch stops.
    pub fn ceiling(&self) -> f64 {
        *read(&self.ceiling, "afk ceiling")
    }

    pub fn set_ceiling(&self, ceiling: f64) {
        *write(&self.ceiling, "afk ceiling") = ceiling;
    }

    /// A receiver that sees each temperature stop as a change of its value.
    pub fn stop_signal(&self) -> watch::Receiver<u64> {
        self.stops.subscribe()
    }

    pub(super) fn read_state(&self) -> RwLockReadGuard<'_, AfkState> {
        read(&self.state, "afk")
    }

    pub(super) fn write_state(&self) -> RwLockWriteGuard<'_, AfkState> {
        write(&self.state, "afk")
    }

    pub(super) fn signal_stop(&self) {
        self.stops.send_modify(|stops| *stops += 1);
    }

    /// True the first time it is called with `blocked` after the blocked outcome last cleared;
    /// a call with `blocked` false re-arms the announcement.
    pub(super) fn claim_block_announcement(&self, blocked: bool) -> bool {
        if blocked {
            !self.block_announced.swap(true, Ordering::Relaxed)
        } else {
            self.block_announced.store(false, Ordering::Relaxed);
            false
        }
    }

    pub(super) fn block_announced(&self) -> bool {
        self.block_announced.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop() -> AfkStop {
        AfkStop {
            seq: 7,
            value: 9.0,
            ceiling: 8.0,
            contributing: vec![1, 2],
        }
    }

    #[test]
    fn new_holds_the_restored_stop_and_the_default_ceiling() {
        let afk = AfkControl::new(Some(stop()));
        let state = afk.snapshot();
        assert_eq!(state.stopped, Some(stop()));
        assert_eq!(state.stretch, None);
        assert_eq!(afk.ceiling(), crate::guardian::temperature::DEFAULT_CEILING);
        afk.set_ceiling(3.5);
        assert_eq!(afk.ceiling(), 3.5);
        assert_eq!(AfkControl::new(None).snapshot(), AfkState::default());
    }

    #[test]
    fn signal_stop_changes_the_receiver_once_per_call() {
        let afk = AfkControl::new(None);
        let mut rx = afk.stop_signal();
        assert_eq!(*rx.borrow_and_update(), 0);
        afk.signal_stop();
        assert!(rx.has_changed().unwrap());
        assert_eq!(*rx.borrow_and_update(), 1);
        assert!(!rx.has_changed().unwrap());
        afk.signal_stop();
        assert_eq!(*rx.borrow_and_update(), 2);
    }

    #[test]
    fn block_announcement_is_claimed_once_until_rearmed() {
        let afk = AfkControl::new(None);
        assert!(!afk.block_announced());
        assert!(afk.claim_block_announcement(true));
        assert!(afk.block_announced());
        assert!(!afk.claim_block_announcement(true));
        assert!(!afk.claim_block_announcement(false));
        assert!(!afk.block_announced());
        assert!(afk.claim_block_announcement(true));
    }
}
