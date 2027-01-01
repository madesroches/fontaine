//! The options `drive` is given (the final exit's budget and the remote, render, clipboard and
//! suspend hooks), and the watchdog that ends the process at the deadline if the orderly
//! teardown has not.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use fontaine_sdk::tools::lock::lock_recovering;

/// How long everything between a quit and the process ending may take, measured from the first
/// quit request. Fixed, not a setting.
pub const FINAL_SHUTDOWN_BUDGET: Duration = Duration::from_secs(2);

/// Awaits `work`, giving up on it at `deadline` when there is one: the caller is on its way out
/// and whatever `work` still holds is dropped with it. Without a deadline, as on a session
/// switch or a closed input, `work` runs to the end.
pub(crate) async fn within<T>(
    deadline: Option<Instant>,
    work: impl Future<Output = T>,
) -> Option<T> {
    match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline.into(), work).await.ok(),
        None => Some(work.await),
    }
}

/// What `drive` needs beyond the session itself: the exit budget and quit hook, the remote
/// surface's wiring, and the closures that reach the terminal and clipboard.
pub struct DriveOptions {
    /// The whole-exit budget a final quit shares among every stage.
    pub budget: Duration,
    /// Called once, with the deadline, as a final exit starts: the production caller arms the
    /// process watchdog from it.
    pub on_quit: Option<Box<dyn FnMut(Instant)>>,
    /// Where the remote surface's network tasks send their wake-up. Weak, so it never keeps the
    /// input channel open past its real senders.
    pub wake: Option<tokio::sync::mpsc::WeakUnboundedSender<crate::Input>>,
    /// Start with remote control already on, as `fontaine --remote` does. Needs `wake`.
    pub remote: bool,
    /// Address lookup for the remote endpoint to find a controller by node id, for tests that run
    /// no relay. Production leaves it `None`.
    pub remote_lookup: Option<fontaine_remote::MemoryLookup>,
    /// How long the person at the host has to confirm a remote pairing. Production keeps the
    /// default; tests shorten it.
    pub remote_pairing_timeout: Duration,
    /// Called with the interface state after every change; see [`drive`](crate::drive).
    pub render: Box<dyn FnMut(&mut crate::App)>,
    /// Where `/copy` sends text.
    pub clipboard: crate::ClipboardSink,
    /// Hands the terminal to a child process, for the editor `/memory` opens.
    pub suspend: crate::Suspend,
    /// How long a newly opened prompt ignores answer keys. Production keeps the default; tests
    /// shorten it. Values above the default are not supported.
    pub answer_grace: Duration,
    /// The updater `/update` runs and the welcome block reads. `None` where nothing can update
    /// this process: tests, headless runs and a device mirror.
    pub update: Option<crate::Updater>,
    /// Called right before the idle loop parks, after it has checked everything it would start
    /// on its own. Tests count passes with it; production leaves it `None`.
    pub on_park: Option<Box<dyn FnMut()>>,
}

impl Default for DriveOptions {
    fn default() -> Self {
        DriveOptions {
            budget: FINAL_SHUTDOWN_BUDGET,
            on_quit: None,
            wake: None,
            remote: false,
            remote_lookup: None,
            remote_pairing_timeout: fontaine_remote::PAIRING_TIMEOUT,
            render: Box::new(|_| {}),
            clipboard: Box::new(|_| Ok(())),
            suspend: crate::no_suspend(),
            answer_grace: crate::confirm_prompt::ANSWER_GRACE,
            on_park: None,
            update: None,
        }
    }
}

/// Ends the process at a deadline unless disarmed first. Its thread does not depend on the
/// runtime, the screen or any lock the interface holds, so a stuck destructor or exporter
/// cannot keep the process, or a raw-mode terminal, alive.
#[must_use = "dropping the watchdog disarms it"]
pub struct ExitWatchdog {
    disarmed: Arc<(Mutex<bool>, Condvar)>,
    deadline: Instant,
}

impl ExitWatchdog {
    /// At `deadline`, calls `restore` and then `exit`, unless disarmed or dropped before.
    pub fn arm(
        deadline: Instant,
        restore: impl FnOnce() + Send + 'static,
        exit: impl FnOnce() + Send + 'static,
    ) -> ExitWatchdog {
        let disarmed = Arc::new((Mutex::new(false), Condvar::new()));
        let seen = disarmed.clone();
        // A failed spawn leaves the orderly teardown without its backstop; there is nothing
        // better to do at the moment the process is leaving.
        let _ = std::thread::Builder::new()
            .name("fontaine-exit-watchdog".to_owned())
            .spawn(move || {
                let (flag, wake) = &*seen;
                // Only a bool the watchdog and the drop touch: a poisoned lock still holds it, and
                // the watchdog must fire regardless.
                let mut done = lock_recovering(flag);
                while !*done {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        drop(done);
                        restore();
                        exit();
                        return;
                    }
                    done = match wake.wait_timeout(done, left) {
                        Ok((guard, _)) => guard,
                        Err(poisoned) => poisoned.into_inner().0,
                    };
                }
            });
        ExitWatchdog { disarmed, deadline }
    }

    /// When the watchdog fires if nothing disarms it.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn disarm(self) {
        drop(self);
    }
}

impl Drop for ExitWatchdog {
    fn drop(&mut self) {
        let (flag, wake) = &*self.disarmed;
        // Only a bool the watchdog and this drop touch: a poisoned lock still holds it.
        *lock_recovering(flag) = true;
        wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    #[test]
    fn it_restores_the_terminal_then_exits_at_the_deadline() {
        let (tx, rx) = mpsc::channel();
        let (restore_tx, exit_tx) = (tx.clone(), tx);
        let started = Instant::now();
        let watchdog = ExitWatchdog::arm(
            started + Duration::from_millis(100),
            move || restore_tx.send("restore").unwrap(),
            move || exit_tx.send("exit").unwrap(),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "restore");
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "exit");
        assert!(started.elapsed() >= Duration::from_millis(100));
        std::mem::forget(watchdog);
    }

    #[tokio::test]
    async fn the_work_is_abandoned_at_the_deadline() {
        let deadline = Instant::now() + Duration::from_millis(50);
        let abandoned = tokio::time::timeout(
            Duration::from_secs(2),
            within(Some(deadline), std::future::pending::<()>()),
        )
        .await
        .expect("the await ends at the deadline rather than at the work");
        assert!(abandoned.is_none());
    }

    #[test]
    fn disarming_prevents_a_later_firing() {
        let fired = Arc::new(AtomicUsize::new(0));
        let (a, b) = (fired.clone(), fired.clone());
        let watchdog = ExitWatchdog::arm(
            Instant::now() + Duration::from_millis(100),
            move || {
                a.fetch_add(1, Ordering::SeqCst);
            },
            move || {
                b.fetch_add(1, Ordering::SeqCst);
            },
        );
        watchdog.disarm();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(fired.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn dropping_disarms_too() {
        let fired = Arc::new(AtomicUsize::new(0));
        let seen = fired.clone();
        drop(ExitWatchdog::arm(
            Instant::now() + Duration::from_millis(100),
            || {},
            move || {
                seen.fetch_add(1, Ordering::SeqCst);
            },
        ));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(fired.load(Ordering::SeqCst), 0);
    }
}
