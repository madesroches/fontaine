mod acp;
mod attach_cmd;
mod auto_mode;
mod claude_compat;
pub mod cli;
mod doctor_cmd;
mod email_cmd;
pub mod headless;
mod json_line;
mod mcp_cmd;
mod mcp_probe;
mod models_cmd;
mod plugin;
mod plugin_auto_update;
pub mod release_signature;
mod stamp;
mod stdio;
pub mod telemetry;
pub mod update;
mod user_line;

#[cfg(test)]
#[path = "../build/version.rs"]
mod build_version;

/// `--version`, `fontaine doctor`, `/bug`, `/status` and telemetry all show this one value.
pub const VERSION: &str = env!("FONTAINE_VERSION");

use std::ffi::OsString;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use fontaine_sdk::assemble::{
    self, ConfigInputs, Environment, HeadlessStart, PrepareParams, SessionParams, SetupParams,
};
use fontaine_sdk::core::agent::AgentSetup;
use fontaine_sdk::core::config::{self, CliRules, Config, ConfigError, LoadParams, PermissionMode};
use fontaine_sdk::core::dirs::{self, Dirs};
use fontaine_sdk::core::extensions;
use fontaine_sdk::core::models::{self, ResolveParams};
use fontaine_sdk::core::notice::Notice;
use fontaine_sdk::core::scratch::Scratch;
use fontaine_sdk::core::session;
use fontaine_sdk::core::trust;
use fontaine_sdk::core::workspace;
use fontaine_sdk::error::EmbedError;
use fontaine_tui::accessibility;
use fontaine_tui::theme::Theme;
use rig_core::schemars::Schema;
use std::io::IsTerminal;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cli::{Cli, InputFormat, OutputFormat};
use telemetry::{DebugSink, InstallParams};

pub type EnvFn = Arc<dyn Fn(&str) -> Option<OsString> + Send + Sync>;
pub type EnvNamesFn = Box<dyn Fn() -> Vec<OsString>>;

/// The process environment, injected so only `main` touches the real one.
pub struct Host {
    pub cwd: PathBuf,
    pub env: EnvFn,
    pub default_config_dir: Option<PathBuf>,
    pub default_data_dir: Option<PathBuf>,
    /// The names present in the environment, for the variables found by prefix rather than by
    /// name.
    pub env_names: EnvNamesFn,
}

impl Host {
    pub fn from_process() -> std::io::Result<Host> {
        Ok(Host {
            cwd: std::env::current_dir()?,
            env: Arc::new(|name| std::env::var_os(name)),
            default_config_dir: ::dirs::config_dir(),
            default_data_dir: ::dirs::data_dir(),
            env_names: Box::new(|| std::env::vars_os().map(|(name, _)| name).collect()),
        })
    }
}

pub const EXIT_CONFIG: u8 = fontaine_sdk::core::config::CONFIG_EXIT_CODE;

fn usage_code(message: impl std::fmt::Display) -> u8 {
    eprintln!("fontaine: {message}");
    EXIT_CONFIG
}

fn usage(message: impl std::fmt::Display) -> ExitCode {
    ExitCode::from(usage_code(message))
}

fn resolve_dirs(host: &Host) -> Result<Dirs, ConfigError> {
    dirs::resolve(
        &*host.env,
        host.default_config_dir.clone(),
        host.default_data_dir.clone(),
    )
}

fn load_params<'a>(cli: &'a Cli, host: &'a Host, dirs: &'a Dirs) -> LoadParams<'a> {
    load_params_with(cli, host, dirs, true)
}

/// [`load_params`], with `[email]`'s stored credential resolved or not: the `fontaine email …`
/// commands load `[network]` and the `[email]` shape while the credential they write is missing.
fn load_params_with<'a>(
    cli: &'a Cli,
    host: &'a Host,
    dirs: &'a Dirs,
    email_credentials: bool,
) -> LoadParams<'a> {
    LoadParams {
        launch_dir: &host.cwd,
        config_dir: &dirs.config,
        data_dir: &dirs.data,
        settings_file: cli.settings.as_deref(),
        cli_rules: CliRules {
            allow: &cli.allowed_tools,
            deny: &cli.disallowed_tools,
            afk_temperature_ceiling: cli.afk_temperature_ceiling,
        },
        env: &*host.env,
        email_credentials,
    }
}

/// The process the session runs in, as the SDK's assembly takes it.
fn environment(host: &Host) -> Environment {
    Environment {
        cwd: host.cwd.clone(),
        env: host.env.clone(),
        env_names: (host.env_names)(),
    }
}

/// Loads the settings, and the directories they come from.
fn load_config(
    cli: &Cli,
    host: &Host,
    sink: Option<&DebugSink>,
) -> Result<(Config, Dirs), ConfigError> {
    telemetry::with_debug_only(sink, || {
        let dirs = resolve_dirs(host)?;
        let config = assemble::load_config(
            &environment(host),
            &dirs,
            &ConfigInputs {
                settings_file: cli.settings.as_deref(),
                allow: &cli.allowed_tools,
                deny: &cli.disallowed_tools,
                afk_temperature_ceiling: cli.afk_temperature_ceiling,
            },
        )?;
        Ok::<_, ConfigError>((config, dirs))
    })
}

/// The workspace roots: the project directory and the directories added by flag and settings.
fn resolve_roots(cli: &Cli, config: &Config, host: &Host) -> workspace::Roots {
    assemble::resolve_roots(config, &host.cwd, home_dir(host).as_deref(), &cli.add_dir)
}

/// The user's home directory, canonical when it can be.
fn home_dir(host: &Host) -> Option<PathBuf> {
    assemble::home_dir(&*host.env)
}

/// Cuts a call off after `limit`; a stalled endpoint must not hang a command that has no
/// timeout of its own.
async fn timeout<T, E: std::error::Error + 'static>(
    limit: std::time::Duration,
    fut: impl Future<Output = Result<T, E>>,
) -> Result<T, Box<dyn std::error::Error>> {
    match tokio::time::timeout(limit, fut).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(Box::new(e)),
        Err(elapsed) => Err(Box::new(elapsed)),
    }
}

