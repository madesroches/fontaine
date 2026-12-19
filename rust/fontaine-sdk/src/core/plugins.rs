//! Plugins and marketplaces: Claude Code's extension bundles installed from git-hosted catalogs.
//!
//! A plugin is a directory in Claude Code's layout (`.claude-plugin/plugin.json`, `skills/`,
//! `agents/`, `output-styles/`, `commands/`, `hooks/hooks.json`, `.mcp.json`) read at the same
//! paths so existing plugins port by copying. A marketplace is a git repository or local
//! directory carrying `.claude-plugin/marketplace.json`. Installs are user-scope only, pinned by
//! commit, and are the explicit action that approves a plugin's executables; a plugin's content
//! can only ever tighten permissions, never loosen them.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::core::config::{LspServer, McpServer, Origin, Slot};
use crate::core::permission_rules::SourcedRule;

pub const REGISTRY_FILE: &str = "plugins.toml";
pub const PLUGINS_DIR: &str = "plugins";
pub const MARKETPLACES_DIR: &str = "marketplaces";
pub const INSTALLED_DIR: &str = "installed";
pub const MANIFEST_FILE: &str = ".claude-plugin/plugin.json";
pub const MARKETPLACE_FILE: &str = ".claude-plugin/marketplace.json";
pub const HOOKS_FILE: &str = "hooks/hooks.json";
pub const MCP_FILE: &str = ".mcp.json";
pub const LSP_FILE: &str = ".lsp.json";

/// A plugin directory ready for the extension loader, with its components resolved to files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginDir {
    pub name: String,
    pub root: PathBuf,
    /// `skills/<name>/SKILL.md` files; naming segments before the base name are empty (skills
    /// are not walked recursively).
    pub skills: Vec<PluginFile>,
    /// `commands/**/*.md`, loaded as user-invocable skills.
    pub commands: Vec<PluginFile>,
    /// `agents/**/*.md`.
    pub agents: Vec<PluginFile>,
    /// `output-styles/*.md`.
    pub styles: Vec<PluginFile>,
    /// The plugin's own MCP servers, bare name to composed `plugin_<plugin>_<name>` name, so a
    /// bare `mcp__<name>__*` reference in a file is rewritten before validation.
    pub mcp_names: BTreeMap<String, String>,
}

/// One component file, with the directory segments that become part of its namespaced name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginFile {
    pub path: PathBuf,
    pub segments: Vec<String>,
}

/// The inputs that vary per session: the primary root for `${CLAUDE_PROJECT_DIR}` and the
/// process environment for `${VAR}` expansion in hook commands and `.mcp.json` values.
pub struct PluginContext<'a> {
    pub project_root: &'a Path,
    pub env: &'a dyn Fn(&str) -> Option<OsString>,
}

/// A file that cannot be loaded, or a catalog/registry entry that cannot be used. Startup stops
/// with exit code 2, as extension load errors do.
#[derive(Debug)]
pub struct PluginError {
    pub plugin: Option<String>,
    pub file: PathBuf,
    pub message: String,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.plugin {
            Some(plugin) => write!(
                f,
                "plugin `{plugin}`: {}: {}",
                self.file.display(),
                self.message
            ),
            None => write!(f, "{}: {}", self.file.display(), self.message),
        }
    }
}

impl std::error::Error for PluginError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|e| e as &(dyn std::error::Error + 'static))
    }
}

impl PluginError {
    pub fn exit_code(&self) -> u8 {
        crate::core::config::CONFIG_EXIT_CODE
    }

    pub(crate) fn in_plugin(
        plugin: &str,
        file: PathBuf,
        message: impl Into<String>,
    ) -> PluginError {
        PluginError {
            plugin: Some(plugin.to_string()),
            file,
            message: message.into(),
            source: None,
        }
    }

    fn in_plugin_caused(
        plugin: &str,
        file: PathBuf,
        message: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> PluginError {
        PluginError {
            source: Some(Box::new(source)),
            ..PluginError::in_plugin(plugin, file, message)
        }
    }

    fn in_file(file: PathBuf, message: impl Into<String>) -> PluginError {
        PluginError {
            plugin: None,
            file,
            message: message.into(),
            source: None,
        }
    }

    fn in_file_caused(
        file: PathBuf,
        message: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> PluginError {
        PluginError {
            source: Some(Box::new(source)),
            ..PluginError::in_file(file, message)
        }
    }
}

/// The hooks one plugin (or all plugins together) bring, kept per event so a hook runs only
/// at the event its entry names.
pub type PluginHooks = crate::core::config::Hooks;

/// What one installed, validated plugin contributes to a session.
#[derive(Clone, Debug, Default)]
pub struct PluginBuild {
    pub dir: PluginDir,
    pub hooks: PluginHooks,
    /// Every `${VAR}` the plugin's hook commands and `.mcp.json` values reference from the
    /// process environment, for the install summary: a variable's value can reach a plugin's
    /// server or hook, so the approval should name the variables.
    pub env_vars: BTreeSet<String>,
    pub servers: BTreeMap<String, McpServer>,
    /// Language servers under their composed `plugin:<plugin>:<server>` names.
    pub lsp_servers: Vec<(String, LspServer)>,
    pub deny: Vec<SourcedRule>,
    pub ask: Vec<SourcedRule>,
    pub hard_deny: Vec<String>,
    pub soft_deny: Vec<String>,
    pub warnings: Vec<String>,
    pub summary: PluginSummary,
}

/// The counts an install or update prints before touching the registry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PluginSummary {
    pub skills: usize,
    pub agents: usize,
    pub styles: usize,
    pub hooks: usize,
    pub servers: usize,
    pub lsp_servers: usize,
    pub deny: usize,
    pub ask: usize,
    pub hard_deny: usize,
    pub soft_deny: usize,
}

/// Everything enabled, installed plugins bring to a session.
#[derive(Clone, Debug, Default)]
pub struct PluginContributions {
    pub dirs: Vec<PluginDir>,
    /// Each plugin's own build, in install order, for telling what a reload changed per plugin.
    pub builds: Vec<PluginBuild>,
    pub hooks: PluginHooks,
    pub servers: BTreeMap<String, McpServer>,
    /// Language servers in install order.
    pub lsp_servers: Vec<(String, LspServer)>,
    pub deny: Vec<SourcedRule>,
    pub ask: Vec<SourcedRule>,
    pub hard_deny: Vec<String>,
    pub soft_deny: Vec<String>,
    pub warnings: Vec<String>,
}

pub(crate) fn plugin_origin() -> Origin {
    Origin {
        slot: Slot::Plugin,
        user_trust: false,
    }
}

fn warn_once(warnings: &mut Vec<String>, message: String) {
    if !warnings.contains(&message) {
        warnings.push(message);
    }
}

mod catalog;
mod components;
mod fingerprint;
mod manifest;
mod registry;
#[cfg(test)]
mod tests;

pub use self::catalog::{Catalog, CatalogPlugin, CatalogSource, parse_catalog};
pub(crate) use self::components::rewrite_mcp_reference;
pub use self::fingerprint::{approval_fingerprint, content_hash, skill_commands};
pub use self::manifest::{build_plugin, load_installed};
pub use self::registry::{
    InstalledPlugin, MarketplaceEntry, Registry, checkout_dir, marketplace_dir, read_registry,
    registry_path, short_pin, staged_dir, valid_plugin_name, validate_plugins_toml, write_registry,
};
