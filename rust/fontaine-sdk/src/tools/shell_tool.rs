//! The `shell` and `powershell` built-ins: the POSIX command shell run as jobs, with a tracked
//! working directory and the read-only git fast path.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rig_core::completion::ToolAnnotations;
use rig_core::tool::{ExitStatus, OutputCut, Tool, ToolContext, ToolExecutionError};
use rig_tools::process::{Launcher, Process, Spawn};
use rig_tools::{OutputLimit, Shell, ShellArgs, ShellRun};
use serde::Deserialize;
use serde_json::json;

use crate::tools::command_shell::PosixShell;
use crate::tools::error_chain::chain;
use crate::tools::gate::{AgentId, ROOT_AGENT};
use crate::tools::git_bash::{COMMAND_VAR, CWD_FILE_VAR, GitBash, RUN_TRACKED_SCRIPT, sh_command};
use crate::tools::jobs::cut::ShellSpill;
use crate::tools::jobs::tools::job_error;
use crate::tools::jobs::{
    End, Foreground, JobError, Jobs, Kill, MAX_RUNNING, NoPromote, OUTPUT_CAP, QUIET_LIMIT, Start,
    cut,
};
use crate::tools::powershell::{self, PowerShellSettings};
use crate::tools::preclassify::{GitCommand, Preclassifier};
use crate::tools::scope::Scope;
use crate::tools::shell_cwd::{CwdFile, ShellCwd, TRACKED_SCRIPT};

/// The seconds a call waits before its command moves to the background or is stopped.
const DEFAULT_TIMEOUT: u64 = 120;

/// How long a call may print nothing: only a call with the default timeout has a limit, since
/// one that names its timeout may be quiet as long as that.
fn quiet_for(timeout_secs: Option<u64>, timeout: Duration) -> Option<Duration> {
    match timeout_secs {
        None => Some(QUIET_LIMIT).filter(|quiet| *quiet < timeout),
        Some(_) => None,
    }
}

/// The arguments of `shell`: rig's, and whether the command starts in the background.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellCall {
    pub command: String,
    pub timeout_secs: Option<u64>,
    pub cwd: Option<String>,
    pub run_in_background: Option<bool>,
}

impl ShellCall {
    fn shell_args(&self) -> ShellArgs {
        ShellArgs {
            command: self.command.clone(),
            timeout_secs: self.timeout_secs,
            cwd: self.cwd.clone(),
        }
    }
}

/// What a shell tool needs to carry the working directory from one call to the next.
#[derive(Clone, Debug)]
pub struct Tracking {
    pub cwd: ShellCwd,
    pub scope: Arc<Scope>,
    /// Where each call's final directory is written. With none, tracking is off.
    pub scratch: Option<PathBuf>,
}

impl Tracking {
    /// The pre-gate step that makes a call's starting directory explicit.
    pub(crate) fn start_in(&self) -> crate::tools::guarded::PreGate {
        let this = self.clone();
        Arc::new(move |agent, args| this.cwd.start_in(agent, &this.scope, args))
    }
}

/// The gix-based runner for supported read-only git commands.
pub type GitFastPathRunner = Arc<
    dyn Fn(
            GitCommand,
            &Path,
            Option<&Path>,
        ) -> Result<String, Box<dyn std::error::Error + Send + Sync + 'static>>
        + Send
        + Sync,
>;

/// rig's `shell`, with the command kept off the Windows command line when it runs through
/// Git Bash. For the main agent a call is a job: one that outlives its timeout moves to the
/// background instead of being stopped.
#[derive(Clone)]
pub struct ShellTool {
    pub shell: Shell,
    /// The POSIX command shell every call is spawned with.
    pub posix: PosixShell,
    /// The longest timeout a call may ask for; a longer one is cut to it.
    pub max_timeout: u64,
    pub through_env: bool,
    /// Where the main agent's calls run as jobs; without it `shell` is rig's, unchanged.
    pub jobs: Option<Arc<Jobs>>,
    /// Where a foreground call's final directory is kept; `None` leaves every call in the
    /// directory it names or the primary root.
    pub track: Option<Tracking>,
    /// The scope used to resolve `cwd` and path containment for the git fast path.
    pub scope: Option<Arc<Scope>>,
    /// The gix-based runner for supported read-only git commands.
    pub git_fast_path_runner: Option<GitFastPathRunner>,
    /// Where output past the cut limit is saved; `None` only cuts it.
    pub spill: Option<Arc<ShellSpill>>,
}

