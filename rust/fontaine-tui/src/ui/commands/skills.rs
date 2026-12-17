use std::ops::ControlFlow;

use crate::dialogs::{Dialog, DialogKind};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::extensions::Scope;
use fontaine_sdk::core::skill_trust::{self, TrustState};

use crate::app::DialogAnswer;
use crate::skill_trust_prompt::{self, SkillTrustFooter};
use crate::{Action, Ui};

impl<R: FnMut(&mut crate::App)> Ui<R> {
    /// `/skills trust <skill>|<plugin>|<plugin>:*`: after a confirmation that shows what the files
    /// declare, records the user's trust in them. Interactive-only. The running session's grants
    /// do not change until `/reload-plugins` or the next session start reads the record.
    pub(crate) async fn skills_command(
        &mut self,
        runtime: &mut AgentRuntime,
        argument: &str,
    ) -> ControlFlow<()> {
        let mut words = argument.split_whitespace();
        let (Some("trust"), Some(target), None) = (words.next(), words.next(), words.next()) else {
            self.app
                .transcript
                .error("usage: /skills, or /skills trust <skill>|<plugin>|<plugin>:*");
            return ControlFlow::Continue(());
        };
        let extensions = runtime.extensions();
        let targets = match skill_trust::trust_targets(&extensions, &runtime.plugin_names(), target)
        {
            Ok(targets) => targets,
            Err(e) => {
                self.app.transcript.error(e.to_string());
                return ControlFlow::Continue(());
            }
        };
        let plugin_form = target.ends_with(":*")
            || !extensions
                .skill(target)
                .is_some_and(|skill| skill.scope != Scope::Project);
        let plugin = target.strip_suffix(":*").unwrap_or(target);
        let pending: Vec<_> = targets
            .into_iter()
            .filter(|skill| extensions.trust_state(skill) != TrustState::Trusted)
            .map(|skill| (skill, extensions.trusted.record(&skill.name)))
            .collect();
        if pending.is_empty() {
            self.app.transcript.notice(if plugin_form {
                format!("every skill of `{plugin}` is already trusted at this version")
            } else {
                format!("`{target}` is already trusted at this version")
            });
            return ControlFlow::Continue(());
        }
        if let [(skill, previous)] = pending.as_slice() {
            self.app
                .dialogs
                .begin(Dialog::SkillTrust(skill_trust_prompt::new(
                    skill,
                    *previous,
                    SkillTrustFooter::Command,
                )));
        } else {
            // The dialog is cut to fit; the transcript keeps all of it.
            self.app.transcript.notice(
                skill_trust_prompt::describe_many(&pending, SkillTrustFooter::Command).join("\n"),
            );
            self.app
                .dialogs
                .begin(Dialog::SkillTrust(skill_trust_prompt::new_many(
                    &pending,
                    SkillTrustFooter::Command,
                )));
        }
        loop {
            self.draw(runtime);
            let Some(input) = self.input.recv().await else {
                self.app.dialogs.close(DialogKind::SkillTrust);
                return ControlFlow::Continue(());
            };
            match self.dialog_input(runtime, input) {
                Action::Dialog(DialogAnswer::SkillTrust(true)) => {
                    let records = pending
                        .iter()
                        .map(|(skill, _)| skill_trust::record_of(skill))
                        .collect();
                    match skill_trust::trust(runtime.config_dir(), records) {
                        Ok(()) => {
                            for (skill, _) in &pending {
                                runtime.state.record_skill_trust(&skill.name, &skill.digest);
                            }
                            self.app.transcript.notice(match pending.as_slice() {
                                [(skill, _)] => format!(
                                    "`{}` trusted: its allowed-tools count after /reload-plugins or from the next session start",
                                    skill.name
                                ),
                                many => format!(
                                    "trusted {} skills of `{plugin}`: their allowed-tools count after /reload-plugins or from the next session start",
                                    many.len()
                                ),
                            });
                        }
                        Err(e) => self.app.transcript.error(format!(
                            "could not record the trust: {}",
                            fontaine_sdk::tools::error_chain::chain(&e)
                        )),
                    }
                    return ControlFlow::Continue(());
                }
                Action::Dialog(DialogAnswer::SkillTrust(false)) => {
                    self.app.transcript.notice("trust not recorded");
                    return ControlFlow::Continue(());
                }
                Action::Quit => return ControlFlow::Break(()),
                _ => {}
            }
        }
    }
}
