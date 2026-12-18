//! Remote control as the terminal UI hosts it: argument parsing for `/remote`, the surface the
//! network tasks reach the session through, the event mirror devices render from, the stores
//! under the data directory, and the client that drives a host from another machine. The network
//! side lives in `fontaine-remote`, which knows nothing of the session.

use std::time::Duration;

use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::duration::parse_duration;

mod client_ui;
mod event;
mod store;
pub(crate) mod surface;

pub use client_ui::{AttachEnd, AttachParams, run_attached};
pub(crate) use event::{MirrorTracker, preview_to_wire, question_to_wire, summarize_agents};
pub(crate) use fontaine_remote::mirror::{AgentSummary, Dialog, SkillSummary};
pub use store::FileStore;
pub(crate) use surface::{DeviceInput, RemoteSurface};

/// The permission mode a settings name stands for.
pub(crate) fn mode_named(name: &str) -> Option<PermissionMode> {
    [
        PermissionMode::Manual,
        PermissionMode::AcceptEdits,
        PermissionMode::DontAsk,
        PermissionMode::Auto,
        PermissionMode::Afk,
    ]
    .into_iter()
    .find(|mode| mode.as_str() == name)
}

/// How long a ticket lives when `--ttl` is not given.
pub const DEFAULT_TTL: Duration = Duration::from_secs(10 * 60);

/// What `/remote`, `/remote-control-session` and `/remote-control-project` ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteCommand {
    /// Turn remote control on and show a ticket; a controller that pairs gets a session binding.
    Session(Duration),
    /// The same, with a binding for this project that every later session in it follows.
    Project(Duration),
    ProjectOff,
    Off,
    Status,
    Ticket(Duration),
    Devices,
    Revoke(String),
}

pub(crate) const USAGE: &str = "usage: /remote off | status | ticket [--ttl <duration>] | devices | revoke <label|id-prefix|node-prefix>; /remote-control-session and /remote-control-project [--ttl <duration>] turn it on, and /remote-control-project off removes the project's binding";

fn ttl_of(value: &str) -> Result<Duration, String> {
    let ttl = parse_duration(value)
        .ok_or_else(|| format!("`{value}` is not a duration (try 10m or 2h)"))?;
    if ttl.is_zero() || ttl > fontaine_remote::MAX_TTL {
        return Err("--ttl must be between 1s and 24h".to_string());
    }
    Ok(ttl)
}

fn ttl_argument(rest: &[&str]) -> Result<Duration, String> {
    match rest {
        [] => Ok(DEFAULT_TTL),
        ["--ttl", value] => ttl_of(value),
        [flag] if flag.starts_with("--ttl=") => ttl_of(&flag["--ttl=".len()..]),
        _ => Err(USAGE.to_string()),
    }
}

pub fn parse_remote_command(argument: &str) -> Result<RemoteCommand, String> {
    let mut words = argument.split_whitespace();
    let verb = words.next().unwrap_or("status");
    let rest: Vec<&str> = words.collect();
    match (verb, rest.as_slice()) {
        ("ticket", _) => Ok(RemoteCommand::Ticket(ttl_argument(&rest)?)),
        ("off", []) => Ok(RemoteCommand::Off),
        ("status", []) => Ok(RemoteCommand::Status),
        ("devices", []) => Ok(RemoteCommand::Devices),
        ("revoke", [selector]) => Ok(RemoteCommand::Revoke((*selector).to_string())),
        _ => Err(USAGE.to_string()),
    }
}

/// `/remote-control-session [--ttl <duration>]`.
pub fn parse_session_command(argument: &str) -> Result<RemoteCommand, String> {
    let rest: Vec<&str> = argument.split_whitespace().collect();
    Ok(RemoteCommand::Session(ttl_argument(&rest)?))
}

/// `/remote-control-project [--ttl <duration>] | off`.
pub fn parse_project_command(argument: &str) -> Result<RemoteCommand, String> {
    let rest: Vec<&str> = argument.split_whitespace().collect();
    if rest == ["off"] {
        return Ok(RemoteCommand::ProjectOff);
    }
    Ok(RemoteCommand::Project(ttl_argument(&rest)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_parse() {
        assert_eq!(
            parse_remote_command("ticket --ttl=30m"),
            Ok(RemoteCommand::Ticket(Duration::from_secs(1800)))
        );
        assert_eq!(
            parse_remote_command("ticket"),
            Ok(RemoteCommand::Ticket(DEFAULT_TTL))
        );
        assert_eq!(parse_remote_command("off"), Ok(RemoteCommand::Off));
        assert_eq!(parse_remote_command(""), Ok(RemoteCommand::Status));
        assert_eq!(parse_remote_command("status"), Ok(RemoteCommand::Status));
        assert_eq!(parse_remote_command("devices"), Ok(RemoteCommand::Devices));
        assert_eq!(
            parse_remote_command("revoke laptop"),
            Ok(RemoteCommand::Revoke("laptop".into()))
        );
        assert!(parse_remote_command("revoke").is_err());
        assert!(parse_remote_command("revoke a b").is_err());
        assert!(parse_remote_command("off --ttl 5m").is_err());
        assert!(parse_remote_command("ticket --ttl 0s").is_err());
        assert!(parse_remote_command("ticket --ttl 25h").is_err());
        assert!(parse_remote_command("maybe").is_err());
    }

    #[test]
    fn the_removed_verbs_are_refused_with_the_usage() {
        for removed in [
            "on",
            "on --ttl 5m",
            "control",
            "control --ttl 2h",
            "session",
            "project",
        ] {
            assert_eq!(
                parse_remote_command(removed),
                Err(USAGE.to_string()),
                "{removed}"
            );
        }
    }

    #[test]
    fn the_session_and_project_commands_take_a_lifetime_and_project_takes_off() {
        assert_eq!(
            parse_session_command(""),
            Ok(RemoteCommand::Session(DEFAULT_TTL))
        );
        assert_eq!(
            parse_session_command("--ttl 2h"),
            Ok(RemoteCommand::Session(Duration::from_secs(7200)))
        );
        assert!(parse_session_command("off").is_err());
        assert_eq!(
            parse_project_command(""),
            Ok(RemoteCommand::Project(DEFAULT_TTL))
        );
        assert_eq!(
            parse_project_command("--ttl=2h"),
            Ok(RemoteCommand::Project(Duration::from_secs(7200)))
        );
        assert_eq!(parse_project_command("off"), Ok(RemoteCommand::ProjectOff));
        assert!(parse_project_command("off now").is_err());
        assert!(parse_project_command("--ttl soon").is_err());
    }
}