/// The name `--name` asks for, validated.
fn session_name(cli: &Cli) -> Result<Option<String>, u8> {
    cli.name
        .as_deref()
        .map(|name| session::validate_name(name).map_err(|e| usage_code(format!("--name: {e}"))))
        .transpose()
}

/// The built-in tool list `--tools` names. MCP tools are not built-in, so `mcp__*` entries are
/// refused here rather than silently doing nothing.
fn tool_list(cli: &Cli) -> Result<Option<Vec<String>>, String> {
    let Some(text) = cli.tools.as_deref() else {
        return Ok(None);
    };
    let tools = fontaine_sdk::core::extensions::parse_tool_list(text)?;
    if let Some(tool) = tools
        .iter()
        .flatten()
        .find(|tool| tool.starts_with("mcp__"))
    {
        return Err(format!(
            "`--tools`: `{tool}` is an MCP tool; `--tools` names built-in tools, and MCP servers are governed by the MCP configuration"
        ));
    }
    if let Some(tool) = tools
        .iter()
        .flatten()
        .find(|tool| *tool == fontaine_sdk::tools::descriptor::SUBAGENT_HANDBACK)
    {
        return Err(format!(
            "`--tools`: `{tool}` is a subagent's tool; only a subagent reporting to the agent that started it can call it"
        ));
    }
    Ok(tools)
}

/// What `--tools` and `--bare` ask for.
fn check_context_flags(cli: &Cli) -> Result<(), ExitCode> {
    tool_list(cli).map_err(usage)?;
    if cli.bare && !cli.print {
        return Err(usage("--bare needs -p: it exists for scripted runs"));
    }
    Ok(())
}

/// What the session flags ask for.
fn check_session_flags(cli: &Cli) -> Result<(), ExitCode> {
    session_name(cli).map_err(ExitCode::from)?;
    if let Some(text) = cli.session_id.as_deref()
        && let Err(e) = uuid::Uuid::parse_str(text)
    {
        return Err(usage(format!("--session-id must be a UUID: {e}")));
    }
    let continuing = cli.continue_session || cli.resume.is_some();
    if cli.fork_session && !continuing {
        return Err(usage("--fork-session needs --continue or --resume"));
    }
    if continuing && cli.session_id.is_some() && !cli.fork_session {
        return Err(usage(
            "--session-id cannot be combined with --continue or --resume unless --fork-session is also given",
        ));
    }
    Ok(())
}

/// Makes `--cd`'s directory the project directory, for `Host.cwd` and the process alike so that
/// children and relative flag values agree with it.
fn apply_cd(cli: &Cli, host: &mut Host) -> Result<(), u8> {
    let Some(dir) = &cli.cd else {
        return Ok(());
    };
    let change = || -> std::io::Result<PathBuf> {
        let target = host.cwd.join(dir).canonicalize()?;
        if !target.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                "not a directory",
            ));
        }
        std::env::set_current_dir(&target)?;
        Ok(target)
    };
    match change() {
        Ok(target) => {
            host.cwd = target;
            Ok(())
        }
        Err(e) => Err(usage_code(format!(
            "--cd {}: {}",
            dir.display(),
            fontaine_sdk::tools::error_chain::chain(&e)
        ))),
    }
}

/// What the workspace holds that the trust prompt is about.
fn trust_summary(config: &Config) -> fontaine_tui::trust_prompt::Summary {
    let hooks = config
        .hooks
        .iter()
        .filter(|(event, _)| {
            event.project_scope() == fontaine_sdk::core::config::ProjectScope::Loads
        })
        .flat_map(|(_, hooks)| hooks)
        .filter(|hook| hook.origin.is_project())
        // `build()` drops http and prompt hooks from the shared project file. Those in
        // `settings.local.toml` are counted, though a demoted (tracked, no-git or outside-work-tree)
        // one stays untrusted and still has them dropped.
        .filter(|hook| {
            hook.kind == fontaine_sdk::core::config::HandlerKind::Command
                || hook.origin.slot != fontaine_sdk::core::config::Slot::Project
        })
        .count();
    let servers = config
        .mcp_servers
        .keys()
        .filter(|name| {
            config
                .mcp_origins
                .get(*name)
                .is_some_and(|o| o.is_project())
        })
        .cloned()
        .collect();
    let project = config.workspace.join(config::PROJECT_DIR);
    fontaine_tui::trust_prompt::Summary {
        hooks,
        servers,
        skills: project.join(extensions::SKILLS_DIR).is_dir(),
        settings_files: [config::PROJECT_FILE, config::PROJECT_LOCAL_FILE]
            .iter()
            .filter(|name| project.join(name).is_file())
            .map(|name| format!("{}/{name}", config::PROJECT_DIR))
            .collect(),
    }
}

/// Prints startup warnings that never reached the conversation, because the process is about to
/// exit or has no conversation.
fn print_warnings(warnings: &[Notice]) {
    for warning in warnings {
        eprintln!("fontaine: warning: {warning}");
    }
}

/// Prints the startup warnings that will reach no conversation, then the error that ends the
/// run, and returns the code the run exits with.
fn fail(warnings: &[&[Notice]], message: impl std::fmt::Display, code: u8) -> u8 {
    for list in warnings {
        print_warnings(list);
    }
    eprintln!("fontaine: {message}");
    code
}

/// Whether screen-reader mode is on, from the flag, the environment and the settings, and the
/// warning for an environment value that was ignored. The confirmation is printed here, before
/// the terminal changes mode.
fn screen_reader_mode(
    cli: &Cli,
    config: &Config,
    host: &Host,
) -> (Option<accessibility::Source>, Vec<Notice>) {
    let env = (host.env)(accessibility::ENV_VAR).map(|v| v.to_string_lossy().into_owned());
    let mut warnings = Vec::new();
    if let Some(value) = env.as_deref()
        && !accessibility::env_is_valid(value)
    {
        warnings.push(Notice::warning(
            format!(
                "{}={value} is ignored; use 1 to turn screen-reader mode on or 0 to keep it off",
                accessibility::ENV_VAR
            ),
            None,
        ));
    }
    let source = accessibility::resolve(
        cli.ax_screen_reader,
        env.as_deref(),
        config.tui.screen_reader,
    );
    if let Some(source) = source {
        println!("{}", source.announcement());
    }
    (source, warnings)
}

