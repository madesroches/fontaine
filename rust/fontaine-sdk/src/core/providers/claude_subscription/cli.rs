//! The Claude CLI as a program: finding it, checking its version and login, launching it with a
//! rebuilt environment.
//!
//! Every launch uses a fixed argument vector and no shell, starts from an empty environment and
//! keeps the CLI's output out of logs and errors.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::OnceCell;

use super::capture::Capture;
use super::child::{ChildFiles, CliChild, Scratch, scratch_error};
use super::context::Verdicts;
use super::listing::{ModelRow, initialize_id, initialize_request};
use super::reminder::Reminders;
use super::{ClaudeError, ErrorKind, LimitForm, USAGE_SETTINGS_URL, claude_error};
use crate::core::models::SharedEnv;
use crate::core::providers::ExternalLogin;
use crate::core::providers::warn::Warn;

/// The oldest CLI accepted. This is a minimum only: newer versions are accepted unqualified (no
/// version is live-qualified yet), and a protocol shape the adapter does not know still fails
/// closed.
pub const MIN_VERSION: (u32, u32, u32) = (2, 1, 318);

/// Variables that, inherited, would change which account, backend or model the CLI uses. They
/// are refused by name rather than scrubbed, so the required change is visible and the billing
/// cannot switch mid-session.
pub const CONFLICTING_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
    "CLAUDE_CODE_OAUTH_SCOPES",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_UNIX_SOCKET",
    "ANTHROPIC_CUSTOM_HEADERS",
    "ANTHROPIC_BETAS",
    "CLAUDE_CODE_EXTRA_BODY",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "ANTHROPIC_BEDROCK_BASE_URL",
    "ANTHROPIC_VERTEX_PROJECT_ID",
    "ANTHROPIC_VERTEX_BASE_URL",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "ANTHROPIC_FOUNDRY_RESOURCE",
    "ANTHROPIC_FOUNDRY_BASE_URL",
    "ANTHROPIC_PROFILE",
    "ANTHROPIC_CONFIG_DIR",
    "ANTHROPIC_IDENTITY_TOKEN",
    "ANTHROPIC_IDENTITY_TOKEN_FILE",
    "ANTHROPIC_FEDERATION_RULE_ID",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_EFFORT_LEVEL",
    "CLAUDE_CODE_FALLBACK_MODEL",
    "ANTHROPIC_FALLBACK_MODEL",
];

/// The inherited variables the CLI needs to run, authenticate with its own stored login and reach
/// the network: identity, paths, locale, proxy and TLS settings and the CLI's own opt-outs.
const PASSTHROUGH_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "HOME",
    "USER",
    "LOGNAME",
    "USERNAME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "CLAUDE_CONFIG_DIR",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "all_proxy",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CLAUDE_CODE_CLIENT_CERT",
    "CLAUDE_CODE_CLIENT_KEY",
    "CLAUDE_CODE_CLIENT_KEY_PASSPHRASE",
    "CLAUDE_CODE_CERT_STORE",
    "DISABLE_TELEMETRY",
    "DISABLE_ERROR_REPORTING",
];

/// The proxy settings among `PASSTHROUGH_ENV`.
const PROXY_ENV: &[&str] = &[
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "all_proxy",
];

