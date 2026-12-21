use std::sync::Arc;
use std::time::Duration;

use std::collections::HashMap;
use std::sync::Mutex;

use iroh::address_lookup::MemoryLookup;
use iroh::endpoint::{Connection, Incoming, RecvStream, SendStream, presets};
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, RelayMode, SecretKey};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::binding::{BindingId, HostBinding};
use crate::dialer::{ControllerDialer, DialError, DialTiming};
use crate::hub::{Close, Hub, Next, Registration};
use crate::inbox::{Clock, MintError, Pairing};
use crate::paired::{DeviceStore, PairedDevice, fresh_key};
use crate::protocol::{
    ALPN, Auth, CLIENT_FRAME_CAP, ClientMsg, FrameError, HostMsg, Level, MAX_FEEDBACK_BYTES,
    MAX_MESSAGE_BYTES, MAX_MESSAGE_ID_BYTES, Reason, Sender, Wait, encode_frame, parse_client,
    parse_hello, read_frame, sanitize_label, write_body, write_frame,
};
use crate::session::{ControllerState, Handled, HostSession, Revoked};
use crate::ticket::Ticket;
use crate::upload::{self, Upload};

pub(crate) const MAX_CONNECTIONS: usize = 32;
const ONLINE_WAIT: Duration = Duration::from_secs(5);
/// Both sides ping this often; a side that has heard nothing for `IDLE_LIMIT` calls the
/// connection lost.
pub const KEEPALIVE: Duration = Duration::from_secs(15);
pub const IDLE_LIMIT: Duration = Duration::from_secs(45);
pub(crate) const WRITE_LIMIT: Duration = Duration::from_secs(30);
/// How long the person at the host has to confirm a pairing, by default.
pub const PAIRING_TIMEOUT: Duration = Duration::from_secs(60);
const STREAM_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const LINGER: Duration = Duration::from_secs(2);
const DRAIN_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub enum ServerError {
    Bind(iroh::endpoint::BindError),
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServerError::Bind(_) => f.write_str("could not open the network endpoint"),
        }
    }
}

impl std::error::Error for ServerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ServerError::Bind(e) => Some(e),
        }
    }
}

/// The endpoint found no home relay in time. The ticket names the host by id or by relay, so a
/// device most likely cannot reach it, and nothing else at the host would say so.
#[derive(Debug)]
struct Offline;

impl std::fmt::Display for Offline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "a device will probably not be able to connect; check the network, and that no firewall blocks fontaine (UDP included)",
        )
    }
}

impl std::error::Error for Offline {}

pub struct ServerConfig {
    /// The terminal devices that attached to this endpoint; in memory, since the endpoint's key
    /// dies with it.
    pub store: Arc<dyn DeviceStore>,
    /// The endpoint's key, fresh for each remote-control endpoint.
    pub key: SecretKey,
    pub session: Arc<dyn HostSession>,
    pub hub: Arc<Hub>,
    pub clock: Arc<dyn Clock>,
    pub relay: RelayMode,
    /// Overrides the relay trust store, for a relay with a self-signed certificate.
    pub ca_tls: Option<CaTlsConfig>,
    /// Address lookup the endpoint resolves controllers through, for tests that run no relay.
    pub address_lookup: Option<MemoryLookup>,
    /// How long the person at the host has to confirm a pairing.
    pub pairing_timeout: Duration,
    /// How long a new connection has to open its first stream.
    pub stream_timeout: Duration,
    /// Timing of the dials out to a bound controller.
    pub dial: DialTiming,
}

impl ServerConfig {
    pub fn new(
        store: Arc<dyn DeviceStore>,
        session: Arc<dyn HostSession>,
        hub: Arc<Hub>,
        clock: Arc<dyn Clock>,
        relay: RelayMode,
    ) -> ServerConfig {
        ServerConfig {
            store,
            key: SecretKey::from_bytes(&fresh_key()),
            session,
            hub,
            clock,
            relay,
            ca_tls: None,
            address_lookup: None,
            pairing_timeout: PAIRING_TIMEOUT,
            stream_timeout: STREAM_TIMEOUT,
            dial: DialTiming::default(),
        }
    }
}