impl std::fmt::Debug for ShellTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellTool")
            .field("shell", &self.shell)
            .field("posix", &self.posix)
            .field("max_timeout", &self.max_timeout)
            .field("through_env", &self.through_env)
            .field("jobs", &self.jobs)
            .field("track", &self.track)
            .field("scope", &self.scope)
            .field("git_fast_path_runner", &self.git_fast_path_runner.is_some())
            .field("spill", &self.spill)
            .finish()
    }
}

impl ShellTool {
    fn prepared(&self, args: ShellArgs) -> (Shell, ShellArgs) {
        let sh = sh_command(&args.command, self.through_env);
        let Some((name, value)) = sh.env else {
            return (self.shell.clone(), args);
        };
        let mut shell = self.shell.clone();
        shell.launcher = shell.launcher.with_env(name, value);
        let script = sh.script.to_string();
        (
            shell,
            ShellArgs {
                command: script,
                ..args
            },
        )
    }

    /// Runs `args` in the foreground and returns what it printed and how it ended, as
    /// `PowerShellTool::run` does. The command is stopped, not moved to the background, when it
    /// outlives its timeout, and dropping the future stops it.
    pub async fn run(&self, args: ShellArgs) -> Result<ShellRun, ToolExecutionError> {
        let max = self.max_timeout.max(1);
        let timeout = Duration::from_secs(
            args.timeout_secs
                .unwrap_or(DEFAULT_TIMEOUT.min(self.max_timeout))
                .clamp(1, max),
        );
        let quiet = quiet_for(args.timeout_secs, timeout);
        let process = self.launch(args.clone())?;
        let jobs = Jobs::new();
        let id = jobs
            .start(
                Start {
                    owner: ROOT_AGENT.to_string(),
                    command: args.command,
                    background: false,
                    monitor: None,
                },
                process,
            )
            .map_err(|e| job_error(&e))?;
        let ran = jobs.foreground(&id, timeout, quiet, false).await;
        let rendered = render_foreground(
            &self.shell,
            &ran,
            &id,
            (timeout, quiet),
            max,
            self.spill.as_deref(),
            &quoted(&self.posix.name),
        )?;
        Ok(ShellRun {
            output: rendered.text,
            status: rendered
                .status
                .expect("a call that cannot move to the background ends"),
        })
    }

    /// If the command is a supported read-only git invocation, run it through the configured
    /// gix-based runner instead of spawning a shell.
    fn try_git_fast_path(&self, args: &ShellCall) -> Option<Result<String, ToolExecutionError>> {
        if args.run_in_background == Some(true) {
            return None;
        }
        let (scope, runner) = (self.scope.as_ref()?, self.git_fast_path_runner.as_ref()?);
        let cwd = args.cwd.as_deref();
        let env = crate::tools::preclassify::Environment { scope, cwd };
        let (cmd, _paths) = Preclassifier::default().parse_git(&args.command, &env)?;
        let repo_root = self.shell.launcher.cwd.as_deref()?;
        let resolved_cwd = env.base();
        Some(
            runner(cmd, repo_root, resolved_cwd.as_deref())
                .map_err(|e| ToolExecutionError::other(chain(&*e))),
        )
    }

    /// Starts the command `args` names in the workspace, as rig's `shell` does, its stdout and
    /// stderr in pipes of their own. The command sees the shell's name as `$0`.
    pub(crate) fn launch(&self, args: ShellArgs) -> Result<Process, ToolExecutionError> {
        let (shell, args) = self.prepared(args);
        let line = [
            OsString::from("-c"),
            OsString::from(&args.command),
            OsString::from(&self.posix.name),
        ];
        launch_in(&shell, &args, self.posix.program.as_os_str(), &line)
    }

