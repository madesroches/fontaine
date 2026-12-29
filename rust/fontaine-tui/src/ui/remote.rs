//! Remote control in the interface loop: the `/remote` command, the wake-up that starts the
//! endpoint or applies a device's answer, the pairing confirmation, the mirror of the loop's state
//! that devices render from, the idle drain of remote lines, and teardown. The terminal is the
//! only place remote control can be enabled; a headless run never reaches any of this.

use crate::dialogs::{Dialog, DialogKind};
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use fontaine_remote::{
    BindingId, BindingScope, Clock, ControllerState, DialError, HostBinding, Hub, HubLimits, Level,
    MemoryDeviceStore, RelayMode, RemoteServer, SelectorError, ServerConfig, StoredBinding,
    SystemClock, sanitize_label,
};
use fontaine_sdk::core::afk_report::AfkSource;
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::audit::Decision;
use fontaine_sdk::core::config::RemoteRelay;
use fontaine_sdk::core::gate::AfkRefusal;
use fontaine_sdk::core::ledger::{MessageOrigin, RemoteSender};
use fontaine_sdk::core::notice::{Kind, Severity};
use fontaine_sdk::core::steering::Retracted;
use fontaine_sdk::tools::error_chain::chain;

use crate::app::{DialogAnswer, RemoteIndicator};
use crate::remote::surface::{BindingContext, InputWaker, PairingRequest};
use crate::remote::{
    DeviceInput, FileStore, MirrorTracker, RemoteCommand, RemoteSurface, mode_named,
};
use crate::statusbar;
use crate::ticket_prompt::TicketPrompt;
use crate::ui::turn::{Submission, group};
use crate::{Action, App, Input, Ui};

pub(crate) struct Running {
    surface: Arc<RemoteSurface>,
    server: RemoteServer,
    mirror: MirrorTracker,
    /// The pairing the open confirmation dialog stands for.
    pairing: Option<PairingRequest>,
    interrupt: bool,
}

/// How the host terminal refers to a device: its paired label, or the short node id while remote
/// control is off or the device is unknown.
pub(crate) fn device_name(remote: &RemoteState, node: &str) -> String {
    match remote {
        RemoteState::Starting { surface, .. } => surface.device_name(node),
        RemoteState::Running(running) => running.surface.device_name(node),
        RemoteState::Off => fontaine_remote::short_node(node),
    }
}

/// What a start was asked for.
pub(crate) struct StartPlan {
    /// How long the ticket lives; `None` starts with no ticket, as the startup auto-enable does.
    ticket: Option<Duration>,
    /// What a controller that pairs on the ticket is bound as.
    scope: BindingScope,
    /// The project binding to dial from the start, with the project path it belongs to.
    binding: Option<(HostBinding, String)>,
}

impl StartPlan {
    /// A start that shows a ticket whose pairing makes a session binding, as `--remote` does.
    pub(crate) fn ticket(ttl: Duration) -> StartPlan {
        StartPlan {
            ticket: Some(ttl),
            scope: BindingScope::Session,
            binding: None,
        }
    }
}

pub(crate) enum RemoteState {
    Off,
    /// The endpoint is being started on a task; its result waits in the surface for the loop.
    Starting {
        surface: Arc<RemoteSurface>,
        plan: Box<StartPlan>,
    },
    Running(Box<Running>),
}

/// A device interrupt stored while idle or in a modal loop would cancel a later, unrelated turn.
fn stored_interrupt(stored: bool, turn_running: bool) -> bool {
    stored || turn_running
}

fn shut_down_in_background(server: RemoteServer) {
    tokio::spawn(async move { server.shutdown().await });
}

fn lifetime_text(ttl: Duration) -> String {
    let secs = ttl.as_secs();
    if secs.is_multiple_of(3600) {
        format!("{} hour(s)", secs / 3600)
    } else if secs.is_multiple_of(60) {
        format!("{} minute(s)", secs / 60)
    } else {
        format!("{secs} second(s)")
    }
}

const AFK_ON_NOTICE: &str = "AFK mode is on: approvals and questions are being answered unattended on the host, so nothing will ask this device";
const AFK_OFF_NOTICE: &str = "AFK mode is off: approvals and questions are asked again";

impl<R: FnMut(&mut App)> Ui<R> {
    /// `/remote` and its siblings. Enabling and minting a ticket are for the terminal only; a
    /// command that came in as a remote line is refused here as well as at the door.
    pub(crate) fn remote_command(
        &mut self,
        runtime: &AgentRuntime,
        command: &Result<RemoteCommand, String>,
    ) {
        if self.current_remote.is_some() {
            self.app
                .transcript
                .error("remote control can only be managed at the host terminal");
            return;
        }
        let command = match command {
            Ok(command) => command.clone(),
            Err(usage) => {
                self.app.transcript.error(usage.clone());
                return;
            }
        };
        match command {
            RemoteCommand::Status => self.show_remote_status(),
            RemoteCommand::Off => {
                if matches!(self.remote, RemoteState::Off) {
                    self.app.transcript.notice("remote control is not enabled");
                } else {
                    self.remote_teardown(runtime);
                    self.app.transcript.notice("remote control off");
                }
            }
            RemoteCommand::Session(ttl) => {
                self.enable_with_ticket(runtime, ttl, BindingScope::Session)
            }
            RemoteCommand::Project(ttl) => {
                if self.project_path().is_none() {
                    self.app
                        .transcript
                        .error("this project's path cannot be resolved, so it cannot be bound");
                    return;
                }
                self.enable_with_ticket(runtime, ttl, BindingScope::Project);
            }
            RemoteCommand::ProjectOff => self.project_off(runtime),
            RemoteCommand::Ticket(ttl) => {
                self.set_pending_scope(BindingScope::Session);
                self.mint_remote_ticket(runtime, ttl);
            }
            RemoteCommand::Devices => self.list_devices(),
            RemoteCommand::Revoke(selector) => self.revoke_device(runtime, &selector),
        }
    }

