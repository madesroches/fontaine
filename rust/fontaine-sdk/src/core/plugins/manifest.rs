use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::components::{LspSources, parse_hooks, parse_lsp, parse_mcp, parse_permissions};
use super::registry::{registry_names_valid, valid_plugin_name};
use super::*;

/// Loads the installed, enabled plugins from the registry. A missing registry loads nothing; a
/// corrupt one loads nothing and warns once; a plugin whose checkout vanished contributes
/// nothing and warns once. A plugin whose manifest or component no longer validates is the
/// error.
pub fn load_installed(
    config_dir: &Path,
    ctx: &PluginContext<'_>,
) -> Result<PluginContributions, PluginError> {
    let path = registry_path(config_dir);
    let text = match crate::core::file_lock::read_shared(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PluginContributions::default());
        }
        Err(e) => {
            return Ok(PluginContributions {
                warnings: vec![format!(
                    "{} cannot be read ({}): no plugin loads until it is fixed or removed",
                    path.display(),
                    crate::tools::error_chain::chain(&e)
                )],
                ..PluginContributions::default()
            });
        }
    };
    let registry: Registry = match toml::from_str(&text) {
        Ok(registry) => registry,
        Err(e) => {
            return Ok(PluginContributions {
                warnings: vec![format!(
                    "{} cannot be used ({}): no plugin loads until it is fixed or removed",
                    path.display(),
                    crate::core::config::bare_toml_message(&text, e.span(), e.message())
                )],
                ..PluginContributions::default()
            });
        }
    };
    if let Err(message) = registry_names_valid(&registry) {
        return Ok(PluginContributions {
            warnings: vec![format!(
                "{} cannot be used ({message}): no plugin loads until it is fixed or removed",
                path.display()
            )],
            ..PluginContributions::default()
        });
    }

    let mut out = PluginContributions::default();
    for entry in registry.plugin.iter().filter(|entry| entry.enabled) {
        let root = checkout_dir(config_dir, &entry.marketplace, &entry.name);
        if !root.is_dir() {
            out.warnings.push(format!(
                "plugin `{}` is installed but its checkout {} is missing; it contributes nothing",
                entry.name,
                root.display()
            ));
            continue;
        }
        let build = build_plugin(&root, &entry.name, ctx)?;
        for name in build.servers.keys() {
            if out.servers.contains_key(name) {
                return Err(PluginError::in_plugin(
                    &entry.name,
                    root.join(MANIFEST_FILE),
                    format!(
                        "its MCP server `{name}` collides with another installed plugin's server"
                    ),
                ));
            }
        }
        out.builds.push(build.clone());
        out.dirs.push(build.dir);
        out.hooks.extend(build.hooks);
        out.servers.extend(build.servers);
        out.lsp_servers.extend(build.lsp_servers);
        out.deny.extend(build.deny);
        out.ask.extend(build.ask);
        out.hard_deny.extend(build.hard_deny);
        out.soft_deny.extend(build.soft_deny);
        out.warnings.extend(build.warnings);
    }
    Ok(out)
}

