//! The harness notes hooks left for the model: those queued for the next root prompt and the one
//! a `user_prompt_submit` hook added to the prompt being gated. Queued notes are prepended to the
//! prompt the model reads and the guardian judges, so both locks keep panicking on poison.

use std::sync::Mutex;

use crate::tools::lock::lock;

/// The harness notes hooks left for the model: those queued for the next root prompt and the
/// one a `user_prompt_submit` hook added to the prompt being gated.
#[derive(Default)]
pub struct HookContextQueue {
    queued: Mutex<Vec<String>>,
    prompt: Mutex<Vec<String>>,
}

impl HookContextQueue {
    /// Queues a harness note for the next root prompt.
    pub fn push(&self, note: String) {
        lock(&self.queued, "hook context").push(note);
    }

    /// Sets the note a `user_prompt_submit` hook added to the prompt being gated, replacing any
    /// left by an earlier gate. Kept apart from the session-start queue so a command that ends
    /// without a turn can drop it without dropping those.
    pub fn set_prompt(&self, note: Option<String>) {
        *lock(&self.prompt, "prompt context") = note.into_iter().collect();
    }

    /// Drops the prompt-gate note: the gated command ended without running its turn.
    pub fn clear_prompt(&self) {
        lock(&self.prompt, "prompt context").clear();
    }

    /// The queued notes, emptying the queue.
    pub fn take(&self) -> Vec<String> {
        let mut notes = std::mem::take(&mut *lock(&self.queued, "hook context"));
        notes.extend(std::mem::take(&mut *lock(&self.prompt, "prompt context")));
        notes
    }

    /// Drops the queued notes: the conversation they were for is gone.
    pub fn clear(&self) {
        lock(&self.queued, "hook context").clear();
        self.clear_prompt();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_then_take_returns_the_notes_in_order_and_empties_the_queue() {
        let queue = HookContextQueue::default();
        queue.push("first".into());
        queue.push("second".into());
        assert_eq!(queue.take(), ["first", "second"]);
        assert!(queue.take().is_empty());
    }

    #[test]
    fn take_returns_the_queued_notes_before_the_prompt_note() {
        let queue = HookContextQueue::default();
        queue.set_prompt(Some("gate".into()));
        queue.push("session".into());
        assert_eq!(queue.take(), ["session", "gate"]);
        assert!(queue.take().is_empty());
    }

    #[test]
    fn set_prompt_replaces_the_earlier_note_and_none_drops_it() {
        let queue = HookContextQueue::default();
        queue.set_prompt(Some("old".into()));
        queue.set_prompt(Some("new".into()));
        assert_eq!(queue.take(), ["new"]);
        queue.set_prompt(Some("old".into()));
        queue.set_prompt(None);
        assert!(queue.take().is_empty());
    }

    #[test]
    fn clear_prompt_leaves_the_queued_notes() {
        let queue = HookContextQueue::default();
        queue.push("session".into());
        queue.set_prompt(Some("gate".into()));
        queue.clear_prompt();
        assert_eq!(queue.take(), ["session"]);
    }

    #[test]
    fn clear_drops_both() {
        let queue = HookContextQueue::default();
        queue.push("session".into());
        queue.set_prompt(Some("gate".into()));
        queue.clear();
        assert!(queue.take().is_empty());
    }
}
