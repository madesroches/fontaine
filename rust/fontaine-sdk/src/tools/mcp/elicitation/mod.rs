//! Serving an MCP server's `elicitation/create` request: a form shown to the human, or a link
//! the human confirms before it is opened. rig-rmcp's client handler declines every elicitation
//! and cannot be wrapped, so the request is taken off the wire by a transport wrapper before
//! rmcp sees it, and the answer is written back as the response. Nothing a person types here
//! reaches the model, the transcript or the audit log.
//!
//! At protocol 2026-07-28 a server asks inside the answer to a `tools/call`, `prompts/get` or
//! `resources/read` instead (an `input_required` result). The same wrapper drives those rounds:
//! it takes the result off the wire, serves its elicitations through the same dialogs and retries
//! the call with the answers, so rmcp only ever sees the call's final response.
//!
//! A server that saw the tasks extension declared may answer a `tools/call` with a task handle
//! instead. The wrapper polls the task to its end below rmcp as well, serving the input the task
//! asks for along the way, and hands rmcp the call's result or error under the call's id.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use rmcp::RoleClient;
use rmcp::model::{
    CallToolResult, CancelTaskParams, CancelTaskRequest, CancelledNotification,
    CancelledNotificationParam, ClientJsonRpcMessage, ClientNotification, ClientRequest,
    ClientResult, CreateTaskResult, ElicitRequestParams, ElicitResult, ElicitationAction,
    EnumSchema, ErrorCode, ErrorData, GetTaskParams, GetTaskRequest, GetTaskResult, InputRequest,
    InputRequests, InputRequiredResult, JsonObject, MultiSelectEnumSchema,
    PrimitiveSchemaDefinition, RequestId, ServerJsonRpcMessage, ServerNotification, ServerRequest,
    ServerResult, SingleSelectEnumSchema, StringFormat, TaskPayload, UpdateTaskParams,
    UpdateTaskRequest,
};
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use serde_json::{Map, Value};
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};

pub use rmcp::model::ElicitationSchema;

const TARGET: &str = "fontaine::telemetry";

/// A server's request for input, with the server's name for the dialog.
#[derive(Clone, Debug)]
pub struct ElicitForm {
    pub server: String,
    /// The JSON-RPC request id, for hooks; empty in hand-built fixtures.
    pub id: String,
    /// Untrusted text from the server.
    pub message: String,
    pub schema: ElicitationSchema,
}

/// A server's request to open a link, with the server's name for the dialog.
#[derive(Clone, Debug)]
pub struct ElicitUrl {
    pub server: String,
    /// The JSON-RPC request id, for hooks; empty in hand-built fixtures.
    pub id: String,
    /// Untrusted text from the server.
    pub message: String,
    /// Untrusted text from the server; validated as an `http`/`https` URL before it is shown
    /// or opened.
    pub url: String,
}

/// What a server asked for: a form to fill in or a link to open.
#[derive(Clone, Debug)]
pub enum ElicitRequest {
    Form(ElicitForm),
    Url(ElicitUrl),
}

/// The parsed form of a URL-mode elicitation the person may be shown, or `None` when the text
/// is not an absolute `http`/`https` URL. The parsed string is what is shown and handed to the
/// opener, so escapes and control characters cannot change the meaning.
pub fn openable_url(text: &str) -> Option<String> {
    let parsed = url::Url::parse(text).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

#[derive(Clone, Debug, PartialEq)]
pub enum ElicitReply {
    /// Values for the form's fields, already valid for its schema.
    Accept(Map<String, Value>),
    Decline,
    Cancel,
}

/// Whoever answers an elicitation: the terminal UI, or nobody.
pub trait Elicitor: Send + Sync {
    fn elicit<'a>(&'a self, form: ElicitForm) -> BoxFuture<'a, ElicitReply>;

    /// A server's request to open a link. The default cancels, so headless runs, the doctor
    /// probe and tests keep answering `cancel`.
    fn elicit_url<'a>(&'a self, request: ElicitUrl) -> BoxFuture<'a, ElicitReply> {
        let _ = request;
        Box::pin(async { ElicitReply::Cancel })
    }
}

/// Answers every elicitation with a cancel: the doctor probe, headless runs and tests.
pub struct CancelAll;

impl Elicitor for CancelAll {
    fn elicit<'a>(&'a self, _form: ElicitForm) -> BoxFuture<'a, ElicitReply> {
        Box::pin(async { ElicitReply::Cancel })
    }
}

