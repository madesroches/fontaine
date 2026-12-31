use super::composition::composition_params;
use super::merged::{
    MAX_EMAIL_TIMEOUT_SECS, MAX_GOAL_CHECKIN_MINUTES, MAX_GOAL_DURATION_SECS, MAX_GOAL_TURNS,
    MAX_RETRY_COUNT, MAX_SHELL_TIMEOUT_SECS, MAX_USAGE_WAIT_SECS,
};
use super::settings::{
    Account, ContextEditing, EmailSection, HandlerKind, Hook, MIN_OLLAMA_CONTEXT_TOKENS,
    MatcherKind, McpServer, Settings, WebsearchSection,
};
use super::{Column, ConfigError};
use crate::core::config_scope::check_scope;
use crate::core::permission_rules::RuleError;
use crate::core::permission_rules::parse_rule;
use crate::core::permission_rules::validate_mcp_name;
use crate::core::providers;
use crate::tools::names::is_builtin;
use crate::tools::names::is_mcp;
use crate::tools::tls::NetworkSettings;
use std::path::Path;

/// Fontaine's own variable namespace (`FONTAINE_SH_COMMAND`, `FONTAINE_PROJECT_DIR`).
const ENV_RESERVED_PREFIX: &str = "FONTAINE_";

/// Parses one settings file and runs every check that does not depend on the rest of the
/// environment: schema, per-scope key rules and value shapes. Phase-gated value rules and
/// env/credential resolution are left to [`super::load`].
pub fn parse_settings(text: &str, path: &Path, column: Column) -> Result<Settings, ConfigError> {
    parse_settings_with_hint(text, path, column, None).map(|(settings, _)| settings)
}

/// Schema and scope validation only; the entry point docs checks use.
pub fn validate_settings(text: &str, path: &Path, column: Column) -> Result<(), ConfigError> {
    parse_settings(text, path, column).map(|_| ())
}

pub(super) fn parse_settings_with_hint(
    text: &str,
    path: &Path,
    column: Column,
    hint: Option<&str>,
) -> Result<(Settings, toml::Table), ConfigError> {
    // toml's `Display` quotes the offending source line, which for an `[env]` entry would echo
    // a secret; report the position and toml's bare message instead.
    let settings: Settings = toml::from_str(text).map_err(|e| ConfigError::Parse {
        path: path.to_path_buf(),
        message: bare_toml_message(text, e.span(), e.message()),
    })?;
    let table: toml::Table = toml::from_str(text).expect("typed parse already accepted this text");
    if let Err((key, reason)) = check_scope(&table, column) {
        return Err(ConfigError::Scope {
            path: path.to_path_buf(),
            column,
            key,
            reason,
            hint: hint.map(str::to_string),
        });
    }
    validate_values(&settings, path)?;
    Ok((settings, table))
}

pub(crate) fn bare_toml_message(
    text: &str,
    span: Option<std::ops::Range<usize>>,
    message: &str,
) -> String {
    match span {
        Some(span) => {
            let (line, column) = line_col(text, span.start);
            format!("{line}:{column}: {message}")
        }
        None => message.to_string(),
    }
}

/// 1-based line and column of a byte offset.
fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let before = &text.as_bytes()[..offset.min(text.len())];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let column = before.len()
        - before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
        + 1;
    (line, column)
}

/// The shape of the entries of one model list: `<account>/<model>`, a role name or `$main`, and
/// `$guardian_default` alone where `allow_guardian_default` says it means something. Whether a
/// role or an account exists is checked against the merged config.
fn check_model_entries(entries: &[String], allow_guardian_default: bool) -> Result<(), String> {
    if entries.is_empty() {
        return Err("a model list names at least one model".to_string());
    }
    for entry in entries {
        if entry == "$main" || model_ref_ok(entry) {
            continue;
        }
        if entry == "$guardian_default" {
            if allow_guardian_default && entries.len() == 1 {
                continue;
            }
            return Err("`$guardian_default` stands alone in an agent type's `model`".to_string());
        }
        if entry.contains('/') {
            return Err(format!("`{entry}`: expected `<account>/<model>`"));
        }
        if let Err(message) = crate::agents::registry::valid_role_name(entry) {
            return Err(format!(
                "`{entry}` is neither `<account>/<model>` nor a role name ({message})"
            ));
        }
    }
    Ok(())
}

