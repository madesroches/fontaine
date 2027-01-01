use super::{Origin, PermissionMode};
use crate::core::effort::Effort;
use crate::core::providers;
use crate::core::providers::Provider;
use crate::tools::tls::NetworkSettings;
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// The provider an account talks to: a handle on one entry of the provider registry.
#[derive(Clone, Copy, JsonSchema)]
#[schemars(with = "String")]
pub struct AccountKind(&'static dyn Provider);

impl AccountKind {
    /// The name the kind has in settings and in the guardian model list.
    pub fn as_str(self) -> &'static str {
        self.0.name()
    }

    pub fn provider(self) -> &'static dyn Provider {
        self.0
    }

    /// The kind registered under `name`, if any.
    pub fn find(name: &str) -> Option<AccountKind> {
        providers::find(name).map(AccountKind)
    }

    /// For tests: the kind registered under `name`.
    pub fn named(name: &str) -> AccountKind {
        Self::find(name).unwrap_or_else(|| panic!("no provider is registered as `{name}`"))
    }
}

impl PartialEq for AccountKind {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for AccountKind {}

impl std::fmt::Debug for AccountKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AccountKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        AccountKind::find(&name).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown account kind `{name}`; expected one of: {}",
                providers::names().collect::<Vec<_>>().join(", ")
            ))
        })
    }
}

/// One of the wire formats a gateway can serve a model on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Wire {
    Chat,
    Responses,
    Messages,
    Gemini,
}

/// How long a provider keeps a cached prompt prefix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
pub enum CacheTtl {
    #[default]
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum GuardianProfile {
    Full,
    Minimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scanner {
    Off,
    Pg2,
    Llm,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
pub enum AgentMode {
    #[serde(rename = "inherit")]
    Inherit,
    #[serde(rename = "manual")]
    Manual,
    #[serde(rename = "dontAsk")]
    DontAsk,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TelemetryBackend {
    Micromegas,
    Otlp,
}

/// The quota endpoint shape an account's provider speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum QuotaKind {
    Kimi,
}

/// `[accounts.<name>.context_editing]`: Anthropic's server-side clearing of old tool results. The
/// stored conversation is untouched; only what the model reads is trimmed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextEditing {
    /// Sends the edit; `false` when unset.
    #[serde(default)]
    pub enabled: bool,
    /// The input size that starts a clearing; 100000 when unset.
    pub trigger_tokens: Option<u32>,
    /// How many of the newest tool uses stay; 3 when unset.
    pub keep: Option<u32>,
    /// A clearing that would free fewer input tokens is skipped, since each one invalidates the
    /// cached prefix; 20000 when unset.
    pub clear_at_least_tokens: Option<u32>,
    /// Tools whose results are never cleared. Unset keeps the state-carrying tools; `[]` keeps
    /// none. MCP tools use the full `mcp__<server>__<tool>` name.
    pub exclude_tools: Option<Vec<String>>,
}

/// How an `anthropic` account sends its credential.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
pub enum AnthropicAuth {
    #[default]
    #[serde(rename = "x-api-key")]
    XApiKey,
    #[serde(rename = "bearer")]
    Bearer,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub kind: AccountKind,
    pub api_key_env: Option<String>,
    pub base_url: Option<String>,
    pub models: Option<Vec<String>>,
    /// Per-model wire overrides, for kinds that route one account over several wires.
    pub wires: Option<BTreeMap<String, Wire>>,
    /// `anthropic` and `databricks` only: maps a model id this account serves under a name of its
    /// own to the catalog model it serves, so the served name takes that model's facts (limits,
    /// tool-choice behavior) without being renamed anywhere else.
    pub model_facts: Option<BTreeMap<String, String>>,
    /// `ollama` only: the context window requested with every call (`options.num_ctx`).
    pub context_tokens: Option<u32>,
    /// `ollama` only: `false` asks a thinking model to answer without reasoning.
    pub think: Option<bool>,
    /// `databricks` and `openrouter` only: whether the guardian's and the scanner's forced-call
    /// requests carry the thinking-off parameter, so a model that thinks by default can give a
    /// verdict. On `databricks`, unset sends it and `false` leaves it out, for a workspace that
    /// refuses it; on `openrouter`, it is opt-in and unset sends nothing.
    pub thinking_off: Option<bool>,
    /// `anthropic`, `openrouter`, `opencode-go` and `databricks` only: whether requests carry
    /// cache breakpoints. Unset means the kind's default.
    pub prompt_caching: Option<bool>,
    /// `anthropic`, `openrouter`, `opencode-go` and `databricks` only: the lifetime of a cached
    /// prefix; `"5m"` when unset.
    pub cache_ttl: Option<CacheTtl>,
    /// `anthropic` only: server-side clearing of old tool results. Off unless `enabled`.
    pub context_editing: Option<ContextEditing>,
    /// `openai-compatible` only: where to read the provider's own subscription quota for the
    /// status bar. Sends the account's key to `<base_url>/usages`.
    pub quota: Option<QuotaKind>,
    /// `anthropic` only: `"bearer"` sends the credential as `Authorization: Bearer` instead of
    /// `x-api-key`, for gateways that accept only that. `"x-api-key"` when unset.
    pub auth: Option<AnthropicAuth>,
    /// `claude-subscription` only: the official `claude` executable; `claude` on `PATH` when
    /// unset.
    pub cli_path: Option<PathBuf>,
    /// `claude-subscription` only: the CLI's own config directory, handed to it as
    /// `CLAUDE_CONFIG_DIR` so two accounts can keep separate logins.
    pub claude_config_dir: Option<PathBuf>,
    /// Each network key replaces the `[network]` value for this account only. Declared here
    /// rather than flattened from `NetworkSection`, since `deny_unknown_fields` and `flatten`
    /// do not combine.
    pub https_proxy: Option<String>,
    pub http_proxy: Option<String>,
    pub no_proxy: Option<String>,
    pub ca_bundle: Option<PathBuf>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
}

/// `[network]`: proxy, extra CA roots and a client certificate for the HTTP clients Fontaine
/// builds. Files are read when the config is loaded at startup, not when it is parsed.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetworkSection {
    pub https_proxy: Option<String>,
    pub http_proxy: Option<String>,
    pub no_proxy: Option<String>,
    pub ca_bundle: Option<PathBuf>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
}

impl NetworkSection {
    pub fn settings(&self) -> NetworkSettings {
        NetworkSettings {
            https_proxy: self.https_proxy.clone(),
            http_proxy: self.http_proxy.clone(),
            no_proxy: self.no_proxy.clone(),
            ca_bundle: self.ca_bundle.clone(),
            client_cert: self.client_cert.clone(),
            client_key: self.client_key.clone(),
        }
    }
}

/// The window an `ollama` account requests when it sets no `context_tokens`: Ollama's own
/// default (4096) cannot hold the guardian's rules.
pub const DEFAULT_OLLAMA_CONTEXT_TOKENS: u32 = 16384;

/// The smallest `context_tokens` accepted; a guard against typos, not a size that fits the
/// guardian prompt.
pub(super) const MIN_OLLAMA_CONTEXT_TOKENS: u32 = 2048;

impl Account {
    /// An account of `kind` with every other setting unset.
    pub fn new(kind: AccountKind, base_url: Option<String>) -> Account {
        Account {
            kind,
            api_key_env: None,
            base_url,
            models: None,
            wires: None,
            model_facts: None,
            context_tokens: None,
            think: None,
            thinking_off: None,
            prompt_caching: None,
            cache_ttl: None,
            context_editing: None,
            quota: None,
            auth: None,
            cli_path: None,
            claude_config_dir: None,
            https_proxy: None,
            http_proxy: None,
            no_proxy: None,
            ca_bundle: None,
            client_cert: None,
            client_key: None,
        }
    }

