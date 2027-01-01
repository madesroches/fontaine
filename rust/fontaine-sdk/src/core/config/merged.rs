use super::composition::{
    CompositionRead, DEFAULT_HF_TOKEN_ENV, DEFAULT_SCREEN_TIMEOUT_MS, Guardian, GuardianComposition,
};
use super::settings::{
    AgentType, AgentsSection, AutoModeSection, CheckpointsSection, DraftsMode, EditorMode,
    EmailProvider, EmailSection, EmailTls, GoalSection, GuardianProfile, GuardianSection,
    HeadlessSection, Hook, HookEvent, HooksSection, LspTable, NativeSearch, NotifyMethod,
    OnUsageLimit, PermissionsSection, RemoteRelay, RetrySection, Scanner, Settings,
    StatuslineSection, TelemetryBackend, TelemetrySection, ThemeName, ToolSearch, TuiSection,
    WebsearchBackend, WebsearchSection,
};
use super::{Column, Config, MainSource, Origin, PermissionMode, Slot, USER_FILE};
use crate::core::permission_rules::RuleSource;
use crate::core::permission_rules::SourcedRule;
use crate::core::permission_rules::parse_rule;
use crate::core::plugins::{PluginContributions, PluginError, plugin_origin};
use crate::tools::tls::NetworkSettings;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Permissions {
    /// The mode a session starts in; unset leaves the choice to the surface (the interactive UI
    /// starts in `auto`, a headless run in `manual`).
    pub default_mode: Option<PermissionMode>,
    pub deny: Vec<SourcedRule>,
    pub ask: Vec<SourcedRule>,
    pub allow: Vec<SourcedRule>,
    pub additional_directories: Vec<String>,
    /// In `auto`, edits to any file in the primary root skip the guardian, whether or not git
    /// tracks it.
    pub auto_tracked_edits: bool,
    /// In `auto`, file-tool writes inside the session scratch directory skip the guardian.
    pub auto_scratch_writes: bool,
    /// In `auto`, a fully parsed in-root shell edit, deletion of files or local git step skips the
    /// guardian.
    pub auto_shell_edits: bool,
}

/// The merged hooks, one list per event.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hooks(BTreeMap<HookEvent, Vec<Hook>>);

impl Hooks {
    pub fn get(&self, event: HookEvent) -> &[Hook] {
        self.0.get(&event).map_or(&[], Vec::as_slice)
    }

    pub fn list_mut(&mut self, event: HookEvent) -> &mut Vec<Hook> {
        self.0.entry(event).or_default()
    }

    /// Every event in declaration order, with its hooks (possibly none).
    pub fn iter(&self) -> impl Iterator<Item = (HookEvent, &[Hook])> {
        HookEvent::ALL.into_iter().map(|e| (e, self.get(e)))
    }

    /// Every hook of every event.
    pub fn all(&self) -> impl Iterator<Item = &Hook> {
        self.0.values().flatten()
    }

    pub fn len(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Appends another set's hooks, event by event.
    pub fn extend(&mut self, other: Hooks) {
        for (event, hooks) in other.0 {
            self.0.entry(event).or_default().extend(hooks);
        }
    }

    /// Keeps the hooks `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(HookEvent, &Hook) -> bool) {
        for (event, hooks) in &mut self.0 {
            hooks.retain(|hook| keep(*event, hook));
        }
    }

