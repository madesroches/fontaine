use crate::dialogs::{Dialog, DialogKind};
use crate::model_match::{Match, NAMED, resolve, unlisted};
use crate::model_picker::{Group, ModelPicker, PickerPurpose};
use crate::ui::commands::config::overriding_scope;
use crate::usage_prompt::UsagePauseAnswer;
use crate::{App, Ui, UnavailableAnswer};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::config::Slot;
use fontaine_sdk::core::effort::Effort;
use fontaine_sdk::core::models::{GuardianModel, ModelError, ModelRef};
use fontaine_sdk::core::permissions::{PauseChoice, UnavailableChoice};
use fontaine_sdk::core::quota::UsageRole;

/// The account `reference` names, when `error` is that account's external program having
/// nobody signed in.
fn signed_out_account(
    error: &(dyn std::error::Error + 'static),
    reference: &str,
) -> Option<String> {
    let mut cause = Some(error);
    while let Some(e) = cause {
        if e.downcast_ref::<ModelError>()
            .is_some_and(ModelError::is_not_signed_in)
        {
            return ModelRef::parse(reference).map(|r| r.account);
        }
        cause = e.source();
    }
    None
}

/// What `/model` does with a name that is not a reference or a role: the model to switch to and
/// the clause to append to the notice, or the text to append to the error.
enum Resolved {
    Pick {
        target: String,
        clause: Option<String>,
    },
    Unmatched {
        suffix: String,
    },
}

impl<R: FnMut(&mut App)> Ui<R> {
    /// Matches `name` against the models the accounts list. Only a single entry with no `/` is
    /// matched, and a role name keeps priority, so every other text goes to the switch unchanged.
    async fn resolve_model_name(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
    ) -> Option<Resolved> {
        if name.contains(['/', ',']) || name.starts_with('$') || runtime.role_chain(name).is_some()
        {
            return None;
        }
        self.app.transcript.notice("listing models…");
        self.draw(runtime);
        // Without a switcher the switch below fails with the error to show.
        let listings = runtime.model_listings(None).await.ok()?;
        let recent = self.recent.list(PickerPurpose::Main);
        Some(match resolve(name, &listings, &recent) {
            Match::Ranked(found) => {
                let (best, others) = found.split_first().expect("a ranked match is never empty");
                let clause = (!others.is_empty()).then(|| {
                    let names: Vec<String> =
                        others.iter().take(NAMED).map(ToString::to_string).collect();
                    format!(
                        "matched {} models; picked {best}, others: {}",
                        found.len(),
                        names.join(", ")
                    )
                });
                Resolved::Pick {
                    target: best.to_string(),
                    clause,
                }
            }
            Match::None { close } => {
                let mut suffix = String::new();
                if !close.is_empty() {
                    let names: Vec<String> = close.iter().map(ToString::to_string).collect();
                    suffix.push_str(&format!("; close: {}", names.join(", ")));
                }
                let down = unlisted(&listings);
                if !down.is_empty() {
                    suffix.push_str(&format!("; could not list: {}", down.join(", ")));
                }
                Resolved::Unmatched { suffix }
            }
        })
    }

    /// `/model`: opens the picker, or switches the live session to the model or role named and
    /// saves the choice, unless the settings give the main model as a role or a list. A name that
    /// is neither is matched against the listed models.
    pub(crate) async fn model(&mut self, runtime: &mut AgentRuntime, reference: &str) {
        let reference = reference.trim();
        if reference.is_empty() {
            self.open_model_picker(runtime, None).await;
            return;
        }
        let (target, clause, suffix) = match self.resolve_model_name(runtime, reference).await {
            Some(Resolved::Pick { target, clause }) => (target, clause, String::new()),
            Some(Resolved::Unmatched { suffix }) => (reference.to_string(), None, suffix),
            None => (reference.to_string(), None, String::new()),
        };
        let reference = target.as_str();
        match runtime.switch_main_model(reference).await {
            Ok(switched) => {
                // The window comes from the main model.
                self.refresh_context(runtime).await;
                let mut message = format!("model is now {}", switched.reference);
                if switched.guardian_followed {
                    message.push_str("; the guardian runs on it too");
                }
                if let Some(clause) = clause {
                    message.push_str(&format!(" ({clause})"));
                }
                self.remember_model(PickerPurpose::Main, &switched.reference);
                match switched.session_only {
                    Some(why) => self
                        .app
                        .transcript
                        .notice(format!("{message} for this session only: {why}")),
                    None => self.finish_switch(
                        message,
                        switched.persist_error,
                        overriding_scope(&runtime.config, "model.model"),
                    ),
                }
                if let Some(notice) = runtime.models.main.facts_notice.clone() {
                    self.app.transcript.warning(notice, None);
                }
            }
            Err(e) => {
                let mut text = fontaine_sdk::tools::error_chain::chain(&e);
                if let Some(account) = signed_out_account(&e, reference) {
                    text.push_str(&format!("; sign in with `/login {account}`"));
                }
                text.push_str(&suffix);
                self.app.transcript.error(format!("/model: {text}"));
            }
        }
    }

    /// `/effort`: shows the session's reasoning effort and the levels the model takes, or sets
    /// it for this session. It is not saved: `[model] effort` is the standing choice.
    pub(crate) async fn effort(&mut self, runtime: &AgentRuntime, text: &str) {
        let supported = takes(&runtime.models.main.supported_efforts());
        if text.is_empty() {
            let current = runtime.state.effort().map_or_else(
                || "unset (the model's own default)".to_string(),
                |e| e.to_string(),
            );
            self.app.transcript.notice(format!(
                "effort: {current} · {} takes {supported} · /effort <level> sets it for this session, /effort unset clears it",
                runtime.models.main.reference
            ));
            return;
        }
        let level = if text == "unset" {
            None
        } else {
            match text.parse::<Effort>() {
                Ok(level) => Some(level),
                Err(e) => {
                    self.app.transcript.error(format!("/effort: {e}, or unset"));
                    return;
                }
            }
        };
        let previous = runtime.state.effort();
        runtime.state.set_effort(level);
        self.refresh_session(runtime);
        // A level the model cannot take is warned about here rather than at the next turn.
        runtime.turn_generation_options();
        self.app.transcript.notice(match level {
            Some(level) => format!("effort is now {level} for this session"),
            None => "effort is unset for this session: the model's own default applies".to_string(),
        });
        let caching = runtime.models.main.prompt_caching;
        // The cache keys on what is sent: a level the model refuses sends nothing.
        let changed = effort_changes_request(&runtime.models.main, previous, level);
        if !changed || !caching {
            return;
        }
        match runtime.conversation_len().await {
            Ok(len) => {
                if let Some(warning) = effort_cache_warning(changed, caching, len > 0) {
                    self.app.transcript.notice(warning);
                }
            }
            Err(e) => self
                .app
                .transcript
                .warning(fontaine_sdk::tools::error_chain::chain(&e), None),
        }
    }

    /// Lists the models of every account, or of `account` alone, which can take a while, then
    /// opens the picker.
    pub(crate) async fn open_model_picker(
        &mut self,
        runtime: &mut AgentRuntime,
        account: Option<&str>,
    ) {
        let Some(groups) = self.list_groups(runtime, account, "/model").await else {
            return;
        };
        let current = runtime.models.main.reference.clone();
        let scope = account.map_or(String::new(), |name| format!("models of {name} · "));
        let picker = ModelPicker::new(
            PickerPurpose::Main,
            format!(
                "{scope}model {current} · guardian {}",
                runtime.state.guardian().label()
            ),
            Some(current),
            self.recent.list(PickerPurpose::Main),
            groups,
        );
        // Inside one account's picker the way back to the accounts is the screen it came from.
        self.app.models = Some(if account.is_none() {
            picker.with_manage_accounts()
        } else {
            picker
        });
    }

    /// `/guardian-model`: opens the picker over a live listing, or pins the
    /// guardian to the one named.
    pub(crate) async fn guardian_model(&mut self, runtime: &mut AgentRuntime, reference: &str) {
        if reference.is_empty() {
            self.open_guardian_picker(runtime).await;
            return;
        }
        match runtime.set_guardian_model(reference).await {
            Ok(switched) => {
                let guardian = runtime.state.guardian();
                match guardian.unavailable_reason() {
                    Some(reason) => self.app.transcript.error(format!(
                        "guardian is now {}, but it is unavailable: {reason}",
                        switched.reference
                    )),
                    None => {
                        self.remember_model(PickerPurpose::Guardian, &switched.reference);
                        self.finish_switch(
                            format!("guardian is now {}", switched.reference),
                            switched.persist_error,
                            overriding_scope(&runtime.config, "guardian.model"),
                        );
                        let notice = match &runtime.models.guardian {
                            Some(GuardianModel::Ready(handle)) => handle.facts_notice.clone(),
                            _ => None,
                        };
                        if let Some(notice) = notice {
                            self.app.transcript.warning(notice, None);
                        }
                    }
                }
            }
            Err(e) => self.app.transcript.error(format!(
                "/guardian-model: {}",
                fontaine_sdk::tools::error_chain::chain(&e)
            )),
        }
    }

    pub(crate) async fn list_groups(
        &mut self,
        runtime: &mut AgentRuntime,
        account: Option<&str>,
        command: &str,
    ) -> Option<Vec<Group>> {
        self.app.transcript.notice("listing models…");
        self.draw(runtime);
        match runtime.model_listings(account).await {
            Ok(listings) => Some(listings.iter().map(Group::from).collect()),
            Err(e) => {
                self.app.transcript.error(format!(
                    "{command}: {}",
                    fontaine_sdk::tools::error_chain::chain(&e)
                ));
                None
            }
        }
    }

    /// Lists every account's models live, like `/model`: a pick the account cannot serve is
    /// still installed and reported as an unavailable guardian, so filtering here would only
    /// hide accounts silently.
    pub(crate) async fn open_guardian_picker(&mut self, runtime: &mut AgentRuntime) {
        let Some(groups) = self.list_groups(runtime, None, "/guardian-model").await else {
            return;
        };
        let guardian = runtime.state.guardian();
        let mut header = format!("guardian {}", guardian.label());
        if let Some(reason) = guardian.unavailable_reason() {
            header.push_str(&format!(" (unavailable: {reason})"));
        }
        // The runtime's own record of the guardian goes stale after a session-only change.
        let current = fontaine_sdk::core::models::ModelRef::parse(guardian.label());
        self.app.models = Some(ModelPicker::new(
            PickerPurpose::Guardian,
            header,
            current,
            self.recent.list(PickerPurpose::Guardian),
            groups,
        ));
    }

    /// A pick from the picker is the argument form of the command.
    pub(crate) async fn apply_pick(
        &mut self,
        runtime: &mut AgentRuntime,
        purpose: PickerPurpose,
        reference: &str,
    ) {
        if self.quitting() {
            return;
        }
        match purpose {
            PickerPurpose::Main => self.model(runtime, reference).await,
            PickerPurpose::Guardian => self.guardian_model(runtime, reference).await,
            // The roles screen takes these picks; none is ever queued as a model switch.
            PickerPurpose::RoleEntry => {}
        }
    }

    /// Adds a model the human switched to into the picker's Recent group; a file that cannot be
    /// written is reported once.
    fn remember_model(&mut self, purpose: PickerPurpose, reference: &str) {
        let Some(model) = fontaine_sdk::core::models::ModelRef::parse(reference) else {
            return;
        };
        if let Some(error) = self.recent.record(purpose, &model) {
            self.app.transcript.notice(error);
        }
    }

    /// `overridden_by` is the scope outranking the user file for the key just saved, if any.
    pub(crate) fn finish_switch(
        &mut self,
        message: String,
        persist_error: Option<String>,
        overridden_by: Option<Slot>,
    ) {
        match persist_error {
            None => {
                let note = overridden_by.map_or(String::new(), |scope| {
                    format!(
                        "; {} sets this key and wins from the next launch",
                        scope.label()
                    )
                });
                self.app
                    .transcript
                    .notice(format!("{message} (saved to your settings{note})"));
            }
            Some(why) => self
                .app
                .transcript
                .notice(format!("{message} for this session only: {why}")),
        }
    }

    /// `r` in `/denied`: a human approval of that call, once, and a note to the agent.
    pub(crate) fn retry_denied(&mut self, runtime: &AgentRuntime, index: usize) {
        let Some(call) = runtime.state.retries.approve(index) else {
            return;
        };
        if let Some(list) = &mut self.app.denied {
            list.mark_retried(index);
        }
        self.app.pending_notices.push(format!(
            "[Harness note, not the user's words: the user reviewed your denied `{}` call ({}) and approved it once. You may retry exactly that call.]",
            call.tool, call.summary
        ));
        self.app.transcript.notice(format!(
            "approved once: {} {}; the agent is told it may retry",
            call.tool, call.summary
        ));
    }

    /// The human's answer to a usage pause. Resuming and cancelling are the pause's own; a switch
    /// changes the exhausted role first, then lets the run go on. The guardian moves at once. The
    /// main model cannot move under a run in flight, so its switch is kept for the point where
    /// the turn next chooses a model, which is right after the request that met the limit.
    pub(crate) async fn answer_usage_pause(
        &mut self,
        runtime: &AgentRuntime,
        answer: UsagePauseAnswer,
    ) {
        let role = match self.app.dialogs.get(DialogKind::UsagePause) {
            Some(Dialog::UsagePause(p)) => Some(p.info.role),
            _ => None,
        };
        let choice = match answer {
            UsagePauseAnswer::Resume => PauseChoice::Resume,
            UsagePauseAnswer::Cancel => PauseChoice::Cancel,
            UsagePauseAnswer::Pick(reference) => match role {
                Some(UsageRole::Guardian) => match runtime.use_guardian(&reference).await {
                    Ok(Some(switched)) => {
                        self.remember_model(PickerPurpose::Guardian, &switched.reference);
                        self.finish_switch(
                            format!("guardian is now {}", switched.reference),
                            switched.persist_error,
                            overriding_scope(&runtime.config, "guardian.model"),
                        );
                        if let Some(notice) = switched.facts_notice {
                            self.app.transcript.warning(notice, None);
                        }
                        PauseChoice::Resume
                    }
                    Ok(None) => {
                        self.app
                            .transcript
                            .error(format!("{reference} is unavailable too"));
                        return;
                    }
                    Err(e) => {
                        self.app
                            .transcript
                            .error(fontaine_sdk::tools::error_chain::chain(&e));
                        return;
                    }
                },
                _ => {
                    self.app.transcript.notice(format!(
                        "the main model moves to {reference} for the next attempt"
                    ));
                    self.pending_usage_switch = Some(reference);
                    PauseChoice::Resume
                }
            },
        };
        self.app.finish_usage_pause(choice);
    }

    /// Moves the main model to the one the human picked while a usage window was spent, before
    /// the request that met the limit goes again. `true` when the session moved.
    pub(crate) async fn apply_usage_switch(&mut self, runtime: &mut AgentRuntime) -> bool {
        let Some(reference) = self.pending_usage_switch.take() else {
            return false;
        };
        match runtime.use_main_after_usage_limit(&reference).await {
            Ok(()) => {
                self.app
                    .transcript
                    .notice(format!("model is now {reference} (this session only)"));
                true
            }
            Err(e) => {
                self.app
                    .transcript
                    .error(fontaine_sdk::tools::error_chain::chain(&e));
                false
            }
        }
    }

    /// The human's answer to an unavailable guardian: the session is changed first, then the
    /// waiting call is told what to do.
    pub(crate) async fn answer_unavailable(
        &mut self,
        runtime: &AgentRuntime,
        answer: UnavailableAnswer,
    ) {
        let choice = match answer {
            UnavailableAnswer::Retry => match runtime.retry_guardian().await {
                Ok((true, notice)) => {
                    if let Some(notice) = notice {
                        self.app.transcript.warning(notice, None);
                    }
                    UnavailableChoice::Retry
                }
                Ok((false, _)) => {
                    self.app
                        .transcript
                        .error("the guardian model is still unavailable");
                    UnavailableChoice::Deny
                }
                Err(e) => {
                    self.app
                        .transcript
                        .error(fontaine_sdk::tools::error_chain::chain(&e));
                    UnavailableChoice::Deny
                }
            },
            UnavailableAnswer::Pick(reference) => match runtime.use_guardian(&reference).await {
                Ok(Some(switched)) => {
                    self.remember_model(PickerPurpose::Guardian, &switched.reference);
                    self.finish_switch(
                        format!("guardian is now {}", switched.reference),
                        switched.persist_error,
                        overriding_scope(&runtime.config, "guardian.model"),
                    );
                    if let Some(notice) = switched.facts_notice {
                        self.app.transcript.warning(notice, None);
                    }
                    UnavailableChoice::Retry
                }
                Ok(None) => {
                    self.app
                        .transcript
                        .error(format!("{reference} is unavailable too"));
                    UnavailableChoice::Deny
                }
                Err(e) => {
                    self.app
                        .transcript
                        .error(fontaine_sdk::tools::error_chain::chain(&e));
                    UnavailableChoice::Deny
                }
            },
            UnavailableAnswer::Manual => {
                self.app
                    .transcript
                    .notice("switched this session to manual mode");
                UnavailableChoice::Manual
            }
            UnavailableAnswer::Deny => UnavailableChoice::Deny,
        };
        self.app.finish_unavailable(choice);
    }
}

/// Whether moving from `previous` to `new` changes what the model is sent: a level it refuses
/// sends nothing, the same as unset.
fn effort_changes_request(
    model: &fontaine_sdk::core::models::ModelHandle,
    previous: Option<Effort>,
    new: Option<Effort>,
) -> bool {
    model.generation_options(previous).0 != model.generation_options(new).0
}

/// The notice for a changed effort on a session whose prompt cache holds the conversation.
fn effort_cache_warning(changed: bool, caching: bool, has_history: bool) -> Option<&'static str> {
    (changed && caching && has_history).then_some(
        "the next request may re-read the conversation uncached: a changed effort can invalidate the prompt cache",
    )
}

