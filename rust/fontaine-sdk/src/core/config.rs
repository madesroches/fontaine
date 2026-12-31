use crate::core::effort::Effort;
use crate::tools::tls::NetworkError;
use crate::tools::tls::NetworkSettings;
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;
use std::path::PathBuf;

mod composition;
mod load;
mod merged;
mod settings;
mod validate;

pub(crate) use self::composition::screen_key;
pub use self::composition::{
    CompositionRead, ConfigSpecError, DEFAULT_HF_TOKEN_ENV, DEFAULT_SCREEN_TIMEOUT_MS, Guardian,
    GuardianComposition, backend_of, check_composition, systemone_endpoint,
};
pub use self::load::{
    CliRules, EnvLookup, LayerDiagnosis, LayerOutcome, LoadParams, PROJECT_DIR, PROJECT_FILE,
    PROJECT_LOCAL_FILE, USER_FILE, check_roles, check_statusline, diagnose, load,
};
pub use self::merged::{
    Afk, Agents, AutoMode, Checkpoints, Context, DEFAULT_CHECKPOINT_FILE_BYTES,
    DEFAULT_CHECKPOINT_SESSION_BYTES, DEFAULT_EMAIL_TIMEOUT_SECS, DEFAULT_GOAL_MAX_TURNS,
    DEFAULT_MAX_USAGE_WAIT_SECS, Email, Feedback, Goal, Headless, Hooks, MAX_EMAIL_TIMEOUT_SECS,
    MAX_USAGE_WAIT_SECS, Mcp, Memory, Permissions, Plugins, Remote, Retry, Schedule, Shell,
    Statusline, Telemetry, Tui, Updates, Websearch,
};
pub use self::settings::{
    Account, AccountKind, AfkSection, AgentMode, AgentType, AgentsSection, AnthropicAuth,
    AutoModeSection, CacheTtl, CheckpointsSection, CompositionReadSection, ContextEditing,
    ContextSection, DEFAULT_OLLAMA_CONTEXT_TOKENS, DraftsMode, EditorMode, EmailProvider,
    EmailSection, EmailTls, EnvValue, FeedbackSection, GoalSection, GuardianCompositionSection,
    GuardianProfile, GuardianSection, HandlerKind, HeadlessSection, Hook, HookEvent, HooksSection,
    LSP_MAX_RESTARTS, LSP_REQUEST_TIMEOUT_MS, LSP_SHUTDOWN_TIMEOUT_MS, LSP_STARTUP_TIMEOUT_MS,
    LspSection, LspServer, LspTable, MatcherKind, McpSection, McpServer, MemorySection,
    ModelSection, ModelsSection, NativeSearch, NetworkSection, NotifyMethod, OnUsageLimit,
    OneOrMany, PermissionsSection, PluginsSection, ProjectScope, QuotaKind, RemoteRelay,
    RemoteSection, RetrySection, STOP_FAILURE_KINDS, Scanner, ScheduleSection, Settings,
    ShellPreclassifierSection, ShellSection, StatuslineSection, TelemetryBackend, TelemetrySection,
    ThemeName, ToolSearch, TuiSection, UpdatesSection, WebsearchBackend, WebsearchSection, Wire,
};
#[cfg(test)]
use self::validate::case_colliding_env_name;
pub use self::validate::{WEBSEARCH_MAX_RESULTS_LIMIT, parse_settings, validate_settings};
pub(crate) use self::validate::{
    bare_toml_message, check_account, check_handler_fields, check_mcp_server,
};

/// Every config problem maps to process exit code 2.
pub const CONFIG_EXIT_CODE: u8 = 2;