/// Reads, validates and resolves one installed plugin directory. Used by startup and by the CLI
/// before an install or update is recorded.
pub fn build_plugin(
    root: &Path,
    registry_name: &str,
    ctx: &PluginContext<'_>,
) -> Result<PluginBuild, PluginError> {
    if !valid_plugin_name(registry_name) {
        return Err(PluginError::in_file(
            root.join(MANIFEST_FILE),
            format!("`{registry_name}` is not a plugin name"),
        ));
    }
    let manifest_path = root.join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| {
        PluginError::in_plugin_caused(registry_name, manifest_path.clone(), "cannot read it", e)
    })?;
    let manifest: Value = serde_json::from_str(&text).map_err(|e| {
        PluginError::in_plugin_caused(registry_name, manifest_path.clone(), "not JSON", e)
    })?;
    let object = manifest.as_object().ok_or_else(|| {
        PluginError::in_plugin(
            registry_name,
            manifest_path.clone(),
            "the manifest is not a JSON object",
        )
    })?;

    let mut warnings = Vec::new();
    for key in ["dependencies", "userConfig", "settings"] {
        if object.contains_key(key) {
            warn_once(
                &mut warnings,
                format!("plugin `{registry_name}` carries `{key}`, which Fontaine does not use"),
            );
        }
    }
    for dir in ["lspServers", "bin", "themes", "monitors", "workflows"] {
        if root.join(dir).exists() {
            warn_once(
                &mut warnings,
                format!(
                    "plugin `{registry_name}` has a `{dir}/` component, which Fontaine does not use"
                ),
            );
        }
    }
    if root.join("settings.json").is_file() {
        warn_once(
            &mut warnings,
            format!("plugin `{registry_name}` has a `settings.json`, which Fontaine does not use"),
        );
    }
    if root.join("channels").exists() {
        warn_once(
            &mut warnings,
            format!(
                "plugin `{registry_name}` has a `channels` component, which Fontaine does not use"
            ),
        );
    }

    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            PluginError::in_plugin(
                registry_name,
                manifest_path.clone(),
                "the manifest has no `name`",
            )
        })?;
    if name != registry_name {
        return Err(PluginError::in_plugin(
            registry_name,
            manifest_path.clone(),
            format!("the manifest names `{name}`, not the catalog entry `{registry_name}`"),
        ));
    }

    let mut build = PluginBuild::default();
    build.dir.name = registry_name.to_string();
    build.dir.root = root.to_path_buf();
    let mut env_vars = BTreeSet::new();

    let canonical_root = root.canonicalize().map_err(|e| {
        PluginError::in_plugin_caused(registry_name, root.to_path_buf(), "cannot resolve it", e)
    })?;

    let mcp_paths = manifest_file_paths(
        object,
        "mcpServers",
        registry_name,
        &manifest_path,
        &mut warnings,
    )?;
    let hook_paths = manifest_file_paths(
        object,
        "hooks",
        registry_name,
        &manifest_path,
        &mut warnings,
    )?;
    let mcp_extra = resolved_component_paths(&canonical_root, root, registry_name, mcp_paths)?;
    let hook_extra = resolved_component_paths(&canonical_root, root, registry_name, hook_paths)?;

    let mcp = parse_mcp(
        root,
        registry_name,
        ctx,
        &mut warnings,
        &mut env_vars,
        &mcp_extra,
    )?;
    for (bare, composed) in &mcp.composed {
        build.dir.mcp_names.insert(bare.clone(), composed.clone());
    }
    build.servers = mcp.servers;
    build.summary.servers = build.servers.len();

    build.lsp_servers = parse_lsp(
        &LspSources {
            root,
            canonical_root: &canonical_root,
            plugin: registry_name,
            manifest: object,
            manifest_path: &manifest_path,
        },
        ctx,
        &mut warnings,
        &mut env_vars,
    )?;
    build.summary.lsp_servers = build.lsp_servers.len();

    build.hooks = parse_hooks(
        root,
        registry_name,
        ctx,
        &build.dir.mcp_names,
        &mut warnings,
        &mut env_vars,
        &hook_extra,
    )?;
    build.summary.hooks = build.hooks.len();
    build.env_vars = env_vars;

    let permissions = parse_permissions(&manifest, registry_name, &manifest_path)?;
    build.deny = permissions.deny;
    build.ask = permissions.ask;
    build.hard_deny = permissions.hard_deny;
    build.soft_deny = permissions.soft_deny;
    build.summary.deny = build.deny.len();
    build.summary.ask = build.ask.len();
    build.summary.hard_deny = build.hard_deny.len();
    build.summary.soft_deny = build.soft_deny.len();

    // Skills: the default directory plus every manifest `skills` path.
    let mut skill_bases = Vec::new();
    if root.join("skills").is_dir() {
        skill_bases.push(inside(
            &canonical_root,
            &root.join("skills"),
            registry_name,
        )?);
    }
    if let Some(extra) = strings_of(object, "skills", registry_name, &manifest_path)? {
        for rel in extra {
            skill_bases.push(inside(&canonical_root, &root.join(&rel), registry_name)?);
        }
    }
    for base in skill_bases {
        for file in skill_components(&base) {
            build.dir.skills.push(file);
        }
    }
    build.summary.skills = build.dir.skills.len();

    // Commands, agents and output styles: a manifest path replaces the default scan.
    for (key, default, into) in [
        ("commands", "commands", &mut build.dir.commands),
        ("agents", "agents", &mut build.dir.agents),
        ("outputStyles", "output-styles", &mut build.dir.styles),
    ] {
        let bases = match strings_of(object, key, registry_name, &manifest_path)? {
            Some(list) => list
                .into_iter()
                .map(|rel| inside(&canonical_root, &root.join(&rel), registry_name))
                .collect::<Result<Vec<_>, _>>()?,
            None => {
                let default = root.join(default);
                if default.is_dir() {
                    vec![inside(&canonical_root, &default, registry_name)?]
                } else {
                    Vec::new()
                }
            }
        };
        for base in bases {
            if key == "outputStyles" {
                for file in markdown_files(&base, &[]) {
                    into.push(file);
                }
            } else {
                let mut files = Vec::new();
                walk_markdown(&base, &mut Vec::new(), &mut files);
                into.extend(files);
            }
        }
    }
    build.summary.agents = build.dir.agents.len();
    build.summary.styles = build.dir.styles.len();
    build.summary.skills += build.dir.commands.len();

    build.warnings = warnings;
    Ok(build)
}