/// What the CLI is always told, whatever the user's environment says: no native memory,
/// instructions, compaction, retries, fallbacks, background work, updates or telemetry, and no
/// identity but ours.
const FIXED_ENV: &[(&str, &str)] = &[
    ("CLAUDE_CODE_ENTRYPOINT", "fontaine"),
    ("CLAUDE_CODE_MCP_ALLOWLIST_ENV", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("DISABLE_AUTO_COMPACT", "1"),
    ("DISABLE_COMPACT", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
    ("DISABLE_TELEMETRY", "1"),
    ("DISABLE_ERROR_REPORTING", "1"),
    ("DISABLE_FEEDBACK_COMMAND", "1"),
    ("DISABLE_BUG_COMMAND", "1"),
    ("DISABLE_AUTOUPDATER", "1"),
    ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
    ("CLAUDE_CODE_DISABLE_CRON", "1"),
    ("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1"),
    ("CLAUDE_CODE_DISABLE_ARTIFACT", "1"),
    ("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1"),
    ("CLAUDE_CODE_MAX_RETRIES", "0"),
    ("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION", "false"),
    ("ENABLE_TOOL_SEARCH", "false"),
    ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
    // The CLI's own breakpoint sits on a trailing date/budget block that is never replayed, so
    // it is never read back; 5 min makes that unread write cheaper. The adapter's 1 h marker is
    // the one that is read: on the final message in the native layout, on the last replayed
    // user message otherwise.
    ("CLAUDE_CODE_MESSAGES_PROMPT_CACHE_TTL", "5m"),
];

/// Every inherited variable this adapter looks at: the ones it forwards and the ones it refuses.
/// A caller that owns its environment (the eval harness) carries exactly these over.
pub fn inherited_env_names() -> Vec<&'static str> {
    PASSTHROUGH_ENV
        .iter()
        .chain(CONFLICTING_ENV)
        .copied()
        .collect()
}

/// Bounds for the processes this adapter runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// How long a process may be silent before it is given up on; any valid output resets it.
    pub read_idle: Duration,
    /// The outer bound of the version probe.
    pub version: Duration,
    /// The outer bound of the login probe.
    pub auth: Duration,
    /// The outer bound of model discovery, and of the request-time model listing on a request's
    /// own process.
    pub discovery: Duration,
    /// The outer bound of the reminder probe, which only reaches a loopback listener.
    pub probe: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            read_idle: Duration::from_secs(180),
            version: Duration::from_secs(30),
            auth: Duration::from_secs(60),
            discovery: Duration::from_secs(120),
            probe: Duration::from_secs(10),
        }
    }
}

impl Timeouts {
    /// The defaults, with the test knobs applied: `FONTAINE_CLAUDE_READ_IDLE_MS` for the idle
    /// deadline and `FONTAINE_CLAUDE_PROBE_MS` for the three outer bounds. They exist so a
    /// hang can be exercised in milliseconds and change nothing about routing or billing.
    pub fn from_env(env: &dyn Fn(&str) -> Option<OsString>) -> Self {
        let millis = |name: &str| {
            env(name)
                .and_then(|v| v.into_string().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|ms| *ms > 0)
                .map(Duration::from_millis)
        };
        let mut timeouts = Timeouts::default();
        if let Some(idle) = millis("FONTAINE_CLAUDE_READ_IDLE_MS") {
            timeouts.read_idle = idle;
        }
        if let Some(probe) = millis("FONTAINE_CLAUDE_PROBE_MS") {
            timeouts.version = probe;
            timeouts.auth = probe;
            timeouts.discovery = probe;
        }
        timeouts.probe = timeouts.probe.min(timeouts.discovery);
        timeouts
    }
}

/// The directory, inside Fontaine's data directory, every CLI process runs in.
pub const WORKDIR_NAME: &str = "claude-cli-cwd";

/// Entries that would put instructions into the CLI's prompt.
const INSTRUCTION_ENTRIES: [&str; 3] = ["CLAUDE.md", "AGENTS.md", ".claude"];

/// The command that signs a Claude account in, built from the same program and config directory
/// the probes use. `env` supplies the directory when the account sets none, as the probes read
/// it.
pub fn login_command(
    cli_path: Option<&Path>,
    config_dir: Option<&Path>,
    env: &SharedEnv,
) -> ExternalLogin {
    let program = cli_path.map_or_else(|| PathBuf::from("claude"), Path::to_path_buf);
    let dir = config_dir
        .map(|dir| dir.as_os_str().to_os_string())
        .or_else(|| env("CLAUDE_CONFIG_DIR"));
    let args: Vec<OsString> = ["auth", "login", "--claudeai"].map(OsString::from).into();
    let mut display = String::new();
    let mut vars = Vec::new();
    if let Some(dir) = dir {
        display.push_str(&format!("CLAUDE_CONFIG_DIR={} ", dir.to_string_lossy()));
        vars.push((OsString::from("CLAUDE_CONFIG_DIR"), dir));
    }
    display.push_str(&format!("{} auth login --claudeai", program.display()));
    ExternalLogin {
        program,
        args,
        env: vars,
        display,
    }
}