fn model_ref_ok(value: &str) -> bool {
    value
        .split_once('/')
        .is_some_and(|(account, model)| !account.is_empty() && !model.is_empty())
}

/// The shape rules for one account, shared by the settings loader and the accounts screen. The
/// error is the key under `accounts.` that is wrong, with what is wrong with it.
pub(crate) fn check_account(name: &str, account: &Account) -> Result<(), (String, String)> {
    if name.is_empty() || name.contains('/') {
        return Err((
            format!("accounts.{name}"),
            "account names are non-empty and contain no `/`".to_string(),
        ));
    }
    let provider = account.kind.provider();
    not_used(
        name,
        provider,
        &[
            ("wires", account.wires.is_some(), provider.accepts_wires()),
            (
                "model_facts",
                account.model_facts.is_some(),
                provider.accepts_model_facts(),
            ),
            (
                "prompt_caching",
                account.prompt_caching.is_some(),
                provider.accepts_prompt_caching(),
            ),
            (
                "cache_ttl",
                account.cache_ttl.is_some(),
                provider.accepts_prompt_caching(),
            ),
            (
                "context_editing",
                account.context_editing.is_some(),
                provider.accepts_context_editing(),
            ),
        ],
    )?;
    if let Some(editing) = &account.context_editing {
        check_context_editing(editing).map_err(|(key, message)| {
            (format!("accounts.{name}.context_editing.{key}"), message)
        })?;
    }
    not_used(
        name,
        provider,
        &[
            ("quota", account.quota.is_some(), provider.accepts_quota()),
            ("auth", account.auth.is_some(), provider.accepts_auth()),
            (
                "context_tokens",
                account.context_tokens.is_some(),
                provider.accepts_model_options(),
            ),
            (
                "think",
                account.think.is_some(),
                provider.accepts_model_options(),
            ),
            (
                "thinking_off",
                account.thinking_off.is_some(),
                provider.accepts_thinking_off(),
            ),
        ],
    )?;
    if let Some(tokens) = account.context_tokens
        && tokens < MIN_OLLAMA_CONTEXT_TOKENS
    {
        return Err((
            format!("accounts.{name}.context_tokens"),
            format!("must be at least {MIN_OLLAMA_CONTEXT_TOKENS}"),
        ));
    }
    let external_cli =
        provider.credential() == crate::core::providers::CredentialPolicy::ExternalCli;
    not_used(
        name,
        provider,
        &[
            ("cli_path", account.cli_path.is_some(), external_cli),
            (
                "claude_config_dir",
                account.claude_config_dir.is_some(),
                external_cli,
            ),
        ],
    )?;
    check_network_shape(&account.network())
        .map_err(|(key, message)| (format!("accounts.{name}.{key}"), message))?;
    if provider.base_url_policy() == providers::BaseUrlPolicy::Required
        && account.base_url.as_deref().is_none_or(str::is_empty)
    {
        return Err((
            format!("accounts.{name}.base_url"),
            format!("required for kind = \"{}\"", provider.name()),
        ));
    }
    provider
        .validate(account)
        .map_err(|(key, message)| (format!("accounts.{name}.{key}"), message))
}

/// The first row whose key is set although the provider does not accept it, as the error
/// `check_account` reports. Rows are `(key, is_set, accepts)`, checked in order.
fn not_used(
    name: &str,
    provider: &dyn providers::Provider,
    rows: &[(&str, bool, bool)],
) -> Result<(), (String, String)> {
    for &(key, is_set, accepts) in rows {
        if is_set && !accepts {
            return Err((
                format!("accounts.{name}.{key}"),
                format!("not used by kind = \"{}\"", provider.name()),
            ));
        }
    }
    Ok(())
}

fn check_context_editing(editing: &ContextEditing) -> Result<(), (&'static str, String)> {
    let (trigger, _, clear_at_least) = crate::core::providers::context_editing::thresholds(editing);
    if trigger == 0 {
        return Err(("trigger_tokens", "must be at least 1".to_string()));
    }
    if editing.keep == Some(0) {
        return Err(("keep", "must be at least 1".to_string()));
    }
    if clear_at_least >= trigger {
        return Err((
            "clear_at_least_tokens",
            format!("must be below trigger_tokens ({trigger})"),
        ));
    }
    if editing
        .exclude_tools
        .iter()
        .flatten()
        .any(|tool| tool.is_empty())
    {
        return Err(("exclude_tools", "tool names are non-empty".to_string()));
    }
    Ok(())
}