pub(crate) struct Shared {
    pub(crate) store: Arc<dyn DeviceStore>,
    pub(crate) session: Arc<dyn HostSession>,
    pub(crate) hub: Arc<Hub>,
    pairing: Pairing,
    pairing_timeout: Duration,
    stream_timeout: Duration,
    pub(crate) dial: DialTiming,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) endpoint: Endpoint,
    /// Whether the endpoint can find a peer by node id alone, which a controller binding needs.
    pub(crate) lookup: bool,
    pub(crate) dialers: Mutex<HashMap<BindingId, ControllerDialer>>,
}

/// One live endpoint for one session. Its key is fresh and in memory, so a restart is a new
/// node id; only a binding, which the session dials out of, outlives it.
pub struct RemoteServer {
    endpoint: Endpoint,
    shared: Arc<Shared>,
    relay: RelayMode,
    closing: watch::Sender<bool>,
    accept_loop: JoinHandle<()>,
}

impl RemoteServer {
    pub async fn start(config: ServerConfig) -> Result<RemoteServer, ServerError> {
        let key = config.key;
        let relayed = !matches!(config.relay, RelayMode::Disabled);
        let relay = config.relay.clone();
        // Only the default relay mode publishes the host's node id and home relay to iroh's
        // address-lookup service, which is what lets an id-only ticket resolve.
        let builder = match config.relay {
            RelayMode::Default => Endpoint::builder(presets::N0).relay_mode(RelayMode::Default),
            other => Endpoint::builder(presets::Minimal).relay_mode(other),
        };
        let mut builder = builder.secret_key(key).alpns(vec![ALPN.to_vec()]);
        if let Some(ca_tls) = config.ca_tls {
            builder = builder.ca_tls_config(ca_tls);
        }
        if let Some(lookup) = config.address_lookup {
            builder = builder.address_lookup(lookup);
        }
        let endpoint = builder.bind().await.map_err(ServerError::Bind)?;
        let lookup = endpoint
            .address_lookup()
            .is_ok_and(|services| !services.is_empty());
        if relayed {
            // A relay that cannot be reached leaves a direct-only ticket rather than a hang.
            if tokio::time::timeout(ONLINE_WAIT, endpoint.online())
                .await
                .is_err()
            {
                config.session.warn(
                    &format!(
                        "remote control could not reach its relay server within {}s",
                        ONLINE_WAIT.as_secs()
                    ),
                    &Offline,
                );
            }
        }
        let shared = Arc::new(Shared {
            store: config.store,
            session: config.session,
            hub: config.hub,
            pairing: Pairing::new(config.clock.clone()),
            pairing_timeout: config.pairing_timeout,
            stream_timeout: config.stream_timeout,
            dial: config.dial,
            clock: config.clock,
            endpoint: endpoint.clone(),
            lookup,
            dialers: Mutex::new(HashMap::new()),
        });
        let (closing, closed) = watch::channel(false);
        let accept_loop = tokio::spawn(accept_loop(endpoint.clone(), shared.clone(), closed));
        Ok(RemoteServer {
            endpoint,
            relay,
            shared,
            closing,
            accept_loop,
        })
    }

    pub fn node_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    /// Mints a ticket for the current addresses, revoking the previous one.
    pub fn mint_ticket(&self, ttl: Duration) -> Result<Ticket, MintError> {
        let minted = self.shared.pairing.mint(ttl)?;
        let mut addr = self.endpoint.addr();
        // Every address in the ticket costs QR rows. The default relay publishes the host to
        // address lookup, which the device queries, so the id alone finds it; another relay is
        // not published, so its URL stays and the direct addresses go.
        trim_addrs(&mut addr, &self.relay);
        Ok(Ticket::new(addr, minted.secret, minted.expires_at))
    }

    pub fn has_live_ticket(&self) -> bool {
        self.shared.pairing.has_live_ticket()
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.shared.hub
    }

    /// Closes a device's live connection, as `/remote revoke` does after removing its entry.
    pub fn revoke(&self, node: &str) -> bool {
        self.shared
            .hub
            .close_device(node, Close::Reject(Reason::Revoked))
    }

    /// Starts dialing the binding's controller, replacing a dialer for the same controller.
    /// `revoked` ends the dialer and its connections once it turns true.
    pub fn start_dialer(&self, binding: HostBinding, revoked: Revoked) -> Result<(), DialError> {
        self.shared.start_dialer(binding, revoked)
    }

