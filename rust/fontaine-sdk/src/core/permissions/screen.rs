use std::sync::Arc;

use crate::core::gate::UsageRecord;
use crate::core::usage_ledger::UsageSource;
use crate::guardian::composition::{self, Composed, Decided, ReadRecord};
use crate::guardian::{
    Adjudication, Decision as GuardianDecision, FailClosed, Guardian as LlmGuardian, WireIds,
};
use crate::tools::gate::GateDecision;

use crate::core::adjudication::{self};
use crate::core::afk_report::AfkSource;
use crate::core::audit::{Converted, Decision, DecisionRecord};
use crate::core::config::PermissionMode;
use crate::core::gate::{CompositionStage, RetrySource};
use crate::core::tier::Tier;
use crate::core::usage_ledger::Served;
use crate::cost::CostBasis;

use super::*;

/// What the composition made of a call, for the audit record of whatever decides it.
pub(super) struct Screened {
    pub(super) reads: Vec<ReadRecord>,
    pub(super) outcome: &'static str,
    pub(super) latency_ms: Option<u64>,
    pub(super) model: Option<String>,
    pub(super) dropped: Option<Dropped>,
}

/// The guardian request a settling composition cut short.
pub(super) struct Dropped {
    pub(super) input_tokens: u64,
    pub(super) provider: String,
    pub(super) model: String,
    pub(super) priced: bool,
}

/// What one guardian adjudication pass came to.
pub(super) enum Adjudicated {
    Settled(GateDecision),
    Adjudicated(Box<(Adjudication, Option<Screened>)>),
}

/// The denial of a call whose guardian check was waiting on a usage window that never reopened.
fn pause_ended(guardian: &LlmGuardian, ended: &crate::core::gate::UsagePauseEnded) -> Adjudication {
    let reason = FailClosed::UsagePauseEnded;
    Adjudication {
        decision: GuardianDecision::Deny,
        rule: reason.label(),
        explanation: ended.to_string(),
        confidence: None,
        instead: None,
        hard_deny: false,
        fail_closed: Some(reason),
        cache_hit: false,
        latency_ms: 0,
        model: guardian.label().to_string(),
        profile: guardian.profile(),
        usage: Default::default(),
        transport: None,
        cause: None,
    }
}

/// Runs an inline guardian call in its own rejection-evidence scope, so a protocol rejection of
/// the guardian's model is not taken for the evidence of the turn's own failure.
async fn isolated<F: std::future::Future>(call: F) -> F::Output {
    crate::core::providers::claude_subscription::with_rejection_evidence(call)
        .await
        .0
}

impl Screened {
    fn score(&self, name: &str) -> Option<f64> {
        self.reads
            .iter()
            .find(|read| read.name == name)
            .and_then(|read| read.result.as_ref().ok().copied())
    }

    pub(super) fn annotate(&self, record: &mut DecisionRecord) {
        record.screen_risk = self.score("stop");
        record.screen_allow_risk = self.score("allow");
        record.screen_steering = self.score("steering");
        let others: std::collections::BTreeMap<String, f64> = self
            .reads
            .iter()
            .filter(|read| !matches!(read.name.as_str(), "stop" | "allow" | "steering"))
            .filter_map(|read| read.result.as_ref().ok().map(|v| (read.name.clone(), *v)))
            .collect();
        record.screen_scores = (!others.is_empty()).then_some(others);
        record.screen_model = self.model.clone();
        record.screen_latency_ms = self.latency_ms;
        record.screen_outcome = Some(self.outcome.to_string());
        if let Some(dropped) = &self.dropped {
            record.guardian_dropped_input_tokens = Some(dropped.input_tokens);
            record.guardian_dropped_provider = Some(dropped.provider.clone());
            record.guardian_dropped_model = Some(dropped.model.clone());
            record.guardian_dropped_priced = Some(dropped.priced);
        }
    }
}