#[derive(Debug)]
pub enum ConfigError {
    Read {
        path: PathBuf,
        source: io::Error,
    },
    Write {
        path: PathBuf,
        source: io::Error,
    },
    /// Not TOML, or TOML that does not match the schema (including unknown keys and sections).
    Parse {
        path: PathBuf,
        message: String,
    },
    /// A key the file's scope may not set.
    Scope {
        path: PathBuf,
        column: Column,
        key: String,
        reason: String,
        hint: Option<String>,
    },
    /// A credentials file that does not match the schema. Carries no source text: toml quotes
    /// the offending line, which here would be the key.
    Credentials {
        path: PathBuf,
        /// `None` for structural failures, which have no single source position.
        position: Option<(usize, usize)>,
        message: String,
    },
    /// A value that parses but is not acceptable.
    Invalid {
        path: PathBuf,
        key: String,
        message: String,
    },
    /// A config or data directory with no platform default and no override.
    Dir {
        what: &'static str,
        var: &'static str,
    },
    /// `[telemetry] enabled = true` without an endpoint or an ingestion key.
    Telemetry {
        message: String,
    },
    /// A `[websearch]` section that is inconsistent or cannot be resolved (a missing key).
    Websearch {
        message: String,
    },
    /// An `[email]` section that is inconsistent or cannot be resolved (a missing credential).
    Email {
        message: String,
    },
    /// A `[network]` or per-account network setting that cannot be loaded.
    Network {
        key: String,
        source: NetworkError,
    },
    /// A model reference or account that cannot be resolved: unknown account or model, no
    /// main model, a missing credential.
    Model {
        message: String,
    },
    /// A command line or input that cannot be acted on.
    Usage {
        message: String,
    },
}

impl ConfigError {
    pub fn exit_code(&self) -> u8 {
        CONFIG_EXIT_CODE
    }

    pub fn model(message: impl Into<String>) -> Self {
        ConfigError::Model {
            message: message.into(),
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        ConfigError::Usage {
            message: message.into(),
        }
    }

    pub(crate) fn invalid(path: &Path, key: impl Into<String>, message: impl Into<String>) -> Self {
        ConfigError::Invalid {
            path: path.to_path_buf(),
            key: key.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Read { path, source } => {
                write!(f, "cannot read {}: {source}", path.display())
            }
            ConfigError::Write { path, source } => {
                write!(f, "cannot write {}: {source}", path.display())
            }
            ConfigError::Parse { path, message } => {
                write!(f, "invalid settings in {}: {message}", path.display())
            }
            ConfigError::Credentials {
                path,
                position,
                message,
            } => match position {
                Some((line, column)) => write!(
                    f,
                    "invalid credentials file {}:{line}:{column}: {message}",
                    path.display()
                ),
                None => write!(f, "invalid credentials file {}: {message}", path.display()),
            },
            ConfigError::Scope {
                path,
                column,
                key,
                reason,
                hint,
            } => {
                write!(
                    f,
                    "{}: `{key}` cannot be set from {} scope: {reason}",
                    path.display(),
                    column.label()
                )?;
                if let Some(hint) = hint {
                    write!(f, "\n{hint}")?;
                }
                Ok(())
            }
            ConfigError::Invalid { path, key, message } => {
                write!(f, "{}: `{key}`: {message}", path.display())
            }
            ConfigError::Dir { what, var } => write!(
                f,
                "cannot determine the {what} directory; set {var} to a directory"
            ),
            ConfigError::Telemetry { message } => write!(f, "invalid [telemetry]: {message}"),
            ConfigError::Websearch { message } => write!(f, "invalid [websearch]: {message}"),
            ConfigError::Email { message } => write!(f, "invalid [email]: {message}"),
            ConfigError::Network { key, source } => write!(
                f,
                "invalid network settings in `{key}`: {}",
                crate::tools::error_chain::chain(source)
            ),
            ConfigError::Model { message } | ConfigError::Usage { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Read { source, .. } | ConfigError::Write { source, .. } => Some(source),
            ConfigError::Network { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The per-key scope table column a settings file is validated against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    /// The user file: may set every key.
    User,
    /// `--settings` overlay.
    Cli,
    /// An untracked `settings.local.toml` in a trusted root.
    ProjectLocal,
    /// Shared project settings, and any project-local file that did not earn user trust.
    Project,
}

impl Column {
    pub fn label(self) -> &'static str {
        match self {
            Column::User => "user",
            Column::Cli => "CLI",
            Column::ProjectLocal => "project-local",
            Column::Project => "project",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
pub enum PermissionMode {
    #[serde(rename = "manual")]
    Manual,
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    #[serde(rename = "dontAsk")]
    DontAsk,
    #[serde(rename = "auto")]
    Auto,
    /// `auto` with nobody to ask.
    #[serde(rename = "afk")]
    Afk,
}

impl PermissionMode {
    /// The name the mode has in settings, on the command line and in every event.
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionMode::Manual => "manual",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::DontAsk => "dontAsk",
            PermissionMode::Auto => "auto",
            PermissionMode::Afk => "afk",
        }
    }

    /// The mode whose rules decide what runs. AFK decides as `auto` does; what it changes is that
    /// nobody is asked.
    pub fn rules(self) -> PermissionMode {
        match self {
            PermissionMode::Afk => PermissionMode::Auto,
            mode => mode,
        }
    }
}

/// Where a hook or an MCP server came from, which decides whether it needs workspace trust and
/// whether its `allow` counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub slot: Slot,
    /// The scope the file was validated against grants user trust: the user file, `--settings`
    /// and an untracked `settings.local.toml` of a trusted root.
    pub user_trust: bool,
}

impl Origin {
    /// Defined by the repository, so it starts only after workspace trust.
    pub fn is_project(self) -> bool {
        matches!(self.slot, Slot::Project | Slot::ProjectLocal)
    }
}

impl Default for Origin {
    fn default() -> Self {
        Origin {
            slot: Slot::User,
            user_trust: true,
        }
    }
}

/// Where a layer sits in the precedence order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Managed,
    Cli,
    /// `mcp-local.toml` in the user's config directory: servers private to one workspace.
    Local,
    ProjectLocal,
    Project,
    User,
    /// A plugin: installed by the user, but its content is third-party and tighten-only.
    Plugin,
}

impl Slot {
    pub fn label(self) -> &'static str {
        match self {
            Slot::Managed => "managed",
            Slot::Cli => "cli",
            Slot::Local => "local",
            Slot::ProjectLocal => "project-local",
            Slot::Project => "project",
            Slot::User => "user",
            Slot::Plugin => "plugin",
        }
    }
}

/// One entry of the resolved scope stack, highest precedence first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeEntry {
    pub slot: Slot,
    /// The column the layer was validated against; `None` for the reserved managed slot.
    pub column: Option<Column>,
    pub path: Option<PathBuf>,
    /// Whether a file was found and applied.
    pub loaded: bool,
}

impl fmt::Display for ScopeEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.slot.label())?;
        if let Some(column) = self.column {
            write!(f, "[{}]", column.label())?;
        }
        match (&self.path, self.loaded) {
            (Some(path), true) => write!(f, "={}", path.display()),
            (Some(path), false) => write!(f, "={} (absent)", path.display()),
            (None, _) => Ok(()),
        }
    }
}