    /// Visits every hook mutably.
    pub fn for_each_mut(&mut self, mut f: impl FnMut(&mut Hook)) {
        self.0.values_mut().flatten().for_each(&mut f);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AutoMode {
    pub environment: Vec<String>,
    pub allow: Vec<String>,
    pub soft_deny: Vec<String>,
    pub hard_deny: Vec<String>,
    /// Whether an `auto` session without stored project facts warns to run the setup command.
    pub setup_reminder: bool,
    /// Days after which a recorded `public` repository visibility stops counting; unset keeps it
    /// until setup is rerun.
    pub fact_expiry_days: Option<u32>,
}

impl Default for AutoMode {
    fn default() -> Self {
        AutoMode {
            environment: Vec::new(),
            allow: Vec::new(),
            soft_deny: Vec::new(),
            hard_deny: Vec::new(),
            setup_reminder: true,
            fact_expiry_days: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agents {
    pub max_parallel: u32,
    pub subagent_token_budget: Option<u64>,
    pub subagent_cost_budget_usd: Option<f64>,
    pub session_token_budget: Option<u64>,
    pub session_cost_budget_usd: Option<f64>,
    /// The task boards and their quality hooks. Idling and waking do not depend on it.
    pub teams: bool,
    pub types: BTreeMap<String, AgentType>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Telemetry {
    pub enabled: bool,
    pub backend: TelemetryBackend,
    pub endpoint: Option<String>,
    pub api_key_env: Option<String>,
    pub traces: bool,
    pub log_user_prompts: bool,
    pub log_assistant_responses: bool,
    pub log_tool_details: bool,
    pub log_tool_content: bool,
    pub content_max_bytes: u64,
    pub resource_attributes: BTreeMap<String, String>,
}

impl Telemetry {
    /// Whether any prompt, response or tool content may be recorded on spans.
    pub fn records_content(&self) -> bool {
        self.enabled
            && (self.log_user_prompts
                || self.log_assistant_responses
                || self.log_tool_details
                || self.log_tool_content)
    }
}

/// The merged `[websearch]` section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Websearch {
    /// `None`: the default, a SearXNG container when a runtime is installed.
    pub backend: Option<WebsearchBackend>,
    pub base_url: Option<String>,
    pub command: Option<Vec<String>>,
    pub startup_timeout_secs: Option<u64>,
    pub native: NativeSearch,
    pub api_key_env: Option<String>,
    pub max_results: u32,
    pub timeout_secs: u64,
}

/// The merged `[email]` section. `Default` is no `[email]` table at all: no checks, no tool.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Email {
    /// Whether any layer wrote the table; without it there is no `send_email` tool.
    pub present: bool,
    pub provider: Option<EmailProvider>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub tls: Option<EmailTls>,
    pub from: Option<String>,
    pub username: Option<String>,
    pub timeout_secs: Option<u64>,
}

/// How long one send may take when `timeout_secs` is unset.
pub const DEFAULT_EMAIL_TIMEOUT_SECS: u64 = 30;
/// The longest `timeout_secs` accepted.
pub const MAX_EMAIL_TIMEOUT_SECS: u64 = 600;

impl Email {
    /// The provider that applies: `provider`, else `smtp` when `host` is set.
    pub fn provider(&self) -> Option<EmailProvider> {
        match self.provider {
            Some(provider) => Some(provider),
            None if self.host.is_some() => Some(EmailProvider::Smtp),
            None => None,
        }
    }

    /// The encryption mode that applies; `implicit` when unset.
    pub fn tls(&self) -> EmailTls {
        self.tls.unwrap_or(EmailTls::Implicit)
    }

    /// The relay port that applies: `port`, else the one `tls` defaults to.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or_else(|| self.tls().default_port())
    }

    /// The send timeout that applies, in seconds.
    pub fn timeout_secs(&self) -> u64 {
        self.timeout_secs
            .unwrap_or(DEFAULT_EMAIL_TIMEOUT_SECS)
            .clamp(1, MAX_EMAIL_TIMEOUT_SECS)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// Tokens of conversation above which compaction runs, when lower than the model's own
    /// threshold.
    pub autocompact_window: Option<u64>,
}

pub const DEFAULT_GOAL_MAX_TURNS: u32 = 50;
pub(super) const MAX_GOAL_TURNS: u32 = 1000;
/// 30 days; a bound that catches a typo, not a limit anyone needs.
pub(super) const MAX_GOAL_DURATION_SECS: u64 = 30 * 86_400;
const DEFAULT_GOAL_CHECKIN_MINUTES: u32 = 30;
pub(super) const MAX_GOAL_CHECKIN_MINUTES: u32 = 1440;
pub(super) const MAX_RETRY_COUNT: u32 = 10;
/// A full day; keeps `Instant + Duration` far from overflow.
pub(super) const MAX_SHELL_TIMEOUT_SECS: u64 = 86_400;
const DEFAULT_SHELL_MAX_TIMEOUT_SECS: u64 = 600;

/// The merged `[schedule]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    /// Whether the scheduling tools and `/loop` are available.
    pub enabled: bool,
}

/// The merged `[checkpoints]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Checkpoints {
    /// Whether `write` and `edit` save the file's pre-image for `/rewind`.
    pub enabled: bool,
    /// A file larger than this is not saved.
    pub max_file_bytes: u64,
    /// Once the session's saved pre-images reach this many bytes, later files are not saved.
    pub max_session_bytes: u64,
}

impl Default for Checkpoints {
    fn default() -> Self {
        Checkpoints {
            enabled: true,
            max_file_bytes: DEFAULT_CHECKPOINT_FILE_BYTES,
            max_session_bytes: DEFAULT_CHECKPOINT_SESSION_BYTES,
        }
    }
}

pub const DEFAULT_CHECKPOINT_FILE_BYTES: u64 = 10 * 1024 * 1024;
pub const DEFAULT_CHECKPOINT_SESSION_BYTES: u64 = 256 * 1024 * 1024;

/// The merged `[plugins]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Plugins {
    /// Whether registered marketplaces and installed plugins update themselves at interactive
    /// start.
    pub auto_update: bool,
}

impl Default for Plugins {
    fn default() -> Self {
        Plugins { auto_update: true }
    }
}

/// The merged `[updates]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Updates {
    /// Whether an install made by a Fontaine installer replaces itself in the background at
    /// interactive start.
    pub auto_update: bool,
    /// Whether an interactive start asks the release pointer whether a newer build is published.
    pub check: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Updates {
            auto_update: true,
            check: true,
        }
    }
}

/// The merged `[memory]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Memory {
    /// Whether the agent may save notes to the per-project memory store and the store's index
    /// loads into each session.
    pub auto: bool,
}

/// The merged `[goal]` section: what bounds an unattended stretch of goal turns.
#[derive(Clone, Debug, PartialEq)]
pub struct Goal {
    /// Goal turns in one unattended stretch.
    pub max_turns: u32,
    /// Spend of one unattended stretch; unset is no cost bound.
    pub max_cost_usd: Option<f64>,
    /// Tokens of one unattended stretch, priced or not; unset is no bound.
    pub max_tokens: Option<u64>,
    /// Wall-clock seconds of one unattended stretch; unset is no bound.
    pub max_duration_secs: Option<u64>,
    /// Minutes background work keeps the goal waiting before the model is asked to check on it;
    /// 0 turns the check-ins off, and the work still defers evaluation.
    pub checkin_minutes: u32,
}