fn takes(levels: &[Effort]) -> String {
    if levels.is_empty() {
        return "no effort level (the endpoint has no reasoning mapping)".to_string();
    }
    levels
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_warning_needs_a_change_caching_and_history() {
        assert!(effort_cache_warning(true, true, true).is_some());
        assert!(effort_cache_warning(false, true, true).is_none());
        assert!(effort_cache_warning(true, false, true).is_none());
        assert!(effort_cache_warning(true, true, false).is_none());
    }

    #[test]
    fn refused_levels_send_the_same_nothing() {
        use fontaine_sdk::core::config::AccountKind;
        use fontaine_sdk::core::models::{ModelHandle, ModelRef};
        use rig_core::catalog::Catalog;
        use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};

        let mock = MockCompletionModel::from_stream_turns(Vec::<Vec<MockStreamEvent>>::new())
            .priced_as(
                (*Catalog::builtin()
                    .resolve("openai/gpt-4o-mini")
                    .unwrap()
                    .spec)
                    .clone(),
            );
        let model = ModelHandle::new(
            ModelRef::parse("test/mock").unwrap(),
            AccountKind::named("openai-compatible"),
            mock.into(),
        );
        let (low, high) = (Some(Effort::Low), Some(Effort::High));
        // This model takes no level but off: low and high are both refused.
        assert!(!effort_changes_request(&model, low, high));
        assert!(!effort_changes_request(&model, None, high));
        assert!(!effort_changes_request(&model, high, None));
        assert!(effort_changes_request(&model, None, Some(Effort::Off)));
    }

    #[test]
    fn a_model_with_no_levels_says_so() {
        assert!(takes(&[]).starts_with("no effort level"));
        assert_eq!(takes(&[Effort::Low, Effort::High]), "low, high");
    }
}
