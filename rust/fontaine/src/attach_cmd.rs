//! `fontaine attach` and `fontaine remote`: the terminal side of remote control, and the offline
//! management of the host's project bindings. Neither reads project config, starts a session or
//! loads provider credentials: a ticket is everything.

use std::io::Read;
use std::process::ExitCode;
use std::sync::Arc;

use serde::Deserialize;

use fontaine_remote::{
    AttachError, AttachOptions, Reason, RelayMode, SelectorError, Target, Ticket,
};
use fontaine_sdk::core::RuntimeError;
use fontaine_sdk::core::config::{RemoteRelay, RemoteSection};
use fontaine_sdk::tools::error_chain::chain;
use fontaine_tui::remote::{AttachEnd, AttachParams, FileStore, run_attached};

use crate::cli::{AttachArgs, RemoteAction, RemoteArgs};
use crate::{Host, resolve_dirs, usage};

/// The environment variable that holds the ticket for a caller that would rather not put it on
/// the command line.
pub const TICKET_VAR: &str = "FONTAINE_TICKET";

const EXIT_AUTH: u8 = 2;
const EXIT_REFUSED: u8 = 3;
const EXIT_UNREACHABLE: u8 = 4;
const EXIT_PROTOCOL: u8 = 5;

/// Which exit code a refusal earns: the ticket, the pairing or the device's standing; a full or
/// too small queue; no way to reach the session; or a protocol mismatch.
pub fn reason_code(reason: Reason) -> u8 {
    match reason {
        Reason::BadTicket
        | Reason::ControllerNeedsRelay
        | Reason::Expired
        | Reason::Reused
        | Reason::Locked
        | Reason::NotPaired
        | Reason::PairingDeclined
        | Reason::PairingTimeout
        | Reason::Revoked => EXIT_AUTH,
        Reason::InboxFull | Reason::TooLarge => EXIT_REFUSED,
        Reason::Closed | Reason::Superseded => EXIT_UNREACHABLE,
        Reason::UnsupportedVersion | Reason::Malformed => EXIT_PROTOCOL,
    }
}

pub fn exit_code(error: &AttachError) -> u8 {
    match error {
        AttachError::Rejected(reason) => reason_code(*reason),
        AttachError::Closed
        | AttachError::Timeout
        | AttachError::Connect(_)
        | AttachError::Store(_) => EXIT_UNREACHABLE,
        AttachError::Protocol { .. } | AttachError::HostTooOld => EXIT_PROTOCOL,
    }
}

fn read_stdin() -> std::io::Result<String> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    Ok(text)
}

/// The text of the one message, when the run is a one-shot.
fn message_text(args: &AttachArgs) -> Result<Option<String>, String> {
    let Some(message) = &args.message else {
        return Ok(None);
    };
    if args.ticket_stdin && message == "-" {
        return Err("--ticket-stdin and `--message -` both read stdin; use one".to_string());
    }
    let text = if message == "-" {
        read_stdin().map_err(|e| format!("cannot read the message from stdin: {}", chain(&e)))?
    } else {
        message.clone()
    };
    let text = text.trim_end().to_string();
    if text.trim().is_empty() {
        return Err("the message is empty".to_string());
    }
    Ok(Some(text))
}