    /// `launch` for a foreground call: the command runs under a wrapper that writes the
    /// directory it ended in to `file`.
    fn launch_tracked(&self, args: ShellArgs, file: &Path) -> Result<Process, ToolExecutionError> {
        if self.through_env {
            let mut shell = self.shell.clone();
            shell.launcher = shell
                .launcher
                .with_env(COMMAND_VAR, &args.command)
                .with_env(CWD_FILE_VAR, file);
            let line = [OsString::from("-c"), OsString::from(RUN_TRACKED_SCRIPT)];
            return launch_in(&shell, &args, self.posix.program.as_os_str(), &line);
        }
        let line = [
            OsString::from("-c"),
            OsString::from(TRACKED_SCRIPT),
            OsString::from(&self.posix.name),
            OsString::from(&args.command),
            file.as_os_str().to_owned(),
        ];
        launch_in(&self.shell, &args, self.posix.program.as_os_str(), &line)
    }
}

/// Starts `program` with `argv` for the call `args` names, in the shell's workspace and
/// directory, its stdout and stderr in pipes of their own.
fn launch_in(
    shell: &Shell,
    args: &ShellArgs,
    program: &OsStr,
    argv: &[OsString],
) -> Result<Process, ToolExecutionError> {
    let base = shell.launcher.cwd.as_deref();
    let dir = match &args.cwd {
        Some(dir) => {
            if shell.confine {
                shell.workspace.place(base, true, dir)?;
            }
            Some(
                shell
                    .workspace
                    .join(base.unwrap_or(Path::new("")), Path::new(dir)),
            )
        }
        None => base.map(Path::to_path_buf),
    };
    let how = Spawn {
        stdin: None,
        merge_stderr: false,
        grace: None,
    };
    shell
        .workspace
        .spawn(&shell.launcher, dir.as_deref(), program, argv, how)
        .map_err(|source| ToolExecutionError::other(chain(&JobError::Spawn { source })))
}

/// How a shell's name is written in a status line.
fn quoted(name: &str) -> String {
    format!("`{name}`")
}

/// Runs `call` as a job in `jobs` and waits for it, as `shell` and `powershell` both do: one
/// that outlives its timeout moves to the background when `promotable`, and is stopped
/// otherwise.
///
/// A foreground call that ends moves `agent`'s tracked directory to where its command ended,
/// when `track` is set and the call is not a harness call whose output is spliced elsewhere.
/// `launch` gets the file the final directory goes to when the call is tracked. `shell_name`
/// names the shell the call starts, as a status line writes it.
async fn run_job(
    shell: &Shell,
    jobs: &Jobs,
    context: &mut ToolContext,
    (call, agent, max_timeout): (ShellCall, &str, u64),
    promotable: bool,
    (track, spill, shell_name): (Option<&Tracking>, Option<&ShellSpill>, &str),
    launch: impl FnOnce(ShellArgs, Option<&Path>) -> Result<Process, ToolExecutionError>,
) -> Result<String, ToolExecutionError> {
    let max = max_timeout.max(1);
    let timeout = Duration::from_secs(
        call.timeout_secs
            .unwrap_or(DEFAULT_TIMEOUT.min(max_timeout))
            .clamp(1, max),
    );
    let quiet = quiet_for(call.timeout_secs, timeout);
    let background = call.run_in_background.unwrap_or(false);
    if background {
        jobs.has_room_for(agent).map_err(|e| job_error(&e))?;
    }
    let harness_call = context
        .get::<NoPromote>()
        .ok()
        .flatten()
        .is_some_and(|flag| flag.0);
    let no_promote = !promotable || harness_call;
    // Dropped when the call returns, which also removes the file of a call that moved to the
    // background.
    let cwd_file = track
        .filter(|_| !background && !harness_call)
        .and_then(|track| track.scratch.as_deref())
        .map(CwdFile::new);
    let process = launch(call.shell_args(), cwd_file.as_ref().map(CwdFile::path))?;
    let id = jobs
        .start(
            Start {
                owner: agent.to_owned(),
                command: call.command,
                background,
                monitor: None,
            },
            process,
        )
        .map_err(|e| job_error(&e))?;
    if background {
        return Ok(format!(
            "[started in the background as {id}. You are told when it ends; use job_output to read its output, job_cancel to stop it.]"
        ));
    }
    let ran = jobs.foreground(&id, timeout, quiet, !no_promote).await;
    let mut rendered =
        render_foreground(shell, &ran, &id, (timeout, quiet), max, spill, shell_name)?;
    if let (Some(info), Some(file), Some(track)) = (&ran.end, &cwd_file, track)
        && matches!(info.end, End::Exited(_))
        && let Some(reported) = file.reported()
        && let Some(reset) = track.cwd.observe(agent, &reported, &track.scope)
    {
        rendered.text.push('\n');
        rendered.text.push_str(&reset.notice(track.scope.primary()));
    }
    if let Some(status) = rendered.status {
        context.insert_result(status)?;
    }
    if let Some(fact) = rendered.fact {
        context.insert_result(fact)?;
    }
    Ok(rendered.text)
}

