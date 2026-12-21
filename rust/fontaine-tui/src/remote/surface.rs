//! The session's side of an attach: what the network tasks reach the interface loop through. It
//! queues a device's prompts and commands as remote-tagged steering entries, parks its answers,
//! interrupts and pairing requests for the loop to apply, and audits everything a device does.
//! Nothing here touches the `App`: the loop owns it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fontaine_remote::{
    Bind, BindError, BindingId, BindingScope, BoxFuture, ClientMsg, Clock, ControllerState,
    DeviceStore, Handled, HostBinding, HostSession, Hub, Level, PairedDevices, Reason,
    RemoteServer, Revoked, Sender, StoredBinding, SystemClock, Waker,
};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::audit::Decision;
use fontaine_sdk::core::gate::SessionState;
use fontaine_sdk::core::ledger::RemoteSender;
use fontaine_sdk::core::steering::{Queued, QueuedFile, Steering};
use fontaine_sdk::tools::lock::{lock, lock_recovering};
use rig_core::message::{ImageMediaType, MimeType as _};
use tokio::sync::mpsc::WeakUnboundedSender;
use tokio::sync::oneshot;

use crate::Input;
use crate::app::DeviceAnswer;
use crate::commands::{Command, parse_command};
use crate::remote::FileStore;

/// What a device asked of the loop beyond queueing a line.
pub(crate) enum DeviceInput {
    Answer {
        by: RemoteSender,
        id: u64,
        answer: DeviceAnswer,
    },
    Interrupt {
        from: Sender,
    },
    AgentMessage {
        by: RemoteSender,
        agent: String,
        text: String,
    },
    StopAgent {
        from: Sender,
        agent: String,
    },
    SetMode {
        by: RemoteSender,
        mode: String,
    },
}

/// A device that presented a valid secret and waits for the person at the host to confirm.
pub(crate) struct PairingRequest {
    pub node: Sender,
    pub label: String,
    /// The device asks to be this session's controller, not to attach as a terminal.
    pub controller: bool,
    /// What a controller pairing would bind: the scope of the ticket that was shown.
    pub scope: BindingScope,
    pub reply: oneshot::Sender<bool>,
}

/// What the surface needs to mint, store and recognize bindings.
pub(crate) struct BindingContext {
    /// Where project bindings live.
    pub files: Arc<FileStore>,
    /// The canonical path of the session's project; `None` when it cannot be resolved, which
    /// leaves a project binding impossible.
    pub project: Option<String>,
    /// The project's folder name, for display.
    pub project_label: String,
    pub host_label: String,
}

impl BindingContext {
    #[cfg(test)]
    pub(crate) fn unbound() -> BindingContext {
        BindingContext {
            files: Arc::new(FileStore::new(
                &std::env::temp_dir().join("fontaine-unused-binding-store"),
            )),
            project: None,
            project_label: String::new(),
            host_label: "host".into(),
        }
    }
}

/// A controller this session holds a binding for.
#[derive(Clone)]
pub(crate) struct BoundController {
    pub id: BindingId,
    pub scope: BindingScope,
    pub node: String,
    pub label: String,
    /// Set once the project binding was replaced by a newer pairing in another session.
    pub replaced: bool,
    /// Set once the dialer gave up on it for this session.
    pub inert: bool,
    connected: bool,
    revoked: Revoked,
}

/// Wakes the loop when the hub has a device waiting for a snapshot.
pub(crate) struct InputWaker(pub WeakUnboundedSender<Input>);

impl Waker for InputWaker {
    fn wake(&self) {
        if let Some(tx) = self.0.upgrade() {
            let _ = tx.send(Input::Remote);
        }
    }
}

struct WakeOnDrop(WeakUnboundedSender<Input>);

impl Drop for WakeOnDrop {
    fn drop(&mut self) {
        InputWaker(self.0.clone()).wake();
    }
}

pub(crate) struct RemoteSurface {
    steering: Steering,
    state: Arc<SessionState>,
    wake: WeakUnboundedSender<Input>,
    hub: Arc<Hub>,
    skills: Mutex<HashSet<String>>,
    /// MCP prompt names the host terminal runs as `/name`; kept apart from skills because the
    /// dispatcher tries a skill first.
    prompts: Mutex<HashSet<String>>,
    /// The listing revision `prompts` was read at, so the draw loop re-reads only on a change.
    prompts_revision: Mutex<Option<u64>>,
    closed: AtomicBool,
    inputs: Mutex<VecDeque<DeviceInput>>,
    pairings: Mutex<VecDeque<PairingRequest>>,
    notices: Mutex<VecDeque<(Level, String)>>,
    /// Where the endpoint start leaves its result for the interface loop to pick up.
    started: Mutex<Option<Result<RemoteServer, String>>>,
    /// The terminal devices that attached to this endpoint.
    store: Arc<dyn DeviceStore>,
    /// A snapshot of the paired list for naming devices in text, so a notice or a queued-list
    /// refresh never reads the store.
    paired: Mutex<PairedDevices>,
    context: BindingContext,
    bound: Mutex<Vec<BoundController>>,
    /// The session bindings still in force; a session binding is revoked once its id leaves.
    session_ids: Arc<Mutex<HashSet<BindingId>>>,
    /// The scope the latest ticket gives a controller that pairs on it.
    pending_scope: Mutex<BindingScope>,
    /// The scope each pairing node was confirmed with, so a ticket change between the
    /// confirmation and the bind cannot alter what the person approved.
    confirmed_scopes: Mutex<HashMap<String, BindingScope>>,
    /// Dialers the loop must stop because a newer binding replaced theirs.
    stops: Mutex<Vec<BindingId>>,
    /// Controllers whose binding was dropped: their dialer lingers in the hub for a moment and
    /// must not count as a terminal meanwhile.
    dropped_controllers: Mutex<HashSet<String>>,
}

