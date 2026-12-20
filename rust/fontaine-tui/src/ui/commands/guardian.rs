use std::ops::ControlFlow;

use crate::app::DialogAnswer;
use crate::dialogs::{Dialog, DialogKind};
use crate::{Action, Ui};
use fontaine_sdk::core::agent::AgentRuntime;

impl<R: FnMut(&mut crate::App)> Ui<R> {
    /// `/guardian-disable`: after a confirmation, turns the guardian and the permission floor
    /// off for the rest of this session. Interactive-only; nothing is persisted and subagents
    /// are never loosened by it.
    pub(crate) async fn guardian_disable(&mut self, runtime: &mut AgentRuntime) -> ControlFlow<()> {
        // A device cannot reach this command; the check is the last of several.
        if self.current_remote.is_some() {
            self.app
                .transcript
                .error("the guardian can only be switched at the host terminal");
            return ControlFlow::Continue(());
        }
        if runtime.state.guardian_off() {
            self.app
                .transcript
                .notice("the guardian is already off for this session");
            return ControlFlow::Continue(());
        }
        let afk = runtime.state.afk.snapshot();
        if afk.stopped.is_some() || afk.stretch.is_some() {
            let message = if afk.stopped.is_some() {
                fontaine_sdk::core::gate::AfkRefusal::Stopped.to_string()
            } else {
                let refusal = fontaine_sdk::core::gate::AfkRefusal::AfkOn.to_string();
                match crate::statusbar::cycle_keys(&self.app) {
                    Some(key) => format!("{refusal} ({key})"),
                    None => refusal,
                }
            };
            self.app.transcript.error(message);
            return ControlFlow::Continue(());
        }
        self.app
            .dialogs
            .begin(Dialog::GuardianOff(crate::guardian_prompt::new()));
        loop {
            self.draw(runtime);
            let Some(input) = self.input.recv().await else {
                self.app.dialogs.close(DialogKind::GuardianOff);
                return ControlFlow::Continue(());
            };
            let action = self.dialog_input(runtime, input);
            match action {
                Action::Dialog(DialogAnswer::GuardianOff(true)) => {
                    match runtime.state.set_guardian_off(true) {
                        Ok(()) => {
                            self.refresh_session(runtime);
                            self.app.transcript.notice(
                                "guardian off for this session: every call runs without the guardian or the permission rules — /guardian-enable turns it back on",
                            );
                        }
                        Err(refusal) => self.app.transcript.error(refusal.to_string()),
                    }
                    return ControlFlow::Continue(());
                }
                Action::Dialog(DialogAnswer::GuardianOff(false)) => {
                    self.app.transcript.notice("guardian left on");
                    return ControlFlow::Continue(());
                }
                Action::Quit => return ControlFlow::Break(()),
                Action::Dialog(DialogAnswer::CopyTicket) => self.copy_ticket(),
                _ => {}
            }
        }
    }

    /// `/guardian-enable`: turns the guardian and the permission floor back on at once.
    pub(crate) fn guardian_enable(&mut self, runtime: &AgentRuntime) {
        if !runtime.state.guardian_off() {
            self.app
                .transcript
                .notice("the guardian is already on for this session");
            return;
        }
        if self.current_remote.is_some() {
            self.app
                .transcript
                .error("the guardian can only be switched at the host terminal");
            return;
        }
        match runtime.state.set_guardian_off(false) {
            Ok(()) => {
                self.refresh_session(runtime);
                self.app.transcript.notice("guardian on");
            }
            Err(refusal) => self.app.transcript.error(refusal.to_string()),
        }
    }
}
