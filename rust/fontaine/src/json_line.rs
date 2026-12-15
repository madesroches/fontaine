//! The layer both JSON-line adapters (ACP and the Claude Agent SDK) share: requests Fontaine
//! writes to the peer on stdout, matched back by id to the caller that waits for the answer. A
//! request carries a permission prompt, so every way of getting no answer is an error the caller
//! turns into a denial. Each protocol keeps its framing and its reader.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use fontaine_sdk::tools::lock::lock;
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};

/// Why a request to the peer got no answer. Every one is a denial for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// The peer closed its end, or the run ended.
    Disconnected,
    /// The request was withdrawn: its turn was cancelled, or the peer cancelled it.
    Cancelled,
    /// The peer answered with an error.
    Rejected(String),
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RequestError::Disconnected => f.write_str("the other end disconnected"),
            RequestError::Cancelled => f.write_str("the request was cancelled"),
            RequestError::Rejected(why) => {
                write!(f, "the other end answered with an error: {why}")
            }
        }
    }
}

impl std::error::Error for RequestError {}

/// How long a reader waits for a chunk: forever, in effect.
pub const READ_IDLE: Duration = Duration::from_secs(60 * 60 * 24 * 365);

type Answer = Result<Value, RequestError>;

struct Pending {
    tx: oneshot::Sender<Answer>,
    /// The session whose turn asked, so cancelling it withdraws the request.
    scope: Option<String>,
}

/// The pending map. It is also the lock that makes "has the link ended?" and "register the
/// request" one step, so a request cannot slip in after `end` drained the map.
#[derive(Default)]
struct Table {
    pending: HashMap<String, Pending>,
}

/// What the writer task is asked to do.
enum Out {
    Line(Value),
    /// Answers once everything before it has been written.
    Flush(oneshot::Sender<()>),
}

/// The receiving end of a link's output, handed to `write_loop`.
pub struct Outbox(mpsc::UnboundedReceiver<Out>);

pub struct Link {
    out: mpsc::UnboundedSender<Out>,
    table: Mutex<Table>,
    next_id: AtomicU64,
    ended: watch::Sender<bool>,
    cancel_frame: fn(&str) -> Value,
}

/// Withdraws a request whose asker went away before the peer answered, so the peer stops
/// waiting for it.
struct PendingGuard<'a> {
    link: &'a Link,
    id: String,
    done: bool,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let removed = lock(&self.link.table, "pending requests")
            .pending
            .remove(&self.id);
        if removed.is_some() {
            self.link.send((self.link.cancel_frame)(&self.id));
        }
    }
}

impl Link {
    /// `cancel_frame` builds the line that tells the peer to stop waiting for a request id.
    pub fn new(cancel_frame: fn(&str) -> Value) -> (Link, Outbox) {
        let (out, rx) = mpsc::unbounded_channel();
        let link = Link {
            out,
            table: Mutex::default(),
            next_id: AtomicU64::new(1),
            ended: watch::channel(false).0,
            cancel_frame,
        };
        (link, Outbox(rx))
    }

    /// Writes one line to the peer.
    pub fn send(&self, line: Value) {
        // The writer task owns the pipe; a closed channel means the run is over.
        let _ = self.out.send(Out::Line(line));
    }

