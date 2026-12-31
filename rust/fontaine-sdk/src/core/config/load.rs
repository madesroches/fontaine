use super::composition::{check_composition, check_composition_credentials, check_scanner};
use super::merged::{Email, Telemetry, Websearch};
use super::settings::{EmailProvider, EmailTls, OneOrMany, Settings, WebsearchBackend};
use super::validate::parse_settings_with_hint;
use super::{Column, Config, ConfigError, MainSource, Origin, ScopeEntry, Slot};
use crate::agents::registry::ModelSpec;
use crate::core::credentials;
use crate::core::permission_rules::parse_rule;
use crate::core::trust;
use crate::core::trust::LocalClassification;
use crate::core::trust::ProjectDemotion;
use crate::tools::tls::LoadedNetwork;
use crate::tools::tls::NetworkError;
use crate::tools::tls::NetworkSettings;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::path::PathBuf;

/// Looks up an environment variable by name; only the binary reads the real environment.
pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// Permission rules given on the command line (`--allowed-tools`, `--disallowed-tools`). They
/// load as the CLI scope's `permissions.allow` and `permissions.deny`.
#[derive(Clone, Copy, Debug, Default)]
pub struct CliRules<'a> {
    pub allow: &'a [String],
    pub deny: &'a [String],
    /// `--afk-temperature-ceiling`: loads as the CLI scope's `afk.temperature_ceiling`.
    pub afk_temperature_ceiling: Option<f64>,
}

pub struct LoadParams<'a> {
    pub launch_dir: &'a Path,
    pub config_dir: &'a Path,
    pub data_dir: &'a Path,
    pub settings_file: Option<&'a Path>,
    pub cli_rules: CliRules<'a>,
    pub env: EnvLookup<'a>,
    /// Whether `[email]`'s stored credential is resolved at load. The `fontaine email …`
    /// commands pass `false`: they must load `[network]` and the `[email]` shape while the very
    /// credential they write is missing or being replaced.
    pub email_credentials: bool,
}

pub const USER_FILE: &str = "config.toml";
pub const PROJECT_DIR: &str = ".fontaine";
pub const PROJECT_FILE: &str = "settings.toml";
pub const PROJECT_LOCAL_FILE: &str = "settings.local.toml";

struct Layer {
    slot: Slot,
    column: Column,
    path: PathBuf,
    settings: Option<Settings>,
    /// The layer's text as parsed, for provenance.
    table: Option<toml::Table>,
}

/// Every settings key path the table holds. Tables add a segment; arrays (including arrays of
/// tables) and scalars are leaves.
fn leaf_paths(table: &toml::Table) -> Vec<String> {
    fn walk(table: &toml::Table, prefix: &str, out: &mut Vec<String>) {
        for (key, value) in table {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            match value {
                toml::Value::Table(inner) => walk(inner, &path, out),
                _ => out.push(path),
            }
        }
    }
    let mut out = Vec::new();
    walk(table, "", &mut out);
    out
}

/// For each leaf path any layer holds, the slots of the layers that hold it, highest precedence
/// first. `layers` must already be in that order.
fn collect_sources<'a>(
    layers: impl IntoIterator<Item = (Slot, &'a toml::Table)>,
) -> BTreeMap<String, Vec<Slot>> {
    let mut sources: BTreeMap<String, Vec<Slot>> = BTreeMap::new();
    for (slot, table) in layers {
        for path in leaf_paths(table) {
            sources.entry(path).or_default().push(slot);
        }
    }
    sources
}

/// The workspace and the two project files in it.
struct ProjectFiles {
    workspace: PathBuf,
    project: PathBuf,
    local: PathBuf,
}

fn project_files(launch_dir: &Path) -> Result<ProjectFiles, ConfigError> {
    let workspace = std::fs::canonicalize(launch_dir).map_err(|source| ConfigError::Read {
        path: launch_dir.to_path_buf(),
        source,
    })?;
    let dir = workspace.join(PROJECT_DIR);
    Ok(ProjectFiles {
        project: dir.join(PROJECT_FILE),
        local: dir.join(PROJECT_LOCAL_FILE),
        workspace,
    })
}

/// The column an existing project-local file is validated against, and why it is the project
/// column when it is.
fn local_column(files: &ProjectFiles, data_dir: &Path) -> (Column, Option<ProjectDemotion>) {
    match trust::classify_project_local(&files.workspace, &files.local, data_dir) {
        LocalClassification::UserTrust => (Column::ProjectLocal, None),
        LocalClassification::Project(why) => (Column::Project, Some(why)),
    }
}

/// What one settings layer came to when read on its own.
#[derive(Debug)]
pub enum LayerOutcome {
    /// No file there.
    Absent,
    Loaded,
    /// The file is unreadable, malformed, or sets a key its scope may not.
    Failed(ConfigError),
    /// Not looked at, for the reason given.
    NotChecked(String),
}