pub struct Cli {
    program: PathBuf,
    config_dir: Option<PathBuf>,
    data_dir: PathBuf,
    workdir: PathBuf,
    env: SharedEnv,
    pub timeouts: Timeouts,
    version_ok: OnceCell<()>,
    warn: Warn,
    verdicts: Arc<Verdicts>,
    reminders: Arc<Reminders>,
    capture: Option<Arc<Capture>>,
}

/// What only a request launch adds to the child's environment.
#[derive(Default)]
pub(super) struct LaunchOptions {
    /// Where the CLI is asked to write its own raw API bodies.
    raw_bodies: Option<PathBuf>,
}

impl Cli {
    pub fn new(
        cli_path: Option<PathBuf>,
        config_dir: Option<PathBuf>,
        data_dir: &Path,
        env: SharedEnv,
        timeouts: Timeouts,
        warn: Warn,
    ) -> Self {
        let verdicts = Verdicts::shared(data_dir, &warn);
        Cli {
            program: cli_path.unwrap_or_else(|| PathBuf::from("claude")),
            config_dir,
            data_dir: data_dir.to_path_buf(),
            workdir: data_dir.join(WORKDIR_NAME),
            env,
            timeouts,
            version_ok: OnceCell::new(),
            warn,
            verdicts,
            reminders: Reminders::shared(data_dir),
            capture: None,
        }
    }

    pub(super) fn with_capture(mut self, capture: Option<Arc<Capture>>) -> Self {
        self.capture = capture;
        self
    }

    pub(super) fn traffic_capture(&self) -> Option<&Arc<Capture>> {
        self.capture.as_ref()
    }

    pub(super) fn reminders(&self) -> &Arc<Reminders> {
        &self.reminders
    }

    pub(super) fn verdicts(&self) -> &Arc<Verdicts> {
        &self.verdicts
    }

    pub(crate) fn warn(&self) -> &Warn {
        &self.warn
    }