/// The ticket the invocation names, from the command line, stdin or the environment.
fn target_of(args: &AttachArgs, host: &Host) -> Result<Target, (String, u8)> {
    let usage_error = |message: String| (message, crate::EXIT_CONFIG);
    let text = match (&args.target, args.ticket_stdin) {
        (Some(_), true) => {
            return Err(usage_error(
                "pass a ticket, or use --ticket-stdin, not both".to_string(),
            ));
        }
        (Some(text), false) => text.clone(),
        (None, true) => read_stdin().map_err(|e| {
            usage_error(format!("cannot read the ticket from stdin: {}", chain(&e)))
        })?,
        (None, false) => (host.env)(TICKET_VAR)
            .and_then(|value| value.into_string().ok())
            .ok_or_else(|| {
                usage_error(format!(
                    "no ticket: pass one, or use --ticket-stdin or {TICKET_VAR}"
                ))
            })?,
    };
    let trimmed = text.trim();
    if Ticket::has_ticket_prefix(trimmed) {
        return match Ticket::parse(trimmed) {
            Ok(ticket) => Ok(Target::Ticket(Box::new(ticket))),
            Err(e) => Err((chain(&e), EXIT_AUTH)),
        };
    }
    // A bare ticket body: only a body that decodes to a ticket counts.
    match Ticket::parse(trimmed) {
        Ok(ticket) => Ok(Target::Ticket(Box::new(ticket))),
        Err(e) => Err((
            format!(
                "`{trimmed}` is not a ticket ({}); attach with the ticket a session showed",
                chain(&e)
            ),
            EXIT_AUTH,
        )),
    }
}

/// The relay mode from the user-scope config only: project scope can never reach this. A missing
/// file means the default; a file that cannot be read or parsed is an error rather than a silent
/// default, since the setting may be the one that keeps traffic off the relay.
fn user_relay(dirs: &fontaine_sdk::core::dirs::Dirs) -> Result<RelayMode, RuntimeError> {
    let path = dirs.config.join(fontaine_sdk::core::config::USER_FILE);
    let text = match fontaine_sdk::core::file_lock::read_shared(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(RelayMode::Default),
        Err(e) => {
            return Err(RuntimeError::caused(
                format!("cannot read {}", path.display()),
                e,
            ));
        }
    };
    // Only `[remote]` is read, so a problem elsewhere in the file never blocks an attach.
    let user: UserRemote = toml::from_str(&text)
        .map_err(|e| RuntimeError::caused(format!("cannot parse {}", path.display()), e))?;
    Ok(user
        .remote
        .and_then(|remote| remote.relay)
        .map_or(RelayMode::Default, relay_mode))
}

#[derive(Deserialize, Default)]
struct UserRemote {
    remote: Option<RemoteSection>,
}

fn relay_mode(relay: RemoteRelay) -> RelayMode {
    match relay {
        RemoteRelay::Default => RelayMode::Default,
        RemoteRelay::Disabled => RelayMode::Disabled,
    }
}

fn device_label(args: &AttachArgs, host: &Host) -> String {
    if let Some(name) = &args.name {
        return name.clone();
    }
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|var| (host.env)(var).and_then(|v| v.into_string().ok()))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "device".to_string())
}

/// Why an attach cannot start on this terminal setup, if it cannot. An interactive attach reads its
/// keys from stdin, which `--ticket-stdin` has already consumed.
fn terminal_refusal(
    one_shot: bool,
    ticket_stdin: bool,
    stdin_tty: bool,
    stdout_tty: bool,
) -> Option<&'static str> {
    if one_shot {
        return None;
    }
    if ticket_stdin {
        return Some(
            "--ticket-stdin reads stdin, which an interactive attach needs for keys; use it with `--message`, or pass the ticket in FONTAINE_TICKET",
        );
    }
    (!(stdin_tty && stdout_tty))
        .then_some("attaching needs a terminal; use `--message` for a one-shot send")
}