mod form;
mod tasks;
use tasks::{Driven, Event, Phase, PollKind, is_eligible};
#[cfg(test)]
mod test_support;

pub use form::{Choice, Field, FieldKind, TextFormat};

/// Calls in flight on one connection, by who made them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InFlight {
    pub main: usize,
    pub sub: usize,
}

impl InFlight {
    fn total(self) -> usize {
        self.main + self.sub
    }
}

/// Shared by a connection's guarded tools, which count the calls they run, and its elicitation
/// tap, which has to know whether one is running and whose it is: an elicitation names no caller.
#[derive(Clone)]
pub(crate) struct CallTracker(Arc<watch::Sender<InFlight>>);

impl CallTracker {
    pub(crate) fn new() -> Self {
        CallTracker(Arc::new(watch::Sender::new(InFlight::default())))
    }

    pub(crate) fn enter(&self, root: bool) -> CallGuard {
        self.0.send_modify(|flight| {
            if root {
                flight.main += 1;
            } else {
                flight.sub += 1;
            }
        });
        CallGuard {
            tracker: self.clone(),
            root,
        }
    }

    fn subscribe(&self) -> watch::Receiver<InFlight> {
        self.0.subscribe()
    }

    /// Waits until no call is in flight. The caller bounds the wait.
    pub(crate) async fn idle(&self) {
        let mut flight = self.subscribe();
        // The sender lives as long as this tracker, so the wait only ends on idle.
        let _ = flight.wait_for(|flight| flight.total() == 0).await;
    }
}

/// Counts one call in flight until dropped. What a non-tool caller holds when it joins the
/// tracker's counting, as a resource read or a prompt fetch does.
pub struct CallGuard {
    tracker: CallTracker,
    root: bool,
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        let root = self.root;
        self.tracker.0.send_modify(|flight| {
            let count = if root {
                &mut flight.main
            } else {
                &mut flight.sub
            };
            *count = count.saturating_sub(1);
        });
    }
}

struct Pending {
    abort: AbortHandle,
    request: ElicitRequest,
    /// A call was in flight when it arrived, so it ends with the last call.
    during_call: bool,
}

struct Answer {
    id: RequestId,
    reply: ElicitReply,
}

/// Serves form elicitations off the wire and passes everything else through unchanged.
pub(crate) struct ElicitationTap<T> {
    inner: T,
    server: String,
    /// The server name as telemetry may show it.
    shown: String,
    elicitor: Arc<dyn Elicitor>,
    calls: watch::Receiver<InFlight>,
    calls_open: bool,
    pending: HashMap<RequestId, Pending>,
    // Dropping the set aborts every task still waiting on a person.
    tasks: JoinSet<()>,
    answers: mpsc::UnboundedReceiver<Answer>,
    answer_sender: mpsc::UnboundedSender<Answer>,
    events: mpsc::UnboundedReceiver<Event>,
    event_sender: mpsc::UnboundedSender<Event>,
    /// Calls sent and not yet answered, which a server may answer with `input_required`.
    eligible: HashMap<RequestId, ClientRequest>,
    /// Calls being driven, by the id rmcp knows them under.
    driven: HashMap<RequestId, Driven>,
    /// Retry id to the driven call it belongs to.
    retries: HashMap<RequestId, RequestId>,
    /// Poll id to the driven task call it belongs to.
    task_polls: HashMap<RequestId, (RequestId, PollKind)>,
    /// Retries and task requests whose call ended; their late responses are swallowed.
    dropped_retries: HashSet<RequestId>,
    /// Synthetic dialog id to the driven call and the server's key it answers.
    mrtr_inputs: HashMap<RequestId, (RequestId, String)>,
    /// Responses the tap made up, handed to rmcp before anything else.
    outbox: VecDeque<ServerJsonRpcMessage>,
    retry_count: u64,
    task_count: u64,
}

impl<T> ElicitationTap<T> {
    pub(crate) fn new(
        inner: T,
        server: &str,
        shown: &str,
        elicitor: Arc<dyn Elicitor>,
        tracker: &CallTracker,
    ) -> Self {
        let (answer_sender, answers) = mpsc::unbounded_channel();
        let (event_sender, events) = mpsc::unbounded_channel();
        ElicitationTap {
            inner,
            server: server.to_string(),
            shown: shown.to_string(),
            elicitor,
            calls: tracker.subscribe(),
            calls_open: true,
            pending: HashMap::new(),
            tasks: JoinSet::new(),
            answers,
            answer_sender,
            events,
            event_sender,
            eligible: HashMap::new(),
            driven: HashMap::new(),
            retries: HashMap::new(),
            task_polls: HashMap::new(),
            dropped_retries: HashSet::new(),
            mrtr_inputs: HashMap::new(),
            outbox: VecDeque::new(),
            retry_count: 0,
            task_count: 0,
        }
    }
}

