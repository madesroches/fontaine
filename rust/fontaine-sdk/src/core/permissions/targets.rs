use std::path::{Path, PathBuf};

use crate::tools::gate::CallView;
use crate::tools::preclassify::Environment;
use crate::tools::risk::RiskClass;
use crate::tools::scope::Scope;
use crate::tools::shell_edit::{self, TargetCheck};
use serde_json::Value;

use crate::core::floor;
use crate::core::permission_rules::Posture;
use crate::core::tier::Tier;
use crate::core::trust::{self, Tracking};

use super::*;

/// What an unjudged edit would find at its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetState {
    /// A file the index holds.
    Tracked,
    /// Something exists there that the index does not hold.
    Present,
    /// Nothing there yet.
    Absent,
}

/// The directory git runs hooks from when the repository names one, read once per decision.
struct HooksDir(Result<Option<PathBuf>, ()>);

impl HooksDir {
    fn read(primary: &Path) -> HooksDir {
        HooksDir(trust::hooks_path(primary))
    }

    /// Whether the path (resolved, and as written) is inside that directory; `None` when the
    /// repository's configuration could not be read.
    fn names(&self, resolved: &Path, written: &Path) -> Option<bool> {
        match &self.0 {
            Err(()) => None,
            Ok(None) => Some(false),
            Ok(Some(dir)) => {
                Some(floor::under(resolved, dir).is_some() || floor::under(written, dir).is_some())
            }
        }
    }
}

/// Whether the home directory is `primary` or lies under it (`$HOME`, `/home`, `/`): such a root
/// is not a workspace that is assumed backed up, and every dotfile the floor does not list sits
/// in it.
pub(super) fn root_holds_home(primary: &Path, home: &Path) -> bool {
    let canonical = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    floor::under(&canonical, primary).is_some() || floor::under(home, primary).is_some()
}

/// The floor's view of the paths a shell edit touches, so the classifier in `tools` can ask
/// without importing it.
struct ShellTargets<'a> {
    pipeline: &'a PermissionPipeline,
    agent: &'a str,
    scope: &'a Scope,
    home: Option<&'a Path>,
    rules: crate::core::gate::Rules,
    hooks: HooksDir,
}

impl ShellTargets<'_> {
    /// No deny or ask rule and no agent restriction touches any of these file-tool calls.
    fn clear(&self, calls: &[(&'static str, Value)]) -> bool {
        ruled_hit(
            &self.rules.deny,
            calls,
            self.scope,
            self.home,
            Posture::Deny,
        )
        .is_none()
            && ruled_hit(&self.rules.ask, calls, self.scope, self.home, Posture::Ask).is_none()
            && self
                .pipeline
                .restricted_read(self.agent, calls, self.scope, self.home)
                .is_none()
    }

    /// The path as the file tools would open it, when it names the same place without a symlink
    /// on the way: `sed -i` and `mv` replace a link instead of following it, so the file the
    /// checks looked at would not be the file that changed.
    fn plain(&self, given: &str) -> Option<PathBuf> {
        let (root, resolved) = self.scope.find(given).ok()?;
        (root == 0 && self.scope.written(given) == resolved).then_some(resolved)
    }

    fn protected(&self, given: &str) -> bool {
        floor::protected_path(
            self.scope,
            self.home,
            &self.pipeline.state.protected_dirs,
            &serde_json::json!({ "path": given }),
        )
        .is_some()
    }

    fn target(&self, tool: &'static str, given: &str) -> Option<(PathBuf, TargetState)> {
        let resolved = self.plain(given)?;
        if self.protected(given) {
            return None;
        }
        let calls = [(tool, serde_json::json!({ "path": given }))];
        if !self.clear(&calls) {
            return None;
        }
        let state = self
            .pipeline
            .target_state(self.scope, given, &resolved, &self.hooks)?;
        Some((resolved, state))
    }
}

impl TargetCheck for ShellTargets<'_> {
    fn read_target(&self, program: &str, path: &str) -> bool {
        self.scope.find(path).is_ok()
            && floor::secret_path(self.scope, path).is_none()
            && self.clear(
                &read_tools(program)
                    .iter()
                    .map(|tool| (*tool, serde_json::json!({ "path": path })))
                    .collect::<Vec<_>>(),
            )
    }

    fn edit_target(&self, path: &str) -> bool {
        self.target("edit", path).is_some_and(|(resolved, state)| {
            state != TargetState::Absent
                && std::fs::symlink_metadata(resolved).is_ok_and(|meta| meta.is_file())
        })
    }

    fn write_target(&self, path: &str) -> bool {
        self.target("write", path).is_some_and(|(resolved, state)| {
            state == TargetState::Absent
                || std::fs::symlink_metadata(resolved).is_ok_and(|meta| meta.is_file())
        })
    }

    fn not_protected(&self, path: &str) -> bool {
        self.plain(path).is_some() && !self.protected(path)
    }

    fn hooks_inactive(&self) -> bool {
        !trust::hooks_installed(self.scope.primary())
    }

    fn tracked_entry(&self, path: &str) -> bool {
        self.target("edit", path)
            .is_some_and(|(_, state)| state == TargetState::Tracked)
    }
}