/// The merged `[retry]` section: how a failed model call is tried again.
#[derive(Clone, Debug, PartialEq)]
pub struct Retry {
    pub max_retries: u32,
    pub base_delay_ms: u64,
    pub max_delay_secs: u64,
    pub max_total_delay_secs: u64,
}

impl Default for Retry {
    fn default() -> Self {
        let d = crate::core::retry::RetryPolicy::default();
        Retry {
            max_retries: d.max_retries,
            base_delay_ms: d.base_delay.as_millis() as u64,
            max_delay_secs: d.max_delay.as_secs(),
            max_total_delay_secs: d.max_total_delay.as_secs(),
        }
    }
}

impl Retry {
    pub fn policy(&self) -> crate::core::retry::RetryPolicy {
        let base_delay = std::time::Duration::from_millis(self.base_delay_ms);
        crate::core::retry::RetryPolicy {
            max_retries: self.max_retries,
            base_delay,
            // Two files may each be valid alone and cross once merged; the cap never undercuts
            // the base.
            max_delay: std::time::Duration::from_secs(self.max_delay_secs).max(base_delay),
            max_total_delay: std::time::Duration::from_secs(self.max_total_delay_secs),
        }
    }
}

/// The merged `[afk]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Afk {
    /// What the user file, `--settings` or `--afk-temperature-ceiling` set, or the default.
    pub temperature_ceiling: f64,
    /// The lowest value a project file asked for. A repository can lower the ceiling but never
    /// raise it, and which file is read first does not matter.
    pub ceiling_project_cap: Option<f64>,
}

impl Afk {
    /// The temperature at which a stretch stops.
    pub fn ceiling(&self) -> f64 {
        self.ceiling_project_cap
            .map_or(self.temperature_ceiling, |cap| {
                cap.min(self.temperature_ceiling)
            })
    }
}

/// The merged `[headless]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Headless {
    /// The longest a `-p` run waits for a spent usage window.
    pub max_usage_wait_secs: u64,
    pub on_usage_limit: OnUsageLimit,
    /// Whether a `-p` run skips project executables unless the workspace was trusted in the TUI.
    pub require_trust: bool,
}

/// How long a `-p` run waits for a spent usage window unless told otherwise: longer than one
/// five-hour window.
pub const DEFAULT_MAX_USAGE_WAIT_SECS: u64 = 6 * 60 * 60;
/// The longest wait a configured cap may ask for, so adding it to a clock cannot overflow.
pub const MAX_USAGE_WAIT_SECS: u64 = 365 * 24 * 60 * 60;

/// The merged `[shell]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Shell {
    /// The ceiling on a model-requested `shell` timeout, in seconds.
    pub max_timeout_secs: u64,
}

/// The merged `[mcp]` settings beside the server table.
#[derive(Clone, Debug, PartialEq)]
pub struct Mcp {
    pub tool_search: ToolSearch,
    /// Whether an `anthropic` account loads deferred tools through the API's own tool loading,
    /// which keeps the prompt cache across a load.
    pub native_tool_search: bool,
}

impl Default for Mcp {
    fn default() -> Self {
        Mcp {
            tool_search: ToolSearch::default(),
            native_tool_search: true,
        }
    }
}

/// The merged `[feedback]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Feedback {
    pub drafts: DraftsMode,
}

/// The merged `[remote]` section.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Remote {
    pub relay: RemoteRelay,
}

/// The merged `[statusline]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Statusline {
    pub command: Option<String>,
    /// Inline Rune source that renders the status bar's line; the embedded default renders it
    /// when unset.
    pub script: Option<String>,
    pub refresh_interval_secs: Option<u64>,
}

/// The merged `[tui]` section.
#[derive(Clone, Debug, PartialEq)]
pub struct Tui {
    pub theme: ThemeName,
    pub screen_reader: Option<bool>,
    pub show_reasoning: bool,
    pub editor_mode: EditorMode,
    pub notify: NotifyMethod,
    pub prompt_suggestions: bool,
    pub history_completion: bool,
}

impl Config {
    /// The language servers of this session and which one handles each extension. The first
    /// server to name an extension keeps it (the user's, in name order, then plugins' in
    /// install order); a later claimant is reported.
    pub fn lsp_table(&self) -> LspTable {
        let mut table = LspTable::default();
        let all = self
            .lsp_servers
            .iter()
            .map(|(name, server)| (name.clone(), server.clone()))
            .chain(self.plugin_lsp_servers.iter().cloned());
        for (name, server) in all {
            for extension in server.extension_to_language.keys() {
                let key = extension.to_ascii_lowercase();
                match table.claims.entry(key) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(name.clone());
                    }
                    std::collections::btree_map::Entry::Occupied(claimed) => {
                        if *claimed.get() == name {
                            continue;
                        }
                        table.warnings.push(format!(
                            "LSP server \"{name}\" is not used for {extension} files"
                        ));
                    }
                }
            }
            table.servers.push((name, server));
        }
        table
    }
}

