use std::ops::ControlFlow;

use crate::dialogs::{Dialog, DialogKind};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::extensions::Scope;
use fontaine_sdk::core::skill_trust::{self, TrustedSkills};
use fontaine_sdk::tools::error_chain::chain;

use crate::app::DialogAnswer;
use crate::skill_trust_prompt::{self, SkillTrustFooter};
use crate::ui::commands::plugin::{PluginNotice, PluginOutcome};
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
        let outcome = self
            .trust_skills(runtime, target, &extensions.trusted)
            .await;
        if outcome.quit {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    /// Resolves `target`, shows the trust dialog for the skills in `trusted` that are not
    /// trusted at their current version, and records trust on `y`. Every line goes to the
    /// transcript here; the returned notice is the outcome for the `/plugins` screen.
    pub(crate) async fn trust_skills(
        &mut self,
        runtime: &AgentRuntime,
        target: &str,
        trusted: &TrustedSkills,
    ) -> PluginOutcome {
        let extensions = runtime.extensions();
        let targets = match skill_trust::trust_targets(&extensions, &runtime.plugin_names(), target)
        {
            Ok(targets) => targets,
            Err(e) => {
                let notice = PluginNotice::failed(e.to_string());
                self.app.transcript.error(notice.text.clone());
                return PluginOutcome::done(notice);
            }
        };
        let plugin_form = target.ends_with(":*")
            || !extensions
                .skill(target)
                .is_some_and(|skill| skill.scope != Scope::Project);
        let plugin = target.strip_suffix(":*").unwrap_or(target);
        let pending: Vec<_> = targets
            .into_iter()
            .filter(|skill| {
                trusted.state(&skill.name, skill.scope, &skill.digest)
                    != skill_trust::TrustState::Trusted
            })
            .map(|skill| (skill, trusted.record(&skill.name)))
            .collect();
        if pending.is_empty() {
            let notice = PluginNotice::ok(if plugin_form {
                format!("every skill of `{plugin}` is already trusted at this version")
            } else {
                format!("`{target}` is already trusted at this version")
            });
            self.app.transcript.notice(notice.text.clone());
            return PluginOutcome::done(notice);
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
                return PluginOutcome::done(PluginNotice::ok("trust not recorded"));
            };
            match self.dialog_input(runtime, input) {
                Action::Dialog(DialogAnswer::SkillTrust(true)) => {
                    let records = pending
                        .iter()
                        .map(|(skill, _)| skill_trust::record_of(skill))
                        .collect();
                    let notice = match skill_trust::trust(runtime.config_dir(), records) {
                        Ok(()) => {
                            for (skill, _) in &pending {
                                runtime.state.record_skill_trust(&skill.name, &skill.digest);
                            }
                            PluginNotice::ok(match pending.as_slice() {
                                [(skill, _)] => format!(
                                    "`{}` trusted: its allowed-tools count after /reload-plugins or from the next session start",
                                    skill.name
                                ),
                                many => format!(
                                    "trusted {} skills of `{plugin}`: their allowed-tools count after /reload-plugins or from the next session start",
                                    many.len()
                                ),
                            })
                        }
                        Err(e) => PluginNotice::failed(format!(
                            "could not record the trust: {}",
                            chain(&e)
                        )),
                    };
                    if notice.failed {
                        self.app.transcript.error(notice.text.clone());
                    } else {
                        self.app.transcript.notice(notice.text.clone());
                    }
                    return PluginOutcome::done(notice);
                }
                Action::Dialog(DialogAnswer::SkillTrust(false)) => {
                    let notice = PluginNotice::ok("trust not recorded");
                    self.app.transcript.notice(notice.text.clone());
                    return PluginOutcome::done(notice);
                }
                Action::Quit => return PluginOutcome::quit(PluginNotice::ok("trust not recorded")),
                _ => {}
            }
        }
    }
}