pub fn run(args: &AttachArgs, host: &Host) -> ExitCode {
    let message = match message_text(args) {
        Ok(message) => message,
        Err(why) => return usage(why),
    };
    let dirs = match resolve_dirs(host) {
        Ok(dirs) => dirs,
        Err(e) => {
            eprintln!("fontaine: {e}");
            return ExitCode::from(crate::EXIT_CONFIG);
        }
    };
    if let Some(why) = terminal_refusal(
        message.is_some(),
        args.ticket_stdin,
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
        std::io::IsTerminal::is_terminal(&std::io::stdout()),
    ) {
        return usage(why);
    }
    let store = Arc::new(FileStore::new(&dirs.data));
    let target = match target_of(args, host) {
        Ok(target) => target,
        Err((message, code)) => {
            eprintln!("fontaine: {message}");
            return ExitCode::from(code);
        }
    };
    let user_relay = match user_relay(&dirs) {
        Ok(relay) => relay,
        Err(why) => {
            eprintln!("fontaine: {}", chain(&why));
            return ExitCode::from(crate::EXIT_CONFIG);
        }
    };
    if let (Target::Ticket(ticket), RelayMode::Disabled) = (&target, &user_relay)
        && ticket.node.addrs.is_empty()
    {
        eprintln!(
            "fontaine: this ticket carries no addresses, so the host is found by address lookup; \
             set `[remote] relay = \"default\"` to use it"
        );
        return ExitCode::from(crate::EXIT_CONFIG);
    }
    // A ticket from a default-relay host carries only its id and is resolved by lookup; other
    // tickets carry addresses.
    let relay = match user_relay {
        RelayMode::Disabled => Some(RelayMode::Disabled),
        _ => None,
    };
    let options = AttachOptions {
        relay,
        ..AttachOptions::new(device_label(args, host))
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("fontaine: cannot start the async runtime: {}", chain(&e));
            return ExitCode::from(1);
        }
    };
    match message {
        Some(text) => {
            match runtime.block_on(fontaine_remote::send_message(target, &text, options, store)) {
                Ok(accepted) => {
                    println!("accepted {}", accepted.message_id);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("fontaine: {}", chain(&e));
                    ExitCode::from(exit_code(&e))
                }
            }
        }
        None => {
            let params = AttachParams {
                target,
                options,
                store,
                linear: false,
            };
            match runtime.block_on(run_attached(params)) {
                Ok(AttachEnd::Detached) => ExitCode::SUCCESS,
                Ok(AttachEnd::HostClosed) => {
                    eprintln!("fontaine: the session turned remote control off or ended");
                    ExitCode::SUCCESS
                }
                Ok(AttachEnd::Failed(e)) => {
                    eprintln!("fontaine: {}", chain(&e));
                    ExitCode::from(exit_code(&e))
                }
                Err(message) => {
                    eprintln!("fontaine: {message}");
                    ExitCode::from(1)
                }
            }
        }
    }
}

