//! The app's side of a binding: a permanent device key that sessions dial. A session proves itself
//! by signing this controller's nonce with the key whose public half the controller was given when
//! it paired; only then does the connection become a live session. The controller listens only
//! while it exists, so an app that is closed is simply not there to be dialed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::address_lookup::{DnsAddressLookup, PkarrResolver};
use iroh::endpoint::{Incoming, presets};
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMode, SecretKey};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;

use crate::binding::{
    self, BindingId, BindingScope, ControllerBinding, ControllerBindings, decode_signature,
};
use crate::client::{
    AttachError, AttachOptions, Client, ClientEvent, Target, connect_error, unix_now,
};
use crate::link::{Ended, Link, Progress, pump};
use crate::paired::ClientStore;
use crate::protocol::{
    Auth, CONTROL_ALPN, CONTROL_FRAME_CAP, ClientMsg, ControlMsg, Reason, VERSION, Wait,
    read_frame, write_frame,
};
use crate::server::{LINGER, MAX_CONNECTIONS};
use crate::ticket::Ticket;

/// How long a session has to finish the handshake once connected.
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(15);
/// What a dropped controller waits for its goodbyes to leave before the endpoint closes.
const DROP_GRACE: Duration = Duration::from_millis(300);

/// A controller's persistence: its permanent key and the bindings it was given.
pub trait ControllerStore: ClientStore {
    fn bindings(&self) -> std::io::Result<ControllerBindings>;

    /// Reads, changes and writes the bindings as one step.
    fn update_bindings(
        &self,
        change: &mut dyn FnMut(&mut ControllerBindings),
    ) -> std::io::Result<()>;
}

/// A store that keeps everything in memory, for tests.
pub struct MemoryControllerStore {
    key: [u8; 32],
    bindings: Mutex<ControllerBindings>,
}

impl Default for MemoryControllerStore {
    fn default() -> MemoryControllerStore {
        MemoryControllerStore {
            key: crate::paired::fresh_key(),
            bindings: Mutex::default(),
        }
    }
}

impl ClientStore for MemoryControllerStore {
    fn device_key(&self) -> std::io::Result<[u8; 32]> {
        Ok(self.key)
    }
}

impl ControllerStore for MemoryControllerStore {
    fn bindings(&self) -> std::io::Result<ControllerBindings> {
        Ok(self
            .bindings
            .lock()
            .expect("the bindings lock is poisoned")
            .clone())
    }

    fn update_bindings(
        &self,
        change: &mut dyn FnMut(&mut ControllerBindings),
    ) -> std::io::Result<()> {
        change(&mut self.bindings.lock().expect("the bindings lock is poisoned"));
        Ok(())
    }
}

/// Where each session's stream stood when its connection ended, so a controller that comes back
/// resumes instead of asking for a snapshot. The caller keeps it for as long as it keeps the
/// session's mirror.
#[derive(Clone, Default)]
pub struct ResumePoints(Arc<Mutex<HashMap<SessionKey, (u64, u64)>>>);

impl ResumePoints {
    fn get(&self, session: &SessionKey) -> Option<(u64, u64)> {
        self.0
            .lock()
            .expect("the resume points lock is poisoned")
            .get(session)
            .copied()
    }

    fn set(&self, session: SessionKey, at: (u64, u64)) {
        self.0
            .lock()
            .expect("the resume points lock is poisoned")
            .insert(session, at);
    }

    /// Forgets a session whose mirror the caller dropped.
    pub fn forget(&self, session: &SessionKey) {
        self.0
            .lock()
            .expect("the resume points lock is poisoned")
            .remove(session);
    }
}

/// A live session, named by its endpoint's ephemeral node id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionKey(pub PublicKey);

#[derive(Debug)]
pub enum ControllerEvent {
    /// A session proved its binding and is attached.
    SessionUp {
        session: SessionKey,
        binding: BindingId,
        host_label: String,
        project: String,
    },
    Session(SessionKey, ClientEvent),
    SessionDown(SessionKey),
    /// What a pairing in progress came to: `Bound` (already stored), `Failed` or `Bye`.
    Pairing(ClientEvent),
    /// The bindings could not be read or written.
    StoreFailed(std::io::Error),
}

