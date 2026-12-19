use std::path::Path;

use serde_json::Value;

use super::registry::valid_plugin_name;
use super::*;

/// A parsed marketplace catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub name: String,
    pub plugins: Vec<CatalogPlugin>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogPlugin {
    pub name: String,
    pub source: CatalogSource,
    pub description: Option<String>,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogSource {
    /// A relative path inside the marketplace repository.
    Path(String),
    Github {
        repo: String,
        r#ref: Option<String>,
        sha: Option<String>,
    },
    Url {
        url: String,
        r#ref: Option<String>,
        sha: Option<String>,
    },
}

impl CatalogSource {
    /// One line for the registry's `source` column.
    pub fn display(&self) -> String {
        match self {
            CatalogSource::Path(path) => path.clone(),
            CatalogSource::Github { repo, .. } => format!("github:{repo}"),
            CatalogSource::Url { url, .. } => format!("url:{url}"),
        }
    }
}

/// Parses a marketplace catalog, naming the file in its errors.
pub fn parse_catalog(text: &str, path: &Path) -> Result<Catalog, PluginError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|e| PluginError::in_file_caused(path.to_path_buf(), "not JSON", e))?;
    let object = value.as_object().ok_or_else(|| {
        PluginError::in_file(path.to_path_buf(), "the catalog is not a JSON object")
    })?;
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| PluginError::in_file(path.to_path_buf(), "the catalog has no `name`"))?;
    if !valid_plugin_name(&name) {
        return Err(PluginError::in_file(
            path.to_path_buf(),
            format!("`{name}` is not a marketplace name"),
        ));
    }
    let entries = object
        .get("plugins")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            PluginError::in_file(path.to_path_buf(), "the catalog has no `plugins` array")
        })?;
    let mut plugins = Vec::new();
    for entry in entries {
        let entry = entry.as_object().ok_or_else(|| {
            PluginError::in_file(path.to_path_buf(), "a `plugins` entry is not an object")
        })?;
        let plugin_name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                PluginError::in_file(path.to_path_buf(), "a `plugins` entry has no `name`")
            })?;
        if !valid_plugin_name(&plugin_name) {
            return Err(PluginError::in_file(
                path.to_path_buf(),
                format!("`{plugin_name}` is not a plugin name"),
            ));
        }
        let source = parse_source(entry.get("source"), path)?;
        plugins.push(CatalogPlugin {
            name: plugin_name,
            source,
            description: entry
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string),
            version: entry
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
    }
    Ok(Catalog { name, plugins })
}

/// A `ref`, `sha` or `url` that reaches `git` as a positional argument. git reads a leading `-`
/// as an option, so such a value is refused here rather than at the shell-out.
fn git_positional_ok(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-') && !value.chars().any(char::is_whitespace)
}

fn parse_source(value: Option<&Value>, path: &Path) -> Result<CatalogSource, PluginError> {
    let Some(value) = value else {
        return Err(PluginError::in_file(
            path.to_path_buf(),
            "a `plugins` entry has no `source`",
        ));
    };
    if let Some(rel) = value.as_str() {
        return Ok(CatalogSource::Path(rel.to_string()));
    }
    let object = value.as_object().ok_or_else(|| {
        PluginError::in_file(
            path.to_path_buf(),
            "a plugin `source` must be a relative path or an object",
        )
    })?;
    let kind = object
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            PluginError::in_file(
                path.to_path_buf(),
                "a plugin `source` object has no `source`",
            )
        })?;
    let r#ref = object
        .get("ref")
        .and_then(Value::as_str)
        .map(str::to_string);
    let sha = object
        .get("sha")
        .and_then(Value::as_str)
        .map(str::to_string);
    if r#ref
        .as_deref()
        .is_some_and(|value| !git_positional_ok(value))
    {
        return Err(PluginError::in_file(
            path.to_path_buf(),
            "a plugin `source` `ref` must be a non-empty branch or tag name",
        ));
    }
    if sha
        .as_deref()
        .is_some_and(|value| !git_positional_ok(value))
    {
        return Err(PluginError::in_file(
            path.to_path_buf(),
            "a plugin `source` `sha` must be a non-empty commit hash",
        ));
    }
    match kind {
        "github" => {
            let repo = object.get("repo").and_then(Value::as_str).ok_or_else(|| {
                PluginError::in_file(path.to_path_buf(), "a `github` source has no `repo`")
            })?;
            if !git_positional_ok(repo) {
                return Err(PluginError::in_file(
                    path.to_path_buf(),
                    "a `github` source `repo` must be a non-empty `owner/repo`",
                ));
            }
            Ok(CatalogSource::Github {
                repo: repo.to_string(),
                r#ref,
                sha,
            })
        }
        "url" => {
            let url = object.get("url").and_then(Value::as_str).ok_or_else(|| {
                PluginError::in_file(path.to_path_buf(), "a `url` source has no `url`")
            })?;
            if !git_positional_ok(url) {
                return Err(PluginError::in_file(
                    path.to_path_buf(),
                    "a plugin `source` `url` must be a non-empty git URL",
                ));
            }
            Ok(CatalogSource::Url {
                url: url.to_string(),
                r#ref,
                sha,
            })
        }
        other => Err(PluginError::in_file(
            path.to_path_buf(),
            format!(
                "the plugin source type `{other}` is not supported; Fontaine installs `github`, `url` and relative-path sources only"
            ),
        )),
    }
}
