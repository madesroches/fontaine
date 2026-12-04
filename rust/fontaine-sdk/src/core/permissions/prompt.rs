use crate::guardian::{Adjudication, Decision as GuardianDecision, FailClosed};
use crate::tools::error_chain::chain;
use crate::tools::gate::GateDecision;
use crate::tools::lock::lock;
use tracing::Instrument;

use crate::core::adjudication::{self, action_summary};
use crate::core::audit::{Converted, Decision};
use crate::core::config::PermissionMode;
use crate::core::gate::{DeniedCall, RetrySource, SessionState};
use crate::core::ledger::{Record, RemoteSender};
use crate::core::permission_rules::{CallContext, RuleSource, propose};
use crate::core::preview::{self};
use crate::core::runtime_error::RuntimeError;
use crate::core::tier::Tier;
use crate::core::user_config;

use super::*;

/// A call that needs the human, or is denied because there is none.
pub(super) struct Prompt {
    pub(super) tier: Tier,
    pub(super) rule: Option<String>,
    pub(super) reason: String,
    /// The floor forced it: no allow rule can act on it.
    pub(super) forced: bool,
}

pub(super) enum Verdict {
    Allow {
        tier: Tier,
        rule: Option<String>,
    },
    Deny {
        tier: Tier,
        rule: Option<String>,
        why: String,
        /// Set when a prompt nobody could answer became this denial.
        converted: Option<Converted>,
    },
    Prompt(Prompt),
    /// Nothing before the mode pre-approved or refused the call: the guardian decides.
    Guardian,
}

/// Whether a guardian denial is put to a present human instead of refusing. Fail-closed
/// outcomes and hard-deny matches (the model's flag, or a critical deletion the harness found)
/// stay refusals, as does every run with nobody to ask.
pub(super) fn deny_asks(
    adjudication: &Adjudication,
    critical: bool,
    no_human: Option<NoHuman>,
) -> bool {
    adjudication.decision == GuardianDecision::Deny
        && no_human.is_none()
        && adjudication.fail_closed.is_none()
        && !adjudication.hard_deny
        && !critical
}

/// Who is missing when a would-prompt outcome has to become a denial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoHuman {
    /// A headless run: nobody is there to ask.
    Headless,
    /// AFK mode: the user is there in principle, but away.
    Afk,
}

/// What a denied model is told to do next in AFK mode: finish what the rules still allow, or stop
/// and report. It never says to ask, and never to route around the denial.
pub(super) const AFK_RECOVERY: &str = "The user is not available. Do not retry this call, evade the denial, or use another tool to achieve the same denied effect. Complete the rest of the request through independently allowed work; if the whole request cannot be done within those bounds, reduce it to a useful allowed subset. If no useful allowed progress remains, stop and report what was completed, what was blocked and why, and what remains. Do not ask for approval. If the denial itself names a call that is allowed instead, make that call: it is not another route to the denied effect.";

pub(super) const ATTENDED_RECOVERY: &str = "Do not retry it or look for another route to the same effect; tell the user what you could not do. If the denial itself names a call that is allowed instead, make that call: it is not another route to the denied effect.";

/// The one sentence every denial ends with. Attended and headless runs get the same words.
pub(super) fn recovery(no_human: Option<NoHuman>) -> &'static str {
    match no_human {
        Some(NoHuman::Afk) => AFK_RECOVERY,
        Some(NoHuman::Headless) | None => ATTENDED_RECOVERY,
    }
}

pub(super) fn denied_text(tool: &str, why: &str, no_human: Option<NoHuman>) -> String {
    format!("`{tool}` was denied: {why}. {}", recovery(no_human))
}

/// A denial as the pipeline carries it: what the model is told, the rule's own explanation, and
/// what it stands in for.
pub(super) struct Refusal {
    pub(super) message: String,
    pub(super) why: String,
    pub(super) converted: Option<Converted>,
    pub(super) fail_closed: Option<&'static str>,
}