struct Inner {
    endpoint: Endpoint,
    store: Arc<dyn ControllerStore>,
    label: String,
    events: mpsc::UnboundedSender<ControllerEvent>,
    sessions: Mutex<HashMap<SessionKey, (BindingId, mpsc::UnboundedSender<ClientMsg>)>>,
    resume: ResumePoints,
}

pub struct Controller {
    pub events: mpsc::UnboundedReceiver<ControllerEvent>,
    inner: Arc<Inner>,
    accept: JoinHandle<()>,
    pairing: Mutex<Option<JoinHandle<()>>>,
    /// The runtime it started on, so a drop from another thread can still send its goodbyes.
    runtime: tokio::runtime::Handle,
}

impl Controller {
    /// Opens the endpoint under the device key. Only the default relay publishes the node id for
    /// sessions to find; any other mode is reachable at its direct addresses alone.
    pub async fn start(
        store: Arc<dyn ControllerStore>,
        relay: RelayMode,
        label: &str,
        resume: ResumePoints,
    ) -> Result<Controller, AttachError> {
        let key = SecretKey::from_bytes(&store.device_key().map_err(AttachError::Store)?);
        let builder = match relay {
            RelayMode::Default => Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Default)
                .address_lookup(PkarrResolver::n0_dns())
                .address_lookup(DnsAddressLookup::n0_dns())
                .address_lookup(iroh::address_lookup::PkarrPublisher::n0_dns()),
            other => Endpoint::builder(presets::Minimal).relay_mode(other),
        };
        let endpoint = builder
            .secret_key(key)
            .alpns(vec![CONTROL_ALPN.to_vec()])
            .bind()
            .await
            .map_err(connect_error)?;
        let now = unix_now();
        store
            .update_bindings(&mut |list| {
                list.prune(now);
            })
            .map_err(AttachError::Store)?;
        let (events_tx, events) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            endpoint,
            store,
            label: label.to_string(),
            events: events_tx,
            sessions: Mutex::new(HashMap::new()),
            resume,
        });
        let accept = tokio::spawn(accept_loop(inner.clone()));
        Ok(Controller {
            events,
            inner,
            accept,
            pairing: Mutex::new(None),
            runtime: tokio::runtime::Handle::current(),
        })
    }

    pub fn node_id(&self) -> PublicKey {
        self.inner.endpoint.id()
    }

    /// The addresses sessions can reach this controller at, for a lookup that has no publisher.
    pub fn addr(&self) -> EndpointAddr {
        self.inner.endpoint.addr()
    }

    /// Pairs with the host in the ticket as its controller, from this controller's own endpoint.
    /// The outcome arrives as `ControllerEvent::Pairing`; a binding it yields is stored first.
    pub fn pair(&self, ticket: Ticket) {
        let client = Client::start_on(
            self.inner.endpoint.clone(),
            Target::Ticket(Box::new(ticket)),
            AttachOptions {
                reconnect: false,
                controller: true,
                ..AttachOptions::new(self.inner.label.clone())
            },
        );
        let inner = self.inner.clone();
        let task = tokio::spawn(async move {
            let mut client = client;
            while let Some(event) = client.events.recv().await {
                let last = matches!(event, ClientEvent::Failed(_) | ClientEvent::Bye);
                if let ClientEvent::Bound(binding) = &event {
                    let binding = binding.as_ref().clone();
                    if let Err(e) = inner.store.update_bindings(&mut |list| {
                        list.upsert(binding.clone());
                    }) {
                        let _ = inner.events.send(ControllerEvent::StoreFailed(e));
                    }
                }
                let bound = matches!(event, ClientEvent::Bound(_));
                let _ = inner.events.send(ControllerEvent::Pairing(event));
                if last || bound {
                    return;
                }
            }
        });
        let mut slot = self
            .pairing
            .lock()
            .expect("the pairing slot lock is poisoned");
        if let Some(old) = slot.replace(task) {
            old.abort();
        }
    }

    /// Gives up on a pairing in progress; a host still waiting for its person sees us leave.
    pub fn cancel_pairing(&self) {
        if let Some(pairing) = self
            .pairing
            .lock()
            .expect("the pairing slot lock is poisoned")
            .take()
        {
            pairing.abort();
        }
    }

    /// Queues a message for a live session.
    pub fn send(&self, session: SessionKey, message: ClientMsg) {
        if matches!(
            message,
            ClientMsg::Hello { .. } | ClientMsg::Ping | ClientMsg::Bye
        ) {
            return;
        }
        let sessions = self
            .inner
            .sessions
            .lock()
            .expect("the session map lock is poisoned");
        if let Some((_, tx)) = sessions.get(&session) {
            let _ = tx.send(message);
        }
    }

    /// Deletes a binding and says goodbye on its live sessions, so the host's next dial is
    /// rejected.
    pub fn forget(&self, id: &BindingId) -> std::io::Result<()> {
        let result = self.inner.store.update_bindings(&mut |list| {
            list.remove(id);
        });
        for (binding, tx) in self
            .inner
            .sessions
            .lock()
            .expect("the session map lock is poisoned")
            .values()
        {
            if binding == id {
                let _ = tx.send(ClientMsg::Bye);
            }
        }
        result
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        if let Some(pairing) = self
            .pairing
            .lock()
            .expect("the pairing slot lock is poisoned")
            .take()
        {
            pairing.abort();
        }
        for tx in self
            .inner
            .sessions
            .lock()
            .expect("the session map lock is poisoned")
            .values()
            .map(|(_, tx)| tx)
        {
            let _ = tx.send(ClientMsg::Bye);
        }
        let endpoint = self.inner.endpoint.clone();
        let accept = self.accept.abort_handle();
        self.runtime.spawn(async move {
            // Stops new sessions at once; the ones leaving get a moment to say goodbye.
            accept.abort();
            tokio::time::sleep(DROP_GRACE).await;
            endpoint.close().await;
        });
    }
}

