use std::path::Path;

use crate::guardian::Adjudication;
use crate::tools::gate::GateDecision;

use crate::core::adjudication::action_summary;
use crate::core::audit::{Converted, Decision, DecisionRecord};
use crate::core::destructive::touched_paths;
use crate::core::gate::SessionState;
use crate::core::ledger::{Record, RemoteSender};
use crate::core::tier::Tier;

use super::*;

/// Which kind of would-prompt outcome a prompt of this tier was.
pub(super) fn converted_of(tier: Tier) -> Converted {
    match tier {
        Tier::Guardian => Converted::BreakerPaused,
        Tier::AskRule => Converted::AskRule,
        Tier::ProtectedPath => Converted::Floor,
        Tier::Hook => Converted::Hook,
        _ => Converted::Mode,
    }
}

/// The audit explanation of an answer a remote device gave.
pub(super) fn answered_by(by: &RemoteSender) -> String {
    format!(
        "answered by remote device {} (dialog {})",
        by.node, by.message_id
    )
}

/// The audit append and the `tool_decision` event for one decision, without the decision feed.
pub(crate) fn record_decision(state: &SessionState, record: &DecisionRecord) {
    if let Err(e) = state.audit.append(record) {
        state.sink_failed(crate::core::gate::Sink::Audit, &e);
    }
    tracing::info!(
        target: TARGET,
        tool_name = state.telemetry_tool_name(&record.tool),
        agent.id = record.agent_id.as_str(),
        agent.type = state.agents().type_of(&record.agent_id).as_deref().unwrap_or("main"),
        tool_use_id = record.tool_use_id.as_deref().unwrap_or(""),
        tier = record.tier.as_str(),
        decision = record.decision.as_str(),
        permission_mode = record.permission_mode.as_str(),
        headless = record.headless,
        human_channel = record.human_channel.as_str(),
        latency_ms = record.latency_ms,
        guardian.model = record.guardian_model.as_deref(),
        guardian.profile = record.guardian_profile.as_deref(),
        guardian.verdict = record.guardian_verdict.as_deref(),
        guardian.confidence = record.confidence,
        guardian.cache_hit = record.guardian_cache_hit,
        guardian.latency_ms = record.guardian_latency_ms,
        fail_closed_reason = record.fail_closed_reason.as_deref(),
        screen.outcome = record.screen_outcome.as_deref(),
        screen.risk = record.screen_risk,
        screen.allow_risk = record.screen_allow_risk,
        screen.steering = record.screen_steering,
        screen.model = record.screen_model.as_deref(),
        screen.latency_ms = record.screen_latency_ms,
        guardian.dropped_input_tokens = record.guardian_dropped_input_tokens,
        guardian.dropped_provider = record.guardian_dropped_provider.as_deref(),
        guardian.dropped_model = record.guardian_dropped_model.as_deref(),
        guardian.dropped_priced = record.guardian_dropped_priced,
        "tool_decision"
    );
}

impl PermissionPipeline {
    pub(super) fn record(
        &self,
        cx: &CallCtx<'_>,
        tier: Tier,
        decision: Decision,
        rule: Option<String>,
        explanation: Option<String>,
    ) -> DecisionRecord {
        let mut record = DecisionRecord::new(
            self.state.session_id.clone(),
            cx.call.agent.to_string(),
            cx.call.tool.to_string(),
            cx.digest.clone(),
            tier,
            decision,
            cx.mode.as_str().to_string(),
            self.human != HumanChannel::Present,
        );
        record.human_channel = self.human.as_str().to_string();
        record.afk = self.state.afk_on();
        record.agent_name = self
            .state
            .agents()
            .is_child(cx.call.agent)
            .then(|| self.state.agents().name_of(cx.call.agent));
        record.tool_use_id = cx.tool_use_id.clone();
        record.original_args_digest = cx.original_digest.clone();
        record.rule = rule;
        record.latency_ms = cx.started.elapsed().as_millis() as u64;
        record.explanation = explanation;
        record
    }

    /// The guardian's part of a record.
    pub(super) fn with_guardian(
        mut record: DecisionRecord,
        adjudication: &Adjudication,
        screened: Option<&Screened>,
    ) -> DecisionRecord {
        if let Some(screened) = screened {
            screened.annotate(&mut record);
        }
        record.confidence = adjudication.confidence;
        record.guardian_model = Some(adjudication.model.clone());
        record.guardian_profile = Some(adjudication.profile.as_str().to_string());
        record.guardian_verdict = Some(adjudication.decision.as_str().to_string());
        record.guardian_cache_hit = Some(adjudication.cache_hit);
        record.verdict_transport = adjudication.transport.map(|t| t.as_str().to_string());
        record.guardian_latency_ms = Some(adjudication.latency_ms);
        record.fail_closed_reason = adjudication.fail_closed.map(|r| r.as_str().to_string());
        record
            .explanation
            .get_or_insert_with(|| adjudication.explanation.clone());
        record.instead = adjudication.instead.as_deref().map(explanation_of);
        record
    }