/// What a foreground call tells the model and the context.
struct Rendered {
    text: String,
    /// `None` when the command moved to the background and has no status yet.
    status: Option<ExitStatus>,
    fact: Option<OutputCut>,
}

/// The text of a foreground call that came back from `Jobs::foreground`: its output cut to the
/// shell's limit and the line saying how it ended, or that it moved to the background.
/// `shell_name` names the shell the call started, as the status line writes it.
fn render_foreground(
    shell: &Shell,
    ran: &Foreground,
    id: &str,
    (timeout, quiet): (Duration, Option<Duration>),
    max: u64,
    spill: Option<&ShellSpill>,
    shell_name: &str,
) -> Result<Rendered, ToolExecutionError> {
    let limit = shell.cut.unwrap_or_default();
    let (mut text, fact, failed) = cut::cut(&ran.chunk.lines, ran.chunk.missed, limit, spill);
    if let (Some(spill), Some(error)) = (spill, &failed) {
        spill.report(error);
    }
    let silent = ran.chunk.lines.is_empty();
    let status = match &ran.end {
        None => {
            let why = match (ran.quiet, quiet) {
                (true, Some(quiet)) => format!("printed nothing for {}s", quiet.as_secs()),
                _ => format!("still running after {}s", timeout.as_secs()),
            };
            text.push_str(&format!(
                "[{why}, not an error: the command moved to background job {id} and keeps \
                 running. Its output so far is above. Wait for it with job_output \
                 (wait_secs); you are told when it ends. job_cancel throws away the work \
                 done so far.]"
            ));
            None
        }
        Some(info) => {
            let stopped = cut::stopped(info.forced, info.remote.as_deref());
            let (line, status) = match info.end {
                End::Exited(status) => cut::exit_line(status, shell_name),
                End::Killed(Kill::Timeout) => {
                    cut::timed_out_line(timeout.as_secs(), max, &stopped, silent)
                }
                End::Killed(Kill::Quiet) => {
                    cut::quiet_line(quiet.unwrap_or_default().as_secs(), &stopped, silent)
                }
                End::Killed(Kill::Cap) => (
                    format!(
                        "[stopped: {MAX_RUNNING} jobs are already running, so it could not \
                         move to the background; {stopped}. Stop one with job_cancel and \
                         run it again]"
                    ),
                    ExitStatus::Killed,
                ),
                End::Runaway => cut::runaway_line(OUTPUT_CAP / 1024 / 1024, &stopped),
                End::Killed(_) => (
                    format!("[terminated before it ended: {stopped}]"),
                    ExitStatus::Killed,
                ),
                End::Lost => {
                    return Err(ToolExecutionError::other("waiting for the command failed"));
                }
            };
            text.push_str(&line);
            Some(status)
        }
    };
    Ok(Rendered { text, status, fact })
}

/// `schema` with the `run_in_background` property added to the arguments rig's `shell` takes.
fn with_background(mut schema: serde_json::Value) -> serde_json::Value {
    if let Some(properties) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        if let Some(cwd) = properties
            .get_mut("cwd")
            .and_then(serde_json::Value::as_object_mut)
        {
            cwd.insert(
                "description".to_owned(),
                json!(
                    "Directory to start in, inside the workspace. A relative path is relative \
                     to the primary workspace root. Omit it to start in the current directory, \
                     where the last call left off."
                ),
            );
        }
        properties.insert(
            "run_in_background".to_owned(),
            json!({
                "type": ["boolean", "null"],
                "description": "Main agent only. Start the command as a background job and \
                    return at once; you are told when it ends.",
            }),
        );
    }
    schema
}