    /// The canonical path a project binding is keyed by.
    fn project_path(&self) -> Option<String> {
        std::fs::canonicalize(&self.app.primary_root)
            .ok()
            .map(|path| path.display().to_string())
    }

    fn files(&self) -> FileStore {
        FileStore::new(&self.data_dir)
    }

    fn set_pending_scope(&self, scope: BindingScope) {
        match &self.remote {
            RemoteState::Running(running) => running.surface.set_pending_scope(scope),
            RemoteState::Starting { surface, .. } => surface.set_pending_scope(scope),
            RemoteState::Off => {}
        }
    }

    /// `/remote-control-session` and `/remote-control-project`: turn on if off, then show a ticket
    /// whose pairing makes a binding of `scope`.
    fn enable_with_ticket(&mut self, runtime: &AgentRuntime, ttl: Duration, scope: BindingScope) {
        match self.remote {
            RemoteState::Off => self.start_remote(
                runtime,
                StartPlan {
                    ticket: Some(ttl),
                    scope,
                    binding: None,
                },
            ),
            _ => {
                self.set_pending_scope(scope);
                self.mint_remote_ticket(runtime, ttl);
            }
        }
    }

    /// `/remote-control-project off`: removes this project's binding and stops its dialer.
    fn project_off(&mut self, runtime: &AgentRuntime) {
        let Some(project) = self.project_path() else {
            self.app
                .transcript
                .error("this project's path cannot be resolved");
            return;
        };
        let mut removed = None;
        if let Err(e) = self.files().update_bindings(&mut |list| {
            removed = list.for_project(&project).cloned();
            list.bindings.retain(|b| b.project != project);
        }) {
            self.app
                .transcript
                .error(format!("could not update the bindings: {}", chain(&e)));
            return;
        }
        let Some(removed) = removed else {
            self.app.transcript.notice("this project has no binding");
            return;
        };
        self.stop_binding(runtime, &removed.id, &removed.controller_label);
        self.app.transcript.notice(format!(
            "removed this project's binding to {}",
            sanitize_label(&removed.controller_label)
        ));
        self.close_if_unused(runtime);
    }

    /// Stops a binding's dialer in this session, if it has one, and records its removal.
    fn stop_binding(&mut self, runtime: &AgentRuntime, id: &BindingId, label: &str) {
        if let RemoteState::Running(running) = &self.remote {
            running.server.stop_dialer(id);
            running.surface.drop_bound(id);
        }
        runtime.state.record_remote_event(
            "binding_removed",
            &format!("binding {id} (\"{label}\") was removed"),
            Decision::Allow,
        );
    }

    /// Remote control stays on only while something uses it: a binding, an attached terminal or a
    /// live ticket.
    fn close_if_unused(&mut self, runtime: &AgentRuntime) {
        let unused = match &self.remote {
            RemoteState::Running(running) => {
                // A binding's controller lingers in the hub after its dialer stops.
                running.surface.bound().is_empty()
                    && terminal_count(running) == 0
                    && !running.server.has_live_ticket()
            }
            _ => false,
        };
        if unused {
            self.remote_teardown(runtime);
            self.app.transcript.notice("remote control off");
        }
    }

    /// The status-bar words of each bound binding, with whether it is broken. A waiting binding
    /// says nothing, since a label appears only when its binding can answer.
    fn binding_text(&self, running: &Running) -> Vec<(String, bool)> {
        let states = running.server.dialers();
        running
            .surface
            .bound()
            .into_iter()
            .filter_map(|b| {
                let label = running.surface.device_name(&b.node);
                let state = states.iter().find(|(id, _)| *id == b.id).map(|(_, s)| *s);
                binding_word(&label, state, b.inert, b.replaced)
            })
            .collect()
    }

    fn show_remote_status(&mut self) {
        let text = match &self.remote {
            RemoteState::Off => {
                "remote control is off; /remote-control-session or /remote-control-project enables it"
                    .to_string()
            }
            RemoteState::Starting { .. } => "remote control is starting".to_string(),
            RemoteState::Running(running) => {
                let terminals = terminal_count(running);
                let ticket = if running.server.has_live_ticket() {
                    "a ticket is live"
                } else {
                    "no live ticket: /remote ticket mints one"
                };
                let states = running.server.dialers();
                let mut lines = vec![format!(
                    "remote control is on; {terminals} terminal device(s) attached; {ticket}"
                )];
                for b in running.surface.bound() {
                    let state = match states.iter().find(|(id, _)| *id == b.id).map(|(_, s)| *s) {
                        _ if b.replaced => "replaced by a newer pairing (restart to use it)",
                        Some(ControllerState::Connected) => "connected",
                        Some(ControllerState::Inert) => "unbound",
                        _ if b.inert => "unbound",
                        _ => "waiting",
                    };
                    lines.push(format!(
                        "{} binding {} · {} · {state}",
                        match b.scope {
                            BindingScope::Project => "project",
                            BindingScope::Session => "session",
                        },
                        b.id.short(),
                        running.surface.device_name(&b.node),
                    ));
                }
                lines.join("\n")
            }
        };
        self.app.transcript.notice(text);
    }

