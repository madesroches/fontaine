use std::path::Path;

use crate::model_picker::{ModelPicker, PickerPurpose};
use crate::roles_screen::{RolesKey, RolesOutcome, RolesScreen};
use crate::{App, Ui};
use fontaine_sdk::core::agent::{AgentRuntime, RolesEffect};
use fontaine_sdk::core::model_roles::MAIN_ROLE;
use fontaine_sdk::core::roles::{self, RoleChange, RoleRow, RolesError};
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

/// The roles a picker offers as entries of `editing`: `$main` when `main` is defined, then every
/// defined role, each with the models it stands for. A role that would reach `editing` again is
/// still offered; the save names the cycle.
fn entry_roles(rows: &[RoleRow], editing: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let defined = |row: &&RoleRow| !row.entries.is_empty();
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
        let Some(rows) = self.role_rows(runtime) else {
            return;
        };
        self.app.roles = Some(RolesScreen::new(
            rows,
            target,
            Some(runtime.models.main.reference.to_string()),
        ));
    }

    /// The rows of the screen, read from the session and the user file as they are now. A file
    /// that cannot be read is reported and no screen opens over it.
    fn role_rows(&mut self, runtime: &AgentRuntime) -> Option<Vec<RoleRow>> {
        let user_main = match read_user_main(self.user_config.as_deref()) {
            Ok(user_main) => user_main,
            Err(e) => {
                self.app
                    .transcript
                    .error(format!("cannot read the settings file: {}", chain(&e)));
                return None;
            }
        };
        Some(roles::rows(
            &runtime.config,
            &user_main,
            &runtime.extensions().agent_types,
            runtime.models.main_chain.role.as_deref(),
        ))
    }

    fn tell_roles(&mut self, outcome: RolesOutcome) -> RolesKey {
        self.app
            .roles
            .as_mut()
            .map_or(RolesKey::None, |screen| screen.finish(outcome))
    }

    fn refresh_roles(&mut self, runtime: &AgentRuntime) {
        if let Some(rows) = self.role_rows(runtime) {
            self.tell_roles(RolesOutcome::Rows {
                rows,
                serving: Some(runtime.models.main.reference.to_string()),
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
            RolesKey::Save(change) => {
                let outcome = self.save_role(runtime, &change).await;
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
        let Some(rows) = self.role_rows(runtime) else {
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