#[derive(Debug)]
pub struct LayerDiagnosis {
    pub slot: Slot,
    pub column: Option<Column>,
    /// `None` for the managed slot, which has no file.
    pub path: Option<PathBuf>,
    /// Why a project-local file loads as project settings.
    pub demotion: Option<ProjectDemotion>,
    pub outcome: LayerOutcome,
}

impl LayerDiagnosis {
    /// The layers of a configuration that loaded, in the order [`diagnose`] reports them.
    pub fn from_scopes(config: &Config, data_dir: &Path) -> Vec<LayerDiagnosis> {
        let files = project_files(&config.workspace).ok();
        let mut out: Vec<LayerDiagnosis> = config
            .scopes
            .iter()
            .map(|entry| {
                let demotion = (entry.slot == Slot::ProjectLocal
                    && entry.column == Some(Column::Project)
                    && entry.loaded)
                    .then(|| {
                        let files = files.as_ref()?;
                        match trust::classify_project_local(
                            &files.workspace,
                            &files.local,
                            data_dir,
                        ) {
                            LocalClassification::Project(why) => Some(why),
                            LocalClassification::UserTrust => None,
                        }
                    })
                    .flatten();
                LayerDiagnosis {
                    slot: entry.slot,
                    column: entry.column,
                    path: entry.path.clone(),
                    demotion,
                    outcome: if entry.slot == Slot::Managed {
                        LayerOutcome::NotChecked("not supported".to_string())
                    } else if entry.loaded {
                        LayerOutcome::Loaded
                    } else {
                        LayerOutcome::Absent
                    },
                }
            })
            .collect();
        out.sort_by_key(|d| diagnosis_order(d.slot));
        out
    }
}

fn diagnosis_order(slot: Slot) -> u8 {
    match slot {
        Slot::Managed => 0,
        Slot::User => 1,
        Slot::Project => 2,
        Slot::ProjectLocal => 3,
        Slot::Local => 4,
        Slot::Cli => 5,
        Slot::Plugin => 6,
    }
}

fn diagnose_file(
    slot: Slot,
    column: Column,
    path: &Path,
    read: fn(&Path) -> io::Result<String>,
    demotion: Option<ProjectDemotion>,
    hint: Option<&str>,
) -> LayerDiagnosis {
    let outcome = match read_optional(path, read) {
        Ok(None) => LayerOutcome::Absent,
        Ok(Some(text)) => match parse_settings_with_hint(&text, path, column, hint) {
            Ok(_) => LayerOutcome::Loaded,
            Err(e) => LayerOutcome::Failed(e),
        },
        Err(e) => LayerOutcome::Failed(e),
    };
    LayerDiagnosis {
        slot,
        column: Some(column),
        path: Some(path.to_path_buf()),
        demotion,
        outcome,
    }
}

/// Reads every settings layer independently, so a bad layer does not hide the others. [`load`]
/// stops at the first failure; this reports each layer's own first failure, with the same
/// parser and scope rules. Checks that span layers are not repeated here.
pub fn diagnose(params: &LoadParams<'_>) -> Vec<LayerDiagnosis> {
    let user_path = params.config_dir.join(USER_FILE);
    let mut out = vec![
        LayerDiagnosis {
            slot: Slot::Managed,
            column: None,
            path: None,
            demotion: None,
            outcome: LayerOutcome::NotChecked("not supported".to_string()),
        },
        diagnose_file(
            Slot::User,
            Column::User,
            &user_path,
            crate::core::file_lock::read_shared,
            None,
            None,
        ),
    ];
    match project_files(params.launch_dir) {
        Ok(files) => {
            out.push(diagnose_file(
                Slot::Project,
                Column::Project,
                &files.project,
                |p| std::fs::read_to_string(p),
                None,
                None,
            ));
            let (column, demotion) = if files.local.is_file() {
                local_column(&files, params.data_dir)
            } else {
                (Column::ProjectLocal, None)
            };
            let hint = demotion
                .as_ref()
                .and_then(|why| demotion_hint(why, params.data_dir));
            out.push(diagnose_file(
                Slot::ProjectLocal,
                column,
                &files.local,
                |p| std::fs::read_to_string(p),
                demotion,
                hint.as_deref(),
            ));
            let json_path = crate::core::mcp_config::json_path(&files.workspace);
            match crate::core::mcp_config::check_json_file(&json_path) {
                Ok(false) => {}
                outcome => out.push(LayerDiagnosis {
                    slot: Slot::Project,
                    column: Some(Column::Project),
                    path: Some(json_path),
                    demotion: None,
                    outcome: match outcome {
                        Ok(_) => LayerOutcome::Loaded,
                        Err(e) => LayerOutcome::Failed(e),
                    },
                }),
            }
        }
        Err(_) => {
            for (slot, column) in [
                (Slot::Project, Column::Project),
                (Slot::ProjectLocal, Column::ProjectLocal),
            ] {
                out.push(LayerDiagnosis {
                    slot,
                    column: Some(column),
                    path: None,
                    demotion: None,
                    outcome: LayerOutcome::NotChecked(
                        "the workspace directory cannot be resolved".to_string(),
                    ),
                });
            }
        }
    }
    let local_path = params.config_dir.join(crate::core::mcp_config::LOCAL_FILE);
    match crate::core::mcp_config::check_local_file(&local_path) {
        Ok(false) => {}
        outcome => out.push(LayerDiagnosis {
            slot: Slot::Local,
            column: Some(Column::User),
            path: Some(local_path),
            demotion: None,
            outcome: match outcome {
                Ok(_) => LayerOutcome::Loaded,
                Err(e) => LayerOutcome::Failed(e),
            },
        }),
    }
    if let Some(path) = params.settings_file {
        let outcome = match std::fs::read_to_string(path) {
            Err(source) => LayerOutcome::Failed(ConfigError::Read {
                path: path.to_path_buf(),
                source,
            }),
            Ok(text) => match parse_settings_with_hint(&text, path, Column::Cli, None) {
                Ok(_) => LayerOutcome::Loaded,
                Err(e) => LayerOutcome::Failed(e),
            },
        };
        out.push(LayerDiagnosis {
            slot: Slot::Cli,
            column: Some(Column::Cli),
            path: Some(path.to_path_buf()),
            demotion: None,
            outcome,
        });
    }
    out
}

