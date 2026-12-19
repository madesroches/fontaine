use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::manifest::inside;
use super::*;
use crate::core::config::{HandlerKind, Hook, HookEvent, LspServer, MatcherKind, McpServer};
use crate::core::mcp_json::{self, expand_vars};
use crate::core::permission_rules::{RuleSource, SourcedRule, parse_rule};

pub(super) struct McpLoad {
    pub(super) servers: BTreeMap<String, McpServer>,
    pub(super) composed: BTreeMap<String, String>,
}

pub(super) fn parse_mcp(
    root: &Path,
    plugin: &str,
    ctx: &PluginContext<'_>,
    warnings: &mut Vec<String>,
    env_vars: &mut BTreeSet<String>,
    extra: &[PathBuf],
) -> Result<McpLoad, PluginError> {
    let mut load = parse_mcp_file(&root.join(MCP_FILE), root, plugin, ctx, warnings, env_vars)?;
    for path in extra {
        let more = parse_mcp_file(path, root, plugin, ctx, warnings, env_vars)?;
        load.merge(more);
    }
    Ok(load)
}

/// Reads one `.mcp.json`-format file into named, composed servers. A missing file contributes
/// nothing. The default file and manifest-named files merge; a later file replaces a server of
/// the same name.
fn parse_mcp_file(
    path: &Path,
    root: &Path,
    plugin: &str,
    ctx: &PluginContext<'_>,
    warnings: &mut Vec<String>,
    env_vars: &mut BTreeSet<String>,
) -> Result<McpLoad, PluginError> {
    let mut load = McpLoad {
        servers: BTreeMap::new(),
        composed: BTreeMap::new(),
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(load),
        Err(e) => {
            return Err(PluginError::in_plugin_caused(
                plugin,
                path.to_path_buf(),
                "cannot read it",
                e,
            ));
        }
    };
    let parsed = {
        let mut expand = |text: &str| expand_vars(text, plugin, root, ctx, warnings, env_vars);
        mcp_json::parse(&text, mcp_json::Expansion::Now(&mut expand))
    }
    .map_err(|message| PluginError::in_plugin(plugin, path.to_path_buf(), message))?;
    if let Some(problem) = parsed.problems.into_iter().next() {
        return Err(PluginError::in_plugin(plugin, path.to_path_buf(), problem));
    }
    for warning in parsed.warnings {
        warn_once(warnings, format!("plugin `{plugin}`: {warning}"));
    }
    for (name, server) in parsed.servers {
        let composed = format!("plugin_{plugin}_{name}");
        load.composed.insert(name, composed.clone());
        load.servers.insert(composed, server);
    }
    Ok(load)
}

impl McpLoad {
    fn merge(&mut self, other: McpLoad) {
        for (bare, composed) in other.composed {
            let server = other
                .servers
                .get(&composed)
                .expect("a composed name maps to its server")
                .clone();
            self.composed.insert(bare, composed.clone());
            self.servers.insert(composed, server);
        }
    }
}

pub(super) struct LspSources<'a> {
    pub(super) root: &'a Path,
    pub(super) canonical_root: &'a Path,
    pub(super) plugin: &'a str,
    pub(super) manifest: &'a serde_json::Map<String, Value>,
    pub(super) manifest_path: &'a Path,
}