async fn accept_loop(inner: Arc<Inner>) {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    while let Some(incoming) = inner.endpoint.accept().await {
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        let inner = inner.clone();
        tokio::spawn(async move {
            serve(incoming, inner).await;
            drop(permit);
        });
    }
}

async fn serve(incoming: Incoming, inner: Arc<Inner>) {
    let Ok(connection) = incoming.await else {
        return;
    };
    let session = SessionKey(connection.remote_id());
    let handshake = tokio::time::timeout(HANDSHAKE_LIMIT, handshake(&connection, &inner)).await;
    let Ok(Some((binding, link))) = handshake else {
        connection.close(0u32.into(), b"done");
        return;
    };
    run_session(&inner, session, &binding, link).await;
    connection.close(0u32.into(), b"done");
}

/// The session's proof of its binding. `None` ends the connection, with a `NotPaired` rejection
/// first for a binding this controller does not know and silence for anything else.
async fn handshake(
    connection: &iroh::endpoint::Connection,
    inner: &Inner,
) -> Option<(ControllerBinding, Link)> {
    let (mut send, mut recv) = connection.accept_bi().await.ok()?;
    let hello = read_frame(&mut recv, CONTROL_FRAME_CAP, Wait::Whole)
        .await
        .ok()?;
    match serde_json::from_slice::<ControlMsg>(&hello).ok()? {
        ControlMsg::Hello { v } if v == VERSION => {}
        _ => return None,
    }
    let nonce = binding::fresh_nonce();
    write_frame(
        &mut send,
        &ControlMsg::Challenge {
            nonce: binding::encode_nonce(&nonce),
        },
    )
    .await
    .ok()?;
    let proof = read_frame(&mut recv, CONTROL_FRAME_CAP, Wait::Whole)
        .await
        .ok()?;
    let ControlMsg::Proof {
        binding: id,
        signature,
    } = serde_json::from_slice::<ControlMsg>(&proof).ok()?
    else {
        return None;
    };
    let known = match inner.store.bindings() {
        Ok(list) => list.get(&id).cloned(),
        Err(e) => {
            // Not an unknown id: stay silent so the host sees a lost connection and backs off.
            let _ = inner.events.send(ControllerEvent::StoreFailed(e));
            return None;
        }
    };
    let Some(binding) = known else {
        let _ = write_frame(
            &mut send,
            &ControlMsg::Rejected {
                reason: Reason::NotPaired,
            },
        )
        .await;
        let _ = send.finish();
        let _ = tokio::time::timeout(LINGER, connection.closed()).await;
        return None;
    };
    let signature = decode_signature(&signature)?;
    let session = connection.remote_id();
    if !binding::verify(&binding, &nonce, &inner.endpoint.id(), &session, &signature) {
        return None;
    }
    let progress = inner.resume.get(&SessionKey(session));
    write_frame(
        &mut send,
        &ClientMsg::Hello {
            v: VERSION,
            label: inner.label.clone(),
            auth: Auth::Resume {
                epoch: progress.map(|p| p.0),
                last_seq: progress.map(|p| p.1),
            },
        },
    )
    .await
    .ok()?;
    Some((
        binding,
        Link {
            send,
            recv,
            connection: connection.clone(),
        },
    ))
}