    /// The one directory every CLI process runs in. The CLI writes its working directory into
    /// the prompt, so a stable, empty one keeps the prompt prefix the same from request to
    /// request.
    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    fn refuse_instruction_files(&self) -> Result<(), ClaudeError> {
        let unreadable = |e: std::io::Error| {
            ClaudeError::new(
                ErrorKind::Cli,
                format!(
                    "could not read the Claude CLI's working directory {}",
                    self.workdir.display()
                ),
            )
            .with_source(e)
        };
        for entry in std::fs::read_dir(&self.workdir).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            let name = entry.file_name();
            if INSTRUCTION_ENTRIES
                .iter()
                .any(|held| name.eq_ignore_ascii_case(held))
            {
                return Err(ClaudeError::new(
                    ErrorKind::Cli,
                    format!(
                        "the Claude CLI's working directory {} holds {}, which would put instructions into the model's prompt; empty the directory",
                        self.workdir.display(),
                        name.to_string_lossy()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Refuses when an inherited variable would change the account or backend that bills. Only
    /// presence is checked, through the live lookup, so a variable set after connecting is seen
    /// and no value is ever read.
    pub fn check_environment(&self) -> Result<(), ClaudeError> {
        let present: Vec<&str> = CONFLICTING_ENV
            .iter()
            .copied()
            .filter(|name| (self.env)(name).is_some())
            .collect();
        if present.is_empty() {
            return Ok(());
        }
        Err(ClaudeError::new(
            ErrorKind::Environment,
            format!(
                "the environment sets {}, which would change how the Claude CLI authenticates or bills; unset {} and start Fontaine again",
                present.join(", "),
                if present.len() == 1 { "it" } else { "them" }
            ),
        ))
    }

    /// The command that signs this account in, for a caller that owns the terminal.
    pub fn login(&self) -> ExternalLogin {
        login_command(Some(&self.program), self.config_dir.as_deref(), &self.env)
    }

    /// `claude --version`, once per connected client.
    pub async fn check_version(&self) -> Result<(), ClaudeError> {
        self.version_ok
            .get_or_try_init(|| async {
                let out = self
                    .probe(&["--version"], self.timeouts.version, ErrorKind::Version)
                    .await?;
                let text = String::from_utf8_lossy(&out.stdout);
                let version = reported_version(&text).ok_or_else(|| {
                    ClaudeError::new(
                        ErrorKind::Version,
                        "the Claude CLI did not report a version Fontaine understands; is `cli_path` the official `claude` executable?",
                    )
                })?;
                if !out.success {
                    return Err(ClaudeError::new(
                        ErrorKind::Version,
                        "the Claude CLI's version probe failed",
                    ));
                }
                if version < MIN_VERSION {
                    return Err(ClaudeError::new(
                        ErrorKind::Version,
                        format!(
                            "Claude CLI {}.{}.{} is older than the supported minimum {}.{}.{}; update it with `claude update`",
                            version.0, version.1, version.2, MIN_VERSION.0, MIN_VERSION.1, MIN_VERSION.2
                        ),
                    ));
                }
                Ok(())
            })
            .await
            .map(|_| ())
    }

    /// `claude auth status`: signed in with `claude.ai` on a Max or Ultra plan. Only three
    /// fields are read. A failure says what is wrong and nothing of what to run: the surface
    /// that shows it knows how the user signs in from there.
    pub async fn check_login(&self) -> Result<(), ClaudeError> {
        self.check_login_with(false).await
    }

    /// [`Cli::check_login`] for a request already under way, where no surface adds a hint:
    /// the failure names the login command itself.
    pub async fn check_login_hinted(&self) -> Result<(), ClaudeError> {
        self.check_login_with(true).await
    }

    async fn check_login_with(&self, hinted: bool) -> Result<(), ClaudeError> {
        let out = self
            .probe(
                &["auth", "status"],
                self.timeouts.auth,
                ErrorKind::SetupTimeout,
            )
            .await?;
        let hint = || {
            if hinted {
                format!("; run `{}`", self.login().display)
            } else {
                String::new()
            }
        };
        let status: Option<Status> = serde_json::from_slice(&out.stdout).ok();
        let Some(status) = status else {
            return Err(ClaudeError::new(
                ErrorKind::NotSignedIn,
                format!("the Claude CLI's login status could not be read{}", hint()),
            ));
        };
        if status.logged_in != Some(true) {
            return Err(ClaudeError::new(
                ErrorKind::NotSignedIn,
                format!("the Claude CLI is not signed in{}", hint()),
            ));
        }
        if status.auth_method.as_deref() != Some("claude.ai") {
            return Err(ClaudeError::new(
                ErrorKind::Plan,
                format!(
                    "the Claude CLI is not signed in with a Claude subscription (claude.ai); sign in again with `{}`",
                    self.login().display
                ),
            ));
        }
        let plan = status.subscription_type.unwrap_or_default().to_lowercase();
        if !(plan.contains("max") || plan.contains("ultra")) {
            return Err(ClaudeError::new(
                ErrorKind::Plan,
                "the Claude CLI's plan is not Max or Ultra, the only plans this account kind accepts",
            ));
        }
        Ok(())
    }

    /// The checks every model-facing operation starts with.
    pub async fn preflight(&self) -> Result<(), ClaudeError> {
        self.check_environment()?;
        self.check_version().await?;
        self.check_login().await
    }

    /// Preflight, then an `initialize` control request and nothing else: no turn, no inference.
    pub async fn discover(&self) -> Result<Vec<ModelRow>, ClaudeError> {
        self.preflight().await?;
        let deadline = self.timeouts.discovery;
        match tokio::time::timeout(deadline, self.initialize()).await {
            Ok(result) => result,
            Err(_) => Err(ClaudeError::new(
                ErrorKind::SetupTimeout,
                "the Claude CLI did not list its models in time",
            )),
        }
    }

    async fn initialize(&self) -> Result<Vec<ModelRow>, ClaudeError> {
        let scratch = Scratch::new(self.warn.clone()).map_err(scratch_error)?;
        let files = ChildFiles::empty(&scratch).map_err(scratch_error)?;
        let args = fixed_args(&files, None, None, None);
        let mut child = self.launch(scratch, args, true)?;
        let request_id = initialize_id();
        child
            .write_line(&initialize_request(&request_id), self.timeouts.read_idle)
            .await?;
        child.close_stdin();
        let listing = child
            .list_models(&request_id, self.timeouts.read_idle, None)
            .await
            .map_err(|failure| {
                claude_error(&failure)
                    .cloned()
                    .expect("a listing without a reader fails only with Claude errors")
            })?;
        child.stop().await;
        Ok(listing.rows)
    }

    /// The environment a launch starts from, rebuilt: nothing is inherited that is not named
    /// here.
    fn environment(
        &self,
        loopback: Option<&str>,
        options: &LaunchOptions,
    ) -> Vec<(OsString, OsString)> {
        let mut vars: Vec<(OsString, OsString)> = Vec::new();
        for name in PASSTHROUGH_ENV {
            // A loopback request must not be routed through an outbound proxy.
            if loopback.is_some() && PROXY_ENV.contains(name) {
                continue;
            }
            if let Some(value) = (self.env)(name) {
                vars.push((OsString::from(name), value));
            }
        }
        if let Some(dir) = &self.config_dir {
            vars.retain(|(name, _)| name != "CLAUDE_CONFIG_DIR");
            vars.push((
                OsString::from("CLAUDE_CONFIG_DIR"),
                dir.clone().into_os_string(),
            ));
        }
        for (name, value) in FIXED_ENV {
            vars.retain(|(existing, _)| existing != name);
            vars.push((OsString::from(name), OsString::from(value)));
        }
        // Git discovery from the working directory stops here, so an enclosing work tree (a
        // dotfiles repository over $HOME) never reaches the prompt.
        vars.retain(|(name, _)| name != "GIT_CEILING_DIRECTORIES");
        vars.push((
            OsString::from("GIT_CEILING_DIRECTORIES"),
            self.data_dir.clone().into_os_string(),
        ));
        if let Some(url) = loopback {
            vars.push((OsString::from("ANTHROPIC_BASE_URL"), OsString::from(url)));
        }
        if let Some(dir) = &options.raw_bodies {
            let mut value = OsString::from("file:");
            value.push(dir);
            vars.push((OsString::from("OTEL_LOG_RAW_API_BODIES"), value));
        }
        vars
    }

    fn command(
        &self,
        args: Vec<OsString>,
        cwd: &Path,
        loopback: Option<&str>,
        options: &LaunchOptions,
    ) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .env_clear()
            .envs(self.environment(loopback, options))
            .current_dir(cwd)
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(0x0000_0200);
        command
    }

    fn start_error(&self, error: std::io::Error) -> ClaudeError {
        ClaudeError::new(
            ErrorKind::Cli,
            format!(
                "the Claude CLI `{}` could not be started; install it, or set `cli_path` in the account",
                self.program.display()
            ),
        )
        .with_source(error)
    }

    /// Starts the CLI in the stable working directory. `scratch` holds the per-launch files named
    /// in `args`, and the child guard owns it from here on.
    pub(crate) fn launch(
        &self,
        scratch: Scratch,
        args: Vec<OsString>,
        stdin: bool,
    ) -> Result<CliChild, ClaudeError> {
        self.launch_inner(scratch, args, stdin, None, &LaunchOptions::default())
    }

    /// `launch` for a request's own process: when the capture is on, it also points the CLI's raw
    /// body capture at the capture's private directory. A capture that cannot be set up leaves
    /// the launch as `launch` makes it.
    pub(super) fn launch_request(
        &self,
        scratch: Scratch,
        args: Vec<OsString>,
    ) -> Result<CliChild, ClaudeError> {
        let options = LaunchOptions {
            raw_bodies: self
                .capture
                .as_ref()
                .and_then(|capture| capture.ensure_created()),
        };
        self.launch_inner(scratch, args, true, None, &options)
    }

    /// `launch` for the reminder probe: `loopback` is the base URL its one request goes to, and
    /// replaces the inherited proxy settings. The only launch that sets `ANTHROPIC_BASE_URL`.
    pub(super) fn launch_with(
        &self,
        scratch: Scratch,
        args: Vec<OsString>,
        stdin: bool,
        loopback: Option<&str>,
    ) -> Result<CliChild, ClaudeError> {
        self.launch_inner(scratch, args, stdin, loopback, &LaunchOptions::default())
    }

    fn launch_inner(
        &self,
        scratch: Scratch,
        args: Vec<OsString>,
        stdin: bool,
        loopback: Option<&str>,
        options: &LaunchOptions,
    ) -> Result<CliChild, ClaudeError> {
        self.refuse_instruction_files()?;
        let mut command = self.command(args, &self.workdir, loopback, options);
        command
            .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().map_err(|e| self.start_error(e))?;
        Ok(CliChild::new(child, scratch))
    }

    /// Runs a short probe to completion and returns its output. Its output is kept off every
    /// log and error.
    async fn probe(
        &self,
        args: &[&str],
        deadline: Duration,
        timeout_kind: ErrorKind,
    ) -> Result<ProbeOutput, ClaudeError> {
        let scratch = Scratch::new(self.warn.clone()).map_err(scratch_error)?;
        let version = args.first() == Some(&"--version");
        let argv: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut child = self.launch(scratch, argv, false)?;
        let run = child.read_to_end(PROBE_OUTPUT_CAP);
        match tokio::time::timeout(deadline, run).await {
            Ok((stdout, status)) => {
                child.stop().await;
                Ok(ProbeOutput {
                    stdout,
                    success: status.is_ok_and(|s| s.success()),
                })
            }
            Err(_) => {
                child.stop().await;
                Err(ClaudeError::new(
                    timeout_kind,
                    format!(
                        "the Claude CLI's `{}` probe produced nothing in time",
                        if version { "--version" } else { "auth status" }
                    ),
                ))
            }
        }
    }
}

const PROBE_OUTPUT_CAP: u64 = 1024 * 1024;

struct ProbeOutput {
    stdout: Vec<u8>,
    success: bool,
}

#[derive(Deserialize)]
struct Status {
    #[serde(rename = "loggedIn")]
    logged_in: Option<bool>,
    #[serde(rename = "authMethod")]
    auth_method: Option<String>,
    #[serde(rename = "subscriptionType")]
    subscription_type: Option<String>,
}

/// A bare `major.minor.patch` version, as three numbers.
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('.');
    let version = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(version)
}

/// The version `claude --version` prints: its first whitespace token, as in `2.1.318 (Claude
/// Code)`.
fn reported_version(stdout: &str) -> Option<(u32, u32, u32)> {
    parse_version(stdout.split_whitespace().next()?)
}
/// Private settings that switch off the CLI's own memory, compaction, hooks and updates.
pub(crate) fn base_settings() -> Value {
    json!({
        "autoMemoryEnabled": false,
        "autoCompactEnabled": false,
        "disableAllHooks": true,
        "includeCoAuthoredBy": false,
        "autoUpdates": false,
        "env": {},
    })
}

/// The fixed invocation. `--bare` is absent on purpose: it disables subscription OAuth.
pub(crate) fn fixed_args(
    files: &ChildFiles,
    model: Option<&str>,
    session: Option<&str>,
    effort: Option<&str>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let mut push = |value: &str| args.push(OsString::from(value));
    push("-p");
    if let Some(model) = model {
        push("--model");
        push(model);
    }
    for value in [
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--prompt-suggestions",
        "false",
        "--include-partial-messages",
        "--tools",
        "",
        "--system-prompt-file",
    ] {
        push(value);
    }
    args.push(files.system_prompt.clone().into_os_string());
    args.push(OsString::from("--settings"));
    args.push(files.settings.clone().into_os_string());
    for value in [
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--max-turns",
        "1",
        "--permission-mode",
        "dontAsk",
        "--permission-prompts",
        "none",
        "--no-session-persistence",
    ] {
        args.push(OsString::from(value));
    }
    if let Some(session) = session {
        args.push(OsString::from("--session-id"));
        args.push(OsString::from(session));
    }
    if let Some(effort) = effort {
        args.push(OsString::from("--effort"));
        args.push(OsString::from(effort));
    }
    args.push(OsString::from("--mcp-config"));
    args.push(files.mcp_config.clone().into_os_string());
    args
}

/// The usage-credit text shown whenever a plan limit or billing failure is reported.
pub(crate) fn limit_error(form: LimitForm, reset_at: Option<SystemTime>) -> ClaudeError {
    ClaudeError::new(
        ErrorKind::Limit,
        format!(
            "the Claude CLI reported a plan limit, allowance or billing failure; wait for it to reset or check your account at {USAGE_SETTINGS_URL}"
        ),
    )
    .with_limit(form, reset_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reported_version_is_the_first_token() {
        assert_eq!(
            reported_version("2.1.318 (Claude Code)\n"),
            Some((2, 1, 318))
        );
        assert_eq!(reported_version("claude 2.1.318"), None);
        assert_eq!(reported_version(""), None);
    }

    #[test]
    fn a_bare_version_parses_whole() {
        assert_eq!(parse_version("2.1.318"), Some((2, 1, 318)));
        assert_eq!(parse_version("2.1.318 (Claude Code)"), None);
        assert_eq!(parse_version("2.1"), None);
        assert_eq!(parse_version("2.1.3.4"), None);
        assert_eq!(parse_version(""), None);
        assert!((2, 1, 317) < MIN_VERSION && (2, 1, 318) >= MIN_VERSION);
    }

    fn cli_over(env: SharedEnv) -> Cli {
        Cli::new(
            Some(PathBuf::from("claude")),
            None,
            Path::new("/tmp/data"),
            env,
            Timeouts::default(),
            Warn::to(|_| {}),
        )
    }

    #[test]
    fn the_probe_launch_drops_every_proxy_variable_and_names_its_loopback_url() {
        let proxies = [
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "https_proxy",
            "http_proxy",
            "all_proxy",
            "no_proxy",
        ];
        let env: SharedEnv = Arc::new(|name: &str| {
            [
                "HTTPS_PROXY",
                "HTTP_PROXY",
                "ALL_PROXY",
                "NO_PROXY",
                "https_proxy",
                "http_proxy",
                "all_proxy",
                "no_proxy",
                "PATH",
            ]
            .contains(&name)
            .then(|| OsString::from("http://proxy.example:3128"))
        });
        let cli = cli_over(env);
        let has = |vars: &[(OsString, OsString)], name: &str| vars.iter().any(|(n, _)| n == name);

        let request = cli.environment(None, &LaunchOptions::default());
        assert!(!has(&request, "ANTHROPIC_BASE_URL"));
        for name in proxies {
            assert!(has(&request, name), "{name}");
        }

        let probe = cli.environment(Some("http://127.0.0.1:1/nonce"), &LaunchOptions::default());
        for name in proxies {
            assert!(!has(&probe, name), "{name}");
        }
        assert!(has(&probe, "PATH"));
        let base = probe
            .iter()
            .find(|(n, _)| n == "ANTHROPIC_BASE_URL")
            .unwrap();
        assert_eq!(base.1, "http://127.0.0.1:1/nonce");
    }

    #[test]
    fn only_request_options_add_the_raw_body_variable() {
        let cli = cli_over(Arc::new(|_: &str| None));
        let value = |options: &LaunchOptions| {
            cli.environment(None, options)
                .into_iter()
                .find(|(n, _)| n == "OTEL_LOG_RAW_API_BODIES")
                .map(|(_, v)| v)
        };
        assert_eq!(value(&LaunchOptions::default()), None);
        let options = LaunchOptions {
            raw_bodies: Some(PathBuf::from("/tmp/data/claude-capture/x.bodies")),
        };
        assert_eq!(
            value(&options),
            Some(OsString::from("file:/tmp/data/claude-capture/x.bodies"))
        );
    }

    #[test]
    fn the_probe_timeout_is_capped_by_discovery() {
        assert_eq!(Timeouts::default().probe, Duration::from_secs(10));
        let short =
            |name: &str| (name == "FONTAINE_CLAUDE_PROBE_MS").then(|| OsString::from("300"));
        let timeouts = Timeouts::from_env(&short);
        assert_eq!(timeouts.probe, Duration::from_millis(300));
        assert_eq!(timeouts.discovery, Duration::from_millis(300));
        let long =
            |name: &str| (name == "FONTAINE_CLAUDE_PROBE_MS").then(|| OsString::from("60000"));
        assert_eq!(Timeouts::from_env(&long).probe, Duration::from_secs(10));
    }
}