/// Removes files a queued message will never send; one already gone is no concern.
fn remove_files(files: &[QueuedFile]) {
    for file in files {
        let _ = std::fs::remove_file(&file.path);
    }
}

impl RemoteSurface {
    pub(crate) fn new(
        steering: Steering,
        state: Arc<SessionState>,
        wake: WeakUnboundedSender<Input>,
        hub: Arc<Hub>,
        store: Arc<dyn DeviceStore>,
        context: BindingContext,
    ) -> RemoteSurface {
        let surface = RemoteSurface {
            steering,
            state,
            wake,
            hub,
            skills: Mutex::new(HashSet::new()),
            prompts: Mutex::new(HashSet::new()),
            prompts_revision: Mutex::new(None),
            closed: AtomicBool::new(false),
            inputs: Mutex::new(VecDeque::new()),
            pairings: Mutex::new(VecDeque::new()),
            notices: Mutex::new(VecDeque::new()),
            started: Mutex::new(None),
            store,
            paired: Mutex::new(PairedDevices::default()),
            context,
            bound: Mutex::new(Vec::new()),
            session_ids: Arc::default(),
            pending_scope: Mutex::new(BindingScope::Session),
            confirmed_scopes: Mutex::new(HashMap::new()),
            stops: Mutex::new(Vec::new()),
            dropped_controllers: Mutex::new(HashSet::new()),
        };
        surface.refresh_names();
        surface
    }

    /// Re-reads the paired list for naming. A read error keeps the last snapshot: names degrade
    /// to short ids at worst, and the server already warns about store errors.
    pub(crate) fn refresh_names(&self) {
        if let Ok(devices) = self.store.devices() {
            // Display text only; a poisoned snapshot is still a usable list of names.
            *lock_recovering(&self.paired) = devices;
        }
    }

    pub(crate) fn device_name(&self, node: &str) -> String {
        // Display text only; a poisoned list is still a usable list of names.
        if let Some(bound) = lock_recovering(&self.bound).iter().find(|b| b.node == node) {
            let label = fontaine_remote::sanitize_label(&bound.label);
            if !label.is_empty() {
                return label;
            }
        }
        lock_recovering(&self.paired).display_name(node)
    }

    /// Whether the node is a controller this session dials, which is not a terminal device.
    pub(crate) fn is_controller(&self, node: &str) -> bool {
        lock_recovering(&self.bound).iter().any(|b| b.node == node)
            // Unless it paired as a terminal since.
            || (lock_recovering(&self.dropped_controllers).contains(node)
                && !lock_recovering(&self.paired).contains(node))
    }

    pub(crate) fn bound(&self) -> Vec<BoundController> {
        lock_recovering(&self.bound).clone()
    }

    pub(crate) fn set_pending_scope(&self, scope: BindingScope) {
        *lock(&self.pending_scope, "pending binding scope") = scope;
    }

    pub(crate) fn confirm_scope(&self, node: &str, scope: BindingScope) {
        lock(&self.confirmed_scopes, "confirmed binding scopes").insert(node.to_string(), scope);
    }

    pub(crate) fn project_label(&self) -> &str {
        &self.context.project_label
    }

    pub(crate) fn devices(&self) -> &Arc<dyn DeviceStore> {
        &self.store
    }

    /// The check that ends a project binding's connections: its id is gone from the file, or the
    /// file cannot be read.
    fn project_revoked(&self, id: BindingId, project: String) -> Revoked {
        let files = self.context.files.clone();
        Arc::new(move || !matches!(files.binding_for(&project), Ok(Some(b)) if b.id == id))
    }

    /// Registers a project binding the session dials from its start, and returns its revocation
    /// check.
    pub(crate) fn adopt_project_binding(&self, binding: &HostBinding, project: &str) -> Revoked {
        let revoked = self.project_revoked(binding.id, project.to_string());
        self.record_bound(binding, revoked.clone());
        revoked
    }

    fn record_bound(&self, binding: &HostBinding, revoked: Revoked) {
        let node = binding.controller.to_string();
        let mut bound = lock(&self.bound, "bound controllers");
        // One binding per controller, and one project binding: a newer one replaces them.
        let replaced: Vec<BindingId> = bound
            .iter()
            .filter(|b| {
                b.node == node
                    || (binding.scope == BindingScope::Project && b.scope == BindingScope::Project)
            })
            .map(|b| b.id)
            .collect();
        bound.retain(|b| !replaced.contains(&b.id));
        let mut ids = lock(&self.session_ids, "session bindings");
        for id in &replaced {
            ids.remove(id);
        }
        if binding.scope == BindingScope::Session {
            ids.insert(binding.id);
        }
        lock(&self.stops, "dialer stops").extend(replaced);
        bound.push(BoundController {
            id: binding.id,
            scope: binding.scope,
            node,
            label: binding.controller_label.clone(),
            replaced: false,
            inert: false,
            connected: false,
            revoked,
        });
    }

    /// Forgets a binding: its session-set entry goes, so its connection closes on the next frame.
    pub(crate) fn drop_bound(&self, id: &BindingId) -> Option<BoundController> {
        lock(&self.session_ids, "session bindings").remove(id);
        let mut bound = lock(&self.bound, "bound controllers");
        let at = bound.iter().position(|b| b.id == *id)?;
        let dropped = bound.remove(at);
        lock(&self.dropped_controllers, "dropped controllers").insert(dropped.node.clone());
        Some(dropped)
    }

    pub(crate) fn take_stops(&self) -> Vec<BindingId> {
        std::mem::take(&mut *lock(&self.stops, "dialer stops"))
    }

