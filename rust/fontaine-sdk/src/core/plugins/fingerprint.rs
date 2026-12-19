use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::*;
use crate::core::digest::{hex, plugin_canonical_json};
use crate::core::runtime_error::RuntimeError;

/// A stable content hash of a directory tree, `.git` excluded: a local-directory marketplace's
/// pin. A content change moves the pin even when the catalog file is untouched; a metadata-only
/// git operation does not. Symlinks are followed, so the hash covers what `copy_tree` copies;
/// directory cycles through symlinks are cut at the second visit.
pub fn content_hash(dir: &Path) -> Result<String, RuntimeError> {
    tree_hash(dir, &|_| false, &|_, bytes| bytes)
}

/// [`content_hash`] over the files `skip` does not name (by path relative to `dir`), each file's
/// bytes passed through `normalize` first.
fn tree_hash(
    dir: &Path,
    skip: &dyn Fn(&Path) -> bool,
    normalize: &dyn Fn(&Path, Vec<u8>) -> Vec<u8>,
) -> Result<String, RuntimeError> {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut visited = std::collections::HashSet::new();
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current)
            .map_err(|e| RuntimeError::caused(format!("cannot read {}", current.display()), e))?;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let kind = entry
                .file_type()
                .map_err(|e| RuntimeError::caused(format!("cannot stat {}", path.display()), e))?;
            // `symlink_metadata`-based `file_type` does not follow links; `metadata` does,
            // matching the copy that `copy_tree` makes of the tree.
            let (is_dir, is_file) = if kind.is_symlink() {
                let followed = std::fs::metadata(&path).map_err(|e| {
                    RuntimeError::caused(format!("cannot follow {}", path.display()), e)
                })?;
                (followed.is_dir(), followed.is_file())
            } else {
                (kind.is_dir(), kind.is_file())
            };
            if is_dir {
                let real = path.canonicalize().map_err(|e| {
                    RuntimeError::caused(format!("cannot resolve {}", path.display()), e)
                })?;
                if visited.insert(real) {
                    stack.push(path);
                }
            } else if is_file && !skip(path.strip_prefix(dir).unwrap_or(&path)) {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut hasher = Sha256::new();
    for file in files {
        let rel = file
            .strip_prefix(dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        let bytes = std::fs::read(&file)
            .map_err(|e| RuntimeError::caused(format!("cannot read {}", file.display()), e))?;
        hasher.update(normalize(&file, bytes));
        hasher.update([0]);
    }
    Ok(hex(&hasher.finalize()))
}

/// A definition file as hashed: canonical JSON when it parses, the raw text otherwise, and a
/// marker when it is absent, so adding or removing the file changes the fingerprint.
fn definition_text(path: &Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => plugin_canonical_json(&value),
            Err(_) => text,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "\u{0}absent".to_string(),
        Err(e) => format!("\u{0}unreadable:{:?}", e.kind()),
    }
}

/// The `${NAME}` references in `text`, minus the two the loader always supplies.
fn referenced_vars(text: &str, into: &mut BTreeSet<String>) {
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            break;
        };
        let name = &after[..end];
        if name != "CLAUDE_PLUGIN_ROOT" && name != "CLAUDE_PROJECT_DIR" {
            into.insert(name.to_string());
        }
        rest = &after[end + 1..];
    }
}

