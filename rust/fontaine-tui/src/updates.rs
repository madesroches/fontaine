//! What the updater knows about this install and the handle the shell hands the interface: the
//! state the welcome block shows and the job `/update` starts.

use std::sync::Arc;

use tokio::sync::watch;

/// What the updater last learned about this install, as the welcome block shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateState {
    /// Nothing known, nothing newer, or an install that cannot update itself.
    #[default]
    Idle,
    /// A newer build is published on this install's channel.
    Available { version: String },
    /// `/update` is running.
    Updating,
    /// The new build is on disk; the next launch runs it.
    Installed { version: String },
    /// The build is staged for the helper, which swaps it in once no session runs from the
    /// install.
    Staged { version: String },
}

impl UpdateState {
    /// The screen-reader sentence, `None` when there is nothing to say.
    pub(crate) fn plain(&self) -> Option<String> {
        match self {
            UpdateState::Idle => None,
            UpdateState::Available { version } => Some(format!(
                "Fontaine {version} is available. Type /update to install it."
            )),
            UpdateState::Updating => Some("Updating Fontaine.".to_string()),
            UpdateState::Installed { version } => Some(format!(
                "Fontaine updated to {version}. Restart Fontaine to use it."
            )),
            UpdateState::Staged { version } => Some(format!(
                "Fontaine {version} staged. It installs when you quit Fontaine."
            )),
        }
    }

    /// Whether the state is news that a check must not overwrite.
    fn settled(&self) -> bool {
        matches!(
            self,
            UpdateState::Updating | UpdateState::Installed { .. } | UpdateState::Staged { .. }
        )
    }
}

/// The updater the shell hands the terminal UI: the state it publishes and the job `/update`
/// starts. Cloning shares both.
#[derive(Clone)]
pub struct Updater {
    state: watch::Sender<UpdateState>,
    job: Arc<dyn Fn(bool, UpdateState) + Send + Sync>,
}

impl Updater {
    /// Wires a state channel to the closure that runs the job, which is given `--rollback` and the
    /// state `Updating` replaced.
    pub fn new(
        state: watch::Sender<UpdateState>,
        job: impl Fn(bool, UpdateState) + Send + Sync + 'static,
    ) -> Updater {
        Updater {
            state,
            job: Arc::new(job),
        }
    }

    /// What the welcome shows; read each draw, never blocks.
    pub fn state(&self) -> UpdateState {
        self.state.borrow().clone()
    }

    /// Replaces the state unguarded, for the `/update` job and the shell.
    pub fn publish(&self, state: UpdateState) {
        self.state.send_replace(state);
    }

    /// The background pass's publish. An `Available` is dropped while the state is `Updating`,
    /// `Installed` or `Staged`: a check already in flight when `/update` published `Updating`
    /// must not flip the row back to `/update install …` mid-download, or over a finished row,
    /// and let a second `/update` through. Every other state replaces the state as `publish`
    /// does.
    pub fn publish_pass(&self, state: UpdateState) {
        self.state.send_if_modified(|current| {
            if matches!(state, UpdateState::Available { .. }) && current.settled() {
                return false;
            }
            *current = state.clone();
            true
        });
    }

    /// A receiver for the loop to poll, so a publish from another thread wakes the idle and
    /// mid-turn waits and the next frame shows it with no key press.
    pub fn subscribe(&self) -> watch::Receiver<UpdateState> {
        self.state.subscribe()
    }

    /// `/update`: publishes `Updating` and starts the job with `true` for `--rollback` and with
    /// the state `Updating` replaced, so the job can republish it when it has nothing newer to
    /// say. `false` when the state is already `Updating`, which nothing else can clear.
    pub fn start(&self, rollback: bool) -> bool {
        let mut replaced = None;
        let started = self.state.send_if_modified(|current| {
            if matches!(current, UpdateState::Updating) {
                return false;
            }
            replaced = Some(std::mem::replace(current, UpdateState::Updating));
            true
        });
        if !started {
            return false;
        }
        let replaced = replaced.expect("the replaced state is set when the send modified it");
        (self.job)(rollback, replaced);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_says_what_each_state_is_and_nothing_for_idle() {
        assert_eq!(UpdateState::Idle.plain(), None);
        assert_eq!(
            UpdateState::Available {
                version: "v0.4.1".into()
            }
            .plain()
            .as_deref(),
            Some("Fontaine v0.4.1 is available. Type /update to install it.")
        );
        assert_eq!(
            UpdateState::Updating.plain().as_deref(),
            Some("Updating Fontaine.")
        );
        assert_eq!(
            UpdateState::Installed {
                version: "dev.5".into()
            }
            .plain()
            .as_deref(),
            Some("Fontaine updated to dev.5. Restart Fontaine to use it.")
        );
        assert_eq!(
            UpdateState::Staged {
                version: "v0.4.1".into()
            }
            .plain()
            .as_deref(),
            Some("Fontaine v0.4.1 staged. It installs when you quit Fontaine.")
        );
    }

    fn updater() -> (Updater, watch::Receiver<UpdateState>) {
        let (tx, rx) = watch::channel(UpdateState::Idle);
        (Updater::new(tx, |_, _| {}), rx)
    }

    #[test]
    fn a_check_never_overwrites_a_running_or_finished_update_but_other_publishes_pass() {
        let available = UpdateState::Available {
            version: "dev.5".into(),
        };
        for settled in [
            UpdateState::Updating,
            UpdateState::Installed {
                version: "dev.5".into(),
            },
            UpdateState::Staged {
                version: "dev.5".into(),
            },
        ] {
            let (updater, rx) = updater();
            updater.publish(settled.clone());
            updater.publish_pass(available.clone());
            assert_eq!(*rx.borrow(), settled, "{settled:?}");

            // A check's `Available` does land over `Idle` or another `Available`.
            updater.publish(UpdateState::Idle);
            updater.publish_pass(available.clone());
            assert_eq!(*rx.borrow(), available);

            // A finished row replaced by `/update` is not the pass's to drop.
            updater.publish(settled.clone());
            updater.publish_pass(UpdateState::Idle);
            assert_eq!(*rx.borrow(), UpdateState::Idle, "a pass may clear the row");
        }
    }

    #[test]
    fn start_publishes_updating_once_and_hands_the_job_the_state_it_replaced() {
        let (tx, rx) = watch::channel(UpdateState::Available {
            version: "v0.4.1".into(),
        });
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = calls.clone();
        let updater = Updater::new(tx, move |rollback, replaced| {
            seen.lock().unwrap().push((rollback, replaced));
        });
        assert!(updater.start(false));
        assert_eq!(*rx.borrow(), UpdateState::Updating);
        assert_eq!(
            *calls.lock().unwrap(),
            vec![(
                false,
                UpdateState::Available {
                    version: "v0.4.1".into()
                }
            )]
        );
        assert!(!updater.start(true), "a second /update waits for the first");
        assert_eq!(calls.lock().unwrap().len(), 1);

        // Nothing else clears `Updating`, and the job's own publish does not block a new start.
        updater.publish(UpdateState::Idle);
        assert!(updater.start(true));
        assert!(calls.lock().unwrap().last().unwrap().0);
    }

    #[test]
    fn a_subscriber_sees_every_publish() {
        let (updater, mut rx) = updater();
        rx.borrow_and_update();
        updater.publish(UpdateState::Updating);
        assert!(rx.has_changed().unwrap());
        assert_eq!(*rx.borrow_and_update(), UpdateState::Updating);
        assert!(!rx.has_changed().unwrap());
    }
}