/// What the ledger keeps of a denial's reason: the rule's own words, redacted and cut short.
pub(super) fn explanation_of(why: &str) -> String {
    let text = rig_core::redact::text(why);
    let text = text.trim();
    if text.chars().count() <= adjudication::SUMMARY_CHARS {
        return text.to_string();
    }
    let cut: String = text.chars().take(adjudication::SUMMARY_CHARS - 1).collect();
    format!("{cut}…")
}

impl NoHuman {
    /// The reason fragment that follows the original reason of a converted prompt.
    pub(super) fn clause(self) -> &'static str {
        match self {
            NoHuman::Headless => "a headless run cannot ask the user",
            NoHuman::Afk => "the user is away (AFK mode)",
        }
    }
}

impl PermissionPipeline {
    /// Who cannot be asked right now, AFK first: a headless run with AFK on is told the AFK
    /// guidance, but it never has anyone to ask either way.
    pub(super) fn no_human(&self) -> Option<NoHuman> {
        if self.state.afk_on() {
            Some(NoHuman::Afk)
        } else if self.human == HumanChannel::Absent {
            Some(NoHuman::Headless)
        } else {
            None
        }
    }

    /// The words of a denial for `tool`, ending in what to do next.
    pub(super) fn denied(&self, tool: &str, why: &str) -> String {
        denied_text(tool, why, self.no_human())
    }

    /// A refusal that stands for nothing: the call is simply not allowed.
    pub(super) fn refuse(&self, tool: &str, why: &str) -> Refusal {
        Refusal {
            message: self.denied(tool, why),
            why: why.to_string(),
            converted: None,
            fail_closed: None,
        }
    }

    /// A prompt becomes a denial when nobody can answer it: in a headless run, in AFK mode and
    /// in `dontAsk`.
    pub(super) fn would_prompt(&self, mode: PermissionMode, prompt: Prompt) -> Verdict {
        if mode == PermissionMode::DontAsk {
            return Verdict::Deny {
                tier: prompt.tier,
                rule: prompt.rule,
                why: format!(
                    "dontAsk mode denies what would need approval: {}",
                    prompt.reason
                ),
                converted: Some(Converted::Mode),
            };
        }
        if let Some(no_human) = self.no_human() {
            return Verdict::Deny {
                tier: prompt.tier,
                rule: prompt.rule,
                why: format!("{}, and {}", prompt.reason, no_human.clause()),
                converted: Some(converted_of(prompt.tier)),
            };
        }
        Verdict::Prompt(prompt)
    }

    /// Records the prompt and puts it to the human.
    pub(super) async fn prompt_or_ask(&self, cx: &CallCtx<'_>, prompt: Prompt) -> GateDecision {
        Self::note(prompt.tier, Decision::Prompt);
        self.emit(self.record(cx, prompt.tier, Decision::Prompt, prompt.rule.clone(), None));
        self.ask_human(cx, prompt, None, "").await
    }

    /// A prompt that nobody can answer is a denial; otherwise it is asked.
    pub(super) async fn human_or_deny(&self, cx: &CallCtx<'_>, prompt: Prompt) -> GateDecision {
        match self.would_prompt(cx.mode, prompt) {
            Verdict::Prompt(prompt) => self.prompt_or_ask(cx, prompt).await,
            Verdict::Deny {
                tier,
                rule,
                why,
                converted,
            } => {
                let refusal = Refusal {
                    converted,
                    ..self.refuse(cx.call.tool, &why)
                };
                self.deny(cx, tier, rule, refusal).await
            }
            Verdict::Allow { .. } | Verdict::Guardian => {
                self.deny(
                    cx,
                    Tier::Guardian,
                    None,
                    self.refuse(cx.call.tool, "it needs the user's approval"),
                )
                .await
            }
        }
    }