/// The `!` command lines of the plugin's skills and commands, as (file relative to the plugin
/// root, command), read from the raw bodies before any argument substitution and sorted. A skill
/// runs these through the shell tool when it is invoked.
pub fn skill_commands(dir: &PluginDir) -> Result<Vec<(String, String)>, RuntimeError> {
    let canonical_root = dir
        .root
        .canonicalize()
        .map_err(|e| RuntimeError::caused(format!("cannot resolve {}", dir.root.display()), e))?;
    let mut out = Vec::new();
    for file in dir.skills.iter().chain(&dir.commands) {
        let text = std::fs::read_to_string(&file.path)
            .map_err(|e| RuntimeError::caused(format!("cannot read {}", file.path.display()), e))?;
        let rel = file
            .path
            .strip_prefix(&canonical_root)
            .unwrap_or(&file.path)
            .to_string_lossy()
            .replace('\\', "/");
        for part in crate::core::skills::parts(&text) {
            if let crate::core::skills::Part::Command(command) = part {
                out.push((rel.clone(), command));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// A stable hash of everything a plugin checkout can make Fontaine execute, for deciding whether
/// an update changes what the user approved at install. It covers the unexpanded hook, MCP and
/// LSP definitions (the default files, the manifest's `hooks`, `mcpServers` and `lspServers`
/// values and the files they name), the `${VAR}` names they reference, the `!` command lines of
/// skills and commands, and the content of every non-markdown file (JSON as its parsed value), so a
/// script a hook or server runs under `${CLAUDE_PLUGIN_ROOT}` is covered too. Skill, agent, style and command prose is
/// left out, so ordinary content edits flow through. An `Err` means the checkout could not be
/// read; the caller treats that as "changed".
///
/// The built [`PluginBuild`](super::PluginBuild) is deliberately not hashed: its values are already expanded against
/// the per-run checkout path and the environment, so they would never match between runs.
pub fn approval_fingerprint(plugin_root: &Path) -> Result<String, RuntimeError> {
    let manifest_path = plugin_root.join(MANIFEST_FILE);
    let manifest_text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| RuntimeError::caused(format!("cannot read {}", manifest_path.display()), e))?;
    let manifest: Value = serde_json::from_str(&manifest_text)
        .map_err(|e| RuntimeError::caused(format!("{} is not JSON", manifest_path.display()), e))?;

    let mut hasher = Sha256::new();
    let mut section = |label: &str, text: &str| {
        hasher.update(label.as_bytes());
        hasher.update([0]);
        hasher.update(text.as_bytes());
        hasher.update([0]);
    };
    let mut vars = BTreeSet::new();

    for file in [HOOKS_FILE, MCP_FILE, LSP_FILE] {
        let text = definition_text(&plugin_root.join(file));
        referenced_vars(&text, &mut vars);
        section(file, &text);
    }
    for key in ["hooks", "mcpServers", "lspServers"] {
        let Some(value) = manifest.get(key) else {
            continue;
        };
        let text = plugin_canonical_json(value);
        referenced_vars(&text, &mut vars);
        section(&format!("manifest {key}"), &text);
        // A path (or list of paths) names files that merge over the defaults.
        let rels: Vec<&str> = match value {
            Value::String(rel) => vec![rel.as_str()],
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        for rel in rels {
            let text = definition_text(&plugin_root.join(rel));
            referenced_vars(&text, &mut vars);
            section(&format!("manifest {key} file {rel}"), &text);
        }
    }
    section(
        "variables",
        &vars.iter().cloned().collect::<Vec<_>>().join("\n"),
    );

    // The component lists come from the same discovery a session runs, without hashing its
    // expanded output.
    let name = manifest
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RuntimeError::new(format!("{} has no `name`", manifest_path.display())))?;
    let ctx = PluginContext {
        project_root: Path::new("."),
        env: &|_| None,
    };
    let build = build_plugin(plugin_root, name, &ctx)
        .map_err(|e| RuntimeError::caused("cannot build the plugin", e))?;
    let mut lines: Vec<String> = skill_commands(&build.dir)?
        .into_iter()
        .map(|(rel, command)| format!("{rel}\0{command}"))
        .collect();
    lines.sort();
    section("skill commands", &lines.join("\n"));

    // Markdown under the component bases is prompt text; markdown elsewhere (a script's
    // template, a file a hook reads) can be executable surface, so it is hashed.
    // Component paths are canonical (verbatim `\\?\` on Windows), so strip the canonical root.
    let canonical_root = plugin_root.canonicalize().map_err(|e| {
        RuntimeError::caused(format!("cannot resolve {}", plugin_root.display()), e)
    })?;
    let mut bases: Vec<PathBuf> = Vec::new();
    for (files, depth) in [
        (&build.dir.skills, 1),
        (&build.dir.commands, 0),
        (&build.dir.agents, 0),
        (&build.dir.styles, 0),
    ] {
        for file in files {
            let mut base = file.path.parent();
            for _ in 0..depth + file.segments.len() {
                base = base.and_then(Path::parent);
            }
            if let Some(base) = base.and_then(|b| b.strip_prefix(&canonical_root).ok()) {
                bases.push(base.to_path_buf());
            }
        }
    }
    // JSON is hashed as its parsed value, so reordered keys or reformatting are not a change.
    let tree = tree_hash(
        plugin_root,
        &|rel| {
            rel.extension().is_some_and(|e| e == "md") && bases.iter().any(|b| rel.starts_with(b))
        },
        &|path, bytes| {
            if path.extension().is_some_and(|e| e == "json")
                && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            {
                return plugin_canonical_json(&value).into_bytes();
            }
            bytes
        },
    )?;
    section("files", &tree);
    Ok(hex(&hasher.finalize()))
}
