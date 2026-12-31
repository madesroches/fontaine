//! `fontaine email`: the sign-in and password commands of the built-in `send_email` tool. They
//! run outside any session and need no permission pipeline: the user typed them, and they only
//! write `<data dir>/credentials.toml`.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use fontaine_sdk::core::config;
use fontaine_sdk::core::credentials;
use fontaine_sdk::core::dirs::Dirs;
use fontaine_sdk::core::email_auth::{
    self, CLIENT_ID_KEY, CLIENT_SECRET_KEY, GmailEndpoints, LoginError, LoginRequest,
};
use fontaine_sdk::tools::error_chain::chain;

use crate::cli::{Cli, EmailAction, EmailArgs};
use crate::{EXIT_CONFIG, Host, resolve_dirs};

/// Why a command did not succeed; the variant picks the exit code.
enum Failure {
    /// A usage or configuration error: exit 2.
    Usage(String),
    /// Nothing was stored, or the command could not complete: exit 1.
    Failed(String),
}

impl Failure {
    fn usage(message: impl Into<String>) -> Failure {
        Failure::Usage(message.into())
    }

    fn failed(message: impl Into<String>) -> Failure {
        Failure::Failed(message.into())
    }
}

impl From<LoginError> for Failure {
    fn from(error: LoginError) -> Failure {
        Failure::Failed(chain(&error))
    }
}

pub fn run(cli: &Cli, args: &EmailArgs, host: &Host) -> ExitCode {
    let result = match resolve_dirs(host) {
        Ok(dirs) => match &args.action {
            EmailAction::Login(login) => login_command(cli, host, &dirs, login),
            EmailAction::Password => password(&dirs),
            EmailAction::Logout => logout(&dirs),
        },
        Err(e) => Err(Failure::usage(e.to_string())),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(message)) => {
            eprintln!("fontaine: {message}");
            ExitCode::from(EXIT_CONFIG)
        }
        Err(Failure::Failed(message)) => {
            eprintln!("fontaine: {message}");
            ExitCode::from(1)
        }
    }
}

/// The settings, loaded without resolving `[email]`'s credential: these commands run while the
/// very credential they write is missing or being replaced.
fn load_config(cli: &Cli, host: &Host, dirs: &Dirs) -> Result<config::Config, Failure> {
    let config = config::load(&crate::load_params_with(cli, host, dirs, false))
        .map_err(|e| Failure::usage(chain(&e)))?;
    for warning in &config.warnings {
        eprintln!("fontaine: warning: {warning}");
    }
    Ok(config)
}

fn login_command(
    cli: &Cli,
    host: &Host,
    dirs: &Dirs,
    _login: &crate::cli::EmailLoginArgs,
) -> Result<(), Failure> {
    let config = load_config(cli, host, dirs)?;
    let stored =
        credentials::Credentials::load(&dirs.data).map_err(|e| Failure::usage(chain(&e)))?;
    let existing = stored.email_oauth();
    let mut client_id = existing
        .as_ref()
        .and_then(|t| t.extra.get(CLIENT_ID_KEY).cloned())
        .filter(|id| !id.is_empty());
    let mut client_secret = existing
        .as_ref()
        .and_then(|t| t.extra.get(CLIENT_SECRET_KEY).cloned())
        .filter(|secret| !secret.is_empty());
    if client_id.is_none() || client_secret.is_none() {
        if !std::io::stdin().is_terminal() {
            return Err(Failure::usage(
                "the Google OAuth client id and secret must be typed, and stdin is not a terminal: run `fontaine email login gmail` in a terminal",
            ));
        }
        if client_id.is_none() {
            client_id = Some(read_line("Google OAuth client id: ").map_err(|e| {
                Failure::failed(format!("cannot read the client id: {}", chain(&e)))
            })?);
        }
        if client_secret.is_none() {
            let Some(secret) = read_hidden("Google OAuth client secret: ").map_err(|e| {
                Failure::failed(format!("cannot read the client secret: {}", chain(&e)))
            })?
            else {
                return Err(Failure::failed("nothing was stored"));
            };
            client_secret = Some(secret);
        }
    }
    let client_id = client_id.unwrap_or_default();
    let client_secret = client_secret.unwrap_or_default();
    if client_id.trim().is_empty() || client_secret.trim().is_empty() {
        return Err(Failure::usage(
            "the Google OAuth client id and secret must not be empty",
        ));
    }
    let network = config
        .loaded_network(None)
        .map_err(|e| Failure::usage(chain(&e)))?;
    println!("Sign in to Gmail to let Fontaine send mail from this account.");
    println!("Fontaine does not open a browser: open the URL below yourself.");
    let endpoints = GmailEndpoints::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::failed(format!("cannot start the async runtime: {}", chain(&e))))?;
    let announce = |url: &str| println!("{url}");
    runtime
        .block_on(email_auth::run_loopback_login(LoginRequest {
            client_id: client_id.trim(),
            client_secret: client_secret.trim(),
            data_dir: &dirs.data,
            network: &network,
            endpoints: &endpoints,
            announce: &announce,
        }))
        .map_err(Failure::from)?;
    println!(
        "Signed in; the tokens are stored in {}",
        credentials::credentials_path(&dirs.data).display()
    );
    println!("Run `fontaine email logout` to delete them.");
    Ok(())
}