/// The first name that differs only by ASCII case from an earlier one, when `fold` is set.
pub(super) fn case_colliding_env_name<'a>(
    names: impl Iterator<Item = &'a str>,
    fold: bool,
) -> Option<&'a str> {
    if !fold {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    names
        .into_iter()
        .find(|n| !seen.insert(n.to_ascii_uppercase()))
}

/// Value shape only; files and cross-key rules are checked by [`NetworkSettings::load`].
fn check_network_shape(n: &NetworkSettings) -> Result<(), (String, String)> {
    for (key, value) in [
        ("https_proxy", &n.https_proxy),
        ("http_proxy", &n.http_proxy),
        ("no_proxy", &n.no_proxy),
    ] {
        if value.as_deref().is_some_and(|v| v.trim().is_empty()) {
            return Err((key.to_string(), "must not be empty".to_string()));
        }
    }
    for (key, value) in [
        ("ca_bundle", &n.ca_bundle),
        ("client_cert", &n.client_cert),
        ("client_key", &n.client_key),
    ] {
        if value.as_deref().is_some_and(|v| v.as_os_str().is_empty()) {
            return Err((key.to_string(), "must not be empty".to_string()));
        }
    }
    Ok(())
}

/// Whether an MCP server definition is usable: exactly one of a command and a URL, the keys that
/// belong to its transport, and a name every tool name can carry.
pub(crate) fn check_mcp_server(name: &str, server: &McpServer) -> Result<(), String> {
    match (&server.command, &server.url) {
        (Some(command), None) => {
            if command.is_empty() {
                return Err("`command` must not be empty".to_string());
            }
            if server.headers.is_some() || server.headers_helper.is_some() {
                return Err("`headers` and `headers_helper` apply to http servers only".to_string());
            }
        }
        (None, Some(url)) => {
            if url.is_empty() {
                return Err("`url` must not be empty".to_string());
            }
            if server.args.is_some() || server.env_vars.is_some() || server.env.is_some() {
                return Err("`args`, `env_vars` and `env` apply to stdio servers only".to_string());
            }
        }
        _ => return Err("set exactly one of `command` (stdio) or `url`".to_string()),
    }
    if !crate::core::mcp_json::valid_server_name(name) {
        return Err(format!(
            "server names: {}",
            crate::core::mcp_json::NAME_RULE
        ));
    }
    Ok(())
}

fn validate_values(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    check_env_names(s, path)?;
    check_env_case(s, path)?;
    check_accounts(s, path)?;
    check_keybindings(s, path)?;
    check_network(s, path)?;
    check_model(s, path)?;
    check_auto_mode(s, path)?;
    check_guardian(s, path)?;
    check_permissions(s, path)?;
    check_hooks(s, path)?;
    check_mcp(s, path)?;
    check_lsp(s, path)?;
    check_context(s, path)?;
    check_agents(s, path)?;
    check_goal(s, path)?;
    check_retry(s, path)?;
    check_afk(s, path)?;
    check_headless(s, path)?;
    check_shell(s, path)?;
    check_checkpoints(s, path)?;
    check_shell_preclassifier(s, path)?;
    check_statusline(s, path)?;
    check_telemetry(s, path)?;
    check_websearch(s, path)?;
    check_email(s, path)?;
    Ok(())
}

fn bad(path: &Path, key: &str, msg: &str) -> Result<(), ConfigError> {
    Err(ConfigError::invalid(path, key, msg))
}

fn check_env_names(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    for (name, value) in s.env.iter().flatten() {
        let key = format!("env.{name}");
        if name.is_empty() || name.contains('=') || name.contains('\0') {
            return bad(
                path,
                &key,
                "names are non-empty and contain no `=` and no NUL character",
            );
        }
        if name
            .get(..ENV_RESERVED_PREFIX.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(ENV_RESERVED_PREFIX))
        {
            return bad(path, &key, "names starting with `FONTAINE_` are reserved");
        }
        if value.as_str().contains('\0') {
            return bad(path, &key, "values contain no NUL character");
        }
    }
    Ok(())
}

fn check_env_case(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(env) = &s.env
        && let Some(name) = case_colliding_env_name(env.keys().map(String::as_str), cfg!(windows))
    {
        return bad(
            path,
            &format!("env.{name}"),
            "names differ only by case, which Windows treats as the same variable",
        );
    }
    Ok(())
}