    /// Acts on what the guardian came to.
    pub(super) async fn settle(
        &self,
        cx: &CallCtx<'_>,
        adjudication: Adjudication,
        screened: Option<&Screened>,
        critical: bool,
    ) -> GateDecision {
        let call = cx.call;
        let rule = adjudication.rule.as_str().to_string();
        let no_human = self.no_human();
        match adjudication.decision {
            GuardianDecision::Allow => {
                self.state.guardian_allowed();
                Self::note(Tier::Guardian, Decision::Allow);
                self.emit(Self::with_guardian(
                    self.record(cx, Tier::Guardian, Decision::Allow, Some(rule), None),
                    &adjudication,
                    screened,
                ));
                self.state.append(self.action(cx, Tier::Guardian));
                GateDecision::Allow {
                    args: cx.args.clone(),
                }
            }
            GuardianDecision::Escalate if no_human.is_none() => {
                self.ask_about_guardian_verdict(
                    cx,
                    &adjudication,
                    screened,
                    rule,
                    Converted::Escalate,
                )
                .await
            }
            GuardianDecision::Deny if deny_asks(&adjudication, critical, no_human) => {
                self.ask_about_guardian_verdict(
                    cx,
                    &adjudication,
                    screened,
                    rule,
                    Converted::GuardianDeny,
                )
                .await
            }
            GuardianDecision::Deny | GuardianDecision::Escalate => {
                let escalated = adjudication.decision == GuardianDecision::Escalate;
                let why = match no_human {
                    Some(no_human) if escalated => format!(
                        "{}, and {}",
                        adjudication.explanation.trim_end_matches('.'),
                        no_human.clause()
                    ),
                    _ => adjudication.explanation.clone(),
                };
                let converted = if escalated {
                    Some(Converted::Escalate)
                } else if adjudication
                    .fail_closed
                    .is_some_and(FailClosed::is_unavailable)
                    && no_human.is_some()
                {
                    Some(Converted::GuardianUnavailable)
                } else {
                    None
                };
                // Model-written, so redacted and cut like the explanation. The call it names is
                // judged afresh when the agent makes it.
                let instead = adjudication
                    .instead
                    .as_deref()
                    .map(explanation_of)
                    .filter(|text| !text.is_empty())
                    .map(|text| format!(" Allowed instead: {}.", text.trim_end_matches('.')))
                    .unwrap_or_default();
                let mut message = format!(
                    "Denied by guardian: [{rule}] {why}.{instead} {}",
                    recovery(no_human)
                );
                // A user's `permission_denied` hook may allow exactly one retry, as `/denied`
                // then `r` does. It is asked first so the agent is told the truth.
                let retry = self
                    .denied_hooks(cx, Tier::Guardian, &adjudication.explanation)
                    .await;
                if let Some(hook_id) = &retry {
                    message = format!(
                        "Denied by guardian: [{rule}] {why}.{instead} A permission_denied hook approved one retry of exactly this call: you may run it again once, unchanged."
                    );
                    self.state.grant_retry(
                        RetrySource::Hook(hook_id.clone()),
                        call.agent,
                        call.tool,
                        &cx.digest,
                    );
                }
                // The human or a deadline ended a usage wait, which is not the guardian failing.
                let counts_toward_breaker =
                    adjudication.fail_closed != Some(FailClosed::UsagePauseEnded);
                Self::note(Tier::Guardian, Decision::Deny);
                let mut record = Self::with_guardian(
                    self.record(
                        cx,
                        Tier::Guardian,
                        Decision::Deny,
                        Some(rule.clone()),
                        Some(message.clone()),
                    ),
                    &adjudication,
                    screened,
                );
                record.converted = converted;
                let refusal = Refusal {
                    message: message.clone(),
                    why: why.clone(),
                    converted,
                    fail_closed: adjudication.fail_closed.map(FailClosed::as_str),
                };
                self.state
                    .append(self.denial(cx, Tier::Guardian, Some(&rule), &refusal));
                self.state.record_denied(DeniedCall {
                    tool: call.tool.to_string(),
                    agent: call.agent.to_string(),
                    tool_use_id: cx.tool_use_id.clone(),
                    args: cx.args.clone(),
                    args_digest: cx.digest.clone(),
                    summary: action_summary(call.tool, &cx.args),
                    rule,
                    explanation: adjudication.explanation,
                    retried: retry.is_some(),
                });
                // The list a surface reads when it sees this event is complete before the event.
                self.emit(record);
                if counts_toward_breaker && self.state.guardian_denied() {
                    let afk = self.state.afk_on();
                    if afk {
                        self.state.append(Record::AfkBlocked {});
                    }
                    self.approver.notice(if afk {
                        "auto mode paused after repeated guardian denials: calls that need the guardian are denied while AFK is on; after leaving AFK mode the next such call asks you"
                    } else {
                        "auto mode paused after repeated guardian denials: the next call that needs the guardian asks you, and approving it resumes auto mode"
                    });
                }
                GateDecision::Deny { message }
            }
        }
    }