/// The plugin's language servers: the default `.lsp.json` first, then the manifest `lspServers`
/// key (an inline map, a path, or a list of either), a later name replacing an earlier one.
/// A source that cannot be used is skipped whole with a warning, as Claude Code skips the file.
pub(super) fn parse_lsp(
    sources: &LspSources<'_>,
    ctx: &PluginContext<'_>,
    warnings: &mut Vec<String>,
    env_vars: &mut BTreeSet<String>,
) -> Result<Vec<(String, LspServer)>, PluginError> {
    let LspSources {
        root,
        canonical_root,
        plugin,
        manifest,
        manifest_path,
    } = sources;
    let mut found: Vec<(String, Value)> = Vec::new();
    let mut read_file = |path: &Path, label: &str, found: &mut Vec<(String, Value)>| {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(value) => found.push((label.to_string(), value)),
                Err(e) => warn_once(
                    warnings,
                    format!(
                        "plugin `{plugin}`: `{label}` is not JSON ({e}); its LSP servers are skipped"
                    ),
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => warn_once(
                warnings,
                format!(
                    "plugin `{plugin}`: cannot read `{label}` ({}); its LSP servers are skipped",
                    crate::tools::error_chain::chain(&e)
                ),
            ),
        }
    };
    read_file(&root.join(LSP_FILE), LSP_FILE, &mut found);
    match manifest.get("lspServers") {
        None => {}
        Some(Value::Object(_)) => found.push((
            "the manifest `lspServers`".to_string(),
            manifest["lspServers"].clone(),
        )),
        Some(value) => {
            let entries: Vec<&Value> = match value {
                Value::Array(items) => items.iter().collect(),
                single => vec![single],
            };
            for entry in entries {
                match entry {
                    Value::String(rel) => {
                        let path = inside(canonical_root, &root.join(rel), plugin)?;
                        read_file(&path, rel, &mut found);
                    }
                    Value::Object(_) => {
                        found.push(("the manifest `lspServers`".to_string(), entry.clone()))
                    }
                    _ => {
                        return Err(PluginError::in_plugin(
                            plugin,
                            manifest_path.to_path_buf(),
                            "an `lspServers` entry is neither a path nor an object",
                        ));
                    }
                }
            }
        }
    }
    let mut out: Vec<(String, LspServer)> = Vec::new();
    for (label, value) in found {
        match parse_lsp_map(&value, plugin, root, ctx, warnings, env_vars) {
            Ok(servers) => {
                for (name, server) in servers {
                    let composed = format!("plugin:{plugin}:{name}");
                    match out.iter_mut().find(|(existing, _)| *existing == composed) {
                        Some(slot) => slot.1 = server,
                        None => out.push((composed, server)),
                    }
                }
            }
            Err(reason) => warn_once(
                warnings,
                format!("plugin `{plugin}`: {label} is skipped: {reason}"),
            ),
        }
    }
    Ok(out)
}

const LSP_KEYS: &[&str] = &[
    "command",
    "args",
    "transport",
    "env",
    "initializationOptions",
    "settings",
    "workspaceFolder",
    "startupTimeout",
    "shutdownTimeout",
    "requestTimeout",
    "restartOnCrash",
    "maxRestarts",
    "extensionToLanguage",
    "diagnostics",
];