    pub(crate) fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// From here on a device is refused and nothing is queued.
    pub(crate) fn close(&self) {
        // Under the `started` lock so a start finishing concurrently sees either the close or
        // its stored result, and never a server stored after the final `take_started`.
        let _started = lock(&self.started, "remote start slot");
        self.closed.store(true, Ordering::SeqCst);
        self.hub.close_all(fontaine_remote::Close::Bye);
        lock(&self.pairings, "pairing queue").clear();
        lock(&self.inputs, "device inputs").clear();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub(crate) fn set_skills(&self, names: impl IntoIterator<Item = String>) {
        *lock(&self.skills, "remote skill list") = names.into_iter().collect();
    }

    /// Re-reads the MCP prompt names when the runtime's listing moved since the last read.
    pub(crate) fn refresh_prompts(&self, runtime: &AgentRuntime) {
        // Sampled before the read: a bump landing in between must leave the revision stale, not
        // mark rows this surface never saw as consumed.
        let revision = runtime.slash_prompts_revision();
        let mut seen = lock(&self.prompts_revision, "remote prompt revision");
        if *seen == Some(revision) {
            return;
        }
        *lock(&self.prompts, "remote prompt list") = runtime
            .slash_prompts()
            .into_iter()
            .map(|(name, ..)| name)
            .collect();
        *seen = Some(revision);
    }

    #[cfg(test)]
    pub(crate) fn set_prompts(&self, names: impl IntoIterator<Item = String>) {
        *lock(&self.prompts, "remote prompt list") = names.into_iter().collect();
    }

    pub(crate) fn wake(&self) {
        if let Some(tx) = self.wake.upgrade() {
            let _ = tx.send(Input::Remote);
        }
    }

    /// Leaves the start's result and wakes the loop; the loop takes it with `take_started`.
    pub(crate) async fn finish_start(&self, result: Result<RemoteServer, String>) {
        let rejected = {
            let mut started = lock(&self.started, "remote start slot");
            if self.is_closed() {
                // Switched off while it started: nothing waits for this endpoint.
                result.ok()
            } else {
                *started = Some(result);
                None
            }
        };
        match rejected {
            Some(server) => server.shutdown().await,
            None => self.wake(),
        }
    }

    pub(crate) fn take_started(&self) -> Option<Result<RemoteServer, String>> {
        lock(&self.started, "remote start slot").take()
    }

    pub(crate) fn audit(&self, rule: &str, explanation: &str, decision: Decision) {
        self.state.record_remote_event(rule, explanation, decision);
    }

    pub(crate) fn take_inputs(&self) -> Vec<DeviceInput> {
        lock(&self.inputs, "device inputs").drain(..).collect()
    }

    pub(crate) fn take_pairing(&self) -> Option<PairingRequest> {
        let mut queue = lock(&self.pairings, "pairing queue");
        // One whose device went away has nothing left to ask.
        while let Some(front) = queue.pop_front() {
            if !front.reply.is_closed() {
                return Some(front);
            }
            self.audit(
                "pairing_cancelled",
                &format!(
                    "device {} left before the pairing was confirmed",
                    front.node
                ),
                Decision::Deny,
            );
        }
        None
    }

    pub(crate) fn take_notices(&self) -> Vec<(Level, String)> {
        lock(&self.notices, "remote notices").drain(..).collect()
    }

    fn note(&self, severity: Level, text: String) {
        lock(&self.notices, "remote notices").push_back((severity, text));
        self.wake();
    }

    /// Refuses a device's command with the rendered reason, which the device is shown.
    fn refused_command(&self, from: &Sender, line: &str, reason: String) -> Handled {
        let name = line.split_whitespace().next().unwrap_or("/");
        self.audit(
            "command_refused",
            &format!("device {from} sent {name}, which a device may not run: {reason}"),
            Decision::Deny,
        );
        Handled::Notice {
            severity: Level::Warning,
            text: reason,
        }
    }

    fn queue_line(
        &self,
        from: &Sender,
        message_id: String,
        entry: Queued,
        rule: &str,
        what: &str,
    ) -> Handled {
        let size = entry.raw().len();
        self.queue_sized(from, message_id, entry, size, rule, what)
    }

    /// Queues `entry`; `size` is what the audit line reports, text and files together.
    fn queue_sized(
        &self,
        from: &Sender,
        message_id: String,
        entry: Queued,
        size: usize,
        rule: &str,
        what: &str,
    ) -> Handled {
        let by = RemoteSender {
            node: from.clone(),
            message_id: message_id.clone(),
        };
        let written = match &entry {
            Queued::Attached { files, .. } => files.clone(),
            _ => Vec::new(),
        };
        match self.steering.queue_remote(by, entry) {
            Ok(_) => {
                self.audit(
                    rule,
                    &format!("{what} {message_id} ({size} bytes) from {from} queued"),
                    Decision::Allow,
                );
                self.wake();
                Handled::Accepted { message_id }
            }
            Err(_) => {
                remove_files(&written);
                Handled::Rejected {
                    message_id,
                    reason: Reason::InboxFull,
                }
            }
        }
    }

    /// Reads a line the way the host terminal does: a `!` prefix, then a command, else a message.
    fn classify(&self, from: &Sender, message_id: String, text: String) -> Handled {
        let line = text.trim().to_string();
        if let Some(command) = line.strip_prefix('!') {
            if command.trim().is_empty() {
                return Handled::Rejected {
                    message_id,
                    reason: Reason::Malformed,
                };
            }
            return self.queue_line(
                from,
                message_id,
                Queued::Shell(line),
                "shell_accepted",
                "shell line",
            );
        }
        if parse_command(&line).is_some() {
            return self.classify_command(from, message_id, line);
        }
        self.queue_line(
            from,
            message_id,
            Queued::Message(text),
            "message_accepted",
            "message",
        )
    }

    /// The device slash gate: the one path a `/` line takes, whichever message carried it.
    fn classify_command(&self, from: &Sender, message_id: String, line: String) -> Handled {
        let Some(command) = parse_command(&line) else {
            return Handled::Rejected {
                message_id,
                reason: Reason::Malformed,
            };
        };
        if let Some(refusal) = command.device_refused() {
            // The name as typed, so an alias or a `/remote-control-*` row is echoed back as sent.
            let name = line[1..].split_whitespace().next().unwrap_or_default();
            return self.refused_command(from, &line, refusal.render(name));
        }
        let entry = match command {
            Command::Other { name, argument } => {
                if lock(&self.skills, "remote skill list").contains(&name) {
                    Queued::Skill {
                        raw: line.clone(),
                        name,
                        argument,
                    }
                } else if lock(&self.prompts, "remote prompt list").contains(&name) {
                    Queued::Command(line.clone())
                } else {
                    let reason = format!("unknown command /{name}");
                    return self.refused_command(from, &line, reason);
                }
            }
            _ => Queued::Command(line.clone()),
        };
        self.queue_line(from, message_id, entry, "message_accepted", "command")
    }
}

impl HostSession for RemoteSurface {
    fn client_message(&self, from: &Sender, _label: &str, message: ClientMsg) -> Handled {
        if self.is_closed() {
            return Handled::Notice {
                severity: Level::Warning,
                text: "remote control was turned off".to_string(),
            };
        }
        let sender = |id: &str| RemoteSender {
            node: from.clone(),
            message_id: id.to_string(),
        };
        match message {
            // `Prompt` is a message by its name: it stays plain text for the model whatever it
            // starts with, so an older client's `!` line never becomes execution it did not ask for.
            ClientMsg::Prompt { message_id, text } => self.queue_line(
                from,
                message_id,
                Queued::Message(text),
                "message_accepted",
                "message",
            ),
            ClientMsg::Slash { message_id, line } => {
                self.classify_command(from, message_id, line.trim().to_string())
            }
            ClientMsg::Line { message_id, text } => self.classify(from, message_id, text),
            ClientMsg::ApprovalAnswer { id, answer } => {
                let by = sender(&id.to_string());
                lock(&self.inputs, "device inputs").push_back(DeviceInput::Answer {
                    by,
                    id,
                    answer: DeviceAnswer::Approval {
                        choice: answer.choice,
                        feedback: answer.feedback,
                    },
                });
                self.wake();
                Handled::Silent
            }
            ClientMsg::QuestionReply {
                id,
                index,
                options,
                reply,
            } => {
                let by = sender(&id.to_string());
                lock(&self.inputs, "device inputs").push_back(DeviceInput::Answer {
                    by,
                    id,
                    answer: DeviceAnswer::Question {
                        index,
                        options,
                        reply,
                    },
                });
                self.wake();
                Handled::Silent
            }
            ClientMsg::Interrupt => {
                lock(&self.inputs, "device inputs")
                    .push_back(DeviceInput::Interrupt { from: from.clone() });
                self.wake();
                Handled::Silent
            }
            ClientMsg::AgentMessage {
                message_id,
                agent,
                text,
            } => {
                let by = sender(&message_id);
                lock(&self.inputs, "device inputs").push_back(DeviceInput::AgentMessage {
                    by,
                    agent,
                    text,
                });
                self.wake();
                Handled::Accepted { message_id }
            }
            ClientMsg::StopAgent { agent } => {
                lock(&self.inputs, "device inputs").push_back(DeviceInput::StopAgent {
                    from: from.clone(),
                    agent,
                });
                self.wake();
                Handled::Silent
            }
            ClientMsg::SetMode { message_id, mode } => {
                let by = sender(&message_id);
                lock(&self.inputs, "device inputs").push_back(DeviceInput::SetMode { by, mode });
                self.wake();
                Handled::Silent
            }
            // The server loop assembles these and calls `image_prompt`.
            ClientMsg::ImagePart { .. } | ClientMsg::ImagePrompt { .. } => Handled::Rejected {
                message_id: String::new(),
                reason: Reason::Malformed,
            },
            ClientMsg::Hello { .. } | ClientMsg::Ping | ClientMsg::Bye => Handled::Silent,
        }
    }