fn password(dirs: &Dirs) -> Result<(), Failure> {
    if !std::io::stdin().is_terminal() {
        return Err(Failure::usage(
            "the SMTP password must be typed at a terminal: run `fontaine email password` in one",
        ));
    }
    let Some(password) = read_hidden("SMTP password: ")
        .map_err(|e| Failure::failed(format!("cannot read the password: {}", chain(&e))))?
    else {
        return Err(Failure::failed("nothing was stored"));
    };
    credentials::store_email_password(&dirs.data, &password)
        .map_err(|e| Failure::usage(chain(&e)))?;
    println!(
        "Stored the SMTP password in {}",
        credentials::credentials_path(&dirs.data).display()
    );
    Ok(())
}

fn logout(dirs: &Dirs) -> Result<(), Failure> {
    match credentials::remove_email(&dirs.data) {
        Ok(true) => {
            println!("Deleted the stored email credential.");
            Ok(())
        }
        Ok(false) => Err(Failure::failed("no email credential is stored")),
        Err(e) => Err(Failure::failed(chain(&e))),
    }
}

/// One line typed at the terminal, echoed.
fn read_line(prompt: &str) -> std::io::Result<String> {
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

/// A line typed at the terminal with no echo: raw mode, so the characters never reach the screen,
/// restored on every exit path, including a read error or a dropped guard. `None` when Esc or
/// Ctrl+C cancelled the prompt.
fn read_hidden(prompt: &str) -> std::io::Result<Option<String>> {
    use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = disable_raw_mode();
        }
    }

    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let typed = {
        enable_raw_mode()?;
        let _restore = Restore;
        read_hidden_keys()?
    };
    // Printed after raw mode is off, so the restored newline returns the cursor to column 0.
    eprintln!();
    Ok(typed)
}

/// The key loop of `read_hidden`; `None` when Esc or Ctrl+C cancelled the prompt.
fn read_hidden_keys() -> std::io::Result<Option<String>> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};

    let mut chars: Vec<char> = Vec::new();
    loop {
        let Event::Key(key) = crossterm::event::read()? else {
            continue;
        };
        // Windows reports a release for every key; only presses type.
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(None);
        }
        match key.code {
            KeyCode::Enter => return Ok(Some(chars.into_iter().collect())),
            KeyCode::Backspace => {
                chars.pop();
            }
            KeyCode::Esc => return Ok(None),
            KeyCode::Char(_) => {
                if let Some(c) = fontaine_tui::input::typed_char(&key) {
                    chars.push(c);
                }
            }
            _ => {}
        }
    }
}