fn action_name(action: &ElicitationAction) -> &'static str {
    match action {
        ElicitationAction::Accept => "accept",
        ElicitationAction::Decline => "decline",
        ElicitationAction::Cancel => "cancel",
        _ => "cancel",
    }
}

impl<T: Transport<RoleClient>> ElicitationTap<T> {
    /// Writes `result` as the response to request `id`, or, for a dialog of a driven call, keeps it
    /// for that call's retry. rmcp drops the `receive` future whenever
    /// another `select!` branch wins, so an awaited send could be dropped half done; the send's
    /// own future is `'static` and runs on its own task, as rmcp's does.
    fn respond(&mut self, id: RequestId, result: ElicitResult) {
        tracing::info!(
            target: TARGET,
            server = self.shown.as_str(),
            action = action_name(&result.action),
            "mcp_elicitation"
        );
        if let Some((call, key)) = self.mrtr_inputs.remove(&id) {
            self.record_answer(call, key, &result);
            return;
        }
        let message: ClientJsonRpcMessage =
            ClientJsonRpcMessage::response(ClientResult::ElicitResult(result), id);
        let sending = self.inner.send(message);
        let shown = self.shown.clone();
        tokio::spawn(async move {
            if let Err(e) = sending.await {
                tracing::warn!(server = %shown, error = %e, "could not send an elicitation answer");
            }
        });
    }

    fn answer_with(&mut self, id: RequestId, action: ElicitationAction) {
        self.respond(id, ElicitResult::new(action));
    }

    fn deliver(&mut self, id: RequestId, reply: ElicitReply) {
        // An answer for a request no longer pending was cancelled while it was on its way.
        let Some(pending) = self.pending.remove(&id) else {
            return;
        };
        match reply {
            ElicitReply::Accept(answer) => match &pending.request {
                ElicitRequest::Url(_) => self.respond(
                    id,
                    ElicitResult::new(ElicitationAction::Accept)
                        .with_content(Value::Object(answer)),
                ),
                ElicitRequest::Form(form) => match form.validate(&answer) {
                    Ok(()) => self.respond(
                        id,
                        ElicitResult::new(ElicitationAction::Accept)
                            .with_content(Value::Object(answer)),
                    ),
                    Err(reason) => {
                        tracing::warn!(
                            server = %self.shown,
                            reason,
                            "an elicitation answer did not match the requested form; declining"
                        );
                        self.answer_with(id, ElicitationAction::Decline);
                    }
                },
            },
            ElicitReply::Decline => self.answer_with(id, ElicitationAction::Decline),
            ElicitReply::Cancel => self.answer_with(id, ElicitationAction::Cancel),
        }
    }

    /// Cancels `id` without asking when a subagent's call is in flight; otherwise the calls in
    /// flight now, for `during_call`.
    fn gate(&mut self, id: &RequestId) -> Option<InFlight> {
        // A set keeps each finished task's result until it is joined.
        while self.tasks.try_join_next().is_some() {}
        let flight = *self.calls.borrow();
        if flight.sub > 0 {
            // A subagent's call cannot put a dialog in front of the person.
            self.answer_with(id.clone(), ElicitationAction::Cancel);
            return None;
        }
        Some(flight)
    }

    fn start(&mut self, id: RequestId, message: String, schema: ElicitationSchema) {
        let Some(flight) = self.gate(&id) else {
            return;
        };
        let form = ElicitForm {
            server: self.server.clone(),
            id: id.to_string(),
            message,
            schema,
        };
        let elicitor = self.elicitor.clone();
        let sender = self.answer_sender.clone();
        let asked = form.clone();
        let task_id = id.clone();
        let abort = self.tasks.spawn(async move {
            let reply = elicitor.elicit(asked).await;
            let _ = sender.send(Answer { id: task_id, reply });
        });
        self.pending.insert(
            id,
            Pending {
                abort,
                request: ElicitRequest::Form(form),
                during_call: flight.total() > 0,
            },
        );
    }