impl Tool for ShellTool {
    const NAME: &'static str = Shell::NAME;
    type Args = ShellCall;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        let max = self.max_timeout.max(1);
        let kept = match self.shell.cut {
            Some(cut) => format!(
                "; past {} lines or {} KB, its first and last lines and the lines with errors \
                 or failures from between",
                cut.lines,
                cut.bytes / 1024
            ),
            None => String::new(),
        };
        format!(
            "Run a shell command with `{name} -c` in the current directory, or in cwd. stdin is \
             empty. Returns the exit code and stdout and stderr interleaved line by line{kept}. \
             A command still running at timeout_secs (default {}, at most {max}), or, with the \
             default, once it printed nothing for {}s, is not stopped: it keeps running as a \
             background job and you are told when it ends; pass run_in_background for a server or a long build you \
             do not need to wait for, and keep its process in the foreground of the command \
             (`npm start`, not `npm start &`). Do not poll with `sleep`: use job_output with \
             wait_secs. Background jobs are for the main agent only: a subagent's command is \
             stopped at its timeout and run_in_background is refused. A command that prints \
             more than {} MB is killed. Use it to build, test, run programs and use git; to read or search files use `read`, \
             `glob` and `grep`, not `cat`, `find`, `grep` or `rg`. Each \
             call starts a fresh `{name}`; only the working directory carries over to the next call \
             (a `cd` stays unless it leaves the workspace), not variables or exports. Do not start programs that wait for input, such \
             as editors or pagers. Do not assume a git repository: a failed `git` command ends \
             a `&&` chain. Check formatting only of files you changed.",
            DEFAULT_TIMEOUT.min(self.max_timeout).max(1),
            QUIET_LIMIT.as_secs(),
            OUTPUT_CAP / 1024 / 1024,
            name = self.posix.name,
        )
    }

    fn parameters(&self) -> serde_json::Value {
        with_background(self.shell.parameters())
    }

    fn annotations(&self) -> ToolAnnotations {
        self.shell.annotations()
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: ShellCall,
    ) -> Result<String, ToolExecutionError> {
        if let Some(result) = self.try_git_fast_path(&args) {
            return result;
        }
        let agent = context
            .get::<AgentId>()
            .ok()
            .flatten()
            .map_or_else(|| ROOT_AGENT.to_string(), |id| id.0);
        let launch = |a: ShellArgs, file: Option<&Path>| match file {
            Some(file) => self.launch_tracked(a, file),
            None => self.launch(a),
        };
        let shell_name = quoted(&self.posix.name);
        match (&self.jobs, agent == ROOT_AGENT) {
            (Some(jobs), true) => {
                let jobs = jobs.clone();
                let track = self.track.as_ref();
                run_job(
                    &self.shell,
                    &jobs,
                    context,
                    (args, &agent, self.max_timeout),
                    true,
                    (track, self.spill.as_deref(), &shell_name),
                    launch,
                )
                .await
            }
            _ => {
                if args.run_in_background == Some(true) {
                    return Err(job_error(&JobError::NotRoot));
                }
                let local = Jobs::new();
                let track = self.track.as_ref();
                run_job(
                    &self.shell,
                    &local,
                    context,
                    (args, &agent, self.max_timeout),
                    false,
                    (track, self.spill.as_deref(), &shell_name),
                    launch,
                )
                .await
            }
        }
    }
}

/// Runs a command in PowerShell on Windows. The interpreter is started with the command encoded
/// into its arguments, so PowerShell parses exactly the text the guardian judged; nothing about
/// the text is ever analysed as POSIX shell.
#[derive(Clone, Debug)]
pub struct PowerShellTool {
    /// Carries the launcher, confinement, timeout cap and output cut, as for `shell`.
    pub shell: Shell,
    /// As for `shell`.
    pub max_timeout: u64,
    pub interpreter: PathBuf,
    /// Where the main agent's calls run as jobs; a subagent's call waits in a registry of its own.
    pub jobs: Option<Arc<Jobs>>,
    /// As for `shell`.
    pub track: Option<Tracking>,
    /// Whether `shell` is registered; the description points at it only then.
    pub posix_shell: bool,
    /// As for `shell`.
    pub spill: Option<Arc<ShellSpill>>,
}

impl PowerShellTool {
    fn launch(&self, args: ShellArgs) -> Result<Process, ToolExecutionError> {
        let argv = powershell::launch_args(&args.command);
        launch_in(&self.shell, &args, self.interpreter.as_os_str(), &argv)
    }

