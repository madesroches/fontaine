//! Attach and control over in-process iroh endpoints: relay disabled, and a local relay for the
//! relayed path. No external service is contacted.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fontaine_remote::{
    AttachError, AttachOptions, Bind, BindError, BindingId, BindingScope, BoxFuture, Client,
    ClientEvent, ClientMsg, Close, Controller, ControllerBinding, ControllerEvent, ControllerState,
    ControllerStore, DeviceStore, DialError, DialTiming, Handled, HostBinding, HostSession, Hub,
    HubLimits, MemoryClientStore, MemoryControllerStore, MemoryDeviceStore, Reason, RelayMode,
    RemoteEvent, RemoteServer, ResumePoints, Sender, ServerConfig, SessionKey, SystemClock, Target,
    Ticket, Waker, send_message,
};
use iroh::TransportAddr;
use iroh::address_lookup::MemoryLookup;
use iroh::tls::CaTlsConfig;

/// A device's image message as the session received it: id, text, images.
type ImagePrompt = (String, String, Vec<Vec<u8>>);

#[derive(Default)]
struct Session {
    confirm: Mutex<Option<bool>>,
    /// Never answers, as a person who walked away.
    hang: Mutex<bool>,
    messages: Mutex<Vec<(Sender, ClientMsg)>>,
    image_prompts: Mutex<Vec<ImagePrompt>>,
    refused: Mutex<Vec<Reason>>,
    paired: Mutex<Vec<(Sender, String)>>,
    warnings: Mutex<Vec<String>>,
    /// Whether each confirmation asked was for a controller.
    asked: Mutex<Vec<bool>>,
    states: Mutex<Vec<(BindingId, ControllerState)>>,
    bindings: Mutex<Vec<HostBinding>>,
    /// Set to revoke every binding this session minted.
    revoked: Arc<AtomicBool>,
    scope: Mutex<Option<BindingScope>>,
    /// How long `bind` takes, so a test can drop the controller meanwhile.
    bind_delay: Mutex<Duration>,
    /// The bindings `bound` was told of.
    committed: Mutex<Vec<BindingId>>,
}

impl HostSession for Session {
    fn client_message(&self, from: &Sender, _label: &str, message: ClientMsg) -> Handled {
        let reply = match &message {
            ClientMsg::Prompt { message_id, .. } | ClientMsg::Slash { message_id, .. } => {
                Handled::Accepted {
                    message_id: message_id.clone(),
                }
            }
            _ => Handled::Silent,
        };
        self.messages.lock().unwrap().push((from.clone(), message));
        reply
    }

    fn image_prompt(
        &self,
        _from: &Sender,
        _label: &str,
        message_id: String,
        text: String,
        images: Vec<Vec<u8>>,
    ) -> Handled {
        self.image_prompts
            .lock()
            .unwrap()
            .push((message_id.clone(), text, images));
        Handled::Accepted { message_id }
    }

    fn confirm_pairing(&self, _node: &Sender, _label: &str, controller: bool) -> BoxFuture<bool> {
        self.asked.lock().unwrap().push(controller);
        if *self.hang.lock().unwrap() {
            return Box::pin(std::future::pending());
        }
        let answer = self.confirm.lock().unwrap().unwrap_or(true);
        Box::pin(async move { answer })
    }

    fn bind(&self, controller: &iroh::PublicKey, label: &str) -> Result<Bind, BindError> {
        let scope = self.scope.lock().unwrap().unwrap_or(BindingScope::Session);
        let binding = HostBinding::mint(*controller, label.to_string(), scope, 1);
        self.bindings.lock().unwrap().push(binding.clone());
        std::thread::sleep(*self.bind_delay.lock().unwrap());
        let revoked = self.revoked.clone();
        Ok(Bind {
            binding,
            host_label: "box".into(),
            project: "proj".into(),
            project_path: "/p".into(),
            revoked: Arc::new(move || revoked.load(Ordering::SeqCst)),
        })
    }

    fn bound(&self, bind: &Bind) -> Result<(), BindError> {
        self.committed.lock().unwrap().push(bind.binding.id);
        Ok(())
    }

    fn controller_state(&self, binding: &HostBinding, state: ControllerState) {
        self.states.lock().unwrap().push((binding.id, state));
    }

    fn paired(&self, node: &Sender, label: &str) {
        self.paired
            .lock()
            .unwrap()
            .push((node.clone(), label.into()));
    }

    fn attached(&self, _node: &Sender, _label: &str) {}

    fn detached(&self, _node: &Sender) {}

    fn refused(&self, reason: Reason, _node: &Sender) {
        self.refused.lock().unwrap().push(reason);
    }