fn check_accounts(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    for (name, account) in s.accounts.iter().flatten() {
        if let Err((key, message)) = check_account(name, account) {
            return bad(path, &key, &message);
        }
    }
    Ok(())
}

fn check_keybindings(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    for (keystroke, action) in s.keybindings.iter().flatten() {
        if let Err(message) = crate::core::keybindings::parse_binding(keystroke, action) {
            return bad(path, &format!("keybindings.{keystroke}"), &message);
        }
    }
    Ok(())
}

fn check_network(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(network) = &s.network
        && let Err((key, message)) = check_network_shape(&network.settings())
    {
        return bad(path, &format!("network.{key}"), &message);
    }
    Ok(())
}

fn check_model(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(model) = s.model.as_ref().and_then(|m| m.model.as_ref())
        && let Err(message) = check_model_entries(model.entries(), false)
    {
        return bad(path, "model.model", &message);
    }
    if s.model.as_ref().and_then(|m| m.max_output_tokens) == Some(0) {
        return bad(path, "model.max_output_tokens", "must be at least 1");
    }
    for (name, list) in s.models.iter().flat_map(|m| m.roles.iter().flatten()) {
        let key = format!("models.roles.{name}");
        if let Err(message) = crate::agents::registry::valid_role_name(name) {
            return bad(path, &key, &message);
        }
        if let Err(message) = check_model_entries(list, false) {
            return bad(path, &key, &message);
        }
    }
    Ok(())
}

fn check_auto_mode(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if s.auto_mode.as_ref().and_then(|a| a.fact_expiry_days) == Some(0) {
        return bad(
            path,
            "auto_mode.fact_expiry_days",
            "must be greater than zero",
        );
    }
    Ok(())
}

fn check_guardian(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(g) = &s.guardian {
        if let Some(model) = g.model.as_deref()
            && !model_ref_ok(model)
        {
            return bad(path, "guardian.model", "expected `<account>/<model>`");
        }
        if g.timeout_secs == Some(0) {
            return bad(path, "guardian.timeout_secs", "must be greater than zero");
        }
        if let Some(t) = g.confidence_threshold
            && !(0.0..=1.0).contains(&t)
        {
            return bad(
                path,
                "guardian.confidence_threshold",
                "must be between 0 and 1",
            );
        }
        if let Some(composition) = &g.composition {
            if let Some(model) = composition.model.as_deref()
                && !model_ref_ok(model)
            {
                return bad(
                    path,
                    "guardian.composition.model",
                    "expected `<account>/<model>`",
                );
            }
            if composition.timeout_ms == Some(0) {
                return bad(
                    path,
                    "guardian.composition.timeout_ms",
                    "must be greater than zero",
                );
            }
            if let (Some(name), Some(params)) = (&composition.preset, &composition.params) {
                let params = match composition_params(params) {
                    Ok(params) => params,
                    Err(e) => return bad(path, &e.key, &e.message),
                };
                if let Err(e) =
                    crate::guardian::composition::check_preset_params(name, &params, None)
                    && let Some(key) = &e.key
                {
                    return bad(
                        path,
                        &format!("guardian.composition.params.{key}"),
                        &e.message,
                    );
                }
            }
            for (name, read) in composition.reads.iter().flatten() {
                if let Some(model) = read.model.as_deref()
                    && !model_ref_ok(model)
                {
                    return bad(
                        path,
                        &format!("guardian.composition.reads.{name}.model"),
                        "expected `<account>/<model>`",
                    );
                }
            }
        }
    }
    Ok(())
}

fn check_permissions(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(p) = &s.permissions {
        for (key, list) in [
            ("permissions.deny", &p.deny),
            ("permissions.ask", &p.ask),
            ("permissions.allow", &p.allow),
        ] {
            for text in list.iter().flatten() {
                parse_rule(text).map_err(|e| rule_error(path, key, e))?;
            }
        }
        if p.additional_directories
            .iter()
            .flatten()
            .any(|dir| dir.is_empty())
        {
            return bad(
                path,
                "permissions.additional_directories",
                "entries must be non-empty paths",
            );
        }
    }
    Ok(())
}