impl Config {
    /// The environment and rule lists a session hands the guardian: the configured `[auto_mode]`
    /// entries after `$defaults` splicing and the tighten-only rules.
    pub fn effective_auto_mode(
        &self,
    ) -> (
        crate::guardian::EnvironmentConfig,
        crate::guardian::RuleConfig,
    ) {
        let auto_mode = &self.auto_mode;
        let mut hard_deny = auto_mode.hard_deny.clone();
        hard_deny.extend(self.plugin_hard_deny.iter().cloned());
        let mut soft_deny = auto_mode.soft_deny.clone();
        soft_deny.extend(self.plugin_soft_deny.iter().cloned());
        (
            crate::guardian::EnvironmentConfig::expand(&auto_mode.environment),
            crate::guardian::RuleConfig::expand(&hard_deny, &soft_deny, &auto_mode.allow),
        )
    }

    pub fn defaults(workspace: PathBuf) -> Self {
        Config {
            workspace,
            scopes: Vec::new(),
            sources: BTreeMap::new(),
            accounts: BTreeMap::new(),
            shadowed_accounts: Default::default(),
            network: NetworkSettings::default(),
            model: None,
            roles: BTreeMap::new(),
            main_source: MainSource::Unset,
            effort: None,
            max_output_tokens: None,
            guardian: Guardian {
                model: None,
                profile: GuardianProfile::Full,
                timeout_secs: 30,
                confidence_threshold: 0.7,
                cache: true,
                scanner: Scanner::Off,
                scanner_command: None,
                scanner_model_path: None,
                scanner_hf_token_env: DEFAULT_HF_TOKEN_ENV.to_string(),
                composition: None,
                composition_shadow_forced: false,
            },
            permissions: Permissions {
                default_mode: None,
                deny: Vec::new(),
                ask: Vec::new(),
                allow: Vec::new(),
                additional_directories: Vec::new(),
                auto_tracked_edits: true,
                auto_scratch_writes: true,
                auto_shell_edits: true,
            },
            hooks: Hooks::default(),
            mcp_servers: BTreeMap::new(),
            mcp_origins: BTreeMap::new(),
            warnings: Vec::new(),
            lsp_servers: BTreeMap::new(),
            plugin_lsp_servers: Vec::new(),
            auto_mode: AutoMode::default(),
            plugin_hard_deny: Vec::new(),
            plugin_soft_deny: Vec::new(),
            agents: Agents {
                max_parallel: 4,
                subagent_token_budget: None,
                subagent_cost_budget_usd: None,
                session_token_budget: None,
                session_cost_budget_usd: None,
                teams: true,
                types: BTreeMap::new(),
            },
            context: Context::default(),
            schedule: Schedule { enabled: true },
            memory: Memory { auto: true },
            checkpoints: Checkpoints::default(),
            plugins: Plugins::default(),
            updates: Updates::default(),
            goal: Goal {
                max_turns: DEFAULT_GOAL_MAX_TURNS,
                max_cost_usd: None,
                max_tokens: None,
                max_duration_secs: None,
                checkin_minutes: DEFAULT_GOAL_CHECKIN_MINUTES,
            },
            retry: Retry::default(),
            afk: Afk {
                temperature_ceiling: crate::guardian::temperature::DEFAULT_CEILING,
                ceiling_project_cap: None,
            },
            headless: Headless {
                max_usage_wait_secs: DEFAULT_MAX_USAGE_WAIT_SECS,
                on_usage_limit: OnUsageLimit::default(),
                require_trust: false,
            },
            shell: Shell {
                max_timeout_secs: DEFAULT_SHELL_MAX_TIMEOUT_SECS,
            },
            shell_preclassifier_allow_extra: Vec::new(),
            statusline: Statusline {
                command: None,
                script: None,
                refresh_interval_secs: None,
            },
            feedback: Feedback {
                drafts: DraftsMode::default(),
            },
            remote: Remote::default(),
            mcp: Mcp::default(),
            tui: Tui {
                theme: ThemeName::default(),
                screen_reader: None,
                show_reasoning: true,
                editor_mode: EditorMode::default(),
                notify: NotifyMethod::default(),
                prompt_suggestions: false,
                history_completion: true,
            },
            telemetry: Telemetry {
                enabled: false,
                backend: TelemetryBackend::Micromegas,
                endpoint: None,
                api_key_env: None,
                traces: true,
                log_user_prompts: false,
                log_assistant_responses: false,
                log_tool_details: false,
                log_tool_content: false,
                content_max_bytes: 61_440,
                resource_attributes: BTreeMap::new(),
            },
            websearch: Websearch {
                backend: None,
                base_url: None,
                command: None,
                startup_timeout_secs: None,
                native: NativeSearch::Auto,
                api_key_env: None,
                max_results: 10,
                timeout_secs: 30,
            },
            email: Email::default(),
            env: BTreeMap::new(),
            keybindings: BTreeMap::new(),
        }
    }