/// What the command line asks for, once it is not a subcommand that already ran.
struct Launch {
    cli: Cli,
    sdk: Option<claude_compat::cli::Options>,
    sink: Option<DebugSink>,
    config: Config,
    dirs: Dirs,
}

/// Parses the command line and runs any subcommand it names. `Break` carries the exit code of a
/// run that is over; `Continue` carries what a session starts from.
fn dispatch_subcommand(args: Vec<OsString>, host: &mut Host) -> ControlFlow<ExitCode, Launch> {
    // The Claude CLI adapter starts this executable as its inert tool inventory; the mode is
    // hidden and takes no part in the command line.
    if let Some(manifest) =
        fontaine_sdk::core::providers::claude_subscription::inventory::from_args(args.clone())
    {
        return ControlFlow::Break(
            match fontaine_sdk::core::providers::claude_subscription::inventory::serve(&manifest) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!(
                        "fontaine: the tool inventory failed: {}",
                        fontaine_sdk::tools::error_chain::chain(&e)
                    );
                    ExitCode::from(1)
                }
            },
        );
    }
    // Claude Agent SDK mode: the shape every SDK launches its executable with. It runs the same
    // session on Fontaine's own flags, so the command line is translated and checked here, before
    // anything is read or any model is contacted.
    let mut sdk = None;
    let args = if claude_compat::cli::is_sdk_invocation(&args) {
        match claude_compat::cli::parse(&args) {
            Ok(options) => {
                let translated = options.fontaine_args.clone();
                sdk = Some(options);
                translated
            }
            Err(refusal) => {
                eprintln!("fontaine: {refusal}");
                return ControlFlow::Break(ExitCode::from(EXIT_CONFIG));
            }
        }
    } else {
        args
    };
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) => {
            // clap exits 0 for --help/--version and 2 for usage errors.
            let code = if e.use_stderr() { EXIT_CONFIG } else { 0 };
            let _ = e.print();
            return ControlFlow::Break(ExitCode::from(code));
        }
    };
    // The detached helper of a Windows update is told everything it needs on its command line.
    if let Some(cli::Command::UpdateHelper(args)) = &cli.command {
        return ControlFlow::Break(update::helper::main(&update::helper::HelperArgs {
            target: args.target.clone(),
            receipt: args.receipt.clone(),
            data: args.data.clone(),
        }));
    }
    // Attaching needs no config, session or credentials: the ticket or a paired host is
    // everything.
    if let Some(cli::Command::Attach(args)) = &cli.command {
        return ControlFlow::Break(attach_cmd::run(args, host));
    }
    if let Some(cli::Command::Remote(args)) = &cli.command {
        return ControlFlow::Break(attach_cmd::run_remote(args, host));
    }
    if let Err(code) = check_session_flags(&cli) {
        return ControlFlow::Break(code);
    }
    if cli.command.is_none()
        && let Err(code) = check_context_flags(&cli)
    {
        return ControlFlow::Break(code);
    }
    if let Err(code) = apply_cd(&cli, host) {
        return ControlFlow::Break(ExitCode::from(code));
    }
    if let Some(cli::Command::Acp(_)) = &cli.command
        && let Some(flag) = cli.first_run_flag()
    {
        return ControlFlow::Break(usage(format!(
            "`{flag}` does not apply to `fontaine acp`: the model, effort and mode come from the settings and from the client's session options"
        )));
    }

    // Plugin and marketplace changes run outside any session and need no permission pipeline:
    // the user typed them.
    if let Some(cli::Command::Plugin(args)) = &cli.command {
        return ControlFlow::Break(plugin::run(&cli, args, host));
    }

    let sink = match DebugSink::open(cli.debug_file.as_deref(), (host.env)(telemetry::LOG_VAR)) {
        Ok(sink) => sink,
        Err(e) => {
            eprintln!("fontaine: {e}");
            return ControlFlow::Break(ExitCode::from(EXIT_CONFIG));
        }
    };

    // `mcp` edits files that may be the very ones that fail to load, so it loads the settings
    // itself, where a command needs them.
    if let Some(cli::Command::Mcp(args)) = &cli.command {
        return ControlFlow::Break(mcp_cmd::run(&cli, args, host, sink.as_ref()));
    }

    // `email` writes the very credential `[email]`'s check resolves, so it loads the settings
    // itself with that check skipped.
    if let Some(cli::Command::Email(args)) = &cli.command {
        return ControlFlow::Break(email_cmd::run(&cli, args, host));
    }

    // Doctor loads the settings itself, so that a failure to load is part of what it reports.
    if let Some(cli::Command::Doctor(args)) = &cli.command {
        return ControlFlow::Break(doctor_cmd::run(&cli, args, host, sink.as_ref()));
    }

    let (mut config, dirs) = match load_config(&cli, host, sink.as_ref()) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("fontaine: {}", fontaine_sdk::tools::error_chain::chain(&e));
            return ControlFlow::Break(ExitCode::from(e.exit_code()));
        }
    };

    if let Some(sdk) = &sdk {
        claude_compat::apply_to_config(&mut config, sdk);
    }
    if let Some(cli::Command::Acp(_)) = &cli.command {
        return ControlFlow::Break(run_acp(&cli, &config, dirs, host, sink.as_ref()));
    }
    if let Some(cli::Command::AutoMode(args)) = &cli.command {
        return ControlFlow::Break(auto_mode::run(&cli, args, &config, &dirs, host));
    }
    if let Some(cli::Command::Update(args)) = &cli.command {
        return ControlFlow::Break(update::run(args, &config, &dirs, host));
    }
    if let Some(cli::Command::Models(args)) = &cli.command {
        return ControlFlow::Break(models_cmd::run(&cli, args, &config, &dirs, host));
    }
    ControlFlow::Continue(Launch {
        cli,
        sdk,
        sink,
        config,
        dirs,
    })
}