fn check_hooks(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(h) = &s.hooks {
        for (event, hooks) in &h.0 {
            for hook in hooks {
                let key = format!("hooks.{}", event.config_key());
                if let Some(matcher) = &hook.matcher {
                    event
                        .check_matcher(matcher)
                        .or_else(|m| bad(path, &key, &m))?;
                    if event.matcher_kind() == MatcherKind::Tool {
                        parse_rule(matcher).map_err(|e| rule_error(path, &key, e))?;
                    }
                }
                if !event.handlers().contains(&hook.kind) {
                    return bad(
                        path,
                        &key,
                        &format!(
                            "this event takes {} handlers, not `{}`",
                            event
                                .handlers()
                                .iter()
                                .map(|k| format!("`{}`", k.as_str()))
                                .collect::<Vec<_>>()
                                .join(" or "),
                            hook.kind.as_str()
                        ),
                    );
                }
                check_handler_fields(hook).or_else(|m| bad(path, &key, &m))?;
                if hook.timeout_secs == Some(0) {
                    return bad(path, &key, "`timeout_secs` must be greater than zero");
                }
            }
        }
    }
    Ok(())
}

fn check_mcp(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    for (name, server) in s.mcp.iter().flat_map(|m| m.servers.iter().flatten()) {
        if let Err(message) = check_mcp_server(name, server) {
            return bad(path, &format!("mcp.servers.{name}"), &message);
        }
    }
    Ok(())
}

fn check_lsp(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    for (name, server) in s.lsp.iter().flat_map(|l| l.servers.iter().flatten()) {
        let key = format!("lsp.servers.{name}");
        if name.is_empty()
            || name.contains("__")
            || name.starts_with('_')
            || name.ends_with('_')
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return bad(
                path,
                &key,
                "server names are non-empty, contain no `__`, neither start nor end with `_`, and use only letters, digits, `_` and `-`",
            );
        }
        if let Some(problem) = server.problem() {
            return bad(path, &key, &problem);
        }
    }
    Ok(())
}

fn check_context(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(c) = &s.context
        && c.autocompact_window == Some(0)
    {
        return bad(path, "context.autocompact_window", "must be at least 1");
    }
    Ok(())
}

fn check_agents(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(a) = &s.agents {
        if a.max_parallel == Some(0) {
            return bad(path, "agents.max_parallel", "must be at least 1");
        }
        for (key, v) in [
            (
                "agents.subagent_cost_budget_usd",
                a.subagent_cost_budget_usd,
            ),
            ("agents.session_cost_budget_usd", a.session_cost_budget_usd),
        ] {
            if let Some(v) = v
                && !(v.is_finite() && v >= 0.0)
            {
                return bad(path, key, "must be a finite number, zero or more");
            }
        }
        for (name, ty) in a.types.iter().flatten() {
            let key = format!("agents.types.{name}");
            if let Some(model) = &ty.model
                && let Err(message) = check_model_entries(model.entries(), true)
            {
                return bad(path, &format!("{key}.model"), &message);
            }
            if let Some(tool) = ty
                .tools
                .iter()
                .flatten()
                .find(|t| !(is_builtin(t) || is_mcp(t) && validate_mcp_name(t).is_ok()))
            {
                return bad(path, &key, &format!("unknown tool `{tool}` in `tools`"));
            }
        }
    }
    Ok(())
}

fn check_goal(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(g) = &s.goal {
        if let Some(v) = g.max_turns
            && !(1..=MAX_GOAL_TURNS).contains(&v)
        {
            return bad(
                path,
                "goal.max_turns",
                &format!("must be between 1 and {MAX_GOAL_TURNS}"),
            );
        }
        if let Some(v) = g.max_cost_usd
            && !(v.is_finite() && v >= 0.0)
        {
            return bad(
                path,
                "goal.max_cost_usd",
                "must be a finite number, zero or more",
            );
        }
        if g.max_tokens == Some(0) {
            return bad(path, "goal.max_tokens", "must be at least 1");
        }
        if let Some(v) = g.max_duration_secs
            && !(1..=MAX_GOAL_DURATION_SECS).contains(&v)
        {
            return bad(
                path,
                "goal.max_duration_secs",
                &format!("must be between 1 and {MAX_GOAL_DURATION_SECS}"),
            );
        }
        if let Some(v) = g.checkin_minutes
            && v > MAX_GOAL_CHECKIN_MINUTES
        {
            return bad(
                path,
                "goal.checkin_minutes",
                &format!("must be between 0 and {MAX_GOAL_CHECKIN_MINUTES}"),
            );
        }
    }
    Ok(())
}

