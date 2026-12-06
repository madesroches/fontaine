use super::*;

/// Minimum gap between tree wakeups caused by `note_writing`.
pub(super) const WRITING_WAKE_INTERVAL: Duration = Duration::from_millis(250);

impl AgentTree {
    /// Counts a model call or a guardian call against `agent` and the session. Returns why the
    /// agent must stop, if this call spent its budget.
    pub fn debit(&self, agent: &str, spend: &Spend) -> Option<Exhausted> {
        let mut inner = self.lock();
        inner.session_spend.add(spend);
        let session = self.limits.session.exhausted(&inner.session_spend, true);
        let node = inner.nodes.get_mut(agent)?;
        node.spend.add(spend);
        let own = if node.info.parent.is_some() {
            node.budget.exhausted(&node.spend, false).or(session)
        } else {
            None
        };
        if let Some(why) = own {
            node.exhausted.get_or_insert(why);
        }
        drop(inner);
        self.changed.notify_waiters();
        own
    }

    /// Adds `chars` the model just wrote to `agent`'s current step. Wakes display watchers at most once
    /// per `WRITING_WAKE_INTERVAL` across the tree, since deltas arrive far faster than a
    /// surface can usefully redraw.
    pub fn note_writing(&self, agent: &str, chars: u64) {
        let mut inner = self.lock();
        let Some(node) = inner.nodes.get_mut(agent) else {
            return;
        };
        node.writing = node.writing.saturating_add(chars);
        let now = tokio::time::Instant::now();
        let due = inner
            .last_writing_wake
            .is_none_or(|at| now.duration_since(at) >= WRITING_WAKE_INTERVAL);
        if due {
            inner.last_writing_wake = Some(now);
        }
        drop(inner);
        if due {
            self.display.notify_waiters();
        }
    }

    /// Zeroes `agent`'s step counter and always wakes display watchers, so a finished step never
    /// lingers on screen.
    pub fn reset_writing(&self, agent: &str) {
        let mut inner = self.lock();
        let Some(node) = inner.nodes.get_mut(agent) else {
            return;
        };
        node.writing = 0;
        drop(inner);
        self.display.notify_waiters();
    }

    /// Characters written in `agent`'s current step; works for the root, which has no row.
    pub fn writing_of(&self, agent: &str) -> u64 {
        self.lock().nodes.get(agent).map_or(0, |n| n.writing)
    }

    pub fn spend_of(&self, agent: &str) -> Spend {
        self.lock()
            .nodes
            .get(agent)
            .map(|n| n.spend)
            .unwrap_or_default()
    }

    /// The spend of every agent below the root.
    pub fn subagent_spend(&self) -> Spend {
        let inner = self.lock();
        let mut total = Spend::default();
        for node in inner.nodes.values().filter(|n| n.info.parent.is_some()) {
            total.add(&node.spend);
        }
        total
    }

    /// Everything spent in the session, including agents `/clear` has removed; the tally the
    /// session spend cap is enforced against.
    pub fn session_spend(&self) -> Spend {
        self.lock().session_spend
    }

    pub fn exhausted_of(&self, agent: &str) -> Option<Exhausted> {
        self.lock().nodes.get(agent).and_then(|n| n.exhausted)
    }

    /// True the first time it is called: the one-time notice that a cost cap cannot be
    /// measured on an unpriced model.
    pub fn first_unpriced_cap(&self) -> bool {
        !self.unpriced_noticed.swap(true, Ordering::SeqCst)
    }

    /// True the first time it is called for `reference`: the one-time notice that a model's facts
    /// are derived rather than listed.
    pub fn first_facts_notice(&self, reference: &str) -> bool {
        // Only gates a warning, so a poisoned set is still usable.
        lock_recovering(&self.facts_noticed).insert(reference.to_string())
    }
}