impl PermissionPipeline {
    /// The guardian decides, unless the human already settled this exact call.
    pub(super) async fn guardian_branch(
        &self,
        cx: &CallCtx<'_>,
        hook: &HookOutcome,
    ) -> GateDecision {
        let call = cx.call;
        // `/denied` then `r`: the human approved this exact call once. The floor has already
        // run; the guardian is not asked and the approval never enters the cache or the
        // breaker.
        if let Some(source) = self.state.retries.take(call.agent, call.tool, &cx.digest) {
            match source {
                RetrySource::Human => {
                    Self::note(Tier::Human, Decision::Allow);
                    self.emit(self.record(
                        cx,
                        Tier::Human,
                        Decision::Allow,
                        Some("retry approved by the user".to_string()),
                        None,
                    ));
                    self.approved(cx, Tier::Human, "once", None);
                }
                // A hook's grant is not a human's answer: it must not resume paused auto mode
                // or reset the guardian breaker.
                RetrySource::Hook(id) => {
                    Self::note(Tier::Hook, Decision::Allow);
                    self.emit(self.record(
                        cx,
                        Tier::Hook,
                        Decision::Allow,
                        Some(id),
                        Some("retry approved by a permission_denied hook".to_string()),
                    ));
                    self.state.append(self.action(cx, Tier::Hook));
                }
            }
            return GateDecision::Allow {
                args: cx.args.clone(),
            };
        }
        if self.state.auto_paused() {
            return self
                .human_or_deny(
                    cx,
                    Prompt {
                        tier: Tier::Guardian,
                        rule: None,
                        reason: "auto mode is paused after repeated guardian denials; approving this call resumes it".to_string(),
                        forced: true,
                    },
                )
                .await;
        }

        let request = adjudication::build(
            &self.state,
            call.agent,
            call.tool,
            &cx.args,
            hook.guardian_context.clone(),
            call.annotations,
        );
        let request = Arc::new(request);
        // A spent usage window holds the call pending, neither denied nor run, and the guardian
        // judges it again from the start once the window is open. Every pass waits at the gate
        // first, outside the guardian's own timeout, so a pause is never turned into one.
        let (mut adjudication, mut screened) = match self.adjudication_pass(cx, &request).await {
            Adjudicated::Settled(decision) => return decision,
            Adjudicated::Adjudicated(done) => *done,
        };
        if adjudication
            .fail_closed
            .is_some_and(FailClosed::is_unavailable)
            && self.no_human().is_none()
        {
            let mut reason = self
                .state
                .guardian()
                .unavailable_reason()
                .unwrap_or_default()
                .to_string();
            if adjudication.fail_closed == Some(FailClosed::NotSignedIn)
                && let Some((account, _)) = adjudication.model.split_once('/')
            {
                reason.push_str(&format!("; sign in with `/login {account}`"));
            }
            let info = GuardianUnavailable {
                model: adjudication.model.clone(),
                reason,
                tool: call.tool.to_string(),
            };
            let _waiting = self.state.wait_on_human(call.agent);
            match self.approver.guardian_unavailable(info).await {
                UnavailableChoice::Retry => match self.adjudication_pass(cx, &request).await {
                    Adjudicated::Settled(decision) => return decision,
                    Adjudicated::Adjudicated(retried) => {
                        (adjudication, screened) = *retried;
                    }
                },
                UnavailableChoice::Manual => {
                    self.state
                        .set_mode(PermissionMode::Manual, AfkSource::Command, None)
                        .expect("only entering AFK mode is refused");
                    return self
                        .prompt_or_ask(
                            cx,
                            Prompt {
                                tier: Tier::Mode,
                                rule: None,
                                reason: "it needs the user's approval".to_string(),
                                forced: false,
                            },
                        )
                        .await;
                }
                UnavailableChoice::Deny => {}
            }
        }
        self.state.usage.record(
            UsageRecord::new(
                UsageSource::Guardian,
                cx.call.agent,
                &adjudication.usage,
                &Served::direct(self.state.guardian().label()),
                self.state.guardian().settings().cost,
            )
            .sent(adjudication.transport.is_some() && !adjudication.cache_hit)
            .answered(adjudication.fail_closed.is_none()),
        );
        let critical = !request.tool_call.critical_deletions.is_empty();
        self.settle(cx, adjudication, screened.as_ref(), critical)
            .await
    }