    /// Stops a binding's dialer and closes its connection; whether it was running.
    pub fn stop_dialer(&self, id: &BindingId) -> bool {
        self.shared.stop_dialer(id)
    }

    pub fn dialers(&self) -> Vec<(BindingId, ControllerState)> {
        self.shared.dialer_states()
    }

    /// Says goodbye to every device, stops accepting and closes the endpoint.
    pub async fn shutdown(self) {
        self.shared.pairing.close();
        self.shared.hub.close_all(Close::Bye);
        let drained = async {
            while self.shared.hub.device_count() > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let _ = tokio::time::timeout(DRAIN_WAIT, drained).await;
        self.shared.stop_all_dialers();
        let _ = self.closing.send(true);
        self.accept_loop.abort();
        self.endpoint.close().await;
    }
}

fn trim_addrs(addr: &mut iroh::EndpointAddr, relay: &RelayMode) {
    match relay {
        RelayMode::Default => addr.addrs.clear(),
        RelayMode::Disabled => {}
        _ => addr.addrs.retain(|a| a.is_relay()),
    }
}

async fn accept_loop(endpoint: Endpoint, shared: Arc<Shared>, closed: watch::Receiver<bool>) {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    while let Some(incoming) = endpoint.accept().await {
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            // Over the connection cap: refuse rather than queue stranger traffic.
            incoming.refuse();
            continue;
        };
        let shared = shared.clone();
        let closed = closed.clone();
        tokio::spawn(async move {
            serve(incoming, shared, closed).await;
            drop(permit);
        });
    }
}

async fn serve(incoming: Incoming, shared: Arc<Shared>, mut closed: watch::Receiver<bool>) {
    let Ok(connection) = incoming.await else {
        return;
    };
    let from: Sender = connection.remote_id().to_string();
    tokio::select! {
        () = connect(&connection, &shared, &from) => {}
        _ = closed.wait_for(|closed| *closed) => {}
    }
    connection.close(0u32.into(), b"done");
}

/// The text a device calls itself: shown to the person at the host, so control characters and
/// excess length go.
pub(crate) fn clean_label(label: &str) -> String {
    let cleaned = sanitize_label(label);
    if cleaned.is_empty() {
        "unnamed device".to_string()
    } else {
        cleaned
    }
}

async fn reject(
    send: &mut SendStream,
    connection: &Connection,
    shared: &Shared,
    from: &Sender,
    reason: Reason,
) {
    shared.session.refused(reason, from);
    if write_frame(send, &HostMsg::Rejected { reason })
        .await
        .is_ok()
    {
        let _ = send.finish();
        // The rejection is acknowledged once the client closes; a client that never does is cut off.
        let _ = tokio::time::timeout(LINGER, connection.closed()).await;
    }
}

