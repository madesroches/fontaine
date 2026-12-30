//! Editing model roles: the one change type, the checks a save must pass, the reverse lookup of
//! what names a role, and the rows the roles screen lists. Nothing here does I/O; the user file
//! is written by `user_config` and the live session is brought in line by the runtime.

use std::collections::BTreeMap;
use std::fmt;

use crate::agents::registry::{AgentType, ModelSpec, TypeOrigin, valid_role_name};
use crate::core::accounts::won_outside_user_file;
use crate::core::config::{Config, ConfigError, MainSource, OneOrMany, Slot, check_roles};
use crate::core::model_roles::{BUILTIN_ROLES, MAIN_ROLE, Roles};
use crate::core::user_config::{MainShape, UserMain};

/// One edit of `[models.roles]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleChange {
    /// Adds a role or replaces its list.
    Set {
        name: String,
        entries: Vec<String>,
    },
    Remove {
        name: String,
    },
    /// Renames a role and every user-file reference to it.
    Rename {
        from: String,
        to: String,
    },
}

/// Whether `spec` is the role `name`, or a list holding it. `$main` is `main`.
pub(crate) fn spec_names_role(spec: &ModelSpec, name: &str) -> bool {
    match spec {
        ModelSpec::Named(role) => role == name,
        ModelSpec::Main => name == MAIN_ROLE,
        ModelSpec::List(entries) => entries
            .iter()
            .any(|entry| ModelSpec::parse(entry).is_ok_and(|spec| spec_names_role(&spec, name))),
        ModelSpec::Model(_) | ModelSpec::GuardianDefault => false,
    }
}

fn entries_name_role(entries: &[String], name: &str) -> bool {
    entries
        .iter()
        .any(|entry| ModelSpec::parse(entry).is_ok_and(|spec| spec_names_role(&spec, name)))
}

fn rename_entries(entries: &mut [String], from: &str, to: &str) {
    for entry in entries {
        if matches!(ModelSpec::parse(entry), Ok(ModelSpec::Named(name)) if name == from) {
            *entry = to.to_string();
        }
    }
}

fn rename_one_or_many(value: &mut OneOrMany, from: &str, to: &str) {
    match value {
        OneOrMany::One(one) => rename_entries(std::slice::from_mut(one), from, to),
        OneOrMany::Many(many) => rename_entries(many, from, to),
    }
}

impl RoleChange {
    /// Applies the change to a merged configuration: `config.roles`, and for `main` the key the
    /// main model comes from (`[model] model` unless it is `[models.roles] main`). `sources` is
    /// kept in step. A rename also rewrites the role's name in the other roles, `[model] model`
    /// and the agent types, as the user file's rewrite does. Pure; no I/O.
    pub fn apply(&self, config: &mut Config) {
        match self {
            RoleChange::Set { name, entries } => {
                if name == MAIN_ROLE && config.main_source != MainSource::Role {
                    config.model = Some(match entries.as_slice() {
                        [one] => OneOrMany::One(one.clone()),
                        many => OneOrMany::Many(many.to_vec()),
                    });
                    config.main_source = if entries.len() == 1 {
                        MainSource::ModelKeyString
                    } else {
                        MainSource::ModelKeyList
                    };
                    config
                        .sources
                        .insert("model.model".to_string(), vec![Slot::User]);
                } else {
                    config.roles.insert(name.clone(), entries.clone());
                    config
                        .sources
                        .insert(format!("models.roles.{name}"), vec![Slot::User]);
                }
            }
            RoleChange::Remove { name } => {
                config.roles.remove(name);
                config.sources.remove(&format!("models.roles.{name}"));
            }
            RoleChange::Rename { from, to } => {
                if let Some(entries) = config.roles.remove(from) {
                    config.roles.insert(to.clone(), entries);
                }
                if let Some(slots) = config.sources.remove(&format!("models.roles.{from}")) {
                    config.sources.insert(format!("models.roles.{to}"), slots);
                }
                for entries in config.roles.values_mut() {
                    rename_entries(entries, from, to);
                }
                if let Some(model) = &mut config.model {
                    rename_one_or_many(model, from, to);
                }
                for agent in config.agents.types.values_mut() {
                    if let Some(model) = &mut agent.model {
                        rename_one_or_many(model, from, to);
                    }
                }
            }
        }
    }
}

/// Where a model key that names a role comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReferenceSource {
    /// A key of the merged configuration; `outside_user_file` when another layer wins it, so a
    /// rewrite of the user file would not reach it.
    Config {
        outside_user_file: bool,
    },
    AgentFile(TypeOrigin),
}