pub fn load(params: &LoadParams<'_>) -> Result<Config, ConfigError> {
    let (layers, read) = read_layers(params)?;
    let mut config = merge_layers(params, &layers, &read);
    post_merge_checks(&mut config, &layers, params, &read.user_path)?;
    Ok(config)
}

/// What the merge needs besides the layers themselves.
struct ReadLayers {
    workspace: PathBuf,
    user_path: PathBuf,
    flag_rules: bool,
}

/// Reads and parses every settings file, then folds the CLI flags into the CLI layer. Layers come in
/// precedence order; a failure here stops before any merge.
fn read_layers(params: &LoadParams<'_>) -> Result<([Layer; 4], ReadLayers), ConfigError> {
    let files = project_files(params.launch_dir)?;

    let user_path = params.config_dir.join(USER_FILE);
    let user = read_optional(&user_path, crate::core::file_lock::read_shared)?
        .map(|text| parse_settings_with_hint(&text, &user_path, Column::User, None))
        .transpose()?;

    let project = read_optional(&files.project, |p| std::fs::read_to_string(p))?
        .map(|text| parse_settings_with_hint(&text, &files.project, Column::Project, None))
        .transpose()?;

    let (local_column, local) = match read_optional(&files.local, |p| std::fs::read_to_string(p))? {
        None => (Column::ProjectLocal, None),
        Some(text) => {
            let (column, demotion) = local_column(&files, params.data_dir);
            let hint = demotion
                .as_ref()
                .and_then(|why| demotion_hint(why, params.data_dir));
            let settings = parse_settings_with_hint(&text, &files.local, column, hint.as_deref())?;
            (column, Some(settings))
        }
    };
    let ProjectFiles {
        workspace,
        project: project_path,
        local: local_path,
    } = files;

    let cli_path = params.settings_file;
    let cli = match cli_path {
        None => None,
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
                path: path.to_path_buf(),
                source,
            })?;
            Some(parse_settings_with_hint(&text, path, Column::Cli, None)?)
        }
    };
    let flag_rules = !params.cli_rules.allow.is_empty()
        || !params.cli_rules.deny.is_empty()
        || params.cli_rules.afk_temperature_ceiling.is_some();
    let cli = if flag_rules {
        fold_cli_flags(params, cli)?
    } else {
        cli
    };

    let (cli, cli_table): (Option<Settings>, Option<toml::Table>) = cli.unzip();
    let (local, local_table): (Option<Settings>, Option<toml::Table>) = local.unzip();
    let (project, project_table): (Option<Settings>, Option<toml::Table>) = project.unzip();
    let (user, user_table): (Option<Settings>, Option<toml::Table>) = user.unzip();
    let layers = [
        Layer {
            slot: Slot::Cli,
            column: Column::Cli,
            path: cli_path.map(Path::to_path_buf).unwrap_or_default(),
            settings: cli,
            table: cli_table,
        },
        Layer {
            slot: Slot::ProjectLocal,
            column: local_column,
            path: local_path,
            settings: local,
            table: local_table,
        },
        Layer {
            slot: Slot::Project,
            column: Column::Project,
            path: project_path,
            settings: project,
            table: project_table,
        },
        Layer {
            slot: Slot::User,
            column: Column::User,
            path: user_path.clone(),
            settings: user,
            table: user_table,
        },
    ];

    Ok((
        layers,
        ReadLayers {
            workspace,
            user_path,
            flag_rules,
        },
    ))
}

