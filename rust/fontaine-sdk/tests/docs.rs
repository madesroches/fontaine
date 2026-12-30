//! Validates the documentation tree: every ```toml block parses against the schema it names,
//! every relative link resolves, and no placeholder markers are left behind.

use std::path::{Path, PathBuf};

use fontaine_sdk::core::config::{Column, validate_settings};
use fontaine_sdk::core::credentials::validate_credentials_toml;
use fontaine_sdk::core::plugins::validate_plugins_toml;
use fontaine_sdk::core::trust::validate_trust_toml;
use fontaine_sdk::tools::error_chain::chain;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn docs_pages(root: &Path) -> Vec<PathBuf> {
    let mut pages: Vec<PathBuf> = std::fs::read_dir(root.join("docs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    pages.sort();
    pages
}

/// Docs pages plus the other markdown files whose links are checked.
fn checked_files(root: &Path) -> Vec<PathBuf> {
    let mut files = docs_pages(root);
    files.push(root.join("README.md"));
    files.push(root.join("evals/README.md"));
    files.push(root.join("rust/fontaine-sdk/README.md"));
    files
}

struct Fence {
    info: String,
    body: String,
    line: usize,
}

fn fences(text: &str) -> Vec<Fence> {
    let mut out = Vec::new();
    let mut open: Option<Fence> = None;
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            match open.take() {
                Some(fence) => out.push(fence),
                None => {
                    open = Some(Fence {
                        info: rest.trim().to_string(),
                        body: String::new(),
                        line: i + 1,
                    })
                }
            }
        } else if let Some(fence) = open.as_mut() {
            fence.body.push_str(line);
            fence.body.push('\n');
        }
    }
    assert!(open.is_none(), "unterminated code fence");
    out
}