/// One setting or agent file that names a role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// The key as a person reads it, such as `[models.roles] coding`.
    pub key: String,
    pub source: ReferenceSource,
}

/// Everything that names one role.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct References {
    pub items: Vec<Reference>,
}

impl References {
    pub fn keys(&self) -> Vec<String> {
        distinct(self.items.iter().map(|r| r.key.clone()))
    }

    /// What blocks a removal: every setting and every user agent file.
    fn blocking_removal(&self) -> Vec<String> {
        distinct(
            self.items
                .iter()
                .filter(|r| {
                    !matches!(
                        r.source,
                        ReferenceSource::AgentFile(
                            TypeOrigin::ProjectFile(_) | TypeOrigin::PluginFile(_)
                        )
                    )
                })
                .map(|r| r.key.clone()),
        )
    }

    /// What a rename of the user file cannot rewrite: settings another layer wins, and user
    /// agent files.
    fn blocking_rename(&self) -> Vec<String> {
        distinct(
            self.items
                .iter()
                .filter(|r| {
                    matches!(
                        r.source,
                        ReferenceSource::Config {
                            outside_user_file: true
                        } | ReferenceSource::AgentFile(TypeOrigin::UserFile(_))
                    )
                })
                .map(|r| r.key.clone()),
        )
    }

    /// The project and plugin agent files that name the role: they never block, and run on the
    /// session model once it is gone.
    pub fn fallback_files(&self) -> Vec<String> {
        distinct(
            self.items
                .iter()
                .filter(|r| {
                    matches!(
                        r.source,
                        ReferenceSource::AgentFile(
                            TypeOrigin::ProjectFile(_) | TypeOrigin::PluginFile(_)
                        )
                    )
                })
                .map(|r| r.key.clone()),
        )
    }
}

