//! The session's side of a binding: dial the controller by node id, prove the binding by signing
//! the controller's nonce, then serve it like any attached device. One task per binding, which
//! never blocks the session and reports only through [`crate::HostSession`] hooks.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;

use crate::binding::{self, BindingId, HostBinding};
use crate::protocol::{
    Auth, CONTROL_ALPN, CONTROL_FRAME_CAP, ClientMsg, ControlMsg, Reason, VERSION, Wait,
    parse_hello, read_frame, write_frame,
};
use crate::server::{LINGER, Served, Shared, clean_label, serve_device};
use crate::session::{ControllerState, Revoked};

pub const DIAL_FIRST: Duration = Duration::from_secs(1);
pub const DIAL_MAX: Duration = Duration::from_secs(8);
/// How long one attempt may take, from connecting to the controller's hello.
pub const DIAL_ATTEMPT: Duration = Duration::from_secs(8);

/// The timing of a session's dials out to its controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialTiming {
    /// How long one attempt may take, from connecting to the controller's hello.
    pub attempt: Duration,
    /// The wait before the first redial; it doubles up to `max`.
    pub first: Duration,
    pub max: Duration,
}

impl Default for DialTiming {
    fn default() -> DialTiming {
        DialTiming {
            attempt: DIAL_ATTEMPT,
            first: DIAL_FIRST,
            max: DIAL_MAX,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DialError {
    /// The endpoint has no address lookup, so it cannot find a controller by node id.
    NoAddressLookup,
}

impl std::fmt::Display for DialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DialError::NoAddressLookup => f.write_str(
                "controller bindings need address lookup: set `[remote] relay = \"default\"`",
            ),
        }
    }
}

impl std::error::Error for DialError {}

pub(crate) struct ControllerDialer {
    pub(crate) binding: HostBinding,
    state: Arc<Mutex<ControllerState>>,
    stop: watch::Sender<bool>,
}

impl ControllerDialer {
    pub(crate) fn start(
        shared: Arc<Shared>,
        binding: HostBinding,
        revoked: Revoked,
    ) -> ControllerDialer {
        let state = Arc::new(Mutex::new(ControllerState::Waiting));
        let (stop, stopped) = watch::channel(false);
        tokio::spawn(dial_loop(
            shared,
            binding.clone(),
            revoked,
            state.clone(),
            stopped,
        ));
        ControllerDialer {
            binding,
            state,
            stop,
        }
    }

    pub(crate) fn state(&self) -> ControllerState {
        *self
            .state
            .lock()
            .expect("the dialer state lock is poisoned")
    }

    /// Asks the task to close its connection and end; it finishes on its own.
    pub(crate) fn stop(self) {
        let _ = self.stop.send(true);
    }
}

enum Attempt {
    Up(Up),
    Lost,
    Rejected(Reason),
}

struct Up {
    connection: iroh::endpoint::Connection,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
    label: String,
    resume: Option<(u64, u64)>,
}

async fn handshake(shared: &Shared, binding: &HostBinding) -> Attempt {
    let attempt = async {
        let connection = shared
            .endpoint
            .connect(binding.controller, CONTROL_ALPN)
            .await
            .ok()?;
        let (mut send, mut recv) = connection.open_bi().await.ok()?;
        write_frame(&mut send, &ControlMsg::Hello { v: VERSION })
            .await
            .ok()?;
        let challenge = read_frame(&mut recv, CONTROL_FRAME_CAP, Wait::Whole)
            .await
            .ok()?;
        let nonce = match serde_json::from_slice::<ControlMsg>(&challenge).ok()? {
            ControlMsg::Challenge { nonce } => binding::decode_nonce(&nonce)?,
            _ => return None,
        };
        let signature = binding::prove(binding, &nonce, &shared.endpoint.id());
        write_frame(
            &mut send,
            &ControlMsg::Proof {
                binding: binding.id,
                signature: binding::encode_signature(&signature),
            },
        )
        .await
        .ok()?;
        let body = read_frame(&mut recv, CONTROL_FRAME_CAP, Wait::Whole)
            .await
            .ok()?;
        if let Ok(ControlMsg::Rejected { reason }) = serde_json::from_slice::<ControlMsg>(&body) {
            return Some(Attempt::Rejected(reason));
        }
        let Ok(ClientMsg::Hello {
            label,
            auth: Auth::Resume { epoch, last_seq },
            ..
        }) = parse_hello(&body)
        else {
            return None;
        };
        Some(Attempt::Up(Up {
            connection,
            send,
            recv,
            label: clean_label(&label),
            resume: epoch.zip(last_seq),
        }))
    };
    match tokio::time::timeout(shared.dial.attempt, attempt).await {
        Ok(Some(attempt)) => attempt,
        Ok(None) | Err(_) => Attempt::Lost,
    }
}