async fn connect(connection: &Connection, shared: &Arc<Shared>, from: &Sender) {
    // iroh keep-alives hold an idle connection open, so a peer that never opens a stream would
    // otherwise pin its connection slot for good.
    let Ok(Ok((mut send, mut recv))) =
        tokio::time::timeout(shared.stream_timeout, connection.accept_bi()).await
    else {
        return;
    };
    let hello = match read_frame(&mut recv, CLIENT_FRAME_CAP, Wait::Whole).await {
        Ok(body) => parse_hello(&body),
        Err(FrameError::TooLarge) => Err(Reason::TooLarge),
        Err(_) => return,
    };
    let (label, auth) = match hello {
        Ok(ClientMsg::Hello { label, auth, .. }) => (clean_label(&label), auth),
        Ok(_) => return reject(&mut send, connection, shared, from, Reason::Malformed).await,
        Err(reason) => return reject(&mut send, connection, shared, from, reason).await,
    };
    let resume = match auth {
        Auth::Pair { secret, controller } => {
            if let Err(reason) = shared.pairing.verify(from, &secret) {
                return reject(&mut send, connection, shared, from, reason).await;
            }
            if controller && !shared.lookup {
                shared.session.warn(
                    "a device tried to pair as a controller",
                    &crate::dialer::DialError::NoAddressLookup,
                );
                return reject(
                    &mut send,
                    connection,
                    shared,
                    from,
                    Reason::ControllerNeedsRelay,
                )
                .await;
            }
            // The secret is spent whatever the person says; it authorizes nothing by itself.
            let confirm = shared.session.confirm_pairing(from, &label, controller);
            let verdict = tokio::select! {
                answered = tokio::time::timeout(shared.pairing_timeout, confirm) => match answered {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(Reason::PairingDeclined),
                    Err(_) => Err(Reason::PairingTimeout),
                },
                // A client that went away closes the host's dialog with no reply.
                _ = connection.closed() => return,
            };
            if let Err(reason) = verdict {
                return reject(&mut send, connection, shared, from, reason).await;
            }
            if controller {
                return bind_controller(&mut send, connection, shared, from, &label).await;
            }
            let now = shared.clock.now_secs();
            let device = PairedDevice {
                node: from.clone(),
                label: label.clone(),
                paired_at: now,
                last_seen: now,
            };
            if let Err(e) = shared.store.update(&mut |list| list.upsert(device.clone())) {
                shared
                    .session
                    .warn(&format!("could not store the pairing of device {from}"), &e);
                return reject(&mut send, connection, shared, from, Reason::Closed).await;
            }
            shared.session.paired(from, &label);
            if write_frame(&mut send, &HostMsg::Paired).await.is_err() {
                return;
            }
            None
        }
        Auth::Resume { epoch, last_seq } => {
            match shared.store.devices() {
                Ok(list) if list.contains(from) => {}
                Ok(_) => {
                    let reason = shared.pairing.unpaired(from);
                    return reject(&mut send, connection, shared, from, reason).await;
                }
                Err(e) => {
                    shared.session.warn("could not read the paired devices", &e);
                    return reject(&mut send, connection, shared, from, Reason::NotPaired).await;
                }
            }
            epoch.zip(last_seq)
        }
    };
    let now = shared.clock.now_secs();
    if let Err(e) = shared.store.update(&mut |list| list.touch(from, now)) {
        shared.session.warn(
            &format!("could not record when device {from} was last seen"),
            &e,
        );
    }
    let revoked: Revoked = {
        let shared = shared.clone();
        let from = from.clone();
        Arc::new(move || revoked_from_store(&shared, &from))
    };
    let served = serve_device(
        connection, shared, from, &label, resume, &mut send, recv, &revoked,
    )
    .await;
    if matches!(served, Served::Refused) {
        reject(&mut send, connection, shared, from, Reason::Closed).await;
    }
}

/// A confirmed controller pairing: the host mints and keeps the binding, tells the controller
/// its public half, and dials it from then on. The pairing connection ends here.
async fn bind_controller(
    send: &mut SendStream,
    connection: &Connection,
    shared: &Arc<Shared>,
    from: &Sender,
    label: &str,
) {
    let bound = match shared.session.bind(&connection.remote_id(), label) {
        Ok(bound) => bound,
        Err(e) => {
            shared.session.warn(
                &format!("could not store the binding for device {from}"),
                e.as_ref(),
            );
            return reject(send, connection, shared, from, Reason::Closed).await;
        }
    };
    let reply = HostMsg::Bound {
        id: bound.binding.id,
        public_key: bound.binding.public_key(),
        host_label: bound.host_label.clone(),
        project: bound.project.clone(),
        project_path: bound.project_path.clone(),
        scope: bound.binding.scope,
    };
    if write_frame(send, &reply).await.is_err() {
        return;
    }
    let _ = write_frame(send, &HostMsg::Bye).await;
    let _ = send.finish();
    // A write only buffers locally: commit only once the controller has acknowledged the whole
    // stream, so an app that left mid-pairing leaves no binding behind.
    if !matches!(
        tokio::time::timeout(LINGER, send.stopped()).await,
        Ok(Ok(None))
    ) {
        return;
    }
    if let Err(e) = shared.session.bound(&bound) {
        shared.session.warn(
            &format!("could not store the binding for device {from}"),
            e.as_ref(),
        );
    } else if let Err(e) = shared.start_dialer(bound.binding, bound.revoked) {
        shared
            .session
            .warn("could not start dialing the new controller", &e);
    }
    let _ = tokio::time::timeout(LINGER, connection.closed()).await;
}