/// Whether the repository's executables may start in this session: decided by
/// `[headless] require_trust` for a headless run, by the trust prompt for an interactive one.
/// Trusting reloads the settings, since an untracked `settings.local.toml` now loads.
fn resolve_trust(
    cli: &Cli,
    host: &Host,
    sink: Option<&DebugSink>,
    config: &mut Config,
    dirs: &Dirs,
    screen_reader: Option<accessibility::Source>,
    ax_warnings: &[Notice],
) -> Result<bool, ExitCode> {
    // The interactive UI asks before anything the repository defines may run. A headless run
    // loads it without asking, as Claude Code's `-p` does, unless `[headless] require_trust` is
    // set and the workspace is untrusted.
    let mut project_executables = true;
    if cli.print {
        let (allowed, line) = assemble::headless_project_executables(config, &dirs.data);
        project_executables = allowed;
        if let Some(line) = line {
            eprintln!("fontaine: {line}");
        }
    }
    if !cli.print && !trust::is_trusted(&dirs.data, &config.workspace) {
        match fontaine_tui::trust_prompt::ask(
            &config.workspace,
            &trust_summary(config),
            Theme::preset(config.tui.theme),
            screen_reader,
        ) {
            Ok(fontaine_tui::trust_prompt::Choice::Trust) => {
                if let Err(e) = trust::record(&dirs.data, &config.workspace) {
                    return Err(ExitCode::from(fail(
                        &[ax_warnings],
                        format!(
                            "could not save the trust decision: {}",
                            fontaine_sdk::tools::error_chain::chain(&e)
                        ),
                        1,
                    )));
                }
                // An untracked settings.local.toml now loads with the user's trust.
                match load_config(cli, host, sink) {
                    Ok((reloaded, _)) => *config = reloaded,
                    Err(e) => {
                        return Err(ExitCode::from(fail(
                            &[ax_warnings],
                            fontaine_sdk::tools::error_chain::chain(&e),
                            e.exit_code(),
                        )));
                    }
                }
            }
            Ok(fontaine_tui::trust_prompt::Choice::DontTrust) => project_executables = false,
            Err(e) => {
                return Err(ExitCode::from(fail(
                    &[ax_warnings],
                    format!(
                        "cannot show the trust prompt: {}",
                        fontaine_sdk::tools::error_chain::chain(&e)
                    ),
                    1,
                )));
            }
        }
    }
    Ok(project_executables)
}

pub fn run(args: impl IntoIterator<Item = OsString>, mut host: Host) -> ExitCode {
    let Launch {
        cli,
        sdk,
        sink,
        mut config,
        dirs,
    } = match dispatch_subcommand(args.into_iter().collect(), &mut host) {
        ControlFlow::Break(code) => return code,
        ControlFlow::Continue(launch) => launch,
    };

    if let Err(code) = check_mode_flags(&cli) {
        return code;
    }
    if cli.remote && cli.print {
        return usage("--remote is interactive only; a headless run cannot be attached to");
    }
    let mode = session_mode(&cli, &config);
    if !cli.print && !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return usage("the interactive UI needs a terminal; use `fontaine -p` for scripted runs");
    }
    let (screen_reader, ax_warnings) = if cli.print {
        (None, Vec::new())
    } else {
        screen_reader_mode(&cli, &config, &host)
    };
    let project_executables = match resolve_trust(
        &cli,
        &host,
        sink.as_ref(),
        &mut config,
        &dirs,
        screen_reader,
        &ax_warnings,
    ) {
        Ok(project_executables) => project_executables,
        Err(code) => return code,
    };
    let headless = if cli.print {
        match prepare_headless(&cli) {
            Ok(options) => Some(options),
            Err(code) => return code,
        }
    } else {
        None
    };
    let (mut prep, scratch) = match prepare_session(
        &cli,
        &mut config,
        &host,
        &dirs,
        mode,
        project_executables,
        true,
    ) {
        Ok(prepared) => prepared,
        Err(code) => {
            print_warnings(&ax_warnings);
            return ExitCode::from(code);
        }
    };
    if let Some(sdk) = &sdk {
        // Plugins load inside prepare_session, after the first pass of this filter.
        claude_compat::apply_strict_mcp(&mut config, sdk);
    }
    // Headless has no conversation to show them in. Printing now, before models are resolved,
    // keeps them on stderr when a later startup check exits.
    if headless.is_some() {
        print_warnings(&std::mem::take(&mut prep.warnings));
    }
    // The pass runs once per process, in the background, and only on the interactive surface.
    // Its outcomes wait in the feed, which outlives any one session of a `/resume` chain.
    let (plugin_notices, plugin_feed) = fontaine_tui::notice_feed();
    if headless.is_none() && config.plugins.auto_update {
        plugin_auto_update::spawn(dirs.clone(), shared_env(&host), plugin_notices.clone());
    }
    let update = start_self_update(&config, &dirs, &host, headless.is_some(), &plugin_notices);

    let export = telemetry::install(
        sink.as_ref(),
        &config,
        &InstallParams {
            env: &*host.env,
            data_dir: &dirs.data,
        },
    );
    fontaine_tui::set_build_info(fontaine_tui::BuildInfo {
        version: VERSION,
        git_sha: env!("FONTAINE_GIT_SHA"),
        target: env!("FONTAINE_BUILD_TARGET"),
    });
    session_loop(
        SessionStart {
            cli,
            headless,
            prep,
            scratch,
            config,
            sdk,
            mode,
            project_executables,
            screen_reader,
            ax_warnings,
            plugin_feed,
            update,
        },
        export,
        &dirs,
        &host,
        sink.as_ref(),
    )
}

/// Everything the session loop carries from startup into each session of a `/resume` chain.
struct SessionStart {
    cli: Cli,
    headless: Option<headless::Options>,
    prep: SessionPrep,
    scratch: Option<Scratch>,
    config: Config,
    sdk: Option<claude_compat::cli::Options>,
    mode: PermissionMode,
    project_executables: bool,
    screen_reader: Option<accessibility::Source>,
    ax_warnings: Vec<Notice>,
    plugin_feed: fontaine_tui::NoticeFeed,
    /// The updater `/update` runs and the welcome block reads; `None` for a headless run.
    update: Option<fontaine_tui::Updater>,
}