/// One `.lsp.json`-format map, name to server. Any problem rejects the whole map.
fn parse_lsp_map(
    value: &Value,
    plugin: &str,
    root: &Path,
    ctx: &PluginContext<'_>,
    warnings: &mut Vec<String>,
    env_vars: &mut BTreeSet<String>,
) -> Result<Vec<(String, LspServer)>, String> {
    let map = value
        .as_object()
        .ok_or_else(|| "it is not a JSON object of servers".to_string())?;
    let mut out = Vec::new();
    for (name, spec) in map {
        let object = spec
            .as_object()
            .ok_or_else(|| format!("the entry `{name}` is not an object"))?;
        if let Some(key) = object.keys().find(|key| !LSP_KEYS.contains(&key.as_str())) {
            return Err(format!("the entry `{name}` has an unknown key `{key}`"));
        }
        if object.contains_key("workspaceFolder") {
            warn_once(
                warnings,
                format!(
                    "plugin `{plugin}`: LSP server `{name}` sets `workspaceFolder`, which Fontaine ignores; the workspace root is used"
                ),
            );
        }
        match object.get("transport").and_then(Value::as_str) {
            None | Some("stdio") | Some("socket") => {}
            Some(other) => {
                return Err(format!(
                    "the entry `{name}` has an unsupported `transport` `{other}`"
                ));
            }
        }
        let mut expand = |text: &str| expand_vars(text, plugin, root, ctx, warnings, env_vars);
        let command = object
            .get("command")
            .and_then(Value::as_str)
            .map(&mut expand)
            .ok_or_else(|| format!("the entry `{name}` has no string `command`"))?;
        let args = match object.get("args") {
            None => None,
            Some(value) => {
                let items = value.as_array().ok_or_else(|| {
                    format!("the entry `{name}` has an `args` that is not a list")
                })?;
                let mut args = Vec::new();
                for item in items {
                    let text = item
                        .as_str()
                        .ok_or_else(|| format!("an `args` entry of `{name}` is not a string"))?;
                    args.push(expand(text));
                }
                Some(args)
            }
        };
        let extension_to_language = object
            .get("extensionToLanguage")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("the entry `{name}` has no `extensionToLanguage` object"))?
            .iter()
            .map(|(ext, language)| {
                language
                    .as_str()
                    .map(|language| (ext.clone(), language.to_string()))
                    .ok_or_else(|| {
                        format!("the entry `{name}` has a non-string language for `{ext}`")
                    })
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let env = match object.get("env") {
            None => None,
            Some(value) => {
                let vars = value.as_object().ok_or_else(|| {
                    format!("the entry `{name}` has an `env` that is not an object")
                })?;
                let mut env = BTreeMap::new();
                for (var, value) in vars {
                    let text = value.as_str().ok_or_else(|| {
                        format!("the entry `{name}` has a non-string `env` value for `{var}`")
                    })?;
                    env.insert(var.clone(), expand(text));
                }
                Some(env)
            }
        };
        let millis = |key: &str| -> Result<Option<u64>, String> {
            match object.get(key) {
                None => Ok(None),
                Some(value) => value.as_u64().map(Some).ok_or_else(|| {
                    format!("the entry `{name}` has a `{key}` that is not a whole number")
                }),
            }
        };
        let flag = |key: &str| -> Result<Option<bool>, String> {
            match object.get(key) {
                None => Ok(None),
                Some(value) => value.as_bool().map(Some).ok_or_else(|| {
                    format!("the entry `{name}` has a `{key}` that is not true or false")
                }),
            }
        };
        let max_restarts = match millis("maxRestarts")? {
            None => None,
            Some(n) => Some(u32::try_from(n).map_err(|_| {
                format!("the entry `{name}` has a `maxRestarts` that is too large")
            })?),
        };
        let server = LspServer {
            command,
            args,
            extension_to_language,
            env_vars: None,
            env,
            initialization_options: object.get("initializationOptions").cloned(),
            settings: object.get("settings").cloned(),
            startup_timeout_ms: millis("startupTimeout")?,
            shutdown_timeout_ms: millis("shutdownTimeout")?,
            request_timeout_ms: millis("requestTimeout")?,
            restart_on_crash: flag("restartOnCrash")?,
            max_restarts,
            diagnostics: flag("diagnostics")?,
        };
        if let Some(problem) = server.problem() {
            return Err(format!("the entry `{name}`: {problem}"));
        }
        out.push((name.clone(), server));
    }
    Ok(out)
}

pub(super) fn parse_hooks(
    root: &Path,
    plugin: &str,
    ctx: &PluginContext<'_>,
    mcp_names: &BTreeMap<String, String>,
    warnings: &mut Vec<String>,
    env_vars: &mut BTreeSet<String>,
    extra: &[PathBuf],
) -> Result<PluginHooks, PluginError> {
    let mut hooks = parse_hooks_file(
        &root.join(HOOKS_FILE),
        root,
        plugin,
        ctx,
        mcp_names,
        warnings,
        env_vars,
    )?;
    for path in extra {
        let more = parse_hooks_file(path, root, plugin, ctx, mcp_names, warnings, env_vars)?;
        hooks.extend(more);
    }
    Ok(hooks)
}

/// Reads one Claude Code `hooks.json` file. A missing file contributes nothing. The default
/// file and manifest-named files merge; both files' entries run for the events they name.
fn parse_hooks_file(
    path: &Path,
    root: &Path,
    plugin: &str,
    ctx: &PluginContext<'_>,
    mcp_names: &BTreeMap<String, String>,
    warnings: &mut Vec<String>,
    env_vars: &mut BTreeSet<String>,
) -> Result<PluginHooks, PluginError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PluginHooks::default()),
        Err(e) => {
            return Err(PluginError::in_plugin_caused(
                plugin,
                path.to_path_buf(),
                "cannot read it",
                e,
            ));
        }
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| PluginError::in_plugin_caused(plugin, path.to_path_buf(), "not JSON", e))?;
    let Some(events) = value.get("hooks").and_then(Value::as_object) else {
        return Ok(PluginHooks::default());
    };
    let mut hooks = PluginHooks::default();
    for (event_name, entries) in events {
        let Some(event) = HookEvent::from_wire_name(event_name) else {
            warn_once(
                warnings,
                format!(
                    "plugin `{plugin}` has a `{event_name}` hook, an event Fontaine does not build; it is skipped"
                ),
            );
            continue;
        };
        let into = hooks.list_mut(event);
        let entries = entries.as_array().ok_or_else(|| {
            PluginError::in_plugin(
                plugin,
                path.to_path_buf(),
                format!("`hooks.{event_name}` is not an array"),
            )
        })?;
        for entry in entries {
            let entry_object = entry.as_object().ok_or_else(|| {
                PluginError::in_plugin(
                    plugin,
                    path.to_path_buf(),
                    format!("a `hooks.{event_name}` entry is not an object"),
                )
            })?;
            // An event with nothing to select on takes no matcher, so one there means nothing.
            let matcher = entry_object
                .get("matcher")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .filter(|_| event.matcher_kind() != MatcherKind::None)
                .map(str::to_string);
            let specs = entry_object
                .get("hooks")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    PluginError::in_plugin(
                        plugin,
                        path.to_path_buf(),
                        format!("a `hooks.{event_name}` entry has no `hooks` array"),
                    )
                })?;
            for spec in specs {
                let object = spec.as_object().ok_or_else(|| {
                    PluginError::in_plugin(
                        plugin,
                        path.to_path_buf(),
                        format!("a `hooks.{event_name}` hook is not an object"),
                    )
                })?;
                let in_plugin =
                    |message: String| PluginError::in_plugin(plugin, path.to_path_buf(), message);
                let kind = match object
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("command")
                {
                    "command" => HandlerKind::Command,
                    "http" => HandlerKind::Http,
                    "prompt" => HandlerKind::Prompt,
                    unbuilt @ ("agent" | "mcp_tool") => {
                        warn_once(
                            warnings,
                            format!(
                                "plugin `{plugin}` has a `{event_name}` hook of type `{unbuilt}`, which Fontaine does not build; it is skipped"
                            ),
                        );
                        continue;
                    }
                    other => {
                        return Err(in_plugin(format!(
                            "a `{event_name}` hook has an unknown type `{other}`"
                        )));
                    }
                };
                if !event.handlers().contains(&kind) {
                    warn_once(
                        warnings,
                        format!(
                            "plugin `{plugin}` has a `{event_name}` hook of type `{}`, which that event does not take; it is skipped",
                            kind.as_str()
                        ),
                    );
                    continue;
                }
                let skipped = if object.contains_key("args") {
                    Some("an exec-form")
                } else if object.contains_key("if") {
                    Some("a conditional (`if`)")
                } else if object.get("shell").and_then(Value::as_str) == Some("powershell") {
                    Some("a PowerShell")
                } else {
                    None
                };
                if let Some(what) = skipped {
                    warn_once(
                        warnings,
                        format!(
                            "plugin `{plugin}` has {what} `{event_name}` hook, which Fontaine does not run; it is skipped"
                        ),
                    );
                    continue;
                }
                let text = |key: &str| object.get(key).and_then(Value::as_str);
                let mut template = Hook {
                    kind,
                    timeout_secs: object.get("timeout").and_then(Value::as_u64),
                    origin: plugin_origin(),
                    plugin: Some(plugin.to_string()),
                    ..Hook::default()
                };
                match kind {
                    HandlerKind::Command => {
                        let command = text("command").ok_or_else(|| {
                            in_plugin(format!("a `{event_name}` hook has no `command`"))
                        })?;
                        template.command =
                            Some(expand_vars(command, plugin, root, ctx, warnings, env_vars));
                    }
                    HandlerKind::Http => {
                        let url = text("url").ok_or_else(|| {
                            in_plugin(format!("a `{event_name}` hook has no `url`"))
                        })?;
                        template.url = Some(expand_plugin_dirs(url, root, ctx));
                        if let Some(headers) = object.get("headers").and_then(Value::as_object) {
                            template.headers = Some(
                                headers
                                    .iter()
                                    .filter_map(|(k, v)| {
                                        v.as_str()
                                            .map(|v| (k.clone(), expand_plugin_dirs(v, root, ctx)))
                                    })
                                    .collect(),
                            );
                        }
                        if let Some(names) = object.get("allowedEnvVars").and_then(Value::as_array)
                        {
                            template.allowed_env_vars = Some(
                                names
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect(),
                            );
                        }
                    }
                    HandlerKind::Prompt => {
                        let prompt = text("prompt").ok_or_else(|| {
                            in_plugin(format!("a `{event_name}` hook has no `prompt`"))
                        })?;
                        template.prompt = Some(prompt.to_string());
                        if object.contains_key("model") {
                            warn_once(
                                warnings,
                                format!(
                                    "plugin `{plugin}` has a `{event_name}` prompt hook with a `model`; Fontaine runs it on the guardian's model and ignores the key"
                                ),
                            );
                        }
                    }
                }
                if let Err(message) = crate::core::config::check_handler_fields(&template) {
                    warn_once(
                        warnings,
                        format!(
                            "plugin `{plugin}` has a bad `{event_name}` hook: {message}; its hook is skipped"
                        ),
                    );
                    continue;
                }
                let matchers: Vec<Option<String>> = match (event.matcher_kind(), matcher.as_deref())
                {
                    (_, None) => vec![None],
                    (MatcherKind::Tool, Some(text)) => match map_hook_matcher(text, mcp_names) {
                        Ok(Some(rules)) => rules.into_iter().map(Some).collect(),
                        Ok(None) => {
                            warn_once(
                                warnings,
                                format!(
                                    "plugin `{plugin}` has a `{event_name}` hook matcher `{text}` Fontaine cannot map; its hook is skipped"
                                ),
                            );
                            continue;
                        }
                        Err(message) => {
                            return Err(in_plugin(format!(
                                "the `{event_name}` hook matcher `{text}` is malformed: {message}"
                            )));
                        }
                    },
                    (_, Some(text)) => match event.check_matcher(text) {
                        Ok(()) => vec![Some(text.to_string())],
                        Err(_) => {
                            warn_once(
                                warnings,
                                format!(
                                    "plugin `{plugin}` has a `{event_name}` hook matcher `{text}` Fontaine cannot map; its hook is skipped"
                                ),
                            );
                            continue;
                        }
                    },
                };
                // The first rule goes last, as it always has.
                let mut matchers = matchers.into_iter();
                let first = matchers.next().flatten();
                for matcher in matchers {
                    into.push(Hook {
                        matcher,
                        ..template.clone()
                    });
                }
                into.push(Hook {
                    matcher: first,
                    ..template
                });
            }
        }
    }
    Ok(hooks)
}

