use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::*;

/// `plugins.toml`: the user-scope registry of marketplaces and installed plugins.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    #[serde(default)]
    pub marketplace: Vec<MarketplaceEntry>,
    #[serde(default)]
    pub plugin: Vec<InstalledPlugin>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketplaceEntry {
    pub name: String,
    /// A git URL or a local directory path.
    pub url: String,
    /// Pinned catalog commit; a content hash for a local directory.
    pub pin: String,
    /// `Some(false)` opts this marketplace out of auto-update; absent follows `[plugins]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_update: Option<bool>,
    /// A validated revision waiting in `.staged-<name>` for the next interactive start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_pin: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledPlugin {
    pub name: String,
    pub marketplace: String,
    /// One line naming where the plugin came from, kept for display; updates re-read the entry
    /// from the pinned catalog.
    pub source: String,
    /// Pinned install commit; a path source shares the marketplace's pin.
    pub pin: String,
    pub enabled: bool,
    /// Fingerprint of the executable surface the user saw at install or at the last manual
    /// update; an entry without one (installed by an older build) is never auto-updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<String>,
    /// A newer revision auto-update refused to apply because its executable surface differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_pin: Option<String>,
    /// A validated revision waiting in `.staged-<name>` for the next interactive start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_pin: Option<String>,
    /// `Some(false)` opts this plugin out of auto-update; absent follows `[plugins]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_update: Option<bool>,
}

/// Where a validated revision waits beside the live checkout until the next start swaps it in.
pub fn staged_dir(checkout: &Path) -> PathBuf {
    sibling(checkout, ".staged-", "")
}

/// A sibling of `checkout` named `<prefix><checkout name><suffix>`.
fn sibling(checkout: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let name = checkout.file_name().unwrap_or_default().to_string_lossy();
    checkout
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{prefix}{name}{suffix}"))
}

pub fn registry_path(config_dir: &Path) -> PathBuf {
    config_dir.join(REGISTRY_FILE)
}

pub fn marketplace_dir(config_dir: &Path, marketplace: &str) -> PathBuf {
    config_dir
        .join(PLUGINS_DIR)
        .join(MARKETPLACES_DIR)
        .join(marketplace)
}

pub fn checkout_dir(config_dir: &Path, marketplace: &str, plugin: &str) -> PathBuf {
    config_dir
        .join(PLUGINS_DIR)
        .join(INSTALLED_DIR)
        .join(marketplace)
        .join(plugin)
}

/// The short form of a pin for display; safe on a hand-edited, non-ASCII pin.
pub fn short_pin(pin: &str) -> &str {
    let mut end = pin.len().min(7);
    while !pin.is_char_boundary(end) {
        end -= 1;
    }
    &pin[..end]
}

/// Reads the registry without taking its lock; a caller that mutates it must hold
/// [`crate::core::file_lock::lock`] on [`registry_path`] around the read-modify-write. A missing file
/// is an empty registry.
pub fn read_registry(config_dir: &Path) -> Result<Registry, PluginError> {
    let path = registry_path(config_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Registry::default()),
        Err(e) => {
            return Err(PluginError::in_file_caused(path, "cannot read it", e));
        }
    };
    let registry: Registry = toml::from_str(&text).map_err(|e: toml::de::Error| {
        PluginError::in_file(
            path.clone(),
            crate::core::config::bare_toml_message(&text, e.span(), e.message()),
        )
    })?;
    registry_names_valid(&registry).map_err(|message| PluginError::in_file(path, message))?;
    Ok(registry)
}

/// Writes the registry atomically, owner-only.
pub fn write_registry(config_dir: &Path, registry: &Registry) -> Result<(), PluginError> {
    let path = registry_path(config_dir);
    let text = toml::to_string_pretty(registry)
        .map_err(|e| PluginError::in_file_caused(path.clone(), "cannot encode the registry", e))?;
    crate::core::owner_only::write_atomic(&path, text.as_bytes())
        .map_err(|e| PluginError::in_file_caused(path, "cannot write it", e))
}

/// Schema check for `plugins.toml` text, used by the docs check.
pub fn validate_plugins_toml(text: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let registry: Registry = toml::from_str(text)?;
    registry_names_valid(&registry)?;
    Ok(())
}

/// Whether every registry name is a valid path component and composed MCP name. A corrupt or
/// hand-edited registry must not steer a checkout path outside the plugins tree.
pub(super) fn registry_names_valid(registry: &Registry) -> Result<(), String> {
    for entry in &registry.marketplace {
        if !valid_plugin_name(&entry.name) {
            return Err(format!("`{}` is not a marketplace name", entry.name));
        }
    }
    for entry in &registry.plugin {
        if !valid_plugin_name(&entry.name) {
            return Err(format!("`{}` is not a plugin name", entry.name));
        }
        if !valid_plugin_name(&entry.marketplace) {
            return Err(format!("`{}` is not a marketplace name", entry.marketplace));
        }
    }
    Ok(())
}

/// Plugin and marketplace names: letters, digits, `_` and `-`, starting alphanumeric, never
/// containing `__` (the separator MCP tool names split on). `.` stays out so a composed MCP
/// server name (`plugin_<name>_<server>`) is always a valid rule and tool name.
pub fn valid_plugin_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && !name.contains("__")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}