fn check_retry(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(r) = &s.retry {
        if let Some(v) = r.max_retries
            && v > MAX_RETRY_COUNT
        {
            return bad(
                path,
                "retry.max_retries",
                &format!("must be between 0 and {MAX_RETRY_COUNT}"),
            );
        }
        for (key, value) in [
            ("retry.base_delay_ms", r.base_delay_ms),
            ("retry.max_delay_secs", r.max_delay_secs),
            ("retry.max_total_delay_secs", r.max_total_delay_secs),
        ] {
            if value == Some(0) {
                return bad(path, key, "must be at least 1");
            }
        }
        if let (Some(base), Some(max)) = (r.base_delay_ms, r.max_delay_secs)
            && max.saturating_mul(1000) < base
        {
            return bad(
                path,
                "retry.max_delay_secs",
                "must not be below base_delay_ms",
            );
        }
    }
    Ok(())
}

fn check_afk(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(afk) = &s.afk
        && let Some(v) = afk.temperature_ceiling
        && !(v.is_finite() && v > 0.0)
    {
        return bad(
            path,
            "afk.temperature_ceiling",
            "must be a finite number above zero",
        );
    }
    Ok(())
}

fn check_headless(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(h) = &s.headless
        && let Some(v) = h.max_usage_wait_secs
        && !(1..=MAX_USAGE_WAIT_SECS).contains(&v)
    {
        return bad(
            path,
            "headless.max_usage_wait_secs",
            "must be between 1 and 31536000 (a year); use `on_usage_limit = \"exit\"` to not wait",
        );
    }
    Ok(())
}

fn check_shell(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(sh) = &s.shell
        && let Some(v) = sh.max_timeout_secs
        && !(1..=MAX_SHELL_TIMEOUT_SECS).contains(&v)
    {
        return bad(
            path,
            "shell.max_timeout_secs",
            &format!("must be between 1 and {MAX_SHELL_TIMEOUT_SECS}"),
        );
    }
    Ok(())
}

fn check_checkpoints(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(c) = &s.checkpoints {
        for (key, v) in [
            ("checkpoints.max_file_bytes", c.max_file_bytes),
            ("checkpoints.max_session_bytes", c.max_session_bytes),
        ] {
            if v == Some(0) {
                return bad(path, key, "must be at least 1");
            }
        }
    }
    Ok(())
}

fn check_shell_preclassifier(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(sp) = &s.shell_preclassifier {
        for entry in sp.allow_extra.iter().flatten() {
            let words: Vec<_> = entry.split_whitespace().collect();
            if words.is_empty() || words.len() > 2 || words.iter().any(|w| w.starts_with('-')) {
                return bad(
                    path,
                    "shell_preclassifier.allow_extra",
                    "entries are a command or a `command subcommand` pair with no flags",
                );
            }
        }
    }
    Ok(())
}

fn check_statusline(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(sl) = &s.statusline
        && sl.script.as_deref().is_some_and(|c| c.trim().is_empty())
    {
        return bad(path, "statusline.script", "must not be empty");
    }
    if let Some(sl) = &s.statusline
        && sl.refresh_interval_secs == Some(0)
    {
        return bad(
            path,
            "statusline.refresh_interval_secs",
            "must be at least 1",
        );
    }
    if let Some(sl) = &s.statusline
        && sl.refresh_interval_secs.is_some()
        && sl.command.as_deref().is_none_or(|c| c.trim().is_empty())
    {
        return bad(
            path,
            "statusline.refresh_interval_secs",
            "requires statusline.command",
        );
    }
    Ok(())
}

fn check_telemetry(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(t) = &s.telemetry
        && t.endpoint.as_deref() == Some("")
    {
        return bad(path, "telemetry.endpoint", "must not be empty");
    }
    Ok(())
}

fn check_websearch(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(w) = &s.websearch
        && let Err((key, message)) = check_websearch_values(w)
    {
        return bad(path, &format!("websearch.{key}"), &message);
    }
    Ok(())
}

/// The `[email]` value rules of one file. The cross-key rules (provider inference, which keys
/// belong to which provider, the `[network]` refusals and the stored credential) are checked on
/// the merged section and at credential resolution.
fn check_email(s: &Settings, path: &Path) -> Result<(), ConfigError> {
    if let Some(e) = &s.email
        && let Err((key, message)) = check_email_values(e)
    {
        return bad(path, &format!("email.{key}"), &message);
    }
    Ok(())
}