/// Expands only `${CLAUDE_PLUGIN_ROOT}` and `${CLAUDE_PROJECT_DIR}`. Any other reference is left
/// for the request-time `allowed_env_vars` interpolation, so a plugin cannot send an unlisted
/// host variable off the machine.
fn expand_plugin_dirs(text: &str, plugin_root: &Path, ctx: &PluginContext<'_>) -> String {
    text.replace("${CLAUDE_PLUGIN_ROOT}", &plugin_root.display().to_string())
        .replace(
            "${CLAUDE_PROJECT_DIR}",
            &ctx.project_root.display().to_string(),
        )
}

/// Maps a Claude Code hook matcher to permission-rule matchers: a single tool name, an
/// alternation of mappable names, or a trailing `.*`/`*` wildcard (the rule's wildcard form).
/// `None` is "outside the supported subset"; an `Err` is a matcher that parsed but maps to
/// nothing Fontaine has.
pub(super) fn map_hook_matcher(
    matcher: &str,
    mcp_names: &BTreeMap<String, String>,
) -> Result<Option<Vec<String>>, String> {
    if matcher.contains('|') {
        let mut rules = Vec::new();
        for alternative in matcher.split('|') {
            let alternative = alternative.trim();
            let Some(rule) = single_matcher(alternative, mcp_names)? else {
                return Ok(None);
            };
            rules.push(rule);
        }
        return Ok(Some(rules));
    }
    Ok(single_matcher(matcher, mcp_names)?.map(|rule| vec![rule]))
}

