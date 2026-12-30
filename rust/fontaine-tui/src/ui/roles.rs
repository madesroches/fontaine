use std::path::Path;

use crate::model_picker::{ModelPicker, PickerPurpose};
use crate::roles_screen::{GuardianOrigin, GuardianState, RolesKey, RolesOutcome, RolesScreen};
use crate::ui::commands::overriding_scope;
use crate::{App, Ui};
use fontaine_sdk::core::agent::{AgentRuntime, RolesEffect};
use fontaine_sdk::core::model_roles::MAIN_ROLE;
use fontaine_sdk::core::models::{GuardianChoice, GuardianModel, ModelRef};
use fontaine_sdk::core::roles::{self, RoleChange, RoleRow, RolesError, RowKind};
use fontaine_sdk::core::user_config::{self, MainShape, UserMain};
use fontaine_sdk::tools::error_chain::chain;

/// What the settings file holds for the main model, or nothing when there is no file.
fn read_user_main(path: Option<&Path>) -> std::io::Result<UserMain> {
    match path {
        Some(path) => user_config::user_main(path),
        None => Ok(UserMain {
            model: None,
            shape: MainShape::Other,
        }),
    }
}

/// What the settings file holds for `[guardian] model`, or nothing when there is no file.
fn read_user_guardian(path: Option<&Path>) -> std::io::Result<Option<String>> {
    match path {
        Some(path) => user_config::user_guardian_model(path),
        None => Ok(None),
    }
}

/// Where the session's guardian runs and why.
fn guardian_state(runtime: &AgentRuntime, user_model: Option<&str>) -> GuardianState {
    let guardian = runtime.state.guardian();
    let running = guardian.label().to_string();
    GuardianState {
        origin: guardian_origin(
            roles::pinned_guardian(&runtime.config, user_model).as_deref(),
            &running,
            runtime.models.guardian_choice,
        ),
        unavailable: guardian.unavailable_reason().map(str::to_string),
        running,
    }
}

/// Whether the guardian runs on a pinned `[guardian] model`, the validated default or the main
/// model. The value check catches a pick that left the runtime's own choice stale.
fn guardian_origin(pinned: Option<&str>, running: &str, choice: GuardianChoice) -> GuardianOrigin {
    if pinned == Some(running) || choice == GuardianChoice::Pinned {
        GuardianOrigin::Pinned
    } else if choice == GuardianChoice::MainFallback {
        GuardianOrigin::MainFallback
    } else {
        GuardianOrigin::ValidatedDefault
    }
}

/// The roles a picker offers as entries of `editing`: `$main` when `main` is defined, then every
/// defined role, each with the models it stands for. A role that would reach `editing` again is
/// still offered; the save names the cycle. The guardian's row is not a role and is left out.
fn entry_roles(rows: &[RoleRow], editing: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let defined = |row: &&RoleRow| row.kind == RowKind::Role && !row.entries.is_empty();
    if editing != MAIN_ROLE
        && let Some(main) = rows.iter().filter(defined).find(|r| r.name == MAIN_ROLE)
    {
        out.push(("$main".to_string(), main.resolved.join(", ")));
    }
    out.extend(
        rows.iter()
            .filter(defined)
            .filter(|row| row.name != editing)
            .map(|row| (row.name.clone(), row.resolved.join(", "))),
    );
    out
}

fn effect_notices(effect: &RolesEffect) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(reference) = &effect.main_switched {
        lines.push(format!("the session moved to `{reference}`"));
    }
    if effect.guardian_followed {
        lines.push("the guardian follows the main model".to_string());
    }
    if effect.running_subagents > 0 {
        lines.push(format!(
            "{} running subagent{} the list {} started with",
            effect.running_subagents,
            if effect.running_subagents == 1 {
                " keeps"
            } else {
                "s keep"
            },
            if effect.running_subagents == 1 {
                "it"
            } else {
                "they"
            },
        ));
    }
    lines
}

impl<R: FnMut(&mut App)> Ui<R> {
    /// Opens the roles screen on the list, or on `target`'s entries.
    pub(crate) async fn open_roles(&mut self, runtime: &mut AgentRuntime, target: Option<&str>) {
        let Some((rows, guardian)) = self.role_rows(runtime) else {
            return;
        };
        self.app.roles = Some(RolesScreen::new(
            rows,
            target,
            Some(runtime.models.main.reference.to_string()),
            guardian,
        ));
    }