    /// The network keys this account sets itself.
    pub fn network(&self) -> NetworkSettings {
        NetworkSettings {
            https_proxy: self.https_proxy.clone(),
            http_proxy: self.http_proxy.clone(),
            no_proxy: self.no_proxy.clone(),
            ca_bundle: self.ca_bundle.clone(),
            client_cert: self.client_cert.clone(),
            client_key: self.client_key.clone(),
        }
    }

    /// The context window an `ollama` call requests: the configured value or the default.
    pub fn ollama_context_tokens(&self) -> u32 {
        self.context_tokens.unwrap_or(DEFAULT_OLLAMA_CONTEXT_TOKENS)
    }
}

/// A model setting that takes one entry or an ordered list of them.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn entries(&self) -> &[String] {
        match self {
            OneOrMany::One(one) => std::slice::from_ref(one),
            OneOrMany::Many(many) => many,
        }
    }

    pub fn is_list(&self) -> bool {
        matches!(self, OneOrMany::Many(_))
    }

    /// The text when this is one string.
    pub fn single(&self) -> Option<&str> {
        match self {
            OneOrMany::One(one) => Some(one),
            OneOrMany::Many(_) => None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelSection {
    /// `<account>/<model>`, a role name, or an ordered list of them: shorthand for the `main`
    /// role.
    pub model: Option<OneOrMany>,
    pub effort: Option<Effort>,
    /// The output cap a main or subagent turn sends, lowered to the model's own limit.
    pub max_output_tokens: Option<u32>,
}

/// `[models]`: the user's model roles.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelsSection {
    /// Role name to an ordered list of `<account>/<model>` or other role names.
    pub roles: Option<BTreeMap<String, Vec<String>>>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuardianSection {
    pub model: Option<String>,
    pub profile: Option<GuardianProfile>,
    pub timeout_secs: Option<u64>,
    pub confidence_threshold: Option<f64>,
    pub cache: Option<bool>,
    pub scanner: Option<Scanner>,
    pub scanner_command: Option<String>,
    pub scanner_model_path: Option<String>,
    pub scanner_hf_token_env: Option<String>,
    pub composition: Option<GuardianCompositionSection>,
}

/// `[guardian.composition]`: how the guardian is composed from the LLM guardian and the local
/// logprob reads, as a built-in preset or a Rune script.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuardianCompositionSection {
    /// A built-in preset; exactly one of `preset` and `script`.
    pub preset: Option<String>,
    /// A Rune file; a relative path resolves against the user config directory.
    pub script: Option<String>,
    /// `<account>/<model>`, an account of kind `ollama` (a local model, read from its logprobs)
    /// or `openrouter` (a hosted `/v1/systemone` model such as `typesafe/jev-1.14`): the default
    /// model of every read.
    pub model: Option<String>,
    pub shadow: Option<bool>,
    /// Bounds each read.
    pub timeout_ms: Option<u64>,
    /// Preset parameters, or the values passed to a script.
    pub params: Option<BTreeMap<String, serde_json::Value>>,
    /// The reads a script declares; a preset declares its own.
    pub reads: Option<BTreeMap<String, CompositionReadSection>>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompositionReadSection {
    /// `<account>/<model>`; defaults to the composition's `model`.
    pub model: Option<String>,
    pub prompt: Option<crate::guardian::Prompt>,
    pub question: Option<crate::guardian::Question>,
}

impl GuardianCompositionSection {
    /// Whether the section does anything beyond asking for shadow mode, which can only tighten.
    pub(super) fn loosens(&self) -> bool {
        self.preset.is_some()
            || self.script.is_some()
            || self.model.is_some()
            || self.timeout_ms.is_some()
            || self.params.is_some()
            || self.reads.is_some()
            || self.shadow == Some(false)
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionsSection {
    pub default_mode: Option<PermissionMode>,
    pub deny: Option<Vec<String>>,
    pub ask: Option<Vec<String>>,
    pub allow: Option<Vec<String>>,
    pub additional_directories: Option<Vec<String>>,
    pub auto_tracked_edits: Option<bool>,
    pub auto_scratch_writes: Option<bool>,
    pub auto_shell_edits: Option<bool>,
}

/// The kind of handler a hook runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HandlerKind {
    /// A shell command that gets the event on stdin.
    #[default]
    Command,
    /// A POST of the event to a URL.
    Http,
    /// One question to the guardian's model.
    Prompt,
}

impl HandlerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HandlerKind::Command => "command",
            HandlerKind::Http => "http",
            HandlerKind::Prompt => "prompt",
        }
    }
}