/// Folds `--allowed-tools`, `--disallowed-tools` and `--afk-temperature-ceiling` into the CLI layer,
/// as if `--settings` held them, so provenance and precedence treat them like file content.
fn fold_cli_flags(
    params: &LoadParams<'_>,
    cli: Option<(Settings, toml::Table)>,
) -> Result<Option<(Settings, toml::Table)>, ConfigError> {
    let (mut settings, mut table) = cli.unwrap_or_default();
    let permissions = settings.permissions.get_or_insert_with(Default::default);
    for (flag, key, from, into) in [
        (
            "--allowed-tools",
            "allow",
            params.cli_rules.allow,
            &mut permissions.allow,
        ),
        (
            "--disallowed-tools",
            "deny",
            params.cli_rules.deny,
            &mut permissions.deny,
        ),
    ] {
        for text in from {
            parse_rule(text).map_err(|e| {
                ConfigError::usage(format!("{flag}: {}", crate::tools::error_chain::chain(&e)))
            })?;
            into.get_or_insert_with(Vec::new).push(text.clone());
            table
                .entry("permissions")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                .as_table_mut()
                .expect("a CLI settings file's `permissions` already parsed as a table")
                .entry(key)
                .or_insert_with(|| toml::Value::Array(Vec::new()))
                .as_array_mut()
                .expect("a CLI settings file's rule list already parsed as an array")
                .push(toml::Value::String(text.clone()));
        }
    }
    if let Some(ceiling) = params.cli_rules.afk_temperature_ceiling {
        if !(ceiling.is_finite() && ceiling > 0.0) {
            return Err(ConfigError::usage(
                "--afk-temperature-ceiling: must be a finite number above zero",
            ));
        }
        settings
            .afk
            .get_or_insert_with(Default::default)
            .temperature_ceiling = Some(ceiling);
        table
            .entry("afk")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .expect("a CLI settings file's `afk` already parsed as a table")
            .insert("temperature_ceiling".into(), toml::Value::Float(ceiling));
    }
    Ok(Some((settings, table)))
}

fn merge_layers(params: &LoadParams<'_>, layers: &[Layer; 4], read: &ReadLayers) -> Config {
    let workspace = &read.workspace;
    let flag_rules = read.flag_rules;
    let cli_path = params.settings_file;
    let mut config = Config::defaults(workspace.clone());
    config.scopes.push(ScopeEntry {
        slot: Slot::Managed,
        column: None,
        path: None,
        loaded: false,
    });
    let local_path = params.config_dir.join(crate::core::mcp_config::LOCAL_FILE);
    let local_servers = crate::core::mcp_config::read_local(&local_path, workspace);
    let json_path = crate::core::mcp_config::json_path(workspace);
    let json_servers = crate::core::mcp_config::read_project_json(&json_path);
    config
        .warnings
        .extend(local_servers.warnings.iter().cloned());
    config
        .warnings
        .extend(json_servers.warnings.iter().cloned());

    for layer in layers {
        let flags_only = layer.slot == Slot::Cli && cli_path.is_none();
        if flags_only && !flag_rules {
            continue;
        }
        if layer.slot == Slot::ProjectLocal && local_servers.file_present {
            config.scopes.push(ScopeEntry {
                slot: Slot::Local,
                column: Some(Column::User),
                path: Some(local_path.clone()),
                loaded: local_servers.loaded,
            });
        }
        config.scopes.push(ScopeEntry {
            slot: layer.slot,
            column: Some(layer.column),
            path: (!flags_only).then(|| layer.path.clone()),
            loaded: layer.settings.is_some(),
        });
        if layer.slot == Slot::Project && json_servers.file_present {
            config.scopes.push(ScopeEntry {
                slot: Slot::Project,
                column: Some(Column::Project),
                path: Some(json_path.clone()),
                loaded: json_servers.loaded,
            });
        }
    }

    // Name collisions resolve by position: user, then `.mcp.json`, then the project's settings,
    // then the project-local file, then `mcp-local.toml`, then `--settings`.
    let toml_project_servers: Vec<String> = layers
        .iter()
        .find(|l| l.slot == Slot::Project)
        .and_then(|l| l.settings.as_ref())
        .and_then(|s| s.mcp.as_ref())
        .and_then(|m| m.servers.as_ref())
        .map(|servers| servers.keys().cloned().collect())
        .unwrap_or_default();
    for layer in layers.iter().rev() {
        if layer.slot == Slot::Cli {
            for (name, server) in &local_servers.servers {
                config.mcp_servers.insert(name.clone(), server.clone());
                config.mcp_origins.insert(
                    name.clone(),
                    Origin {
                        slot: Slot::Local,
                        user_trust: true,
                    },
                );
            }
        }
        if layer.slot == Slot::Project {
            for (name, server) in &json_servers.servers {
                if toml_project_servers.contains(name) {
                    config.warnings.push(format!(
                        "MCP server `{name}` is defined in both .mcp.json and .fontaine/settings.toml; the settings.toml definition is used"
                    ));
                }
                config.mcp_servers.insert(name.clone(), server.clone());
                config.mcp_origins.insert(
                    name.clone(),
                    Origin {
                        slot: Slot::Project,
                        user_trust: false,
                    },
                );
            }
        }
        if let Some(settings) = &layer.settings {
            config.apply(settings, layer.slot, layer.column);
        }
    }
    config.sources = collect_sources(
        layers
            .iter()
            .filter_map(|l| l.table.as_ref().map(|t| (l.slot, t))),
    );
    config
}