fn distinct(keys: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        if !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

/// The settings and agent files that name role `name`: other roles, `[model] model`,
/// `[agents.types.*] model`, and the raw agent files in `agent_types`. Entries are parsed, never
/// matched as text.
pub fn references(config: &Config, agent_types: &[AgentType], name: &str) -> References {
    let mut items = Vec::new();
    let mut push_config = |key: String, entries: &[String]| {
        if entries_name_role(entries, name) {
            let outside_user_file = won_outside_user_file(config, &key);
            items.push(Reference {
                key,
                source: ReferenceSource::Config { outside_user_file },
            });
        }
    };
    if let Some(model) = &config.model
        && config.main_source != MainSource::Role
        && name != MAIN_ROLE
    {
        push_config("[model] model".to_string(), model.entries());
    }
    for (role, entries) in config.roles.iter().filter(|(role, _)| *role != name) {
        push_config(format!("[models.roles] {role}"), entries);
    }
    for (ty, agent) in &config.agents.types {
        if let Some(model) = &agent.model {
            push_config(format!("[agents.types.{ty}] model"), model.entries());
        }
    }
    for ty in agent_types {
        let (TypeOrigin::UserFile(path)
        | TypeOrigin::ProjectFile(path)
        | TypeOrigin::PluginFile(path)) = &ty.origin
        else {
            continue;
        };
        if ty
            .model
            .as_ref()
            .is_some_and(|spec| spec_names_role(spec, name))
        {
            items.push(Reference {
                key: format!("agent file {}", path.display()),
                source: ReferenceSource::AgentFile(ty.origin.clone()),
            });
        }
    }
    References { items }
}

/// Why a role change was refused or failed.
#[derive(Debug)]
pub enum RolesError {
    /// A layer other than the user file defines the role; `by` says which.
    NotInUserFile { by: String },
    /// Settings or agent files still name the role; each entry says where, so the user can edit
    /// it by hand.
    Referenced { keys: Vec<String> },
    /// The editor's own refusal; the message says why and nothing else failed.
    Refused(String),
    /// The change would not load.
    Invalid(ConfigError),
    Io {
        context: String,
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl RolesError {
    pub fn refused(message: impl Into<String>) -> RolesError {
        RolesError::Refused(message.into())
    }

    pub fn invalid(message: impl Into<String>) -> RolesError {
        RolesError::Invalid(ConfigError::model(message))
    }

    pub fn io(
        context: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> RolesError {
        RolesError::Io {
            context: context.into(),
            source: Box::new(source),
        }
    }
}

impl fmt::Display for RolesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RolesError::NotInUserFile { by } => f.write_str(by),
            RolesError::Refused(why) => f.write_str(why),
            RolesError::Referenced { keys } => write!(
                f,
                "still named by {}; edit {} by hand first",
                keys.join(", "),
                if keys.len() == 1 { "it" } else { "them" }
            ),
            RolesError::Invalid(_) => f.write_str("the change would not load"),
            RolesError::Io { context, .. } => f.write_str(context),
        }
    }
}

impl std::error::Error for RolesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RolesError::Invalid(source) => Some(source),
            RolesError::Io { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

/// The configuration with the user file's own main model laid over it. `/model` saves
/// `[model] model` to the file without refreshing the merged value, so the merged one can be
/// stale; a layer above the user file that wins the main model keeps it.
pub fn overlaid(config: &Config, user_main: &UserMain) -> Config {
    let mut config = config.clone();
    let held_above = |path: &str| {
        config
            .sources
            .get(path)
            .and_then(|slots| slots.first())
            .is_some_and(|slot| *slot != Slot::User)
    };
    if user_main.shape == MainShape::Role
        || held_above("model.model")
        || held_above("models.roles.main")
    {
        return config;
    }
    if let Some(model) = &user_main.model {
        config.main_source = if model.is_list() {
            MainSource::ModelKeyList
        } else {
            MainSource::ModelKeyString
        };
        config.model = Some(model.clone());
        config
            .sources
            .insert("model.model".to_string(), vec![Slot::User]);
    }
    config
}

fn held_elsewhere(config: &Config, name: &str) -> Option<String> {
    let paths = if name == MAIN_ROLE {
        vec!["model.model".to_string(), "models.roles.main".to_string()]
    } else {
        vec![format!("models.roles.{name}")]
    };
    paths.iter().find_map(|path| {
        let slot = config.sources.get(path)?.first().copied()?;
        (slot != Slot::User).then(|| match slot {
            Slot::Cli => format!("`{name}` is defined in --settings; edit it there"),
            slot => format!(
                "`{name}` is set by {} settings; edit it there",
                slot.label()
            ),
        })
    })
}

/// Whether `change` may be saved: every rule a config load enforces, applied to the result, and
/// the refusals of the editor itself. `config` is the session's merged configuration,
/// `user_main` what the user file holds for the main model, and `agent_types` the raw agent
/// types of the loaded files. Returns the validated roles, which the save installs.
pub fn check(
    config: &Config,
    user_main: &UserMain,
    agent_types: &[AgentType],
    change: &RoleChange,
) -> Result<Roles, RolesError> {
    let mut config = overlaid(config, user_main);
    let named: Vec<&str> = match change {
        RoleChange::Set { name, .. } | RoleChange::Remove { name } => vec![name],
        RoleChange::Rename { from, to } => vec![from, to],
    };
    for name in named {
        if let Some(by) = held_elsewhere(&config, name) {
            return Err(RolesError::NotInUserFile { by });
        }
    }
    match change {
        RoleChange::Remove { name } if name == MAIN_ROLE => {
            return Err(RolesError::refused(
                "`main` cannot be deleted: without it the next start needs --model",
            ));
        }
        RoleChange::Rename { from, .. } if from == MAIN_ROLE => {
            return Err(RolesError::refused(
                "`main` cannot be renamed: it is the session's model",
            ));
        }
        RoleChange::Rename { to, .. } if to == MAIN_ROLE => {
            return Err(RolesError::refused(
                "a role cannot be renamed to `main`: define `main` with its own entries",
            ));
        }
        _ => {}
    }
    match change {
        RoleChange::Set { name, .. } => {
            valid_role_name(name).map_err(RolesError::refused)?;
        }
        RoleChange::Remove { name } => {
            if !config.roles.contains_key(name) {
                return Err(RolesError::refused(format!(
                    "`{name}` is not a defined role"
                )));
            }
            let blocking = references(&config, agent_types, name).blocking_removal();
            if !blocking.is_empty() {
                return Err(RolesError::Referenced { keys: blocking });
            }
        }
        RoleChange::Rename { from, to } => {
            if !config.roles.contains_key(from) {
                return Err(RolesError::refused(format!(
                    "`{from}` is not a defined role"
                )));
            }
            valid_role_name(to).map_err(RolesError::refused)?;
            if config.roles.contains_key(to) {
                return Err(RolesError::refused(format!(
                    "`{to}` is already a defined role"
                )));
            }
            let blocking = references(&config, agent_types, from).blocking_rename();
            if !blocking.is_empty() {
                return Err(RolesError::Referenced { keys: blocking });
            }
        }
    }
    change.apply(&mut config);
    let roles = check_roles(&config).map_err(RolesError::Invalid)?;
    for ty in agent_types
        .iter()
        .filter(|ty| matches!(ty.origin, TypeOrigin::UserFile(_)))
    {
        if let Some(spec @ (ModelSpec::Named(_) | ModelSpec::List(_))) = &ty.model {
            roles
                .entries_of(spec)
                .map_err(|why| RolesError::invalid(format!("agent type `{}`: {why}", ty.name)))?;
        }
    }
    Ok(roles)
}

/// Where a role is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefinedIn {
    NotDefined,
    UserFile,
    /// `main`, set as `[model] model` in the user file.
    ModelKey,
    /// `[guardian] model` in the user file.
    GuardianKey,
    /// `--settings`.
    Settings,
    /// Another layer, such as the trusted project-local file for `[model] model`.
    Layer(Slot),
}

impl DefinedIn {
    pub fn label(self) -> String {
        match self {
            DefinedIn::NotDefined => "not defined".to_string(),
            DefinedIn::UserFile => "user file".to_string(),
            DefinedIn::ModelKey => "[model] model".to_string(),
            DefinedIn::GuardianKey => "[guardian] model".to_string(),
            DefinedIn::Settings => "--settings".to_string(),
            DefinedIn::Layer(slot) => slot.label().to_string(),
        }
    }

    /// Whether the roles screen may change it.
    pub fn read_only(self) -> bool {
        matches!(self, DefinedIn::Settings | DefinedIn::Layer(_))
    }
}

/// What a row of the roles screen stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// A role: a built-in one or the user's own.
    Role,
    /// The guardian's single model, `[guardian] model`.
    Guardian,
}