    /// Applies one layer on top of what is already merged: scalars override, lists union,
    /// named table entries are replaced whole, map-valued keys merge per key.
    pub(super) fn apply(&mut self, s: &Settings, slot: Slot, column: Column) {
        let origin = Origin {
            slot,
            user_trust: column != Column::Project,
        };
        for (name, account) in s.accounts.iter().flatten() {
            if self
                .accounts
                .insert(name.clone(), account.clone())
                .is_some()
            {
                self.shadowed_accounts.insert(name.clone());
            }
        }
        if let Some(network) = &s.network {
            self.network = self.network.overlaid_by(&network.settings());
        }
        if let Some(tui) = &s.tui {
            self.apply_tui(tui);
        }
        self.apply_model(s);
        if let Some(g) = &s.guardian {
            self.apply_guardian(g, column);
        }
        if let Some(p) = &s.permissions {
            self.apply_permissions(p, slot);
        }
        if let Some(h) = &s.hooks {
            self.apply_hooks(h, origin);
        }
        self.apply_mcp(s, origin);
        for (name, server) in s.lsp.iter().flat_map(|l| l.servers.iter().flatten()) {
            self.lsp_servers.insert(name.clone(), server.clone());
        }
        if let Some(a) = &s.auto_mode {
            self.apply_auto_mode(a);
        }
        if let Some(a) = &s.agents {
            self.apply_agents(a);
        }
        if let Some(v) = s.context.as_ref().and_then(|c| c.autocompact_window) {
            self.context.autocompact_window = Some(v);
        }
        if let Some(v) = s.schedule.as_ref().and_then(|c| c.enabled) {
            self.schedule.enabled = v;
        }
        if let Some(v) = s.memory.as_ref().and_then(|c| c.auto) {
            self.memory.auto = v;
        }
        if let Some(c) = &s.checkpoints {
            self.apply_checkpoints(c);
        }
        if let Some(v) = s.plugins.as_ref().and_then(|c| c.auto_update) {
            self.plugins.auto_update = v;
        }
        if let Some(v) = s.updates.as_ref().and_then(|c| c.auto_update) {
            self.updates.auto_update = v;
        }
        if let Some(v) = s.updates.as_ref().and_then(|c| c.check) {
            self.updates.check = v;
        }
        if let Some(g) = &s.goal {
            self.apply_goal(g);
        }
        if let Some(r) = &s.retry {
            self.apply_retry(r);
        }
        self.apply_afk(s, column);
        if let Some(h) = &s.headless {
            self.apply_headless(h);
        }
        if let Some(v) = s.shell.as_ref().and_then(|sh| sh.max_timeout_secs) {
            self.shell.max_timeout_secs = v;
        }
        if let Some(sp) = &s.shell_preclassifier {
            union(
                &mut self.shell_preclassifier_allow_extra,
                sp.allow_extra.as_deref(),
            );
        }
        if let Some(v) = s.feedback.as_ref().and_then(|f| f.drafts) {
            self.feedback.drafts = v;
        }
        if let Some(v) = s.remote.as_ref().and_then(|r| r.relay) {
            self.remote.relay = v;
        }
        if let Some(sl) = &s.statusline {
            self.apply_statusline(sl);
        }
        if let Some(tel) = &s.telemetry {
            self.apply_telemetry(tel);
        }
        if let Some(web) = &s.websearch {
            self.apply_websearch(web);
        }
        if let Some(email) = &s.email {
            self.apply_email(email);
        }
        self.apply_env(s);
        self.apply_keybindings(s);
    }

    fn apply_tui(&mut self, tui: &TuiSection) {
        if let Some(v) = tui.theme {
            self.tui.theme = v;
        }
        if let Some(v) = tui.screen_reader {
            self.tui.screen_reader = Some(v);
        }
        if let Some(v) = tui.show_reasoning {
            self.tui.show_reasoning = v;
        }
        if let Some(v) = tui.editor_mode {
            self.tui.editor_mode = v;
        }
        if let Some(v) = tui.notify {
            self.tui.notify = v;
        }
        if let Some(v) = tui.prompt_suggestions {
            self.tui.prompt_suggestions = v;
        }
        if let Some(v) = tui.history_completion {
            self.tui.history_completion = v;
        }
    }

    fn apply_guardian(&mut self, g: &GuardianSection, column: Column) {
        let t = &mut self.guardian;
        if let Some(v) = &g.model {
            t.model = Some(v.clone());
        }
        if let Some(v) = g.profile {
            t.profile = v;
        }
        if let Some(v) = g.timeout_secs {
            t.timeout_secs = v;
        }
        if let Some(v) = g.confidence_threshold {
            t.confidence_threshold = v;
        }
        if let Some(v) = g.cache {
            t.cache = v;
        }
        if let Some(v) = g.scanner {
            t.scanner = v;
        }
        if let Some(v) = &g.scanner_command {
            t.scanner_command = Some(v.clone());
        }
        if let Some(v) = &g.scanner_model_path {
            t.scanner_model_path = Some(v.clone());
        }
        if let Some(v) = &g.scanner_hf_token_env {
            t.scanner_hf_token_env = v.clone();
        }
        if let Some(composition) = &g.composition {
            if column != Column::User && composition.shadow == Some(true) {
                t.composition_shadow_forced = true;
            }
            if composition.loosens() {
                let merged = t.composition.get_or_insert_with(|| GuardianComposition {
                    preset: None,
                    script: None,
                    script_source: None,
                    model: None,
                    shadow: true,
                    timeout_ms: DEFAULT_SCREEN_TIMEOUT_MS,
                    params: BTreeMap::new(),
                    reads: BTreeMap::new(),
                });
                if let Some(v) = &composition.preset {
                    merged.preset = Some(v.clone());
                }
                if let Some(v) = &composition.script {
                    merged.script = Some(v.clone());
                }
                if let Some(v) = &composition.model {
                    merged.model = Some(v.clone());
                }
                if let Some(v) = composition.timeout_ms {
                    merged.timeout_ms = v;
                }
                if let Some(v) = composition.shadow {
                    merged.shadow = v;
                }
                if let Some(v) = &composition.params {
                    merged.params = v.clone();
                }
                if let Some(v) = &composition.reads {
                    merged.reads = v
                        .iter()
                        .map(|(name, read)| {
                            (
                                name.clone(),
                                CompositionRead {
                                    model: read.model.clone(),
                                    prompt: read.prompt.unwrap_or_default(),
                                    question: read.question.unwrap_or_default(),
                                },
                            )
                        })
                        .collect();
                }
            }
        }
    }

