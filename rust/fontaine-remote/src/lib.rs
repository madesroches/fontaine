//! Remote control of a live session over iroh: a paired device attaches to the session's
//! terminal UI from another machine. The crate knows nothing of the session; the host plugs in
//! through [`HostSession`] and the two stores. It owns the device wire model ([`mirror`]) and the
//! rules every device client follows ([`device`]), and does no file I/O of its own: the [`fs`]
//! helpers act only on a path the caller hands them.

pub mod binding;
pub mod client;
pub mod controller;
pub mod device;
pub mod dialer;
pub mod error_chain;
pub mod fs;
pub mod hub;
pub mod hyperlink;
pub mod inbox;
mod link;
pub mod mirror;
pub mod paired;
pub mod protocol;
pub mod server;
pub mod session;
pub mod ticket;
mod upload;

pub use binding::{
    BindingId, BindingScope, ControllerBinding, ControllerBindings, HostBinding, HostBindings,
    StoredBinding,
};
pub use client::{
    Accepted, AttachError, AttachOptions, Client, ClientEvent, PAIRING_WINDOW, Target, send_message,
};
pub use controller::{
    Controller, ControllerEvent, ControllerStore, MemoryControllerStore, ResumePoints, SessionKey,
};
pub use dialer::{DIAL_ATTEMPT, DIAL_FIRST, DIAL_MAX, DialError, DialTiming};
pub use hub::{Close, Hub, HubLimits, Registration, Waker};
pub use inbox::{Clock, MintError, Pairing, SystemClock};
pub use iroh::address_lookup::MemoryLookup;
pub use iroh::{EndpointAddr, PublicKey, RelayMap, RelayMode, SecretKey};
pub use mirror::{Applied, RemoteEvent, Snapshot, TranscriptSink, Transcripts};
pub use paired::{
    ClientStore, DeviceStore, MemoryClientStore, MemoryDeviceStore, PairedDevice, PairedDevices,
    SelectorError, StoredHost, fresh_key, friendly_names,
};
pub use protocol::{
    ALPN, Auth, CONTROL_ALPN, ClientMsg, ControlMsg, HOST_FRAME_CAP, HostMsg, IMAGE_CHUNK_BYTES,
    Level, MAX_FEEDBACK_BYTES, MAX_IMAGE_BYTES, MAX_IMAGES, MAX_MESSAGE_BYTES, MAX_TTL, ROOT_AGENT,
    Reason, Sender, SessionIdentity, SnapshotAssembler, WireAnswer, sanitize_label, short_node,
};
pub use server::{PAIRING_TIMEOUT, RemoteServer, ServerConfig, ServerError};
pub use session::{Bind, BindError, BoxFuture, ControllerState, Handled, HostSession, Revoked};
pub use ticket::{LINK_PREFIX, PREFIX, Ticket, TicketError};
