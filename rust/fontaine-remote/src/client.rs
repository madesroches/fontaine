//! The attaching side: connects to a host with a ticket or by a stored node id, pairs when it has
//! a ticket, and keeps the connection up with `Resume` while the caller reads events and sends
//! input. It runs no session and loads no credentials.

use std::sync::Arc;
use std::time::Duration;

use data_encoding::BASE32_NOPAD;
use iroh::address_lookup::{DnsAddressLookup, PkarrResolver};
use iroh::endpoint::presets;
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::binding::ControllerBinding;
use crate::link::{Ended, Frame, Link, Progress, next_frame, pump};
use crate::mirror::RemoteEvent;
use crate::paired::ClientStore;
use crate::protocol::{
    Auth, ClientMsg, HostMsg, Level, MAX_MESSAGE_BYTES, Reason, VERSION, sanitize_label,
    write_frame,
};
use crate::ticket::Ticket;

const FIRST_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(15);
/// How long a connection attempt may take to reach the host and have its stream accepted.
const CONNECT_LIMIT: Duration = Duration::from_secs(20);
/// The host gives its person this long to confirm a pairing, plus the time to get there.
pub const PAIRING_WINDOW: Duration = Duration::from_secs(75);
const MESSAGE_WAIT: Duration = Duration::from_secs(20);

pub enum Target {
    /// The ticket carries the address and the pairing secret.
    Ticket(Box<Ticket>),
}

pub struct AttachOptions {
    /// What this device calls itself; the person at the host reads it when confirming.
    pub label: String,
    /// `None` takes the ticket's own relay or lack of one.
    pub relay: Option<RelayMode>,
    /// Overrides the relay trust store, for a relay with a self-signed certificate.
    pub ca_tls: Option<CaTlsConfig>,
    /// Reconnect with backoff when the connection is lost.
    pub reconnect: bool,
    /// Ask to be bound as the session's controller instead of attaching as a terminal.
    pub controller: bool,
    /// How long one connection attempt may take, from dialing to the hello being sent.
    pub connect_limit: Duration,
}

impl AttachOptions {
    pub fn new(label: impl Into<String>) -> AttachOptions {
        AttachOptions {
            label: label.into(),
            relay: None,
            ca_tls: None,
            reconnect: true,
            controller: false,
            connect_limit: CONNECT_LIMIT,
        }
    }
}

#[derive(Debug)]
pub enum AttachError {
    Rejected(Reason),
    /// The connection ended and was not to be retried.
    Closed,
    Timeout,
    Connect(Box<dyn std::error::Error + Send + Sync>),
    Protocol {
        context: String,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
    /// A key file could not be read or written.
    Store(std::io::Error),
    /// A controller pairing was answered as a terminal pairing: the host predates bindings.
    HostTooOld,
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttachError::Rejected(reason) => f.write_str(reason.describe()),
            AttachError::Closed => f.write_str(Reason::Closed.describe()),
            AttachError::Timeout => f.write_str("timed out waiting for the session"),
            AttachError::Connect(_) => f.write_str("could not reach the session"),
            AttachError::Protocol { context, .. } => {
                write!(f, "unexpected reply from the session: {context}")
            }
            AttachError::Store(_) => f.write_str("could not read or write this device's files"),
            AttachError::HostTooOld => f.write_str("this host is too old; update Fontaine"),
        }
    }
}

impl std::error::Error for AttachError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AttachError::Connect(e) => Some(e.as_ref()),
            AttachError::Store(e) => Some(e),
            AttachError::Protocol { source, .. } => source.as_deref().map(|e| e as _),
            _ => None,
        }
    }
}

impl AttachError {
    pub fn protocol(context: impl Into<String>) -> AttachError {
        AttachError::Protocol {
            context: context.into(),
            source: None,
        }
    }