    /// The rows of the screen, read from the session and the user file as they are now, and
    /// where the guardian runs. A file that cannot be read is reported and no screen opens over
    /// it.
    fn role_rows(&mut self, runtime: &AgentRuntime) -> Option<(Vec<RoleRow>, GuardianState)> {
        let user_main = match read_user_main(self.user_config.as_deref()) {
            Ok(user_main) => user_main,
            Err(e) => {
                self.app
                    .transcript
                    .error(format!("cannot read the settings file: {}", chain(&e)));
                return None;
            }
        };
        let user_guardian = match read_user_guardian(self.user_config.as_deref()) {
            Ok(model) => model,
            Err(e) => {
                self.app
                    .transcript
                    .error(format!("cannot read the settings file: {}", chain(&e)));
                return None;
            }
        };
        let guardian = guardian_state(runtime, user_guardian.as_deref());
        let mut rows = vec![roles::guardian_row(
            &runtime.config,
            user_guardian.as_deref(),
        )];
        rows[0].resolved = vec![guardian.running.clone()];
        rows.extend(roles::rows(
            &runtime.config,
            &user_main,
            &runtime.extensions().agent_types,
            runtime.models.main_chain.role.as_deref(),
        ));
        Some((rows, guardian))
    }

    fn tell_roles(&mut self, outcome: RolesOutcome) -> RolesKey {
        self.app
            .roles
            .as_mut()
            .map_or(RolesKey::None, |screen| screen.finish(outcome))
    }

    fn refresh_roles(&mut self, runtime: &AgentRuntime) {
        if let Some((rows, guardian)) = self.role_rows(runtime) {
            self.tell_roles(RolesOutcome::Rows {
                rows,
                serving: Some(runtime.models.main.reference.to_string()),
                guardian,
            });
        }
    }

    /// Carries out what the screen asked for.
    pub(crate) async fn roles_request(&mut self, runtime: &mut AgentRuntime, request: RolesKey) {
        if self.quitting() {
            return;
        }
        match request {
            RolesKey::None | RolesKey::Close => {}
            RolesKey::PickEntry { role } => self.pick_role_entry(runtime, &role).await,
            RolesKey::PickGuardian => self.pick_guardian_entry(runtime).await,
            RolesKey::Save(change) => {
                let outcome = self.save_role(runtime, &change).await;
                self.tell_roles(outcome);
            }
            RolesKey::SaveGuardian(model) => {
                let outcome = self.save_guardian(runtime, model.as_deref()).await;
                self.tell_roles(outcome);
            }
        }
    }

    /// Opens the model picker for an entry of `role`, above the roles screen, which stays open
    /// with its draft. It offers roles ahead of the accounts' models and has no row that leaves
    /// for `/accounts`, which would drop the draft.
    async fn pick_role_entry(&mut self, runtime: &mut AgentRuntime, role: &str) {
        let Some(groups) = self.list_groups(runtime, None, "/roles").await else {
            return;
        };
        let Some((rows, _)) = self.role_rows(runtime) else {
            return;
        };
        let picker = ModelPicker::new(
            PickerPurpose::RoleEntry,
            format!("add an entry to {role}"),
            None,
            Vec::new(),
            groups,
        )
        .with_roles(entry_roles(&rows, role));
        self.app.models = Some(picker);
    }

    /// Opens the model picker for the guardian's one model, above the roles screen, which stays
    /// open with its draft. Roles are not offered: `[guardian] model` takes one
    /// `<account>/<model>`, and it has no row that leaves for `/accounts`.
    async fn pick_guardian_entry(&mut self, runtime: &mut AgentRuntime) {
        let Some(groups) = self.list_groups(runtime, None, "/roles").await else {
            return;
        };
        let running = runtime.state.guardian().label().to_string();
        let picker = ModelPicker::new(
            PickerPurpose::GuardianEntry,
            format!("the guardian's model · running {running}"),
            ModelRef::parse(&running),
            self.recent.list(PickerPurpose::GuardianEntry),
            groups,
        );
        self.app.models = Some(picker);
    }