    /// `launch` for a foreground call: the command is followed by a trailer that writes the
    /// directory it ended in to `file`.
    fn launch_tracked(&self, args: ShellArgs, file: &Path) -> Result<Process, ToolExecutionError> {
        let argv = powershell::launch_args_tracked(&args.command);
        let mut shell = self.shell.clone();
        shell.launcher = shell.launcher.with_env(powershell::CWD_FILE_VAR, file);
        launch_in(&shell, &args, self.interpreter.as_os_str(), &argv)
    }

    /// Runs `args` in the foreground and returns what it printed and how it ended, as
    /// `ShellTool::run` does. The command is stopped, not moved to the background, when it
    /// outlives its timeout, and dropping the future stops it.
    pub async fn run(&self, args: ShellArgs) -> Result<ShellRun, ToolExecutionError> {
        let max = self.max_timeout.max(1);
        let timeout = Duration::from_secs(
            args.timeout_secs
                .unwrap_or(DEFAULT_TIMEOUT.min(self.max_timeout))
                .clamp(1, max),
        );
        let quiet = quiet_for(args.timeout_secs, timeout);
        let process = self.launch(args.clone())?;
        let jobs = Jobs::new();
        let id = jobs
            .start(
                Start {
                    owner: ROOT_AGENT.to_string(),
                    command: args.command,
                    background: false,
                    monitor: None,
                },
                process,
            )
            .map_err(|e| job_error(&e))?;
        let ran = jobs.foreground(&id, timeout, quiet, false).await;
        let rendered = render_foreground(
            &self.shell,
            &ran,
            &id,
            (timeout, quiet),
            max,
            self.spill.as_deref(),
            &self.shell_name(),
        )?;
        Ok(ShellRun {
            output: rendered.text,
            status: rendered
                .status
                .expect("a call that cannot move to the background ends"),
        })
    }

    /// The interpreter's lowercased file stem: `pwsh` or `powershell`.
    fn stem(&self) -> String {
        self.interpreter
            .file_stem()
            .map(|name| name.to_ascii_lowercase().to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The interpreter's name as a status line writes it.
    fn shell_name(&self) -> String {
        quoted(&self.stem())
    }

    fn edition(&self) -> &'static str {
        if self.stem() == "pwsh" {
            "PowerShell 7"
        } else {
            "Windows PowerShell 5.1, which has no `&&`, `||` or ternary operator"
        }
    }
}

impl Tool for PowerShellTool {
    const NAME: &'static str = "powershell";
    type Args = ShellCall;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        let max = self.max_timeout.max(1);
        let kept = match self.shell.cut {
            Some(cut) => format!(
                "; past {} lines or {} KB, its first and last lines and the lines with errors \
                 or failures from between",
                cut.lines,
                cut.bytes / 1024
            ),
            None => String::new(),
        };
        format!(
            "Run a PowerShell command in the current directory, or in cwd, with {}. Write \
                PowerShell syntax, not POSIX `sh`{}. stdin is empty. Returns \
                the exit code and stdout and stderr interleaved line by line{kept}. A literal \
                `exit N` sets the exit code; a failing last statement exits 1, not the native \
                program's code, and an earlier failure does not change it (end with `exit \
                $LASTEXITCODE` to keep a native code). A command still \
                running at timeout_secs (default {}, at most {max}), or, with the default, once it \
                printed nothing for {}s, is not stopped: it keeps running as a background job and \
                you are told when it ends; pass run_in_background for a server or a long build you do not need to \
                wait for. Do not poll with `Start-Sleep`: use job_output with wait_secs. Background \
                jobs are for the main agent only: a subagent's command is stopped at its timeout \
                and run_in_background is refused. A command that prints more than {} MB is killed. \
                Each call starts a fresh process; only the working directory carries over to the \
                next call (a `Set-Location` stays unless it leaves the workspace), not variables \
                or environment changes. Do not start programs that wait for input. Use the dedicated file \
                tools to read, search and edit files, not `Get-Content` or `Select-String`.",
            self.edition(),
            if self.posix_shell {
                ": use `shell` for that"
            } else {
                ""
            },
            DEFAULT_TIMEOUT.min(self.max_timeout).max(1),
            QUIET_LIMIT.as_secs(),
            OUTPUT_CAP / 1024 / 1024,
        )
    }