    fn list_devices(&mut self) {
        let mut rows: Vec<String> = Vec::new();
        if let RemoteState::Running(running) = &self.remote {
            let attached: Vec<String> = running
                .surface
                .hub()
                .devices()
                .into_iter()
                .map(|(node, _)| node)
                .collect();
            let states = running.server.dialers();
            for b in running.surface.bound() {
                let state = match states.iter().find(|(id, _)| *id == b.id).map(|(_, s)| *s) {
                    Some(ControllerState::Connected) => " · connected",
                    _ => "",
                };
                rows.push(format!(
                    "{} binding {} · {} · {}{state}",
                    match b.scope {
                        BindingScope::Project => "project",
                        BindingScope::Session => "session",
                    },
                    b.id.short(),
                    sanitize_label(&b.label),
                    fontaine_remote::short_node(&b.node),
                ));
            }
            match running.surface.devices().devices() {
                Err(e) => self.app.transcript.error(format!(
                    "could not read the attached devices: {}",
                    chain(&e)
                )),
                Ok(list) => {
                    for device in &list.devices {
                        rows.push(format!(
                            "terminal {} · {} · paired {} · last seen {}{}",
                            sanitize_label(&device.label),
                            fontaine_remote::short_node(&device.node),
                            when(device.paired_at),
                            when(device.last_seen),
                            if attached.contains(&device.node) {
                                " · attached"
                            } else {
                                ""
                            }
                        ));
                    }
                }
            }
        }
        match self.files().bindings() {
            Err(e) => self.app.transcript.error(format!(
                "could not read the project bindings: {}",
                chain(&e)
            )),
            Ok(list) => {
                for b in &list.bindings {
                    rows.push(format!(
                        "project {} · {} · {}",
                        b.project,
                        sanitize_label(&b.controller_label),
                        b.id.short()
                    ));
                }
            }
        }
        if rows.is_empty() {
            self.app
                .transcript
                .notice("no bindings or devices are known");
        } else {
            self.app
                .transcript
                .notice(format!("bindings and devices:\n{}", rows.join("\n")));
        }
    }

    /// `/remote revoke <label|id-prefix|node-prefix>`: an id prefix removes one binding; a label
    /// or node prefix names a controller, whose project bindings go from every project and whose
    /// session binding here is dropped. A matching attached terminal leaves the paired set.
    fn revoke_device(&mut self, runtime: &AgentRuntime, selector: &str) {
        let session_matches: Vec<_> = match &self.remote {
            RemoteState::Running(running) => running
                .surface
                .bound()
                .into_iter()
                .filter(|b| {
                    b.id.to_hex().starts_with(selector) && selector.len() >= 4
                        || b.node == selector
                        || (selector.len() >= 4 && b.node.starts_with(selector))
                        || b.label == selector
                })
                .collect(),
            _ => Vec::new(),
        };
        let session_nodes: std::collections::BTreeSet<String> =
            session_matches.iter().map(|b| b.node.clone()).collect();
        // The session's own bindings alone can name several controllers; the file update may
        // not even run (or fail), so this cannot wait for its outcome.
        let mut outcome =
            (session_nodes.len() > 1).then_some(Err(SelectorError::Ambiguous(session_nodes.len())));
        if outcome.is_none()
            && let Err(e) = self.files().update_bindings(&mut |list| {
                // A label shared by two controllers, one in the file and one in this session,
                // must not revoke both: decide before anything is removed.
                let mut nodes = session_nodes.clone();
                match list.clone().remove(selector) {
                    Ok(would_remove) => {
                        nodes.extend(would_remove.iter().map(|b| b.controller.to_string()));
                        if nodes.len() > 1 {
                            outcome = Some(Err(SelectorError::Ambiguous(nodes.len())));
                            return;
                        }
                    }
                    Err(SelectorError::Ambiguous(n)) => {
                        outcome = Some(Err(SelectorError::Ambiguous(n)));
                        return;
                    }
                    Err(SelectorError::NoMatch) => {}
                }
                outcome = Some(list.remove(selector));
            })
        {
            // The in-session revocation below still runs.
            self.app
                .transcript
                .error(format!("could not update the bindings: {}", chain(&e)));
        }
        let mut revoked: Vec<(String, String)> = Vec::new();
        let mut revoked_ids = Vec::new();
        let mut ambiguous = None;
        match outcome {
            Some(Ok(removed)) => {
                for b in removed {
                    self.stop_binding(runtime, &b.id, &b.controller_label);
                    revoked_ids.push(b.id);
                    revoked.push((b.controller_label.clone(), b.controller.to_string()));
                }
            }
            Some(Err(SelectorError::Ambiguous(n))) => ambiguous = Some(n),
            _ => {}
        }
        if ambiguous.is_some() {
            self.app.transcript.error(format!(
                "cannot revoke: {} controllers match; use more of the node id",
                ambiguous.unwrap_or(0)
            ));
            return;
        }
        // This session's own bindings and attached terminals.
        let mut live_closed = std::collections::BTreeSet::new();
        if let RemoteState::Running(running) = &self.remote {
            let file_removed: Vec<_> = revoked_ids;
            for b in session_matches {
                if file_removed.contains(&b.id) {
                    continue;
                }
                running.server.stop_dialer(&b.id);
                running.surface.drop_bound(&b.id);
                runtime.state.record_remote_event(
                    "binding_removed",
                    &format!("binding {} (\"{}\") was removed", b.id, b.label),
                    Decision::Allow,
                );
                live_closed.insert(b.node.clone());
                revoked.push((b.label.clone(), b.node.clone()));
            }
            let mut terminal = None;
            let _ = running
                .surface
                .devices()
                .update(&mut |list| terminal = list.revoke(selector).ok());
            if let Some(device) = terminal {
                running.surface.refresh_names();
                if running.server.revoke(&device.node) {
                    live_closed.insert(device.node.clone());
                }
                runtime.state.record_remote_event(
                    "device_revoked",
                    &format!("device {} (\"{}\") was revoked", device.node, device.label),
                    Decision::Allow,
                );
                revoked.push((device.label, device.node));
            }
        }
        if revoked.is_empty() {
            self.app
                .transcript
                .error(format!("cannot revoke: nothing matches `{selector}`"));
            return;
        }
        for (label, node) in &revoked {
            self.app.transcript.notice(format!(
                "revoked {} ({}){}",
                sanitize_label(label),
                fontaine_remote::short_node(node),
                if live_closed.contains(node) {
                    "; its connection was closed"
                } else {
                    ""
                }
            ));
        }
        self.close_if_unused(runtime);
    }