fn session_loop(
    start: SessionStart,
    export: telemetry::Telemetry,
    dirs: &Dirs,
    host: &Host,
    sink: Option<&DebugSink>,
) -> ExitCode {
    let SessionStart {
        mut cli,
        mut headless,
        mut prep,
        mut scratch,
        mut config,
        mut sdk,
        mode,
        project_executables,
        screen_reader,
        mut ax_warnings,
        plugin_feed,
        update,
    } = start;
    // Declared outside the runtime's scope and the loop: the watchdog of a final quit must
    // outlive the session span, the scratch directory and the runtime's drop, and only
    // disarms once the telemetry has finished.
    let mut watchdog: Option<fontaine_tui::ExitWatchdog> = None;
    let code = match export.runtime() {
        // A `/resume` or `/branch` ends the run and starts another in the same process, so the
        // telemetry guard, the configuration and the trust decision carry across.
        Ok(runtime) => loop {
            let session = tracing::info_span!(
                target: telemetry::span_bridge::TARGET,
                "fontaine.session",
                start_type = prep.start_type,
                headless = cli.print,
            );
            let entered = session.enter();
            let outcome = runtime.block_on(async {
                match headless.take() {
                    Some(options) => Outcome::Done(
                        run_headless(&cli, options, prep, &config, dirs, host, sdk.take()).await,
                    ),
                    None => {
                        run_interactive(
                            &cli,
                            prep,
                            &config,
                            dirs,
                            host,
                            screen_reader,
                            fontaine_tui::Notices {
                                startup: std::mem::take(&mut ax_warnings),
                                feed: Some(plugin_feed.clone()),
                            },
                            update.clone(),
                            &mut watchdog,
                        )
                        .await
                    }
                }
            });
            drop(entered);
            drop(session);
            // Removed before the next session prepares, which may be a resume of this one.
            drop(scratch.take());
            let target = match outcome {
                Outcome::Done(code) => break code,
                Outcome::Switch(target, added) => {
                    // Accounts the setup screen added belong to the next session too.
                    if let Some(added) = added {
                        config = *added;
                    }
                    // `/theme` and `/config` save the theme to the settings file; the config in
                    // hand predates them.
                    if let Ok((fresh, _)) = load_config(&cli, host, sink) {
                        config.tui.theme = fresh.tui.theme;
                    }
                    target
                }
            };
            cli = Cli {
                resume: Some(target.source),
                remote: false,
                continue_session: false,
                fork_session: false,
                session_id: None,
                name: None,
                ..cli
            };
            (prep, scratch) = match prepare_session(
                &cli,
                &mut config,
                host,
                dirs,
                mode,
                project_executables,
                target.record_resume,
            ) {
                Ok(prepared) => prepared,
                Err(code) => {
                    export.finish(code, None);
                    return ExitCode::from(code);
                }
            };
        },
        Err(e) => fail(
            &[&ax_warnings, &prep.warnings],
            format!(
                "cannot start the async runtime: {}",
                fontaine_sdk::tools::error_chain::chain(&e)
            ),
            1,
        ),
    };
    // The runtime is gone by now; a final quit's telemetry spends what is left of its budget.
    export.finish(
        code,
        watchdog.as_ref().map(fontaine_tui::ExitWatchdog::deadline),
    );
    if let Some(watchdog) = watchdog {
        watchdog.disarm();
    }
    ExitCode::from(code)
}

/// Serves the Agent Client Protocol: no terminal is needed, no trust prompt is shown and each
/// session loads its own settings from the directory the client opens it in.
fn run_acp(
    cli: &Cli,
    config: &Config,
    dirs: Dirs,
    host: &Host,
    sink: Option<&DebugSink>,
) -> ExitCode {
    let export = telemetry::install(
        sink,
        config,
        &InstallParams {
            env: &*host.env,
            data_dir: &dirs.data,
        },
    );
    let code = match export.runtime() {
        Ok(runtime) => runtime.block_on(acp::serve(dirs, host, cli.settings.clone())),
        Err(e) => {
            eprintln!(
                "fontaine: cannot start the async runtime: {}",
                fontaine_sdk::tools::error_chain::chain(&e)
            );
            1
        }
    };
    export.finish(code, None);
    ExitCode::from(code)
}

/// How a run of the session ended.
enum Outcome {
    Done(u8),
    /// The interactive session asked for another one to take its place.
    Switch(fontaine_tui::SessionTarget, Option<Box<Config>>),
}

/// The mode the session is asked to start in: `--afk` or `--permission-mode`, then
/// `default_mode`, then what the surface starts in.
fn requested_mode(cli: &Cli, config: &Config) -> PermissionMode {
    let explicit = if cli.afk {
        Some(PermissionMode::Afk)
    } else {
        cli.permission_mode.map(PermissionMode::from)
    };
    assemble::requested_mode(explicit, config, cli.print)
}

/// The mode the session state is built in.
fn session_mode(cli: &Cli, config: &Config) -> PermissionMode {
    assemble::session_mode(requested_mode(cli, config))
}

/// `--afk` is shorthand for `--permission-mode afk`, so any other mode beside it is two answers
/// to one question.
fn check_mode_flags(cli: &Cli) -> Result<(), ExitCode> {
    match cli.permission_mode {
        Some(mode) if cli.afk && PermissionMode::from(mode) != PermissionMode::Afk => Err(usage(
            "two modes given: --afk is --permission-mode afk, so it cannot be combined with another --permission-mode",
        )),
        _ => Ok(()),
    }
}