    fn start_url(&mut self, id: RequestId, message: String, url: String) {
        let Some(flight) = self.gate(&id) else {
            return;
        };
        let Some(url) = openable_url(&url) else {
            tracing::warn!(
                server = %self.shown,
                "declined a URL-mode elicitation: only http and https links are opened"
            );
            self.answer_with(id, ElicitationAction::Decline);
            return;
        };
        let request = ElicitUrl {
            server: self.server.clone(),
            id: id.to_string(),
            message,
            url,
        };
        let elicitor = self.elicitor.clone();
        let sender = self.answer_sender.clone();
        let asked = request.clone();
        let task_id = id.clone();
        let abort = self.tasks.spawn(async move {
            let reply = elicitor.elicit_url(asked).await;
            let _ = sender.send(Answer { id: task_id, reply });
        });
        self.pending.insert(
            id,
            Pending {
                abort,
                request: ElicitRequest::Url(request),
                during_call: flight.total() > 0,
            },
        );
    }

    /// The last call ended: dialogs it caused have nothing left to answer.
    fn end_calls(&mut self) {
        let ended: Vec<RequestId> = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.during_call)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            if let Some((call, _)) = self.mrtr_inputs.get(&id).cloned() {
                // The call is over, so nobody is left to retry or poll it.
                if let Some(driven) = self.drop_call(&call) {
                    self.cancel_task(&driven);
                }
                continue;
            }
            if let Some(pending) = self.pending.remove(&id) {
                pending.abort.abort();
            }
            self.answer_with(id, ElicitationAction::Cancel);
        }
    }

    /// Forgets a driven call and aborts its dialogs; what is left of it is the caller's to settle.
    fn drop_call(&mut self, call: &RequestId) -> Option<Driven> {
        self.eligible.remove(call);
        let inputs: Vec<RequestId> = self
            .mrtr_inputs
            .iter()
            .filter(|(_, (owner, _))| owner == call)
            .map(|(id, _)| id.clone())
            .collect();
        for id in inputs {
            self.mrtr_inputs.remove(&id);
            if let Some(pending) = self.pending.remove(&id) {
                pending.abort.abort();
            }
        }
        let driven = self.driven.remove(call);
        if let Some(driven) = &driven {
            if let Some(retry) = &driven.retry {
                self.retries.remove(retry);
            }
            if let Phase::Task(task) = &driven.phase
                && let Some(poll) = &task.poll
            {
                self.task_polls.remove(poll);
                self.dropped_retries.insert(poll.clone());
            }
        }
        driven
    }

    /// Ends a call the tap cannot continue with an error response to rmcp, and tells the server
    /// to stop a task it would otherwise keep running until its TTL.
    fn fail(&mut self, call: RequestId, text: &str) {
        tracing::warn!(server = %self.shown, call = %call, reason = text, "ending an MCP call the tap could not continue");
        if let Some(driven) = self.drop_call(&call) {
            self.cancel_task(&driven);
        }
        self.finish_error(call, ErrorData::internal_error(text.to_string(), None));
    }

    /// Ends a call with a response from the server, or one the tap made up from it.
    fn finish(&mut self, call: RequestId, result: ServerResult) {
        self.drop_call(&call);
        self.outbox
            .push_back(ServerJsonRpcMessage::response(result, call));
    }

    fn finish_error(&mut self, call: RequestId, error: ErrorData) {
        self.drop_call(&call);
        self.outbox
            .push_back(ServerJsonRpcMessage::error(error, Some(call)));
    }

    /// Handles a response or error from the server. `None` means it was taken; otherwise the
    /// message, its id rewritten when it answers a retry, goes on to rmcp.
    fn route(&mut self, mut message: ServerJsonRpcMessage) -> Option<ServerJsonRpcMessage> {
        let id = match &message {
            ServerJsonRpcMessage::Response(r) => r.id.clone(),
            ServerJsonRpcMessage::Error(e) => match &e.id {
                Some(id) => id.clone(),
                // A parse or invalid-request error carries no id; rmcp decides what to do with it.
                None => return Some(message),
            },
            _ => return Some(message),
        };
        if self.dropped_retries.remove(&id) {
            return None;
        }
        if let Some((call, kind)) = self.task_polls.remove(&id) {
            self.task_answered(call, kind, message);
            return None;
        }
        let (call, driven) = if let Some(call) = self.retries.remove(&id) {
            let mut driven = self
                .driven
                .remove(&call)
                .expect("a retry id is only recorded for a driven call");
            driven.retry = None;
            (call, driven)
        } else if let Some(request) = self.eligible.remove(&id) {
            let driven = Driven {
                phase: Phase::Retrying,
                request,
                sent: 1,
                answers: BTreeMap::new(),
                awaiting: BTreeSet::new(),
                state: None,
                retry: None,
                state_only_rounds: 0,
            };
            (id, driven)
        } else {
            return Some(message);
        };
        if let ServerJsonRpcMessage::Response(response) = &message {
            match &response.result {
                ServerResult::InputRequiredResult(result) => {
                    self.input_required(call, driven, result.clone());
                    return None;
                }
                ServerResult::CreateTaskResult(created) => {
                    self.task_created(call, driven, created);
                    return None;
                }
                _ => {}
            }
        }
        match &mut message {
            ServerJsonRpcMessage::Response(r) => r.id = call,
            ServerJsonRpcMessage::Error(e) => e.id = Some(call),
            _ => {}
        }
        Some(message)
    }

    /// Notes what the client sends: the calls a server may answer with `input_required`, and the
    /// cancellation of one being driven. Returns what to forward, if anything.
    fn outgoing(&mut self, item: ClientJsonRpcMessage) -> Option<ClientJsonRpcMessage> {
        match &item {
            ClientJsonRpcMessage::Request(request) if is_eligible(&request.request) => {
                self.eligible
                    .insert(request.id.clone(), request.request.clone());
            }
            ClientJsonRpcMessage::Notification(notification) => {
                if let ClientNotification::CancelledNotification(cancelled) =
                    &notification.notification
                    && let Some(call) = &cancelled.params.request_id
                {
                    self.eligible.remove(call);
                    if let Some(driven) = self.drop_call(call) {
                        if let Some(cancel) = self.task_cancel_message(&driven) {
                            return Some(cancel);
                        }
                        // With no retry in flight the server holds no live request.
                        let retry = driven.retry?;
                        self.dropped_retries.insert(retry.clone());
                        return Some(ClientJsonRpcMessage::notification(
                            ClientNotification::CancelledNotification(CancelledNotification::new(
                                CancelledNotificationParam::new(
                                    Some(retry),
                                    cancelled.params.reason.clone(),
                                ),
                            )),
                        ));
                    }
                }
            }
            _ => {}
        }
        Some(item)
    }

    /// Whether `message` was taken; a message not taken goes on to rmcp.
    fn take(&mut self, message: &ServerJsonRpcMessage) -> bool {
        match message {
            ServerJsonRpcMessage::Request(request) => {
                let ServerRequest::ElicitRequest(elicit) = &request.request else {
                    return false;
                };
                match &elicit.params {
                    ElicitRequestParams::FormElicitationParams {
                        message,
                        requested_schema,
                        ..
                    } => self.start(
                        request.id.clone(),
                        message.clone(),
                        requested_schema.clone(),
                    ),
                    ElicitRequestParams::UrlElicitationParams { message, url, .. } => {
                        self.start_url(request.id.clone(), message.clone(), url.clone());
                    }
                    _ => self.answer_with(request.id.clone(), ElicitationAction::Decline),
                }
                true
            }
            ServerJsonRpcMessage::Notification(notification) => {
                if let ServerNotification::CancelledNotification(cancelled) =
                    &notification.notification
                    && let Some(id) = &cancelled.params.request_id
                    && let Some(pending) = self.pending.remove(id)
                {
                    pending.abort.abort();
                }
                // rmcp still sees it, so its own bookkeeping for the id stays right.
                false
            }
            _ => false,
        }
    }
}