    /// The ticket-less startup of a bound project, and `fontaine --remote` in one: starts the
    /// endpoint, dials the binding's controller, and shows a ticket when `ticket` has a lifetime.
    pub(crate) fn start_remote_bound(
        &mut self,
        runtime: &AgentRuntime,
        entry: StoredBinding,
        ticket: Option<Duration>,
    ) {
        let Some(binding) = entry.to_binding() else {
            runtime.approver().warn(&format!(
                "the binding {} in remote_bindings.json has an unreadable key, so remote control stays off",
                entry.id.short()
            ));
            return;
        };
        self.start_remote(
            runtime,
            StartPlan {
                ticket,
                scope: BindingScope::Session,
                binding: Some((binding, entry.project)),
            },
        );
    }

    /// What a session in a bound project does at its start: the binding for its project, read
    /// from the user's file. An unreadable file keeps remote control off and says why.
    pub(crate) fn startup_binding(&self, runtime: &AgentRuntime) -> Option<StoredBinding> {
        let project = self.project_path()?;
        match self.files().binding_for(&project) {
            Ok(found) => found,
            Err(e) => {
                runtime.approver().warn(&format!(
                    "could not read the project bindings, so remote control stays off: {}",
                    chain(&e)
                ));
                None
            }
        }
    }

    /// Enables remote control: starts the endpoint on a task, under a fresh key.
    pub(crate) fn start_remote(&mut self, runtime: &AgentRuntime, plan: StartPlan) {
        let Some(wake) = self.wake.clone() else {
            self.app
                .transcript
                .error("remote control is not available in this terminal session");
            return;
        };
        let store = Arc::new(MemoryDeviceStore::default());
        let hub = Hub::new(HubLimits::default(), Arc::new(InputWaker(wake.clone())));
        let project = self.project_path();
        let surface = Arc::new(RemoteSurface::new(
            runtime.steering.clone(),
            runtime.state.clone(),
            wake,
            hub.clone(),
            store.clone(),
            BindingContext {
                files: Arc::new(FileStore::new(&self.data_dir)),
                project_label: project_folder(project.as_deref()),
                project,
                host_label: crate::host::computer_name()
                    .unwrap_or("this computer")
                    .to_string(),
            },
        ));
        surface.set_pending_scope(plan.scope);
        surface.set_skills(
            runtime
                .slash_skills()
                .into_iter()
                .map(|(name, ..)| name.to_string()),
        );
        surface.refresh_prompts(runtime);
        let relay = match runtime.config.remote.relay {
            RemoteRelay::Default => RelayMode::Default,
            RemoteRelay::Disabled => RelayMode::Disabled,
        };
        let mut config =
            ServerConfig::new(store, surface.clone(), hub, Arc::new(SystemClock), relay);
        config.address_lookup = self.remote_lookup.clone();
        config.pairing_timeout = self.remote_pairing_timeout;
        self.remote = RemoteState::Starting {
            surface: surface.clone(),
            plan: Box::new(plan),
        };
        self.app.transcript.notice("starting remote control…");
        tokio::spawn(async move {
            let result = RemoteServer::start(config).await.map_err(|e| chain(&e));
            surface.finish_start(result).await;
        });
    }

    fn mint_remote_ticket(&mut self, runtime: &AgentRuntime, ttl: Duration) {
        match &self.remote {
            RemoteState::Off => self
                .app
                .transcript
                .error("remote control is off; enable it first: /remote-control-session"),
            RemoteState::Starting { .. } => self
                .app
                .transcript
                .notice("remote control is still starting; try again in a moment"),
            RemoteState::Running(running) => match running.server.mint_ticket(ttl) {
                Ok(ticket) => {
                    self.app.dialogs.begin(Dialog::Ticket(TicketPrompt::new(
                        ticket.encode(),
                        ticket.qr_payload(),
                        lifetime_text(ttl),
                    )));
                    runtime.state.record_remote_event(
                        "ticket_minted",
                        &format!(
                            "a ticket valid for {} was minted; any earlier one is revoked",
                            lifetime_text(ttl)
                        ),
                        Decision::Allow,
                    );
                }
                Err(e) => self.app.transcript.error(chain(&e)),
            },
        }
    }

    /// What a wake-up input means: the endpoint finished starting, a device answered or
    /// interrupted, or a pairing waits. Returns what the loop does next, like a key would.
    pub(crate) fn on_remote_wake(&mut self, runtime: &AgentRuntime) -> Action {
        self.sync_remote(runtime);
        let RemoteState::Running(running) = &mut self.remote else {
            return Action::None;
        };
        let interrupt = std::mem::take(&mut running.interrupt);
        if interrupt && self.app.running {
            Action::Interrupt
        } else {
            Action::None
        }
    }

