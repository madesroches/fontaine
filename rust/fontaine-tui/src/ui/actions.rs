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
            Action::Guardian(answer) => self.answer_unavailable(runtime, answer).await,
            Action::UsagePause(answer) => self.answer_usage_pause(runtime, answer).await,
            Action::KillAgent(id) => self.kill_agent(runtime, &id),
            Action::MessageAgent { id, text } => self.message_agent(runtime, id, text),
            Action::KillJob(id) => self.kill_job(runtime, &id),
            Action::PickModel(purpose, reference) if deferral == Deferral::Queue => {
                self.pending_pick = Some((purpose, reference));
            }
            Action::ResumeSession(id) if deferral == Deferral::Queue => {
                self.pending_resume = Some(id);
            }
            Action::Accounts(request) if deferral == Deferral::Queue => {
                self.queue_accounts(request);
            }
            Action::Roles(request) if deferral == Deferral::Queue => {
                self.pending_roles.push_back(request);
            }
            Action::Config(change) if deferral == Deferral::Queue => {
                self.pending_config.push_back(change);
            }
            Action::OpenPicker(slot) if deferral == Deferral::Queue => {
                self.pending_config.push_back(ConfigKey::OpenPicker(slot));
            }
            Action::OpenAccounts if deferral == Deferral::Queue => {
                self.pending_config.push_back(ConfigKey::OpenAccounts);
            }
            Action::OpenRoles if deferral == Deferral::Queue => {
                self.pending_config.push_back(ConfigKey::OpenRoles);
            }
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
        match action {
            Action::PickModel(purpose, reference) => {
                self.apply_pick(runtime, purpose, &reference).await;
            }
            Action::Accounts(request) => self.accounts_request(runtime, request).await,
            Action::Config(change) => self.config_change(runtime, change),
            Action::OpenPicker(slot) => self.open_config_picker(runtime, slot).await,
            Action::OpenAccounts => self.open_accounts(runtime, None).await,
            Action::Roles(request) => self.roles_request(runtime, request).await,
            Action::OpenRoles => self.open_roles(runtime, None).await,
            other => return Some(other),
        }
        None
    }
}