/// Validates everything about a headless invocation that needs no network, so a usage error
/// never costs a provider call.
fn prepare_headless(cli: &Cli) -> Result<headless::Options, ExitCode> {
    if cli.prompt.is_some() && cli.input_format == InputFormat::StreamJson {
        return Err(usage(
            "a prompt argument cannot be combined with --input-format stream-json",
        ));
    }
    if cli.include_partial_messages && cli.output_format != OutputFormat::StreamJson {
        return Err(usage(
            "--include-partial-messages requires --output-format stream-json",
        ));
    }
    if cli.max_turns == Some(0) {
        return Err(usage("--max-turns must be at least 1"));
    }
    if let Some(budget) = cli.max_budget_usd
        && !(budget.is_finite() && budget >= 0.0)
    {
        return Err(usage(
            "--max-budget-usd must be a finite number, zero or more",
        ));
    }
    let max_usage_wait = match &cli.max_usage_wait {
        None => None,
        Some(text) => match fontaine_sdk::core::duration::parse_duration(text) {
            Some(wait)
                if !wait.is_zero()
                    && wait.as_secs() <= fontaine_sdk::core::config::MAX_USAGE_WAIT_SECS =>
            {
                Some(wait)
            }
            _ => {
                return Err(usage(
                    "--max-usage-wait must be a duration between a second and a year, such as `90m` or `6h`",
                ));
            }
        },
    };
    let json_schema = match &cli.json_schema {
        None => None,
        Some(text) => {
            let value: serde_json::Value = serde_json::from_str(text)
                .map_err(|e| usage(format!("--json-schema is not valid JSON: {e}")))?;
            if !value.is_object() {
                return Err(usage("--json-schema must be a JSON Schema object"));
            }
            let schema = Schema::try_from(value)
                .map_err(|_| usage("--json-schema must be a JSON Schema object"))?;
            Some(schema)
        }
    };
    Ok(headless::Options {
        prompt: cli.prompt.clone(),
        input_format: cli.input_format.into(),
        output_format: cli.output_format.into(),
        include_partial_messages: cli.include_partial_messages,
        max_turns: cli.max_turns,
        max_budget_usd: cli.max_budget_usd,
        on_usage_limit: cli.on_usage_limit.map(Into::into),
        max_usage_wait,
        json_schema,
    })
}

pub use fontaine_sdk::assemble::{SessionPrep, Started};

/// Which session the flags ask for.
fn session_params(cli: &Cli) -> SessionParams {
    SessionParams {
        name: cli.name.clone(),
        id: cli.session_id.clone(),
        resume: cli.resume.clone(),
        continue_session: cli.continue_session,
        fork: cli.fork_session,
    }
}

/// Opens or creates the session the flags ask for and gathers what the first model call needs.
/// `record_resume` is whether starting it appends the `Resumed` record; a copy made by `/branch`
/// has its own already.
fn prepare_session(
    cli: &Cli,
    config: &mut Config,
    host: &Host,
    dirs: &Dirs,
    mode: PermissionMode,
    project_executables: bool,
    record_resume: bool,
) -> Result<(SessionPrep, Option<Scratch>), u8> {
    let mut warnings = Vec::new();
    // Revisions an earlier run staged replace the live checkouts before anything loads them; a
    // headless run neither stages nor swaps, so scripted runs see a fixed set of plugins.
    if !cli.print && config.plugins.auto_update {
        warnings.extend(
            plugin_auto_update::apply_staged(&dirs.config, std::time::SystemTime::now())
                .into_iter()
                .map(|warning| Notice::warning(warning, None)),
        );
    }
    assemble::prepare_session(
        &PrepareParams {
            env: &environment(host),
            dirs,
            add_dirs: &cli.add_dir,
            session: &session_params(cli),
            mode,
            project_executables,
            record_resume,
            bare: cli.bare,
        },
        config,
        &mut warnings,
    )
    .map_err(|e| {
        // The caller only gets the warnings back on success, so a failure prints them here.
        print_warnings(&warnings);
        usage_failure(&e)
    })
}

/// Prints a failed assembly and returns the exit code it ends the process with.
fn usage_failure(e: &EmbedError) -> u8 {
    // The sign-in line is the whole message; the model error under it only repeats it.
    match e {
        EmbedError::Credentials(d) => eprintln!("fontaine: {}", d.message()),
        _ => eprintln!("fontaine: {}", fontaine_sdk::tools::error_chain::chain(e)),
    }
    e.exit_code()
}

/// Builds the updater the terminal UI offers as `/update`, tells the user how the last background
/// update went and, when the install opts in, starts this run's pass. `None` for a headless run,
/// which has no interface to update from.
fn start_self_update(
    config: &Config,
    dirs: &Dirs,
    host: &Host,
    headless: bool,
    notices: &tokio::sync::mpsc::UnboundedSender<Notice>,
) -> Option<fontaine_tui::Updater> {
    if headless {
        return None;
    }
    let receipt_path = update::receipt::receipt_path(&*host.env);
    let current_exe = std::env::current_exe().ok();
    Some(start_update(
        config,
        dirs,
        receipt_path.as_deref(),
        current_exe.as_deref(),
        notices,
    ))
}

/// [`start_self_update`] for an install the caller captured, so a test can drive it with a
/// receipt install that is not the running executable. `receipt_path` and `current_exe` are each
/// `None` when startup captured none.
fn start_update(
    config: &Config,
    dirs: &Dirs,
    receipt_path: Option<&Path>,
    current_exe: Option<&Path>,
    notices: &tokio::sync::mpsc::UnboundedSender<Notice>,
) -> fontaine_tui::Updater {
    // Outside the opt-in: a swap that completed while checks were off is still announced by its
    // marker, and a pending failure still reaches the user.
    if let (Some(receipt_path), Some(current_exe)) = (receipt_path, current_exe) {
        for notice in update::auto::startup_notices(receipt_path, current_exe, &dirs.data) {
            let _ = notices.send(notice);
        }
    }
    let (state, _) = tokio::sync::watch::channel(fontaine_tui::UpdateState::Idle);
    // `/update` works even with the passive look-up off, so the updater always exists here.
    let updater = update::tui::updater(state, config, dirs, receipt_path, current_exe, notices);
    if update::auto::should_start(false, config.updates.check, receipt_path, current_exe)
        && let (Some(receipt_path), Some(current_exe)) = (receipt_path, current_exe)
    {
        let mode = if config.updates.auto_update {
            update::auto::Mode::native()
        } else {
            update::auto::Mode::Check
        };
        match config.loaded_network(None) {
            Ok(network) => {
                let publisher = updater.clone();
                update::auto::spawn(
                    dirs.data.clone(),
                    receipt_path.to_path_buf(),
                    current_exe.to_path_buf(),
                    network,
                    mode,
                    notices.clone(),
                    Box::new(move |state| publisher.publish_pass(state)),
                );
            }
            Err(e) => {
                let _ = notices.send(Notice::warning(
                    format!(
                        "automatic update did not start: {}",
                        fontaine_sdk::tools::error_chain::chain(&e)
                    ),
                    None,
                ));
            }
        }
    }
    updater
}