/// One line of the roles screen: a built-in role (always listed), one of the user's, or the
/// guardian's model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleRow {
    pub name: String,
    pub kind: RowKind,
    pub builtin: bool,
    /// What Fontaine reads the role for; built-in roles only.
    pub used_for: Option<&'static str>,
    /// What happens while the role is undefined; built-in roles only.
    pub when_undefined: Option<&'static str>,
    /// The entries as written: `sonnet`, `$main`, `a/m`.
    pub entries: Vec<String>,
    /// The entries flattened to `<account>/<model>`.
    pub resolved: Vec<String>,
    pub defined_in: DefinedIn,
    /// The settings and agent files that name the role.
    pub used_by: Vec<String>,
    /// Project and plugin agent files that name the role, which run on the session model once
    /// it is gone.
    pub fallback_files: Vec<String>,
    /// The session's main chain is on this role.
    pub session_on: bool,
}

/// The roles as written, with `[model] model` folded into `main` as a load does.
fn raw_roles(config: &Config) -> BTreeMap<String, Vec<String>> {
    let mut raw = config.roles.clone();
    if let (MainSource::ModelKeyString | MainSource::ModelKeyList, Some(model)) =
        (config.main_source, &config.model)
    {
        raw.insert(MAIN_ROLE.to_string(), model.entries().to_vec());
    }
    raw
}

fn defined_in(config: &Config, name: &str, defined: bool) -> DefinedIn {
    if !defined {
        return DefinedIn::NotDefined;
    }
    let (path, model_key) = match (name, config.main_source) {
        (MAIN_ROLE, MainSource::ModelKeyString | MainSource::ModelKeyList) => {
            ("model.model".to_string(), true)
        }
        _ => (format!("models.roles.{name}"), false),
    };
    match config.sources.get(&path).and_then(|slots| slots.first()) {
        Some(Slot::Cli) => DefinedIn::Settings,
        Some(Slot::User) | None if model_key => DefinedIn::ModelKey,
        Some(Slot::User) | None => DefinedIn::UserFile,
        Some(slot) => DefinedIn::Layer(*slot),
    }
}

/// The name of the guardian's row. No role can have it (`valid_role_name` allows no space), so
/// a role named `guardian` keeps working beside it.
pub const GUARDIAN_ROW: &str = "guardian model";

/// What happens while `[guardian] model` is unset.
pub const GUARDIAN_WHEN_UNDEFINED: &str =
    "the highest-ranked validated guardian model your accounts offer, else the main model";