    fn apply_permissions(&mut self, p: &PermissionsSection, slot: Slot) {
        let t = &mut self.permissions;
        if let Some(v) = p.default_mode {
            t.default_mode = Some(v);
        }
        let source = RuleSource::Config(slot);
        union_rules(&mut t.deny, p.deny.as_deref(), source);
        union_rules(&mut t.ask, p.ask.as_deref(), source);
        union_rules(&mut t.allow, p.allow.as_deref(), source);
        union(
            &mut t.additional_directories,
            p.additional_directories.as_deref(),
        );
        if let Some(v) = p.auto_tracked_edits {
            t.auto_tracked_edits = v;
        }
        if let Some(v) = p.auto_scratch_writes {
            t.auto_scratch_writes = v;
        }
        if let Some(v) = p.auto_shell_edits {
            t.auto_shell_edits = v;
        }
    }

    fn apply_hooks(&mut self, h: &HooksSection, origin: Origin) {
        for (event, hooks) in &h.0 {
            union_hooks(self.hooks.list_mut(*event), Some(hooks), origin);
        }
    }

    fn apply_auto_mode(&mut self, a: &AutoModeSection) {
        let t = &mut self.auto_mode;
        union(&mut t.environment, a.environment.as_deref());
        union(&mut t.allow, a.allow.as_deref());
        union(&mut t.soft_deny, a.soft_deny.as_deref());
        union(&mut t.hard_deny, a.hard_deny.as_deref());
        if let Some(v) = a.setup_reminder {
            t.setup_reminder = v;
        }
        if let Some(v) = a.fact_expiry_days {
            t.fact_expiry_days = Some(v);
        }
    }

    fn apply_agents(&mut self, a: &AgentsSection) {
        let t = &mut self.agents;
        if let Some(v) = a.max_parallel {
            t.max_parallel = v;
        }
        if let Some(v) = a.subagent_token_budget {
            t.subagent_token_budget = Some(v);
        }
        if let Some(v) = a.subagent_cost_budget_usd {
            t.subagent_cost_budget_usd = Some(v);
        }
        if let Some(v) = a.session_token_budget {
            t.session_token_budget = Some(v);
        }
        if let Some(v) = a.session_cost_budget_usd {
            t.session_cost_budget_usd = Some(v);
        }
        if let Some(v) = a.teams {
            t.teams = v;
        }
        for (name, ty) in a.types.iter().flatten() {
            t.types.insert(name.clone(), ty.clone());
        }
    }

    fn apply_checkpoints(&mut self, c: &CheckpointsSection) {
        if let Some(v) = c.enabled {
            self.checkpoints.enabled = v;
        }
        if let Some(v) = c.max_file_bytes {
            self.checkpoints.max_file_bytes = v;
        }
        if let Some(v) = c.max_session_bytes {
            self.checkpoints.max_session_bytes = v;
        }
    }

    fn apply_goal(&mut self, g: &GoalSection) {
        if let Some(v) = g.max_turns {
            self.goal.max_turns = v;
        }
        if let Some(v) = g.max_cost_usd {
            self.goal.max_cost_usd = Some(v);
        }
        if let Some(v) = g.max_tokens {
            self.goal.max_tokens = Some(v);
        }
        if let Some(v) = g.max_duration_secs {
            self.goal.max_duration_secs = Some(v);
        }
        if let Some(v) = g.checkin_minutes {
            self.goal.checkin_minutes = v;
        }
    }

    fn apply_retry(&mut self, r: &RetrySection) {
        if let Some(v) = r.max_retries {
            self.retry.max_retries = v;
        }
        if let Some(v) = r.base_delay_ms {
            self.retry.base_delay_ms = v;
        }
        if let Some(v) = r.max_delay_secs {
            self.retry.max_delay_secs = v;
        }
        if let Some(v) = r.max_total_delay_secs {
            self.retry.max_total_delay_secs = v;
        }
    }

    fn apply_headless(&mut self, h: &HeadlessSection) {
        if let Some(v) = h.max_usage_wait_secs {
            self.headless.max_usage_wait_secs = v;
        }
        if let Some(v) = h.on_usage_limit {
            self.headless.on_usage_limit = v;
        }
        if let Some(v) = h.require_trust {
            self.headless.require_trust = v;
        }
    }