impl PermissionPipeline {
    /// The tier of an `auto` edit that needs no guardian verdict: a file-tool write into the
    /// session scratch directory, an edit to any file in the primary root that
    /// [`Self::target_state`] accepts, or a shell call made only of such edits and deletions,
    /// read-only commands and local git steps. Only reached after the whole floor and the hooks have passed, and a
    /// protected path never gets here. Anything uncertain answers `None`, which leaves the call
    /// to the guardian.
    pub(super) fn unjudged_edit(&self, call: &CallView<'_>, args: &Value) -> Option<Tier> {
        // Before the file-tool guard below: `shell` is `Arbitrary` and would never pass it.
        if call.tool == "shell" {
            return self.unjudged_shell_edit(call, args);
        }
        if call.risk != RiskClass::WorkspaceWrite
            || !matches!(call.tool, "edit" | "write" | "notebook_edit")
        {
            return None;
        }
        let given = args.get("path")?.as_str()?;
        let scope = self.state.scope();
        let (root, resolved) = scope.find(given).ok()?;
        let edits = self.state.auto_edits;

        if edits.scratch
            && let Some(scratch) = &self.state.scratch
            && floor::under(&resolved, scratch).is_some()
        {
            return Some(Tier::ScratchWrite);
        }
        if !edits.tracked || root != 0 {
            return None;
        }
        self.target_state(&scope, given, &resolved, &HooksDir::read(scope.primary()))
            .map(|_| Tier::TrackedEdit)
    }

    fn unjudged_shell_edit(&self, call: &CallView<'_>, args: &Value) -> Option<Tier> {
        if !self.state.auto_edits.shell || self.hooks_name_file_tools() {
            return None;
        }
        // A shell call never meets the toolset removal that keeps a child off `edit`/`write`, so
        // an agent without both goes to the guardian; an unknown toolset cannot vouch either.
        let tools = self.state.agents().known_tools_of(call.agent)?;
        if !["edit", "write"]
            .iter()
            .all(|needed| tools.iter().any(|tool| tool == needed))
        {
            return None;
        }
        let command = args.get("command")?.as_str()?;
        let scope = self.state.scope();
        let env = Environment {
            scope: &scope,
            cwd: args.get("cwd").and_then(Value::as_str),
        };
        // The edits are judged against the primary root; a call that runs elsewhere is not.
        let base = env.base()?;
        if scope.find(&base.to_string_lossy()).ok()?.0 != 0 {
            return None;
        }
        let targets = ShellTargets {
            pipeline: self,
            agent: call.agent,
            scope: &scope,
            home: self.state.home.as_deref(),
            rules: self.state.rules(),
            hooks: HooksDir::read(scope.primary()),
        };
        shell_edit::classify(command, &env, &self.preclassifier, &targets)
            .then_some(Tier::ShellEdit)
    }

    /// What an unjudged edit of `given` (resolved to `resolved`) would act on, or `None` when the
    /// guardian must judge it: a file outside the primary root, the memory store, an instruction
    /// file or CI path, hook-runner configuration, a secret file, a persistence or code-execution
    /// location, any path in a root that holds the home directory, or any path when git cannot be
    /// read. Whether git tracks the file, or a tool of this session created it, makes no
    /// difference: workspace files are assumed to be backed up. A path whose parent directories do
    /// not exist yet is `Absent` when the nearest existing ancestor is a directory in the root
    /// (`mkdir -p a/b`).
    fn target_state(
        &self,
        scope: &Scope,
        given: &str,
        resolved: &Path,
        hooks: &HooksDir,
    ) -> Option<TargetState> {
        let primary = scope.primary();
        if let Some(memory) = &self.state.memory_root
            && floor::under(resolved, memory).is_some()
        {
            return None;
        }
        if self
            .state
            .home
            .as_deref()
            .is_some_and(|home| root_holds_home(primary, home))
        {
            return None;
        }
        let written = scope.written(given);
        // Relative to the root, so a directory named `rules` above the workspace means nothing.
        let excluded = |path: &Path| {
            floor::under(path, primary).is_some_and(|rel| {
                floor::is_instruction_or_ci_path(&rel, floor::FOLD_CASE)
                    || floor::is_hook_config_path(&rel, floor::FOLD_CASE)
                    || floor::is_persistence_path(&rel, floor::FOLD_CASE)
            })
        };
        if excluded(resolved)
            || excluded(&written)
            || hooks.names(resolved, &written)?
            || floor::secret_path(scope, given).is_some()
        {
            return None;
        }
        // Resolution follows even a dangling link, so `resolved` is no longer the link itself:
        // the path as written and its ancestors below the root are checked for a link whose
        // target is missing (or loops), which a write would create wherever it points.
        for link in written
            .ancestors()
            .take_while(|path| *path != primary && path.starts_with(primary))
        {
            if std::fs::symlink_metadata(link).is_ok_and(|meta| meta.is_symlink())
                && std::fs::metadata(link).is_err()
            {
                return None;
            }
        }
        // A link still standing on the resolved path is one `real_path` stopped at, such as a
        // loop.
        if std::fs::symlink_metadata(resolved).is_ok_and(|meta| meta.is_symlink()) {
            return None;
        }
        // Another name for the inode may sit outside the root, and a write changes the inode.
        #[cfg(unix)]
        if std::fs::symlink_metadata(resolved)
            .is_ok_and(|meta| meta.is_file() && std::os::unix::fs::MetadataExt::nlink(&meta) > 1)
        {
            return None;
        }
        match trust::tracking(primary, resolved) {
            Tracking::Unreadable => return None,
            Tracking::Tracked => return Some(TargetState::Tracked),
            Tracking::Untracked | Tracking::Unknown => {}
        }
        if std::fs::symlink_metadata(resolved).is_ok() {
            return Some(TargetState::Present);
        }
        // The nearest ancestor that exists decides: a directory inside the root.
        let ancestor = resolved.ancestors().skip(1).find(|dir| dir.exists())?;
        (floor::under(ancestor, primary).is_some() && ancestor.is_dir())
            .then_some(TargetState::Absent)
    }
}