/// The environment, looked up live on every call: the Claude CLI adapter checks for conflicting
/// variables before each request, so a variable set after startup must be seen.
fn shared_env(host: &Host) -> fontaine_sdk::core::agent::EnvLookup {
    host.env.clone()
}

fn setup_params(
    cli: &Cli,
    config: &Config,
    headless: bool,
    json_schema: Option<Schema>,
) -> SetupParams {
    SetupParams {
        in_container: cli.in_container,
        effort: cli.effort,
        max_usage_wait: cli
            .max_usage_wait
            .as_deref()
            .and_then(fontaine_sdk::core::duration::parse_duration),
        on_usage_limit: cli.on_usage_limit.map(Into::into),
        max_budget_usd: cli.max_budget_usd,
        system_prompt: cli.system_prompt.clone(),
        append_system_prompt: cli.append_system_prompt.clone(),
        root_tools: tool_list(cli).expect("--tools was checked at startup"),
        bare: cli.bare,
        json_schema,
        headless,
        afk: requested_mode(cli, config) == PermissionMode::Afk,
        warn_no_search: !NO_SEARCH_WARNED.swap(true, Ordering::Relaxed),
    }
}

static NO_SEARCH_WARNED: AtomicBool = AtomicBool::new(false);

async fn run_headless(
    cli: &Cli,
    options: headless::Options,
    prep: SessionPrep,
    config: &Config,
    dirs: &Dirs,
    host: &Host,
    sdk: Option<claude_compat::cli::Options>,
) -> u8 {
    if let Some(sdk) = sdk {
        return claude_compat::run(sdk, cli, options, prep, config, dirs, host).await;
    }
    let started = match start_headless(cli, &options, prep, config, dirs, host, |_| {}).await {
        Ok(started) => started,
        Err(code) => return code,
    };
    headless::run(options, started.runtime, &dirs.data, started.guardian_login).await
}

/// Resolves the models, starts the scanner, builds the runtime of a headless session and connects
/// its MCP servers. `tweak` adjusts the setup before the runtime is built.
async fn start_headless(
    cli: &Cli,
    options: &headless::Options,
    prep: SessionPrep,
    config: &Config,
    dirs: &Dirs,
    host: &Host,
    tweak: impl FnOnce(&mut AgentSetup),
) -> Result<Started, u8> {
    let env = shared_env(host);
    assemble::start_headless(
        HeadlessStart {
            config,
            dirs,
            env: &env,
            model_override: cli.model.as_deref(),
            setup: setup_params(cli, config, true, options.json_schema.clone()),
            scanner_notice: None,
            budget_name: "--max-budget-usd",
        },
        prep,
        tweak,
    )
    .await
    .map_err(|e| usage_failure(&e))
}

/// Whether adding an account, signing in or picking a model could fix the failure.
fn setup_can_help(error: &models::ModelError) -> bool {
    match error {
        models::ModelError::Config(ConfigError::Model { .. }) => true,
        models::ModelError::Config(_) => false,
        models::ModelError::Setup { .. }
        | models::ModelError::Unavailable { .. }
        | models::ModelError::NotOffered { .. } => true,
    }
}

/// The main model's account and the login that signs it in, when `error` is that account's
/// external program having nobody signed in.
fn signed_out_login(
    config: &Config,
    error: &models::ModelError,
    model_override: Option<&str>,
    host: &Host,
) -> Option<(String, fontaine_sdk::core::providers::ExternalLogin)> {
    assemble::signed_out_login(config, error, model_override, &shared_env(host))
}

#[allow(clippy::too_many_arguments)] // the watchdog slot belongs to the caller, past this session
async fn run_interactive(
    cli: &Cli,
    prep: SessionPrep,
    config: &Config,
    dirs: &Dirs,
    host: &Host,
    screen_reader: Option<accessibility::Source>,
    notices: fontaine_tui::Notices,
    update: Option<fontaine_tui::Updater>,
    watchdog: &mut Option<fontaine_tui::ExitWatchdog>,
) -> Outcome {
    let fontaine_tui::Notices {
        startup: mut ax_warnings,
        feed,
    } = notices;
    if cli.remote && (cli.resume.is_some() || cli.continue_session || cli.fork_session) {
        ax_warnings.push(fontaine_sdk::core::notice::Notice::info(
            "--remote is ignored for a resumed session: turn remote control on with `/remote-control-session`; a project bound with `/remote-control-project` still turns it on by itself",
        ));
    }
    // Every exit before the screen draws leaves the warnings nowhere else to go.
    let bail = |prep: &SessionPrep| {
        print_warnings(&ax_warnings);
        print_warnings(&prep.warnings);
    };
    let resolved = models::resolve(&ResolveParams {
        config,
        data_dir: &dirs.data,
        env: shared_env(host),
        model_override: cli.model.as_deref(),
        session_id: Some(prep.session.id.clone()),
    })
    .await;
    // The setup screen may add accounts, so the session starts from the configuration it returns.
    let (models, added) = match resolved {
        Ok(models) => (models, None),
        Err(error) if setup_can_help(&error) => {
            let params = fontaine_tui::setup::SetupParams {
                config: config.clone(),
                dirs: dirs.clone(),
                env: shared_env(host),
                error: error.to_string(),
                model_override: cli.model.clone(),
                session_id: prep.session.id.clone(),
                user_file: dirs.config.join(config::USER_FILE),
                screen_reader,
                not_signed_in: signed_out_login(config, &error, cli.model.as_deref(), host),
            };
            match fontaine_tui::setup::run(params).await {
                Ok(Some((models, config))) => (models, Some(config)),
                Ok(None) => {
                    return Outcome::Done(fail(
                        &[&ax_warnings, &prep.warnings],
                        &error,
                        error.exit_code(),
                    ));
                }
                Err(e) => {
                    bail(&prep);
                    eprintln!(
                        "fontaine: cannot show the setup screen: {}",
                        fontaine_sdk::tools::error_chain::chain(&e)
                    );
                    eprintln!("fontaine: {error}");
                    return Outcome::Done(error.exit_code());
                }
            }
        }
        Err(error) => {
            return Outcome::Done(fail(
                &[&ax_warnings, &prep.warnings],
                &error,
                error.exit_code(),
            ));
        }
    };
    let effective = added.as_ref().unwrap_or(config);
    let env = shared_env(host);
    let scanner =
        assemble::start_scanner(effective, &dirs.data, &prep.scrub_env, &env, &models, None).await;
    let pending = (ax_warnings.clone(), prep.warnings.clone());
    let setup = assemble::agent_setup(
        effective,
        dirs,
        &env,
        prep,
        models,
        scanner,
        setup_params(cli, effective, false, None),
    );
    match fontaine_tui::run(
        setup,
        host.cwd.clone(),
        screen_reader,
        fontaine_tui::Notices {
            startup: ax_warnings,
            feed,
        },
        // Enabled for this launch only: a switch to another session (`/resume`, `/branch`)
        // starts without a ticket, and `--resume` never asks for one. A project binding is a
        // separate switch: it turns remote control on in every interactive session of its project.
        cli.remote && cli.resume.is_none() && !cli.continue_session && !cli.fork_session,
        update,
    )
    .await
    {
        Ok(ended) => match ended.outcome {
            fontaine_tui::DriveOutcome::Exit => {
                // Still armed: the caller disarms it after the runtime and the telemetry are
                // done with.
                *watchdog = ended.watchdog;
                Outcome::Done(0)
            }
            fontaine_tui::DriveOutcome::Switch(target) => {
                Outcome::Switch(target, added.map(Box::new))
            }
        },
        Err(error) => Outcome::Done(fail(
            &[&pending.0, &pending.1],
            fontaine_sdk::tools::error_chain::chain(&error),
            1,
        )),
    }
}