    fn image_prompt(
        &self,
        from: &Sender,
        _label: &str,
        message_id: String,
        text: String,
        images: Vec<Vec<u8>>,
    ) -> Handled {
        if self.is_closed() {
            return Handled::Notice {
                severity: Level::Warning,
                text: "remote control was turned off".to_string(),
            };
        }
        let Some(scratch) = self.state.scratch.as_ref() else {
            self.note(
                Level::Warning,
                "this session has no scratch directory for images".to_string(),
            );
            // A reply that names the message, or the device's images stay locked.
            return Handled::Rejected {
                message_id,
                reason: Reason::Closed,
            };
        };
        let mut kinds = Vec::with_capacity(images.len());
        for image in &images {
            match ImageMediaType::sniff(image) {
                Some(kind) => kinds.push(kind),
                None => {
                    return Handled::Rejected {
                        message_id,
                        reason: Reason::Malformed,
                    };
                }
            }
        }
        static NEXT_IMAGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or_default();
        let mut files: Vec<QueuedFile> = Vec::with_capacity(images.len());
        for (image, kind) in images.iter().zip(&kinds) {
            let n = NEXT_IMAGE.fetch_add(1, Ordering::Relaxed);
            let name = format!("remote-{stamp}-{n}.{}", kind.extension());
            let path = scratch.join(&name);
            let written = std::fs::create_dir_all(scratch).and_then(|()| {
                use std::io::Write as _;
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)?
                    .write_all(image)
            });
            if let Err(e) = written {
                remove_files(&files);
                self.note(
                    Level::Warning,
                    format!(
                        "could not save {name} in the session's scratch directory: {}",
                        fontaine_sdk::tools::error_chain::chain(&e)
                    ),
                );
                return Handled::Rejected {
                    message_id,
                    reason: Reason::Closed,
                };
            }
            files.push(QueuedFile {
                label: name,
                path,
                mime: kind.to_mime_type().to_string(),
                size: image.len() as u64,
            });
        }
        let size = text.len() + images.iter().map(Vec::len).sum::<usize>();
        let what = format!(
            "message with {} image{}",
            images.len(),
            if images.len() == 1 { "" } else { "s" }
        );
        self.queue_sized(
            from,
            message_id,
            Queued::Attached { text, files },
            size,
            "message_accepted",
            &what,
        )
    }