/// `fontaine remote devices|revoke`: reads and writes the project bindings directly. A running
/// session in the project re-reads the file on every keepalive and closes a removed binding.
pub fn run_remote(args: &RemoteArgs, host: &Host) -> ExitCode {
    let dirs = match resolve_dirs(host) {
        Ok(dirs) => dirs,
        Err(e) => {
            eprintln!("fontaine: {e}");
            return ExitCode::from(crate::EXIT_CONFIG);
        }
    };
    let store = FileStore::new(&dirs.data);
    match &args.action {
        RemoteAction::Devices => match store.bindings() {
            Ok(list) if list.bindings.is_empty() => {
                println!("no project is bound");
                ExitCode::SUCCESS
            }
            Ok(list) => {
                for binding in &list.bindings {
                    println!(
                        "{}\t{}\t{}\t{}\tbound {}",
                        binding.project,
                        binding.controller_label,
                        binding.controller,
                        binding.id.short(),
                        binding.created_at
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("fontaine: cannot read the project bindings: {}", chain(&e));
                ExitCode::from(1)
            }
        },
        RemoteAction::Revoke { selector } => {
            let mut outcome = None;
            if let Err(e) = store.update_bindings(&mut |list| outcome = Some(list.remove(selector)))
            {
                eprintln!(
                    "fontaine: cannot update the project bindings: {}",
                    chain(&e)
                );
                return ExitCode::from(1);
            }
            match outcome {
                Some(Ok(removed)) => {
                    for binding in removed {
                        println!(
                            "revoked {} ({}) for {}",
                            binding.controller_label, binding.controller, binding.project
                        );
                    }
                    ExitCode::SUCCESS
                }
                Some(Err(SelectorError::Ambiguous(n))) => {
                    eprintln!(
                        "fontaine: cannot revoke `{selector}`: {n} controllers match; use more of the node id"
                    );
                    ExitCode::from(1)
                }
                Some(Err(e)) => {
                    eprintln!("fontaine: cannot revoke `{selector}`: {}", chain(&e));
                    ExitCode::from(1)
                }
                None => ExitCode::from(1),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_has_the_documented_exit_code() {
        let code = |reason| exit_code(&AttachError::Rejected(reason));
        for reason in [
            Reason::BadTicket,
            Reason::Expired,
            Reason::Reused,
            Reason::Locked,
            Reason::NotPaired,
            Reason::PairingDeclined,
            Reason::PairingTimeout,
            Reason::Revoked,
        ] {
            assert_eq!(code(reason), 2, "{reason:?}");
        }
        for reason in [Reason::InboxFull, Reason::TooLarge] {
            assert_eq!(code(reason), 3, "{reason:?}");
        }
        for reason in [Reason::Closed, Reason::Superseded] {
            assert_eq!(code(reason), 4, "{reason:?}");
        }
        for reason in [Reason::UnsupportedVersion, Reason::Malformed] {
            assert_eq!(code(reason), 5, "{reason:?}");
        }
        assert_eq!(exit_code(&AttachError::Timeout), 4);
        assert_eq!(exit_code(&AttachError::Closed), 4);
        assert_eq!(exit_code(&AttachError::Connect("x".into())), 4);
        assert_eq!(exit_code(&AttachError::protocol("x")), 5);
    }

    fn host(env: Option<&'static str>) -> Host {
        Host {
            cwd: std::path::PathBuf::new(),
            env: Arc::new(move |name| {
                (name == TICKET_VAR)
                    .then(|| env.map(std::ffi::OsString::from))
                    .flatten()
            }),
            default_config_dir: None,
            default_data_dir: None,
            env_names: Box::new(Vec::new),
        }
    }

    fn args(target: Option<&str>, ticket_stdin: bool, message: Option<&str>) -> AttachArgs {
        AttachArgs {
            target: target.map(str::to_string),
            ticket_stdin,
            message: message.map(str::to_string),
            name: None,
        }
    }

    #[test]
    fn a_ticket_on_stdin_with_a_message_of_dash_is_a_usage_error() {
        let error = message_text(&args(None, true, Some("-"))).unwrap_err();
        assert!(error.contains("both read stdin"), "{error}");
    }

    #[test]
    fn an_interactive_attach_needs_a_terminal_and_stdin_for_keys() {
        assert_eq!(terminal_refusal(true, true, false, false), None);
        assert_eq!(terminal_refusal(false, false, true, true), None);
        assert!(
            terminal_refusal(false, false, false, true)
                .unwrap()
                .contains("needs a terminal")
        );
        assert!(
            terminal_refusal(false, true, true, true)
                .unwrap()
                .contains("FONTAINE_TICKET")
        );
    }

    #[test]
    fn an_empty_message_is_refused() {
        assert!(message_text(&args(None, false, Some("  "))).is_err());
        assert_eq!(message_text(&args(None, false, None)), Ok(None));
        assert_eq!(
            message_text(&args(None, false, Some("hello\n"))),
            Ok(Some("hello".to_string()))
        );
    }

    #[test]
    fn the_target_is_a_ticket_or_the_environment() {
        let key = fontaine_remote::SecretKey::from_bytes(&[3; 32]).public();
        let ticket = Ticket::new(fontaine_remote::EndpointAddr::new(key), [1; 32], 5).encode();
        assert!(matches!(
            target_of(&args(Some(&ticket), false, None), &host(None)),
            Ok(Target::Ticket(_))
        ));
        let full = Ticket::new(fontaine_remote::EndpointAddr::new(key), [1; 32], 5);
        for text in [
            full.link(),
            full.qr_payload(),
            full.link()
                .to_uppercase()
                .replacen("FONTAINE://PAIR/", "Fontaine://Pair/", 1),
            full.link()[fontaine_remote::LINK_PREFIX.len()..].to_string(),
        ] {
            assert!(
                matches!(
                    target_of(&args(Some(&text), false, None), &host(None)),
                    Ok(Target::Ticket(_))
                ),
                "{text}"
            );
        }
        assert!(matches!(
            target_of(
                &args(None, false, None),
                &host(Some(Box::leak(ticket.clone().into_boxed_str())))
            ),
            Ok(Target::Ticket(_))
        ));
        let (message, _) = target_of(&args(None, false, None), &host(None))
            .err()
            .unwrap();
        assert!(message.contains("no ticket"), "{message}");
        // An old `fontaine send` ticket fails at parse time with the ticket error.
        let (message, code) = target_of(&args(Some("fontaine-send1abc"), false, None), &host(None))
            .err()
            .unwrap();
        assert!(message.contains("removed `fontaine send`"), "{message}");
        assert_eq!(code, 2);
    }

    #[test]
    fn a_host_label_is_no_longer_a_target() {
        let (message, code) = target_of(&args(Some("work"), false, None), &host(None))
            .err()
            .unwrap();
        assert!(message.contains("is not a ticket"), "{message}");
        assert_eq!(code, 2);
    }

    #[test]
    fn an_unreadable_or_malformed_user_config_is_an_error_not_the_default() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = fontaine_sdk::core::dirs::Dirs {
            config: tmp.path().to_path_buf(),
            data: tmp.path().to_path_buf(),
        };
        assert!(matches!(user_relay(&dirs), Ok(RelayMode::Default)));
        let file = tmp.path().join(fontaine_sdk::core::config::USER_FILE);
        std::fs::write(&file, "[remote]\nrelay = \"disabled\"\n").unwrap();
        assert!(matches!(user_relay(&dirs), Ok(RelayMode::Disabled)));
        std::fs::write(&file, "[remote\nrelay =").unwrap();
        let why = chain(&user_relay(&dirs).unwrap_err());
        assert!(why.contains("cannot parse"), "{why}");
    }

    #[test]
    fn only_default_and_disabled_are_relay_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = fontaine_sdk::core::dirs::Dirs {
            config: tmp.path().to_path_buf(),
            data: tmp.path().to_path_buf(),
        };
        let file = tmp.path().join(fontaine_sdk::core::config::USER_FILE);
        let relay = |text: &str| {
            std::fs::write(&file, text).unwrap();
            user_relay(&dirs)
        };
        assert!(matches!(
            relay("[remote]\nrelay = \"default\"\n"),
            Ok(RelayMode::Default)
        ));
        assert!(matches!(relay("[remote]\n"), Ok(RelayMode::Default)));
        assert!(matches!(
            relay("[remote]\nrelay = \"disabled\"\n"),
            Ok(RelayMode::Disabled)
        ));
        for bad in [
            "[remote]\nrelay = \"disable\"\n",
            "[remote]\nrelay = false\n",
            "[remote]\nrelay = 3\n",
            "[remote]\nrelays = \"disabled\"\n",
        ] {
            assert!(relay(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unrelated_user_config_is_ignored_by_attach() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = fontaine_sdk::core::dirs::Dirs {
            config: tmp.path().to_path_buf(),
            data: tmp.path().to_path_buf(),
        };
        let file = tmp.path().join(fontaine_sdk::core::config::USER_FILE);
        std::fs::write(
            &file,
            "unknown_key = 1\n[other]\nx = true\n[remote]\nrelay = \"disabled\"\n",
        )
        .unwrap();
        assert!(matches!(user_relay(&dirs), Ok(RelayMode::Disabled)));
    }
}