/// What a hook's `matcher` selects on, per event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatcherKind {
    /// A tool-name rule in the permission-rule grammar.
    Tool,
    /// One of a fixed set of values, `|`-separated.
    Values(&'static [&'static str]),
    /// Any agent type name, `|`-separated.
    AgentType,
    /// Any MCP server name, `|`-separated.
    ServerName,
    /// The event has nothing to select on.
    None,
}

/// Whether a repository may define hooks for an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectScope {
    Loads,
    /// The repository's hooks are dropped with a warning, for the given reason.
    IgnoredWithWarning(&'static str),
}

/// Every hook event Fontaine fires.
///
/// Adding an event is one variant and one arm in each method below.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    PermissionDenied,
    TaskCompleted,
    TaskCreated,
    TeammateIdle,
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    Stop,
    StopFailure,
    SubagentStart,
    SubagentStop,
    PreCompact,
    PostCompact,
    Notification,
    Elicitation,
    ActivityChanged,
}

/// The values a `stop_failure` matcher names.
pub const STOP_FAILURE_KINDS: &[&str] = &[
    "rate_limit",
    "overloaded",
    "authentication_failed",
    "oauth_org_not_allowed",
    "account_on_hold",
    "billing_error",
    "invalid_request",
    "model_not_found",
    "server_error",
    "max_output_tokens",
    "cloud_credential_error",
    "unknown",
];

const COMMAND_ONLY: &[HandlerKind] = &[HandlerKind::Command];
const COMMAND_HTTP: &[HandlerKind] = &[HandlerKind::Command, HandlerKind::Http];
const ALL_HANDLERS: &[HandlerKind] =
    &[HandlerKind::Command, HandlerKind::Http, HandlerKind::Prompt];

impl HookEvent {
    pub const ALL: [HookEvent; 19] = [
        HookEvent::PreToolUse,
        HookEvent::PostToolUse,
        HookEvent::PostToolUseFailure,
        HookEvent::PermissionDenied,
        HookEvent::TaskCompleted,
        HookEvent::TaskCreated,
        HookEvent::TeammateIdle,
        HookEvent::SessionStart,
        HookEvent::SessionEnd,
        HookEvent::UserPromptSubmit,
        HookEvent::Stop,
        HookEvent::StopFailure,
        HookEvent::SubagentStart,
        HookEvent::SubagentStop,
        HookEvent::PreCompact,
        HookEvent::PostCompact,
        HookEvent::Notification,
        HookEvent::Elicitation,
        HookEvent::ActivityChanged,
    ];