    /// Pins the guardian to `model`, or unsets `[guardian] model` when it is `None`, and says
    /// what `/guardian-model` said: what the guardian runs on now, whether a higher scope wins,
    /// that it cannot be asked, and the model's facts warning.
    async fn save_guardian(
        &mut self,
        runtime: &mut AgentRuntime,
        model: Option<&str>,
    ) -> RolesOutcome {
        let switched = match runtime.set_guardian_choice(model).await {
            Ok(switched) => switched,
            Err(e) => return RolesOutcome::Failed(chain(&e)),
        };
        let guardian = runtime.state.guardian();
        match guardian.unavailable_reason() {
            Some(reason) => self.app.transcript.error(format!(
                "guardian is now {}, but it is unavailable: {reason}",
                switched.reference
            )),
            None => {
                self.remember_model(PickerPurpose::GuardianEntry, &switched.reference);
                match model {
                    Some(_) => self.finish_switch(
                        format!("guardian is now {}", switched.reference),
                        switched.persist_error,
                        overriding_scope(&runtime.config, "guardian.model"),
                    ),
                    None => {
                        let (place, why) = match switched.persist_error {
                            None => ("from your settings", None),
                            Some(why) => ("for this session only", Some(why)),
                        };
                        let mut message = format!(
                            "removed `[guardian] model` {place}; the guardian runs on {}",
                            switched.reference
                        );
                        if let Some(why) = why {
                            message.push_str(&format!(": {why}"));
                        }
                        self.app.transcript.notice(message);
                    }
                }
                let notice = match &runtime.models.guardian {
                    Some(GuardianModel::Ready(handle)) => handle.facts_notice.clone(),
                    _ => None,
                };
                if let Some(notice) = notice {
                    self.app.transcript.warning(notice, None);
                }
            }
        }
        self.refresh_roles(runtime);
        RolesOutcome::Saved {
            name: roles::GUARDIAN_ROW.to_string(),
        }
    }