    pub fn protocol_from(
        context: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> AttachError {
        AttachError::Protocol {
            context: context.into(),
            source: Some(Box::new(source)),
        }
    }
}

pub(crate) fn connect_error(error: impl std::error::Error + Send + Sync + 'static) -> AttachError {
    AttachError::Connect(Box::new(error))
}

/// What the caller's loop sees.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // moved once through a channel; boxing would change every pattern on the typed event
pub enum ClientEvent {
    /// The host confirmed the pairing and this device is stored.
    Paired,
    /// The host bound this device as a controller; the caller keeps the binding.
    Bound(Box<ControllerBinding>),
    /// The connection is up, whether or not anything was replayed.
    Connected,
    /// The whole session state as JSON; it replaces what the caller has.
    Snapshot {
        epoch: u64,
        seq: u64,
        state: String,
    },
    Event {
        epoch: u64,
        seq: u64,
        event: RemoteEvent,
    },
    Notice {
        severity: Level,
        text: String,
    },
    Accepted {
        message_id: String,
    },
    PromptRejected {
        message_id: String,
        reason: Reason,
    },
    /// The connection dropped; a retry follows after this many milliseconds.
    Reconnecting {
        after_ms: u64,
    },
    /// The host said goodbye; the session closed remote control or ended.
    Bye,
    /// The attach is over for good.
    Failed(AttachError),
}

pub struct Client {
    pub events: mpsc::UnboundedReceiver<ClientEvent>,
    send: mpsc::UnboundedSender<ClientMsg>,
    task: JoinHandle<()>,
}

impl Client {
    /// Starts connecting. Input sent before the connection is up waits for it.
    pub fn start(target: Target, options: AttachOptions, store: Arc<dyn ClientStore>) -> Client {
        let (event_tx, events) = mpsc::unbounded_channel();
        let (send, input) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let failure = attach(target, options, store, &event_tx, input).await;
            if let Err(error) = failure {
                let _ = event_tx.send(ClientEvent::Failed(error));
            }
        });
        Client { events, send, task }
    }

    /// Like `start`, from an endpoint the caller already runs, which stays open when the attach
    /// ends.
    pub fn start_on(endpoint: Endpoint, target: Target, options: AttachOptions) -> Client {
        let (event_tx, events) = mpsc::unbounded_channel();
        let (send, input) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let mut input = input;
            let failure = attach_with(&endpoint, target, &options, &event_tx, &mut input).await;
            if let Err(error) = failure {
                let _ = event_tx.send(ClientEvent::Failed(error));
            }
        });
        Client { events, send, task }
    }

    /// Queues a message for the host. `Hello` and `Ping` are the client's own.
    pub fn send(&self, message: ClientMsg) {
        if !matches!(message, ClientMsg::Hello { .. } | ClientMsg::Ping) {
            let _ = self.send.send(message);
        }
    }

    pub fn sender(&self) -> mpsc::UnboundedSender<ClientMsg> {
        self.send.clone()
    }

    /// Closes the connection and stops reconnecting.
    pub fn stop(self) {
        self.task.abort();
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn build_endpoint(
    store: &dyn ClientStore,
    relay: RelayMode,
    ca_tls: Option<CaTlsConfig>,
) -> Result<Endpoint, AttachError> {
    let key = SecretKey::from_bytes(&store.device_key().map_err(AttachError::Store)?);
    // Resolvers only: the client never publishes its own node id or home relay.
    let lookup = matches!(relay, RelayMode::Default);
    let mut builder = Endpoint::builder(presets::Minimal)
        .relay_mode(relay)
        .secret_key(key);
    if lookup {
        builder = builder
            .address_lookup(PkarrResolver::n0_dns())
            .address_lookup(DnsAddressLookup::n0_dns());
    }
    if let Some(ca_tls) = ca_tls {
        builder = builder.ca_tls_config(ca_tls);
    }
    builder.bind().await.map_err(connect_error)
}

async fn open_link(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    hello: &ClientMsg,
    connect_limit: Duration,
) -> Result<Link, AttachError> {
    let opened = async {
        let connection = endpoint
            .connect(addr, crate::protocol::ALPN)
            .await
            .map_err(connect_error)?;
        let (mut send, recv) = connection.open_bi().await.map_err(connect_error)?;
        write_frame(&mut send, hello).await.map_err(connect_error)?;
        Ok(Link {
            send,
            recv,
            connection,
        })
    };
    tokio::time::timeout(connect_limit, opened)
        .await
        .map_err(|_| AttachError::Timeout)?
}

fn relay_for(target: &Target, options: &AttachOptions) -> RelayMode {
    if let Some(relay) = &options.relay {
        return relay.clone();
    }
    let Target::Ticket(ticket) = target;
    // A ticket without addresses is a relayed host's: the device finds it by lookup.
    if ticket.node.addrs.is_empty() || ticket.node.addrs.iter().any(|a| a.is_relay()) {
        RelayMode::Default
    } else {
        RelayMode::Disabled
    }
}

async fn attach(
    target: Target,
    options: AttachOptions,
    store: Arc<dyn ClientStore>,
    events: &mpsc::UnboundedSender<ClientEvent>,
    mut input: mpsc::UnboundedReceiver<ClientMsg>,
) -> Result<(), AttachError> {
    let relay = relay_for(&target, &options);
    let endpoint = build_endpoint(store.as_ref(), relay, options.ca_tls.clone()).await?;
    let result = attach_with(&endpoint, target, &options, events, &mut input).await;
    endpoint.close().await;
    result
}

async fn attach_with(
    endpoint: &Endpoint,
    target: Target,
    options: &AttachOptions,
    events: &mpsc::UnboundedSender<ClientEvent>,
    input: &mut mpsc::UnboundedReceiver<ClientMsg>,
) -> Result<(), AttachError> {
    let mut progress = Progress::default();
    let Target::Ticket(ticket) = target;
    let addr = ticket.node.clone();
    let mut pair_secret = Some(BASE32_NOPAD.encode(&ticket.secret));
    let mut backoff = FIRST_BACKOFF;
    loop {
        let auth = match &pair_secret {
            Some(secret) => Auth::Pair {
                secret: secret.clone(),
                controller: options.controller,
            },
            None => Auth::Resume {
                epoch: progress.epoch,
                last_seq: progress.last_seq,
            },
        };
        let hello = ClientMsg::Hello {
            v: VERSION,
            label: options.label.clone(),
            auth,
        };
        let pairing = pair_secret.is_some();
        let outcome = match open_link(endpoint, addr.clone(), &hello, options.connect_limit).await {
            Err(error) => Ended::Lost(error),
            Ok(mut link) => match first_reply(&mut link, pairing, options.controller).await {
                Err(error) => Ended::Over(Err(error)),
                Ok(Reply::Bound(binding)) => {
                    // The host commits only once the whole stream, Bye and FIN included, is
                    // acknowledged; closing early would leave it unacknowledged.
                    let _ = tokio::time::timeout(crate::server::LINGER, async {
                        while matches!(
                            next_frame(&mut link.recv, Some(&link.connection)).await,
                            Frame::Host(_)
                        ) {}
                    })
                    .await;
                    link.connection.close(0u32.into(), b"bound");
                    let _ = events.send(ClientEvent::Bound(binding));
                    return Ok(());
                }
                Ok(reply) => {
                    if pairing {
                        // The secret was spent by this pairing; later connections resume.
                        pair_secret = None;
                        if matches!(reply, Reply::Paired) {
                            let _ = events.send(ClientEvent::Paired);
                        }
                    }
                    backoff = FIRST_BACKOFF;
                    let _ = events.send(ClientEvent::Connected);
                    pump(link, events, input, &mut progress).await
                }
            },
        };
        match outcome {
            Ended::Over(result) => return result,
            Ended::Lost(error) => {
                // A pairing that failed before the host answered cannot be retried: its secret
                // may be spent.
                if !options.reconnect || pair_secret.is_some() {
                    return Err(error);
                }
                let _ = events.send(ClientEvent::Reconnecting {
                    after_ms: u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
                });
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

enum Reply {
    Paired,
    Bound(Box<ControllerBinding>),
    Resumed,
}

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// With a pairing in flight the host answers `Paired`, `Bound` or `Rejected` only after its
/// person confirmed; a resume is answered by the first frame of the replay or by `Rejected`.
async fn first_reply(
    link: &mut Link,
    pairing: bool,
    controller: bool,
) -> Result<Reply, AttachError> {
    if !pairing {
        return Ok(Reply::Resumed);
    }
    let answer = async {
        match next_frame(&mut link.recv, Some(&link.connection)).await {
            Frame::Host(HostMsg::Paired) if controller => Err(AttachError::HostTooOld),
            Frame::Host(HostMsg::Paired) => Ok(Reply::Paired),
            Frame::Host(HostMsg::Bound {
                id,
                public_key,
                host_label,
                project,
                project_path,
                scope,
            }) if controller => {
                let now = unix_now();
                Ok(Reply::Bound(Box::new(ControllerBinding {
                    id,
                    public_key,
                    host_label: sanitize_label(&host_label),
                    project: sanitize_label(&project),
                    project_path,
                    scope,
                    created_at: now,
                    last_seen: now,
                })))
            }
            Frame::Host(HostMsg::Rejected { reason }) => Err(AttachError::Rejected(reason)),
            Frame::Host(other) => Err(AttachError::protocol(format!("{other:?}"))),
            Frame::Lost(error) | Frame::Undecodable(error) => Err(error),
        }
    };
    tokio::time::timeout(PAIRING_WINDOW, answer)
        .await
        .map_err(|_| AttachError::Timeout)?
}

#[derive(Debug, PartialEq, Eq)]
pub struct Accepted {
    pub message_id: String,
}

/// `attach --message`: attaches, sends one prompt and returns once the host queued or refused it.
/// The wait covers the pairing window before it waits for the acknowledgement.
pub async fn send_message(
    target: Target,
    text: &str,
    options: AttachOptions,
    store: Arc<dyn ClientStore>,
) -> Result<Accepted, AttachError> {
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(AttachError::Rejected(Reason::TooLarge));
    }
    let message_id = format!("msg-{}", uuid::Uuid::new_v4());
    let connect_limit = options.connect_limit;
    let mut client = Client::start(
        target,
        AttachOptions {
            reconnect: false,
            ..options
        },
        store,
    );
    client.send(ClientMsg::Prompt {
        message_id: message_id.clone(),
        text: text.to_string(),
    });
    let deadline = Instant::now() + MESSAGE_WAIT + PAIRING_WINDOW + connect_limit;
    loop {
        let event = tokio::time::timeout_at(deadline, client.events.recv())
            .await
            .map_err(|_| AttachError::Timeout)?;
        match event {
            Some(ClientEvent::Accepted { message_id: id }) if id == message_id => {
                return Ok(Accepted { message_id: id });
            }
            Some(ClientEvent::PromptRejected {
                message_id: id,
                reason,
            }) if id == message_id => return Err(AttachError::Rejected(reason)),
            Some(ClientEvent::Failed(error)) => return Err(error),
            Some(ClientEvent::Bye) | None => return Err(AttachError::Closed),
            Some(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket_with(addr: EndpointAddr) -> Target {
        Target::Ticket(Box::new(Ticket::new(addr, [1; 32], 5)))
    }

    #[test]
    fn relay_for_looks_up_an_id_only_or_relayed_ticket_and_not_a_direct_one() {
        let id = SecretKey::from_bytes(&[7; 32]).public();
        let options = AttachOptions::new("d");
        let id_only = ticket_with(EndpointAddr::new(id));
        let relayed = ticket_with(
            EndpointAddr::new(id).with_relay_url("https://relay.example./".parse().unwrap()),
        );
        let direct =
            ticket_with(EndpointAddr::new(id).with_ip_addr("127.0.0.1:4000".parse().unwrap()));
        assert!(matches!(relay_for(&id_only, &options), RelayMode::Default));
        assert!(matches!(relay_for(&relayed, &options), RelayMode::Default));
        assert!(matches!(relay_for(&direct, &options), RelayMode::Disabled));
    }
}