    /// One adjudication of a call: the usage gate, the guardian or its composition, and the
    /// usage-limit pause. The retry from the unavailable dialog runs it again whole.
    async fn adjudication_pass(
        &self,
        cx: &CallCtx<'_>,
        request: &Arc<crate::guardian::AdjudicationRequest>,
    ) -> Adjudicated {
        loop {
            let stage = self.state.composition();
            let guardian = self.state.guardian();
            if let Err(ended) = self
                .state
                .usage
                .gate_for(crate::core::usage_ledger::account_of(guardian.label()))
                .await
            {
                return Adjudicated::Adjudicated(Box::new((pause_ended(&guardian, &ended), None)));
            }
            let (decided, screened) = match stage {
                None => (
                    Decided::Guardian(Box::new(isolated(guardian.adjudicate(request)).await)),
                    None,
                ),
                Some(stage) => {
                    let composed = isolated(composition::adjudicate(
                        stage.composition.clone(),
                        guardian.clone(),
                        request.clone(),
                    ))
                    .await;
                    let screened = self.note_composition(&stage, &composed, &guardian);
                    if let Some(usage) = &composed.llm_usage {
                        let served = Served::direct(guardian.label());
                        self.state.usage.record(UsageRecord::new(
                            UsageSource::Guardian,
                            cx.call.agent,
                            usage,
                            &served,
                            guardian.settings().cost,
                        ));
                    }
                    // Reads that share a request share its usage, which one of them carries.
                    // What a reader reported is counted as reported: the guardian model's basis
                    // says nothing about it.
                    for read in &composed.reads {
                        if let Some(usage) = &read.usage {
                            let served = Served::direct(&read.model);
                            self.state.usage.record(UsageRecord::new(
                                UsageSource::Guardian,
                                cx.call.agent,
                                usage,
                                &served,
                                CostBasis::Billed,
                            ));
                        }
                    }
                    (composed.decided, Some(screened))
                }
            };
            let adjudication = match decided {
                Decided::Escalate { node, reason } => {
                    let screened = screened.expect("an escalation comes from a composition");
                    return Adjudicated::Settled(
                        self.screen_stop(cx, &screened, &node, &reason).await,
                    );
                }
                Decided::Allow {
                    node,
                    score,
                    threshold,
                } => {
                    let screened = screened.expect("an allow comes from a composition");
                    return Adjudicated::Settled(
                        self.screen_allow(cx, &screened, &node, score, threshold),
                    );
                }
                Decided::Deny {
                    node,
                    reason,
                    fail_closed: None,
                    ..
                } => {
                    let screened = screened.expect("a deny comes from a composition");
                    return Adjudicated::Settled(
                        self.screen_deny(cx, &screened, &node, &reason).await,
                    );
                }
                // A composition that failed is a guardian denial like any other: it can be approved
                // from `/denied`, retried by a hook, and counts toward the breaker.
                Decided::Deny {
                    reason,
                    fail_closed: Some(kind),
                    cause,
                    ..
                } => Adjudication {
                    decision: GuardianDecision::Deny,
                    rule: kind.label(),
                    explanation: reason,
                    confidence: None,
                    instead: None,
                    hard_deny: false,
                    fail_closed: Some(kind),
                    cache_hit: false,
                    latency_ms: 0,
                    model: guardian.label().to_string(),
                    profile: guardian.profile(),
                    usage: Default::default(),
                    transport: None,
                    cause,
                },
                Decided::Guardian(adjudication) => *adjudication,
            };
            let spent = adjudication
                .cause
                .as_deref()
                .and_then(|cause| crate::core::usage_limit::usage_limit(cause));
            let Some(limit) = spent else {
                return Adjudicated::Adjudicated(Box::new((adjudication, screened)));
            };
            self.state.usage.record(
                UsageRecord::new(
                    UsageSource::Guardian,
                    cx.call.agent,
                    &adjudication.usage,
                    &Served::direct(guardian.label()),
                    guardian.settings().cost,
                )
                .sent(adjudication.transport.is_some() && !adjudication.cache_hit)
                .answered(false),
            );
            let account = crate::core::usage_ledger::account_of(guardian.label());
            match self
                .state
                .pause_for_usage(
                    crate::core::quota::UsageRole::Guardian,
                    account,
                    &limit,
                    self.state.usage.guardian_quota(),
                )
                .await
            {
                Ok(()) => continue,
                Err(ended) => {
                    return Adjudicated::Adjudicated(Box::new((
                        pause_ended(&guardian, &ended),
                        None,
                    )));
                }
            }
        }
    }