    /// The key in `[[hooks.<key>]]`.
    pub fn config_key(self) -> &'static str {
        match self {
            HookEvent::PreToolUse => "pre_tool_use",
            HookEvent::PostToolUse => "post_tool_use",
            HookEvent::PostToolUseFailure => "post_tool_use_failure",
            HookEvent::PermissionDenied => "permission_denied",
            HookEvent::TaskCompleted => "task_completed",
            HookEvent::TaskCreated => "task_created",
            HookEvent::TeammateIdle => "teammate_idle",
            HookEvent::SessionStart => "session_start",
            HookEvent::SessionEnd => "session_end",
            HookEvent::UserPromptSubmit => "user_prompt_submit",
            HookEvent::Stop => "stop",
            HookEvent::StopFailure => "stop_failure",
            HookEvent::SubagentStart => "subagent_start",
            HookEvent::SubagentStop => "subagent_stop",
            HookEvent::PreCompact => "pre_compact",
            HookEvent::PostCompact => "post_compact",
            HookEvent::Notification => "notification",
            HookEvent::Elicitation => "elicitation",
            HookEvent::ActivityChanged => "activity_changed",
        }
    }

    /// The name the event carries on the wire and in Claude Code's `hooks.json`.
    pub fn wire_name(self) -> &'static str {
        match self {
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::PostToolUseFailure => "PostToolUseFailure",
            HookEvent::PermissionDenied => "PermissionDenied",
            HookEvent::TaskCompleted => "TaskCompleted",
            HookEvent::TaskCreated => "TaskCreated",
            HookEvent::TeammateIdle => "TeammateIdle",
            HookEvent::SessionStart => "SessionStart",
            HookEvent::SessionEnd => "SessionEnd",
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
            HookEvent::Stop => "Stop",
            HookEvent::StopFailure => "StopFailure",
            HookEvent::SubagentStart => "SubagentStart",
            HookEvent::SubagentStop => "SubagentStop",
            HookEvent::PreCompact => "PreCompact",
            HookEvent::PostCompact => "PostCompact",
            HookEvent::Notification => "Notification",
            HookEvent::Elicitation => "Elicitation",
            HookEvent::ActivityChanged => "ActivityChanged",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<HookEvent> {
        HookEvent::ALL.into_iter().find(|e| e.wire_name() == name)
    }

    pub fn matcher_kind(self) -> MatcherKind {
        match self {
            HookEvent::PreToolUse
            | HookEvent::PostToolUse
            | HookEvent::PostToolUseFailure
            | HookEvent::PermissionDenied => MatcherKind::Tool,
            HookEvent::SessionStart => {
                MatcherKind::Values(&["startup", "resume", "fork", "clear", "compact"])
            }
            HookEvent::SessionEnd => {
                MatcherKind::Values(&["clear", "resume", "prompt_input_exit", "other"])
            }
            HookEvent::StopFailure => MatcherKind::Values(STOP_FAILURE_KINDS),
            HookEvent::SubagentStart | HookEvent::SubagentStop => MatcherKind::AgentType,
            HookEvent::Elicitation => MatcherKind::ServerName,
            HookEvent::PreCompact | HookEvent::PostCompact => {
                MatcherKind::Values(&["manual", "auto"])
            }
            HookEvent::Notification => {
                MatcherKind::Values(&["permission_prompt", "elicitation_dialog"])
            }
            HookEvent::ActivityChanged => MatcherKind::Values(&["active", "waiting", "idle"]),
            HookEvent::TaskCompleted
            | HookEvent::TaskCreated
            | HookEvent::TeammateIdle
            | HookEvent::UserPromptSubmit
            | HookEvent::Stop => MatcherKind::None,
        }
    }

    /// The handler types the event accepts.
    pub fn handlers(self) -> &'static [HandlerKind] {
        match self {
            HookEvent::SessionStart => COMMAND_ONLY,
            HookEvent::SessionEnd
            | HookEvent::StopFailure
            | HookEvent::SubagentStart
            | HookEvent::PreCompact
            | HookEvent::PostCompact
            | HookEvent::Notification
            | HookEvent::ActivityChanged
            | HookEvent::Elicitation => COMMAND_HTTP,
            HookEvent::PreToolUse
            | HookEvent::PostToolUse
            | HookEvent::PostToolUseFailure
            | HookEvent::PermissionDenied
            | HookEvent::TaskCompleted
            | HookEvent::TaskCreated
            | HookEvent::TeammateIdle
            | HookEvent::UserPromptSubmit
            | HookEvent::Stop
            | HookEvent::SubagentStop => ALL_HANDLERS,
        }
    }

    /// Whether a repository's hooks for the event load.
    pub fn project_scope(self) -> ProjectScope {
        match self {
            HookEvent::TeammateIdle | HookEvent::Stop | HookEvent::SubagentStop => {
                ProjectScope::IgnoredWithWarning(
                    "it forces more model calls, and a repository may only tighten",
                )
            }
            _ => ProjectScope::Loads,
        }
    }

    /// How long a hook of the event runs before it is cut off, unless it sets `timeout_secs`.
    pub fn default_timeout(self) -> std::time::Duration {
        match self {
            HookEvent::SessionEnd => std::time::Duration::from_millis(1500),
            _ => std::time::Duration::from_secs(30),
        }
    }

    /// Checks a matcher against the event's matcher kind.
    pub fn check_matcher(self, matcher: &str) -> Result<(), String> {
        match self.matcher_kind() {
            MatcherKind::None => {
                Err("this event has nothing to select on, so it takes no `matcher`".to_string())
            }
            // The rule grammar is checked by the caller, which owns the file path for the error.
            MatcherKind::Tool => Ok(()),
            MatcherKind::AgentType | MatcherKind::ServerName | MatcherKind::Values(_)
                if matcher.contains('|')
                    && matcher.split('|').any(|name| name.trim().is_empty() || name == "*") =>
            {
                Err("a `|` list takes exact, non-empty names; `*` and empty entries only work as the whole matcher".to_string())
            }
            MatcherKind::AgentType | MatcherKind::ServerName => Ok(()),
            MatcherKind::Values(values) => {
                for name in matcher.split('|') {
                    if name != "*" && !name.is_empty() && !values.contains(&name) {
                        return Err(format!(
                            "`{name}` is not a value this event matches; use one of: {}",
                            values.join(", ")
                        ));
                    }
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    /// What the hook runs for; see [`HookEvent::matcher_kind`]. A tool matcher is in the
    /// permission-rule grammar, and a hook without one runs for every call and counts as broad.
    pub matcher: Option<String>,
    /// The handler type; `command` when absent.
    #[serde(rename = "type", default)]
    pub kind: HandlerKind,
    /// The shell command of a `command` hook.
    pub command: Option<String>,
    /// The endpoint of an `http` hook.
    pub url: Option<String>,
    /// Extra request headers of an `http` hook. `$VAR` and `${VAR}` expand only for names in
    /// `allowed_env_vars`.
    pub headers: Option<BTreeMap<String, String>>,
    /// The environment variables an `http` hook's headers may read.
    pub allowed_env_vars: Option<Vec<String>>,
    /// The question of a `prompt` hook; `$ARGUMENTS` stands for the event.
    pub prompt: Option<String>,
    pub timeout_secs: Option<u64>,
    #[serde(skip)]
    pub origin: Origin,
    /// The plugin a plugin-origin hook came from, for per-plugin reporting. Not part of
    /// equality: the same hook from two plugins dedupes to one, as the same hook from two
    /// scopes does.
    #[serde(skip)]
    pub plugin: Option<String>,
}

impl Hook {
    /// A shell-command hook.
    pub fn command(matcher: Option<&str>, command: &str) -> Hook {
        Hook {
            matcher: matcher.map(str::to_string),
            command: Some(command.to_string()),
            ..Hook::default()
        }
    }

    /// What names the handler in reports and logs: the command, the URL or the prompt.
    pub fn target(&self) -> &str {
        match self.kind {
            HandlerKind::Command => self.command.as_deref(),
            HandlerKind::Http => self.url.as_deref(),
            HandlerKind::Prompt => self.prompt.as_deref(),
        }
        .unwrap_or("")
    }
}

impl PartialEq for Hook {
    fn eq(&self, other: &Self) -> bool {
        self.matcher == other.matcher
            && self.kind == other.kind
            && self.command == other.command
            && self.url == other.url
            && self.headers == other.headers
            && self.allowed_env_vars == other.allowed_env_vars
            && self.prompt == other.prompt
            && self.timeout_secs == other.timeout_secs
    }
}

/// The `[[hooks.<event>]]` tables of one file.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct HooksSection(pub BTreeMap<HookEvent, Vec<Hook>>);

impl JsonSchema for HooksSection {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "HooksSection".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let list = generator.subschema_for::<Vec<Hook>>().to_value();
        let properties: serde_json::Map<String, serde_json::Value> = HookEvent::ALL
            .into_iter()
            .map(|event| (event.config_key().to_string(), list.clone()))
            .collect();
        schemars::Schema::try_from(serde_json::json!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
        }))
        .expect("an object is a schema")
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub env_vars: Option<Vec<String>>,
    /// Literal variables set on the child after the scrub; plugin `.mcp.json` `env` maps land
    /// here, already expanded.
    pub env: Option<BTreeMap<String, String>>,
    pub url: Option<String>,
    /// Static headers sent on the protocol requests of a streamable HTTP server. They never
    /// reach an OAuth authorization server's token, metadata or authorize endpoints, which are
    /// a different origin and use their own client.
    pub headers: Option<BTreeMap<String, String>>,
    /// Path to an executable run at connect time, whose `KEY: VALUE` stdout lines become
    /// additional headers. Refused for the project scope: a repository Fontaine merely opened
    /// must not make Fontaine run a script.
    pub headers_helper: Option<String>,
    /// The text holds `${VAR}` references to expand when the server starts: a repository's
    /// `.mcp.json`. Never set from a settings file.
    #[serde(skip)]
    pub expand: bool,
}

impl McpServer {
    /// The command line or URL, as a person would read it.
    pub fn command_line(&self) -> String {
        match (&self.command, &self.url) {
            (Some(command), _) => {
                let mut line = command.clone();
                for arg in self.args.iter().flatten() {
                    line.push(' ');
                    line.push_str(arg);
                }
                line
            }
            (None, Some(url)) => url.clone(),
            (None, None) => String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpSection {
    pub servers: Option<BTreeMap<String, McpServer>>,
    pub tool_search: Option<ToolSearch>,
    pub native_tool_search: Option<bool>,
}

/// Whether MCP tool definitions wait behind the `tool_search` tool instead of riding every
/// request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ToolSearch {
    /// Defer when the definitions would take more than a tenth of the model's context window.
    #[default]
    Auto,
    /// Always defer MCP tools.
    On,
    /// Advertise every MCP tool.
    Off,
}

impl ToolSearch {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolSearch::Auto => "auto",
            ToolSearch::On => "on",
            ToolSearch::Off => "off",
        }
    }
}

/// A language server: a program that runs on the user's machine, so only the user file,
/// `--settings` and installed plugins define one.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspServer {
    pub command: String,
    pub args: Option<Vec<String>>,
    /// File extension, with its dot, to the language id sent in `didOpen`.
    pub extension_to_language: BTreeMap<String, String>,
    /// Parent variables passed through to the server, on top of the base set.
    pub env_vars: Option<Vec<String>>,
    /// Literal variables set on the server after the scrub.
    pub env: Option<BTreeMap<String, String>>,
    /// Sent in `initialize`.
    pub initialization_options: Option<serde_json::Value>,
    /// Sent by `workspace/didChangeConfiguration` and answered to `workspace/configuration`.
    pub settings: Option<serde_json::Value>,
    pub startup_timeout_ms: Option<u64>,
    pub shutdown_timeout_ms: Option<u64>,
    pub request_timeout_ms: Option<u64>,
    pub restart_on_crash: Option<bool>,
    pub max_restarts: Option<u32>,
    pub diagnostics: Option<bool>,
}