/// A path the manifest names must stay inside the plugin checkout.
pub(super) fn inside(root: &Path, path: &Path, plugin: &str) -> Result<PathBuf, PluginError> {
    let resolved = path.canonicalize().map_err(|e| {
        PluginError::in_plugin_caused(plugin, path.to_path_buf(), "cannot resolve it", e)
    })?;
    if !resolved.starts_with(root) {
        return Err(PluginError::in_plugin(
            plugin,
            path.to_path_buf(),
            "a component path points outside the plugin",
        ));
    }
    Ok(resolved)
}

/// The manifest `hooks` / `mcpServers` key: a path or list of paths naming files that merge
/// over the default file. Inline config objects are Claude Code's other form; Fontaine loads
/// only the path form, so an inline object contributes nothing and warns.
fn manifest_file_paths(
    object: &serde_json::Map<String, Value>,
    key: &str,
    plugin: &str,
    path: &Path,
    warnings: &mut Vec<String>,
) -> Result<Option<Vec<String>>, PluginError> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    if let Some(text) = value.as_str() {
        return Ok(Some(vec![text.to_string()]));
    }
    let Some(items) = value.as_array() else {
        warn_once(
            warnings,
            format!(
                "plugin `{plugin}` has an inline `{key}` manifest key, which Fontaine does not load; it contributes nothing"
            ),
        );
        return Ok(None);
    };
    let mut out = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(PluginError::in_plugin(
                plugin,
                path.to_path_buf(),
                format!("a `{key}` component path is not a string"),
            ));
        };
        out.push(text.to_string());
    }
    Ok(Some(out))
}

/// Resolves manifest-named component paths, keeping each inside the plugin checkout.
fn resolved_component_paths(
    canonical_root: &Path,
    checkout: &Path,
    plugin: &str,
    rels: Option<Vec<String>>,
) -> Result<Vec<PathBuf>, PluginError> {
    let Some(rels) = rels else {
        return Ok(Vec::new());
    };
    rels.into_iter()
        .map(|rel| inside(canonical_root, &checkout.join(rel), plugin))
        .collect()
}

/// A manifest component-path key: one string or an array of strings. A non-string entry is a
/// load error naming the plugin, not something to skip over.
fn strings_of(
    object: &serde_json::Map<String, Value>,
    key: &str,
    plugin: &str,
    path: &Path,
) -> Result<Option<Vec<String>>, PluginError> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    if let Some(text) = value.as_str() {
        return Ok(Some(vec![text.to_string()]));
    }
    let Some(items) = value.as_array() else {
        return Err(PluginError::in_plugin(
            plugin,
            path.to_path_buf(),
            format!("the `{key}` component path is not a string or a list of strings"),
        ));
    };
    let mut out = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(PluginError::in_plugin(
                plugin,
                path.to_path_buf(),
                format!("a `{key}` component path is not a string"),
            ));
        };
        out.push(text.to_string());
    }
    Ok(Some(out))
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = read.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    paths
}

/// Skills at a base the manifest or default layout names: a file is one skill, a directory
/// holds `<name>/SKILL.md` subdirectories.
fn skill_components(base: &Path) -> Vec<PluginFile> {
    if base.is_file() {
        return (base.extension().is_some_and(|e| e == "md"))
            .then(|| PluginFile {
                path: base.to_path_buf(),
                segments: Vec::new(),
            })
            .into_iter()
            .collect();
    }
    sorted_entries(base)
        .into_iter()
        .filter(|p| p.is_dir())
        .filter_map(|child| {
            let file = child.join(crate::core::extensions::SKILL_FILE);
            file.is_file().then_some(PluginFile {
                path: file,
                segments: Vec::new(),
            })
        })
        .collect()
}

fn markdown_files(dir: &Path, segments: &[String]) -> Vec<PluginFile> {
    if dir.is_file() {
        return vec![PluginFile {
            path: dir.to_path_buf(),
            segments: segments.to_vec(),
        }];
    }
    sorted_entries(dir)
        .into_iter()
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "md"))
        .map(|path| PluginFile {
            path,
            segments: segments.to_vec(),
        })
        .collect()
}

fn walk_markdown(dir: &Path, segments: &mut Vec<String>, out: &mut Vec<PluginFile>) {
    if dir.is_file() {
        if dir.extension().is_some_and(|e| e == "md") {
            out.push(PluginFile {
                path: dir.to_path_buf(),
                segments: segments.clone(),
            });
        }
        return;
    }
    for entry in sorted_entries(dir) {
        if entry.is_dir() {
            let name = entry
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            segments.push(name);
            walk_markdown(&entry, segments, out);
            segments.pop();
        } else if entry.is_file() && entry.extension().is_some_and(|e| e == "md") {
            out.push(PluginFile {
                path: entry,
                segments: segments.clone(),
            });
        }
    }
}