fn check_email_values(e: &EmailSection) -> Result<(), (String, String)> {
    let err = |key: &str, message: &str| Err((key.to_string(), message.to_string()));
    if e.host.as_deref() == Some("") {
        return err("host", "must not be empty");
    }
    if e.port == Some(0) {
        return err("port", "must be between 1 and 65535");
    }
    if let Some(from) = &e.from
        && let Err(why) = crate::tools::email::mime::parse_mailbox(from)
    {
        return err("from", &format!("`{from}` {why}"));
    }
    if e.username.as_deref() == Some("") {
        return err(
            "username",
            "must not be empty; omit it for a relay with no auth",
        );
    }
    if let Some(secs) = e.timeout_secs
        && !(1..=MAX_EMAIL_TIMEOUT_SECS).contains(&secs)
    {
        return err(
            "timeout_secs",
            &format!("must be between 1 and {MAX_EMAIL_TIMEOUT_SECS}"),
        );
    }
    Ok(())
}

pub const WEBSEARCH_MAX_RESULTS_LIMIT: u32 = 20;

fn check_websearch_values(w: &WebsearchSection) -> Result<(), (String, String)> {
    let err = |key: &str, message: &str| Err((key.to_string(), message.to_string()));
    if let Some(url) = w.base_url.as_deref() {
        let usable = url::Url::parse(url)
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
        if !usable {
            return err("base_url", "must be an http or https URL with a host");
        }
    }
    if let Some(command) = &w.command
        && (command.is_empty() || command.iter().any(String::is_empty))
    {
        return err("command", "must be a non-empty argv with no empty element");
    }
    if w.startup_timeout_secs == Some(0) {
        return err("startup_timeout_secs", "must be at least 1");
    }
    if w.timeout_secs == Some(0) {
        return err("timeout_secs", "must be at least 1");
    }
    if w.api_key_env.as_deref() == Some("") {
        return err("api_key_env", "must not be empty");
    }
    if let Some(n) = w.max_results
        && !(1..=WEBSEARCH_MAX_RESULTS_LIMIT).contains(&n)
    {
        return err(
            "max_results",
            &format!("must be between 1 and {WEBSEARCH_MAX_RESULTS_LIMIT}"),
        );
    }
    Ok(())
}

/// A hook has exactly the fields its handler type uses.
pub(crate) fn check_handler_fields(hook: &Hook) -> Result<(), String> {
    let (needs, takes): (&str, &[&str]) = match hook.kind {
        HandlerKind::Command => ("command", &["command"]),
        HandlerKind::Http => ("url", &["url", "headers", "allowed_env_vars"]),
        HandlerKind::Prompt => ("prompt", &["prompt"]),
    };
    let present = [
        ("command", hook.command.is_some()),
        ("url", hook.url.is_some()),
        ("headers", hook.headers.is_some()),
        ("allowed_env_vars", hook.allowed_env_vars.is_some()),
        ("prompt", hook.prompt.is_some()),
    ];
    let kind = hook.kind.as_str();
    if !present.contains(&(needs, true)) {
        return Err(format!("a `{kind}` hook needs `{needs}`"));
    }
    if let Some((name, _)) = present
        .iter()
        .find(|(name, set)| *set && !takes.contains(name))
    {
        return Err(format!("`{name}` does not apply to a `{kind}` hook"));
    }
    if hook.target().trim().is_empty() {
        return Err(format!("the {kind} hook's text must not be empty"));
    }
    if hook.kind == HandlerKind::Http {
        let url = hook.target();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("`url` must start with http:// or https://".to_string());
        }
    }
    Ok(())
}

fn rule_error(path: &Path, key: &str, e: RuleError) -> ConfigError {
    ConfigError::invalid(path, key, crate::tools::error_chain::chain(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_glob_in_a_rule_keeps_its_detail_in_the_config_error() {
        let err = validate_settings(
            "[permissions]\ndeny = [\"read({a)\"]\n",
            Path::new("settings.toml"),
            Column::User,
        )
        .expect_err("an unclosed alternation is rejected");
        let text = crate::tools::error_chain::chain(&err);
        assert!(text.contains("invalid path pattern"), "{text}");
        assert!(text.contains("{a"), "{text}");
    }
}