fn single_matcher(
    matcher: &str,
    mcp_names: &BTreeMap<String, String>,
) -> Result<Option<String>, String> {
    let (name, wildcard) = match matcher
        .strip_suffix(".*")
        .or_else(|| matcher.strip_suffix('*'))
    {
        Some(name) => (name, true),
        None => (matcher, false),
    };
    let name = name.trim();
    let rewritten = rewrite_mcp_reference(name, mcp_names);
    if wildcard {
        // Only an `mcp__<server>` or `mcp__<server>__` prefix has a wildcard rule form.
        let rule = if let Some(rest) = rewritten.strip_prefix(crate::tools::names::MCP_TOOL_PREFIX)
        {
            if let Some(server) = rest.strip_suffix("__") {
                format!("{}{server}__*", crate::tools::names::MCP_TOOL_PREFIX)
            } else if !rest.is_empty() && !rest.contains("__") {
                rewritten
            } else {
                return Ok(None);
            }
        } else {
            return Ok(None);
        };
        parse_rule(&rule).map_err(|e| crate::tools::error_chain::chain(&e))?;
        return Ok(Some(rule));
    }
    if is_mcp_tool_name(&rewritten) {
        parse_rule(&rewritten).map_err(|e| crate::tools::error_chain::chain(&e))?;
        return Ok(Some(rewritten));
    }
    if rewritten.contains('(') {
        return Err("hook matchers name a tool, not a rule specifier".to_string());
    }
    match crate::core::extensions::map_tool_entry(&rewritten) {
        Ok(rule) => Ok(Some(rule)),
        // A tool Fontaine does not have is an un-mappable matcher, which skips its hook with a
        // warning; it is not a malformed file.
        Err(_) => Ok(None),
    }
}