    fn finish_remote_start(&mut self, runtime: &AgentRuntime) {
        let RemoteState::Starting { surface, .. } = &self.remote else {
            return;
        };
        let Some(result) = surface.take_started() else {
            return;
        };
        let RemoteState::Starting { surface, plan } =
            std::mem::replace(&mut self.remote, RemoteState::Off)
        else {
            return;
        };
        let server = match result {
            Err(e) => {
                self.app
                    .transcript
                    .error(format!("could not start remote control: {e}"));
                return;
            }
            Ok(server) => server,
        };
        let StartPlan {
            ticket, binding, ..
        } = *plan;
        let mut bound_to = None;
        if let Some((binding, project)) = binding {
            let controller = binding.controller.to_string();
            let label = binding.controller_label.clone();
            let id = binding.id;
            let revoked = surface.adopt_project_binding(&binding, &project);
            match server.start_dialer(binding, revoked) {
                Ok(()) => bound_to = Some((id, controller, label)),
                Err(DialError::NoAddressLookup) => {
                    surface.drop_bound(&id);
                    let ending = if ticket.is_some() {
                        "the binding is not dialed; remote control is on for the ticket only"
                    } else {
                        "remote control stays off"
                    };
                    runtime.approver().warn(&format!(
                        "this project is bound to {}, but controller bindings need `[remote] relay = \"default\"`; {ending}",
                        sanitize_label(&label)
                    ));
                    if ticket.is_none() {
                        surface.close();
                        shut_down_in_background(server);
                        return;
                    }
                }
            }
        }
        let minted = match ticket {
            Some(ttl) => match server.mint_ticket(ttl) {
                Ok(minted) => Some((ttl, minted)),
                Err(e) => {
                    surface.close();
                    shut_down_in_background(server);
                    self.app.transcript.error(chain(&e));
                    return;
                }
            },
            None => None,
        };
        if let Some((ttl, _)) = &minted {
            runtime.state.record_remote_event(
                "enabled",
                &format!(
                    "remote control was enabled; a ticket valid for {} was minted",
                    lifetime_text(*ttl)
                ),
                Decision::Allow,
            );
        }
        if let Some((id, controller, _)) = &bound_to {
            runtime.state.record_remote_event(
                "auto_enabled",
                &format!("binding {id} controller {controller}"),
                Decision::Allow,
            );
        }
        if let Some((_, _, label)) = &bound_to {
            self.app.transcript.notice(format!(
                "remote control is on: this project is bound to {} (/remote-control-project off removes it)",
                sanitize_label(label)
            ));
        }
        if let Some((ttl, minted)) = minted {
            self.app.dialogs.begin(Dialog::Ticket(TicketPrompt::new(
                minted.encode(),
                minted.qr_payload(),
                lifetime_text(ttl),
            )));
            self.app.transcript.notice(
                "remote control on; the ticket is shown once, in the dialog (it is not kept in the transcript)",
            );
        }
        self.remote = RemoteState::Running(Box::new(Running {
            surface,
            server,
            mirror: MirrorTracker::new(self.app.session.afk),
            pairing: None,
            interrupt: false,
        }));
    }

    /// Keeps what the status bar, the command classifier and the pairing dialog know about remote
    /// control in step with the session, and applies what devices asked. Cheap and idempotent:
    /// every draw calls it.
    pub(crate) fn sync_remote(&mut self, runtime: &AgentRuntime) {
        // Level-triggered: a modal loop can swallow the one wake-up the start sends.
        self.finish_remote_start(runtime);
        self.app.remote_indicator = match &self.remote {
            RemoteState::Off => None,
            RemoteState::Starting { .. } => Some(RemoteIndicator::dim("⇄")),
            RemoteState::Running(running) => {
                let (text, broken) = indicator_text(
                    &self.binding_text(running),
                    terminal_count(running),
                    running.server.has_live_ticket(),
                );
                Some(if broken {
                    RemoteIndicator::warning(text)
                } else {
                    RemoteIndicator::dim(text)
                })
            }
        };
        let RemoteState::Running(running) = &mut self.remote else {
            return;
        };
        // A newer binding replaced these; their dialers must not keep dialing the controller.
        for id in running.surface.take_stops() {
            running.server.stop_dialer(&id);
        }
        running.surface.set_skills(
            runtime
                .slash_skills()
                .into_iter()
                .map(|(name, ..)| name.to_string()),
        );
        running.surface.refresh_prompts(runtime);
        for (level, text) in running.surface.take_notices() {
            match level {
                Level::Info => self.app.transcript.notice(text),
                Level::Warning => {
                    self.app
                        .transcript
                        .push_notice(fontaine_sdk::core::notice::Notice {
                            severity: Severity::Warning,
                            headline: text,
                            hint: None,
                            kind: Kind::General,
                        })
                }
            }
        }
        let mut mode_changes = Vec::new();
        for input in running.surface.take_inputs() {
            match input {
                DeviceInput::Interrupt { from } => {
                    running.interrupt = stored_interrupt(running.interrupt, self.app.running);
                    running.surface.audit(
                        "interrupt",
                        &format!("device {from} interrupted the turn"),
                        Decision::Allow,
                    );
                }
                DeviceInput::Answer { by, id, answer } => {
                    apply_answer(&mut self.app, running, by, id, answer);
                }
                DeviceInput::AgentMessage { by, agent, text } => {
                    apply_agent_message(runtime, running, by, &agent, text);
                }
                DeviceInput::StopAgent { from, agent } => {
                    apply_stop_agent(runtime, running, &from, &agent);
                }
                DeviceInput::SetMode { by, mode } => mode_changes.push((by, mode)),
            }
        }
        // The device that asked went away: its confirmation closes with no reply.
        if running
            .pairing
            .as_ref()
            .is_some_and(|pairing| pairing.reply.is_closed())
        {
            let gone = running.pairing.take().expect("checked above");
            self.app.dialogs.close(DialogKind::Pairing);
            running.surface.audit(
                "pairing_cancelled",
                &format!("device {} left before the pairing was confirmed", gone.node),
                Decision::Deny,
            );
        }
        // A ticket dialog over a consumed ticket shows a dead code, so a pairing request replaces
        // it; over a live ticket the request waits, since a confirmation opened under the dialog
        // could not be answered.
        let replaces_dialog = self.app.dialogs.is_open(DialogKind::Ticket)
            && !self.app.covered_by_other_than_ticket()
            && !running.server.has_live_ticket();
        // Otherwise only when nothing else holds the keyboard, so the confirmation is never
        // answered by a key meant for another dialog.
        if running.pairing.is_none()
            && (replaces_dialog || !self.app.covered())
            && let Some(request) = running.surface.take_pairing()
        {
            if replaces_dialog {
                self.app.dialogs.close(DialogKind::Ticket);
            }
            let scope = request.controller.then(|| match request.scope {
                BindingScope::Session => crate::guardian_prompt::PairScope::Session,
                BindingScope::Project => crate::guardian_prompt::PairScope::Project(
                    running.surface.project_label().to_string(),
                ),
            });
            self.app
                .dialogs
                .begin(Dialog::Pairing(crate::guardian_prompt::pairing(
                    &fontaine_remote::short_node(&request.node),
                    &request.label,
                    scope,
                )));
            running.pairing = Some(request);
        }
        // Needs `&mut self`, which the borrow of the running surface above did not allow.
        for (by, mode) in mode_changes {
            self.apply_device_mode(runtime, by, &mode);
        }
    }