fn post_merge_checks(
    config: &mut Config,
    layers: &[Layer; 4],
    params: &LoadParams<'_>,
    user_path: &Path,
) -> Result<(), ConfigError> {
    config.main_source = main_source(config, layers)?;
    check_network(config)?;
    check_scanner(&config.guardian, user_path)?;
    check_composition(config, user_path, params.config_dir)?;
    check_statusline(config, user_path)?;
    check_roles(config)?;
    check_composition_credentials(config, user_path, params)?;
    resolve_telemetry(&config.telemetry, params)?;
    check_websearch(&config.websearch)?;
    config.websearch_config(params.env, params.data_dir)?;
    check_email(&config.email, &config.network, params.env)?;
    if params.email_credentials {
        config.email_config(params.data_dir)?;
    }
    Ok(())
}

/// The role rules a load enforces: every role resolves, and an `[agents.types.*] model` naming a
/// role or a list resolves too. The roles editor runs the same rules before it saves.
pub fn check_roles(config: &Config) -> Result<crate::core::model_roles::Roles, ConfigError> {
    let roles = crate::core::model_roles::Roles::from_config(config)?;
    for (name, ty) in &config.agents.types {
        if let Some(model) = &ty.model
            && let Ok(spec @ (ModelSpec::Named(_) | ModelSpec::List(_))) =
                ModelSpec::from_entries(model.entries())
        {
            roles.entries_of(&spec).map_err(|why| {
                ConfigError::model(format!("[agents.types.{name}] `model`: {why}"))
            })?;
        }
    }
    Ok(roles)
}

