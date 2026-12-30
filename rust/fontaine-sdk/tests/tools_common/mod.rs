#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fontaine_sdk::tools::builtins::{self, BuiltinEnv, Registered, ShellSettings};
use fontaine_sdk::tools::gate::{AgentId, CallView, GateDecision, ROOT_AGENT, ToolGate};
use fontaine_sdk::tools::guarded::Guard;
use fontaine_sdk::tools::result_pipeline::ResultPipeline;
use fontaine_sdk::tools::scope::Scope;
use fontaine_sdk::tools::webfetch::WebfetchConfig;
use futures::future::BoxFuture;
use rig_core::tool::{ToolContext, ToolExecutionError, ToolOutput};
use serde_json::Value;
use tempfile::TempDir;

/// A gate that allows everything and remembers what it was asked.
#[derive(Default)]
pub struct AllowAll {
    pub seen: Mutex<Vec<(String, Value)>>,
}

impl ToolGate for AllowAll {
    fn check<'a>(&'a self, call: CallView<'a>) -> BoxFuture<'a, GateDecision> {
        Box::pin(async move {
            self.seen
                .lock()
                .unwrap()
                .push((call.tool.to_string(), call.args.clone()));
            GateDecision::Allow {
                args: call.args.clone(),
            }
        })
    }
}

/// A gate that adjudicates out-of-root file calls the way the permission pipeline does:
/// the target is resolved once and the allow carries the normalized arguments. Everything
/// else is denied, so no fallback capability is reachable without an allow.
pub struct Adjudicated {
    pub scope: Arc<Scope>,
    pub seen: Mutex<Vec<(String, Value)>>,
}

impl ToolGate for Adjudicated {
    fn check<'a>(&'a self, call: CallView<'a>) -> BoxFuture<'a, GateDecision> {
        Box::pin(async move {
            self.seen
                .lock()
                .unwrap()
                .push((call.tool.to_string(), call.args.clone()));
            let allowed = match self.scope.locate(call.tool, call.args) {
                Ok(_) => Some(call.args.clone()),
                Err(fontaine_sdk::tools::scope::ScopeError::OutOfScope(_)) => {
                    // The read-only normalizer cannot serve a write; the write-capable
                    // one cannot serve a read, so the two fallback registrations stay
                    // disjoint.
                    fontaine_sdk::tools::scope::Scope::external_read(
                        &self.scope,
                        call.tool,
                        call.args,
                    )
                    .ok()
                    .or_else(|| {
                        fontaine_sdk::tools::scope::Scope::external_write(
                            &self.scope,
                            call.tool,
                            call.args,
                        )
                        .ok()
                    })
                }
                Err(_) => None,
            };
            match allowed {
                Some(args) => GateDecision::Allow { args },
                None => GateDecision::Deny {
                    message: "denied by the test gate".to_string(),
                },
            }
        })
    }
}

/// A scratch directory with canonical paths.
pub struct Dirs {
    _tmp: TempDir,
    pub base: PathBuf,
}

impl Dirs {
    pub fn new() -> Dirs {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        Dirs { _tmp: tmp, base }
    }

    /// A new directory called `name` under the scratch directory.
    pub fn dir(&self, name: &str) -> PathBuf {
        let path = self.base.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
}

pub fn scope(primary: &Path, added: &[&Path]) -> Arc<Scope> {
    Arc::new(Scope::new(
        primary.to_path_buf(),
        added.iter().map(|p| p.to_path_buf()),
    ))
}

/// The `bash` startup discovery finds on this host, or `None` when it finds no bash: the tests
/// that need bash-only syntax are skipped on such a machine.
#[cfg(unix)]
pub fn discovered_bash() -> Option<fontaine_sdk::tools::command_shell::PosixShell> {
    let probe = fontaine_sdk::tools::git_bash::Probe {
        env: &|name| std::env::var_os(name),
        is_file: &|path| path.is_file(),
        read_file: &|path| std::fs::read_to_string(path).ok(),
    };
    match fontaine_sdk::tools::command_shell::discover(&probe) {
        Ok(found) if found.name == "bash" => Some(found),
        _ => None,
    }
}

pub fn env_with(scope: Arc<Scope>, gate: Arc<dyn ToolGate>) -> BuiltinEnv {
    BuiltinEnv {
        scope,
        mcp_resources: Arc::new(fontaine_sdk::tools::mcp::NoMcpResources),
        mcp_limits: Arc::new(fontaine_sdk::tools::mcp::OutputLimits::default()),
        mcp_warn: Arc::new(|message| tracing::warn!("{message}")),
        seen: Default::default(),
        guard: Guard {
            gate,
            results: Arc::new(ResultPipeline::new()),
            hide_mcp_names: false,
            pre_images: None,
            kills: None,
        },
        // Without Git Bash on Windows there is no `shell` or `monitor`; the registry tests expect them.
        shell: ShellSettings {
            git_bash: cfg!(windows).then(|| fontaine_sdk::tools::git_bash::GitBash {
                bin: PathBuf::from("git/bin"),
                usr_bin: PathBuf::from("git/usr/bin"),
            }),
            ..ShellSettings::default()
        },
        webfetch: WebfetchConfig::default(),
        websearch: None,
        searxng: Default::default(),
        network: Default::default(),
        jobs: Default::default(),
        agent_waits: None,
        agent_kills: None,
        wait_wake: None,
        shell_cwd: Default::default(),
        scratch: None,
        shell_spill: None,
        git_fast_path_runner: None,
    }
}

pub fn registry(env: &BuiltinEnv) -> Vec<Registered> {
    builtins::build(env).unwrap()
}

pub fn tool<'a>(registered: &'a [Registered], name: &str) -> &'a Registered {
    registered
        .iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("no tool `{name}`"))
}

pub async fn call(
    registered: &[Registered],
    name: &str,
    args: Value,
) -> Result<ToolOutput, ToolExecutionError> {
    tool(registered, name)
        .tool
        .run_with(&mut as_root(), args)
        .await
}

/// A context that says whose call it is, as a turn's does. Guarded tools refuse one that
/// does not.
pub fn as_root() -> ToolContext {
    let mut context = ToolContext::new();
    context
        .insert(AgentId(ROOT_AGENT.to_string()))
        .expect("the agent id serializes");
    context
}

pub fn text(output: &ToolOutput) -> String {
    output.render()
}
