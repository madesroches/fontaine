use std::sync::{Arc, Mutex};

use crate::core::permissions::Approver;
use crate::tools::lock::lock_recovering;

/// Warnings from a session-owned store: held until a surface attaches its approver, then
/// delivered at once and every later one sent straight through. Advisory state.
pub(crate) struct WarnSlot {
    state: Mutex<Slot>,
}

enum Slot {
    Pending(Vec<String>),
    Attached(Arc<dyn Approver>),
}

impl Default for WarnSlot {
    fn default() -> WarnSlot {
        WarnSlot {
            state: Mutex::new(Slot::Pending(Vec::new())),
        }
    }
}

impl WarnSlot {
    /// Callers must not hold a lock of their own: the approver runs after this one is released,
    /// but it may do anything.
    pub(crate) fn warn(&self, message: String) {
        // Advisory: a warning is shown and decides nothing, so a poisoned lock is still usable.
        let approver = {
            let mut slot = lock_recovering(&self.state);
            match &mut *slot {
                Slot::Pending(pending) => {
                    pending.push(message);
                    return;
                }
                Slot::Attached(approver) => approver.clone(),
            }
        };
        approver.warn(&message);
    }

    /// Delivers what is pending; later calls replace the approver (an agent rebuild).
    pub(crate) fn attach(&self, approver: Arc<dyn Approver>) {
        let pending = {
            let mut slot = lock_recovering(&self.state);
            match std::mem::replace(&mut *slot, Slot::Attached(approver.clone())) {
                Slot::Pending(pending) => pending,
                Slot::Attached(_) => Vec::new(),
            }
        };
        for message in pending {
            approver.warn(&message);
        }
    }
}

impl Drop for WarnSlot {
    fn drop(&mut self) {
        // Never attached: a surface that does not drain (scheduling off) still leaves a trace.
        if let Slot::Pending(pending) = &*lock_recovering(&self.state) {
            for message in pending {
                tracing::warn!("{message}");
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::core::permissions::{Answer, ApprovalRequest};

    #[derive(Default)]
    pub(crate) struct Recorder(pub(crate) Mutex<Vec<String>>);

    impl Recorder {
        pub(crate) fn messages(&self) -> Vec<String> {
            self.0.lock().expect("recorder").clone()
        }
    }

    impl Approver for Recorder {
        fn approve<'a>(&'a self, _: ApprovalRequest) -> futures::future::BoxFuture<'a, Answer> {
            Box::pin(async { Answer::Deny { feedback: None } })
        }
        fn warn(&self, message: &str) {
            self.0.lock().expect("recorder").push(message.to_string());
        }
    }

    #[test]
    fn pending_warnings_arrive_at_attach_in_order() {
        let slot = WarnSlot::default();
        slot.warn("one".into());
        slot.warn("two".into());
        let recorder = Arc::new(Recorder::default());
        slot.attach(recorder.clone());
        assert_eq!(recorder.messages(), ["one", "two"]);
    }

    #[test]
    fn a_warning_after_attach_arrives_at_once() {
        let slot = WarnSlot::default();
        let recorder = Arc::new(Recorder::default());
        slot.attach(recorder.clone());
        slot.warn("now".into());
        assert_eq!(recorder.messages(), ["now"]);
    }

    #[test]
    fn a_second_attach_redirects() {
        let slot = WarnSlot::default();
        let first = Arc::new(Recorder::default());
        let second = Arc::new(Recorder::default());
        slot.attach(first.clone());
        slot.attach(second.clone());
        slot.warn("later".into());
        assert!(first.messages().is_empty());
        assert_eq!(second.messages(), ["later"]);
    }

    #[test]
    fn dropping_with_pending_messages_does_not_panic() {
        let slot = WarnSlot::default();
        slot.warn("lost to tracing".into());
        drop(slot);
    }
}