#[cfg(test)]
mod trust_tests {
    use super::*;

    #[test]
    fn project_team_hooks_count_in_the_trust_summary() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        let project = work.join(config::PROJECT_DIR);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(config::PROJECT_FILE),
            "[[hooks.pre_tool_use]]\ncommand = \"a.sh\"\n\
             [[hooks.task_completed]]\ncommand = \"b.sh\"\n\
             [[hooks.teammate_idle]]\ncommand = \"c.sh\"\n",
        )
        .unwrap();
        let env = |_: &str| None;
        let config = config::load(&LoadParams {
            launch_dir: &work,
            config_dir: &dir.path().join("config"),
            data_dir: &dir.path().join("data"),
            settings_file: None,
            cli_rules: Default::default(),
            env: &env,
            email_credentials: true,
        })
        .unwrap();
        assert_eq!(trust_summary(&config).hooks, 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stalled_call_is_cut_off() {
        let stalled = std::future::pending::<Result<(), std::fmt::Error>>();
        let result = timeout(std::time::Duration::from_millis(10), stalled).await;
        assert!(result.is_err());
    }
}

#[cfg(test)]
mod self_update_tests {
    use super::*;
    use crate::release_signature::Channel;
    use crate::update::auto::{Failure, Marker, Subject};

    #[test]
    fn a_receipt_install_with_checks_off_still_gets_the_startup_notices_and_starts_no_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let prefix = root.join("install");
        std::fs::create_dir_all(&prefix).unwrap();
        let name = if cfg!(windows) {
            "fontaine.exe"
        } else {
            "fontaine"
        };
        let binary = prefix.join(name);
        std::fs::write(&binary, b"binary").unwrap();
        let config_dir = root.join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let receipt = config_dir.join("fontaine-receipt.json");
        std::fs::write(
            &receipt,
            serde_json::json!({
                "binaries": [name],
                "install_prefix": prefix,
                "install_layout": "flat",
                "version": "0.1.0-dev.3+aaaaaaa",
            })
            .to_string(),
        )
        .unwrap();
        let data = root.join("data");
        // A swap completed after the last launch, and an earlier failure was never shown.
        let marker = Marker {
            from: "0.1.0-dev.2+ccccccc".into(),
            to: "0.1.0-dev.3+aaaaaaa".into(),
            channel: Channel::Dev,
        };
        update::auto::write_marker(&data, &marker).unwrap();
        update::auto::record_failure(
            &data,
            Subject {
                channel: Channel::Dev,
                installed: "0.1.0-dev.3+aaaaaaa",
                candidate: Some("dev-4"),
            },
            &Failure::new("network-error", Some("dev-4"), "no route to the pointer"),
            std::time::SystemTime::now(),
        )
        .unwrap();

        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            config_dir.join(config::USER_FILE),
            "[updates]\ncheck = false\n",
        )
        .unwrap();
        let env = |_: &str| None;
        let config = config::load(&LoadParams {
            launch_dir: &work,
            config_dir: &config_dir,
            data_dir: &data,
            settings_file: None,
            cli_rules: Default::default(),
            env: &env,
            email_credentials: true,
        })
        .unwrap();
        assert!(!config.updates.check, "the user file turned the check off");
        let dirs = Dirs {
            config: config_dir.clone(),
            data: data.clone(),
        };
        let (notices, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let updater = start_update(&config, &dirs, Some(&receipt), Some(&binary), &notices);

        let mut sent = Vec::new();
        while let Ok(notice) = rx.try_recv() {
            sent.push(notice);
        }
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(
            sent.iter()
                .any(|n| n.headline == "Fontaine updated to dev.3 (0.1.0-dev.3+aaaaaaa)"),
            "{sent:?}"
        );
        assert!(
            sent.iter().any(|n| n.contains("no route to the pointer")),
            "{sent:?}"
        );
        // No pass ran: no stamp, no lock and no network state was written.
        assert!(!data.join(update::auto::STAMP_FILE).exists());
        assert!(!data.join(update::auto::LOCK_FILE).exists());
        assert_eq!(updater.state(), fontaine_tui::UpdateState::Idle);
    }
}