    /// Applies a device's mode pick through the path Shift+Tab takes. A refusal never moves the
    /// mode and, unlike Shift+Tab, does not skip ahead: the device named its target.
    fn apply_device_mode(&mut self, runtime: &AgentRuntime, by: RemoteSender, name: &str) {
        let RemoteState::Running(running) = &self.remote else {
            return;
        };
        let surface = running.surface.clone();
        let node = by.node.clone();
        let device = surface.device_name(&node);
        let refuse = |text: &str| {
            surface.audit(
                "mode_change_refused",
                &format!("device {node} asked for mode {name}, refused: {text}"),
                Decision::Deny,
            );
            surface.hub().notice_to(&node, Level::Warning, text);
        };
        let Some(to) = mode_named(name).filter(|mode| statusbar::cycle_modes().contains(mode))
        else {
            refuse("that is not a mode a device can pick");
            return;
        };
        let deferred = self.app.running;
        match self.switch_mode(runtime, to, AfkSource::Cycle, Some(by), deferred) {
            Ok(true) => {
                let label = statusbar::mode_label(to)
                    .trim_start_matches('⏵')
                    .trim()
                    .trim_end_matches(" on");
                self.app
                    .transcript
                    .notice(format!("mode set to {label} from {device}"));
                surface.audit(
                    "mode_change",
                    &format!("device {node} set the mode to {}", to.as_str()),
                    Decision::Allow,
                );
            }
            Ok(false) => {}
            Err(AfkRefusal::Stopped) => refuse(
                "the session is stopped by the AFK temperature ceiling: review it at the host first",
            ),
            Err(AfkRefusal::GuardianOff) => {
                refuse("the guardian is disabled for this session: re-enable it at the host first")
            }
            Err(refusal) => refuse(&refusal.to_string()),
        }
    }

    /// The person answered the pairing confirmation at this terminal.
    pub(crate) fn answer_pairing(&mut self, runtime: &AgentRuntime, answer: bool) {
        let RemoteState::Running(running) = &mut self.remote else {
            return;
        };
        let Some(request) = running.pairing.take() else {
            return;
        };
        if request.reply.is_closed() {
            runtime.state.record_remote_event(
                "pairing_cancelled",
                &format!(
                    "device {} left or timed out before the pairing was confirmed",
                    request.node
                ),
                Decision::Deny,
            );
            self.app.transcript.notice(format!(
                "device {} already left or timed out; nothing was paired",
                fontaine_remote::short_node(&request.node)
            ));
            return;
        }
        runtime.state.record_remote_event(
            if answer {
                "pairing_confirmed"
            } else {
                "pairing_declined"
            },
            &format!(
                "device {} (\"{}\") was {} at the host terminal",
                request.node,
                request.label,
                if answer { "confirmed" } else { "declined" }
            ),
            if answer {
                Decision::Allow
            } else {
                Decision::Deny
            },
        );
        if answer {
            running.surface.confirm_scope(&request.node, request.scope);
        }
        let _ = request.reply.send(answer);
    }

    /// Publishes what changed since the last draw to every attached device, and gives a device
    /// that needs one the whole state. Called with the app complete, just before it renders.
    pub(crate) fn publish_remote(&mut self) {
        let RemoteState::Running(running) = &mut self.remote else {
            return;
        };
        let hub = running.surface.hub().clone();
        if running.mirror.afk_told != self.app.session.afk {
            running.mirror.afk_told = self.app.session.afk;
            hub.notice(
                Level::Info,
                if self.app.session.afk {
                    AFK_ON_NOTICE
                } else {
                    AFK_OFF_NOTICE
                },
            );
        }
        for event in running.mirror.diff(&self.app) {
            hub.publish(event);
        }
        if hub.snapshot_wanted() {
            let snapshot =
                serde_json::to_string(&running.mirror.snapshot()).expect("a snapshot serializes");
            hub.provide_snapshot(&snapshot);
        }
    }

    /// At an idle prompt with nothing covering the input, runs what devices queued, in arrival
    /// order, the way typed lines run.
    pub(crate) async fn remote_idle(
        &mut self,
        runtime: &mut AgentRuntime,
        launch_dir: &Path,
    ) -> ControlFlow<()> {
        self.sync_remote(runtime);
        if self.app.covered() || !runtime.steering.has_remote_ready() {
            return ControlFlow::Continue(());
        }
        // Taken before the retract, so the queue emptying never reads idle.
        let _scope = runtime.state.activity().turn_scope();
        let submissions: Vec<Submission> = group(runtime.steering.retract());
        self.converse(
            runtime,
            launch_dir,
            VecDeque::from(submissions),
            // Never `Prompt`: the sender did not see the agent's last reply.
            MessageOrigin::Other,
        )
        .await
    }

    /// Writes the audit record for a remote line that never ran.
    pub(crate) fn audit_remote_drop(
        &mut self,
        runtime: &AgentRuntime,
        from: &RemoteSender,
        why: &str,
    ) {
        runtime.state.record_remote_event(
            "message_dropped",
            &format!(
                "message {} from {} was dropped: {why}",
                from.message_id, from.node
            ),
            Decision::Deny,
        );
    }