    fn confirm_pairing(&self, node: &Sender, label: &str, controller: bool) -> BoxFuture<bool> {
        let (reply, answer) = oneshot::channel();
        if self.is_closed() {
            return Box::pin(async { false });
        }
        let scope = *lock(&self.pending_scope, "pending binding scope");
        lock(&self.pairings, "pairing queue").push_back(PairingRequest {
            node: node.clone(),
            label: label.to_string(),
            controller,
            scope,
            reply,
        });
        self.wake();
        // Dropped by the server on a timeout or a client disconnect; the guard wakes the loop so
        // it sees the sender closed and closes the dialog with no reply.
        let _wake = WakeOnDrop(self.wake.clone());
        Box::pin(async move {
            let _wake = _wake;
            answer.await.unwrap_or(false)
        })
    }

    fn bind(
        &self,
        controller: &fontaine_remote::PublicKey,
        label: &str,
    ) -> Result<Bind, BindError> {
        let confirmed = lock(&self.confirmed_scopes, "confirmed binding scopes")
            .remove(&controller.to_string());
        let scope =
            confirmed.unwrap_or_else(|| *lock(&self.pending_scope, "pending binding scope"));
        let label = fontaine_remote::sanitize_label(label);
        let now = SystemClock.now_secs();
        let binding = HostBinding::mint(*controller, label, scope, now);
        let revoked: Revoked = match scope {
            BindingScope::Project => {
                let project = self
                    .context
                    .project
                    .clone()
                    .ok_or("the project's path cannot be resolved")?;
                self.project_revoked(binding.id, project)
            }
            BindingScope::Session => {
                let ids = self.session_ids.clone();
                let id = binding.id;
                Arc::new(move || !lock(&ids, "session bindings").contains(&id))
            }
        };
        Ok(Bind {
            host_label: self.context.host_label.clone(),
            project: self.context.project_label.clone(),
            project_path: self.context.project.clone().unwrap_or_default(),
            binding,
            revoked,
        })
    }

    fn bound(&self, bind: &Bind) -> Result<(), BindError> {
        let binding = &bind.binding;
        if binding.scope == BindingScope::Project {
            let project = self
                .context
                .project
                .clone()
                .ok_or("the project's path cannot be resolved")?;
            self.context.files.update_bindings(&mut |list| {
                list.replace(StoredBinding::new(&project, binding));
            })?;
        }
        self.record_bound(binding, bind.revoked.clone());
        let scope = binding.scope;
        self.audit(
            "binding_created",
            &format!(
                "binding {} for controller {} (\"{}\") was created with {} scope",
                binding.id,
                binding.controller,
                binding.controller_label,
                match scope {
                    BindingScope::Session => "session",
                    BindingScope::Project => "project",
                }
            ),
            Decision::Allow,
        );
        self.note(
            Level::Info,
            format!(
                "{} is bound as this session's controller",
                self.device_name(&binding.controller.to_string())
            ),
        );
        Ok(())
    }

    fn controller_state(&self, binding: &HostBinding, state: ControllerState) {
        let node = binding.controller.to_string();
        {
            let mut bound = lock(&self.bound, "bound controllers");
            let Some(entry) = bound.iter_mut().find(|b| b.id == binding.id) else {
                return;
            };
            let was_connected = entry.connected;
            entry.connected = state == ControllerState::Connected;
            entry.inert = state == ControllerState::Inert;
            if entry.inert {
                entry.replaced = entry.scope == BindingScope::Project
                    && matches!(
                        self.context.project.as_deref().map(|p| self.context.files.binding_for(p)),
                        Some(Ok(Some(newer))) if newer.id != binding.id
                    );
            }
            if was_connected == entry.connected && !entry.inert {
                return;
            }
        }
        match state {
            ControllerState::Connected => self.audit(
                "controller_connected",
                &format!("controller {node} connected for binding {}", binding.id),
                Decision::Allow,
            ),
            ControllerState::Waiting => self.audit(
                "controller_disconnected",
                &format!("controller {node} disconnected from binding {}", binding.id),
                Decision::Allow,
            ),
            ControllerState::Inert => {
                self.audit(
                    "binding_inert",
                    &format!("binding {} for controller {node} went inert", binding.id),
                    Decision::Deny,
                );
                let replaced = lock(&self.bound, "bound controllers")
                    .iter()
                    .find(|b| b.id == binding.id)
                    .is_some_and(|b| b.replaced);
                let label = self.device_name(&node);
                let revoked = lock(&self.bound, "bound controllers")
                    .iter()
                    .find(|b| b.id == binding.id)
                    .is_some_and(|b| (b.revoked)());
                let text = if replaced {
                    "this project's binding was replaced by a newer pairing; restart the session to use it".to_string()
                } else if revoked {
                    format!("the binding to {label} was removed")
                } else {
                    let command = match binding.scope {
                        BindingScope::Project => "/remote-control-project",
                        BindingScope::Session => "/remote-control-session",
                    };
                    format!("{label} no longer knows this binding; run {command} to pair again")
                };
                self.note(Level::Warning, text);
            }
        }
        self.wake();
    }

