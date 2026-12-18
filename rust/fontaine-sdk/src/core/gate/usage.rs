//! The session's usage accounting: what each model call cost, the pause that holds provider
//! calls while an account's window is spent, and how long a surface lets that pause last.

use std::sync::{Arc, RwLock};

use rig_core::completion::Usage;

use crate::agents::budget::Spend;
use crate::agents::tree::AgentTree;
use crate::core::quota::{QuotaSource, UsageRole};
use crate::core::usage_ledger::{CacheWrites, Served, UsageLedger, UsageSource};
use crate::core::usage_pause::{PauseEnd, PauseInfo, UsagePause, describe_reset};
use crate::cost::CostBasis;
use crate::tools::lock::{read, write};

/// How long a surface lets a usage pause last. The default waits for as long as it takes, which
/// only a session whose human can cancel should.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageWait {
    /// The longest wait; `None` for no limit.
    pub cap: Option<std::time::Duration>,
    /// The longest wait while AFK is on, when nobody is there to cancel.
    pub afk_cap: Option<std::time::Duration>,
    /// Do not wait at all: the first pause ends at once as a failure.
    pub exit: bool,
}

/// A usage pause that ended in failure, which the run that waited on it must not outlive.
#[derive(Clone, Debug)]
pub struct UsagePauseEnded {
    pub end: PauseEnd,
    pub info: PauseInfo,
}

impl std::fmt::Display for UsagePauseEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let how = match self.end {
            PauseEnd::CapReached => "the wait reached its limit",
            _ => "the wait was cancelled",
        };
        write!(
            f,
            "the {} account's usage window is spent ({}); {how}",
            self.info.account,
            describe_reset(self.info.reset_at, std::time::SystemTime::now()),
        )
    }
}

impl std::error::Error for UsagePauseEnded {}

/// A usage report as the agent tree counts it.
pub fn spend_of(usage: &Usage, basis: CostBasis) -> Spend {
    Spend {
        input_tokens: usage.input_tokens.unwrap_or(0),
        output_tokens: usage.output_tokens.unwrap_or(0),
        cost_usd: usage.cost.map(|cost| cost.total),
        unpriced_tokens: if usage.cost.is_none() {
            usage.input_tokens.unwrap_or(0) + usage.output_tokens.unwrap_or(0)
        } else {
            0
        },
        estimated: usage.cost.is_some() && basis.estimated(),
    }
}

/// One model call, as the session records it.
pub struct UsageRecord<'a> {
    pub source: UsageSource,
    pub agent: &'a str,
    pub usage: &'a Usage,
    /// Cache writes split by lifetime, when the reply reported them.
    pub writes: Option<CacheWrites>,
    /// False for a record that stands for no request.
    pub sent: bool,
    /// False when the request failed without an answer from the provider.
    pub answered: bool,
    /// The model that made the call and the role it was asked for under.
    pub served: &'a Served,
    /// How the call's cost is treated.
    pub basis: CostBasis,
}

impl<'a> UsageRecord<'a> {
    /// A sent, answered request with no split cache writes.
    pub fn new(
        source: UsageSource,
        agent: &'a str,
        usage: &'a Usage,
        served: &'a Served,
        basis: CostBasis,
    ) -> Self {
        UsageRecord {
            source,
            agent,
            usage,
            writes: None,
            sent: true,
            answered: true,
            served,
            basis,
        }
    }

    pub fn writes(mut self, writes: Option<CacheWrites>) -> Self {
        self.writes = writes;
        self
    }

    pub fn sent(mut self, sent: bool) -> Self {
        self.sent = sent;
        self
    }

    pub fn answered(mut self, answered: bool) -> Self {
        self.answered = answered;
        self
    }
}

/// What the session spent and how its usage windows are holding: the ledger, the pause, the wait
/// bounds and the guardian's quota source.
pub struct UsageAccounting {
    ledger: UsageLedger,
    pause: UsagePause,
    wait: RwLock<UsageWait>,
    /// Where the guardian's account reads its own usage figures, for a pause on that account.
    guardian_quota: RwLock<Option<Arc<dyn QuotaSource>>>,
    /// Debited for every recorded call.
    agents: Arc<AgentTree>,
}

impl UsageAccounting {
    pub(super) fn new(agents: Arc<AgentTree>) -> Self {
        UsageAccounting {
            ledger: UsageLedger::default(),
            pause: UsagePause::new(),
            wait: RwLock::new(UsageWait::default()),
            guardian_quota: RwLock::new(None),
            agents,
        }
    }

    /// Records one model call: in the usage ledger under its source and against its agent's
    /// budget. Only a request that was sent, that the provider answered and whose model is known
    /// proves the paused account's window open.
    pub fn record(&self, record: UsageRecord<'_>) {
        self.ledger.record(
            record.source,
            record.usage,
            record.writes,
            record.sent,
            record.served,
            record.basis,
        );
        self.agents
            .debit(record.agent, &spend_of(record.usage, record.basis));
        // Only the paused account's own answer proves its window open, whoever held the probe.
        // A call whose account is unknown proves nothing.
        if record.sent && record.answered && !record.served.model.is_empty() {
            self.pause.note_success(record.served.account());
        }
    }

