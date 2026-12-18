//! The frame loop a device or a controller runs against one session connection: reading host
//! frames on their own task, writing input and keepalives, and turning frames into events. Shared
//! by [`crate::Client`] and [`crate::Controller`].

use iroh::endpoint::{ConnectionError, RecvStream, SendStream};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::client::{AttachError, ClientEvent, connect_error};
use crate::mirror::RemoteEvent;
use crate::protocol::{
    ClientMsg, HOST_FRAME_CAP, HostMsg, SnapshotAssembler, Wait, read_frame, write_frame,
};
use crate::server::{IDLE_LIMIT, KEEPALIVE};

pub(crate) struct Link {
    pub(crate) send: SendStream,
    pub(crate) recv: RecvStream,
    pub(crate) connection: iroh::endpoint::Connection,
}

#[allow(clippy::large_enum_variant)] // read once and matched at once; never stored
pub(crate) enum Frame {
    Host(HostMsg),
    /// An I/O loss or a bad frame.
    Lost(AttachError),
    /// A whole frame arrived whose JSON this build cannot decode. Replaying it would fail the
    /// same way, so unlike `Lost` it makes the link forget its resume point.
    Undecodable(AttachError),
}

pub(crate) async fn next_frame<R: AsyncRead + Unpin>(
    recv: &mut R,
    connection: Option<&iroh::endpoint::Connection>,
) -> Frame {
    match read_frame(recv, HOST_FRAME_CAP, Wait::Body).await {
        Ok(body) => match serde_json::from_slice::<HostMsg>(&body) {
            Ok(message) => Frame::Host(message),
            Err(e) => Frame::Undecodable(AttachError::protocol_from("undecodable message", e)),
        },
        Err(crate::protocol::FrameError::Io(io)) => {
            Frame::Lost(match connection.and_then(|c| c.close_reason()) {
                Some(ConnectionError::ApplicationClosed(_)) | None => connect_error(io),
                Some(other) => connect_error(other),
            })
        }
        Err(other) => Frame::Lost(AttachError::protocol_from("bad frame", other)),
    }
}

/// How one connection ended.
pub(crate) enum Ended {
    /// Worth retrying.
    Lost(AttachError),
    /// The host said it is done, or refused for good.
    Over(Result<(), AttachError>),
}

#[derive(Default)]
pub(crate) struct Progress {
    pub(crate) epoch: Option<u64>,
    pub(crate) last_seq: Option<u64>,
    pub(crate) assembler: SnapshotAssembler,
    /// The host said goodbye on this connection.
    pub(crate) bye: bool,
}

/// Reads frames on their own task: `read_frame` is not cancel-safe, so it must never be a
/// `select!` branch that can lose to another one mid-frame.
pub(crate) fn spawn_reader<R: AsyncRead + Unpin + Send + 'static>(
    mut recv: R,
    connection: Option<iroh::endpoint::Connection>,
) -> (mpsc::Receiver<Frame>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(32);
    let task = tokio::spawn(async move {
        loop {
            let frame = next_frame(&mut recv, connection.as_ref()).await;
            let last = matches!(frame, Frame::Lost(_) | Frame::Undecodable(_));
            if tx.send(frame).await.is_err() || last {
                return;
            }
        }
    });
    (rx, task)
}

pub(crate) async fn pump(
    link: Link,
    events: &mpsc::UnboundedSender<ClientEvent>,
    input: &mut mpsc::UnboundedReceiver<ClientMsg>,
    progress: &mut Progress,
) -> Ended {
    let Link {
        mut send,
        recv,
        connection,
    } = link;
    let (frames, reader) = spawn_reader(recv, Some(connection));
    let ended = pump_frames(frames, &mut send, events, input, progress).await;
    reader.abort();
    ended
}