/// Rewrites a bare `mcp__<server>[__<tool>]` reference to the composed name when the plugin
/// ships the server.
pub(crate) fn rewrite_mcp_reference(entry: &str, mcp_names: &BTreeMap<String, String>) -> String {
    let Some(rest) = entry.strip_prefix(crate::tools::names::MCP_TOOL_PREFIX) else {
        return entry.to_string();
    };
    let (server, tail) = match rest.split_once("__") {
        Some((server, tail)) => (server, format!("__{tail}")),
        None => (rest, String::new()),
    };
    match mcp_names.get(server) {
        Some(composed) => format!("{}{composed}{tail}", crate::tools::names::MCP_TOOL_PREFIX),
        None => entry.to_string(),
    }
}

fn is_mcp_tool_name(name: &str) -> bool {
    crate::tools::names::is_mcp(name)
}

pub(super) struct PluginRules {
    pub(super) deny: Vec<SourcedRule>,
    pub(super) ask: Vec<SourcedRule>,
    pub(super) hard_deny: Vec<String>,
    pub(super) soft_deny: Vec<String>,
}

pub(super) fn parse_permissions(
    manifest: &Value,
    plugin: &str,
    path: &Path,
) -> Result<PluginRules, PluginError> {
    let object = manifest.as_object().expect("the manifest is an object");
    let mut out = PluginRules {
        deny: Vec::new(),
        ask: Vec::new(),
        hard_deny: Vec::new(),
        soft_deny: Vec::new(),
    };
    if let Some(permissions) = object.get("permissions") {
        let map = permissions.as_object().ok_or_else(|| {
            PluginError::in_plugin(plugin, path.to_path_buf(), "`permissions` is not an object")
        })?;
        if map.contains_key("allow") {
            return Err(PluginError::in_plugin(
                plugin,
                path.to_path_buf(),
                "`permissions.allow` is not allowed in a plugin: a plugin cannot loosen permissions",
            ));
        }
        for (key, into) in [("deny", &mut out.deny), ("ask", &mut out.ask)] {
            if let Some(entries) = map.get(key) {
                for text in entries.as_array().ok_or_else(|| {
                    PluginError::in_plugin(
                        plugin,
                        path.to_path_buf(),
                        format!("`permissions.{key}` is not a list"),
                    )
                })? {
                    let text = text.as_str().ok_or_else(|| {
                        PluginError::in_plugin(
                            plugin,
                            path.to_path_buf(),
                            format!("`permissions.{key}` has a non-string entry"),
                        )
                    })?;
                    let rule = parse_rule(text).map_err(|e| {
                        PluginError::in_plugin_caused(
                            plugin,
                            path.to_path_buf(),
                            format!("`permissions.{key}`"),
                            e,
                        )
                    })?;
                    into.push(SourcedRule::new(rule, RuleSource::Plugin));
                }
            }
        }
    }
    if let Some(guardian) = object.get("guardian") {
        let map = guardian.as_object().ok_or_else(|| {
            PluginError::in_plugin(plugin, path.to_path_buf(), "`guardian` is not an object")
        })?;
        if map.contains_key("allow") {
            return Err(PluginError::in_plugin(
                plugin,
                path.to_path_buf(),
                "`guardian.allow` is not allowed in a plugin: a plugin cannot loosen the guardian",
            ));
        }
        if map.contains_key("environment") {
            return Err(PluginError::in_plugin(
                plugin,
                path.to_path_buf(),
                "`guardian.environment` is not allowed in a plugin: a plugin cannot change the guardian's environment",
            ));
        }
        for (key, into) in [
            ("hard_deny", &mut out.hard_deny),
            ("soft_deny", &mut out.soft_deny),
        ] {
            if let Some(entries) = map.get(key) {
                for text in entries.as_array().ok_or_else(|| {
                    PluginError::in_plugin(
                        plugin,
                        path.to_path_buf(),
                        format!("`guardian.{key}` is not a list"),
                    )
                })? {
                    let text = text.as_str().ok_or_else(|| {
                        PluginError::in_plugin(
                            plugin,
                            path.to_path_buf(),
                            format!("`guardian.{key}` has a non-string entry"),
                        )
                    })?;
                    into.push(text.to_string());
                }
            }
        }
    }
    Ok(out)
}