    fn parameters(&self) -> serde_json::Value {
        with_background(self.shell.parameters())
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations::default().with_title("PowerShell")
    }

    async fn call(
        &self,
        context: &mut ToolContext,
        args: ShellCall,
    ) -> Result<String, ToolExecutionError> {
        let agent = context
            .get::<AgentId>()
            .ok()
            .flatten()
            .map_or_else(|| ROOT_AGENT.to_string(), |id| id.0);
        let launch = |a: ShellArgs, file: Option<&Path>| match file {
            Some(file) => self.launch_tracked(a, file),
            None => self.launch(a),
        };
        let track = self.track.as_ref();
        match (&self.jobs, agent == ROOT_AGENT) {
            (Some(jobs), true) => {
                let jobs = jobs.clone();
                run_job(
                    &self.shell,
                    &jobs,
                    context,
                    (args, &agent, self.max_timeout),
                    true,
                    (track, self.spill.as_deref(), &self.shell_name()),
                    launch,
                )
                .await
            }
            _ => {
                if args.run_in_background == Some(true) {
                    return Err(job_error(&JobError::NotRoot));
                }
                let local = Jobs::new();
                run_job(
                    &self.shell,
                    &local,
                    context,
                    (args, &agent, self.max_timeout),
                    false,
                    (track, self.spill.as_deref(), &self.shell_name()),
                    launch,
                )
                .await
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct ShellSettings {
    /// The longest timeout a call may ask for; a longer one is cut to it.
    pub max_timeout_secs: u64,
    /// Variables the shell's child processes never inherit.
    pub scrub_env: Vec<OsString>,
    /// Variables set after the scrub, from the user's `[env]`.
    pub set_env: Vec<(OsString, OsString)>,
    /// The POSIX command shell the `shell` and `monitor` tools run commands in.
    pub posix: PosixShell,
    pub git_bash: Option<GitBash>,
    /// The interpreter of the `powershell` tool; with none, the tool does not exist.
    pub powershell: Option<PowerShellSettings>,
}

impl ShellSettings {
    /// Whether the POSIX `shell` and `monitor` tools can run: always off Windows, and with Git
    /// Bash found on it. Without one `powershell` is the only command tool.
    pub fn posix_shell_available(&self, windows: bool) -> bool {
        crate::tools::git_bash::posix_shell_available(windows, self.git_bash.as_ref())
    }
}

impl Default for ShellSettings {
    fn default() -> Self {
        ShellSettings {
            max_timeout_secs: 600,
            scrub_env: Vec::new(),
            set_env: Vec::new(),
            posix: PosixShell::sh(),
            git_bash: None,
            powershell: None,
        }
    }
}

pub fn shell_for(root: &Path, settings: &ShellSettings, scope: Arc<Scope>) -> ShellTool {
    let mut launcher = Launcher::default()
        .in_dir(root)
        .without_env(settings.scrub_env.iter().cloned());
    for (name, value) in &settings.set_env {
        launcher = launcher.with_env(name, value);
    }
    if let Some(git_bash) = &settings.git_bash {
        launcher = launcher.with_env(
            "PATH",
            git_bash.path_value(crate::tools::git_bash::base_path(&settings.set_env)),
        );
    }
    ShellTool {
        shell: Shell {
            launcher,
            confine: true,
            cut: Some(OutputLimit::default()),
            ..Shell::default()
        },
        posix: settings.posix.clone(),
        max_timeout: settings.max_timeout_secs,
        through_env: settings.git_bash.is_some(),
        jobs: None,
        track: None,
        scope: Some(scope),
        git_fast_path_runner: None,
        spill: None,
    }
}

/// The `powershell` tool for one root. It does not inherit Git Bash's PATH: it runs outside it.
pub fn powershell_for(
    root: &Path,
    settings: &ShellSettings,
    interpreter: &PowerShellSettings,
) -> PowerShellTool {
    let mut launcher = Launcher::default()
        .in_dir(root)
        .without_env(settings.scrub_env.iter().cloned());
    for (name, value) in &settings.set_env {
        launcher = launcher.with_env(name, value);
    }
    PowerShellTool {
        shell: Shell {
            launcher,
            confine: true,
            cut: Some(OutputLimit::default()),
            ..Shell::default()
        },
        max_timeout: settings.max_timeout_secs,
        interpreter: interpreter.path.clone(),
        jobs: None,
        track: None,
        posix_shell: settings.posix_shell_available(cfg!(windows)),
        spill: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::jobs::Chunk;

    #[test]
    fn only_the_default_timeout_has_a_quiet_limit() {
        let two_minutes = Duration::from_secs(120);
        assert_eq!(quiet_for(None, two_minutes), Some(QUIET_LIMIT));
        assert_eq!(quiet_for(Some(120), two_minutes), None);
        assert_eq!(quiet_for(None, Duration::from_secs(30)), None);
    }

    #[test]
    fn a_quiet_move_to_the_background_says_it_is_not_an_error() {
        let ran = Foreground {
            id: "job-1".to_owned(),
            chunk: Chunk::default(),
            end: None,
            quiet: true,
        };
        let rendered = render_foreground(
            &Shell::default(),
            &ran,
            "job-1",
            (Duration::from_secs(120), Some(Duration::from_secs(60))),
            600,
            None,
            "`sh`",
        )
        .unwrap();
        assert!(
            rendered
                .text
                .starts_with("[printed nothing for 60s, not an error:"),
            "{}",
            rendered.text
        );
        assert!(rendered.text.contains("Wait for it with job_output"));
        assert!(rendered.status.is_none());
    }

    #[test]
    fn the_powershell_description_says_what_the_output_cut_keeps() {
        let tool = PowerShellTool {
            shell: Shell {
                cut: Some(OutputLimit::default()),
                ..Shell::default()
            },
            max_timeout: 600,
            interpreter: PathBuf::from("pwsh.exe"),
            jobs: None,
            track: None,
            posix_shell: true,
            spill: None,
        };
        assert!(tool.description().contains("the lines with errors"));
        let uncut = PowerShellTool {
            shell: Shell {
                cut: None,
                ..Shell::default()
            },
            ..tool
        };
        assert!(!uncut.description().contains("the lines with errors"));
    }

    #[cfg(unix)]
    fn a_shell_tool(posix: PosixShell) -> ShellTool {
        let root = PathBuf::from("/");
        let scope = Arc::new(Scope::new(root.clone(), []));
        shell_for(
            &root,
            &ShellSettings {
                posix,
                ..ShellSettings::default()
            },
            scope,
        )
    }

    /// The `bash` startup discovery finds on this host, or `None` when it finds no bash.
    #[cfg(unix)]
    fn a_discovered_bash() -> Option<PosixShell> {
        let probe = crate::tools::git_bash::Probe {
            env: &|name| std::env::var_os(name),
            is_file: &|path| path.is_file(),
            read_file: &|path| std::fs::read_to_string(path).ok(),
        };
        match crate::tools::command_shell::discover(&probe) {
            Ok(found) if found.name == "bash" => Some(found),
            _ => None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_description_names_the_shell_in_use() {
        let sh = a_shell_tool(PosixShell::sh());
        assert!(
            sh.description().contains("with `sh -c`"),
            "{}",
            sh.description()
        );
        assert!(sh.description().contains("fresh `sh`"));

        let bash = a_shell_tool(PosixShell::from_path(Path::new("/opt/bin/bash")));
        let text = bash.description();
        assert!(text.contains("with `bash -c`"), "{text}");
        assert!(text.contains("fresh `bash`"), "{text}");
        assert!(!text.contains("`sh -c`"), "{text}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_spawns_the_shell_it_was_given() {
        let Some(bash) = a_discovered_bash() else {
            return;
        };
        let tool = a_shell_tool(bash);
        let ran = tool
            .run(ShellArgs::new("echo \"bash=$BASH_VERSION\""))
            .await
            .expect("the command runs");
        let first = ran.output.lines().next().unwrap_or_default().to_owned();
        assert!(first.starts_with("bash="), "{}", ran.output);
        assert!(first.len() > "bash=".len(), "{}", ran.output);
        assert!(
            matches!(ran.status, rig_core::tool::ExitStatus::Exited(0)),
            "{:?}",
            ran.status
        );
    }

    #[test]
    fn the_model_cannot_pass_an_argument_the_tool_does_not_define() {
        let parsed: Result<ShellCall, _> = serde_json::from_value(
            json!({"command": "ls", "run_in_background": true, "max_timeout": 0}),
        );
        assert!(parsed.is_err());
    }
}