/// How a served connection ended.
pub(crate) enum Served {
    /// The hub took no registration: remote control is closing.
    Refused,
    Ended,
}

/// Everything after a device is let in: register, tell the session, run the frame loop. Shared by
/// the listener and the dialer so the frame and keepalive logic exists once.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn serve_device(
    connection: &Connection,
    shared: &Shared,
    from: &Sender,
    label: &str,
    resume: Option<(u64, u64)>,
    send: &mut SendStream,
    recv: RecvStream,
    revoked: &Revoked,
) -> Served {
    let Some(registration) = shared.hub.register(from, label, resume) else {
        return Served::Refused;
    };
    shared.session.attached(from, label);
    run(
        connection,
        shared,
        from,
        label,
        &registration,
        send,
        recv,
        revoked,
    )
    .await;
    shared.session.detached(from);
    Served::Ended
}

/// Whether the device's entry is gone from the paired list. A list that cannot be read cannot
/// vouch for the device either, so that counts as gone.
fn revoked_from_store(shared: &Shared, from: &Sender) -> bool {
    match shared.store.devices() {
        Ok(list) => !list.contains(from),
        Err(e) => {
            shared.session.warn(
                &format!("could not read the paired devices, so device {from} was disconnected"),
                &e,
            );
            true
        }
    }
}

async fn write_limited(send: &mut SendStream, frame: &[u8]) -> bool {
    matches!(
        tokio::time::timeout(WRITE_LIMIT, write_body(send, frame)).await,
        Ok(Ok(()))
    )
}

/// Turns what the session decided about a device's message into what that device is told.
fn tell(registration: &Registration, handled: Handled) {
    let message = match handled {
        Handled::Accepted { message_id } => HostMsg::Accepted { message_id },
        Handled::Rejected { message_id, reason } => HostMsg::PromptRejected { message_id, reason },
        Handled::Notice { severity, text } => HostMsg::Notice { severity, text },
        Handled::Silent => return,
    };
    registration.queue.push(encode_frame(&message));
}

enum Wire {
    Message(ClientMsg),
    Bad(Reason),
}

async fn read_client(recv: &mut RecvStream, out: mpsc::Sender<Wire>) {
    loop {
        let wire = match read_frame(recv, CLIENT_FRAME_CAP, Wait::Body).await {
            Ok(body) => match parse_client(&body) {
                Ok(message) => Wire::Message(message),
                Err(reason) => Wire::Bad(reason),
            },
            Err(FrameError::TooLarge) => Wire::Bad(Reason::TooLarge),
            Err(_) => return,
        };
        let stop = matches!(wire, Wire::Bad(_));
        if out.send(wire).await.is_err() || stop {
            return;
        }
    }
}

