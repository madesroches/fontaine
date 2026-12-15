//! The two ends of the ACP stream: one task reads stdin and dispatches each line, one task owns
//! stdout so lines never interleave. Requests Fontaine makes of the client (`session/request_permission`,
//! `elicitation/create`) are correlated by id here, and every one of them fails closed when the
//! client goes away or cancels the session.

use std::sync::Arc;

use fontaine_sdk::core::line_reader::{LineReader, ReadFail};
use futures::future::BoxFuture;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use super::wire::{self, Inbound, RpcError};
use crate::json_line::{self, Link, READ_IDLE};

pub use crate::json_line::RequestError;

/// What a handled request comes to: the response, and work to start once it is written, such as
/// the first turn of a session the response announces.
pub struct Reply {
    pub result: Result<Value, RpcError>,
    pub after: Option<Box<dyn FnOnce() + Send>>,
}

impl From<Result<Value, RpcError>> for Reply {
    fn from(result: Result<Value, RpcError>) -> Reply {
        Reply {
            result,
            after: None,
        }
    }
}

/// What the lines of the client are handed to.
pub trait Handler: Send + Sync {
    /// The code before the returned future's first await runs in the reader, in line order; the
    /// future itself runs on its own task, so a long `session/prompt` never holds up a
    /// `session/cancel` or a permission answer behind it.
    fn request(
        &self,
        conn: &Arc<Connection>,
        method: &str,
        params: Value,
    ) -> BoxFuture<'static, Reply>;

    fn notification(&self, conn: &Arc<Connection>, method: &str, params: Value);
}

pub struct Connection {
    link: Link,
}