    pub fn ledger(&self) -> &UsageLedger {
        &self.ledger
    }

    /// Every provider call waits at this pause while it is in force.
    pub fn pause(&self) -> &UsagePause {
        &self.pause
    }

    /// How the surface wants usage pauses bounded.
    pub fn set_wait(&self, wait: UsageWait) {
        *write(&self.wait, "usage wait") = wait;
    }

    pub fn wait(&self) -> UsageWait {
        *read(&self.wait, "usage wait")
    }

    pub fn set_guardian_quota(&self, source: Option<Arc<dyn QuotaSource>>) {
        *write(&self.guardian_quota, "guardian quota") = source;
    }

    pub fn guardian_quota(&self) -> Option<Arc<dyn QuotaSource>> {
        read(&self.guardian_quota, "guardian quota").clone()
    }

    /// The longest a pause started now may last: none at all for `exit`, the cap otherwise, and
    /// the AFK cap while AFK is on because nobody can cancel then.
    pub(super) fn deadline(&self, afk_on: bool) -> Option<std::time::Duration> {
        let wait = self.wait();
        if wait.exit {
            return Some(std::time::Duration::ZERO);
        }
        wait.cap.or_else(|| wait.afk_cap.filter(|_| afk_on))
    }

    /// The gate every provider call waits at.
    pub async fn gate(&self) -> Result<(), UsagePauseEnded> {
        match self.pause.wait_open().await {
            Some(end) if end.is_failure() => Err(self.ended(end)),
            _ => Ok(()),
        }
    }

    /// [`gate`](Self::gate) for a request made while no run is in flight (a side question, an
    /// advisor consult, a set-up scan). A wait cancelled earlier belonged to that run, so it does
    /// not fail this request too.
    pub async fn gate_idle(&self) -> Result<(), UsagePauseEnded> {
        self.pause.clear_failure();
        self.gate().await
    }

    /// [`gate`](Self::gate) for a call to a known `account`, which alone may take the probe of a
    /// pause on that account.
    pub async fn gate_for(&self, account: &str) -> Result<(), UsagePauseEnded> {
        let admission = self.pause.admit_for(account).await;
        // Detached: the answer comes from `note_success` or the next limit.
        if let Some(token) = admission.probe {
            token.detach();
        }
        match admission.end {
            Some(end) if end.is_failure() => Err(self.ended(end)),
            _ => Ok(()),
        }
    }

    pub(super) fn ended(&self, end: PauseEnd) -> UsagePauseEnded {
        let info = self
            .pause
            .ended_info()
            .unwrap_or_else(|| PauseInfo::new(UsageRole::Main, "the", None));
        UsagePauseEnded { end, info }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tree::Limits;
    use crate::core::usage_pause::FIRST_PROBE_INTERVAL;
    use crate::tools::gate::ROOT_AGENT;

    #[test]
    fn spend_of_counts_the_tokens_of_a_call_with_no_price_as_unpriced() {
        let mut usage = Usage::new();
        usage.input_tokens = Some(30);
        usage.output_tokens = Some(12);
        let unpriced = spend_of(&usage, CostBasis::Billed);
        assert_eq!(unpriced.unpriced_tokens, 42);
        assert_eq!(unpriced.cost_usd, None);

        usage.cost = Some(rig_core::completion::Cost::from_total(0.5));
        let priced = spend_of(&usage, CostBasis::Billed);
        assert_eq!(priced.unpriced_tokens, 0);
        assert_eq!(priced.cost_usd, Some(0.5));
    }

    fn accounting() -> UsageAccounting {
        UsageAccounting::new(Arc::new(AgentTree::builder(Limits::default(), 1).build()))
    }

    /// Engages a pause on `account` and leaves its probe claimed.
    async fn engage_and_claim(accounting: &UsageAccounting, account: &str) {
        let pause = accounting.pause();
        pause.engage(PauseInfo::new(UsageRole::Main, account, None));
        tokio::time::sleep(FIRST_PROBE_INTERVAL * 2).await;
        pause
            .admit_for(account)
            .await
            .probe
            .expect("the probe is open")
            .detach();
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_sent_answered_request_on_a_known_model_ends_a_claimed_pause() {
        let accounting = accounting();
        let usage = Usage::new();
        let served = Served::direct("a/m");
        let record = || {
            UsageRecord::new(
                UsageSource::Main,
                ROOT_AGENT,
                &usage,
                &served,
                CostBasis::Billed,
            )
        };

        engage_and_claim(&accounting, "a").await;
        accounting.record(record().sent(false));
        assert!(accounting.pause().is_paused());
        accounting.record(record().answered(false));
        assert!(accounting.pause().is_paused());
        accounting.record(record());
        assert!(!accounting.pause().is_paused());

        let unknown = Served::direct("");
        engage_and_claim(&accounting, "").await;
        accounting.record(UsageRecord::new(
            UsageSource::Main,
            ROOT_AGENT,
            &usage,
            &unknown,
            CostBasis::Billed,
        ));
        assert!(accounting.pause().is_paused());
    }
}
