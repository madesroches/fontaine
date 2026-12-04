//! The confirmation before `/guardian-disable`: the guardian and the deterministic floor both
//! come off for the rest of the session, so Fontaine asks rather than toggling on one key.

use crate::confirm_prompt::{Block, ConfirmPrompt};

/// `Some(true)` from the prompt turns the guardian off, `Some(false)` leaves it on.
pub fn new() -> ConfirmPrompt {
    ConfirmPrompt::new(
        "Turn the guardian off for this session?".into(),
        vec![Block::Text(
            "Every tool call will run without the guardian, the permission rules and the protected paths until you type /guardian-enable. This is a development escape hatch.".into(),
        )],
        "y turns it off · n leaves it on",
    )
}

/// What a controller pairing binds, which the dialog names.
pub enum PairScope {
    Session,
    /// The project's folder name.
    Project(String),
}

/// The confirmation of a device pairing. Only the host terminal can answer it: a device cannot
/// confirm its own pairing. `scope` is set when the device asks to be a controller.
pub fn pairing(node: &str, label: &str, scope: Option<PairScope>) -> ConfirmPrompt {
    let (what, effect) = match &scope {
        None => (
            format!("A device presented a valid ticket and calls itself \"{label}\"."),
            "Once paired it can stay attached to this session until remote control ends or you revoke it with /remote revoke. It can send messages and answer approvals once, for the session, or deny; it cannot turn the guardian off or change settings.",
        ),
        Some(PairScope::Session) => (
            format!(
                "A device presented a valid ticket and calls itself \"{label}\". Pair this device as the controller for this session."
            ),
            "This session will connect to it for as long as it runs. It can send messages and answer approvals once, for the session, or deny; it cannot turn the guardian off or change settings. /remote revoke removes it.",
        ),
        Some(PairScope::Project(project)) => (
            format!(
                "A device presented a valid ticket and calls itself \"{label}\". Pair this device as the controller for every session in {project}."
            ),
            "Every interactive session started in this project will turn remote control on by itself and connect to it, until /remote-control-project off or /remote revoke removes it. It can send messages and answer approvals once, for the session, or deny; it cannot turn the guardian off or change settings.",
        ),
    };
    ConfirmPrompt::new(
        "Pair this device?".into(),
        vec![
            Block::Text(what),
            Block::Bold(format!("device {node}")),
            Block::Text(effect.into()),
        ],
        "y pairs it · n declines",
    )
}

/// The confirmation before `/afk review` lets a stopped session run again. `summary` is the
/// report's headline, so the user has read what stopped it before answering.
pub fn afk_review(summary: String) -> ConfirmPrompt {
    ConfirmPrompt::new(
        "Let the stopped session continue?".into(),
        vec![
            Block::Text(summary),
            Block::Text(
                "Nothing is cleared except the stop: the denials, the temperature peak and the report stay. AFK mode stays off, and the denial breaker keeps its state. Read the report with /afk report first if you have not.".into(),
            ),
        ],
        "y lets it continue · n leaves it stopped",
    )
}