    /// Validates `change` the way a load would, writes it to the user file and brings the session
    /// in line with it. A write that fails stops before the session is touched.
    async fn save_role(&mut self, runtime: &mut AgentRuntime, change: &RoleChange) -> RolesOutcome {
        let Some(path) = self.user_config.clone() else {
            return RolesOutcome::Failed(
                "there is no user settings file to save the role to".into(),
            );
        };
        let user_main = match user_config::user_main(&path) {
            Ok(user_main) => user_main,
            Err(e) => {
                return RolesOutcome::Failed(chain(&RolesError::io(
                    format!("could not read {}", path.display()),
                    e,
                )));
            }
        };
        let validated = match runtime.check_role_change(&user_main, change) {
            Ok(roles) => roles,
            Err(RolesError::Referenced { keys }) => return RolesOutcome::Referenced { keys },
            Err(e) => return RolesOutcome::Failed(chain(&e)),
        };
        let write_failed = |e: std::io::Error| {
            RolesOutcome::Failed(chain(&RolesError::io(
                format!("could not write {}", path.display()),
                e,
            )))
        };
        let (name, said) = match change {
            RoleChange::Set { name, entries } => {
                if let Err(e) = user_config::set_role(&path, name, Some(entries)) {
                    return write_failed(e);
                }
                (
                    name.clone(),
                    format!(
                        "saved role `{name}` to {} ({}); applied to this session",
                        path.display(),
                        match entries.len() {
                            1 => "1 entry".to_string(),
                            n => format!("{n} entries"),
                        }
                    ),
                )
            }
            RoleChange::Remove { name } => {
                // The file can hold what the merged configuration does not: a second look.
                match user_config::role_keys_naming(&path, name) {
                    Ok(keys) if !keys.is_empty() => return RolesOutcome::Referenced { keys },
                    Ok(_) => {}
                    Err(e) => {
                        return RolesOutcome::Failed(chain(&RolesError::io(
                            format!("could not read {}", path.display()),
                            e,
                        )));
                    }
                }
                if let Err(e) = user_config::set_role(&path, name, None) {
                    return write_failed(e);
                }
                (name.clone(), format!("deleted role `{name}`"))
            }
            RoleChange::Rename { from, to } => {
                let rewritten = match user_config::rename_role(&path, from, to) {
                    Ok(rewritten) => rewritten,
                    Err(e) => return write_failed(e),
                };
                (
                    to.clone(),
                    format!(
                        "renamed role `{from}` to `{to}` ({} setting{} rewritten)",
                        rewritten.len(),
                        if rewritten.len() == 1 { "" } else { "s" }
                    ),
                )
            }
        };
        let effect = runtime.roles_changed(change, validated).await;
        let mut said = said;
        if effect.advisor == Some(false) {
            said.push_str("; the advisor tool is off");
        } else if effect.advisor == Some(true) {
            said.push_str("; the advisor tool is on");
        }
        self.app.transcript.notice(said);
        for line in effect_notices(&effect) {
            self.app.transcript.notice(line);
        }
        if let Some(error) = effect.main_error {
            self.app.transcript.warning(
                format!("the session could not follow the change: {error}"),
                None,
            );
        }
        self.refresh_roles(runtime);
        RolesOutcome::Saved { name }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_sdk::core::roles::DefinedIn;

    fn row(name: &str, entries: &[&str]) -> RoleRow {
        RoleRow {
            name: name.to_string(),
            kind: RowKind::Role,
            builtin: false,
            used_for: None,
            when_undefined: None,
            entries: entries.iter().map(|e| e.to_string()).collect(),
            resolved: entries.iter().map(|e| e.to_string()).collect(),
            defined_in: if entries.is_empty() {
                DefinedIn::NotDefined
            } else {
                DefinedIn::UserFile
            },
            used_by: Vec::new(),
            fallback_files: Vec::new(),
            session_on: false,
        }
    }

    #[test]
    fn the_picker_offers_main_and_every_other_defined_role_but_never_the_edited_one() {
        let rows = vec![
            row("main", &["a/x"]),
            row("critique", &[]),
            row("coding", &["a/y", "b/z"]),
            row("fast", &["b/z"]),
        ];
        let names = |editing: &str| -> Vec<String> {
            entry_roles(&rows, editing)
                .into_iter()
                .map(|r| r.0)
                .collect()
        };
        assert_eq!(names("coding"), ["$main", "main", "fast"]);
        assert_eq!(names("main"), ["coding", "fast"]);
        assert_eq!(names("critique"), ["$main", "main", "coding", "fast"]);
        let undefined_main = vec![row("main", &[]), row("coding", &["a/y"])];
        assert!(
            !entry_roles(&undefined_main, "other")
                .iter()
                .any(|(name, _)| name == "$main")
        );
        assert_eq!(entry_roles(&rows, "fast")[2].1, "a/y, b/z");
    }

    #[test]
    fn the_guardians_origin_follows_its_pin_else_the_sessions_choice() {
        use GuardianOrigin::{MainFallback, Pinned, ValidatedDefault};
        let origin = guardian_origin;
        assert_eq!(
            origin(
                Some("cloud/judge-b"),
                "cloud/judge-b",
                GuardianChoice::Default
            ),
            Pinned
        );
        assert_eq!(
            origin(None, "cloud/judge-b", GuardianChoice::Pinned),
            Pinned
        );
        assert_eq!(
            origin(None, "cloud/judge-b", GuardianChoice::MainFallback),
            MainFallback
        );
        assert_eq!(
            origin(None, "cloud/judge-b", GuardianChoice::Default),
            ValidatedDefault
        );
        // A stale pinned value names another model: the session's own choice decides.
        assert_eq!(
            origin(Some("cloud/old"), "cloud/judge-b", GuardianChoice::Default),
            ValidatedDefault
        );
    }

    #[test]
    fn what_the_session_did_is_told_in_plain_lines() {
        let effect = RolesEffect {
            running_subagents: 1,
            guardian_followed: true,
            ..RolesEffect::default()
        };
        assert_eq!(
            effect_notices(&effect),
            [
                "the guardian follows the main model",
                "1 running subagent keeps the list it started with"
            ]
        );
        let two = RolesEffect {
            running_subagents: 2,
            ..RolesEffect::default()
        };
        assert_eq!(
            effect_notices(&two),
            ["2 running subagents keep the list they started with"]
        );
    }
}
