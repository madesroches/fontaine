//! The host's side of an attach, as the crate sees it: what the session decides, so the crate
//! itself knows nothing of terminals, ledgers or dialogs.

use std::future::Future;
use std::pin::Pin;

use std::sync::Arc;

use crate::binding::HostBinding;
use crate::protocol::{ClientMsg, Level, Reason, Sender};

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What a client message came to, to be told to that device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Handled {
    Accepted {
        message_id: String,
    },
    Rejected {
        message_id: String,
        reason: Reason,
    },
    /// Something the device should read: a refused answer, a refused command.
    Notice {
        severity: Level,
        text: String,
    },
    /// Nothing to tell it.
    Silent,
}

/// Whether a registration's authority is gone, checked on every frame and keepalive. A source that
/// cannot be read counts as gone.
pub type Revoked = Arc<dyn Fn() -> bool + Send + Sync>;

/// What the host made of a controller pairing: the binding it keeps, what the controller is told
/// about it, and the check that ends the binding's connections once it is gone.
pub struct Bind {
    pub binding: HostBinding,
    pub host_label: String,
    pub project: String,
    pub project_path: String,
    pub revoked: Revoked,
}

pub type BindError = Box<dyn std::error::Error + Send + Sync>;

/// Where a session's dialer stands with its controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControllerState {
    /// Not connected; dialing again after a backoff.
    Waiting,
    Connected,
    /// Stopped for good in this session: the controller forgot the binding or it was revoked.
    Inert,
}

pub trait HostSession: Send + Sync {
    /// A prompt, a slash line, an answer or an interrupt from an attached device. Must not
    /// block: it runs on the connection's task and the loop applies the effect.
    fn client_message(&self, from: &Sender, label: &str, message: ClientMsg) -> Handled;

    /// A message with images from a device. Each image is the bytes as uploaded, unchecked. The
    /// default is for a host that does not advertise `Status::images`. Unlike the others it may
    /// block briefly on disk I/O to save the images.
    /// Answer a failure with `Handled::Rejected`: a `Notice` names no message, so the device's
    /// images would stay locked.
    fn image_prompt(
        &self,
        from: &Sender,
        label: &str,
        message_id: String,
        text: String,
        images: Vec<Vec<u8>>,
    ) -> Handled {
        let _ = (from, label, text, images);
        Handled::Rejected {
            message_id,
            reason: Reason::Malformed,
        }
    }

    /// A device presented a valid pairing secret. Resolves to whether the person at the host
    /// terminal confirmed it. Dropping the future is how a client disconnect, or the timeout,
    /// closes the host's dialog.
    /// `controller` is set when the device asks to be bound as the session's controller.
    fn confirm_pairing(&self, node: &Sender, label: &str, controller: bool) -> BoxFuture<bool>;

    /// A controller pairing was confirmed: mint its binding without keeping it. An `Err` refuses
    /// the pairing.
    fn bind(&self, controller: &iroh::PublicKey, label: &str) -> Result<Bind, BindError>;

    /// The controller was told of the binding `bind` made: persist and record it. An `Err` is
    /// warned of and the binding is not dialed.
    fn bound(&self, bind: &Bind) -> Result<(), BindError>;

    /// A binding's dialer changed state.
    fn controller_state(&self, binding: &HostBinding, state: ControllerState);

    /// A device paired and was stored.
    fn paired(&self, node: &Sender, label: &str);

    /// A device's connection was accepted and registered.
    fn attached(&self, node: &Sender, label: &str);

    fn detached(&self, node: &Sender);

    /// A connection was refused before or during the handshake.
    fn refused(&self, reason: Reason, node: &Sender);

    /// Something the person at the host should hear of, such as a store that could not be
    /// written. The implementation renders the error's chain after the context.
    fn warn(&self, context: &str, error: &(dyn std::error::Error + 'static));
}