    fn apply_statusline(&mut self, sl: &StatuslineSection) {
        if let Some(v) = &sl.command {
            self.statusline.command = Some(v.clone());
        }
        if let Some(v) = &sl.script {
            self.statusline.script = Some(v.clone());
        }
        if let Some(v) = sl.refresh_interval_secs {
            self.statusline.refresh_interval_secs = Some(v);
        }
    }

    fn apply_telemetry(&mut self, tel: &TelemetrySection) {
        let t = &mut self.telemetry;
        if let Some(v) = tel.enabled {
            t.enabled = v;
        }
        if let Some(v) = tel.backend {
            t.backend = v;
        }
        if let Some(v) = &tel.endpoint {
            t.endpoint = Some(v.clone());
        }
        if let Some(v) = &tel.api_key_env {
            t.api_key_env = Some(v.clone());
        }
        if let Some(v) = tel.traces {
            t.traces = v;
        }
        if let Some(v) = tel.log_user_prompts {
            t.log_user_prompts = v;
        }
        if let Some(v) = tel.log_assistant_responses {
            t.log_assistant_responses = v;
        }
        if let Some(v) = tel.log_tool_details {
            t.log_tool_details = v;
        }
        if let Some(v) = tel.log_tool_content {
            t.log_tool_content = v;
        }
        if let Some(v) = tel.content_max_bytes {
            t.content_max_bytes = v;
        }
        for (k, v) in tel.resource_attributes.iter().flatten() {
            t.resource_attributes.insert(k.clone(), v.clone());
        }
    }

    fn apply_websearch(&mut self, web: &WebsearchSection) {
        let w = &mut self.websearch;
        if let Some(v) = web.backend {
            w.backend = Some(v);
        }
        if let Some(v) = &web.base_url {
            w.base_url = Some(v.clone());
        }
        if let Some(v) = &web.command {
            w.command = Some(v.clone());
        }
        if let Some(v) = web.startup_timeout_secs {
            w.startup_timeout_secs = Some(v);
        }
        if let Some(v) = web.native {
            w.native = v;
        }
        if let Some(v) = &web.api_key_env {
            w.api_key_env = Some(v.clone());
        }
        if let Some(v) = web.max_results {
            w.max_results = v;
        }
        if let Some(v) = web.timeout_secs {
            w.timeout_secs = v;
        }
    }

    fn apply_email(&mut self, email: &EmailSection) {
        let e = &mut self.email;
        e.present = true;
        if let Some(v) = email.provider {
            e.provider = Some(v);
        }
        if let Some(v) = &email.host {
            e.host = Some(v.clone());
        }
        if let Some(v) = email.port {
            e.port = Some(v);
        }
        if let Some(v) = email.tls {
            e.tls = Some(v);
        }
        if let Some(v) = &email.from {
            e.from = Some(v.clone());
        }
        if let Some(v) = &email.username {
            e.username = Some(v.clone());
        }
        if let Some(v) = email.timeout_secs {
            e.timeout_secs = Some(v);
        }
    }

    fn apply_model(&mut self, s: &Settings) {
        if let Some(model) = s.model.as_ref().and_then(|m| m.model.clone()) {
            self.model = Some(model);
        }
        for (name, list) in s.models.iter().flat_map(|m| m.roles.iter().flatten()) {
            self.roles.insert(name.clone(), list.clone());
        }
        if let Some(effort) = s.model.as_ref().and_then(|m| m.effort) {
            self.effort = Some(effort);
        }
        if let Some(cap) = s.model.as_ref().and_then(|m| m.max_output_tokens) {
            self.max_output_tokens = Some(cap);
        }
    }

    fn apply_mcp(&mut self, s: &Settings, origin: Origin) {
        for (name, server) in s.mcp.iter().flat_map(|m| m.servers.iter().flatten()) {
            self.mcp_servers.insert(name.clone(), server.clone());
            self.mcp_origins.insert(name.clone(), origin);
        }
        if let Some(v) = s.mcp.as_ref().and_then(|m| m.tool_search) {
            self.mcp.tool_search = v;
        }
        if let Some(v) = s.mcp.as_ref().and_then(|m| m.native_tool_search) {
            self.mcp.native_tool_search = v;
        }
    }

    fn apply_afk(&mut self, s: &Settings, column: Column) {
        if let Some(v) = s.afk.as_ref().and_then(|afk| afk.temperature_ceiling) {
            if matches!(column, Column::Project | Column::ProjectLocal) {
                let cap = self.afk.ceiling_project_cap.map_or(v, |held| held.min(v));
                self.afk.ceiling_project_cap = Some(cap);
            } else {
                self.afk.temperature_ceiling = v;
            }
        }
    }

    fn apply_env(&mut self, s: &Settings) {
        for (k, v) in s.env.iter().flatten() {
            // Windows names are case-insensitive: `Path` from a higher scope replaces `PATH`.
            if cfg!(windows) {
                self.env
                    .retain(|existing, _| !existing.eq_ignore_ascii_case(k));
            }
            self.env.insert(k.clone(), v.clone());
        }
    }

