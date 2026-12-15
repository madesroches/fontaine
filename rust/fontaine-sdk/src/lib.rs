#![doc = include_str!("../README.md")]

pub mod agents;
pub mod assemble;
pub mod core;
pub(crate) mod cost;
pub mod error;
pub mod error_chain;
pub mod events;
pub mod guardian;
pub mod lock;
pub mod procgroup;
pub mod run;
pub mod session;
pub mod tools;

pub use crate::core::afk_report::AfkReport;
pub use crate::core::agent::EnvLookup;
pub use error::EmbedError;
pub use error_chain::chain;
pub use events::{Event, SCHEMA_VERSION};
pub use session::{InterruptHandle, Session, SessionBuilder, SessionRef, Turn};
pub use tools::host::HostTool;

pub use futures::future::BoxFuture;
pub use rig_core::tool::ToolExecutionError;

/// Who answers a prompt and what they are asked.
pub mod permissions {
    pub use crate::core::config::PermissionMode;
    pub use crate::core::permissions::{Answer, ApprovalRequest, Approver, DenyAll, HumanChannel};
}

/// The settings types the builder takes.
pub mod config {
    pub use crate::core::config::{HookEvent, PermissionMode};
    pub use crate::core::permissions::HookError;
    pub use crate::core::user_hooks::{CallbackHook, HookTransport};
}

pub use config::{CallbackHook, HookEvent, HookTransport};
pub use permissions::{Approver, PermissionMode};

#[cfg(test)]
mod boundary {
    use std::path::{Path, PathBuf};

    fn sources(path: &Path, out: &mut Vec<PathBuf>) {
        if path.is_dir() {
            for entry in std::fs::read_dir(path).expect("the source tree is readable") {
                sources(&entry.expect("a directory entry").path(), out);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path.to_path_buf());
        }
    }

    fn ident_at(text: &str) -> &str {
        let end = text
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(text.len());
        &text[..end]
    }

    /// The crate-root name each `crate::` path in `text` starts with, with its 1-based line.
    /// A `crate::{..}` group yields the first segment of each top-level member; a glob yields `*`.
    fn root_names(text: &str) -> Vec<(usize, String)> {
        let code: String = text
            .lines()
            .map(|line| line.split("//").next().unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        let mut names = Vec::new();
        for (at, _) in code.match_indices("crate::") {
            if code[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                continue;
            }
            let line = code[..at].matches('\n').count() + 1;
            let rest = &code[at + "crate::".len()..];
            if let Some(group) = rest.strip_prefix('{') {
                let mut depth = 1;
                let mut member = String::new();
                let mut members = Vec::new();
                for c in group.chars() {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 || (depth == 1 && c == ',') {
                        members.push(std::mem::take(&mut member));
                        if depth == 0 {
                            break;
                        }
                    } else {
                        member.push(c);
                    }
                }
                for member in members {
                    let name = ident_at(member.trim());
                    if !name.is_empty() {
                        names.push((line, name.to_string()));
                    }
                }
            } else {
                let name = ident_at(rest);
                names.push((line, if name.is_empty() { "*" } else { name }.to_string()));
            }
        }
        names
    }

    #[test]
    fn the_name_extractor_sees_every_crate_root_name() {
        let names = |text: &str| -> Vec<String> {
            root_names(text).into_iter().map(|(_, name)| name).collect()
        };
        assert_eq!(names("use crate::{agents, core};"), ["agents", "core"]);
        assert_eq!(
            names("use crate::{\n  a::B,\n  core::C,\n};"),
            ["a", "core"]
        );
        assert_eq!(names("use crate::{a::{b, c}, d};"), ["a", "d"]);
        assert_eq!(names("pub use crate::{core};"), ["core"]);
        assert_eq!(names("pub(crate) use crate::{core as c};"), ["core"]);
        assert_eq!(names("use crate::*;"), ["*"]);
        assert_eq!(names("let x = crate::guardian::x;"), ["guardian"]);
        assert!(names("// use crate::core::x;").is_empty());
        assert!(names("let x = 1; // crate::core").is_empty());
        assert_eq!(root_names("a\n\nuse crate::core;")[0].0, 3);
    }

    /// Fails for every file under `src/{root}` (or `src/{root}.rs`) that reaches a crate-root name
    /// outside `allowed`.
    fn assert_reaches_only(root: &str, allowed: &[&str]) {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&src.join(root), &mut files);
        sources(&src.join(format!("{root}.rs")), &mut files);
        let mut offenders = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).expect("a source file is readable");
            for (line, name) in root_names(&text) {
                if !allowed.contains(&name.as_str()) {
                    offenders.push(format!("{}:{line}: crate::{name}", file.display()));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "src/{root} may reach only the crate-root names {allowed:?}; shared helpers belong in \
             dependency-free crate-root modules, added to this list in a reviewed diff:\n{}",
            offenders.join("\n")
        );
    }

    const SHARED: [&str; 4] = ["procgroup", "cost", "error_chain", "lock"];

    #[test]
    fn the_guardian_module_does_not_reach_into_core_tools_or_agents() {
        assert_reaches_only(
            "guardian",
            &["guardian", "procgroup", "cost", "error_chain", "lock"],
        );
    }

    #[test]
    fn the_tools_module_does_not_reach_into_core_or_agents() {
        assert_reaches_only(
            "tools",
            &["tools", "procgroup", "cost", "error_chain", "lock"],
        );
    }

    #[test]
    fn the_agents_module_does_not_reach_into_core() {
        assert_reaches_only(
            "agents",
            &[
                "guardian",
                "tools",
                "agents",
                "procgroup",
                "cost",
                "error_chain",
                "lock",
            ],
        );
    }

    #[test]
    fn the_shared_helper_modules_depend_on_nothing_in_the_crate() {
        for module in SHARED {
            assert_reaches_only(module, &[module]);
        }
    }
}