fn prose_without_fences(text: &str) -> String {
    let mut out = String::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Where an inline code span opened by `run` backticks closes: the index just past the next
/// run of exactly `run` backticks at or after `from`, or `None` when there is none.
fn code_span_end(text: &str, from: usize, run: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = from;
    while at < bytes.len() {
        if bytes[at] == b'`' {
            let len = bytes[at..].iter().take_while(|b| **b == b'`').count();
            if len == run {
                return Some(at + len);
            }
            at += len;
        } else {
            at += 1;
        }
    }
    None
}

/// The text with every inline code span replaced by a space: a code span is not a link, as an
/// unmatched backtick run is literal text, so `[text](name.md)` written in one names no file.
fn without_code_spans(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    loop {
        let Some(at) = rest.find('`') else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        let run = after.len() - after.trim_start_matches('`').len();
        match code_span_end(after, run, run) {
            Some(end) => {
                out.push(' ');
                rest = &after[end..];
            }
            None => {
                out.push_str(&after[..run]);
                rest = &after[run..];
            }
        }
    }
}

#[test]
fn every_toml_block_validates() {
    let root = repo_root();
    let mut checked = 0;
    for page in docs_pages(&root) {
        let text = std::fs::read_to_string(&page).unwrap();
        for fence in fences(&text) {
            let mut words = fence.info.split_whitespace();
            if words.next() != Some("toml") {
                continue;
            }
            let schema = words.next();
            let result = match schema {
                Some("trust.toml") => validate_trust_toml(&fence.body),
                Some("credentials.toml") => validate_credentials_toml(&fence.body),
                Some("plugins.toml") => validate_plugins_toml(&fence.body).map_err(|e| chain(&*e)),
                Some("Cargo.toml") => toml::from_str::<toml::Table>(&fence.body)
                    .map(drop)
                    .map_err(|e| e.to_string()),
                Some("skill-trust.toml") => {
                    fontaine_sdk::core::skill_trust::validate_skill_trust_toml(&fence.body)
                }
                None => {
                    validate_settings(&fence.body, &page, Column::User).map_err(|e| e.to_string())
                }
                Some(other) => panic!(
                    "{}:{}: unknown toml block target `{other}`",
                    page.display(),
                    fence.line
                ),
            };
            if let Err(e) = result {
                panic!(
                    "{}:{}: toml block does not validate: {e}\n{}",
                    page.display(),
                    fence.line,
                    fence.body
                );
            }
            checked += 1;
        }
    }
    assert!(checked > 0, "found no toml blocks to check");
}

// Links leaving docs/ are absolute so the published site can follow them; they must still
// name a path that exists in the repository.
const REPO_BLOB_PREFIX: &str = "https://github.com/madesroches/fontaine/blob/main/";
const REPO_TREE_PREFIX: &str = "https://github.com/madesroches/fontaine/tree/main/";

#[test]
fn every_relative_link_resolves() {
    let root = repo_root();
    for file in checked_files(&root) {
        let text = std::fs::read_to_string(&file).unwrap();
        let prose = without_code_spans(&prose_without_fences(&text));
        let mut rest = prose.as_str();
        while let Some(start) = rest.find("](") {
            let after = &rest[start + 2..];
            let Some(end) = after.find(')') else { break };
            let target = &after[..end];
            rest = &after[end..];

            let path_part = target.split('#').next().unwrap();
            let resolved = if let Some(repo_path) = path_part.strip_prefix(REPO_BLOB_PREFIX) {
                let linked = root.join(repo_path);
                assert!(
                    linked.is_file(),
                    "{}: link `{target}` is not a file",
                    file.display()
                );
                linked
            } else if let Some(repo_path) = path_part.strip_prefix(REPO_TREE_PREFIX) {
                let dir = root.join(repo_path);
                assert!(
                    dir.is_dir(),
                    "{}: link `{target}` is not a directory",
                    file.display()
                );
                dir
            } else if target.is_empty()
                || target.starts_with('#')
                || target.contains("://")
                || target.starts_with("mailto:")
            {
                continue;
            } else {
                file.parent().unwrap().join(path_part)
            };
            assert!(
                resolved.exists(),
                "{}: link `{target}` does not resolve",
                file.display()
            );
        }
    }
}

#[test]
fn no_placeholder_markers() {
    let root = repo_root();
    for file in checked_files(&root) {
        let text = std::fs::read_to_string(&file).unwrap();
        for (i, line) in text.lines().enumerate() {
            for marker in ["TODO", "TBD"] {
                let hit = line.match_indices(marker).any(|(at, _)| {
                    let before = line[..at].chars().next_back();
                    let after = line[at + marker.len()..].chars().next();
                    !before.is_some_and(|c| c.is_alphanumeric())
                        && !after.is_some_and(|c| c.is_alphanumeric())
                });
                assert!(!hit, "{}:{}: contains {marker}", file.display(), i + 1);
            }
        }
    }
}

#[test]
fn the_required_pages_exist_with_content() {
    let root = repo_root();
    for page in [
        "docs/index.md",
        "docs/architecture.md",
        "docs/configuration.md",
        "docs/headless.md",
        "docs/guardian.md",
        "docs/evals.md",
        "docs/telemetry.md",
        "docs/tools.md",
        "docs/permissions.md",
        "docs/tui.md",
        "docs/terminal.md",
        "docs/mcp.md",
        "docs/agents.md",
        "docs/hooks.md",
        "docs/extensions.md",
        "docs/instructions.md",
        "evals/README.md",
        "README.md",
        "CONTRIBUTING.md",
        "SECURITY.md",
        "CHANGELOG.md",
    ] {
        let text = std::fs::read_to_string(root.join(page)).unwrap_or_else(|_| panic!("{page}"));
        assert!(text.lines().count() > 8, "{page} is a stub");
    }
}

#[test]
fn the_provider_guide_covers_every_registered_kind_in_registry_order() {
    let text = std::fs::read_to_string(repo_root().join("docs/providers.md")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut last_heading = None;
    for kind in fontaine_sdk::core::providers::names() {
        let heading = format!("## `{kind}`");
        let at = lines
            .iter()
            .position(|line| *line == heading)
            .unwrap_or_else(|| panic!("docs/providers.md has no `{heading}` section"));
        assert!(
            last_heading.is_none_or(|previous| previous < at),
            "docs/providers.md lists `{kind}` out of registry order"
        );
        last_heading = Some(at);
        let row = format!("| `{kind}` |");
        assert!(
            lines.iter().any(|line| line.starts_with(&row)),
            "docs/providers.md has no comparison row for `{kind}`"
        );
    }
}

#[test]
fn the_tools_page_names_every_registered_built_in_tool() {
    let root = repo_root();
    let text = std::fs::read_to_string(root.join("docs/tools.md")).unwrap();
    // The built-ins and the tools registered beyond them each have a row.
    for name in fontaine_sdk::tools::descriptor::TOOLS
        .iter()
        .map(|d| d.name)
    {
        assert!(
            text.contains(&format!("| `{name}` |")),
            "docs/tools.md has no inventory row for `{name}`"
        );
    }
    for removed in ["list", "search", "delete", "move"] {
        assert!(
            text.contains(&format!("`{removed}`")),
            "docs/tools.md should say that rig's `{removed}` is not registered"
        );
    }
}

#[test]
fn the_status_line_docs_name_every_segment_value_and_style() {
    use fontaine_sdk::core::statusline::{SEGMENTS, STYLE_NAMES, VALUES};

    let text = std::fs::read_to_string(repo_root().join("docs/tui.md")).unwrap();
    let names = SEGMENTS
        .iter()
        .chain(VALUES)
        .copied()
        .chain(STYLE_NAMES.iter().map(|(name, _)| *name));
    for name in names {
        assert!(
            text.contains(&format!("`{name}`")),
            "docs/tui.md does not name the status line name `{name}`"
        );
    }
}