/// The `[guardian] model` in effect: the merged value when a higher scope holds the key, else
/// what the user file holds now. `/roles` saves the key without refreshing the merged
/// configuration, so the merged value can be stale.
pub fn pinned_guardian(config: &Config, user_model: Option<&str>) -> Option<String> {
    if held_above_user_file(config, "guardian.model") {
        config.guardian.model.clone()
    } else {
        user_model.map(str::to_string)
    }
}

fn held_above_user_file(config: &Config, path: &str) -> bool {
    config
        .sources
        .get(path)
        .and_then(|slots| slots.first())
        .is_some_and(|slot| *slot != Slot::User)
}

/// The guardian's row: the one model `[guardian] model` names. `user_model` is `[guardian]
/// model` as the user file has it, read fresh; a higher scope holding the key wins and makes
/// the row read-only. The host sets `resolved` to the live guardian's reference.
pub fn guardian_row(config: &Config, user_model: Option<&str>) -> RoleRow {
    let above = config
        .sources
        .get("guardian.model")
        .and_then(|slots| slots.first())
        .copied()
        .filter(|slot| *slot != Slot::User);
    let pinned = pinned_guardian(config, user_model);
    let defined_in = match above {
        Some(Slot::Cli) => DefinedIn::Settings,
        Some(slot) => DefinedIn::Layer(slot),
        None if pinned.is_some() => DefinedIn::GuardianKey,
        None => DefinedIn::NotDefined,
    };
    RoleRow {
        name: GUARDIAN_ROW.to_string(),
        kind: RowKind::Guardian,
        builtin: false,
        used_for: None,
        when_undefined: Some(GUARDIAN_WHEN_UNDEFINED),
        entries: pinned.into_iter().collect(),
        resolved: Vec::new(),
        defined_in,
        used_by: Vec::new(),
        fallback_files: Vec::new(),
        session_on: false,
    }
}