    /// Drops accepted remote entries that will not run: each gets an audit record, and the
    /// transcript says how many. Their senders were told `accepted`, which meant queued.
    pub(crate) fn drop_remote_entries(
        &mut self,
        runtime: &AgentRuntime,
        dropped: Vec<Retracted>,
        why: &str,
    ) {
        if dropped.is_empty() {
            return;
        }
        for entry in &dropped {
            if let Some(from) = &entry.remote {
                self.audit_remote_drop(runtime, from, why);
            }
        }
        self.app.transcript.notice(format!(
            "dropped {} queued remote message(s): {why}",
            dropped.len()
        ));
    }

    /// Takes the endpoint down at once: devices are told goodbye, a request is answered `Closed`,
    /// and the network side finishes closing on its own task. The ticket and what it opened are
    /// gone, and so is the endpoint's key: attached terminals and session bindings need a new
    /// ticket, and only a project binding comes back.
    pub(crate) fn remote_teardown(&mut self, runtime: &AgentRuntime) {
        match std::mem::replace(&mut self.remote, RemoteState::Off) {
            RemoteState::Off => return,
            RemoteState::Starting { surface, .. } => {
                surface.close();
                // A start that finished after the last look would otherwise leak its endpoint; one
                // still in flight shuts its own rejected endpoint down.
                if let Some(Ok(server)) = surface.take_started() {
                    shut_down_in_background(server);
                }
            }
            RemoteState::Running(running) => {
                let Running {
                    surface, server, ..
                } = *running;
                // Dropping the sender of a pairing still waiting declines it.
                surface.close();
                shut_down_in_background(server);
            }
        }
        self.app.dialogs.close(DialogKind::Pairing);
        self.record_remote_disabled(runtime);
    }

    fn record_remote_disabled(&self, runtime: &AgentRuntime) {
        runtime.state.record_remote_event(
            "disabled",
            "remote control was disabled",
            Decision::Allow,
        );
    }

    /// The end of a session, or a switch to another: the endpoint closes for good, and entries
    /// still queued are dropped instead of crossing into the next context.
    pub(crate) async fn remote_shutdown(&mut self, runtime: &AgentRuntime, why: &str) {
        self.app.dialogs.close(DialogKind::Pairing);
        match std::mem::replace(&mut self.remote, RemoteState::Off) {
            RemoteState::Off => {}
            RemoteState::Starting { surface, .. } => {
                surface.close();
                if let Some(Ok(server)) = surface.take_started() {
                    server.shutdown().await;
                }
                self.record_remote_disabled(runtime);
            }
            RemoteState::Running(running) => {
                let Running {
                    surface, server, ..
                } = *running;
                surface.close();
                server.shutdown().await;
                self.record_remote_disabled(runtime);
            }
        }
        let dropped = runtime.steering.drain_remote();
        self.drop_remote_entries(runtime, dropped, why);
    }

    /// `/clear`: the entries already queued are dropped with the context they were meant for.
    /// The endpoint, its pairings and its bindings carry on, since the session survives.
    pub(crate) fn remote_clear(&mut self, runtime: &AgentRuntime) -> usize {
        let dropped = runtime.steering.drain_remote();
        let count = dropped.len();
        for entry in &dropped {
            if let Some(from) = &entry.remote {
                self.audit_remote_drop(runtime, from, "the conversation was cleared");
            }
        }
        count
    }

    /// The input a loop awaiting a dialog reads: a wake-up may carry a device's answer, and the
    /// pairing confirmation is answered here, wherever the loop that read the key runs.
    pub(crate) fn dialog_input(&mut self, runtime: &AgentRuntime, input: Input) -> Action {
        match input {
            Input::Remote => self.on_remote_wake(runtime),
            other => match self.app.handle_input(other) {
                Action::Dialog(DialogAnswer::Pairing(answer)) => {
                    self.answer_pairing(runtime, answer);
                    Action::None
                }
                action => action,
            },
        }
    }
}

/// Terminal devices attached: the hub counts a binding's controller too, which is not one.
fn terminal_count(running: &Running) -> usize {
    running
        .surface
        .hub()
        .devices()
        .into_iter()
        .filter(|(node, _)| !running.surface.is_controller(node))
        .count()
}

/// One binding's status-bar word and whether it is broken; `None` while the binding is waiting
/// for its controller.
fn binding_word(
    label: &str,
    state: Option<ControllerState>,
    inert: bool,
    replaced: bool,
) -> Option<(String, bool)> {
    if replaced {
        return Some((format!("{label} restart"), true));
    }
    match state {
        Some(ControllerState::Inert) | None if inert => Some((format!("{label} unbound"), true)),
        Some(ControllerState::Connected) => Some((label.to_string(), false)),
        _ => None,
    }
}

/// The status bar text: the icon, then each binding word, `ticket` while one is live and the
/// terminal count, joined with ` · `; and whether any binding is broken.
fn indicator_text(
    bindings: &[(String, bool)],
    terminals: usize,
    ticket_live: bool,
) -> (String, bool) {
    let mut words: Vec<&str> = bindings.iter().map(|(word, _)| word.as_str()).collect();
    let broken = bindings.iter().any(|(_, broken)| *broken);
    if ticket_live {
        words.push("ticket");
    }
    let devices = match terminals {
        0 => None,
        1 => Some("1 device".to_string()),
        n => Some(format!("{n} devices")),
    };
    if let Some(devices) = &devices {
        words.push(devices);
    }
    let text = if words.is_empty() {
        "⇄".to_string()
    } else {
        format!("⇄ {}", words.join(" · "))
    };
    (text, broken)
}

/// The last component of the project path, for display.
fn project_folder(path: Option<&str>) -> String {
    path.and_then(|p| Path::new(p).file_name())
        .map(|name| sanitize_label(&name.to_string_lossy()))
        .unwrap_or_default()
}

fn when(secs: u64) -> String {
    let now = SystemClock.now_secs();
    let ago = now.saturating_sub(secs);
    match ago {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", ago / 60),
        3600..=86_399 => format!("{}h ago", ago / 3600),
        _ => format!("{}d ago", ago / 86_400),
    }
}