/// Whether `[model] model` or `[models.roles] main` names the main models. Both are the one
/// scalar, so a layer setting both is refused and across layers the higher precedence wins.
fn main_source(config: &Config, layers: &[Layer]) -> Result<MainSource, ConfigError> {
    let slots = |key: &str| {
        config
            .sources
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let (model, role) = (slots("model.model"), slots("models.roles.main"));
    if let Some(slot) = model.iter().find(|slot| role.contains(slot)) {
        let path = layers
            .iter()
            .find(|layer| layer.slot == *slot)
            .map(|layer| layer.path.clone())
            .unwrap_or_default();
        return Err(ConfigError::invalid(
            &path,
            "model.model",
            "set together with `models.roles.main` in the same file; `[model] model` is shorthand \
             for the `main` role, so set one",
        ));
    }
    let model_wins = match (model.first(), role.first()) {
        (None, None) => return Ok(MainSource::Unset),
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (Some(m), Some(r)) => {
            crate::core::config_catalog::rank(*m) < crate::core::config_catalog::rank(*r)
        }
    };
    Ok(match (&config.model, model_wins) {
        (_, false) => MainSource::Role,
        (Some(OneOrMany::Many(_)), true) => MainSource::ModelKeyList,
        (_, true) => MainSource::ModelKeyString,
    })
}

/// Loads the network settings of `[network]` and of every account that overrides them, so a bad
/// file or an inconsistent combination stops startup instead of the first request.
fn check_network(config: &Config) -> Result<(), ConfigError> {
    let overriding = config
        .accounts
        .iter()
        .filter(|(_, a)| a.network() != NetworkSettings::default())
        .map(|(name, _)| (format!("accounts.{name}"), Some(name.as_str())));
    for (key, account) in std::iter::once(("network".to_string(), None)).chain(overriding) {
        config
            .loaded_network(account)
            .map_err(|source| ConfigError::Network { key, source })?;
    }
    Ok(())
}

impl Config {
    /// The network settings for one account: `[network]` with the account's own keys laid over
    /// it. An account not in config (or `None`) gets `[network]` alone.
    pub fn network_for(&self, account: Option<&str>) -> NetworkSettings {
        match account.and_then(|name| self.accounts.get(name)) {
            Some(account) => self.network.overlaid_by(&account.network()),
            None => self.network.clone(),
        }
    }

    pub fn loaded_network(&self, account: Option<&str>) -> Result<LoadedNetwork, NetworkError> {
        self.network_for(account).load()
    }
}

/// The status line script comes only from the user file, so that is where one that does not
/// compile is reported: a configured script that cannot be built stops startup rather than
/// leaving the bar to the default. It only compiles and checks the entry point; a runtime error
/// is the bar's to handle.
pub fn check_statusline(config: &Config, user_path: &Path) -> Result<(), ConfigError> {
    let Some(script) = &config.statusline.script else {
        return Ok(());
    };
    crate::core::statusline::StatuslineProgram::compile(script)
        .map(|_| ())
        .map_err(|e| ConfigError::invalid(user_path, "statusline.script", e.to_string()))
}

fn resolve_telemetry(t: &Telemetry, params: &LoadParams<'_>) -> Result<(), ConfigError> {
    if !t.enabled {
        return Ok(());
    }
    let fail = |message: &str| {
        Err(ConfigError::Telemetry {
            message: message.to_string(),
        })
    };
    if t.endpoint.as_deref().is_none_or(str::is_empty) {
        return fail("`enabled = true` requires `endpoint`");
    }
    match &t.api_key_env {
        Some(var) => {
            let set = (params.env)(var).is_some_and(|v| !v.is_empty());
            if !set {
                return fail(&format!(
                    "`enabled = true` requires an ingestion key, but `api_key_env` names {var}, which is unset or empty"
                ));
            }
        }
        None => {
            let stored = credentials::Credentials::load(params.data_dir)?;
            if stored.telemetry().is_none() {
                return fail(&format!(
                    "`enabled = true` requires an ingestion key: set `api_key_env` or store one in {}",
                    credentials::credentials_path(params.data_dir).display()
                ));
            }
        }
    }
    Ok(())
}

/// The cross-key rules of `[websearch]`, checked on the merged section since its keys may come
/// from different files. It is user-or-CLI only, so no file path is named.
fn check_websearch(w: &Websearch) -> Result<(), ConfigError> {
    let fail = |message: &str| {
        Err(ConfigError::Websearch {
            message: message.to_string(),
        })
    };
    match w.backend {
        None | Some(WebsearchBackend::Off) => {
            if w.base_url.is_some() || w.command.is_some() || w.api_key_env.is_some() {
                return fail(
                    "`base_url`, `command` and `api_key_env` need `backend = \"tavily\"` or `\"searxng\"`",
                );
            }
        }
        Some(WebsearchBackend::Tavily) => {
            if w.base_url.is_some() {
                return fail("`base_url` is only for `backend = \"searxng\"`");
            }
            if w.command.is_some() {
                return fail("`command` is only for `backend = \"searxng\"`");
            }
        }
        Some(WebsearchBackend::Searxng) => {
            if w.base_url.is_none() {
                return fail("`backend = \"searxng\"` requires `base_url`");
            }
            if w.api_key_env.is_some() {
                return fail("`api_key_env` is only for `backend = \"tavily\"`");
            }
        }
    }
    if w.startup_timeout_secs.is_some() && w.command.is_none() {
        return fail("`startup_timeout_secs` needs `command`");
    }
    Ok(())
}

/// The key a `tavily` backend uses: the variable `api_key_env` names, else the stored
/// credential. Config loading and tool construction both resolve through here, so they cannot
/// disagree.
fn websearch_key(
    w: &Websearch,
    env: EnvLookup<'_>,
    data_dir: &Path,
) -> Result<crate::tools::websearch::ApiKey, ConfigError> {
    let fail = |message: String| Err(ConfigError::Websearch { message });
    let key = match &w.api_key_env {
        Some(var) => match env(var).and_then(|v| v.into_string().ok()) {
            Some(key) if !key.is_empty() => key,
            _ => {
                return fail(format!(
                    "`backend = \"tavily\"` requires an API key, but `api_key_env` names {var}, which is unset or empty"
                ));
            }
        },
        None => {
            let stored = credentials::Credentials::load(data_dir)?;
            match stored.websearch() {
                Some(key) => key.to_string(),
                None => {
                    return fail(format!(
                        "`backend = \"tavily\"` requires an API key: set `api_key_env` or store one under [websearch] in {}",
                        credentials::credentials_path(data_dir).display()
                    ));
                }
            }
        }
    };
    Ok(crate::tools::websearch::ApiKey::new(key))
}

impl Config {
    /// The client-side search tool's settings; `None` when search is switched off, or no backend
    /// is configured and no container runtime is installed. Starting the default container is announced
    /// only through [`Config::websearch_config_with_notice`].
    pub fn websearch_config(
        &self,
        env: EnvLookup<'_>,
        data_dir: &Path,
    ) -> Result<Option<crate::tools::websearch::WebsearchConfig>, ConfigError> {
        self.websearch_config_with_notice(
            env,
            data_dir,
            std::sync::Arc::new(|_| {}),
            std::sync::Arc::new(|_| {}),
        )
    }

    /// [`Config::websearch_config`], with `notice` told when the default container is started
    /// and `warn` told when a leftover or unhealthy container cannot be removed.
    pub fn websearch_config_with_notice(
        &self,
        env: EnvLookup<'_>,
        data_dir: &Path,
        notice: std::sync::Arc<dyn Fn(&str) + Send + Sync>,
        warn: std::sync::Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Option<crate::tools::websearch::WebsearchConfig>, ConfigError> {
        use crate::tools::websearch::{BackendConfig, Launch, WebsearchConfig};
        let w = &self.websearch;
        let backend = match w.backend {
            Some(WebsearchBackend::Off) => return Ok(None),
            None => {
                let Some(runtime) = self.default_search_runtime(env) else {
                    return Ok(None);
                };
                BackendConfig::Managed(crate::core::managed_search::managed(
                    runtime,
                    data_dir.to_path_buf(),
                    crate::tools::child_env::container_runtime_env(env),
                    notice,
                    warn,
                ))
            }
            Some(WebsearchBackend::Tavily) => {
                BackendConfig::tavily(websearch_key(w, env, data_dir)?)
            }
            Some(WebsearchBackend::Searxng) => BackendConfig::Searxng {
                base_url: url::Url::parse(
                    w.base_url
                        .as_deref()
                        .expect("a searxng backend without base_url is rejected at load"),
                )
                .expect("base_url is validated as a URL at load"),
                launch: w.command.as_ref().map(|argv| Launch {
                    argv: argv.clone(),
                    startup_timeout: w.startup_timeout_secs.map_or(
                        crate::tools::websearch::DEFAULT_STARTUP_TIMEOUT,
                        std::time::Duration::from_secs,
                    ),
                    env: crate::tools::child_env::base_env(env),
                }),
            },
        };
        let mut config = WebsearchConfig::new(backend);
        config.max_results = w.max_results as usize;
        config.timeout = std::time::Duration::from_secs(w.timeout_secs);
        Ok(Some(config))
    }

    /// The container runtime the default search backend would use: only when no `backend` is set.
    pub fn default_search_runtime(&self, env: EnvLookup<'_>) -> Option<std::path::PathBuf> {
        if self.websearch.backend.is_some() {
            return None;
        }
        crate::core::managed_search::find_runtime(env("PATH").as_deref())
    }
}

/// The proxies SMTP refuses, in the environment: the Gmail path honors them through
/// `build_client`, so an SMTP path that ignored them would send direct while the rest of the
/// session is proxied.
const PROXY_ENV: &[&str] = &[
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// The cross-key rules of `[email]`, checked on the merged section since its keys may come from
/// different files. It is user-or-CLI only, so no file path is named.
fn check_email(
    email: &Email,
    network: &NetworkSettings,
    env: EnvLookup<'_>,
) -> Result<(), ConfigError> {
    if !email.present {
        return Ok(());
    }
    let fail = |message: String| Err(ConfigError::Email { message });
    let provider = match email.provider() {
        Some(provider) => provider,
        None => {
            return fail(
                "`provider` is required: `\"smtp\"` with `host` for a relay, or `\"gmail\"` \
                 with no `host`"
                    .to_string(),
            );
        }
    };
    match &email.from {
        Some(from) if !from.trim().is_empty() => {
            if let Err(why) = crate::tools::email::mime::parse_mailbox(from) {
                return fail(format!("`from` `{from}` {why}"));
            }
        }
        _ => return fail("`from` is required: the mailbox mail is sent from".to_string()),
    }
    match provider {
        EmailProvider::Gmail => {
            for (key, set) in [
                ("host", email.host.is_some()),
                ("port", email.port.is_some()),
                ("tls", email.tls.is_some()),
                ("username", email.username.is_some()),
            ] {
                if set {
                    return fail(format!("`{key}` is only for `provider = \"smtp\"`"));
                }
            }
        }
        EmailProvider::Smtp => {
            if email.host.is_none() {
                return fail("`provider = \"smtp\"` requires `host`".to_string());
            }
            if email.tls() == EmailTls::Plaintext && email.username.is_some() {
                return fail(
                    "`tls = \"plaintext\"` cannot be combined with `username`: an SMTP AUTH \
                     exchange would carry the password in clear"
                        .to_string(),
                );
            }
            check_email_network(email, network, env)?;
        }
    }
    Ok(())
}

/// The `[network]` settings and environment variables an SMTP path refuses rather than ignoring:
/// going direct when the user configured a proxy would silently escape their network policy.
fn check_email_network(
    email: &Email,
    network: &NetworkSettings,
    env: EnvLookup<'_>,
) -> Result<(), ConfigError> {
    if email.provider() != Some(EmailProvider::Smtp) {
        return Ok(());
    }
    let proxy = "proxy settings do not apply to SMTP; unset them or use `provider = \"gmail\"`";
    if network.https_proxy.is_some() || network.http_proxy.is_some() {
        return Err(ConfigError::Email {
            message: format!("[network]: {proxy}"),
        });
    }
    for name in PROXY_ENV {
        if (*env)(name).is_some_and(|value| !value.is_empty()) {
            return Err(ConfigError::Email {
                message: format!("{name} is set: {proxy}"),
            });
        }
    }
    if network.client_cert.is_some() || network.client_key.is_some() {
        return Err(ConfigError::Email {
            message: "client certificates do not apply to SMTP; unset `client_cert` and \
                      `client_key`, or use `provider = \"gmail\"`"
                .to_string(),
        });
    }
    Ok(())
}

impl Config {
    /// The `send_email` tool's settings; `None` when no `[email]` table is present. Resolves the
    /// stored credential, so a missing one is exit 2 at startup rather than at first use.
    pub fn email_config(
        &self,
        data_dir: &Path,
    ) -> Result<Option<crate::tools::email::EmailConfig>, ConfigError> {
        self.email_config_with_warn(data_dir, std::sync::Arc::new(|_| {}))
    }

    /// [`Config::email_config`], with `warn` told when the Gmail sign-in is rejected at first
    /// use, so the person sees it even if the model ignores the tool result.
    pub fn email_config_with_warn(
        &self,
        data_dir: &Path,
        warn: std::sync::Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Option<crate::tools::email::EmailConfig>, ConfigError> {
        use crate::tools::email::mime::parse_mailbox;
        use crate::tools::email::smtp::{SmtpSettings, SmtpTls};
        use crate::tools::email::{EmailConfig, Provider, Secret};
        let e = &self.email;
        if !e.present {
            return Ok(None);
        }
        let fail = |message: String| Err(ConfigError::Email { message });
        let from = parse_mailbox(e.from.as_deref().unwrap_or_default()).map_err(|why| {
            ConfigError::Email {
                message: format!("`from` {why}"),
            }
        })?;
        let network = self
            .loaded_network(None)
            .map_err(|source| ConfigError::Network {
                key: "network".to_string(),
                source,
            })?;
        let timeout = std::time::Duration::from_secs(e.timeout_secs());
        let provider = match e.provider() {
            Some(EmailProvider::Gmail) => {
                let stored = credentials::Credentials::load(data_dir)?;
                let Some(tokens) = stored.email_oauth() else {
                    return fail(
                        "`provider = \"gmail\"` needs a Gmail sign-in: run `fontaine email login gmail`"
                            .to_string(),
                    );
                };
                let client_pair = [
                    crate::core::email_auth::CLIENT_ID_KEY,
                    crate::core::email_auth::CLIENT_SECRET_KEY,
                ]
                .iter()
                .all(|key| tokens.extra.get(*key).is_some_and(|v| !v.is_empty()));
                if tokens.access.is_empty()
                    || tokens.refresh.is_empty()
                    || tokens.expires_at == 0
                    || !client_pair
                {
                    return fail(
                        "the stored Gmail sign-in is incomplete; run `fontaine email login gmail`"
                            .to_string(),
                    );
                }
                let token = crate::core::email_auth::EmailTokenSource::shared(
                    data_dir,
                    tokens,
                    &network,
                    crate::core::email_auth::GmailEndpoints::default()
                        .token
                        .as_str(),
                )
                .map_err(|message| ConfigError::Email { message })?;
                Provider::Gmail {
                    endpoint: url::Url::parse(crate::core::email_auth::GMAIL_SEND_ENDPOINT)
                        .expect("the Gmail send endpoint is a valid URL"),
                    token,
                }
            }
            Some(EmailProvider::Smtp) => {
                let password = match &e.username {
                    None => None,
                    Some(_) => {
                        let stored = credentials::Credentials::load(data_dir)?;
                        match stored.email_password() {
                            Some(password) => Some(Secret::new(password)),
                            None => {
                                return fail(
                                    "`username` needs an SMTP password: run `fontaine email \
                                     password`"
                                        .to_string(),
                                );
                            }
                        }
                    }
                };
                let trust =
                    network
                        .smtp_client_config()
                        .map_err(|source| ConfigError::Network {
                            key: "network".to_string(),
                            source,
                        })?;
                Provider::Smtp(SmtpSettings {
                    host: e.host.clone().unwrap_or_default(),
                    port: e.port(),
                    tls: match e.tls() {
                        EmailTls::Implicit => SmtpTls::Implicit,
                        EmailTls::Starttls => SmtpTls::Starttls,
                        EmailTls::Plaintext => SmtpTls::Plaintext,
                    },
                    username: e.username.clone(),
                    password,
                    trust,
                })
            }
            None => {
                return fail(
                    "`provider` is required: `\"smtp\"` with `host` for a relay, or \
                     `\"gmail\"` with no `host`"
                        .to_string(),
                );
            }
        };
        Ok(Some(EmailConfig::new(
            provider,
            from,
            timeout,
            std::sync::Arc::new(network),
            warn,
        )))
    }
}

fn demotion_hint(why: &ProjectDemotion, data_dir: &Path) -> Option<String> {
    match why {
        ProjectDemotion::UntrustedRoot(root) => Some(format!(
            "the workspace root {} is not trusted, so this file loads as project settings; \
             to trust it, add this entry to {}:\n\n[[trusted]]\nroot = {}",
            root.display(),
            trust::trust_path(data_dir).display(),
            trust::toml_literal(&root.to_string_lossy()),
        )),
        ProjectDemotion::UnreadableTrustStore => Some(format!(
            "{} is unreadable or malformed, so no workspace is trusted and this file loads as \
             project settings; fix or remove it, then trust the workspace again",
            trust::trust_path(data_dir).display(),
        )),
        _ => None,
    }
}

fn read_optional(
    path: &Path,
    read: fn(&Path) -> io::Result<String>,
) -> Result<Option<String>, ConfigError> {
    match read(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}
