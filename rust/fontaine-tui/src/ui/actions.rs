use crate::app::{AgentRequest, DialogAnswer, SessionChange};
use crate::config_panel::ConfigKey;
use crate::{Action, App, Ui};
use fontaine_sdk::core::agent::AgentRuntime;

/// How a loop treats the actions that change the session or the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Deferral {
    /// The loop holds `&mut AgentRuntime` and runs them itself.
    Now,
    /// A turn, a wait or a dialog is under way: they are stored for `drain_deferred`.
    Queue,
}

impl<R: FnMut(&mut App)> Ui<R> {
    /// The arms every input loop shares: the always-run answers and the `Queue` stores.
    /// `retry` gates `RetryDenied` apart from `Deferral` because a prompts-only wait must not
    /// retry a denied call mid-flight; when it is false the action comes back unchanged, so
    /// the caller's ignore list must name it. Everything not handled here is returned.
    pub(crate) async fn common_action(
        &mut self,
        runtime: &AgentRuntime,
        action: Action,
        deferral: Deferral,
        retry: bool,
    ) -> Option<Action> {
        match action {
            Action::RetryDenied(index) if retry => self.retry_denied(runtime, index),
            Action::Dialog(DialogAnswer::Guardian(answer)) => {
                self.answer_unavailable(runtime, answer).await
            }
            Action::Dialog(DialogAnswer::UsagePause(answer)) => {
                self.answer_usage_pause(runtime, answer).await
            }
            Action::Agent(request) => match request {
                AgentRequest::Kill(id) => self.kill_agent(runtime, &id),
                AgentRequest::Message { id, text } => self.message_agent(runtime, id, text),
                AgentRequest::KillJob(id) => self.kill_job(runtime, &id),
            },
            Action::Session(change) if deferral == Deferral::Queue => match change {
                SessionChange::PickModel(purpose, reference) => {
                    self.pending_pick = Some((purpose, reference));
                }
                SessionChange::ResumeSession(id) => self.pending_resume = Some(id),
                SessionChange::Accounts(request) => self.queue_accounts(request),
                SessionChange::Roles(request) => self.pending_roles.push_back(request),
                SessionChange::Plugins(request) => self.pending_plugins.push_back(request),
                SessionChange::Config(change) => self.pending_config.push_back(change),
                SessionChange::OpenPicker => {
                    self.pending_config.push_back(ConfigKey::OpenPicker);
                }
                SessionChange::OpenAccounts => {
                    self.pending_config.push_back(ConfigKey::OpenAccounts);
                }
                SessionChange::OpenRoles(target) => {
                    self.pending_config.push_back(ConfigKey::OpenRoles(target));
                }
            },
            other => return Some(other),
        }
        None
    }

    /// The `Now` arms for the loops that hold `&mut AgentRuntime`. `ResumeSession` is
    /// returned: it can end the session, and the replay loop refuses it while typed input waits.
    pub(crate) async fn common_action_now(
        &mut self,
        runtime: &mut AgentRuntime,
        action: Action,
    ) -> Option<Action> {
        let Action::Session(change) = action else {
            return Some(action);
        };
        match change {
            SessionChange::PickModel(purpose, reference) => {
                self.apply_pick(runtime, purpose, &reference).await;
            }
            SessionChange::Accounts(request) => self.accounts_request(runtime, request).await,
            SessionChange::Config(change) => self.config_change(runtime, change),
            SessionChange::OpenPicker => self.open_config_picker(runtime).await,
            SessionChange::OpenAccounts => self.open_accounts(runtime, None).await,
            SessionChange::Roles(request) => self.roles_request(runtime, request).await,
            SessionChange::Plugins(request) => {
                Box::pin(self.plugins_request(runtime, request)).await
            }
            SessionChange::OpenRoles(target) => self.open_roles(runtime, target).await,
            SessionChange::ResumeSession(id) => {
                return Some(Action::Session(SessionChange::ResumeSession(id)));
            }
        }
        None
    }
}