/// The name an agent goes by in a notice to a device: its name with its id, or the id alone.
fn agent_words(runtime: &AgentRuntime, id: &str) -> String {
    let name = runtime.state.agents().name_of(id);
    if name == id {
        id.to_string()
    } else {
        format!("{name} ({id})")
    }
}

/// Delivers a device's message to a subagent. Only the runtime is touched: the host's own view,
/// input history and transcripts stay as they are, and the audit record names the device.
fn apply_agent_message(
    runtime: &AgentRuntime,
    running: &Running,
    by: RemoteSender,
    agent: &str,
    text: String,
) {
    let size = text.len();
    match runtime.message_agent(agent, text) {
        Ok(_) => running.surface.audit(
            "agent_message",
            &format!(
                "message {} ({size} bytes) from {} was delivered to agent {agent}",
                by.message_id, by.node
            ),
            Decision::Allow,
        ),
        Err(refusal) => {
            running.surface.audit(
                "agent_message_refused",
                &format!(
                    "message {} from {} to agent {agent} was refused: {}",
                    by.message_id,
                    by.node,
                    refusal.notice(agent)
                ),
                Decision::Deny,
            );
            running.surface.hub().notice_to(
                &by.node,
                Level::Warning,
                &refusal.notice(&agent_words(runtime, agent)),
            );
        }
    }
}

/// Stops a subagent for a device. The main conversation is not an agent here: it stops with an
/// interrupt.
fn apply_stop_agent(runtime: &AgentRuntime, running: &Running, from: &str, agent: &str) {
    let label = agent_words(runtime, agent);
    if runtime.state.agents().is_child(agent)
        && runtime.kill_agent(agent, fontaine_sdk::agents::spawn::Remind::Yes)
    {
        running.surface.audit(
            "agent_stop",
            &format!("device {from} stopped agent {agent}"),
            Decision::Allow,
        );
        return;
    }
    running.surface.audit(
        "agent_stop_refused",
        &format!("device {from} asked to stop agent {agent}, which is not a running subagent"),
        Decision::Deny,
    );
    running.surface.hub().notice_to(
        &from.to_string(),
        Level::Warning,
        &format!("{label} cannot be stopped: it is not a running agent"),
    );
}

/// Applies a device's answer to the open dialog; a refusal is told to that device and audited,
/// and the dialog stays as it was.
fn apply_answer(
    app: &mut App,
    running: &Running,
    by: RemoteSender,
    id: u64,
    answer: crate::app::DeviceAnswer,
) {
    let node = by.node.clone();
    let name = running.surface.device_name(&node);
    match app.device_answer(id, answer, (by, name)) {
        Ok(()) => running.surface.audit(
            "dialog_answer",
            &format!("device {node} answered dialog {id}"),
            Decision::Allow,
        ),
        Err(refusal) => {
            running.surface.audit(
                "answer_refused",
                &format!(
                    "device {node} answered dialog {id}, refused: {}",
                    refusal.text()
                ),
                Decision::Deny,
            );
            running
                .surface
                .hub()
                .notice_to(&node, Level::Warning, refusal.text());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{binding_word, indicator_text, stored_interrupt};
    use fontaine_remote::ControllerState;
    use ratatui::text::Span;

    #[test]
    fn a_device_interrupt_outside_a_turn_is_not_kept() {
        assert!(!stored_interrupt(false, false));
        assert!(stored_interrupt(false, true));
        assert!(stored_interrupt(true, false));
    }

    #[test]
    fn the_icon_measures_one_column() {
        assert_eq!(Span::raw("⇄").width(), 1);
    }

    #[test]
    fn a_binding_says_a_word_only_when_it_can_answer() {
        assert_eq!(binding_word("Pixel", None, false, false), None);
        assert_eq!(
            binding_word("Pixel", Some(ControllerState::Connected), false, false),
            Some(("Pixel".to_string(), false))
        );
        assert_eq!(
            binding_word("Pixel", Some(ControllerState::Inert), true, false),
            Some(("Pixel unbound".to_string(), true))
        );
        assert_eq!(
            binding_word("Pixel", None, true, false),
            Some(("Pixel unbound".to_string(), true))
        );
        assert_eq!(
            binding_word("Pixel", Some(ControllerState::Connected), false, true),
            Some(("Pixel restart".to_string(), true))
        );
    }

    #[test]
    fn the_indicator_icon_and_words_carry_the_state() {
        assert_eq!(indicator_text(&[], 0, false), ("⇄".to_string(), false));
        assert_eq!(
            indicator_text(&[], 0, true),
            ("⇄ ticket".to_string(), false)
        );
        assert_eq!(
            indicator_text(&[], 1, false),
            ("⇄ 1 device".to_string(), false)
        );
        assert_eq!(
            indicator_text(&[], 2, false),
            ("⇄ 2 devices".to_string(), false)
        );
        assert_eq!(
            indicator_text(&[("Pixel 6a".to_string(), false)], 0, true),
            ("⇄ Pixel 6a · ticket".to_string(), false)
        );
        assert_eq!(
            indicator_text(
                &[
                    ("Pixel 6a".to_string(), false),
                    ("Pixel 8".to_string(), false)
                ],
                2,
                false
            ),
            ("⇄ Pixel 6a · Pixel 8 · 2 devices".to_string(), false)
        );
        assert_eq!(
            indicator_text(&[("Pixel restart".to_string(), true)], 0, false),
            ("⇄ Pixel restart".to_string(), true)
        );
        assert_eq!(
            indicator_text(
                &[
                    ("Pixel 6a".to_string(), false),
                    ("Pixel unbound".to_string(), true)
                ],
                1,
                true
            ),
            (
                "⇄ Pixel 6a · Pixel unbound · ticket · 1 device".to_string(),
                true
            )
        );
    }
}