pub(crate) async fn pump_frames<W: AsyncWrite + Unpin>(
    mut frames: mpsc::Receiver<Frame>,
    send: &mut W,
    events: &mpsc::UnboundedSender<ClientEvent>,
    input: &mut mpsc::UnboundedReceiver<ClientMsg>,
    progress: &mut Progress,
) -> Ended {
    let mut keepalive = tokio::time::interval(KEEPALIVE);
    keepalive.reset();
    let mut last_heard = Instant::now();
    loop {
        tokio::select! {
            frame = frames.recv() => {
                last_heard = Instant::now();
                match frame {
                    None => return Ended::Lost(AttachError::Closed),
                    Some(Frame::Lost(error)) => return Ended::Lost(error),
                    Some(Frame::Undecodable(error)) => {
                        progress.epoch = None;
                        progress.last_seq = None;
                        return Ended::Lost(error);
                    }
                    Some(Frame::Host(message)) => {
                        if let Some(ended) = apply(message, events, progress) {
                            return ended;
                        }
                    }
                }
            }
            message = input.recv() => {
                let Some(message) = message else {
                    return Ended::Over(Ok(()));
                };
                if write_frame(send, &message).await.is_err() {
                    // The message is lost with the connection; the caller sees the reconnect.
                    return Ended::Lost(AttachError::Closed);
                }
            }
            _ = keepalive.tick() => {
                if last_heard.elapsed() >= IDLE_LIMIT {
                    return Ended::Lost(AttachError::Timeout);
                }
                if write_frame(send, &ClientMsg::Ping).await.is_err() {
                    return Ended::Lost(AttachError::Closed);
                }
            }
        }
    }
}