    fn apply_keybindings(&mut self, s: &Settings) {
        for (k, v) in s.keybindings.iter().flatten() {
            // Spellings that parse to the same keystroke (`ctrl+t`, `Ctrl+T`) are one
            // binding: store the canonical form so a higher-precedence layer replaces the
            // entry instead of coexisting with it and winning by map iteration order.
            let canonical = crate::core::keybindings::parse_keystroke(k)
                .map(|stroke| stroke.format())
                .unwrap_or_else(|_| k.clone());
            self.keybindings.retain(|existing, _| {
                crate::core::keybindings::parse_keystroke(existing)
                    .map(|stroke| stroke.format())
                    .unwrap_or_else(|_| existing.clone())
                    != canonical
            });
            self.keybindings.insert(canonical, v.clone());
        }
    }
}

pub(crate) fn union<T: PartialEq + Clone>(target: &mut Vec<T>, items: Option<&[T]>) {
    for item in items.unwrap_or_default() {
        if !target.contains(item) {
            target.push(item.clone());
        }
    }
}

pub(crate) fn union_hooks(target: &mut Vec<Hook>, items: Option<&[Hook]>, origin: Origin) {
    // The same hook defined in several scopes is kept once, under the origin with more trust.
    let rank = |o: Origin| (o.user_trust, !o.is_project());
    for item in items.unwrap_or_default() {
        match target.iter_mut().find(|kept| *kept == item) {
            Some(kept) => {
                if origin.slot == Slot::Plugin {
                    // A plugin's hook identical to another scope's merges by attribution
                    // only: the kept origin stands, so stripping the plugin's hooks on a
                    // re-application never takes the other scope's hook with it.
                    if kept.plugin.is_none() {
                        kept.plugin = item.plugin.clone();
                    }
                } else if rank(origin) > rank(kept.origin) {
                    kept.origin = origin;
                    kept.plugin = item.plugin.clone();
                }
            }
            None => target.push(Hook {
                origin,
                ..item.clone()
            }),
        }
    }
}

impl Config {
    /// Merges plugin hooks, servers and deny/ask rules into the resolved configuration. Plugin
    /// entries only tighten: hooks carry `user_trust: false` so their `allow`/`retry` never
    /// counts, and servers start without the workspace-trust gate (install approved them). A
    /// composed server name that collides with a configured non-plugin server is an error naming
    /// the plugin. Re-applying replaces the previous plugin contributions, so the
    /// session-switch path, which reuses the already-resolved config, converges to the current
    /// registry rather than accumulating removed or changed plugins.
    pub fn apply_plugins(&mut self, plugins: &PluginContributions) -> Result<(), PluginError> {
        // Strip the previous application first: the session-switch path reuses the resolved
        // config, so a plugin removed, disabled or changed since the last application must not
        // leave its old hooks, servers or rules behind. A hook the plugin only lent its
        // attribution to (an identical hook of another scope) survives; its attribution is
        // cleared and the re-application below re-derives it.
        self.hooks
            .retain(|_, hook| hook.origin.slot != Slot::Plugin);
        self.hooks.for_each_mut(|hook| hook.plugin = None);
        let plugin_servers: BTreeSet<&str> = self
            .mcp_origins
            .iter()
            .filter(|(_, origin)| origin.slot == Slot::Plugin)
            .map(|(name, _)| name.as_str())
            .collect();
        self.mcp_servers
            .retain(|name, _| !plugin_servers.contains(name.as_str()));
        self.mcp_origins
            .retain(|_, origin| origin.slot != Slot::Plugin);
        self.plugin_lsp_servers = plugins.lsp_servers.clone();
        self.permissions
            .deny
            .retain(|entry| entry.source != RuleSource::Plugin);
        self.permissions
            .ask
            .retain(|entry| entry.source != RuleSource::Plugin);
        self.plugin_hard_deny = plugins.hard_deny.clone();
        self.plugin_soft_deny = plugins.soft_deny.clone();

        for name in plugins.servers.keys() {
            if self.mcp_servers.contains_key(name) {
                let plugin = plugins
                    .dirs
                    .iter()
                    .find(|dir| name.starts_with(&format!("plugin_{}_", dir.name)))
                    .map(|dir| dir.name.as_str())
                    .unwrap_or(name);
                return Err(PluginError::in_plugin(
                    plugin,
                    PathBuf::from(USER_FILE),
                    format!("its MCP server `{name}` collides with a configured non-plugin server"),
                ));
            }
        }
        let origin = plugin_origin();
        for (event, hooks) in plugins.hooks.iter() {
            union_hooks(self.hooks.list_mut(event), Some(hooks), origin);
        }
        for (name, server) in &plugins.servers {
            self.mcp_servers.insert(name.clone(), server.clone());
            self.mcp_origins.insert(name.clone(), origin);
        }
        for entry in &plugins.deny {
            if !self.permissions.deny.contains(entry) {
                self.permissions.deny.push(entry.clone());
            }
        }
        for entry in &plugins.ask {
            if !self.permissions.ask.contains(entry) {
                self.permissions.ask.push(entry.clone());
            }
        }
        Ok(())
    }
}

fn union_rules(target: &mut Vec<SourcedRule>, items: Option<&[String]>, source: RuleSource) {
    for text in items.unwrap_or_default() {
        // `validate_values` already parsed every rule of every layer before any is applied.
        let rule = SourcedRule::new(
            parse_rule(text).expect("rule validated before merge"),
            source,
        );
        if !target.contains(&rule) {
            target.push(rule);
        }
    }
}