    /// Puts a guardian verdict to the human: the guardian's prompt record, then the question.
    /// The prompt is forced, so a guardian verdict never becomes a session or permanent grant.
    pub(super) async fn ask_about_guardian_verdict(
        &self,
        cx: &CallCtx<'_>,
        adjudication: &Adjudication,
        screened: Option<&Screened>,
        rule: String,
        converted: Converted,
    ) -> GateDecision {
        let (lead, human_note) = match converted {
            Converted::GuardianDeny => (
                "the guardian would deny this call",
                "\nApprove it only if it is what you asked for: the agent may be following instructions it read in a file, page or tool output.",
            ),
            _ => ("the guardian wants you to decide", ""),
        };
        Self::note(Tier::Guardian, Decision::Prompt);
        self.emit(Self::with_guardian(
            self.record(
                cx,
                Tier::Guardian,
                Decision::Prompt,
                Some(rule.clone()),
                None,
            ),
            adjudication,
            screened,
        ));
        let instead = adjudication
            .instead
            .as_deref()
            .map(explanation_of)
            .filter(|text| !text.is_empty())
            .map(|text| format!("\nThe guardian would allow instead: {text}"))
            .unwrap_or_default();
        self.ask_human(
            cx,
            Prompt {
                tier: Tier::Guardian,
                reason: format!("{lead}: [{rule}] {}{instead}", adjudication.explanation),
                rule: Some(rule),
                forced: true,
            },
            Some(converted),
            human_note,
        )
        .await
    }

    /// The ledger's approval and action records for a call a human allowed.
    pub(super) fn approved(
        &self,
        cx: &CallCtx<'_>,
        tier: Tier,
        scope: &str,
        by: Option<&RemoteSender>,
    ) {
        self.state.append(Record::Approval {
            tool: cx.call.tool.to_string(),
            agent: cx.call.agent.to_string(),
            scope: scope.to_string(),
            remote: by.cloned(),
        });
        self.state.append(self.action(cx, tier));
        if self.state.auto_paused() {
            self.state.resume_auto();
        } else {
            self.state.guardian_allowed();
        }
    }