pub(crate) fn apply(
    message: HostMsg,
    events: &mpsc::UnboundedSender<ClientEvent>,
    progress: &mut Progress,
) -> Option<Ended> {
    match message {
        HostMsg::Ping | HostMsg::Paired => {}
        HostMsg::Bound { .. } => {
            return Some(Ended::Over(Err(AttachError::protocol(
                "a binding outside a pairing",
            ))));
        }
        HostMsg::Snapshot {
            epoch,
            seq,
            part,
            of,
            state,
        } => {
            if let Some((epoch, seq, state)) = progress.assembler.push(epoch, seq, part, of, state)
            {
                progress.epoch = Some(epoch);
                progress.last_seq = Some(seq);
                let _ = events.send(ClientEvent::Snapshot { epoch, seq, state });
            }
        }
        HostMsg::Event {
            event: RemoteEvent::Oversized,
            ..
        } => {
            // The host's stand-in for an event too large to send. Skipping it would leave the
            // device out of step, and a resume would replay the same stand-in, so progress is
            // dropped and the reconnect gets a snapshot.
            progress.epoch = None;
            progress.last_seq = None;
            return Some(Ended::Lost(AttachError::protocol(
                "an event was too large to send",
            )));
        }
        HostMsg::Event { epoch, seq, event } => {
            // An event after a gap would corrupt the mirror; reconnecting resumes from the last
            // one applied.
            if progress.epoch == Some(epoch)
                && progress.last_seq.is_some_and(|last| seq != last + 1)
            {
                return Some(Ended::Lost(AttachError::protocol("an event was missing")));
            }
            progress.epoch = Some(epoch);
            progress.last_seq = Some(seq);
            let _ = events.send(ClientEvent::Event { epoch, seq, event });
        }
        HostMsg::Notice { severity, text } => {
            let _ = events.send(ClientEvent::Notice { severity, text });
        }
        HostMsg::Accepted { message_id } => {
            let _ = events.send(ClientEvent::Accepted { message_id });
        }
        HostMsg::PromptRejected { message_id, reason } => {
            let _ = events.send(ClientEvent::PromptRejected { message_id, reason });
        }
        HostMsg::Rejected { reason } => {
            return Some(Ended::Over(Err(AttachError::Rejected(reason))));
        }
        HostMsg::Bye => {
            progress.bye = true;
            let _ = events.send(ClientEvent::Bye);
            return Some(Ended::Over(Ok(())));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;

    use super::*;
    use crate::protocol::encode_frame;

    #[tokio::test(start_paused = true)]
    async fn a_keepalive_and_input_during_a_slow_frame_leave_the_stream_intact() {
        let (device, mut host) = tokio::io::duplex(1024);
        let (device_read, mut device_write) = tokio::io::split(device);
        let (frames, reader) = spawn_reader(device_read, None);
        let (events, mut seen) = mpsc::unbounded_channel();
        let (input_tx, mut input) = mpsc::unbounded_channel();
        let mut progress = Progress::default();
        let pump = tokio::spawn(async move {
            pump_frames(
                frames,
                &mut device_write,
                &events,
                &mut input,
                &mut progress,
            )
            .await
        });

        let body = encode_frame(&HostMsg::Event {
            epoch: 1,
            seq: 1,
            event: RemoteEvent::Truncate {
                len: 1,
                agent: None,
            },
        });
        let mut wire = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        wire.extend_from_slice(&body);
        // Half a length prefix, then silence past a keepalive tick: the interrupted read must
        // not lose these bytes.
        host.write_all(&wire[..2]).await.unwrap();
        tokio::time::sleep(KEEPALIVE + Duration::from_secs(1)).await;
        input_tx.send(ClientMsg::Interrupt).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        host.write_all(&wire[2..6]).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        host.write_all(&wire[6..]).await.unwrap();

        let Some(ClientEvent::Event { seq, event, .. }) = seen.recv().await else {
            panic!("the event was not delivered intact");
        };
        assert_eq!(
            (seq, event),
            (
                1,
                RemoteEvent::Truncate {
                    len: 1,
                    agent: None
                }
            )
        );

        // The device wrote a ping and the interrupt meanwhile, each whole.
        let first = crate::protocol::read_frame(&mut host, 1024, Wait::Body)
            .await
            .unwrap();
        let second = crate::protocol::read_frame(&mut host, 1024, Wait::Body)
            .await
            .unwrap();
        assert!(matches!(
            serde_json::from_slice(&first),
            Ok(ClientMsg::Ping | ClientMsg::Interrupt)
        ));
        assert!(matches!(
            serde_json::from_slice(&second),
            Ok(ClientMsg::Ping | ClientMsg::Interrupt)
        ));
        pump.abort();
        reader.abort();
    }

    async fn pump_with(frames: Vec<Vec<u8>>, close_after: bool) -> (Ended, Progress) {
        let (device, mut host) = tokio::io::duplex(1 << 16);
        let (device_read, mut device_write) = tokio::io::split(device);
        let (frames_rx, reader) = spawn_reader(device_read, None);
        let (events, _seen) = mpsc::unbounded_channel();
        let (_input_tx, mut input) = mpsc::unbounded_channel();
        let mut progress = Progress::default();
        for body in frames {
            let mut wire = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
            wire.extend_from_slice(&body);
            host.write_all(&wire).await.unwrap();
        }
        if close_after {
            drop(host);
        }
        let ended = pump_frames(
            frames_rx,
            &mut device_write,
            &events,
            &mut input,
            &mut progress,
        )
        .await;
        reader.abort();
        (ended, progress)
    }

    fn event_frame(seq: u64) -> Vec<u8> {
        encode_frame(&HostMsg::Event {
            epoch: 1,
            seq,
            event: RemoteEvent::Truncate {
                len: 0,
                agent: None,
            },
        })
    }

    #[tokio::test]
    async fn an_undecodable_event_ends_the_link_and_clears_the_resume_point() {
        let malformed =
            br#"{"type":"event","epoch":1,"seq":2,"event":{"kind":"set","entry":{"User":"x"}}}"#;
        let (ended, progress) = pump_with(vec![event_frame(1), malformed.to_vec()], false).await;
        assert!(matches!(ended, Ended::Lost(_)));
        assert_eq!((progress.epoch, progress.last_seq), (None, None));
    }

    #[tokio::test]
    async fn a_lost_stream_keeps_the_resume_point() {
        let (ended, progress) = pump_with(vec![event_frame(1)], true).await;
        assert!(matches!(ended, Ended::Lost(_)));
        assert_eq!((progress.epoch, progress.last_seq), (Some(1), Some(1)));
    }
}
