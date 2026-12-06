use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use rmcp::model::{
    ElicitRequest, JsonRpcNotification, JsonRpcRequest, JsonRpcVersion2_0, PingRequest,
};
use serde_json::json;
use tokio::sync::Notify;

use super::*;

/// A scripted server: `receive` yields what the test pushes, then waits; `send` records.
#[derive(Clone, Default)]
pub(super) struct Script {
    pub(super) incoming: Arc<Mutex<VecDeque<ServerJsonRpcMessage>>>,
    pub(super) wake: Arc<Notify>,
    pub(super) sent: Arc<Mutex<Vec<ClientJsonRpcMessage>>>,
    pub(super) hung_up: Arc<Mutex<bool>>,
    pub(super) fail_sends: Arc<Mutex<bool>>,
}

impl Script {
    pub(super) fn push(&self, message: ServerJsonRpcMessage) {
        self.incoming.lock().unwrap().push_back(message);
        self.wake.notify_one();
    }

    pub(super) fn sent(&self) -> Vec<Value> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|m| serde_json::to_value(m).unwrap())
            .collect()
    }
}

impl Transport<RoleClient> for Script {
    type Error = std::io::Error;

    // The trait's future must be 'static, which an `async fn` borrowing `self` is not.
    #[allow(clippy::manual_async_fn)]
    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let sent = self.sent.clone();
        let fail = *self.fail_sends.lock().unwrap();
        async move {
            if fail {
                return Err(std::io::Error::other("the pipe is broken"));
            }
            sent.lock().unwrap().push(item);
            Ok(())
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        loop {
            if let Some(message) = self.incoming.lock().unwrap().pop_front() {
                return Some(message);
            }
            if *self.hung_up.lock().unwrap() {
                return None;
            }
            self.wake.notified().await;
        }
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Answers each elicitation with the next reply in `replies` after `delay`, recording the
/// forms and URLs it was shown.
pub(super) struct Scripted {
    pub(super) replies: Mutex<VecDeque<ElicitReply>>,
    pub(super) forms: Mutex<Vec<ElicitForm>>,
    pub(super) urls: Mutex<Vec<ElicitUrl>>,
    pub(super) started: Arc<Notify>,
    pub(super) dropped: Arc<Mutex<usize>>,
    pub(super) delay: Duration,
}

impl Scripted {
    pub(super) fn new(replies: Vec<ElicitReply>) -> Arc<Self> {
        Arc::new(Scripted {
            replies: Mutex::new(replies.into()),
            forms: Mutex::new(Vec::new()),
            urls: Mutex::new(Vec::new()),
            started: Arc::new(Notify::new()),
            dropped: Arc::new(Mutex::new(0)),
            delay: Duration::ZERO,
        })
    }

    pub(super) fn slow(delay: Duration) -> Arc<Self> {
        Arc::new(Scripted {
            replies: Mutex::new(VecDeque::new()),
            forms: Mutex::new(Vec::new()),
            urls: Mutex::new(Vec::new()),
            started: Arc::new(Notify::new()),
            dropped: Arc::new(Mutex::new(0)),
            delay,
        })
    }

    pub(super) fn asked(&self) -> usize {
        self.forms.lock().unwrap().len() + self.urls.lock().unwrap().len()
    }
}

pub(super) struct DropCount(Arc<Mutex<usize>>);

impl Drop for DropCount {
    fn drop(&mut self) {
        *self.0.lock().unwrap() += 1;
    }
}

impl Elicitor for Scripted {
    fn elicit<'a>(&'a self, form: ElicitForm) -> BoxFuture<'a, ElicitReply> {
        Box::pin(async move {
            let _count = DropCount(self.dropped.clone());
            self.forms.lock().unwrap().push(form);
            self.started.notify_one();
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(ElicitReply::Cancel)
        })
    }

    fn elicit_url<'a>(&'a self, request: ElicitUrl) -> BoxFuture<'a, ElicitReply> {
        Box::pin(async move {
            let _count = DropCount(self.dropped.clone());
            self.urls.lock().unwrap().push(request);
            self.started.notify_one();
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(ElicitReply::Cancel)
        })
    }
}

pub(super) fn name_schema() -> ElicitationSchema {
    ElicitationSchema::builder()
        .required_string("name")
        .optional_integer("age", 0, 150)
        .build()
        .unwrap()
}

pub(super) fn elicit_request(id: i64, schema: ElicitationSchema) -> ServerJsonRpcMessage {
    ServerJsonRpcMessage::Request(JsonRpcRequest {
        jsonrpc: JsonRpcVersion2_0,
        id: RequestId::Number(id),
        request: ServerRequest::ElicitRequest(ElicitRequest::new(
            ElicitRequestParams::FormElicitationParams {
                meta: None,
                message: "Who are you?".to_string(),
                requested_schema: schema,
            },
        )),
    })
}

pub(super) fn ping(id: i64) -> ServerJsonRpcMessage {
    ServerJsonRpcMessage::Request(JsonRpcRequest {
        jsonrpc: JsonRpcVersion2_0,
        id: RequestId::Number(id),
        request: ServerRequest::PingRequest(PingRequest::default()),
    })
}

pub(super) fn cancelled(id: i64) -> ServerJsonRpcMessage {
    ServerJsonRpcMessage::Notification(JsonRpcNotification {
        jsonrpc: JsonRpcVersion2_0,
        notification: ServerNotification::CancelledNotification(CancelledNotification::new(
            CancelledNotificationParam::new(Some(RequestId::Number(id)), None),
        )),
    })
}

pub(super) struct Rig {
    pub(super) script: Script,
    pub(super) tracker: CallTracker,
    pub(super) elicitor: Arc<Scripted>,
    pub(super) tap: ElicitationTap<Script>,
}

pub(super) fn rig(elicitor: Arc<Scripted>) -> Rig {
    let script = Script::default();
    let tracker = CallTracker::new();
    let tap = ElicitationTap::new(script.clone(), "srv", "srv", elicitor.clone(), &tracker);
    Rig {
        script,
        tracker,
        elicitor,
        tap,
    }
}

/// Runs `receive` until the tap has nothing more to hand rmcp for `wait`.
pub(super) async fn drain(tap: &mut ElicitationTap<Script>, wait: Duration) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(Some(message)) = tokio::time::timeout(wait, tap.receive()).await {
        out.push(serde_json::to_value(message).unwrap());
    }
    out
}

pub(super) async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

pub(super) fn response(sent: &[Value], id: i64) -> Value {
    sent.iter()
        .find(|m| m["id"] == json!(id))
        .cloned()
        .unwrap_or_else(|| panic!("no response for {id} in {sent:?}"))
}