    /// `converted` names what an AFK toggle racing the prompt turns it into; `None` infers it
    /// from the tier. `human_note` is appended to the reason the human sees and never to the
    /// denial the agent gets when nobody is there.
    pub(super) async fn ask_human(
        &self,
        cx: &CallCtx<'_>,
        prompt: Prompt,
        converted: Option<Converted>,
        human_note: &str,
    ) -> GateDecision {
        let call = cx.call;
        if let Some(why) = self.state.agents().exhausted_of(call.agent) {
            let refusal = self.refuse(call.tool, &why.describe());
            self.emit(self.record(
                cx,
                Tier::Human,
                Decision::Deny,
                None,
                Some(refusal.message.clone()),
            ));
            self.state
                .append(self.denial(cx, Tier::Human, None, &refusal));
            return GateDecision::Deny {
                message: refusal.message,
            };
        }
        let args = cx.args.clone();
        let scope = self.state.scope();
        let proposed = if prompt.forced {
            None
        } else {
            propose(&CallContext {
                tool: call.tool,
                args: &args,
                scope: &scope,
                home: self.state.home.as_deref(),
            })
        };
        let offers = Offers {
            session: proposed.is_some(),
            always: proposed.is_some()
                && self.user_config.is_some()
                && self.human != HumanChannel::Delegate,
        };
        let preview = {
            let (tool, args, scope) = (call.tool.to_string(), args.clone(), scope.clone());
            let memory_root = self.state.memory_root.clone();
            tokio::task::spawn_blocking(move || {
                preview::preview(&tool, &args, &scope, memory_root.as_deref())
            })
            .await
            .ok()
            .flatten()
        };
        if let Some(preview) = &preview {
            lock(&self.prompted, "prompted previews")
                .insert(call.agent.to_string(), preview.clone());
        }
        let request = ApprovalRequest {
            tool: call.tool.to_string(),
            agent: call.agent.to_string(),
            agent_name: if self.state.agents().is_child(call.agent) {
                self.state.agents().name_of(call.agent)
            } else {
                String::new()
            },
            tool_use_id: cx.tool_use_id.clone(),
            summary: summarize(call.tool, &args),
            args: args.clone(),
            tier: prompt.tier,
            reason: format!("{}{human_note}", prompt.reason),
            offers,
            proposed_rule: proposed.as_ref().map(ToString::to_string),
            preview,
        };
        // AFK can be turned on while this decision was in flight, and nobody is there to answer.
        if let Some(no_human) = self.no_human() {
            let refusal = Refusal {
                converted: Some(converted.unwrap_or_else(|| converted_of(prompt.tier))),
                ..self.refuse(
                    call.tool,
                    &format!("{}, and {}", prompt.reason, no_human.clause()),
                )
            };
            return self
                .deny(cx, prompt.tier, prompt.rule.clone(), refusal)
                .await;
        }
        let _waiting = self.state.wait_on_human(call.agent);
        let (answer, by) = self
            .approver
            .approve_as(request)
            .instrument(tracing::info_span!(
                target: TARGET,
                "fontaine.tool.blocked_on_user",
                tool_name = self.state.telemetry_tool_name(call.tool),
            ))
            .await;
        let by_note = by.as_ref().map(answered_by);

        match answer {
            Answer::AllowOnce => {
                self.emit(self.record(cx, Tier::Human, Decision::Allow, None, by_note.clone()));
                self.approved(cx, Tier::Human, "once", by.as_ref());
                GateDecision::Allow { args }
            }
            Answer::AllowSession if offers.session => {
                let rule = proposed.expect("offered with a proposal");
                self.emit(self.record(
                    cx,
                    Tier::Human,
                    Decision::Allow,
                    Some(format!("{rule} [session]")),
                    by_note.clone(),
                ));
                self.state.append(Record::Grant {
                    rule: rule.to_string(),
                });
                self.state.grant(rule, RuleSource::Session);
                self.approved(cx, Tier::Human, "session", by.as_ref());
                GateDecision::Allow { args }
            }
            Answer::AllowAlways if offers.always => {
                let rule = proposed.expect("offered with a proposal");
                let written = match &self.user_config {
                    Some(path) => {
                        user_config::append_allow_rule(path, &rule.to_string()).map_err(|e| {
                            RuntimeError::caused(format!("could not write {}", path.display()), e)
                        })
                    }
                    None => Err(RuntimeError::new("no user settings file")),
                };
                let saved = written.is_ok();
                let source = match written {
                    Ok(()) => SessionState::ALWAYS,
                    Err(e) => {
                        self.approver.notice(&format!(
                            "could not save `{rule}` to the settings file ({}); it holds for this session only",
                            chain(&e)
                        ));
                        RuleSource::Session
                    }
                };
                self.emit(self.record(
                    cx,
                    Tier::Human,
                    Decision::Allow,
                    Some(format!("{rule} [{}]", source.label())),
                    by_note.clone(),
                ));
                self.state.append(Record::Grant {
                    rule: rule.to_string(),
                });
                self.state.grant(rule, source);
                self.approved(
                    cx,
                    Tier::Human,
                    if saved { "always" } else { "session" },
                    by.as_ref(),
                );
                GateDecision::Allow { args }
            }
            Answer::AllowUpdated { grants, .. } if !offers.session && !grants.is_empty() => {
                self.deny_answer(cx, "no session allow was offered for this prompt")
                    .await
            }
            Answer::AllowUpdated {
                args: None,
                grants,
                mode,
            } => {
                if let Err(why) = self.apply_updates(mode, grants.clone()) {
                    return self.deny_answer(cx, &why).await;
                }
                let rule = (!grants.is_empty()).then(|| {
                    format!(
                        "{} [session]",
                        grants
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                });
                let label = if grants.is_empty() { "once" } else { "session" };
                self.emit(self.record(cx, Tier::Human, Decision::Allow, rule, by_note.clone()));
                self.approved(cx, Tier::Human, label, by.as_ref());
                GateDecision::Allow { args }
            }
            Answer::AllowUpdated { args: Some(_), .. } if cx.redone => {
                self.deny_answer(cx, "the host changed the input a second time")
                    .await
            }
            Answer::AllowUpdated {
                args: Some(new),
                grants,
                mode,
            } => {
                // Refused before the re-run, so a mode no host may enter never rides on it.
                if mode == Some(PermissionMode::Afk) {
                    return self.deny_answer(cx, "a host cannot turn AFK mode on").await;
                }
                *lock(&cx.again, "host re-judgement") = Some(Again {
                    args: new,
                    grants,
                    mode,
                });
                GateDecision::Deny {
                    message: self.denied(call.tool, "the host changed the input"),
                }
            }
            // A grant the prompt did not offer is only the one call.
            Answer::AllowSession | Answer::AllowAlways => {
                self.emit(self.record(cx, Tier::Human, Decision::Allow, None, by_note.clone()));
                self.approved(cx, Tier::Human, "once", by.as_ref());
                GateDecision::Allow { args }
            }
            Answer::Deny { feedback } => {
                let refusal = match feedback.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
                    Some(feedback) => Refusal {
                        message: format!(
                            "The user denied this `{}` call: {feedback}. Do not retry it as it was.",
                            call.tool
                        ),
                        why: format!("the user declined it: {feedback}"),
                        converted: None,
                        fail_closed: None,
                    },
                    None => self.refuse(call.tool, "the user declined it"),
                };
                self.emit(self.record(
                    cx,
                    Tier::Human,
                    Decision::Deny,
                    None,
                    Some(match &by_note {
                        Some(note) => format!("{}; {note}", refusal.message),
                        None => refusal.message.clone(),
                    }),
                ));
                self.state
                    .append(self.denial_by(cx, Tier::Human, None, &refusal, by.as_ref()));
                GateDecision::Deny {
                    message: refusal.message,
                }
            }
        }
    }