    /// Waits until everything sent so far has been written.
    pub async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.out.send(Out::Flush(tx)).is_ok() {
            // A writer that stopped drops the sender, which is as flushed as it will get.
            let _ = rx.await;
        }
    }

    /// Allocates an id, registers it, writes `frame(id)` and waits, without a time limit, for
    /// the answer. `scope` is the session whose turn asks. Fails at once with `Disconnected`
    /// once the link has ended.
    pub async fn request(
        &self,
        scope: Option<&str>,
        frame: impl FnOnce(&str) -> Value,
    ) -> Result<Value, RequestError> {
        let id = format!("fontaine-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        {
            let mut table = lock(&self.table, "pending requests");
            if *self.ended.borrow() {
                return Err(RequestError::Disconnected);
            }
            table.pending.insert(
                id.clone(),
                Pending {
                    tx,
                    scope: scope.map(str::to_string),
                },
            );
        }
        let mut guard = PendingGuard {
            link: self,
            id: id.clone(),
            done: false,
        };
        self.send(frame(&id));
        let answer = rx.await.unwrap_or(Err(RequestError::Disconnected));
        guard.done = true;
        answer
    }

    /// Resolves request `id`; an answer to nothing is ignored.
    pub fn resolve(&self, id: &str, answer: Result<Value, RequestError>) {
        let removed = lock(&self.table, "pending requests").pending.remove(id);
        if let Some(pending) = removed {
            // The asker may have given up; its guard already withdrew the request.
            let _ = pending.tx.send(answer);
        }
    }

    /// Withdraws every request tagged `scope`: tells the peer and resolves each as `Cancelled`.
    pub fn cancel_scope(&self, scope: &str) {
        let withdrawn: Vec<(String, Pending)> = {
            let mut table = lock(&self.table, "pending requests");
            let ids: Vec<String> = table
                .pending
                .iter()
                .filter(|(_, p)| p.scope.as_deref() == Some(scope))
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| table.pending.remove(&id).map(|p| (id, p)))
                .collect()
        };
        for (id, pending) in withdrawn {
            self.send((self.cancel_frame)(&id));
            // The asker may have given up already.
            let _ = pending.tx.send(Err(RequestError::Cancelled));
        }
    }

    /// The peer is gone: marks the link ended and fails every pending request, so each caller
    /// denies.
    pub fn end(&self) {
        let all: Vec<Pending> = {
            let mut table = lock(&self.table, "pending requests");
            self.ended.send_replace(true);
            table.pending.drain().map(|(_, p)| p).collect()
        };
        for pending in all {
            let _ = pending.tx.send(Err(RequestError::Disconnected));
        }
    }

    #[cfg(test)]
    pub fn has_ended(&self) -> bool {
        *self.ended.borrow()
    }

    /// Waits until the link has ended.
    pub async fn wait_ended(&self) {
        let mut rx = self.ended.subscribe();
        // The sender lives as long as the link does.
        let _ = rx.wait_for(|ended| *ended).await;
    }
}