/// The role rows of the roles screen: the six built-in roles in the documented order, then the
/// user's own, sorted. `main_chain_role` is the role the session's main chain is on, if any.
/// The guardian's row is [`guardian_row`].
pub fn rows(
    config: &Config,
    user_main: &UserMain,
    agent_types: &[AgentType],
    main_chain_role: Option<&str>,
) -> Vec<RoleRow> {
    let config = overlaid(config, user_main);
    let raw = raw_roles(&config);
    let roles = Roles::from_config(&config).unwrap_or_default();
    let row = |name: &str, doc: Option<&(&'static str, &'static str, &'static str)>| {
        let entries = raw.get(name).cloned().unwrap_or_default();
        let found = references(&config, agent_types, name);
        RoleRow {
            name: name.to_string(),
            kind: RowKind::Role,
            builtin: doc.is_some(),
            used_for: doc.map(|(_, used, _)| *used),
            when_undefined: doc.map(|(_, _, otherwise)| *otherwise),
            resolved: roles
                .flatten_entries(&entries)
                .unwrap_or_default()
                .iter()
                .map(ToString::to_string)
                .collect(),
            defined_in: defined_in(&config, name, raw.contains_key(name)),
            used_by: found.keys(),
            fallback_files: found.fallback_files(),
            session_on: main_chain_role == Some(name),
            entries,
        }
    };
    let mut rows: Vec<RoleRow> = BUILTIN_ROLES
        .iter()
        .map(|doc| row(doc.0, Some(doc)))
        .collect();
    rows.extend(
        raw.keys()
            .filter(|name| !BUILTIN_ROLES.iter().any(|(builtin, _, _)| builtin == name))
            .map(|name| row(name, None)),
    );
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::Account;
    use std::path::PathBuf;

    fn config(roles: &[(&str, &[&str])]) -> Config {
        let mut config = Config::defaults(std::env::temp_dir());
        for account in ["a", "b", "c"] {
            let parsed: Account = toml::from_str("kind = \"openai-compatible\"").unwrap();
            config.accounts.insert(account.to_string(), parsed);
        }
        for (name, list) in roles {
            config.roles.insert(
                name.to_string(),
                list.iter().map(|e| e.to_string()).collect(),
            );
            config
                .sources
                .insert(format!("models.roles.{name}"), vec![Slot::User]);
        }
        config
    }

    fn nothing() -> UserMain {
        UserMain {
            model: None,
            shape: MainShape::Other,
        }
    }

    fn set(name: &str, entries: &[&str]) -> RoleChange {
        RoleChange::Set {
            name: name.to_string(),
            entries: entries.iter().map(|e| e.to_string()).collect(),
        }
    }

    fn remove(name: &str) -> RoleChange {
        RoleChange::Remove {
            name: name.to_string(),
        }
    }

    fn rename(from: &str, to: &str) -> RoleChange {
        RoleChange::Rename {
            from: from.to_string(),
            to: to.to_string(),
        }
    }

    fn agent(name: &str, model: &str, origin: TypeOrigin) -> AgentType {
        AgentType {
            name: name.to_string(),
            description: String::new(),
            prompt: None,
            tools: None,
            disallowed: Vec::new(),
            model: Some(ModelSpec::parse(model).unwrap()),
            mode: crate::agents::mode::ModeSetting::Inherit,
            effort: None,
            origin,
            inherits_context: false,
        }
    }

    fn with_main(mut config: Config) -> Config {
        config.model = Some(OneOrMany::One("a/m".into()));
        config.main_source = MainSource::ModelKeyString;
        config
            .sources
            .insert("model.model".to_string(), vec![Slot::User]);
        config
    }

    fn error_of(result: Result<Roles, RolesError>) -> String {
        crate::error_chain::chain(&result.unwrap_err())
    }

    #[test]
    fn a_cycle_an_unknown_role_or_account_and_an_empty_list_are_refused() {
        let base = with_main(config(&[("a1", &["a/x"]), ("b1", &["a1"])]));
        let cycle = error_of(check(&base, &nothing(), &[], &set("a1", &["b1"])));
        assert!(cycle.contains("a1 -> b1 -> a1"), "{cycle}");
        let unknown = error_of(check(&base, &nothing(), &[], &set("x1", &["ghost"])));
        assert!(unknown.contains("`ghost`"), "{unknown}");
        let account = error_of(check(&base, &nothing(), &[], &set("x1", &["nope/m"])));
        assert!(account.contains("unknown account"), "{account}");
        assert!(check(&base, &nothing(), &[], &set("x1", &[])).is_err());
        check(&base, &nothing(), &[], &set("x1", &["b/m", "a1"])).unwrap();
    }

    #[test]
    fn a_user_agent_type_that_would_dangle_is_refused_on_a_set() {
        let base = with_main(config(&[]));
        let file = agent(
            "scout",
            "scouting",
            TypeOrigin::UserFile(PathBuf::from("s.md")),
        );
        let error = error_of(check(
            &base,
            &nothing(),
            std::slice::from_ref(&file),
            &set("other", &["a/x"]),
        ));
        assert!(error.contains("agent type `scout`"), "{error}");
        check(
            &base,
            &nothing(),
            std::slice::from_ref(&file),
            &set("scouting", &["a/x"]),
        )
        .unwrap();
    }

    #[test]
    fn a_role_another_layer_wins_is_read_only() {
        let mut cfg = with_main(config(&[("coding", &["a/x"])]));
        cfg.sources
            .insert("models.roles.coding".to_string(), vec![Slot::Cli]);
        match check(&cfg, &nothing(), &[], &set("coding", &["b/y"])) {
            Err(RolesError::NotInUserFile { by }) => assert!(by.contains("--settings"), "{by}"),
            other => panic!("{other:?}"),
        }
        let mut cfg = with_main(config(&[]));
        cfg.sources
            .insert("model.model".to_string(), vec![Slot::ProjectLocal]);
        match check(&cfg, &nothing(), &[], &set("main", &["b/y"])) {
            Err(RolesError::NotInUserFile { by }) => assert!(by.contains("project-local"), "{by}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn main_is_neither_removed_nor_renamed_and_nothing_is_renamed_to_it() {
        let base = with_main(config(&[("coding", &["a/x"])]));
        assert!(check(&base, &nothing(), &[], &remove("main")).is_err());
        assert!(check(&base, &nothing(), &[], &rename("main", "primary")).is_err());
        assert!(check(&base, &nothing(), &[], &rename("coding", "main")).is_err());
    }

    #[test]
    fn a_rename_onto_a_defined_role_is_refused() {
        let base = with_main(config(&[("coding", &["a/x"]), ("fast", &["b/y"])]));
        let error = error_of(check(&base, &nothing(), &[], &rename("coding", "fast")));
        assert!(error.contains("already a defined role"), "{error}");
        check(&base, &nothing(), &[], &rename("coding", "code")).unwrap();
    }

    #[test]
    fn a_removal_lists_everything_that_names_the_role() {
        let mut base = with_main(config(&[("coding", &["a/x"]), ("outer", &["coding"])]));
        base.model = Some(OneOrMany::Many(vec!["coding".into(), "a/m".into()]));
        base.main_source = MainSource::ModelKeyList;
        let file = agent(
            "scout",
            "coding",
            TypeOrigin::UserFile(PathBuf::from("s.md")),
        );
        let project = agent(
            "pm",
            "coding",
            TypeOrigin::ProjectFile(PathBuf::from("p.md")),
        );
        match check(&base, &nothing(), &[file, project], &remove("coding")) {
            Err(RolesError::Referenced { keys }) => {
                assert!(
                    keys.contains(&"[models.roles] outer".to_string()),
                    "{keys:?}"
                );
                assert!(keys.contains(&"[model] model".to_string()), "{keys:?}");
                assert!(keys.iter().any(|k| k.contains("s.md")), "{keys:?}");
                assert!(!keys.iter().any(|k| k.contains("p.md")), "{keys:?}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_user_files_model_key_is_seen_when_the_merged_one_is_stale() {
        let base = config(&[("coding", &["a/x"])]);
        let file = UserMain {
            model: Some(OneOrMany::One("coding".into())),
            shape: MainShape::Other,
        };
        assert!(matches!(
            check(&base, &file, &[], &remove("coding")),
            Err(RolesError::Referenced { .. })
        ));
        let cycle = error_of(check(&base, &file, &[], &set("coding", &["$main", "b/y"])));
        assert!(cycle.contains("reaches itself"), "{cycle}");
    }

    #[test]
    fn a_rename_names_what_the_user_file_cannot_rewrite() {
        let mut base = with_main(config(&[("coding", &["a/x"]), ("outer", &["coding"])]));
        base.sources.insert(
            "models.roles.outer".to_string(),
            vec![Slot::Cli, Slot::User],
        );
        match check(&base, &nothing(), &[], &rename("coding", "code")) {
            Err(RolesError::Referenced { keys }) => {
                assert_eq!(keys, ["[models.roles] outer"]);
            }
            other => panic!("{other:?}"),
        }
        let file = agent(
            "scout",
            "coding",
            TypeOrigin::UserFile(PathBuf::from("s.md")),
        );
        let base = with_main(config(&[("coding", &["a/x"])]));
        assert!(matches!(
            check(&base, &nothing(), &[file], &rename("coding", "code")),
            Err(RolesError::Referenced { .. })
        ));
    }

    #[test]
    fn a_rename_passes_when_user_file_settings_name_the_role() {
        let mut base = with_main(config(&[("coding", &["a/x"]), ("outer", &["coding"])]));
        base.agents.types.insert(
            "scout".to_string(),
            toml::from_str::<crate::core::config::AgentType>("model = \"coding\"").unwrap(),
        );
        base.sources
            .insert("agents.types.scout.model".to_string(), vec![Slot::User]);
        let roles = check(&base, &nothing(), &[], &rename("coding", "code")).unwrap();
        assert!(roles.contains("code") && !roles.contains("coding"));
        assert_eq!(roles.get("outer").unwrap().len(), 1);
    }

    #[test]
    fn references_parse_entries_and_never_match_text() {
        let mut base = with_main(config(&[
            ("coding", &["a/x"]),
            ("nested", &["coding", "a/coding"]),
            ("lookalike", &["a/coding", "codingx"]),
        ]));
        base.roles.remove("lookalike");
        base.roles
            .insert("lookalike".into(), vec!["a/coding".into(), "b/x".into()]);
        let file = agent(
            "scout",
            "b/x,coding",
            TypeOrigin::ProjectFile(PathBuf::from("p.md")),
        );
        let found = references(&base, &[file], "coding");
        assert_eq!(found.keys(), ["[models.roles] nested", "agent file p.md"]);
        assert_eq!(found.fallback_files(), ["agent file p.md"]);
        let main = references(
            &config(&[("fast", &["$main", "a/x"]), ("slow", &["main"])]),
            &[],
            "main",
        );
        assert_eq!(main.keys(), ["[models.roles] fast", "[models.roles] slow"]);
    }

    #[test]
    fn apply_puts_main_where_the_file_keeps_it() {
        let entries = ["a/x", "b/y"];
        let mut unset = config(&[]);
        set("main", &entries).apply(&mut unset);
        assert_eq!(unset.main_source, MainSource::ModelKeyList);
        assert!(unset.roles.is_empty());
        check_roles(&unset).unwrap();

        let mut single = config(&[]);
        set("main", &["a/x"]).apply(&mut single);
        assert_eq!(single.main_source, MainSource::ModelKeyString);
        assert_eq!(single.model, Some(OneOrMany::One("a/x".into())));

        let mut role = config(&[("main", &["a/m"])]);
        role.main_source = MainSource::Role;
        set("main", &entries).apply(&mut role);
        assert_eq!(role.main_source, MainSource::Role);
        assert_eq!(role.roles["main"], ["a/x", "b/y"]);
        assert!(role.model.is_none());
        check_roles(&role).unwrap();
    }

    #[test]
    fn apply_keeps_sources_in_step() {
        let mut cfg = config(&[("coding", &["a/x"])]);
        rename("coding", "code").apply(&mut cfg);
        assert!(cfg.sources.contains_key("models.roles.code"));
        assert!(!cfg.sources.contains_key("models.roles.coding"));
        remove("code").apply(&mut cfg);
        assert!(cfg.roles.is_empty() && cfg.sources.is_empty());
        set("fresh", &["a/x"]).apply(&mut cfg);
        assert_eq!(cfg.sources["models.roles.fresh"], [Slot::User]);
    }

    #[test]
    fn rows_list_the_built_ins_first_then_the_users_roles() {
        let cfg = with_main(config(&[("zeta", &["a/x"]), ("advisor", &["zeta", "b/y"])]));
        let rows = rows(&cfg, &nothing(), &[], Some("main"));
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "main",
                "critique",
                "setup",
                "compaction",
                "advisor",
                "fallback",
                "zeta"
            ]
        );
        assert_eq!(rows[0].defined_in, DefinedIn::ModelKey);
        assert!(rows[0].session_on);
        assert_eq!(rows[1].defined_in, DefinedIn::NotDefined);
        assert!(rows[1].when_undefined.is_some());
        assert_eq!(rows[4].entries, ["zeta", "b/y"]);
        assert_eq!(rows[4].resolved, ["a/x", "b/y"]);
        assert_eq!(rows[6].used_by, ["[models.roles] advisor"]);
        assert!(!rows[6].builtin);
        assert!(rows.iter().all(|r| r.kind == RowKind::Role));
    }

    #[test]
    fn the_guardian_row_is_unset_or_pinned_from_the_user_file() {
        let cfg = with_main(config(&[]));
        let unset = guardian_row(&cfg, None);
        assert_eq!(unset.name, "guardian model");
        assert_eq!(unset.kind, RowKind::Guardian);
        assert_eq!(unset.defined_in, DefinedIn::NotDefined);
        assert!(!unset.defined_in.read_only());
        assert!(unset.entries.is_empty());
        assert!(!unset.builtin && !unset.session_on && unset.used_by.is_empty());
        assert_eq!(unset.when_undefined, Some(GUARDIAN_WHEN_UNDEFINED));

        let pinned = guardian_row(&cfg, Some("b/judge"));
        assert_eq!(pinned.defined_in, DefinedIn::GuardianKey);
        assert_eq!(pinned.defined_in.label(), "[guardian] model");
        assert!(!pinned.defined_in.read_only());
        assert_eq!(pinned.entries, ["b/judge"]);
    }

    #[test]
    fn a_higher_scope_holding_the_guardian_key_wins_and_makes_the_row_read_only() {
        let mut cfg = with_main(config(&[]));
        cfg.guardian.model = Some("c/cli".into());
        cfg.sources
            .insert("guardian.model".to_string(), vec![Slot::Cli]);
        let row = guardian_row(&cfg, Some("b/user"));
        assert_eq!(row.defined_in, DefinedIn::Settings);
        assert!(row.defined_in.read_only());
        assert_eq!(row.entries, ["c/cli"]);
        assert_eq!(pinned_guardian(&cfg, Some("b/user")), Some("c/cli".into()));

        let mut cfg = with_main(config(&[]));
        cfg.guardian.model = Some("c/project".into());
        cfg.sources
            .insert("guardian.model".to_string(), vec![Slot::ProjectLocal]);
        let row = guardian_row(&cfg, None);
        assert_eq!(row.defined_in, DefinedIn::Layer(Slot::ProjectLocal));
        assert!(row.defined_in.read_only());
        assert_eq!(row.entries, ["c/project"]);

        // The user file's value is what the session reads while no higher scope holds the key.
        let mut cfg = with_main(config(&[]));
        cfg.sources
            .insert("guardian.model".to_string(), vec![Slot::User]);
        assert_eq!(pinned_guardian(&cfg, Some("b/user")), Some("b/user".into()));
    }
}