async fn run_session(
    inner: &Arc<Inner>,
    session: SessionKey,
    binding: &ControllerBinding,
    link: Link,
) {
    let now = unix_now();
    if let Err(e) = inner
        .store
        .update_bindings(&mut |list| list.touch(&binding.id, now))
    {
        let _ = inner.events.send(ControllerEvent::StoreFailed(e));
    }
    let (input_tx, mut input) = mpsc::unbounded_channel();
    let ours = input_tx.clone();
    inner
        .sessions
        .lock()
        .expect("the session map lock is poisoned")
        .insert(session, (binding.id, input_tx));
    let _ = inner.events.send(ControllerEvent::SessionUp {
        session,
        binding: binding.id,
        host_label: binding.host_label.clone(),
        project: binding.project.clone(),
    });
    let (client_tx, mut client_rx) = mpsc::unbounded_channel();
    let forward = {
        let inner = inner.clone();
        tokio::spawn(async move {
            while let Some(event) = client_rx.recv().await {
                let _ = inner.events.send(ControllerEvent::Session(session, event));
            }
        })
    };
    let mut progress = Progress::default();
    if let Some((epoch, last_seq)) = inner.resume.get(&session) {
        progress.epoch = Some(epoch);
        progress.last_seq = Some(last_seq);
    }
    let _ = client_tx.send(ClientEvent::Connected);
    let ended = pump(link, &client_tx, &mut input, &mut progress).await;
    drop(client_tx);
    let _ = forward.await;
    // A newer connection from the same session replaced this one's sender; what is left of this
    // one must not remove it, overwrite the newer progress or mark the live session down.
    {
        let mut sessions = inner
            .sessions
            .lock()
            .expect("the session map lock is poisoned");
        let current = sessions
            .get(&session)
            .is_some_and(|(_, tx)| tx.same_channel(&ours));
        if !current {
            return;
        }
        sessions.remove(&session);
        if let (Some(epoch), Some(last_seq)) = (progress.epoch, progress.last_seq) {
            inner.resume.set(session, (epoch, last_seq));
        }
    }
    // Only the host's own goodbye ends a session binding; a lost connection or this app's
    // goodbye on its way to the background leaves it.
    if progress.bye
        && binding.scope == BindingScope::Session
        && let Err(e) = inner.store.update_bindings(&mut |list| {
            list.remove(&binding.id);
        })
    {
        let _ = inner.events.send(ControllerEvent::StoreFailed(e));
    }
    // A link that ended with its progress cleared (an undecodable or oversized frame) must not
    // resume from the stale point: the hub would replay the same frame.
    if progress.epoch.is_none() || progress.last_seq.is_none() {
        inner.resume.forget(&session);
    }
    let _: Ended = ended;
    let _ = inner.events.send(ControllerEvent::SessionDown(session));
}