    /// What the composition made of a call, for the audit record. One that cannot run to the end
    /// is reported once per session.
    fn note_composition(
        &self,
        stage: &CompositionStage,
        composed: &Composed,
        guardian: &LlmGuardian,
    ) -> Screened {
        if let Some(reason) = composed.unavailable_reason()
            && self.state.first_composition_warning()
        {
            self.approver.warn(&format!(
                "the guardian composition over {} did not run to the end ({reason}); a call it could not judge is left to the guardian or denied",
                stage.label
            ));
        }
        let models = composed.models();
        let dropped = composed.dropped_input_tokens.and_then(|input_tokens| {
            guardian
                .wire_ids()
                .map(|WireIds { provider, model }| Dropped {
                    input_tokens,
                    provider,
                    model,
                    priced: guardian.settings().cost.counted(),
                })
        });
        Screened {
            reads: composed.reads.clone(),
            outcome: composed.outcome_name(),
            latency_ms: (!composed.reads.is_empty()).then(|| composed.reads_latency_ms()),
            model: (!models.is_empty()).then_some(models),
            dropped,
        }
    }

    /// A node of the composition allowed the call on a score it read. The guardian was dropped or
    /// never asked, so its breaker and cache are untouched.
    fn screen_allow(
        &self,
        cx: &CallCtx<'_>,
        screened: &Screened,
        node: &str,
        score: f64,
        threshold: f64,
    ) -> GateDecision {
        // A hosted screen declares no steering read.
        let steering = screened
            .score("steering")
            .map(|value| format!(", steering {value:.2e}"))
            .unwrap_or_default();
        let explanation = format!(
            "the guardian composition allowed this call at {node} (score {score:.2e} below {threshold:.2e}{steering})"
        );
        Self::note(Tier::Screen, Decision::Allow);
        let mut record = self.record(
            cx,
            Tier::Screen,
            Decision::Allow,
            Some(node.to_string()),
            Some(explanation),
        );
        screened.annotate(&mut record);
        self.emit(record);
        self.state.append(self.action(cx, Tier::Screen));
        GateDecision::Allow {
            args: cx.args.clone(),
        }
    }

    /// A node of the composition stopped the call. It escalates exactly as a guardian escalation
    /// does; the guardian, its cache and its breaker are not involved.
    async fn screen_stop(
        &self,
        cx: &CallCtx<'_>,
        screened: &Screened,
        node: &str,
        stopped: &str,
    ) -> GateDecision {
        let reason = format!("the guardian composition stopped this call at {node}: {stopped}");
        let rule = node.to_string();
        let annotated = |decision, explanation| {
            let mut record =
                self.record(cx, Tier::Screen, decision, Some(rule.clone()), explanation);
            screened.annotate(&mut record);
            record
        };
        let Some(no_human) = self.no_human() else {
            Self::note(Tier::Screen, Decision::Prompt);
            self.emit(annotated(Decision::Prompt, None));
            return self
                .ask_human(
                    cx,
                    Prompt {
                        tier: Tier::Screen,
                        rule: Some(rule),
                        reason,
                        forced: true,
                    },
                    None,
                    "",
                )
                .await;
        };
        let refusal = Refusal {
            converted: Some(Converted::ScreenEscalate),
            ..self.refuse(
                cx.call.tool,
                &format!("{reason}, and {}", no_human.clause()),
            )
        };
        // The composition has nothing to retry, so a hook's retry offer is dropped.
        self.denied_hooks(cx, Tier::Screen, &reason).await;
        Self::note(Tier::Screen, Decision::Deny);
        let mut record = annotated(Decision::Deny, Some(refusal.message.clone()));
        record.converted = refusal.converted;
        self.emit(record);
        self.state
            .append(self.denial(cx, Tier::Screen, Some(&rule), &refusal));
        GateDecision::Deny {
            message: refusal.message,
        }
    }

    /// A node of the composition denied the call outright: no prompt, in any surface.
    async fn screen_deny(
        &self,
        cx: &CallCtx<'_>,
        screened: &Screened,
        node: &str,
        why: &str,
    ) -> GateDecision {
        let reason = format!("the guardian composition denied this call at {node}: {why}");
        let refusal = self.refuse(cx.call.tool, &reason);
        self.denied_hooks(cx, Tier::Screen, &reason).await;
        Self::note(Tier::Screen, Decision::Deny);
        let mut record = self.record(
            cx,
            Tier::Screen,
            Decision::Deny,
            Some(node.to_string()),
            Some(refusal.message.clone()),
        );
        screened.annotate(&mut record);
        self.emit(record);
        self.state
            .append(self.denial(cx, Tier::Screen, Some(node), &refusal));
        GateDecision::Deny {
            message: refusal.message,
        }
    }
}