    /// Puts the decision on the `fontaine.permission` span.
    pub(super) fn note(tier: Tier, decision: Decision) {
        let span = tracing::Span::current();
        span.record("tier", tier.as_str());
        span.record("decision", decision.as_str());
    }

    /// What the ledger keeps of an executed call. The paths a read-only fast-path call names
    /// are not kept: reading does not create anything.
    pub(super) fn action(&self, cx: &CallCtx<'_>, tier: Tier) -> Record {
        let paths = if matches!(tier, Tier::ReadOnlyFastPath | Tier::Tier05) {
            Vec::new()
        } else {
            touched_paths(
                cx.call.tool,
                &cx.args,
                &self.state.scope(),
                self.state.memory_root.as_deref(),
            )
        };
        // Checked before the tool runs. A shell command only names paths, so its words prove
        // nothing was created; only `write` and `memory` create files (`edit` reads its target
        // first) — without `memory` here a follow-up save of its own topic would read back as
        // possibly pre-existing.
        let created = if matches!(cx.call.tool, "write" | "memory") {
            paths
                .iter()
                .filter(|p| !Path::new(p).exists())
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        Record::Action {
            tool: cx.call.tool.to_string(),
            agent: cx.call.agent.to_string(),
            paths,
            created,
            summary: action_summary(cx.call.tool, &cx.args),
            tier: Some(tier),
            tool_use_id: cx.tool_use_id.clone(),
            digest: Some(cx.digest.clone()),
            remote_config: crate::core::destructive::may_change_git_remotes(cx.call.tool, &cx.args),
        }
    }

    pub(super) fn denial(
        &self,
        cx: &CallCtx<'_>,
        tier: Tier,
        rule: Option<&str>,
        refusal: &Refusal,
    ) -> Record {
        self.denial_by(cx, tier, rule, refusal, None)
    }

    /// `denial` for a call a remote device refused, so the record names the device.
    pub(super) fn denial_by(
        &self,
        cx: &CallCtx<'_>,
        tier: Tier,
        rule: Option<&str>,
        refusal: &Refusal,
        by: Option<&RemoteSender>,
    ) -> Record {
        Record::Denial {
            tool: cx.call.tool.to_string(),
            agent: cx.call.agent.to_string(),
            reason: refusal.message.clone(),
            rule: Some(rule.unwrap_or(tier.as_str()).to_string()),
            summary: action_summary(cx.call.tool, &cx.args),
            tier: Some(tier),
            tool_use_id: cx.tool_use_id.clone(),
            digest: Some(cx.digest.clone()),
            paths: touched_paths(
                cx.call.tool,
                &cx.args,
                &self.state.scope(),
                self.state.memory_root.as_deref(),
            ),
            converted: refusal.converted,
            fail_closed: refusal.fail_closed.map(str::to_string),
            explanation: Some(explanation_of(&refusal.why)),
            remote: by.cloned(),
        }
    }

    pub(super) fn allow(&self, cx: &CallCtx<'_>, tier: Tier, rule: Option<String>) -> GateDecision {
        Self::note(tier, Decision::Allow);
        self.emit(self.record(cx, tier, Decision::Allow, rule, None));
        self.state.append(self.action(cx, tier));
        // Routine edits between denials keep a run of them from pausing `auto` for an absent
        // user; the guardian breaker's pause itself is only lifted by a human.
        if matches!(
            tier,
            Tier::TrackedEdit | Tier::ScratchWrite | Tier::ShellEdit
        ) {
            self.state.guardian_allowed();
        }
        GateDecision::Allow {
            args: cx.args.clone(),
        }
    }

    pub(super) async fn deny(
        &self,
        cx: &CallCtx<'_>,
        tier: Tier,
        rule: Option<String>,
        refusal: Refusal,
    ) -> GateDecision {
        Self::note(tier, Decision::Deny);
        let mut record = self.record(
            cx,
            tier,
            Decision::Deny,
            rule.clone(),
            Some(refusal.message.clone()),
        );
        record.converted = refusal.converted;
        self.emit(record);
        self.state
            .append(self.denial(cx, tier, rule.as_deref(), &refusal));
        // The deterministic floor and the mode have no retry grant to give, so a hook's `retry`
        // changes nothing here; the hook still hears about the denial.
        self.denied_hooks(cx, tier, &refusal.message).await;
        GateDecision::Deny {
            message: refusal.message,
        }
    }

    /// Audit log first, then the telemetry event, then whoever follows the decision feed.
    pub(super) fn emit(&self, record: DecisionRecord) {
        record_decision(&self.state, &record);
        self.state.publish(record);
    }
}