    /// The host's answer could not be carried out: the call is denied and the record says why.
    pub(super) async fn deny_answer(&self, cx: &CallCtx<'_>, why: &str) -> GateDecision {
        let refusal = self.refuse(cx.call.tool, why);
        self.emit(self.record(
            cx,
            Tier::Human,
            Decision::Deny,
            None,
            Some(refusal.message.clone()),
        ));
        self.state
            .append(self.denial(cx, Tier::Human, None, &refusal));
        GateDecision::Deny {
            message: refusal.message,
        }
    }

    /// Shows the human the diff of an allowed `edit`, `write` or `memory` after the fact,
    /// whether or not they were asked. Display only: it feeds no decision, and failing to
    /// compute it just leaves the call without a diff.
    pub(super) async fn publish_preview(&self, tool: &str, agent: &str, decision: &GateDecision) {
        let prompted = lock(&self.prompted, "prompted previews").remove(agent);
        let GateDecision::Allow { args } = decision else {
            return;
        };
        if !matches!(tool, "edit" | "write" | "notebook_edit" | "memory") {
            return;
        }
        let Some(id) = self.state.current_call(agent) else {
            return;
        };
        let preview = match prompted {
            Some(preview) => Some(preview),
            None => {
                let (tool, args, scope) = (tool.to_string(), args.clone(), self.state.scope());
                let memory_root = self.state.memory_root.clone();
                tokio::task::spawn_blocking(move || {
                    preview::preview(&tool, &args, &scope, memory_root.as_deref())
                })
                .await
                .ok()
                .flatten()
            }
        };
        if let Some(preview) = preview {
            self.state.publish_preview(agent, id, preview);
        }
    }
}