    fn paired(&self, node: &Sender, label: &str) {
        self.audit(
            "device_paired",
            &format!("device {node} (\"{label}\") was paired"),
            Decision::Allow,
        );
        self.note(
            Level::Info,
            format!(
                "device {} (\"{label}\") paired",
                fontaine_remote::short_node(node)
            ),
        );
    }

    fn attached(&self, node: &Sender, label: &str) {
        self.refresh_names();
        self.audit(
            "device_attached",
            &format!("device {node} (\"{label}\") attached"),
            Decision::Allow,
        );
        if self.state.afk_on() {
            self.hub.notice_to(
                node,
                Level::Info,
                "AFK mode is on: approvals and questions are being answered unattended on the host, so nothing will ask this device",
            );
        }
    }

    fn detached(&self, node: &Sender) {
        self.audit(
            "device_detached",
            &format!("device {node} detached"),
            Decision::Allow,
        );
    }

    fn refused(&self, reason: Reason, node: &Sender) {
        self.audit(
            "device_refused",
            &format!("device {node} was refused: {}", reason.as_str()),
            Decision::Deny,
        );
    }

    fn warn(&self, context: &str, error: &(dyn std::error::Error + 'static)) {
        self.note(
            Level::Warning,
            format!(
                "{context}: {}",
                fontaine_sdk::tools::error_chain::chain(error)
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_remote::{HubLimits, MemoryDeviceStore, PairedDevice};

    use crate::ui::test_support::{session_state, session_state_in};

    fn surface() -> (RemoteSurface, Steering) {
        let steering = Steering::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let hub = Hub::new(HubLimits::default(), Arc::new(InputWaker(tx.downgrade())));
        (
            RemoteSurface::new(
                steering.clone(),
                session_state(),
                tx.downgrade(),
                hub,
                Arc::new(MemoryDeviceStore::default()),
                BindingContext::unbound(),
            ),
            steering,
        )
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-rest";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0-rest";

    fn surface_with_scratch(scratch: Option<std::path::PathBuf>) -> (RemoteSurface, Steering) {
        let steering = Steering::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let hub = Hub::new(HubLimits::default(), Arc::new(InputWaker(tx.downgrade())));
        let dir = tempfile::tempdir().expect("a directory").keep();
        (
            RemoteSurface::new(
                steering.clone(),
                crate::ui::test_support::session_state_with_scratch(dir, scratch),
                tx.downgrade(),
                hub,
                Arc::new(MemoryDeviceStore::default()),
                BindingContext::unbound(),
            ),
            steering,
        )
    }

    fn files_in(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |entries| entries.count())
    }

    #[test]
    fn an_image_message_is_saved_in_scratch_and_queued_with_its_types() {
        let scratch = tempfile::tempdir().expect("a directory");
        let (surface, steering) = surface_with_scratch(Some(scratch.path().to_path_buf()));
        let handled = surface.image_prompt(
            &"node".to_string(),
            "phone",
            "m1".into(),
            "look".into(),
            vec![PNG.to_vec(), JPEG.to_vec()],
        );
        assert_eq!(
            handled,
            Handled::Accepted {
                message_id: "m1".into()
            }
        );
        let queued = steering.retract();
        let Queued::Attached { text, files } = &queued[0].entry else {
            panic!("an attached entry");
        };
        assert_eq!(text, "look");
        assert_eq!(files[0].mime, "image/png");
        assert_eq!(files[1].mime, "image/jpeg");
        assert_eq!(std::fs::read(&files[0].path).unwrap(), PNG);
        assert!(files[1].path.starts_with(scratch.path()));
        assert!(files[1].label.ends_with(".jpg"), "{}", files[1].label);
    }

    #[test]
    fn an_unknown_image_format_is_rejected_and_writes_nothing() {
        let scratch = tempfile::tempdir().expect("a directory");
        let (surface, steering) = surface_with_scratch(Some(scratch.path().to_path_buf()));
        let handled = surface.image_prompt(
            &"node".to_string(),
            "phone",
            "m1".into(),
            String::new(),
            vec![PNG.to_vec(), b"not an image".to_vec()],
        );
        assert_eq!(
            handled,
            Handled::Rejected {
                message_id: "m1".into(),
                reason: Reason::Malformed
            }
        );
        assert_eq!(files_in(scratch.path()), 0);
        assert_eq!(steering.queued_len(), 0);
    }

    #[test]
    fn a_session_without_scratch_says_so() {
        let (surface, _steering) = surface_with_scratch(None);
        let handled = surface.image_prompt(
            &"node".to_string(),
            "phone",
            "m1".into(),
            String::new(),
            vec![PNG.to_vec()],
        );
        assert_eq!(
            handled,
            Handled::Rejected {
                message_id: "m1".into(),
                reason: Reason::Closed
            }
        );
    }

    #[test]
    fn a_full_inbox_removes_the_files_it_wrote() {
        let scratch = tempfile::tempdir().expect("a directory");
        let (surface, steering) = surface_with_scratch(Some(scratch.path().to_path_buf()));
        for n in 0..fontaine_sdk::core::steering::MAX_REMOTE_QUEUED {
            let by = RemoteSender {
                node: "other".into(),
                message_id: n.to_string(),
            };
            steering
                .queue_remote(by, Queued::Message("x".into()))
                .unwrap();
        }
        let handled = surface.image_prompt(
            &"node".to_string(),
            "phone",
            "m1".into(),
            String::new(),
            vec![PNG.to_vec()],
        );
        assert_eq!(
            handled,
            Handled::Rejected {
                message_id: "m1".into(),
                reason: Reason::InboxFull
            }
        );
        assert_eq!(files_in(scratch.path()), 0);
    }

    #[test]
    fn attach_and_detach_are_audited_but_never_shown_in_the_transcript() {
        let dir = tempfile::tempdir().expect("a scratch directory");
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let hub = Hub::new(HubLimits::default(), Arc::new(InputWaker(tx.downgrade())));
        let surface = RemoteSurface::new(
            Steering::default(),
            session_state_in(dir.path().to_path_buf()),
            tx.downgrade(),
            hub,
            Arc::new(MemoryDeviceStore::default()),
            BindingContext::unbound(),
        );
        let node: Sender = "a064babf37c0ffee".into();
        surface
            .store
            .update(&mut |list| {
                list.upsert(PairedDevice {
                    node: node.clone(),
                    label: "Pixel 6a".into(),
                    paired_at: 1,
                    last_seen: 1,
                })
            })
            .expect("the in-memory store accepts the device");
        let stranger: Sender = "ffffffffffff0000".into();
        surface.attached(&node, "hello label");
        surface.detached(&node);
        surface.detached(&stranger);
        assert!(surface.take_notices().is_empty());
        let log = std::fs::read_dir(dir.path().join(fontaine_sdk::core::audit::AUDIT_DIR))
            .expect("the audit directory exists")
            .map(|entry| {
                std::fs::read_to_string(entry.expect("an audit entry").path())
                    .expect("the audit log reads")
            })
            .collect::<String>();
        assert!(log.contains("device a064babf37c0ffee (\\\"hello label\\\") attached"));
        assert!(log.contains("device a064babf37c0ffee detached"));
    }

    fn msg(text: &str) -> ClientMsg {
        ClientMsg::Prompt {
            message_id: "m".into(),
            text: text.into(),
        }
    }

    fn slash(line: &str) -> ClientMsg {
        ClientMsg::Slash {
            message_id: "s".into(),
            line: line.into(),
        }
    }

    fn line(text: &str) -> ClientMsg {
        ClientMsg::Line {
            message_id: "l".into(),
            text: text.into(),
        }
    }

    fn notice_text(handled: Handled) -> String {
        match handled {
            Handled::Notice { text, .. } => text,
            other => panic!("expected a notice, got {other:?}"),
        }
    }

    fn refusals(surface: &RemoteSurface) -> usize {
        surface
            .state
            .audit
            .read()
            .unwrap()
            .iter()
            .filter(|r| r.rule.as_deref() == Some("command_refused"))
            .count()
    }

    #[test]
    fn a_prompt_that_looks_like_a_command_or_a_shell_line_is_plain_text() {
        let (surface, steering) = surface();
        let node: Sender = "node".into();
        for line in ["/guardian-disable", "!rm -rf x", "y", "/remote on"] {
            assert!(matches!(
                surface.client_message(&node, "l", msg(line)),
                Handled::Accepted { .. }
            ));
        }
        let queued = steering.retract();
        assert_eq!(queued.len(), 4);
        assert!(queued.iter().all(|q| matches!(q.entry, Queued::Message(_))));
    }

    #[test]
    fn a_line_is_classified_like_the_terminal_does() {
        let (surface, steering) = surface();
        surface.set_skills(["review".to_string()]);
        surface.set_prompts(["mcp__server__prompt".to_string()]);
        let node: Sender = "node".into();
        for text in [
            "!ls",
            "  !ls -l  ",
            "/cost",
            "/review 1",
            "/mcp__server__prompt arg",
            "hello",
        ] {
            assert!(
                matches!(
                    surface.client_message(&node, "l", line(text)),
                    Handled::Accepted { .. }
                ),
                "{text}"
            );
        }
        let entries: Vec<Queued> = steering.retract().into_iter().map(|r| r.entry).collect();
        assert_eq!(entries[0], Queued::Shell("!ls".into()));
        assert_eq!(entries[1], Queued::Shell("!ls -l".into()));
        assert_eq!(entries[2], Queued::Command("/cost".into()));
        assert!(matches!(entries[3], Queued::Skill { .. }));
        assert_eq!(
            entries[4],
            Queued::Command("/mcp__server__prompt arg".into())
        );
        assert_eq!(entries[5], Queued::Message("hello".into()));
        let audit = surface.state.audit.read().unwrap();
        assert!(
            audit
                .iter()
                .any(|r| r.rule.as_deref() == Some("shell_accepted"))
        );
    }

    #[test]
    fn a_bare_bang_is_malformed() {
        let (surface, steering) = surface();
        for text in ["!", " ! "] {
            assert!(matches!(
                surface.client_message(&"n".into(), "l", line(text)),
                Handled::Rejected {
                    reason: Reason::Malformed,
                    ..
                }
            ));
        }
        assert!(steering.queued().is_empty());
    }

    #[test]
    fn a_line_command_that_a_device_may_not_run_or_that_is_unknown_is_refused_and_audited() {
        let (surface, steering) = surface();
        let node: Sender = "node".into();
        let text = notice_text(surface.client_message(&node, "l", line("/guardian-disable")));
        assert!(text.contains("host terminal"), "{text}");
        let text = notice_text(surface.client_message(&node, "l", line("/nope")));
        assert_eq!(text, "unknown command /nope");
        let text = notice_text(surface.client_message(&node, "l", line("/vim")));
        assert!(text.contains("the device's own terminal"), "{text}");
        assert!(steering.queued().is_empty());
        assert_eq!(refusals(&surface), 3);
    }

    #[test]
    fn a_picker_command_is_refused_with_its_tracking_issue() {
        let (surface, steering) = surface();
        let node: Sender = "node".into();
        for text in ["/model", "/model x"] {
            for message in [slash(text), line(text)] {
                let text = notice_text(surface.client_message(&node, "l", message));
                assert!(text.contains("(#905)"), "{text}");
            }
        }
        assert!(steering.queued().is_empty());
    }

    #[test]
    fn a_refused_command_never_reaches_the_queue_and_is_audited() {
        let (surface, steering) = surface();
        let node: Sender = "node".into();
        for line in [
            "/guardian-disable",
            "/guardian-enable",
            "/remote on",
            "/remote-control-session",
            "/remote-control-project",
            "/remote-inbox on",
            "/afk review",
            "/export x",
            "/theme dark",
            "/model x",
            "/nope",
        ] {
            let handled = surface.client_message(&node, "l", slash(line));
            assert!(
                matches!(handled, Handled::Notice { .. }),
                "{line}: {handled:?}"
            );
        }
        assert!(steering.queued().is_empty());
        let audit = surface.state.audit.read().unwrap();
        assert!(
            audit
                .iter()
                .filter(|r| r.rule.as_deref() == Some("command_refused"))
                .count()
                >= 11
        );
    }

    #[test]
    fn an_allowed_command_and_a_known_skill_queue_as_entries() {
        let (surface, steering) = surface();
        surface.set_skills(["review".to_string()]);
        let node: Sender = "node".into();
        assert!(matches!(
            surface.client_message(&node, "l", slash("/compact")),
            Handled::Accepted { .. }
        ));
        assert!(matches!(
            surface.client_message(&node, "l", slash("/review 42")),
            Handled::Accepted { .. }
        ));
        let entries: Vec<Queued> = steering.retract().into_iter().map(|r| r.entry).collect();
        assert!(matches!(entries[0], Queued::Command(_)));
        assert!(matches!(entries[1], Queued::Skill { .. }));
    }

    #[test]
    fn a_slash_line_that_is_not_a_command_is_malformed() {
        let (surface, _) = surface();
        assert!(matches!(
            surface.client_message(&"n".into(), "l", slash("hello")),
            Handled::Rejected {
                reason: Reason::Malformed,
                ..
            }
        ));
    }

    #[test]
    fn answers_and_interrupts_are_parked_for_the_loop_with_the_device_named() {
        let (surface, steering) = surface();
        let node: Sender = "device-node".into();
        surface.client_message(
            &node,
            "l",
            ClientMsg::ApprovalAnswer {
                id: 4,
                answer: fontaine_remote::WireAnswer {
                    choice: "allow once".into(),
                    feedback: None,
                },
            },
        );
        surface.client_message(&node, "l", ClientMsg::Interrupt);
        let inputs = surface.take_inputs();
        assert_eq!(inputs.len(), 2);
        let DeviceInput::Answer { by, id, .. } = &inputs[0] else {
            panic!("an answer");
        };
        assert_eq!(
            (by.node.as_str(), by.message_id.as_str(), *id),
            ("device-node", "4", 4)
        );
        assert!(matches!(inputs[1], DeviceInput::Interrupt { .. }));
        // A prompt sent while a dialog is open is queued like any other message.
        assert!(steering.queued().is_empty());
    }

    #[test]
    fn agent_messages_and_stops_are_queued_as_inputs_and_never_as_main_prompts() {
        let (surface, steering) = surface();
        let node: Sender = "device-node".into();
        let handled = surface.client_message(
            &node,
            "l",
            ClientMsg::AgentMessage {
                message_id: "am1".into(),
                agent: "agent-1".into(),
                text: "go on".into(),
            },
        );
        assert!(matches!(handled, Handled::Accepted { message_id } if message_id == "am1"));
        surface.client_message(
            &node,
            "l",
            ClientMsg::StopAgent {
                agent: "agent-1".into(),
            },
        );
        let inputs = surface.take_inputs();
        assert_eq!(inputs.len(), 2);
        let DeviceInput::AgentMessage { by, agent, text } = &inputs[0] else {
            panic!("an agent message");
        };
        assert_eq!(
            (
                by.node.as_str(),
                by.message_id.as_str(),
                agent.as_str(),
                text.as_str()
            ),
            ("device-node", "am1", "agent-1", "go on")
        );
        assert!(matches!(&inputs[1], DeviceInput::StopAgent { agent, .. } if agent == "agent-1"));
        assert!(steering.queued().is_empty());
    }

    #[test]
    fn a_set_mode_is_queued_as_an_input_with_its_sender() {
        let (surface, steering) = surface();
        let handled = surface.client_message(
            &"device-node".into(),
            "l",
            ClientMsg::SetMode {
                message_id: "sm1".into(),
                mode: "auto".into(),
            },
        );
        assert!(matches!(handled, Handled::Silent));
        let inputs = surface.take_inputs();
        let [DeviceInput::SetMode { by, mode }] = inputs.as_slice() else {
            panic!("one set-mode input");
        };
        assert_eq!(
            (by.node.as_str(), by.message_id.as_str(), mode.as_str()),
            ("device-node", "sm1", "auto")
        );
        assert!(steering.queued().is_empty());
    }

    #[test]
    fn a_closed_surface_refuses_agent_messages_and_stops() {
        let (surface, _) = surface();
        surface.close();
        for message in [
            ClientMsg::AgentMessage {
                message_id: "m".into(),
                agent: "a".into(),
                text: "x".into(),
            },
            ClientMsg::StopAgent { agent: "a".into() },
            ClientMsg::SetMode {
                message_id: "m".into(),
                mode: "auto".into(),
            },
        ] {
            let handled = surface.client_message(&"n".into(), "l", message);
            assert!(matches!(handled, Handled::Notice { .. }));
        }
        assert!(surface.take_inputs().is_empty());
    }

    #[tokio::test]
    async fn a_pairing_waits_for_the_host_and_a_dropped_future_cancels_it() {
        let (surface, _) = surface();
        let answered = surface.confirm_pairing(&"n1".into(), "laptop", false);
        let request = surface.take_pairing().expect("a pairing request");
        assert_eq!(
            (request.node.as_str(), request.label.as_str()),
            ("n1", "laptop")
        );
        request.reply.send(true).unwrap();
        assert!(answered.await);

        let abandoned = surface.confirm_pairing(&"n2".into(), "phone", false);
        drop(abandoned);
        assert!(surface.take_pairing().is_none());
    }
}