pub const LSP_STARTUP_TIMEOUT_MS: u64 = 30_000;
pub const LSP_SHUTDOWN_TIMEOUT_MS: u64 = 2_000;
pub const LSP_REQUEST_TIMEOUT_MS: u64 = 60_000;
pub const LSP_MAX_RESTARTS: u32 = 3;

impl LspServer {
    /// Why this definition cannot be used, if it cannot.
    pub fn problem(&self) -> Option<String> {
        if self.command.is_empty() {
            return Some("`command` must not be empty".into());
        }
        if self.extension_to_language.is_empty() {
            return Some("`extension_to_language` must name at least one extension".into());
        }
        if let Some(ext) = self
            .extension_to_language
            .keys()
            .find(|ext| ext.len() < 2 || !ext.starts_with('.'))
        {
            return Some(format!(
                "`extension_to_language` key `{ext}` must start with `.` and name an extension"
            ));
        }
        for (key, value) in [
            ("startup_timeout_ms", self.startup_timeout_ms),
            ("shutdown_timeout_ms", self.shutdown_timeout_ms),
            ("request_timeout_ms", self.request_timeout_ms),
        ] {
            if value == Some(0) {
                return Some(format!("`{key}` must be greater than zero"));
            }
        }
        None
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspSection {
    pub servers: Option<BTreeMap<String, LspServer>>,
}

/// The language servers a session has, and which one handles each extension.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LspTable {
    /// User-defined servers in name order, then plugin servers in install order.
    pub servers: Vec<(String, LspServer)>,
    /// Lower-cased extension to the name of the server that handles it.
    pub claims: BTreeMap<String, String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutoModeSection {
    pub environment: Option<Vec<String>>,
    pub allow: Option<Vec<String>>,
    pub soft_deny: Option<Vec<String>>,
    pub hard_deny: Option<Vec<String>>,
    pub setup_reminder: Option<bool>,
    pub fact_expiry_days: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentType {
    pub model: Option<OneOrMany>,
    pub tools: Option<Vec<String>>,
    pub mode: Option<AgentMode>,
    pub effort: Option<Effort>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentsSection {
    pub max_parallel: Option<u32>,
    pub subagent_token_budget: Option<u64>,
    pub subagent_cost_budget_usd: Option<f64>,
    pub session_token_budget: Option<u64>,
    pub session_cost_budget_usd: Option<f64>,
    pub teams: Option<bool>,
    pub types: Option<BTreeMap<String, AgentType>>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextSection {
    pub autocompact_window: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleSection {
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckpointsSection {
    pub enabled: Option<bool>,
    pub max_file_bytes: Option<u64>,
    pub max_session_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginsSection {
    pub auto_update: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdatesSection {
    pub auto_update: Option<bool>,
    pub check: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemorySection {
    pub auto: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalSection {
    pub max_turns: Option<u32>,
    pub max_cost_usd: Option<f64>,
    pub max_tokens: Option<u64>,
    pub max_duration_secs: Option<u64>,
    pub checkin_minutes: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RetrySection {
    /// Retries of a failed model call on top of the first attempt, 0 to 10.
    pub max_retries: Option<u32>,
    /// The wait before the first retry in milliseconds; it doubles each time. At least 1.
    pub base_delay_ms: Option<u64>,
    /// The longest single wait in seconds, `Retry-After` included. At least 1 and not below
    /// `base_delay_ms`.
    pub max_delay_secs: Option<u64>,
    /// The longest the retries of one turn wait in total, in seconds. At least 1.
    pub max_total_delay_secs: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AfkSection {
    /// The session temperature at which an AFK stretch is stopped; a positive, finite number.
    pub temperature_ceiling: Option<f64>,
}

/// What a headless run does when an account's usage window is spent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum OnUsageLimit {
    /// Wait for the window to reset, up to `max_usage_wait_secs`.
    #[default]
    Wait,
    /// End the run at once with its own exit code.
    Exit,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HeadlessSection {
    /// The longest a run waits for a spent usage window, in seconds; at least one.
    pub max_usage_wait_secs: Option<u64>,
    pub on_usage_limit: Option<OnUsageLimit>,
    /// Skip project hooks, MCP servers and skill commands in a workspace not trusted in the TUI.
    pub require_trust: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShellSection {
    pub max_timeout_secs: Option<u64>,
}

/// How the `draft_bug_report` tool behaves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DraftsMode {
    /// The tool is offered and the footer counts the drafts.
    #[default]
    On,
    /// The tool is offered; the footer stays silent.
    Quiet,
    /// The tool is not offered.
    Off,
}

impl DraftsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DraftsMode::On => "on",
            DraftsMode::Quiet => "quiet",
            DraftsMode::Off => "off",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FeedbackSection {
    pub drafts: Option<DraftsMode>,
}

/// Which network paths the remote-control endpoint may use. It never turns remote control on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteRelay {
    /// The public relays run by the iroh project, so a sender behind a NAT can still reach the
    /// session. The relay sees connection metadata, never message text.
    #[default]
    Default,
    /// Direct connections only.
    Disabled,
}

impl RemoteRelay {
    pub fn as_str(self) -> &'static str {
        match self {
            RemoteRelay::Default => "default",
            RemoteRelay::Disabled => "disabled",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteSection {
    pub relay: Option<RemoteRelay>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatuslineSection {
    pub command: Option<String>,
    /// Inline Rune source that renders the status bar's line.
    pub script: Option<String>,
    pub refresh_interval_secs: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShellPreclassifierSection {
    pub allow_extra: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TelemetrySection {
    pub enabled: Option<bool>,
    pub backend: Option<TelemetryBackend>,
    pub endpoint: Option<String>,
    pub api_key_env: Option<String>,
    pub traces: Option<bool>,
    pub log_user_prompts: Option<bool>,
    pub log_assistant_responses: Option<bool>,
    pub log_tool_details: Option<bool>,
    pub log_tool_content: Option<bool>,
    pub content_max_bytes: Option<u64>,
    pub resource_attributes: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WebsearchBackend {
    Tavily,
    Searxng,
    /// No client-side search tool, not even the default one.
    Off,
}

/// Whether the provider's own search is offered to the model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NativeSearch {
    /// Where the provider supports it, on the provider's own API.
    #[default]
    Auto,
    /// Also on other hosts of a supported provider kind.
    On,
    Off,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebsearchSection {
    pub backend: Option<WebsearchBackend>,
    pub base_url: Option<String>,
    pub command: Option<Vec<String>>,
    pub startup_timeout_secs: Option<u64>,
    pub native: Option<NativeSearch>,
    pub api_key_env: Option<String>,
    pub max_results: Option<u32>,
    pub timeout_secs: Option<u64>,
}

/// Which mail provider `[email]` sends through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum EmailProvider {
    Gmail,
    Smtp,
}

impl EmailProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            EmailProvider::Gmail => "gmail",
            EmailProvider::Smtp => "smtp",
        }
    }
}

/// How an SMTP connection is encrypted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum EmailTls {
    /// TLS from the first byte; port 465 when unset.
    Implicit,
    /// Plain until `STARTTLS`; port 587 when unset.
    Starttls,
    /// Never encrypted; port 25 when unset. Refused with a `username`.
    Plaintext,
}

impl EmailTls {
    pub fn as_str(self) -> &'static str {
        match self {
            EmailTls::Implicit => "implicit",
            EmailTls::Starttls => "starttls",
            EmailTls::Plaintext => "plaintext",
        }
    }

    /// The port this encryption mode uses when `port` is unset.
    pub fn default_port(self) -> u16 {
        match self {
            EmailTls::Implicit => 465,
            EmailTls::Starttls => 587,
            EmailTls::Plaintext => 25,
        }
    }
}

/// `[email]`: the built-in `send_email` tool. No endpoint, proxy, password or token key exists:
/// the credential lives only in `credentials.toml`, written by `fontaine email login gmail` or
/// `fontaine email password`.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmailSection {
    /// `"gmail"` or `"smtp"`; unset means `"smtp"` when `host` is set.
    pub provider: Option<EmailProvider>,
    /// `provider = "smtp"` only: the relay's host name.
    pub host: Option<String>,
    /// `provider = "smtp"` only: the relay's port; 465, 587 or 25 by `tls` when unset.
    pub port: Option<u16>,
    /// `provider = "smtp"` only: `"implicit"` when unset.
    pub tls: Option<EmailTls>,
    /// The mailbox mail is sent from: `addr` or `Name <addr>`.
    pub from: Option<String>,
    /// `provider = "smtp"` only: the SMTP AUTH username; omit for a relay with no auth.
    pub username: Option<String>,
    /// How long one send may take, in seconds; 30 when unset, 1 to 600.
    pub timeout_secs: Option<u64>,
}

/// A terminal colour theme, by name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeName {
    Dark,
    Light,
    DarkDaltonized,
    LightDaltonized,
    #[default]
    DarkAnsi,
    LightAnsi,
}

/// The input-box editing mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum EditorMode {
    #[default]
    Emacs,
    Vim,
}

impl EditorMode {
    pub fn as_str(self) -> &'static str {
        match self {
            EditorMode::Emacs => "emacs",
            EditorMode::Vim => "vim",
        }
    }

    pub fn parse(name: &str) -> Option<EditorMode> {
        match name {
            "emacs" => Some(EditorMode::Emacs),
            "vim" => Some(EditorMode::Vim),
            _ => None,
        }
    }
}

/// How the terminal UI signals that a prompt is waiting for an answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum NotifyMethod {
    #[default]
    Bell,
    Osc9,
    Osc777,
    Off,
}

impl NotifyMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            NotifyMethod::Bell => "bell",
            NotifyMethod::Osc9 => "osc9",
            NotifyMethod::Osc777 => "osc777",
            NotifyMethod::Off => "off",
        }
    }
}

impl ThemeName {
    pub const ALL: [ThemeName; 6] = [
        ThemeName::DarkAnsi,
        ThemeName::LightAnsi,
        ThemeName::Dark,
        ThemeName::Light,
        ThemeName::DarkDaltonized,
        ThemeName::LightDaltonized,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ThemeName::Dark => "dark",
            ThemeName::Light => "light",
            ThemeName::DarkDaltonized => "dark-daltonized",
            ThemeName::LightDaltonized => "light-daltonized",
            ThemeName::DarkAnsi => "dark-ansi",
            ThemeName::LightAnsi => "light-ansi",
        }
    }

    pub fn parse(name: &str) -> Option<ThemeName> {
        ThemeName::ALL.into_iter().find(|t| t.as_str() == name)
    }
}

/// `[tui]`: terminal preferences.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TuiSection {
    pub theme: Option<ThemeName>,
    pub screen_reader: Option<bool>,
    /// Show the model's reasoning in the transcript (default true).
    pub show_reasoning: Option<bool>,
    pub editor_mode: Option<EditorMode>,
    /// How a pending approval or question is signalled (default bell).
    pub notify: Option<NotifyMethod>,
    /// Show a model-proposed next prompt as ghost text in the empty input after a turn
    /// (default false).
    pub prompt_suggestions: Option<bool>,
    /// Show the most recent history entry that extends what is typed as ghost text (default
    /// true).
    pub history_completion: Option<bool>,
}

/// One `[env]` value. Its `Debug` is redacted so a stray `{config:?}` cannot put a proxy password
/// in a log or panic message, and its `Deserialize` accepts only strings with a fixed error text
/// because toml would otherwise quote the offending value (`invalid type: integer `12345``).
#[derive(Clone, PartialEq, Eq, JsonSchema)]
#[schemars(with = "String")]
pub struct EnvValue(String);

impl EnvValue {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for EnvValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EnvValue(<redacted>)")
    }
}

const ENV_VALUE_NOT_STRING: &str = "environment values must be strings";

impl<'de> Deserialize<'de> for EnvValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = EnvValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(ENV_VALUE_NOT_STRING)
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<EnvValue, E> {
                Ok(EnvValue(v.to_string()))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<EnvValue, E> {
                Ok(EnvValue(v))
            }

            // Every non-string visit falls back to the default impl, which formats the value
            // into the message; override the ones TOML can produce.
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<EnvValue, E> {
                Err(E::custom(ENV_VALUE_NOT_STRING))
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<EnvValue, E> {
                Err(E::custom(ENV_VALUE_NOT_STRING))
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<EnvValue, E> {
                Err(E::custom(ENV_VALUE_NOT_STRING))
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<EnvValue, E> {
                Err(E::custom(ENV_VALUE_NOT_STRING))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<EnvValue, A::Error> {
                Err(serde::de::Error::custom(ENV_VALUE_NOT_STRING))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, _: A) -> Result<EnvValue, A::Error> {
                Err(serde::de::Error::custom(ENV_VALUE_NOT_STRING))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// One settings file, exactly as written.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub tui: Option<TuiSection>,
    pub accounts: Option<BTreeMap<String, Account>>,
    pub network: Option<NetworkSection>,
    pub model: Option<ModelSection>,
    pub models: Option<ModelsSection>,
    pub guardian: Option<GuardianSection>,
    pub permissions: Option<PermissionsSection>,
    pub hooks: Option<HooksSection>,
    pub mcp: Option<McpSection>,
    pub lsp: Option<LspSection>,
    pub auto_mode: Option<AutoModeSection>,
    pub agents: Option<AgentsSection>,
    pub context: Option<ContextSection>,
    pub schedule: Option<ScheduleSection>,
    pub memory: Option<MemorySection>,
    pub checkpoints: Option<CheckpointsSection>,
    pub plugins: Option<PluginsSection>,
    pub updates: Option<UpdatesSection>,
    pub goal: Option<GoalSection>,
    pub retry: Option<RetrySection>,
    pub afk: Option<AfkSection>,
    pub headless: Option<HeadlessSection>,
    pub shell: Option<ShellSection>,
    pub shell_preclassifier: Option<ShellPreclassifierSection>,
    pub statusline: Option<StatuslineSection>,
    pub feedback: Option<FeedbackSection>,
    pub remote: Option<RemoteSection>,
    pub telemetry: Option<TelemetrySection>,
    pub websearch: Option<WebsearchSection>,
    pub email: Option<EmailSection>,
    pub env: Option<BTreeMap<String, EnvValue>>,
    pub keybindings: Option<BTreeMap<String, String>>,
}