impl Connection {
    /// Starts the reader and the writer over `stdin` and `stdout`.
    pub fn start<R, W>(stdin: R, stdout: W, handler: Arc<dyn Handler>) -> Arc<Connection>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (link, outbox) = Link::new(wire::cancel_request);
        let conn = Arc::new(Connection { link });
        let closed = conn.clone();
        // A closed stdout is the client's decision: nothing more can be said.
        tokio::spawn(json_line::write_loop(outbox, stdout, move || {
            closed.link.end();
        }));
        tokio::spawn(read_loop(conn.clone(), stdin, handler));
        conn
    }

    /// Writes one line to stdout.
    pub fn send(&self, value: Value) {
        self.link.send(value);
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(wire::notification(method, params));
    }

    /// Waits until everything sent so far has been written.
    pub async fn flush(&self) {
        self.link.flush().await;
    }

    /// Asks the client and waits, without a time limit, for its answer. `scope` is the session
    /// whose turn asks: cancelling the session withdraws the request.
    pub async fn request(
        &self,
        scope: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, RequestError> {
        self.link
            .request(scope, |id| wire::request(id, method, params))
            .await
    }

    /// Withdraws every request the session's turn is waiting on.
    pub fn cancel_scope(&self, scope: &str) {
        self.link.cancel_scope(scope);
    }

    /// The input is over for good: the client is gone or sent something unreadable.
    fn end_input(&self) {
        self.link.end();
    }

    #[cfg(test)]
    fn input_ended(&self) -> bool {
        self.link.has_ended()
    }

    /// Waits until the client closed its end.
    pub async fn wait_ended(&self) {
        self.link.wait_ended().await;
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    conn: Arc<Connection>,
    stdin: R,
    handler: Arc<dyn Handler>,
) {
    let mut lines = LineReader::new(stdin);
    loop {
        let line = match lines.next_line(READ_IDLE).await {
            Ok(Some(line)) => line,
            Ok(None) | Err(ReadFail::Idle | ReadFail::Io) => break,
            Err(ReadFail::TooLong) => {
                conn.send(wire::response(
                    &Value::Null,
                    &Err(RpcError::parse_error().data("an input line is too long")),
                ));
                break;
            }
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match wire::parse_line(&line) {
            Ok(Inbound::Request { id, method, params }) => {
                let work = handler.request(&conn, &method, params);
                let conn = conn.clone();
                tokio::spawn(async move {
                    // A handler that panics must still answer, or the client waits for ever.
                    let reply = match tokio::spawn(work).await {
                        Ok(reply) => reply,
                        Err(_) => Reply::from(Err(wire::internal("the request handler failed"))),
                    };
                    conn.send(wire::response(&id, &reply.result));
                    if let Some(after) = reply.after {
                        after();
                    }
                });
            }
            Ok(Inbound::Notification { method, params }) => {
                // `$/cancel_request` is advisory: a turn is stopped by `session/cancel`.
                if method != "$/cancel_request" {
                    handler.notification(&conn, &method, params);
                }
            }
            Ok(Inbound::Response { id, outcome }) => {
                if let Value::String(id) = id {
                    conn.link.resolve(
                        &id,
                        outcome.map_err(|e| {
                            if e.code == RpcError::request_cancelled().code {
                                RequestError::Cancelled
                            } else {
                                RequestError::Rejected(e.message)
                            }
                        }),
                    );
                }
            }
            Err(malformed) => {
                conn.send(wire::response(&malformed.id, &Err(malformed.error)));
            }
        }
    }
    conn.end_input();
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_sdk::tools::lock::lock;
    use serde_json::json;
    use std::sync::Mutex;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::sync::oneshot;

    /// Answers `echo` at once, `slow` when `release` fires, and counts cancels.
    struct Fixture {
        release: Mutex<Option<oneshot::Receiver<()>>>,
        cancelled: Mutex<Vec<Value>>,
    }

    impl Handler for Fixture {
        fn request(
            &self,
            conn: &Arc<Connection>,
            method: &str,
            params: Value,
        ) -> BoxFuture<'static, Reply> {
            let method = method.to_string();
            let release = lock(&self.release, "release").take();
            let conn = conn.clone();
            Box::pin(async move {
                match method.as_str() {
                    "echo" => Ok(params).into(),
                    "slow" => {
                        if let Some(release) = release {
                            let _ = release.await;
                        }
                        Ok(json!("late")).into()
                    }
                    "ask" => {
                        let asked = conn.request(Some("s1"), "client/ask", json!({})).await;
                        Ok(json!(format!("{asked:?}"))).into()
                    }
                    "panic" => panic!("a broken handler"),
                    _ => Err(RpcError::method_not_found()).into(),
                }
            })
        }

        fn notification(&self, _: &Arc<Connection>, method: &str, params: Value) {
            lock(&self.cancelled, "cancelled").push(json!({"method": method, "params": params}));
        }
    }

    struct Rig {
        conn: Arc<Connection>,
        client_in: tokio::io::DuplexStream,
        client_out: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
        fixture: Arc<Fixture>,
        release: Option<oneshot::Sender<()>>,
    }

    fn rig() -> Rig {
        let (client_in, stdin) = tokio::io::duplex(1 << 16);
        let (stdout, client_out) = tokio::io::duplex(1 << 16);
        let (release, held) = oneshot::channel();
        let fixture = Arc::new(Fixture {
            release: Mutex::new(Some(held)),
            cancelled: Mutex::default(),
        });
        let conn = Connection::start(stdin, stdout, fixture.clone());
        Rig {
            conn,
            client_in,
            client_out: BufReader::new(client_out).lines(),
            fixture,
            release: Some(release),
        }
    }

    impl Rig {
        async fn say(&mut self, value: Value) {
            self.client_in
                .write_all(format!("{value}\n").as_bytes())
                .await
                .unwrap();
        }

        async fn hear(&mut self) -> Value {
            let line = self.client_out.next_line().await.unwrap().unwrap();
            serde_json::from_str(&line).unwrap()
        }
    }

    #[tokio::test]
    async fn a_request_is_answered_with_its_own_id() {
        let mut rig = rig();
        rig.say(json!({"jsonrpc":"2.0","id":7,"method":"echo","params":{"a":1}}))
            .await;
        let answer = rig.hear().await;
        assert_eq!(answer["id"], 7);
        assert_eq!(answer["result"], json!({"a": 1}));
    }

    #[tokio::test]
    async fn an_unknown_method_is_method_not_found_and_garbage_is_a_parse_error() {
        let mut rig = rig();
        rig.say(json!({"jsonrpc":"2.0","id":1,"method":"nope"}))
            .await;
        assert_eq!(rig.hear().await["error"]["code"], -32601);
        rig.client_in.write_all(b"not json\n").await.unwrap();
        let bad = rig.hear().await;
        assert_eq!(bad["error"]["code"], -32700);
        assert!(bad["id"].is_null());
        // The connection goes on after a bad line.
        rig.say(json!({"jsonrpc":"2.0","id":2,"method":"echo","params":1}))
            .await;
        assert_eq!(rig.hear().await["result"], 1);
    }

    #[tokio::test]
    async fn a_handler_that_panics_still_answers() {
        let mut rig = rig();
        rig.say(json!({"jsonrpc":"2.0","id":1,"method":"panic"}))
            .await;
        assert_eq!(rig.hear().await["error"]["code"], -32603);
    }

    #[tokio::test]
    async fn a_notification_is_handled_while_a_request_is_still_running() {
        let mut rig = rig();
        rig.say(json!({"jsonrpc":"2.0","id":1,"method":"slow"}))
            .await;
        rig.say(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s1"}}))
            .await;
        // The notification landed although the request has not answered.
        for _ in 0..100 {
            if !lock(&rig.fixture.cancelled, "cancelled").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            lock(&rig.fixture.cancelled, "cancelled")[0]["method"],
            "session/cancel"
        );
        rig.release.take().unwrap().send(()).unwrap();
        assert_eq!(rig.hear().await["result"], "late");
    }

    #[tokio::test]
    async fn requests_to_the_client_are_correlated_by_id() {
        let mut rig = rig();
        rig.say(json!({"jsonrpc":"2.0","id":1,"method":"ask"}))
            .await;
        let asked = rig.hear().await;
        assert_eq!(asked["method"], "client/ask");
        let id = asked["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("fontaine-"));
        rig.say(json!({"jsonrpc":"2.0","id":id,"result":{"yes":true}}))
            .await;
        let answer = rig.hear().await;
        assert_eq!(answer["id"], 1);
        assert!(answer["result"].as_str().unwrap().contains("yes"));
    }

    #[tokio::test]
    async fn cancelling_a_session_withdraws_its_pending_requests_as_cancelled() {
        let mut rig = rig();
        rig.say(json!({"jsonrpc":"2.0","id":1,"method":"ask"}))
            .await;
        let asked = rig.hear().await;
        // Another session's cancel leaves it alone.
        rig.conn.cancel_scope("s2");
        rig.conn.cancel_scope("s1");
        let withdrawn = rig.hear().await;
        assert_eq!(withdrawn["method"], "$/cancel_request");
        assert_eq!(withdrawn["params"]["requestId"], asked["id"]);
        let answer = rig.hear().await;
        assert!(answer["result"].as_str().unwrap().contains("Cancelled"));
    }

    #[tokio::test]
    async fn the_end_of_input_fails_pending_requests_as_disconnected() {
        let mut rig = rig();
        rig.say(json!({"jsonrpc":"2.0","id":1,"method":"ask"}))
            .await;
        let _ = rig.hear().await;
        drop(std::mem::replace(
            &mut rig.client_in,
            tokio::io::duplex(1).0,
        ));
        let answer = rig.hear().await;
        assert!(answer["result"].as_str().unwrap().contains("Disconnected"));
        rig.conn.wait_ended().await;
        assert!(rig.conn.input_ended());
        // A request made after the end fails at once.
        assert_eq!(
            rig.conn.request(None, "late", json!({})).await,
            Err(RequestError::Disconnected)
        );
    }

    #[tokio::test]
    async fn a_client_cancel_error_resolves_as_cancelled() {
        let mut rig = rig();
        let conn = rig.conn.clone();
        let asked = tokio::spawn(async move { conn.request(None, "client/ask", json!({})).await });
        let sent = rig.hear().await;
        rig.say(
            json!({"jsonrpc":"2.0","id":sent["id"],"error":{"code":-32800,"message":"cancelled"}}),
        )
        .await;
        assert_eq!(asked.await.unwrap(), Err(RequestError::Cancelled));
    }
}
