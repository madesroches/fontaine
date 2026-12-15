//! The two ends of the SDK stream: one task reads stdin and routes each line, one task owns
//! stdout so messages and control frames never interleave. Requests Fontaine makes of the host
//! (`can_use_tool`, `hook_callback`, `mcp_message`) are correlated by id here, and every one of
//! them fails closed when the host goes away.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fontaine_sdk::core::line_reader::{LineReader, ReadFail};
use fontaine_sdk::core::steering::{Queued, Steering};
use fontaine_sdk::tools::lock::lock;
use futures::future::BoxFuture;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, oneshot};

use super::wire::{self, Inbound};
use crate::json_line::{self, Link, READ_IDLE};
use fontaine_sdk::core::activity::ActivityTracker;
use fontaine_sdk::run::Cancel;

pub use crate::json_line::RequestError;

/// What a control request from the host is handed to.
pub trait ControlHandler: Send + Sync {
    fn handle(
        &self,
        router: Arc<Router>,
        request_id: String,
        request: Value,
    ) -> BoxFuture<'static, ()>;
}

/// Work for the session loop that needs the idle runtime.
pub enum Command {
    SetModel {
        model: Option<String>,
        reply: oneshot::Sender<Result<String, String>>,
    },
}

/// What the session loop gets next.
pub enum Next {
    Message(String),
    Command(Command),
    Failed(String),
    Eof,
}

#[derive(Default)]
struct Inbox {
    queue: VecDeque<String>,
    commands: VecDeque<Command>,
    turn_active: bool,
    eof: bool,
    /// SIGTERM or SIGINT came: nothing more runs, whatever is still queued or steered.
    shutdown: bool,
    failed: Option<String>,
    /// The first user message or the end of input came, so nothing more is awaited before the
    /// runtime is built.
    started: bool,
    /// An `initialize` was read and has not been answered: the runtime waits for it, because the
    /// user message that follows it on the wire may be read before its handler has run.
    initializing: bool,
}

type Reply = Result<Value, RequestError>;

pub struct Router {
    link: Link,
    inbox: Mutex<Inbox>,
    wake: Notify,
    idle: Notify,
    pub cancel: Cancel,
    handlers: Mutex<HashMap<String, tokio::task::AbortHandle>>,
    steering: Mutex<Option<Steering>>,
    steer_mid_turn: AtomicBool,
    /// The session's activity tracker, which counts the inputs queued here.
    activity: Mutex<Option<Arc<ActivityTracker>>>,
}