/// Where the session's main model list comes from, once the layers are merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainSource {
    /// Neither `[model] model` nor `[models.roles] main` is set.
    Unset,
    /// `[model] model` as one string.
    ModelKeyString,
    /// `[model] model` as a list.
    ModelKeyList,
    /// `[models.roles] main`.
    Role,
}

/// The merged, validated configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub workspace: PathBuf,
    pub scopes: Vec<ScopeEntry>,
    /// For each settings key a layer set, the layers that set it, highest precedence first.
    /// Tables add a segment; arrays (including arrays of tables such as `hooks.pre_tool_use`) and
    /// scalars are leaves, so `accounts.work.kind` and `env.HTTPS_PROXY` are leaves. A key no
    /// layer set is absent and comes from the built-in default.
    pub sources: BTreeMap<String, Vec<Slot>>,
    pub accounts: BTreeMap<String, Account>,
    /// Accounts defined by more than one scope, where the higher scope's definition won.
    pub shadowed_accounts: std::collections::BTreeSet<String>,
    /// The `[network]` section; an account's own keys are laid over it by [`Config::network_for`].
    pub network: NetworkSettings,
    /// `[model] model`, as written: shorthand for the `main` role.
    pub model: Option<OneOrMany>,
    /// `[models.roles]`, each role replaced whole by the highest-precedence layer that sets it.
    pub roles: BTreeMap<String, Vec<String>>,
    /// Which of `[model] model` and `[models.roles] main` names the session's main models.
    pub main_source: MainSource,
    /// `[model] effort`; unset sends no reasoning parameter.
    pub effort: Option<Effort>,
    /// `[model] max_output_tokens`; unset sends the model's output limit, else a fixed fallback.
    pub max_output_tokens: Option<u32>,
    pub guardian: Guardian,
    pub permissions: Permissions,
    pub hooks: Hooks,
    pub mcp_servers: BTreeMap<String, McpServer>,
    /// Where each server in `mcp_servers` was defined.
    pub mcp_origins: BTreeMap<String, Origin>,
    /// Problems that did not stop the load: a malformed `mcp-local.toml` or `.mcp.json`, an
    /// entry in one that cannot be used, a name defined twice.
    pub warnings: Vec<String>,
    /// The language servers of the user file and `--settings`.
    pub lsp_servers: BTreeMap<String, LspServer>,
    /// The language servers installed plugins define, in install order, under composed names.
    pub plugin_lsp_servers: Vec<(String, LspServer)>,
    pub auto_mode: AutoMode,
    /// Deny-side guardian prose a plugin contributes, spliced into the guardian's rule lists.
    /// Kept apart from `auto_mode` so re-applying plugins replaces these rather than
    /// accumulating entries of plugins that are no longer installed.
    pub plugin_hard_deny: Vec<String>,
    pub plugin_soft_deny: Vec<String>,
    pub agents: Agents,
    pub context: Context,
    pub schedule: Schedule,
    pub memory: Memory,
    pub checkpoints: Checkpoints,
    pub plugins: Plugins,
    pub updates: Updates,
    pub goal: Goal,
    pub retry: Retry,
    pub afk: Afk,
    pub headless: Headless,
    pub shell: Shell,
    pub shell_preclassifier_allow_extra: Vec<String>,
    pub statusline: Statusline,
    pub feedback: Feedback,
    pub remote: Remote,
    pub mcp: Mcp,
    pub telemetry: Telemetry,
    pub websearch: Websearch,
    /// `[email]`: the built-in `send_email` tool. Absent unless a layer wrote the table.
    pub email: Email,
    pub tui: Tui,
    /// `[env]`: variables set on every tool and extension subprocess.
    pub env: BTreeMap<String, EnvValue>,
    /// `[keybindings]`: keystroke → action map.
    pub keybindings: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    #[test]
    fn activity_changed_is_observational_and_a_repository_may_define_it() {
        use crate::core::config::{HandlerKind, HookEvent, ProjectScope};
        let event = HookEvent::ActivityChanged;
        assert_eq!(HookEvent::ALL.len(), 19);
        assert_eq!(event.config_key(), "activity_changed");
        assert_eq!(HookEvent::from_wire_name("ActivityChanged"), Some(event));
        assert_eq!(event.handlers(), [HandlerKind::Command, HandlerKind::Http]);
        assert_eq!(event.project_scope(), ProjectScope::Loads);
        for state in ["active", "waiting", "idle", "idle|waiting", "*"] {
            assert!(event.check_matcher(state).is_ok(), "{state}");
        }
        assert!(event.check_matcher("busy").is_err());
    }

    #[test]
    fn hook_matcher_wildcards_only_work_as_the_whole_matcher() {
        let start = crate::core::config::HookEvent::SessionStart;
        assert!(start.check_matcher("*").is_ok());
        assert!(start.check_matcher("startup|resume").is_ok());
        assert!(start.check_matcher("startup|*").is_err());
        assert!(start.check_matcher("startup|").is_err());
        assert!(
            crate::core::config::HookEvent::SubagentStart
                .check_matcher("a|*")
                .is_err()
        );
    }

    use super::{Account, AccountKind, AutoMode, case_colliding_env_name, systemone_endpoint};
    use crate::guardian::rules::{DEFAULT_ENVIRONMENT, DEFAULT_HARD_DENY};

    fn config_with(auto_mode: AutoMode) -> super::Config {
        let mut config = super::Config::defaults(std::path::PathBuf::from("."));
        config.auto_mode = auto_mode;
        config
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| (*i).to_string()).collect()
    }

    #[test]
    fn afk_is_a_setting_and_decides_as_auto() {
        use super::PermissionMode::{Afk, Auto, Manual};
        let settings =
            toml::from_str::<super::Settings>("[permissions]\ndefault_mode = \"afk\"\n").unwrap();
        assert_eq!(settings.permissions.unwrap().default_mode, Some(Afk));
        assert_eq!(
            (Afk.as_str(), Afk.rules(), Auto.rules(), Manual.rules()),
            ("afk", Auto, Auto, Manual)
        );
    }

    #[test]
    fn effective_auto_mode_splices_replaces_and_only_tightens() {
        let (environment, rules) = config_with(AutoMode {
            environment: s(&["$defaults", "mine"]),
            allow: s(&["only mine"]),
            soft_deny: Vec::new(),
            hard_deny: s(&["extra"]),
            setup_reminder: true,
            fact_expiry_days: None,
        })
        .effective_auto_mode();
        assert_eq!(environment.entries.len(), DEFAULT_ENVIRONMENT.len() + 1);
        assert_eq!(rules.allow, s(&["only mine"]));
        assert_eq!(rules.hard_deny.len(), DEFAULT_HARD_DENY.len() + 1);
        assert_eq!(rules.hard_deny[0], DEFAULT_HARD_DENY[0]);
    }

    #[test]
    fn keybindings_merge_canonically_so_the_higher_layer_wins() {
        let user = super::Settings {
            keybindings: Some(
                [("ctrl+t".to_string(), "todos".to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        };
        let cli = super::Settings {
            keybindings: Some(
                [("Ctrl+T".to_string(), "reprint".to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        };
        let mut config = super::Config::defaults(std::path::PathBuf::from("."));
        config.apply(&user, super::Slot::User, super::Column::User);
        config.apply(&cli, super::Slot::Cli, super::Column::Cli);
        // The equivalent spelling from the higher-precedence layer replaces, not coexists.
        assert_eq!(config.keybindings.len(), 1);
        assert_eq!(config.keybindings["ctrl+t"], "reprint");
    }

    #[test]
    fn statusline_refresh_requires_a_command() {
        let check = |text: &str| {
            super::validate_settings(
                text,
                std::path::Path::new("config.toml"),
                super::Column::User,
            )
        };
        assert!(check("[statusline]\nrefresh_interval_secs = 5\n").is_err());
        assert!(check("[statusline]\ncommand = \" \"\nrefresh_interval_secs = 5\n").is_err());
        assert!(check("[statusline]\ncommand = \"date\"\nrefresh_interval_secs = 5\n").is_ok());
    }

    #[test]
    fn case_collisions_are_found_only_when_folding() {
        let names = ["PATH", "HOME", "Path"];
        assert_eq!(
            case_colliding_env_name(names.into_iter(), true),
            Some("Path")
        );
        assert_eq!(case_colliding_env_name(names.into_iter(), false), None);
        assert_eq!(case_colliding_env_name(["A", "B"].into_iter(), true), None);
    }

    #[test]
    fn an_account_of_a_base_url_required_kind_needs_one() {
        use super::check_account;
        for url in [None, Some("")] {
            let account = Account::new(
                AccountKind::named("openai-compatible"),
                url.map(str::to_owned),
            );
            let (key, message) = check_account("gw", &account).unwrap_err();
            assert_eq!(key, "accounts.gw.base_url");
            assert!(message.contains("required"), "{message}");
        }
    }

    fn openrouter(base_url: Option<&str>) -> Account {
        Account::new(
            AccountKind::named("openrouter"),
            base_url.map(str::to_owned),
        )
    }

    #[test]
    fn the_systemone_endpoint_joins_onto_the_chat_base_url() {
        for (base, expected) in [
            (None, "https://openrouter.ai/api/v1/systemone"),
            (
                Some("https://openrouter.ai/api/v1"),
                "https://openrouter.ai/api/v1/systemone",
            ),
            (
                Some("https://openrouter.ai/api/v1/"),
                "https://openrouter.ai/api/v1/systemone",
            ),
            (
                Some("http://127.0.0.1:8000/api/v1"),
                "http://127.0.0.1:8000/api/v1/systemone",
            ),
        ] {
            let url = systemone_endpoint(&openrouter(base)).unwrap();
            assert_eq!(url.as_str(), expected, "{base:?}");
        }
        for bad in ["not a url", "ftp://host/", "http://"] {
            systemone_endpoint(&openrouter(Some(bad))).unwrap_err();
        }
    }
}