fn set(
    shared: &Shared,
    binding: &HostBinding,
    cell: &Mutex<ControllerState>,
    state: ControllerState,
) {
    *cell.lock().expect("the dialer state lock is poisoned") = state;
    shared.session.controller_state(binding, state);
}

/// Resolves once the dialer is told to stop. The guard `wait_for` returns is not `Send`, so it
/// is dropped here rather than carried across an await.
async fn stop_requested(stopped: &mut watch::Receiver<bool>) {
    let _ = stopped.wait_for(|stop| *stop).await;
}

async fn dial_loop(
    shared: Arc<Shared>,
    binding: HostBinding,
    revoked: Revoked,
    cell: Arc<Mutex<ControllerState>>,
    mut stopped: watch::Receiver<bool>,
) {
    let from = binding.controller.to_string();
    let mut backoff = shared.dial.first;
    // A freshly paired controller may not have stored its binding when the first dial lands, so
    // one `NotPaired` is retried before the binding is given up on.
    let mut forgiven = false;
    set(&shared, &binding, &cell, ControllerState::Waiting);
    loop {
        if *stopped.borrow() {
            return;
        }
        if revoked() {
            set(&shared, &binding, &cell, ControllerState::Inert);
            return;
        }
        let attempt = tokio::select! {
            attempt = handshake(&shared, &binding) => attempt,
            _ = stop_requested(&mut stopped) => return,
        };
        match attempt {
            Attempt::Rejected(Reason::NotPaired) if forgiven => {
                set(&shared, &binding, &cell, ControllerState::Inert);
                return;
            }
            Attempt::Rejected(Reason::NotPaired) => forgiven = true,
            Attempt::Rejected(_) | Attempt::Lost => {}
            Attempt::Up(Up {
                connection,
                mut send,
                recv,
                label,
                resume,
            }) => {
                forgiven = true;
                set(&shared, &binding, &cell, ControllerState::Connected);
                let serve = serve_device(
                    &connection,
                    &shared,
                    &from,
                    &label,
                    resume,
                    &mut send,
                    recv,
                    &revoked,
                );
                tokio::pin!(serve);
                let served = tokio::select! {
                    served = &mut serve => Some(served),
                    _ = stop_requested(&mut stopped) => {
                        shared.hub.close_device(&from, crate::hub::Close::Bye);
                        let _ = tokio::time::timeout(LINGER * 2, &mut serve).await;
                        None
                    }
                };
                connection.close(0u32.into(), b"done");
                let Some(served) = served else {
                    return;
                };
                if matches!(served, Served::Refused) {
                    return;
                }
                // A controller that left or dropped is dialed again from the start.
                backoff = shared.dial.first;
                set(&shared, &binding, &cell, ControllerState::Waiting);
            }
        }
        tokio::select! {
            () = tokio::time::sleep(backoff) => {}
            _ = stop_requested(&mut stopped) => return,
        }
        backoff = (backoff * 2).min(shared.dial.max);
    }
}

impl Shared {
    pub(crate) fn start_dialer(
        self: &Arc<Shared>,
        binding: HostBinding,
        revoked: Revoked,
    ) -> Result<(), DialError> {
        if !self.lookup {
            return Err(DialError::NoAddressLookup);
        }
        let mut dialers = self
            .dialers
            .lock()
            .expect("the dialer map lock is poisoned");
        let replaced: Vec<BindingId> = dialers
            .iter()
            .filter(|(_, d)| d.binding.controller == binding.controller)
            .map(|(id, _)| *id)
            .collect();
        for id in replaced {
            if let Some(old) = dialers.remove(&id) {
                old.stop();
            }
        }
        let id = binding.id;
        dialers.insert(id, ControllerDialer::start(self.clone(), binding, revoked));
        Ok(())
    }

    pub(crate) fn stop_dialer(&self, id: &BindingId) -> bool {
        let removed = self
            .dialers
            .lock()
            .expect("the dialer map lock is poisoned")
            .remove(id);
        match removed {
            Some(dialer) => {
                dialer.stop();
                true
            }
            None => false,
        }
    }

    pub(crate) fn stop_all_dialers(&self) {
        let all: Vec<ControllerDialer> = self
            .dialers
            .lock()
            .expect("the dialer map lock is poisoned")
            .drain()
            .map(|(_, d)| d)
            .collect();
        for dialer in all {
            dialer.stop();
        }
    }

    pub(crate) fn dialer_states(&self) -> Vec<(BindingId, ControllerState)> {
        let mut states: Vec<_> = self
            .dialers
            .lock()
            .expect("the dialer map lock is poisoned")
            .iter()
            .map(|(id, d)| (*id, d.state()))
            .collect();
        states.sort_by_key(|(id, _)| id.0);
        states
    }
}