impl Router {
    /// Starts the reader and the writer over `stdin` and `stdout`.
    pub fn start<R, W>(
        stdin: R,
        stdout: W,
        cancel: Cancel,
        handler: Arc<dyn ControlHandler>,
    ) -> Arc<Router>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (link, outbox) = Link::new(wire::control_cancel);
        let router = Arc::new(Router {
            link,
            inbox: Mutex::default(),
            wake: Notify::new(),
            idle: Notify::new(),
            cancel,
            handlers: Mutex::default(),
            steering: Mutex::new(None),
            steer_mid_turn: AtomicBool::new(true),
            activity: Mutex::new(None),
        });
        let closed = router.clone();
        // A closed stdout is the host's decision: nothing more can be said, so the run stops as
        // an interrupt does and its input ends.
        tokio::spawn(json_line::write_loop(outbox, stdout, move || {
            closed.cancel.trigger();
            closed.end_input(None);
        }));
        tokio::spawn(read_loop(router.clone(), stdin, handler));
        router
    }

    /// Writes one line to stdout.
    pub fn send(&self, value: Value) {
        self.link.send(value);
    }

    /// Waits until everything sent so far has been written.
    pub async fn flush(&self) {
        self.link.flush().await;
    }

    pub fn respond_ok(&self, request_id: &str, response: Value) {
        self.send(wire::control_success(request_id, response));
        lock(&self.handlers, "control handlers").remove(request_id);
    }

    pub fn respond_err(&self, request_id: &str, error: &str) {
        self.send(wire::control_error(request_id, error));
        lock(&self.handlers, "control handlers").remove(request_id);
    }

    /// Asks the host and waits, without a time limit, for its answer.
    pub async fn request(&self, request: Value) -> Reply {
        self.link
            .request(None, |id| wire::control_request(id, request))
            .await
    }

    /// The turn is over for good: the host is gone or the input is unusable.
    pub(super) fn end_input(&self, failure: Option<String>) {
        {
            let mut inbox = lock(&self.inbox, "router inbox");
            inbox.eof = true;
            inbox.started = true;
            inbox.initializing = false;
            if failure.is_some() && inbox.failed.is_none() {
                inbox.failed = failure;
            }
        }
        self.link.end();
        self.wake.notify_waiters();
    }

    /// The `initialize` request was handled, whatever came of it.
    pub fn initialized(&self) {
        {
            let mut inbox = lock(&self.inbox, "router inbox");
            inbox.started = true;
            inbox.initializing = false;
        }
        self.wake.notify_waiters();
    }

    /// Whether a user message already ran or the runtime was built, so `initialize` is too late.
    pub fn runtime_built(&self) -> bool {
        self.steering_attached()
    }

    fn steering_attached(&self) -> bool {
        lock(&self.steering, "router steering").is_some()
    }

    /// Waits until the `initialize`, the first user message or the end of input has been seen.
    pub async fn wait_started(&self) {
        loop {
            let woken = self.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            {
                let inbox = lock(&self.inbox, "router inbox");
                if inbox.started && !inbox.initializing {
                    return;
                }
            }
            woken.await;
        }
    }

    /// Hands the session's steering queue to the router, which routes a message that arrives
    /// during a turn into it. `mid_turn` false queues every message as the next turn instead.
    pub fn attach(&self, steering: Steering, mid_turn: bool) {
        self.steer_mid_turn.store(mid_turn, Ordering::SeqCst);
        *lock(&self.steering, "router steering") = Some(steering);
    }

    /// Hands the session's activity tracker to the router, which publishes how many inputs wait
    /// in its own queue each time that changes.
    pub fn attach_activity(&self, tracker: Arc<ActivityTracker>) {
        *lock(&self.activity, "router activity") = Some(tracker);
    }

    fn publish_queue(&self, inbox: &Inbox) {
        if let Some(tracker) = lock(&self.activity, "router activity").as_ref() {
            tracker.set_queued_inputs(inbox.queue.len());
        }
    }

    /// How many inputs wait in the router's own queue, behind the running turn.
    pub fn queued_count(&self) -> usize {
        lock(&self.inbox, "router inbox").queue.len()
    }

    fn push_user(&self, text: String) {
        {
            let mut inbox = lock(&self.inbox, "router inbox");
            inbox.started = true;
            let steering = lock(&self.steering, "router steering").clone();
            match steering {
                Some(steering)
                    if inbox.turn_active && self.steer_mid_turn.load(Ordering::SeqCst) =>
                {
                    steering.queue(Queued::Message(text));
                }
                _ => {
                    inbox.queue.push_back(text);
                    self.publish_queue(&inbox);
                }
            }
        }
        self.wake.notify_waiters();
    }

    /// A message is waiting: notification turns hold back for it.
    pub fn pending(&self) -> bool {
        let steered = lock(&self.steering, "router steering")
            .as_ref()
            .is_some_and(|s| !s.queued().is_empty());
        let inbox = lock(&self.inbox, "router inbox");
        steered || !inbox.queue.is_empty()
    }

    /// Queues work for the idle runtime.
    pub fn command(&self, command: Command) {
        lock(&self.inbox, "router inbox")
            .commands
            .push_back(command);
        self.wake.notify_waiters();
    }

    /// What the session loop does next. Marks the turn over first, so an interrupt waiting for
    /// the turn to stop is answered, and puts whatever steering never delivered ahead of newer
    /// messages.
    pub async fn next(&self) -> Next {
        loop {
            let woken = self.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            {
                let mut inbox = lock(&self.inbox, "router inbox");
                if std::mem::replace(&mut inbox.turn_active, false) {
                    self.idle.notify_waiters();
                }
                if inbox.shutdown {
                    return Next::Eof;
                }
                let steering = lock(&self.steering, "router steering").clone();
                if let Some(steering) = steering {
                    let undelivered: Vec<String> = steering
                        .retract()
                        .into_iter()
                        .map(|entry| entry.raw().to_string())
                        .collect();
                    for text in undelivered.into_iter().rev() {
                        inbox.queue.push_front(text);
                    }
                    self.publish_queue(&inbox);
                }
                if let Some(command) = inbox.commands.pop_front() {
                    return Next::Command(command);
                }
                if let Some(text) = inbox.queue.pop_front() {
                    inbox.turn_active = true;
                    self.cancel.reset();
                    self.publish_queue(&inbox);
                    return Next::Message(text);
                }
                if let Some(why) = inbox.failed.clone() {
                    return Next::Failed(why);
                }
                if inbox.eof {
                    return Next::Eof;
                }
            }
            woken.await;
        }
    }

    /// Stops the running turn and waits until it has stopped. With no turn running there is
    /// nothing to stop.
    pub async fn interrupt(&self) {
        if !lock(&self.inbox, "router inbox").turn_active {
            return;
        }
        self.cancel.trigger();
        loop {
            let stopped = self.idle.notified();
            tokio::pin!(stopped);
            stopped.as_mut().enable();
            if !lock(&self.inbox, "router inbox").turn_active {
                return;
            }
            stopped.await;
        }
    }

    /// SIGTERM or SIGINT: the turn stops as an interrupt stops it, nothing queued runs, and the
    /// input ends, so the run tears down its jobs and subagents and exits.
    pub fn shut_down(&self) {
        {
            let mut inbox = lock(&self.inbox, "router inbox");
            inbox.queue.clear();
            inbox.shutdown = true;
            self.publish_queue(&inbox);
        }
        self.cancel.trigger();
        self.end_input(None);
    }

    #[cfg(test)]
    fn input_ended(&self) -> bool {
        lock(&self.inbox, "router inbox").eof
    }

    /// Ends the run: stdout is flushed by the writer once every sender is gone.
    pub fn close(&self) {
        self.link.end();
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    router: Arc<Router>,
    stdin: R,
    handler: Arc<dyn ControlHandler>,
) {
    let mut lines = LineReader::new(stdin);
    loop {
        let line = match lines.next_line(READ_IDLE).await {
            Ok(Some(line)) => line,
            Ok(None) | Err(ReadFail::Idle) => {
                router.end_input(None);
                return;
            }
            Err(ReadFail::TooLong) => {
                router.end_input(Some("an input line is too long".to_string()));
                return;
            }
            Err(ReadFail::Io) => {
                router.end_input(None);
                return;
            }
        };
        match wire::parse_line(&line) {
            Ok(Inbound::User(message)) => router.push_user(message.text),
            Ok(Inbound::ControlRequest {
                request_id,
                request,
            }) => {
                if request.get("subtype").and_then(Value::as_str) == Some("initialize") {
                    lock(&router.inbox, "router inbox").initializing = true;
                }
                // Held across the spawn: a handler that answers at once waits for its entry.
                let mut handlers = lock(&router.handlers, "control handlers");
                let task =
                    tokio::spawn(handler.handle(router.clone(), request_id.clone(), request));
                handlers.insert(request_id, task.abort_handle());
            }
            Ok(Inbound::ControlResponse(response)) => {
                router.link.resolve(
                    &response.request_id,
                    response.outcome.map_err(RequestError::Rejected),
                );
            }
            Ok(Inbound::ControlCancel { request_id }) => {
                // The host abandons a request of ours, or one of its own.
                router
                    .link
                    .resolve(&request_id, Err(RequestError::Cancelled));
                if let Some(handle) = lock(&router.handlers, "control handlers").remove(&request_id)
                {
                    handle.abort();
                }
            }
            Ok(Inbound::KeepAlive) => {}
            Err(malformed) => {
                router.end_input(Some(malformed.0));
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    struct Echo;

    impl ControlHandler for Echo {
        fn handle(
            &self,
            router: Arc<Router>,
            request_id: String,
            request: Value,
        ) -> BoxFuture<'static, ()> {
            Box::pin(async move {
                if request["subtype"] == "interrupt" {
                    router.interrupt().await;
                }
                router.respond_ok(&request_id, request);
            })
        }
    }

    struct Rig {
        router: Arc<Router>,
        host_in: tokio::io::DuplexStream,
        host_out: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    }

    fn rig() -> Rig {
        let (host_in, stdin) = tokio::io::duplex(1 << 16);
        let (stdout, host_out) = tokio::io::duplex(1 << 16);
        let router = Router::start(stdin, stdout, Cancel::default(), Arc::new(Echo));
        Rig {
            router,
            host_in,
            host_out: BufReader::new(host_out).lines(),
        }
    }

    async fn say(host: &mut tokio::io::DuplexStream, value: Value) {
        host.write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn line(rig: &mut Rig) -> Value {
        let text = rig.host_out.next_line().await.unwrap().unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn user(text: &str) -> Value {
        json!({"type":"user","message":{"role":"user","content":text}})
    }

    #[tokio::test]
    async fn inputs_queued_behind_a_turn_are_counted_and_published() {
        let mut rig = rig();
        let tracker = ActivityTracker::new();
        rig.router.attach_activity(tracker.clone());
        say(&mut rig.host_in, user("one")).await;
        assert!(matches!(rig.router.next().await, Next::Message(text) if text == "one"));
        // No steering is attached, so a message that arrives during the turn queues here.
        say(&mut rig.host_in, user("two")).await;
        say(&mut rig.host_in, user("three")).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while rig.router.queued_count() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both messages queue");
        assert_eq!(tracker.queued_inputs(), 2);
        assert!(matches!(rig.router.next().await, Next::Message(text) if text == "two"));
        assert_eq!(rig.router.queued_count(), 1);
        assert_eq!(tracker.queued_inputs(), 1);
    }

    #[tokio::test]
    async fn a_request_is_answered_by_its_id() {
        let mut rig = rig();
        let router = rig.router.clone();
        let asked =
            tokio::spawn(async move { router.request(json!({"subtype": "can_use_tool"})).await });
        let sent = line(&mut rig).await;
        let id = sent["request_id"].as_str().unwrap().to_string();
        say(&mut rig.host_in, json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{"behavior":"allow"}}})).await;
        assert_eq!(asked.await.unwrap(), Ok(json!({"behavior": "allow"})));
    }

    #[tokio::test]
    async fn a_host_error_and_a_disconnect_fail_the_request() {
        let mut rig = rig();
        let router = rig.router.clone();
        let asked = tokio::spawn(async move { router.request(json!({"subtype": "x"})).await });
        let id = line(&mut rig).await["request_id"]
            .as_str()
            .unwrap()
            .to_string();
        say(&mut rig.host_in, json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"nope"}})).await;
        assert_eq!(
            asked.await.unwrap(),
            Err(RequestError::Rejected("nope".into()))
        );

        let router = rig.router.clone();
        let waiting = tokio::spawn(async move { router.request(json!({"subtype": "y"})).await });
        let _ = line(&mut rig).await;
        drop(rig.host_in);
        assert_eq!(waiting.await.unwrap(), Err(RequestError::Disconnected));
        assert_eq!(
            rig.router.request(json!({"subtype": "z"})).await,
            Err(RequestError::Disconnected)
        );
    }

    #[tokio::test]
    async fn a_dropped_request_tells_the_host_to_stop_waiting() {
        let mut rig = rig();
        let router = rig.router.clone();
        let asked = tokio::spawn(async move { router.request(json!({"subtype": "x"})).await });
        let id = line(&mut rig).await["request_id"]
            .as_str()
            .unwrap()
            .to_string();
        asked.abort();
        let cancel = line(&mut rig).await;
        assert_eq!(cancel["type"], "control_cancel_request");
        assert_eq!(cancel["request_id"], id);
    }

    #[tokio::test]
    async fn a_control_request_is_served_while_the_session_loop_is_busy() {
        let mut rig = rig();
        say(&mut rig.host_in, user("go")).await;
        assert!(matches!(rig.router.next().await, Next::Message(text) if text == "go"));
        // A turn is running: nobody has asked for the next message yet.
        say(
            &mut rig.host_in,
            json!({"type":"control_request","request_id":"c1","request":{"subtype":"mcp_status"}}),
        )
        .await;
        let response = line(&mut rig).await;
        assert_eq!(response["response"]["request_id"], "c1");
    }

    #[tokio::test]
    async fn an_interrupt_is_answered_once_the_turn_has_stopped() {
        let mut rig = rig();
        say(&mut rig.host_in, user("go")).await;
        assert!(matches!(rig.router.next().await, Next::Message(_)));
        say(
            &mut rig.host_in,
            json!({"type":"control_request","request_id":"i1","request":{"subtype":"interrupt"}}),
        )
        .await;
        // The turn stops when the loop comes back for the next message.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !rig.router.cancel.is_set() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let router = rig.router.clone();
        let next = tokio::spawn(async move { router.next().await });
        let response = line(&mut rig).await;
        assert_eq!(response["response"]["request_id"], "i1");
        drop(rig.host_in);
        assert!(matches!(next.await.unwrap(), Next::Eof));
    }

    #[tokio::test]
    async fn input_keeps_arrival_order_and_a_malformed_line_ends_it() {
        let mut rig = rig();
        say(&mut rig.host_in, user("one")).await;
        say(&mut rig.host_in, user("two")).await;
        assert!(matches!(rig.router.next().await, Next::Message(t) if t == "one"));
        assert!(matches!(rig.router.next().await, Next::Message(t) if t == "two"));
        rig.host_in.write_all(b"not json\n").await.unwrap();
        assert!(matches!(rig.router.next().await, Next::Failed(_)));
    }

    #[tokio::test]
    async fn a_message_during_a_turn_is_steered_and_a_leftover_becomes_the_next_turn() {
        let mut rig = rig();
        let steering = Steering::default();
        rig.router.attach(steering.clone(), true);
        say(&mut rig.host_in, user("first")).await;
        assert!(matches!(rig.router.next().await, Next::Message(t) if t == "first"));
        say(&mut rig.host_in, user("late")).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while steering.queued().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(rig.router.pending());
        assert!(matches!(rig.router.next().await, Next::Message(t) if t == "late"));
    }

    #[tokio::test]
    async fn with_steering_off_a_message_during_a_turn_waits_as_the_next_turn() {
        let mut rig = rig();
        let steering = Steering::default();
        rig.router.attach(steering.clone(), false);
        say(&mut rig.host_in, user("first")).await;
        assert!(matches!(rig.router.next().await, Next::Message(_)));
        say(&mut rig.host_in, user("second")).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !rig.router.pending() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(steering.queued().is_empty());
        assert!(matches!(rig.router.next().await, Next::Message(t) if t == "second"));
    }

    #[tokio::test]
    async fn after_shutdown_a_steered_message_never_starts_a_turn() {
        let mut rig = rig();
        let steering = Steering::default();
        rig.router.attach(steering.clone(), true);
        say(&mut rig.host_in, user("first")).await;
        assert!(matches!(rig.router.next().await, Next::Message(_)));
        say(&mut rig.host_in, user("late")).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while steering.queued().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        rig.router.shut_down();
        assert!(matches!(rig.router.next().await, Next::Eof));
    }

    #[tokio::test]
    async fn keep_alive_lines_are_ignored_and_the_end_of_input_is_eof() {
        let mut rig = rig();
        say(&mut rig.host_in, json!({"type":"keep_alive"})).await;
        say(&mut rig.host_in, user("a")).await;
        assert!(matches!(rig.router.next().await, Next::Message(t) if t == "a"));
        drop(rig.host_in);
        assert!(matches!(rig.router.next().await, Next::Eof));
        assert!(rig.router.input_ended());
    }
}