    fn warn(&self, context: &str, error: &(dyn std::error::Error + 'static)) {
        self.warnings
            .lock()
            .unwrap()
            .push(format!("{context}: {error}"));
    }
}

struct NoWake;
impl Waker for NoWake {
    fn wake(&self) {}
}

/// A stale-address attempt still runs to its timeout, only a shorter one; a second is about ten
/// times a loopback handshake.
const SHORT_DIAL: DialTiming = DialTiming {
    attempt: Duration::from_secs(1),
    first: Duration::from_millis(100),
    max: Duration::from_millis(500),
};

struct Host {
    server: RemoteServer,
    session: Arc<Session>,
    store: Arc<MemoryDeviceStore>,
    hub: Arc<Hub>,
    lookup: MemoryLookup,
}

async fn host_with(
    relay: RelayMode,
    ca_tls: Option<CaTlsConfig>,
    timeout: Duration,
    lookup: Option<MemoryLookup>,
) -> Host {
    host_configured(relay, ca_tls, timeout, lookup, |_| {}).await
}

async fn host_configured(
    relay: RelayMode,
    ca_tls: Option<CaTlsConfig>,
    timeout: Duration,
    lookup: Option<MemoryLookup>,
    tune: impl FnOnce(&mut ServerConfig),
) -> Host {
    let session = Arc::new(Session::default());
    let store = Arc::new(MemoryDeviceStore::default());
    let hub = Hub::new(HubLimits::default(), Arc::new(NoWake));
    let mut config = ServerConfig::new(
        store.clone(),
        session.clone(),
        hub.clone(),
        Arc::new(SystemClock),
        relay,
    );
    config.ca_tls = ca_tls;
    config.pairing_timeout = timeout;
    let shared_lookup = lookup.clone().unwrap_or_default();
    config.address_lookup = lookup;
    tune(&mut config);
    let server = RemoteServer::start(config).await.expect("start");
    Host {
        server,
        session,
        store,
        hub,
        lookup: shared_lookup,
    }
}

async fn host() -> Host {
    host_with(RelayMode::Disabled, None, Duration::from_secs(60), None).await
}

/// A host whose endpoint can find a controller by node id, as the default relay lets it.
async fn lookup_host() -> Host {
    lookup_host_with(DialTiming::default()).await
}

/// A lookup host that dials its controller on short timers.
async fn lookup_host_with(dial: DialTiming) -> Host {
    host_configured(
        RelayMode::Disabled,
        None,
        Duration::from_secs(60),
        Some(MemoryLookup::new()),
        |config| config.dial = dial,
    )
    .await
}

fn ticket(host: &Host) -> Box<Ticket> {
    let ticket = host.server.mint_ticket(Duration::from_secs(60)).unwrap();
    Box::new(Ticket::parse(&ticket.encode()).unwrap())
}

fn options(label: &str) -> AttachOptions {
    AttachOptions {
        relay: Some(RelayMode::Disabled),
        ..AttachOptions::new(label)
    }
}

async fn next(client: &mut Client) -> ClientEvent {
    tokio::time::timeout(Duration::from_secs(20), client.events.recv())
        .await
        .expect("an event in time")
        .expect("the client is running")
}

/// The next event that is not a plain `Connected`/`Paired` step.
async fn until<T>(client: &mut Client, mut pick: impl FnMut(&ClientEvent) -> Option<T>) -> T {
    loop {
        let event = next(client).await;
        if let Some(found) = pick(&event) {
            return found;
        }
        if let ClientEvent::Failed(error) = &event {
            panic!("the attach failed: {error}");
        }
    }
}

fn failed(event: &ClientEvent) -> Option<&AttachError> {
    match event {
        ClientEvent::Failed(error) => Some(error),
        _ => None,
    }
}

#[tokio::test]
async fn a_ticket_pairs_after_confirmation_and_the_device_stays_attached() {
    let host = host().await;
    let store = Arc::new(MemoryClientStore::default());
    let mut client = Client::start(Target::Ticket(ticket(&host)), options("laptop"), store);
    until(&mut client, |e| {
        matches!(e, ClientEvent::Paired).then_some(())
    })
    .await;
    until(&mut client, |e| {
        matches!(e, ClientEvent::Connected).then_some(())
    })
    .await;
    assert_eq!(host.session.paired.lock().unwrap().len(), 1);
    assert_eq!(host.store.devices().unwrap().devices[0].label, "laptop");
    assert_eq!(*host.session.asked.lock().unwrap(), [false]);
    assert!(!host.server.has_live_ticket(), "the secret is spent");
    client.send(ClientMsg::Prompt {
        message_id: "m1".into(),
        text: "hello".into(),
    });
    until(&mut client, |e| match e {
        ClientEvent::Accepted { message_id } => (message_id == "m1").then_some(()),
        _ => None,
    })
    .await;
    client.stop();
    host.server.shutdown().await;
}

fn part(id: &str, image: u8, offset: u32, total: u32, data: &str) -> ClientMsg {
    ClientMsg::ImagePart {
        message_id: id.into(),
        image,
        offset,
        total,
        data: data.into(),
    }
}

fn image_prompt_msg(id: &str, images: u8) -> ClientMsg {
    ClientMsg::ImagePrompt {
        message_id: id.into(),
        text: "look".into(),
        images,
    }
}

async fn rejected_with(client: &mut Client, id: &str) -> Reason {
    until(client, |e| match e {
        ClientEvent::PromptRejected { message_id, reason } if message_id == id => Some(*reason),
        _ => None,
    })
    .await
}

async fn accepted(client: &mut Client, id: &str) {
    until(client, |e| match e {
        ClientEvent::Accepted { message_id } => (message_id == id).then_some(()),
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn an_image_upload_reaches_the_session_with_the_exact_bytes() {
    let host = host().await;
    let (mut client, _store) = paired_client(&host, "phone").await;
    let big: Vec<u8> = (0..70 * 1024).map(|i| (i % 253) as u8).collect();
    let small = vec![7u8, 8, 9];
    for frame in
        fontaine_remote::device::image_prompt("m1".into(), "look", &[big.clone(), small.clone()])
    {
        client.send(frame);
    }
    accepted(&mut client, "m1").await;
    let got = host.session.image_prompts.lock().unwrap().clone();
    assert_eq!(
        got,
        [("m1".to_string(), "look".to_string(), vec![big, small])]
    );
    client.stop();
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_bad_image_upload_is_told_once_and_the_connection_stays_open() {
    use data_encoding::BASE64;
    let host = host().await;
    let (mut client, _store) = paired_client(&host, "phone").await;
    let one = BASE64.encode(&[1u8]);
    let cases = [
        (part("a", 0, 3, 4, &one), Reason::Malformed),
        (part("b", 1, 0, 1, &one), Reason::Malformed),
        (
            part(
                "c",
                0,
                0,
                u32::try_from(fontaine_remote::MAX_IMAGE_BYTES + 1).unwrap(),
                &one,
            ),
            Reason::TooLarge,
        ),
        (
            part(
                "d",
                0,
                0,
                100_000,
                &BASE64.encode(&vec![0u8; fontaine_remote::IMAGE_CHUNK_BYTES + 1]),
            ),
            Reason::TooLarge,
        ),
        (part("e", 0, 0, 1, "@@@@"), Reason::Malformed),
    ];
    for (msg, reason) in cases {
        let ClientMsg::ImagePart { message_id, .. } = &msg else {
            unreachable!()
        };
        let id = message_id.clone();
        client.send(msg);
        // The prompt after a failed upload gets no second reply.
        client.send(image_prompt_msg(&id, 1));
        assert_eq!(rejected_with(&mut client, &id).await, reason, "{id}");
    }
    // An ImagePrompt with nothing uploaded, a wrong count, and too many.
    client.send(image_prompt_msg("f", 1));
    assert_eq!(rejected_with(&mut client, "f").await, Reason::Malformed);
    client.send(part("g", 0, 0, 2, &one));
    client.send(image_prompt_msg("g", 1));
    assert_eq!(rejected_with(&mut client, "g").await, Reason::Malformed);
    client.send(image_prompt_msg("h", 5));
    assert_eq!(rejected_with(&mut client, "h").await, Reason::Malformed);
    // A new message id replaces the open upload, and the connection still works.
    client.send(part("i", 0, 0, 1, &one));
    client.send(image_prompt_msg("i", 1));
    accepted(&mut client, "i").await;
    assert_eq!(host.session.image_prompts.lock().unwrap().len(), 1);
    client.stop();
    host.server.shutdown().await;
}

#[test]
fn the_default_image_prompt_rejects() {
    struct Session2;
    impl HostSession for Session2 {
        fn client_message(&self, _: &Sender, _: &str, _: ClientMsg) -> Handled {
            Handled::Silent
        }
        fn confirm_pairing(&self, _: &Sender, _: &str, _: bool) -> BoxFuture<bool> {
            Box::pin(async { true })
        }
        fn bind(&self, _: &iroh::PublicKey, _: &str) -> Result<Bind, BindError> {
            unreachable!()
        }
        fn bound(&self, _: &Bind) -> Result<(), BindError> {
            Ok(())
        }
        fn controller_state(&self, _: &HostBinding, _: ControllerState) {}
        fn paired(&self, _: &Sender, _: &str) {}
        fn attached(&self, _: &Sender, _: &str) {}
        fn detached(&self, _: &Sender) {}
        fn refused(&self, _: Reason, _: &Sender) {}
        fn warn(&self, _: &str, _: &(dyn std::error::Error + 'static)) {}
    }
    let handled = Session2.image_prompt(&"n".to_string(), "l", "m".into(), String::new(), vec![]);
    assert_eq!(
        handled,
        Handled::Rejected {
            message_id: "m".into(),
            reason: Reason::Malformed
        }
    );
}

#[tokio::test]
async fn a_declined_pairing_is_refused_stores_nothing_and_spends_the_secret() {
    let host = host().await;
    *host.session.confirm.lock().unwrap() = Some(false);
    let ticket = ticket(&host);
    let store = Arc::new(MemoryClientStore::default());
    let mut client = Client::start(Target::Ticket(ticket.clone()), options("x"), store.clone());
    let error = until(&mut client, |e| failed(e).map(|e| format!("{e:?}"))).await;
    assert!(error.contains("PairingDeclined"), "{error}");
    assert!(host.store.devices().unwrap().devices.is_empty());
    assert!(!host.server.has_live_ticket());
    *host.session.confirm.lock().unwrap() = Some(true);
    let mut retry = Client::start(Target::Ticket(ticket), options("x"), store);
    let error = until(&mut retry, |e| failed(e).map(|e| format!("{e:?}"))).await;
    assert!(error.contains("Reused"), "{error}");
    host.server.shutdown().await;
}

#[tokio::test]
async fn nobody_confirming_in_time_is_a_pairing_timeout() {
    let host = host_with(RelayMode::Disabled, None, Duration::from_millis(300), None).await;
    *host.session.hang.lock().unwrap() = true;
    let store = Arc::new(MemoryClientStore::default());
    let mut client = Client::start(Target::Ticket(ticket(&host)), options("x"), store);
    let error = until(&mut client, |e| failed(e).map(|e| format!("{e:?}"))).await;
    assert!(error.contains("PairingTimeout"), "{error}");
    assert!(host.store.devices().unwrap().devices.is_empty());
    host.server.shutdown().await;
}

async fn paired_client(host: &Host, label: &str) -> (Client, Arc<MemoryClientStore>) {
    let store = Arc::new(MemoryClientStore::default());
    let mut client = Client::start(Target::Ticket(ticket(host)), options(label), store.clone());
    until(&mut client, |e| {
        matches!(e, ClientEvent::Connected).then_some(())
    })
    .await;
    (client, store)
}

#[tokio::test]
async fn revoking_closes_the_live_connection() {
    let host = host().await;
    let (mut client, _store) = paired_client(&host, "phone").await;
    let node = host.store.devices().unwrap().devices[0].node.clone();
    host.store
        .update(&mut |list| {
            list.revoke(&node).unwrap();
        })
        .unwrap();
    assert!(host.server.revoke(&node));
    let error = until(&mut client, |e| failed(e).map(|e| format!("{e:?}"))).await;
    assert!(error.contains("Revoked"), "{error}");
    host.server.shutdown().await;
}

#[tokio::test]
async fn the_host_notices_a_revocation_on_the_next_client_message() {
    let host = host().await;
    let (mut client, _store) = paired_client(&host, "phone").await;
    let node = host.store.devices().unwrap().devices[0].node.clone();
    // Revoked behind the connection's back: it is not told directly.
    host.store
        .update(&mut |list| {
            list.revoke(&node).unwrap();
        })
        .unwrap();
    client.send(ClientMsg::Interrupt);
    let error = until(&mut client, |e| failed(e).map(|e| format!("{e:?}"))).await;
    assert!(error.contains("Revoked"), "{error}");
    host.server.shutdown().await;
}

/// What the session's loop does when a device waits for a snapshot.
async fn serve_snapshot(host: &Host, state: &str) {
    for _ in 0..100 {
        if host.hub.snapshot_wanted() {
            host.hub.provide_snapshot(state);
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no device asked for a snapshot");
}

#[tokio::test]
async fn a_first_connection_gets_a_snapshot_then_events_in_order() {
    let host = host().await;
    let (mut client, _store) = paired_client(&host, "a").await;
    serve_snapshot(&host, "{\"mirror\":0}").await;
    let (epoch, seq, state) = until(&mut client, |e| match e {
        ClientEvent::Snapshot { epoch, seq, state } => Some((*epoch, *seq, state.clone())),
        _ => None,
    })
    .await;
    assert_eq!(
        (epoch, seq, state.as_str()),
        (host.hub.epoch(), 0, "{\"mirror\":0}")
    );
    for n in 1..=3 {
        host.hub.publish(fontaine_remote::RemoteEvent::Truncate {
            len: n as usize,
            agent: None,
        });
    }
    for want in 1..=3 {
        until(&mut client, |e| match e {
            ClientEvent::Event { seq, .. } => {
                assert_eq!(*seq, want);
                Some(())
            }
            _ => None,
        })
        .await;
    }
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_dropped_connection_reconnects_with_resume_and_replays_only_the_gap() {
    let host = host().await;
    let (mut client, _store) = paired_client(&host, "a").await;
    serve_snapshot(&host, "{}").await;
    host.hub.publish(fontaine_remote::RemoteEvent::Truncate {
        len: 1,
        agent: None,
    });
    until(&mut client, |e| match e {
        ClientEvent::Event { seq: 1, .. } => Some(()),
        _ => None,
    })
    .await;
    // Cut the connection from the host's side while the session goes on publishing.
    let node = host.store.devices().unwrap().devices[0].node.clone();
    host.hub.close_device(&node, Close::Overflow);
    host.hub.publish(fontaine_remote::RemoteEvent::Truncate {
        len: 2,
        agent: None,
    });
    host.hub.publish(fontaine_remote::RemoteEvent::Truncate {
        len: 3,
        agent: None,
    });
    until(&mut client, |e| {
        matches!(e, ClientEvent::Reconnecting { .. }).then_some(())
    })
    .await;
    // No snapshot is asked for: the ring covers the gap, so exactly events 2 and 3 arrive.
    let mut seqs = Vec::new();
    while seqs.len() < 2 {
        match next(&mut client).await {
            ClientEvent::Event { seq, .. } => seqs.push(seq),
            ClientEvent::Snapshot { .. } => panic!("a snapshot where a replay was possible"),
            ClientEvent::Failed(error) => panic!("failed: {error}"),
            _ => {}
        }
    }
    assert_eq!(seqs, vec![2, 3]);
    host.server.shutdown().await;
}

#[tokio::test]
async fn attach_message_pairs_sends_one_prompt_and_waits_for_the_acknowledgement() {
    let host = host().await;
    let accepted = send_message(
        Target::Ticket(ticket(&host)),
        "do the thing",
        options("ci"),
        Arc::new(MemoryClientStore::default()),
    )
    .await
    .unwrap();
    assert!(accepted.message_id.starts_with("msg-"));
    {
        let messages = host.session.messages.lock().unwrap();
        assert!(matches!(
            &messages[0].1,
            ClientMsg::Prompt { text, .. } if text == "do the thing"
        ));
    }
    host.server.shutdown().await;
}

#[tokio::test]
async fn an_oversized_message_is_refused_before_anything_is_sent() {
    let host = host().await;
    let big = "x".repeat(fontaine_remote::MAX_MESSAGE_BYTES + 1);
    let result = send_message(
        Target::Ticket(ticket(&host)),
        &big,
        options("ci"),
        Arc::new(MemoryClientStore::default()),
    )
    .await;
    assert!(matches!(
        result,
        Err(AttachError::Rejected(Reason::TooLarge))
    ));
    assert!(host.server.has_live_ticket(), "nothing was spent");
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_raw_oversized_client_frame_is_too_large() {
    use fontaine_remote::protocol::{CLIENT_FRAME_CAP, HOST_FRAME_CAP, Wait, read_frame};
    use iroh::Endpoint;
    use iroh::endpoint::presets;

    let host = host().await;
    let ticket = ticket(&host);
    let client = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .unwrap();
    let connection = client
        .connect(ticket.node.clone(), fontaine_remote::ALPN)
        .await
        .unwrap();
    let (mut tx, mut rx) = connection.open_bi().await.unwrap();
    tx.write_all(&((CLIENT_FRAME_CAP as u32) + 1).to_be_bytes())
        .await
        .unwrap();
    let body = read_frame(&mut rx, HOST_FRAME_CAP, Wait::Whole)
        .await
        .unwrap();
    let message: fontaine_remote::HostMsg = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        message,
        fontaine_remote::HostMsg::Rejected {
            reason: Reason::TooLarge
        }
    );
    assert!(host.server.has_live_ticket());
    client.close().await;
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_connection_that_opens_no_stream_is_closed() {
    use iroh::Endpoint;
    use iroh::endpoint::presets;

    let host = host_configured(
        RelayMode::Disabled,
        None,
        Duration::from_secs(60),
        None,
        |config| config.stream_timeout = Duration::from_millis(500),
    )
    .await;
    let ticket = ticket(&host);
    let client = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .unwrap();
    let connection = client
        .connect(ticket.node.clone(), fontaine_remote::ALPN)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), connection.closed())
        .await
        .expect("the server frees an idle connection");
    client.close().await;
    host.server.shutdown().await;
}

#[tokio::test]
async fn shutdown_says_goodbye_and_a_later_attach_cannot_connect() {
    let host = host().await;
    let (mut client, store) = paired_client(&host, "a").await;
    let late = ticket(&host);
    host.server.shutdown().await;
    until(&mut client, |e| matches!(e, ClientEvent::Bye).then_some(())).await;
    let result = send_message(
        Target::Ticket(late),
        "late",
        AttachOptions {
            reconnect: false,
            connect_limit: Duration::from_secs(2),
            ..options("a")
        },
        store,
    )
    .await;
    assert!(
        matches!(
            result,
            Err(AttachError::Connect(_) | AttachError::Closed | AttachError::Timeout)
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_relayed_attach_reaches_the_session_through_a_local_relay() {
    let (map, _url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
    let host = host_with(
        RelayMode::Custom(map.clone()),
        Some(CaTlsConfig::insecure_skip_verify()),
        Duration::from_secs(60),
        None,
    )
    .await;
    let mut ticket = host.server.mint_ticket(Duration::from_secs(60)).unwrap();
    assert!(ticket.node.addrs.iter().any(TransportAddr::is_relay));
    // Strip the direct addresses so the only path is the relay.
    ticket.node.addrs.retain(TransportAddr::is_relay);
    let mut client = Client::start(
        Target::Ticket(Box::new(ticket)),
        AttachOptions {
            relay: Some(RelayMode::Custom(map)),
            ca_tls: Some(CaTlsConfig::insecure_skip_verify()),
            ..AttachOptions::new("relayed")
        },
        Arc::new(MemoryClientStore::default()),
    );
    until(&mut client, |e| {
        matches!(e, ClientEvent::Connected).then_some(())
    })
    .await;
    assert!(host.session.warnings.lock().unwrap().is_empty());
    host.server.shutdown().await;
}

#[tokio::test]
async fn an_unreachable_relay_warns_the_host_at_start() {
    // Nothing listens on port 1, so the endpoint never finds a home relay.
    let url: iroh::RelayUrl = "http://127.0.0.1:1".parse().unwrap();
    let host = host_with(
        RelayMode::Custom(url.into()),
        None,
        Duration::from_secs(60),
        None,
    )
    .await;
    let warnings = host.session.warnings.lock().unwrap().clone();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("could not reach its relay"),
        "{warnings:?}"
    );
    assert!(warnings[0].contains("firewall"), "{warnings:?}");
    host.server.shutdown().await;
}

// Controller bindings.

const CONTROL_WAIT: Duration = Duration::from_secs(30);

async fn controller_with(store: Arc<MemoryControllerStore>, resume: ResumePoints) -> Controller {
    Controller::start(store, RelayMode::Disabled, "Pixel", resume)
        .await
        .expect("the controller starts")
}

async fn controller() -> (Controller, Arc<MemoryControllerStore>) {
    let store = Arc::new(MemoryControllerStore::default());
    let controller = controller_with(store.clone(), ResumePoints::default()).await;
    (controller, store)
}

async fn next_event(controller: &mut Controller) -> ControllerEvent {
    tokio::time::timeout(CONTROL_WAIT, controller.events.recv())
        .await
        .expect("a controller event in time")
        .expect("the controller is running")
}

async fn until_event<T>(
    controller: &mut Controller,
    mut pick: impl FnMut(&ControllerEvent) -> Option<T>,
) -> T {
    loop {
        let event = next_event(controller).await;
        if let Some(found) = pick(&event) {
            return found;
        }
    }
}

fn session_up(event: &ControllerEvent) -> Option<(SessionKey, BindingId)> {
    match event {
        ControllerEvent::SessionUp {
            session, binding, ..
        } => Some((*session, *binding)),
        _ => None,
    }
}

fn session_down(event: &ControllerEvent) -> Option<SessionKey> {
    match event {
        ControllerEvent::SessionDown(session) => Some(*session),
        _ => None,
    }
}

/// Tells the host where the controller listens, as address lookup does on the default relay.
fn publish(host: &Host, controller: &Controller) {
    host.lookup.set_endpoint_info(controller.addr());
}

/// Pairs as a controller and waits for the session to dial in, in whichever order the two
/// arrive.
async fn bind(host: &Host, controller: &mut Controller) -> (BindingId, SessionKey) {
    publish(host, controller);
    controller.pair(*ticket(host));
    let (mut bound, mut up) = (None, None);
    while bound.is_none() || up.is_none() {
        match next_event(controller).await {
            ControllerEvent::Pairing(ClientEvent::Bound(binding)) => bound = Some(binding.id),
            ControllerEvent::Pairing(ClientEvent::Failed(error)) => {
                panic!("pairing failed: {error}")
            }
            ControllerEvent::SessionUp { session, .. } => up = Some(session),
            _ => {}
        }
    }
    (bound.unwrap(), up.unwrap())
}

async fn state_of(host: &Host, id: &BindingId) -> Option<ControllerState> {
    host.server
        .dialers()
        .into_iter()
        .find(|(known, _)| known == id)
        .map(|(_, state)| state)
}

async fn wait_for_state(host: &Host, id: &BindingId, want: ControllerState) {
    for _ in 0..600 {
        if state_of(host, id).await == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the dialer never reached {want:?}");
}

#[tokio::test]
async fn controller_pairing_binds_then_the_session_dials_and_the_app_sees_a_snapshot() {
    let host = lookup_host().await;
    let (mut controller, store) = controller().await;
    let (id, session) = bind(&host, &mut controller).await;
    assert_eq!(*host.session.asked.lock().unwrap(), [true]);
    assert!(host.store.devices().unwrap().devices.is_empty());
    let stored = store.bindings().unwrap();
    assert_eq!(stored.bindings.len(), 1, "the binding is stored on Bound");
    assert_eq!(stored.bindings[0].host_label, "box");
    assert_eq!(stored.bindings[0].scope, BindingScope::Session);

    serve_snapshot(&host, "{\"mirror\":0}").await;
    let state = until_event(&mut controller, |e| match e {
        ControllerEvent::Session(key, ClientEvent::Snapshot { state, .. }) if *key == session => {
            Some(state.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(state, "{\"mirror\":0}");
    assert_eq!(state_of(&host, &id).await, Some(ControllerState::Connected));

    controller.send(
        session,
        ClientMsg::Prompt {
            message_id: "m1".into(),
            text: "hi".into(),
        },
    );
    until_event(&mut controller, |e| match e {
        ControllerEvent::Session(_, ClientEvent::Accepted { message_id }) => {
            (message_id == "m1").then_some(())
        }
        _ => None,
    })
    .await;
    host.server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_whose_bound_reply_cannot_be_written_commits_nothing() {
    let host = lookup_host().await;
    *host.session.bind_delay.lock().unwrap() = Duration::from_secs(1);
    let (controller, _store) = controller().await;
    publish(&host, &controller);
    controller.pair(*ticket(&host));
    for _ in 0..200 {
        if !host.session.bindings.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(host.session.bindings.lock().unwrap().len(), 1);
    // The app goes away while the host is still preparing the binding.
    drop(controller);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(host.session.committed.lock().unwrap().is_empty());
    assert!(host.server.dialers().is_empty());
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_binding_the_app_does_not_know_is_rejected_and_the_dialer_goes_inert() {
    let host = lookup_host().await;
    let (mut controller, _store) = controller().await;
    publish(&host, &controller);
    let unknown = HostBinding::mint(
        controller.node_id(),
        "Pixel".into(),
        BindingScope::Session,
        1,
    );
    let id = unknown.id;
    host.server
        .start_dialer(unknown, Arc::new(|| false))
        .unwrap();
    wait_for_state(&host, &id, ControllerState::Inert).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(500), controller.events.recv())
            .await
            .is_err(),
        "no session surfaced"
    );
    host.server.shutdown().await;
}

#[tokio::test]
async fn forgetting_a_binding_closes_its_live_session_and_the_next_dial_is_rejected() {
    let host = lookup_host().await;
    let (mut controller, store) = controller().await;
    let (id, _session) = bind(&host, &mut controller).await;
    controller.forget(&id).unwrap();
    assert!(store.bindings().unwrap().bindings.is_empty());
    until_event(&mut controller, session_down).await;
    wait_for_state(&host, &id, ControllerState::Inert).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(3), async {
            until_event(&mut controller, session_up).await
        })
        .await
        .is_err(),
        "a forgotten binding was dialed again"
    );
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_revoked_binding_stops_dialing_and_the_app_sees_no_new_session() {
    let host = lookup_host().await;
    let (mut controller, _store) = controller().await;
    let (id, session) = bind(&host, &mut controller).await;
    host.session.revoked.store(true, Ordering::SeqCst);
    // The check runs when a frame arrives.
    controller.send(session, ClientMsg::Interrupt);
    until_event(&mut controller, session_down).await;
    wait_for_state(&host, &id, ControllerState::Inert).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(3), async {
            until_event(&mut controller, session_up).await
        })
        .await
        .is_err(),
        "a revoked binding was dialed again"
    );
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_proof_signed_with_the_wrong_key_never_surfaces_a_session() {
    let host = lookup_host().await;
    let (mut controller, store) = controller().await;
    publish(&host, &controller);
    let imposter = HostBinding::mint(
        controller.node_id(),
        "Pixel".into(),
        BindingScope::Session,
        1,
    );
    let genuine = HostBinding::mint(
        controller.node_id(),
        "Pixel".into(),
        BindingScope::Session,
        1,
    );
    store
        .update_bindings(&mut |list| {
            list.upsert(ControllerBinding {
                id: imposter.id,
                public_key: genuine.public_key(),
                host_label: "box".into(),
                project: "p".into(),
                project_path: "/p".into(),
                scope: BindingScope::Session,
                created_at: 1,
                last_seen: 1,
            })
        })
        .unwrap();
    host.server
        .start_dialer(imposter, Arc::new(|| false))
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(3), async {
            until_event(&mut controller, session_up).await
        })
        .await
        .is_err()
    );
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_proof_replayed_with_another_nonce_fails() {
    use fontaine_remote::binding::{decode_nonce, encode_signature, prove};
    use fontaine_remote::protocol::{CONTROL_FRAME_CAP, ControlMsg, VERSION, Wait, read_frame};
    use iroh::Endpoint;
    use iroh::endpoint::presets;

    let (mut controller, store) = controller().await;
    let binding = HostBinding::mint(
        controller.node_id(),
        "Pixel".into(),
        BindingScope::Session,
        1,
    );
    store
        .update_bindings(&mut |list| {
            list.upsert(ControllerBinding {
                id: binding.id,
                public_key: binding.public_key(),
                host_label: "box".into(),
                project: "p".into(),
                project_path: "/p".into(),
                scope: BindingScope::Session,
                created_at: 1,
                last_seen: 1,
            })
        })
        .unwrap();
    // The attacker holds a proof the real session made earlier, for another nonce.
    let attacker = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .unwrap();
    let old = prove(&binding, &[9; 32], &attacker.id());
    let connection = attacker
        .connect(controller.addr(), fontaine_remote::CONTROL_ALPN)
        .await
        .unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    fontaine_remote::protocol::write_frame(&mut send, &ControlMsg::Hello { v: VERSION })
        .await
        .unwrap();
    let challenge = read_frame(&mut recv, CONTROL_FRAME_CAP, Wait::Whole)
        .await
        .unwrap();
    let Ok(ControlMsg::Challenge { nonce }) = serde_json::from_slice(&challenge) else {
        panic!("a challenge");
    };
    assert_ne!(decode_nonce(&nonce).unwrap(), [9; 32]);
    fontaine_remote::protocol::write_frame(
        &mut send,
        &ControlMsg::Proof {
            binding: binding.id,
            signature: encode_signature(&old),
        },
    )
    .await
    .unwrap();
    assert!(
        read_frame(&mut recv, CONTROL_FRAME_CAP, Wait::Whole)
            .await
            .is_err(),
        "the controller answered a stale proof"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(500), controller.events.recv())
            .await
            .is_err()
    );
    attacker.close().await;
}

#[tokio::test]
async fn a_controller_that_comes_back_on_a_new_port_is_redialed_and_resumes_from_the_ring() {
    let host = lookup_host_with(SHORT_DIAL).await;
    let store = Arc::new(MemoryControllerStore::default());
    let resume = ResumePoints::default();
    let mut first = controller_with(store.clone(), resume.clone()).await;
    bind(&host, &mut first).await;
    serve_snapshot(&host, "{}").await;
    host.hub.publish(fontaine_remote::RemoteEvent::Truncate {
        len: 1,
        agent: None,
    });
    until_event(&mut first, |e| match e {
        ControllerEvent::Session(_, ClientEvent::Event { seq: 1, .. }) => Some(()),
        _ => None,
    })
    .await;
    drop(first);
    tokio::time::sleep(Duration::from_secs(1)).await;
    host.hub.publish(fontaine_remote::RemoteEvent::Truncate {
        len: 2,
        agent: None,
    });
    host.hub.publish(fontaine_remote::RemoteEvent::Truncate {
        len: 3,
        agent: None,
    });

    // The same key, a new endpoint: the app after a resume.
    let mut second = controller_with(store, resume).await;
    publish(&host, &second);
    let seqs = tokio::time::timeout(
        SHORT_DIAL.attempt + SHORT_DIAL.max + Duration::from_secs(10),
        async {
            let mut seqs = Vec::new();
            while seqs.len() < 2 {
                match next_event(&mut second).await {
                    ControllerEvent::Session(_, ClientEvent::Event { seq, .. }) => seqs.push(seq),
                    ControllerEvent::Session(_, ClientEvent::Snapshot { .. }) => {
                        panic!("a snapshot where a replay was possible")
                    }
                    _ => {}
                }
            }
            seqs
        },
    )
    .await
    .expect("redialed in time");
    assert_eq!(seqs, vec![2, 3]);
    host.server.shutdown().await;
}

#[tokio::test]
async fn an_oversized_stand_in_forgets_the_resume_point_so_the_redial_gets_a_snapshot() {
    let host = lookup_host_with(SHORT_DIAL).await;
    let store = Arc::new(MemoryControllerStore::default());
    let resume = ResumePoints::default();
    let mut first = controller_with(store.clone(), resume.clone()).await;
    bind(&host, &mut first).await;
    serve_snapshot(&host, "{}").await;
    host.hub.publish(RemoteEvent::Truncate {
        len: 1,
        agent: None,
    });
    until_event(&mut first, |e| match e {
        ControllerEvent::Session(_, ClientEvent::Event { seq: 1, .. }) => Some(()),
        _ => None,
    })
    .await;
    drop(first);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let mut second = controller_with(store, resume).await;
    publish(&host, &second);
    until_event(&mut second, session_up).await;
    host.hub.publish(RemoteEvent::Set {
        at: 0,
        entry: fontaine_remote::mirror::Entry::User("x".repeat(fontaine_remote::HOST_FRAME_CAP)),
        agent: None,
    });
    until_event(&mut second, session_down).await;
    // Without the forgotten resume point the redial would replay the stand-in forever.
    tokio::time::timeout(
        SHORT_DIAL.attempt + SHORT_DIAL.max + Duration::from_secs(10),
        async {
            loop {
                if host.hub.snapshot_wanted() {
                    host.hub.provide_snapshot("{}");
                }
                let event =
                    tokio::time::timeout(Duration::from_millis(100), second.events.recv()).await;
                if let Ok(Some(ControllerEvent::Session(_, ClientEvent::Snapshot { .. }))) = event {
                    return;
                }
            }
        },
    )
    .await
    .expect("a snapshot after the redial");
    host.server.shutdown().await;
}

#[tokio::test]
async fn without_address_lookup_a_controller_is_refused_but_a_terminal_still_pairs() {
    let host = host().await;
    let (mut controller, store) = controller().await;
    controller.pair(*ticket(&host));
    let error = until_event(&mut controller, |e| match e {
        ControllerEvent::Pairing(ClientEvent::Failed(error)) => Some(format!("{error:?}")),
        _ => None,
    })
    .await;
    assert!(error.contains("ControllerNeedsRelay"), "{error}");
    assert!(
        host.session.asked.lock().unwrap().is_empty(),
        "no confirmation was asked"
    );
    assert!(
        host.session
            .refused
            .lock()
            .unwrap()
            .contains(&Reason::ControllerNeedsRelay)
    );
    assert!(!host.session.warnings.lock().unwrap().is_empty());
    assert!(store.bindings().unwrap().bindings.is_empty());

    let (_client, _store) = paired_client(&host, "laptop").await;
    let binding = HostBinding::mint(
        controller.node_id(),
        "Pixel".into(),
        BindingScope::Session,
        1,
    );
    assert_eq!(
        host.server.start_dialer(binding, Arc::new(|| false)),
        Err(DialError::NoAddressLookup)
    );
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_host_that_answers_paired_to_a_controller_pairing_is_too_old() {
    use fontaine_remote::protocol::{CLIENT_FRAME_CAP, HostMsg, Wait, read_frame, write_frame};
    use iroh::Endpoint;
    use iroh::endpoint::presets;

    let old_host = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![fontaine_remote::ALPN.to_vec()])
        .bind()
        .await
        .unwrap();
    let serving = old_host.clone();
    tokio::spawn(async move {
        while let Some(incoming) = serving.accept().await {
            let Ok(connection) = incoming.await else {
                continue;
            };
            let Ok((mut send, mut recv)) = connection.accept_bi().await else {
                continue;
            };
            let _ = read_frame(&mut recv, CLIENT_FRAME_CAP, Wait::Whole).await;
            let _ = write_frame(&mut send, &HostMsg::Paired).await;
            let _ = connection.closed().await;
        }
    });
    let (mut controller, store) = controller().await;
    controller.pair(Ticket::new(old_host.addr(), [1; 32], u64::MAX));
    let error = until_event(&mut controller, |e| match e {
        ControllerEvent::Pairing(ClientEvent::Failed(error)) => Some(error.to_string()),
        _ => None,
    })
    .await;
    assert_eq!(error, "this host is too old; update Fontaine");
    assert!(store.bindings().unwrap().bindings.is_empty());
    assert!(
        tokio::time::timeout(Duration::from_millis(300), async {
            until_event(&mut controller, session_up).await
        })
        .await
        .is_err()
    );
    old_host.close().await;
}

#[tokio::test]
async fn two_hosts_dialing_one_controller_are_two_independent_sessions() {
    let first = lookup_host().await;
    let second = lookup_host().await;
    let (mut controller, _store) = controller().await;
    let (_, a) = bind(&first, &mut controller).await;
    let (_, b) = bind(&second, &mut controller).await;
    assert_ne!(a, b);
    first.server.shutdown().await;
    second.server.shutdown().await;
}

#[tokio::test]
async fn an_incoming_control_connection_at_the_host_is_refused() {
    use iroh::Endpoint;
    use iroh::endpoint::presets;

    let host = host().await;
    let client = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .unwrap();
    let result = client
        .connect(ticket(&host).node.clone(), fontaine_remote::CONTROL_ALPN)
        .await;
    assert!(result.is_err());
    client.close().await;
    host.server.shutdown().await;
}

#[tokio::test]
async fn a_host_goodbye_on_the_control_link_removes_a_session_binding_and_nothing_else_does() {
    // The host's goodbye ends a session binding.
    let host = lookup_host().await;
    let (mut controller, store) = controller().await;
    let (_, session) = bind(&host, &mut controller).await;
    assert_eq!(
        store.bindings().unwrap().bindings.len(),
        1,
        "the Bye after Bound on the pairing connection leaves it"
    );

    // A lost connection leaves it. The app sees the session up a moment before the host has
    // registered it.
    for _ in 0..100 {
        if host.hub.device_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        host.hub
            .close_device(&controller.node_id().to_string(), Close::Overflow)
    );
    assert_eq!(until_event(&mut controller, session_down).await, session);
    assert_eq!(store.bindings().unwrap().bindings.len(), 1);

    // The session dials again; its goodbye is what ends the binding.
    until_event(&mut controller, session_up).await;
    for _ in 0..100 {
        if host.hub.device_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    host.server.shutdown().await;
    for _ in 0..100 {
        if store.bindings().unwrap().bindings.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("a session binding survived the host's goodbye");
}

#[tokio::test]
async fn a_project_binding_survives_the_hosts_goodbye() {
    let host = lookup_host().await;
    *host.session.scope.lock().unwrap() = Some(BindingScope::Project);
    let (mut controller, store) = controller().await;
    bind(&host, &mut controller).await;
    host.server.shutdown().await;
    until_event(&mut controller, session_down).await;
    assert_eq!(store.bindings().unwrap().bindings.len(), 1);
}

#[tokio::test]
async fn a_session_binding_unseen_for_a_week_is_pruned_when_the_controller_starts() {
    let store = Arc::new(MemoryControllerStore::default());
    let key = iroh::SecretKey::from_bytes(&[3; 32]).public();
    store
        .update_bindings(&mut |list| {
            list.upsert(ControllerBinding {
                id: BindingId([1; 16]),
                public_key: key,
                host_label: "box".into(),
                project: "p".into(),
                project_path: "/p".into(),
                scope: BindingScope::Session,
                created_at: 1,
                last_seen: 1,
            });
            list.upsert(ControllerBinding {
                id: BindingId([2; 16]),
                scope: BindingScope::Project,
                last_seen: 1,
                public_key: key,
                host_label: "box".into(),
                project: "p".into(),
                project_path: "/q".into(),
                created_at: 1,
            });
        })
        .unwrap();
    let _controller = controller_with(store.clone(), ResumePoints::default()).await;
    let kept = store.bindings().unwrap().bindings;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].scope, BindingScope::Project);
}