/// Checks what the crate can check of a device's message before the session sees it.
fn precheck(message: &ClientMsg) -> Result<(), (String, Reason)> {
    let line = match message {
        ClientMsg::Prompt { message_id, text } => Some((message_id, text.as_str())),
        ClientMsg::Slash { message_id, line } => Some((message_id, line.as_str())),
        ClientMsg::Line { message_id, text } => Some((message_id, text.as_str())),
        ClientMsg::AgentMessage {
            message_id,
            agent,
            text,
        } => {
            if agent.is_empty() || agent.len() > MAX_MESSAGE_ID_BYTES {
                return Err((message_id.clone(), Reason::Malformed));
            }
            Some((message_id, text.as_str()))
        }
        ClientMsg::StopAgent { agent } => {
            if agent.is_empty() || agent.len() > MAX_MESSAGE_ID_BYTES {
                return Err((String::new(), Reason::Malformed));
            }
            None
        }
        ClientMsg::SetMode { message_id, mode } => {
            if message_id.is_empty()
                || message_id.len() > MAX_MESSAGE_ID_BYTES
                || mode.is_empty()
                || mode.len() > MAX_MESSAGE_ID_BYTES
            {
                return Err((message_id.clone(), Reason::Malformed));
            }
            None
        }
        _ => None,
    };
    let Some((id, text)) = line else {
        return Ok(());
    };
    if id.is_empty() || id.len() > MAX_MESSAGE_ID_BYTES || text.trim().is_empty() {
        return Err((id.clone(), Reason::Malformed));
    }
    if text.len() > MAX_MESSAGE_BYTES {
        return Err((id.clone(), Reason::TooLarge));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run(
    connection: &Connection,
    shared: &Shared,
    from: &Sender,
    label: &str,
    registration: &Registration,
    send: &mut SendStream,
    mut recv: RecvStream,
    revoked: &Revoked,
) {
    // The first frame tells the device it is attached, whether or not anything is to replay.
    registration.queue.push(encode_frame(&HostMsg::Ping));
    let (wire_tx, mut wire_rx) = mpsc::channel(32);
    let reader = tokio::spawn(async move { read_client(&mut recv, wire_tx).await });
    let mut keepalive = tokio::time::interval(KEEPALIVE);
    keepalive.reset();
    let mut last_heard = Instant::now();
    let mut upload: Option<Upload> = None;
    loop {
        match registration.queue.take() {
            Next::Frames(frames) => {
                for frame in frames {
                    if !write_limited(send, &frame).await {
                        reader.abort();
                        return;
                    }
                }
                continue;
            }
            Next::Closed(how) => {
                match how {
                    Close::Reject(reason) => {
                        shared.session.refused(reason, from);
                        let _ = write_frame(send, &HostMsg::Rejected { reason }).await;
                    }
                    Close::Bye => {
                        let _ = write_frame(send, &HostMsg::Bye).await;
                    }
                    Close::Overflow => {}
                }
                let _ = send.finish();
                let _ = tokio::time::timeout(LINGER, connection.closed()).await;
                reader.abort();
                return;
            }
            Next::Empty => {}
        }
        tokio::select! {
            () = registration.queue.wait() => {}
            wire = wire_rx.recv() => {
                let Some(wire) = wire else {
                    return;
                };
                last_heard = Instant::now();
                if revoked() {
                    registration.queue.close(Close::Reject(Reason::Revoked));
                    continue;
                }
                match wire {
                    Wire::Message(ClientMsg::Bye) => {
                        reader.abort();
                        return;
                    }
                    Wire::Bad(reason) => registration.queue.close(Close::Reject(reason)),
                    Wire::Message(ClientMsg::ImagePart { message_id, image, offset, total, data }) => {
                        if let Err((message_id, reason)) =
                            upload::part(&mut upload, &message_id, image, offset, total, &data)
                        {
                            tell(registration, Handled::Rejected { message_id, reason });
                        }
                    }
                    Wire::Message(ClientMsg::ImagePrompt { message_id, text, images }) => {
                        match upload::prompt(&mut upload, &message_id, &text, images) {
                            upload::Prompt::Ready(images) => tell(
                                registration,
                                shared.session.image_prompt(from, label, message_id, text, images),
                            ),
                            upload::Prompt::Refused((message_id, reason)) => {
                                tell(registration, Handled::Rejected { message_id, reason });
                            }
                            upload::Prompt::Dropped => {}
                        }
                    }
                    Wire::Message(message) => dispatch(shared, registration, from, label, message),
                }
            }
            _ = keepalive.tick() => {
                if last_heard.elapsed() >= IDLE_LIMIT {
                    reader.abort();
                    return;
                }
                if revoked() {
                    registration.queue.close(Close::Reject(Reason::Revoked));
                    continue;
                }
                registration.queue.push(encode_frame(&HostMsg::Ping));
            }
        }
    }
}

fn dispatch(
    shared: &Shared,
    registration: &Registration,
    from: &Sender,
    label: &str,
    message: ClientMsg,
) {
    match &message {
        ClientMsg::Hello { .. } => {
            registration.queue.close(Close::Reject(Reason::Malformed));
            return;
        }
        ClientMsg::Ping => return,
        ClientMsg::ApprovalAnswer { answer, .. }
            if answer
                .feedback
                .as_ref()
                .is_some_and(|f| f.len() > MAX_FEEDBACK_BYTES) =>
        {
            tell(
                registration,
                Handled::Notice {
                    severity: Level::Warning,
                    text: format!("deny feedback is capped at {MAX_FEEDBACK_BYTES} bytes"),
                },
            );
            return;
        }
        _ => {}
    }
    if let Err((message_id, reason)) = precheck(&message) {
        tell(registration, Handled::Rejected { message_id, reason });
        return;
    }
    tell(
        registration,
        shared.session.client_message(from, label, message),
    );
}

#[cfg(test)]
mod precheck_tests {
    use super::*;

    fn agent_message(message_id: &str, agent: &str, text: &str) -> ClientMsg {
        ClientMsg::AgentMessage {
            message_id: message_id.into(),
            agent: agent.into(),
            text: text.into(),
        }
    }

    #[test]
    fn an_agent_message_is_checked_like_a_prompt() {
        assert!(precheck(&agent_message("m", "a", "go")).is_ok());
        assert_eq!(
            precheck(&agent_message("m", "a", "  ")).unwrap_err().1,
            Reason::Malformed
        );
        assert_eq!(
            precheck(&agent_message("", "a", "go")).unwrap_err().1,
            Reason::Malformed
        );
        assert_eq!(
            precheck(&agent_message("m", "", "go")).unwrap_err().1,
            Reason::Malformed
        );
        let long = "x".repeat(MAX_MESSAGE_BYTES + 1);
        assert_eq!(
            precheck(&agent_message("m", "a", &long)).unwrap_err().1,
            Reason::TooLarge
        );
    }

    #[test]
    fn a_line_is_checked_like_a_prompt() {
        let line = |id: &str, text: &str| ClientMsg::Line {
            message_id: id.into(),
            text: text.into(),
        };
        assert!(precheck(&line("m", "!ls")).is_ok());
        assert_eq!(precheck(&line("", "!ls")).unwrap_err().1, Reason::Malformed);
        assert_eq!(precheck(&line("m", "  ")).unwrap_err().1, Reason::Malformed);
        let long = "x".repeat(MAX_MESSAGE_BYTES + 1);
        assert_eq!(precheck(&line("m", &long)).unwrap_err().1, Reason::TooLarge);
    }

    #[test]
    fn a_set_mode_needs_an_id_and_a_mode_of_sane_length() {
        let set = |id: &str, mode: &str| ClientMsg::SetMode {
            message_id: id.into(),
            mode: mode.into(),
        };
        let long = "x".repeat(MAX_MESSAGE_ID_BYTES + 1);
        assert!(precheck(&set("m", "auto")).is_ok());
        for bad in [
            set("m", ""),
            set("m", &long),
            set("", "auto"),
            set(&long, "auto"),
        ] {
            assert_eq!(precheck(&bad).unwrap_err().1, Reason::Malformed);
        }
    }

    #[test]
    fn a_stop_needs_an_agent_id_of_sane_length() {
        let stop = |agent: &str| ClientMsg::StopAgent {
            agent: agent.into(),
        };
        assert!(precheck(&stop("a1")).is_ok());
        assert_eq!(precheck(&stop("")).unwrap_err().1, Reason::Malformed);
        let long = "x".repeat(MAX_MESSAGE_ID_BYTES + 1);
        assert_eq!(precheck(&stop(&long)).unwrap_err().1, Reason::Malformed);
    }
}

#[cfg(test)]
mod trim_tests {
    use iroh::EndpointAddr;

    use super::*;

    fn full() -> EndpointAddr {
        EndpointAddr::new(SecretKey::from_bytes(&[7; 32]).public())
            .with_relay_url("https://relay.example./".parse().unwrap())
            .with_ip_addr("192.168.1.20:51234".parse().unwrap())
    }

    #[test]
    fn the_default_relay_keeps_only_the_id() {
        let mut addr = full();
        trim_addrs(&mut addr, &RelayMode::Default);
        assert!(addr.addrs.is_empty());
    }

    #[test]
    fn a_disabled_relay_keeps_the_direct_addresses() {
        let mut addr = full();
        trim_addrs(&mut addr, &RelayMode::Disabled);
        assert_eq!(addr.addrs.len(), 2);
    }

    #[test]
    fn a_custom_relay_keeps_only_its_url() {
        let mut addr = full();
        trim_addrs(&mut addr, &RelayMode::Staging);
        assert_eq!(addr.addrs.len(), 1);
        assert!(addr.addrs.iter().all(|a| a.is_relay()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_label_becomes_unnamed_device() {
        assert_eq!(clean_label(" \u{7}\n "), "unnamed device");
        assert_eq!(clean_label("Pixel 6a"), "Pixel 6a");
    }
}