impl<T: Transport<RoleClient>> Transport<RoleClient> for ElicitationTap<T> {
    type Error = T::Error;

    fn name() -> std::borrow::Cow<'static, str> {
        T::name()
    }

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let sending = self.outgoing(item).map(|item| self.inner.send(item));
        async move {
            match sending {
                Some(sending) => sending.await,
                None => Ok(()),
            }
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        loop {
            if let Some(message) = self.outbox.pop_front() {
                return Some(message);
            }
            tokio::select! {
                message = self.inner.receive() => {
                    let Some(message) = message else {
                        let calls: Vec<RequestId> = self.driven.keys().cloned().collect();
                        for call in calls {
                            self.drop_call(&call);
                        }
                        // Only a late answer removes an entry, and none arrives once the
                        // transport is closed.
                        self.dropped_retries.clear();
                        return None;
                    };
                    if let Some(message) = self.route(message)
                        && !self.take(&message)
                    {
                        return Some(message);
                    }
                }
                Some(answer) = self.answers.recv() => self.deliver(answer.id, answer.reply),
                Some(event) = self.events.recv() => self.on_event(event),
                changed = self.calls.changed(), if self.calls_open => {
                    if changed.is_ok() {
                        if self.calls.borrow_and_update().total() == 0 {
                            self.end_calls();
                        }
                    } else {
                        // The tools are gone, so no call is in flight and none can start; the
                        // branch must not spin on a closed channel.
                        self.calls_open = false;
                        self.end_calls();
                    }
                }
            }
        }
    }

    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send {
        self.inner.close()
    }
}