/// Writes each line, newline-terminated, and answers flushes in order. A write error calls
/// `on_closed` once and stops: a closed stdout is the peer's decision.
pub async fn write_loop<W: AsyncWrite + Unpin>(
    mut outbox: Outbox,
    mut out: W,
    on_closed: impl FnOnce(),
) {
    while let Some(next) = outbox.0.recv().await {
        let value = match next {
            Out::Line(value) => value,
            Out::Flush(done) => {
                let _ = done.send(());
                continue;
            }
        };
        let mut bytes = serde_json::to_vec(&value).expect("a JSON value serializes");
        bytes.push(b'\n');
        let wrote = async {
            out.write_all(&bytes).await?;
            out.flush().await
        };
        if wrote.await.is_err() {
            on_closed();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, BufReader};

    fn cancel(id: &str) -> Value {
        json!({"cancel": id})
    }

    fn frame(id: &str) -> Value {
        json!({"id": id})
    }

    type Lines = tokio::io::Lines<BufReader<tokio::io::DuplexStream>>;

    fn rig() -> (Arc<Link>, Lines) {
        let (link, outbox) = Link::new(cancel);
        let (stdout, peer) = tokio::io::duplex(1 << 16);
        tokio::spawn(write_loop(outbox, stdout, || {}));
        (Arc::new(link), BufReader::new(peer).lines())
    }

    async fn hear(peer: &mut Lines) -> Value {
        let line = peer.next_line().await.unwrap().unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[tokio::test]
    async fn a_request_is_written_and_answered_by_its_id() {
        let (link, mut peer) = rig();
        let asker = link.clone();
        let asked = tokio::spawn(async move { asker.request(None, frame).await });
        let sent = hear(&mut peer).await;
        let id = sent["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("fontaine-"));
        assert!(id["fontaine-".len()..].parse::<u64>().is_ok());
        link.resolve(&id, Ok(json!("yes")));
        assert_eq!(asked.await.unwrap(), Ok(json!("yes")));
    }

    #[tokio::test]
    async fn an_answer_to_an_unknown_id_is_ignored() {
        let (link, mut peer) = rig();
        let asker = link.clone();
        let asked = tokio::spawn(async move { asker.request(None, frame).await });
        let id = hear(&mut peer).await["id"].as_str().unwrap().to_string();
        link.resolve("fontaine-999", Ok(json!("stray")));
        tokio::task::yield_now().await;
        assert!(!asked.is_finished());
        link.resolve(&id, Ok(json!("real")));
        assert_eq!(asked.await.unwrap(), Ok(json!("real")));
    }

    #[tokio::test]
    async fn end_fails_a_pending_request_and_every_later_one_writes_nothing() {
        let (link, mut peer) = rig();
        let asker = link.clone();
        let asked = tokio::spawn(async move { asker.request(None, frame).await });
        hear(&mut peer).await;
        link.end();
        assert_eq!(asked.await.unwrap(), Err(RequestError::Disconnected));
        assert!(link.has_ended());
        assert_eq!(
            link.request(None, frame).await,
            Err(RequestError::Disconnected)
        );
        link.send(json!({"marker": true}));
        assert_eq!(hear(&mut peer).await, json!({"marker": true}));
    }

    #[tokio::test]
    async fn cancel_scope_withdraws_only_that_scopes_requests() {
        let (link, mut peer) = rig();
        let (a, b) = (link.clone(), link.clone());
        let mine = tokio::spawn(async move { a.request(Some("s1"), frame).await });
        let first = hear(&mut peer).await["id"].as_str().unwrap().to_string();
        let other = tokio::spawn(async move { b.request(Some("s2"), frame).await });
        let second = hear(&mut peer).await["id"].as_str().unwrap().to_string();
        link.cancel_scope("s1");
        assert_eq!(hear(&mut peer).await, json!({"cancel": first}));
        assert_eq!(mine.await.unwrap(), Err(RequestError::Cancelled));
        tokio::task::yield_now().await;
        assert!(!other.is_finished());
        link.resolve(&second, Ok(json!(1)));
        assert_eq!(other.await.unwrap(), Ok(json!(1)));
    }

    #[tokio::test]
    async fn a_dropped_request_writes_one_cancel_and_an_answered_one_none() {
        let (link, mut peer) = rig();
        let asker = link.clone();
        let dropped = tokio::spawn(async move { asker.request(None, frame).await });
        let id = hear(&mut peer).await["id"].as_str().unwrap().to_string();
        dropped.abort();
        let _ = dropped.await;
        assert_eq!(hear(&mut peer).await, json!({"cancel": id}));

        let asker = link.clone();
        let answered = tokio::spawn(async move { asker.request(None, frame).await });
        let id = hear(&mut peer).await["id"].as_str().unwrap().to_string();
        link.resolve(&id, Ok(json!(0)));
        answered.await.unwrap().unwrap();
        link.send(json!({"marker": true}));
        assert_eq!(hear(&mut peer).await, json!({"marker": true}));
    }

    #[tokio::test]
    async fn a_write_error_calls_on_closed_and_flush_waits_for_earlier_lines() {
        let (link, mut peer) = rig();
        link.send(json!({"n": 1}));
        link.flush().await;
        assert_eq!(hear(&mut peer).await, json!({"n": 1}));

        let (link, outbox) = Link::new(cancel);
        let (stdout, peer) = tokio::io::duplex(64);
        drop(peer);
        let (closed_tx, closed_rx) = oneshot::channel();
        tokio::spawn(write_loop(outbox, stdout, move || {
            let _ = closed_tx.send(());
        }));
        link.send(json!({"n": 2}));
        tokio::time::timeout(Duration::from_secs(5), closed_rx)
            .await
            .expect("on_closed runs")
            .expect("on_closed sends");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn no_request_waits_forever_when_the_link_ends_around_it() {
        for _ in 0..50 {
            let (link, _peer) = rig();
            let askers: Vec<_> = (0..16)
                .map(|_| {
                    let link = link.clone();
                    tokio::spawn(async move { link.request(None, frame).await })
                })
                .collect();
            let ender = link.clone();
            tokio::spawn(async move { ender.end() });
            for asker in askers {
                let answer = tokio::time::timeout(Duration::from_secs(5), asker)
                    .await
                    .expect("the request resolves")
                    .unwrap();
                assert_eq!(answer, Err(RequestError::Disconnected));
            }
        }
    }
}