#[cfg(test)]
mod tests {
    use rmcp::model::{
        ElicitRequest, EmptyResult, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
        JsonRpcVersion2_0,
    };
    use serde_json::json;

    use super::test_support::*;
    use super::*;

    #[tokio::test]
    async fn an_error_without_an_id_passes_through_to_rmcp() {
        let mut rig = rig(Scripted::new(vec![]));
        let error: ServerJsonRpcMessage = serde_json::from_value(
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse"}}),
        )
        .unwrap();
        rig.script.push(error);
        let passed = drain(&mut rig.tap, Duration::from_millis(100)).await;
        assert_eq!(passed.len(), 1, "{passed:?}");
        assert_eq!(passed[0]["error"]["code"], json!(-32700));
    }

    #[tokio::test]
    async fn a_form_request_is_taken_and_never_reaches_rmcp() {
        let mut rig = rig(Scripted::new(vec![ElicitReply::Cancel]));
        rig.script.push(elicit_request(7, name_schema()));
        let passed = drain(&mut rig.tap, Duration::from_millis(100)).await;
        assert!(passed.is_empty(), "{passed:?}");
        let forms = rig.elicitor.forms.lock().unwrap().clone();
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0].server, "srv");
        assert_eq!(forms[0].message, "Who are you?");
        assert_eq!(forms[0].schema, name_schema());
    }

    #[tokio::test]
    async fn the_answer_goes_back_with_the_requests_id() {
        let answer = Map::from_iter([("name".to_string(), json!("Ada"))]);
        let mut rig = rig(Scripted::new(vec![ElicitReply::Accept(answer)]));
        rig.script.push(elicit_request(7, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        let sent = rig.script.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["id"], json!(7));
        assert_eq!(sent[0]["result"]["action"], json!("accept"));
        assert_eq!(sent[0]["result"]["content"], json!({"name": "Ada"}));
    }

    #[tokio::test]
    async fn cancel_and_decline_map_to_their_protocol_actions() {
        let mut rig = rig(Scripted::new(vec![
            ElicitReply::Cancel,
            ElicitReply::Decline,
        ]));
        rig.script.push(elicit_request(1, name_schema()));
        rig.script.push(elicit_request(2, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        let sent = rig.script.sent();
        assert_eq!(response(&sent, 1)["result"]["action"], json!("cancel"));
        assert_eq!(response(&sent, 2)["result"]["action"], json!("decline"));
        assert!(response(&sent, 1)["result"].get("content").is_none());
    }

    fn url_request(id: i64, message: &str, url: &str) -> ServerJsonRpcMessage {
        ServerJsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JsonRpcVersion2_0,
            id: RequestId::Number(id),
            request: ServerRequest::ElicitRequest(ElicitRequest::new(
                ElicitRequestParams::UrlElicitationParams {
                    meta: None,
                    message: message.to_string(),
                    url: url.to_string(),
                    elicitation_id: format!("e{id}"),
                },
            )),
        })
    }

    #[tokio::test]
    async fn a_url_request_is_taken_and_asks_the_elicitor() {
        let elicitor = Scripted::new(vec![ElicitReply::Cancel]);
        let mut rig = rig(elicitor.clone());
        rig.script
            .push(url_request(3, "Sign in", "https://example.com/auth"));
        let passed = drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        assert!(passed.is_empty(), "{passed:?}");
        let urls = elicitor.urls.lock().unwrap().clone();
        assert_eq!(urls.len(), 1);
        assert_eq!(urls[0].server, "srv");
        assert_eq!(urls[0].message, "Sign in");
        assert_eq!(urls[0].url, "https://example.com/auth");
        assert_eq!(urls[0].id, "3");
        assert_eq!(
            response(&rig.script.sent(), 3)["result"]["action"],
            json!("cancel")
        );
    }

    #[tokio::test]
    async fn the_request_id_reaches_the_form() {
        let elicitor = Scripted::new(vec![ElicitReply::Cancel]);
        let mut rig = rig(elicitor.clone());
        rig.script.push(elicit_request(11, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(elicitor.forms.lock().unwrap()[0].id, "11");
    }

    #[tokio::test]
    async fn a_valid_http_url_answered_accept_sends_accept_with_empty_content() {
        let mut rig = rig(Scripted::new(vec![ElicitReply::Accept(Map::default())]));
        rig.script
            .push(url_request(5, "Docs", "http://example.com/docs"));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        let sent = rig.script.sent();
        assert_eq!(response(&sent, 5)["result"]["action"], json!("accept"));
        assert_eq!(response(&sent, 5)["result"]["content"], json!({}));
    }

    #[tokio::test]
    async fn a_valid_https_url_answered_decline_sends_decline() {
        let mut rig = rig(Scripted::new(vec![ElicitReply::Decline]));
        rig.script
            .push(url_request(6, "Docs", "https://example.com/docs"));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        let sent = rig.script.sent();
        assert_eq!(response(&sent, 6)["result"]["action"], json!("decline"));
        assert!(response(&sent, 6)["result"].get("content").is_none());
    }

    #[tokio::test]
    async fn a_non_http_url_is_declined_without_asking() {
        for url in ["file:///etc/passwd", "javascript:alert(1)", "not a url"] {
            let elicitor = Scripted::new(vec![]);
            let mut rig = rig(elicitor.clone());
            rig.script.push(url_request(7, "click", url));
            let passed = drain(&mut rig.tap, Duration::from_millis(100)).await;
            settle().await;
            assert!(passed.is_empty(), "{passed:?}");
            assert_eq!(elicitor.asked(), 0, "{url}");
            assert_eq!(
                response(&rig.script.sent(), 7)["result"]["action"],
                json!("decline"),
                "{url}"
            );
        }
    }

    #[tokio::test]
    async fn a_url_while_a_subagents_call_is_in_flight_is_cancelled_without_asking() {
        let mut rig = rig(Scripted::new(vec![]));
        let _call = rig.tracker.enter(false);
        rig.script
            .push(url_request(1, "Sign in", "https://example.com"));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(rig.elicitor.asked(), 0);
        assert_eq!(
            response(&rig.script.sent(), 1)["result"]["action"],
            json!("cancel")
        );
    }

    #[tokio::test]
    async fn when_the_last_call_ends_its_pending_url_elicitation_is_cancelled() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        let call = rig.tracker.enter(true);
        rig.script
            .push(url_request(8, "Sign in", "https://example.com"));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        assert_eq!(rig.elicitor.asked(), 1);
        assert!(rig.script.sent().is_empty());
        drop(call);
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(
            response(&rig.script.sent(), 8)["result"]["action"],
            json!("cancel")
        );
        assert_eq!(
            *rig.elicitor.dropped.lock().unwrap(),
            1,
            "its task was aborted"
        );
    }

    #[test]
    fn openable_url_accepts_only_absolute_http_and_https() {
        assert_eq!(
            openable_url("https://example.com/a b").as_deref(),
            Some("https://example.com/a%20b")
        );
        assert_eq!(
            openable_url("HTTP://EXAMPLE.COM/x").as_deref(),
            Some("http://example.com/x")
        );
        for text in [
            "file:///etc/passwd",
            "ftp://example.com",
            "javascript:alert(1)",
            "//example.com",
            "example.com",
            "",
        ] {
            assert!(openable_url(text).is_none(), "{text}");
        }
        // A control character in the path is percent-encoded into it, so what would be opened
        // cannot change meaning: the parsed string, never the raw one, reaches the opener.
        let escaped = openable_url("https://example.com/\u{1b}[31m").expect("a valid URL");
        assert!(!escaped.contains('\u{1b}'), "{escaped}");
        assert!(escaped.contains("%1B"), "{escaped}");
    }

    #[tokio::test]
    async fn a_cancelled_notification_aborts_the_task_and_sends_no_response() {
        let elicitor = Scripted::slow(Duration::from_secs(3600));
        let mut rig = rig(elicitor);
        rig.script.push(elicit_request(9, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        assert_eq!(rig.elicitor.asked(), 1);
        rig.script.push(cancelled(9));
        let passed = drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        // The notification still reaches rmcp; the request does not.
        assert_eq!(passed.len(), 1);
        assert_eq!(passed[0]["method"], json!("notifications/cancelled"));
        assert!(rig.script.sent().is_empty());
        assert_eq!(
            *rig.elicitor.dropped.lock().unwrap(),
            1,
            "the dialog future was dropped"
        );
    }

    #[tokio::test]
    async fn dropping_the_tap_aborts_a_pending_elicitation() {
        let elicitor = Scripted::slow(Duration::from_secs(3600));
        let mut rig = rig(elicitor.clone());
        rig.script.push(elicit_request(1, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        assert_eq!(*elicitor.dropped.lock().unwrap(), 0);
        drop(rig.tap);
        settle().await;
        assert_eq!(*elicitor.dropped.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn other_messages_pass_through_untouched() {
        let mut rig = rig(Scripted::new(vec![]));
        let ping = ping(4);
        let list_changed = ServerJsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JsonRpcVersion2_0,
            notification: ServerNotification::ToolListChangedNotification(
                rmcp::model::ToolListChangedNotification::default(),
            ),
        });
        let empty = ServerJsonRpcMessage::Response(JsonRpcResponse {
            jsonrpc: JsonRpcVersion2_0,
            id: RequestId::Number(6),
            result: rmcp::model::ServerResult::EmptyResult(EmptyResult {}),
        });
        let expected: Vec<Value> = [&ping, &list_changed, &empty]
            .iter()
            .map(|m| serde_json::to_value(m).unwrap())
            .collect();
        rig.script.push(ping);
        rig.script.push(list_changed);
        rig.script.push(empty);
        assert_eq!(
            drain(&mut rig.tap, Duration::from_millis(100)).await,
            expected
        );
        assert!(rig.script.sent().is_empty());
    }

    #[tokio::test]
    async fn an_answer_that_breaks_the_schema_is_declined() {
        // `name` is required and `age` is out of range.
        let bad = Map::from_iter([("age".to_string(), json!(500))]);
        let mut rig = rig(Scripted::new(vec![ElicitReply::Accept(bad)]));
        rig.script.push(elicit_request(2, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        let sent = rig.script.sent();
        assert_eq!(response(&sent, 2)["result"]["action"], json!("decline"));
        assert!(response(&sent, 2)["result"].get("content").is_none());
    }

    #[tokio::test]
    async fn a_form_while_a_subagents_call_is_in_flight_is_cancelled_without_asking() {
        let mut rig = rig(Scripted::new(vec![]));
        let _call = rig.tracker.enter(false);
        rig.script.push(elicit_request(1, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(rig.elicitor.asked(), 0);
        assert_eq!(
            response(&rig.script.sent(), 1)["result"]["action"],
            json!("cancel")
        );
    }

    #[tokio::test]
    async fn a_form_while_the_main_agents_call_is_in_flight_is_asked() {
        let answer = Map::from_iter([("name".to_string(), json!("Ada"))]);
        let mut rig = rig(Scripted::new(vec![ElicitReply::Accept(answer)]));
        let _call = rig.tracker.enter(true);
        rig.script.push(elicit_request(1, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(rig.elicitor.asked(), 1);
        assert_eq!(
            response(&rig.script.sent(), 1)["result"]["action"],
            json!("accept")
        );
    }

    #[tokio::test]
    async fn when_the_last_call_ends_its_pending_elicitation_is_cancelled() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        let call = rig.tracker.enter(true);
        rig.script.push(elicit_request(1, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        assert_eq!(rig.elicitor.asked(), 1);
        assert!(rig.script.sent().is_empty());
        drop(call);
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(
            response(&rig.script.sent(), 1)["result"]["action"],
            json!("cancel")
        );
        assert_eq!(
            *rig.elicitor.dropped.lock().unwrap(),
            1,
            "its task was aborted"
        );
    }

    #[tokio::test]
    async fn an_elicitation_that_arrived_with_no_call_in_flight_stays_open() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        rig.script.push(elicit_request(1, name_schema()));
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        let call = rig.tracker.enter(true);
        drop(call);
        drain(&mut rig.tap, Duration::from_millis(100)).await;
        settle().await;
        assert!(rig.script.sent().is_empty());
        assert_eq!(*rig.elicitor.dropped.lock().unwrap(), 0);
    }

    #[test]
    fn a_tracker_counts_main_and_sub_calls_apart() {
        let tracker = CallTracker::new();
        let rx = tracker.subscribe();
        let a = tracker.enter(true);
        let b = tracker.enter(false);
        let c = tracker.enter(false);
        assert_eq!(*rx.borrow(), InFlight { main: 1, sub: 2 });
        drop((a, b));
        assert_eq!(*rx.borrow(), InFlight { main: 0, sub: 1 });
        drop(c);
        assert_eq!(*rx.borrow(), InFlight::default());
    }
}
