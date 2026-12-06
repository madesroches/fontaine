use super::*;

/// What a spawned task tells the tap, which owns all the state.
pub(super) enum Event {
    /// A `requestState`-only round has waited out its back-off.
    RetryDue(RequestId),
    /// A task's poll interval has elapsed.
    PollDue(RequestId),
    /// The retry or task request for a driven call could not be written.
    SendFailed(RequestId),
}

/// Requests sent for one call, the first included; rmcp's own driver stops at the same count.
const MAX_REQUESTS: usize = 10;

/// How long to wait before polling a task whose server named no interval, and the bounds on one
/// it did: a hostile or buggy value must neither spin the poll loop nor stall it.
const DEFAULT_POLL: Duration = Duration::from_secs(1);
const MIN_POLL: Duration = Duration::from_millis(50);
const MAX_POLL: Duration = Duration::from_secs(5);

fn poll_interval(millis: Option<u64>) -> Duration {
    millis
        .map(Duration::from_millis)
        .map_or(DEFAULT_POLL, |interval| interval.clamp(MIN_POLL, MAX_POLL))
}

const UNSUPPORTED_INPUT: &str =
    "the server asked for sampling or roots, which this client does not offer";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PollKind {
    Get,
    Update,
}

/// A call the server answered with a task handle.
pub(super) struct TaskState {
    task_id: String,
    /// The `tasks/get` or `tasks/update` in flight.
    pub(super) poll: Option<RequestId>,
    interval: Duration,
    /// Input request keys already put in front of the person; a key is unique for the task's life.
    surfaced: BTreeSet<String>,
}

pub(super) enum Phase {
    /// Re-sent with the answers after each `input_required` result.
    Retrying,
    /// Polled until the task ends.
    Task(TaskState),
}

/// A call whose server answered with `input_required` or a task, between that answer and the
/// final one.
pub(super) struct Driven {
    pub(super) phase: Phase,
    pub(super) request: ClientRequest,
    /// Requests sent so far, the first included.
    pub(super) sent: usize,
    /// Answers to this round's input requests, by the server's key.
    pub(super) answers: BTreeMap<String, Value>,
    /// Keys of this round's requests nobody has answered yet.
    pub(super) awaiting: BTreeSet<String>,
    pub(super) state: Option<String>,
    /// The id the retry in flight was sent under; always `None` for a task.
    pub(super) retry: Option<RequestId>,
    /// Consecutive rounds that carried only `requestState`, for the back-off.
    pub(super) state_only_rounds: u32,
}

fn has_unsupported_input(inputs: &InputRequests) -> bool {
    inputs
        .values()
        .any(|input| !matches!(input, InputRequest::Elicitation(_)))
}

/// The error a failed task carried, built from whatever fields it has: `error` is an open object
/// and a server's may be missing or mistyped in any of them.
fn task_error(error: &JsonObject) -> ErrorData {
    let code = error
        .get("code")
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok())
        .map_or(ErrorCode::INTERNAL_ERROR, ErrorCode);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("the server's task failed");
    ErrorData::new(code, message.to_string(), error.get("data").cloned())
}

pub(super) fn is_eligible(request: &ClientRequest) -> bool {
    matches!(
        request,
        ClientRequest::CallToolRequest(_)
            | ClientRequest::GetPromptRequest(_)
            | ClientRequest::ReadResourceRequest(_)
    )
}

/// Sets what the server asked to have echoed on a retry; `responses` is omitted when empty.
fn set_inputs(
    request: &mut ClientRequest,
    responses: BTreeMap<String, Value>,
    state: Option<String>,
) {
    let responses = (!responses.is_empty()).then_some(responses);
    match request {
        ClientRequest::CallToolRequest(r) => {
            r.params.input_responses = responses;
            r.params.request_state = state;
        }
        ClientRequest::GetPromptRequest(r) => {
            r.params.input_responses = responses;
            r.params.request_state = state;
        }
        ClientRequest::ReadResourceRequest(r) => {
            r.params.input_responses = responses;
            r.params.request_state = state;
        }
        _ => {}
    }
}

impl<T: Transport<RoleClient>> ElicitationTap<T> {
    /// A `tasks/cancel` for a dropped call's task, whose ack nobody wants.
    pub(super) fn task_cancel_message(&mut self, driven: &Driven) -> Option<ClientJsonRpcMessage> {
        let Phase::Task(task) = &driven.phase else {
            return None;
        };
        let id = self.next_task_id();
        self.dropped_retries.insert(id.clone());
        Some(ClientJsonRpcMessage::request(
            ClientRequest::CancelTaskRequest(CancelTaskRequest::new(CancelTaskParams::new(
                task.task_id.clone(),
            ))),
            id,
        ))
    }

    pub(super) fn cancel_task(&mut self, driven: &Driven) {
        if let Some(message) = self.task_cancel_message(driven) {
            self.dispatch(message, None);
        }
    }

    fn next_task_id(&mut self) -> RequestId {
        self.task_count += 1;
        RequestId::String(format!("fontaine-task/{}", self.task_count).into())
    }

    /// Writes a message the tap made up. The write runs on its own task for the same reason
    /// `respond` does; a failed write ends `call`, when there is one.
    fn dispatch(&mut self, message: ClientJsonRpcMessage, call: Option<RequestId>) {
        let sending = self.inner.send(message);
        let events = self.event_sender.clone();
        let shown = self.shown.clone();
        tokio::spawn(async move {
            if let Err(e) = sending.await {
                let text = crate::tools::error_chain::chain(&e);
                tracing::warn!(server = %shown, error = %text, "could not send an MCP request of the tap's own");
                if let Some(call) = call {
                    let _ = events.send(Event::SendFailed(call));
                }
            }
        });
    }

    pub(super) fn record_answer(&mut self, call: RequestId, key: String, result: &ElicitResult) {
        let value = match serde_json::to_value(result) {
            Ok(value) => value,
            Err(e) => {
                tracing::warn!(server = %self.shown, error = %crate::tools::error_chain::chain(&e), "cannot serialise an elicitation answer");
                self.fail(
                    call,
                    "an answer to the server's request could not be encoded",
                );
                return;
            }
        };
        let Some(driven) = self.driven.get_mut(&call) else {
            return;
        };
        driven.answers.insert(key.clone(), value);
        driven.awaiting.remove(&key);
        if driven.awaiting.is_empty() {
            match driven.phase {
                Phase::Retrying => self.retry(call),
                Phase::Task(_) => self.update_task(call),
            }
        }
    }

    /// Sends the driven call again with this round's answers. The write runs on its own task for
    /// the same reason `respond` does.
    fn retry(&mut self, call: RequestId) {
        let Some(driven) = self.driven.get_mut(&call) else {
            return;
        };
        self.retry_count += 1;
        let retry_id =
            RequestId::String(format!("fontaine-mrtr-retry/{}", self.retry_count).into());
        let mut request = driven.request.clone();
        set_inputs(
            &mut request,
            std::mem::take(&mut driven.answers),
            driven.state.clone(),
        );
        driven.sent += 1;
        driven.retry = Some(retry_id.clone());
        self.retries.insert(retry_id.clone(), call.clone());
        self.dispatch(ClientJsonRpcMessage::request(request, retry_id), Some(call));
    }

    /// Waits out `interval`, then polls the task of `call`.
    fn schedule_poll(&mut self, call: RequestId, interval: Duration) {
        // A set keeps each finished timer until it is joined.
        while self.tasks.try_join_next().is_some() {}
        let events = self.event_sender.clone();
        self.tasks.spawn(async move {
            tokio::time::sleep(interval).await;
            let _ = events.send(Event::PollDue(call));
        });
    }

    /// Sends `request` for the task of `call` under a fresh id that answers to `kind`.
    fn send_task_request(&mut self, call: RequestId, kind: PollKind, request: ClientRequest) {
        let id = self.next_task_id();
        let Some(Driven {
            phase: Phase::Task(task),
            ..
        }) = self.driven.get_mut(&call)
        else {
            return;
        };
        task.poll = Some(id.clone());
        self.task_polls.insert(id.clone(), (call.clone(), kind));
        self.dispatch(ClientJsonRpcMessage::request(request, id), Some(call));
    }

    fn update_task(&mut self, call: RequestId) {
        let Some(Driven {
            phase: Phase::Task(task),
            answers,
            sent,
            ..
        }) = self.driven.get_mut(&call)
        else {
            return;
        };
        *sent += 1;
        let params = UpdateTaskParams::new(task.task_id.clone(), std::mem::take(answers));
        self.send_task_request(
            call,
            PollKind::Update,
            ClientRequest::UpdateTaskRequest(UpdateTaskRequest::new(params)),
        );
    }

    fn poll_task(&mut self, call: RequestId) {
        let Some(Driven {
            phase: Phase::Task(task),
            awaiting,
            ..
        }) = self.driven.get(&call)
        else {
            return;
        };
        if task.poll.is_some() || !awaiting.is_empty() {
            return;
        }
        let params = GetTaskParams::new(task.task_id.clone());
        self.send_task_request(
            call,
            PollKind::Get,
            ClientRequest::GetTaskRequest(GetTaskRequest::new(params)),
        );
    }

    pub(super) fn on_event(&mut self, event: Event) {
        match event {
            Event::RetryDue(call) => {
                let ready = self
                    .driven
                    .get(&call)
                    .is_some_and(|d| d.awaiting.is_empty() && d.retry.is_none());
                if ready {
                    self.retry(call);
                }
            }
            Event::PollDue(call) => self.poll_task(call),
            Event::SendFailed(call) => {
                if self.driven.contains_key(&call) {
                    self.fail(
                        call,
                        "the call could not be continued: sending the next request to the server failed",
                    );
                }
            }
        }
    }

    /// Takes an `input_required` result for `call` and starts its round.
    pub(super) fn input_required(
        &mut self,
        call: RequestId,
        mut driven: Driven,
        result: InputRequiredResult,
    ) {
        if driven.sent >= MAX_REQUESTS {
            self.fail(
                call,
                &format!("the server kept asking for input; gave up after {MAX_REQUESTS} requests"),
            );
            return;
        }
        let inputs = result.input_requests.unwrap_or_default();
        if inputs.is_empty() && result.request_state.is_none() {
            self.fail(call, "the server's input_required result asked for nothing");
            return;
        }
        if has_unsupported_input(&inputs) {
            self.fail(call, UNSUPPORTED_INPUT);
            return;
        }
        driven.state = result.request_state;
        driven.answers.clear();
        driven.retry = None;
        driven.awaiting = inputs.keys().cloned().collect();
        let round = driven.sent;
        let delay = if inputs.is_empty() {
            let millis = (50u64 << driven.state_only_rounds.min(3)).min(250);
            driven.state_only_rounds += 1;
            Some(Duration::from_millis(millis))
        } else {
            driven.state_only_rounds = 0;
            None
        };
        self.driven.insert(call.clone(), driven);
        if let Some(delay) = delay {
            let events = self.event_sender.clone();
            self.tasks.spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = events.send(Event::RetryDue(call));
            });
            return;
        }
        self.start_dialogs(call, round, inputs);
    }

    /// Starts a dialog for each of `inputs`; the call goes on once all are answered.
    fn start_dialogs(&mut self, call: RequestId, round: usize, inputs: InputRequests) {
        // Registered before any dialog starts: a gated one answers at once, and the call must
        // wait for the others.
        let dialogs: Vec<(RequestId, InputRequest)> = inputs
            .into_iter()
            .map(|(key, input)| {
                let id = RequestId::String(format!("fontaine-mrtr/{call}/{round}/{key}").into());
                self.mrtr_inputs.insert(id.clone(), (call.clone(), key));
                (id, input)
            })
            .collect();
        for (id, input) in dialogs {
            if !self.driven.contains_key(&call) {
                return;
            }
            let InputRequest::Elicitation(elicit) = input else {
                continue;
            };
            match elicit.params {
                ElicitRequestParams::FormElicitationParams {
                    message,
                    requested_schema,
                    ..
                } => self.start(id, message, requested_schema),
                ElicitRequestParams::UrlElicitationParams { message, url, .. } => {
                    self.start_url(id, message, url);
                }
                _ => self.answer_with(id, ElicitationAction::Decline),
            }
        }
    }

    /// Takes a task handle for `call`, answered to a `tools/call`, and starts polling it.
    pub(super) fn task_created(
        &mut self,
        call: RequestId,
        mut driven: Driven,
        created: &CreateTaskResult,
    ) {
        let interval = poll_interval(created.task.poll_interval_ms);
        driven.phase = Phase::Task(TaskState {
            task_id: created.task.task_id.clone(),
            poll: None,
            interval,
            surfaced: BTreeSet::new(),
        });
        if !matches!(driven.request, ClientRequest::CallToolRequest(_)) {
            self.cancel_task(&driven);
            self.fail(
                call,
                "the server answered with a task, which only a tool call may be",
            );
            return;
        }
        driven.retry = None;
        self.driven.insert(call.clone(), driven);
        self.schedule_poll(call, interval);
    }

    /// Takes the server's answer to a request the tap sent for the task of `call`.
    pub(super) fn task_answered(
        &mut self,
        call: RequestId,
        kind: PollKind,
        message: ServerJsonRpcMessage,
    ) {
        let Some(Driven {
            phase: Phase::Task(task),
            ..
        }) = self.driven.get_mut(&call)
        else {
            return;
        };
        task.poll = None;
        let interval = task.interval;
        match message {
            ServerJsonRpcMessage::Response(response) => match (kind, response.result) {
                (PollKind::Get, ServerResult::GetTaskResult(polled)) => {
                    self.task_polled(call, polled);
                }
                (PollKind::Get, _) => {
                    self.fail(call, "the server answered a task poll with something else");
                }
                // The ack changes nothing; the next poll shows what the answers did.
                (PollKind::Update, _) => self.schedule_poll(call, interval),
            },
            ServerJsonRpcMessage::Error(error) => {
                let what = match kind {
                    PollKind::Get => "poll",
                    PollKind::Update => "answer",
                };
                self.fail(
                    call,
                    &format!(
                        "the server refused the task {what}: {}",
                        error.error.message
                    ),
                );
            }
            _ => {}
        }
    }

    fn task_polled(&mut self, call: RequestId, polled: GetTaskResult) {
        if let Some(Driven {
            phase: Phase::Task(task),
            ..
        }) = self.driven.get_mut(&call)
            && let Some(millis) = polled.task.task.poll_interval_ms
        {
            task.interval = poll_interval(Some(millis));
        }
        match polled.task.payload {
            TaskPayload::Working => {
                let interval = self.task_interval(&call);
                self.schedule_poll(call, interval);
            }
            TaskPayload::InputRequired { input_requests } => self.task_input(call, input_requests),
            TaskPayload::Completed { result } => {
                match serde_json::from_value::<CallToolResult>(Value::Object(result)) {
                    Ok(result) => self.finish(call, ServerResult::CallToolResult(result)),
                    Err(e) => {
                        tracing::warn!(server = %self.shown, error = %crate::tools::error_chain::chain(&e), "a completed task carried no tool result");
                        self.finish_error(
                            call,
                            ErrorData::internal_error(
                                "the server's completed task carried no valid tool result",
                                None,
                            ),
                        );
                    }
                }
            }
            TaskPayload::Failed { error } => self.finish_error(call, task_error(&error)),
            TaskPayload::Cancelled => self.finish_error(
                call,
                ErrorData::internal_error("the server cancelled the task", None),
            ),
            _ => self.fail(
                call,
                "the server reported a task status this client does not know",
            ),
        }
    }

    fn task_interval(&self, call: &RequestId) -> Duration {
        match self.driven.get(call) {
            Some(Driven {
                phase: Phase::Task(task),
                ..
            }) => task.interval,
            _ => DEFAULT_POLL,
        }
    }

    /// Serves the input requests of a task that have not been surfaced yet, then updates the task.
    fn task_input(&mut self, call: RequestId, requests: InputRequests) {
        let Some(Driven {
            phase: Phase::Task(task),
            sent,
            ..
        }) = self.driven.get_mut(&call)
        else {
            return;
        };
        let fresh: InputRequests = requests
            .into_iter()
            .filter(|(key, _)| !task.surfaced.contains(key))
            .collect();
        let (interval, round) = (task.interval, *sent);
        if fresh.is_empty() {
            // Already asked: the server has not yet seen the answers.
            self.schedule_poll(call, interval);
            return;
        }
        if round >= MAX_REQUESTS {
            self.fail(
                call,
                &format!("the server kept asking for input; gave up after {MAX_REQUESTS} requests"),
            );
            return;
        }
        if has_unsupported_input(&fresh) {
            self.fail(call, UNSUPPORTED_INPUT);
            return;
        }
        task.surfaced.extend(fresh.keys().cloned());
        let Some(driven) = self.driven.get_mut(&call) else {
            return;
        };
        driven.answers.clear();
        driven.awaiting = fresh.keys().cloned().collect();
        self.start_dialogs(call, round, fresh);
    }
}

#[cfg(test)]
mod tests {
    use rmcp::model::ElicitRequest;
    use serde_json::json;

    use super::*;
    use crate::tools::mcp::elicitation::test_support::*;
    use crate::tools::mcp::elicitation::{CallTracker, CancelAll, ElicitForm};

    fn tap_with(elicitor: Arc<dyn Elicitor>) -> (Script, CallTracker, ElicitationTap<Script>) {
        let script = Script::default();
        let tracker = CallTracker::new();
        let tap = ElicitationTap::new(script.clone(), "srv", "srv", elicitor, &tracker);
        (script, tracker, tap)
    }

    fn call_tool(id: i64) -> ClientJsonRpcMessage {
        ClientJsonRpcMessage::request(
            ClientRequest::CallToolRequest(rmcp::model::CallToolRequest::new(
                rmcp::model::CallToolRequestParams::new("t"),
            )),
            RequestId::Number(id),
        )
    }

    fn get_prompt(id: i64) -> ClientJsonRpcMessage {
        ClientJsonRpcMessage::request(
            ClientRequest::GetPromptRequest(rmcp::model::GetPromptRequest::new(
                rmcp::model::GetPromptRequestParams::new("p"),
            )),
            RequestId::Number(id),
        )
    }

    fn read_resource(id: i64) -> ClientJsonRpcMessage {
        ClientJsonRpcMessage::request(
            ClientRequest::ReadResourceRequest(rmcp::model::ReadResourceRequest::new(
                rmcp::model::ReadResourceRequestParams::new("file:///x"),
            )),
            RequestId::Number(id),
        )
    }

    fn cancel_call(id: i64) -> ClientJsonRpcMessage {
        ClientJsonRpcMessage::notification(ClientNotification::CancelledNotification(
            CancelledNotification::new(CancelledNotificationParam::new(
                Some(RequestId::Number(id)),
                Some("timed out".to_string()),
            )),
        ))
    }

    fn form_input(message: &str) -> Value {
        serde_json::to_value(ElicitRequest::new(
            ElicitRequestParams::FormElicitationParams {
                meta: None,
                message: message.to_string(),
                requested_schema: name_schema(),
            },
        ))
        .unwrap()
    }

    fn url_input(url: &str) -> Value {
        serde_json::to_value(ElicitRequest::new(
            ElicitRequestParams::UrlElicitationParams {
                meta: None,
                message: "Sign in".to_string(),
                url: url.to_string(),
                elicitation_id: "e".to_string(),
            },
        ))
        .unwrap()
    }

    fn needs_input(id: Value, inputs: Value, state: Option<&str>) -> ServerJsonRpcMessage {
        let mut result = json!({"resultType": "input_required", "inputRequests": inputs});
        if let Some(state) = state {
            result["requestState"] = json!(state);
        }
        serde_json::from_value(json!({"jsonrpc": "2.0", "id": id, "result": result}))
            .expect("an input_required response")
    }

    fn done(id: Value, result: Value) -> ServerJsonRpcMessage {
        serde_json::from_value(json!({"jsonrpc": "2.0", "id": id, "result": result}))
            .expect("a final response")
    }

    fn tool_done(id: Value) -> ServerJsonRpcMessage {
        done(id, json!({"content": [{"type": "text", "text": "done"}]}))
    }

    fn retries(sent: &[Value]) -> Vec<Value> {
        sent.iter()
            .filter(|m| {
                m["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("fontaine-mrtr-retry/"))
            })
            .cloned()
            .collect()
    }

    fn answer_of(retry: &Value, key: &str) -> Value {
        retry["params"]["inputResponses"][key].clone()
    }

    const SHORT: Duration = Duration::from_millis(100);

    #[tokio::test]
    async fn an_accepted_form_round_retries_with_the_answer_and_the_state() {
        let answer = Map::from_iter([("name".to_string(), json!("Ada"))]);
        let mut rig = rig(Scripted::new(vec![ElicitReply::Accept(answer)]));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script.push(needs_input(
            json!(1),
            json!({"a": form_input("Who?")}),
            Some("st"),
        ));
        let passed = drain(&mut rig.tap, SHORT).await;
        settle().await;
        assert!(passed.is_empty(), "{passed:?}");
        let forms = rig.elicitor.forms.lock().unwrap().clone();
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0].id, "fontaine-mrtr/1/1/a");
        assert_eq!(forms[0].message, "Who?");
        let sent = rig.script.sent();
        let retries = retries(&sent);
        assert_eq!(retries.len(), 1, "{sent:?}");
        assert_eq!(retries[0]["method"], json!("tools/call"));
        assert_eq!(retries[0]["params"]["name"], json!("t"));
        assert_eq!(retries[0]["params"]["requestState"], json!("st"));
        assert_eq!(answer_of(&retries[0], "a")["action"], json!("accept"));
        assert_eq!(
            answer_of(&retries[0], "a")["content"],
            json!({"name": "Ada"})
        );
        rig.script.push(tool_done(retries[0]["id"].clone()));
        let passed = drain(&mut rig.tap, SHORT).await;
        assert_eq!(passed.len(), 1, "{passed:?}");
        assert_eq!(passed[0]["id"], json!(1));
        assert_eq!(passed[0]["result"]["content"][0]["text"], json!("done"));
    }

    /// Answers "slow" after 150 ms and everything else at once, by the form's message.
    struct Staggered;

    impl Elicitor for Staggered {
        fn elicit<'a>(&'a self, form: ElicitForm) -> BoxFuture<'a, ElicitReply> {
            Box::pin(async move {
                if form.message == "slow" {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                ElicitReply::Accept(Map::from_iter([("name".to_string(), json!(form.message))]))
            })
        }
    }

    #[tokio::test]
    async fn two_keys_answered_out_of_order_produce_one_retry() {
        let (script, _tracker, mut tap) = tap_with(Arc::new(Staggered));
        tap.send(call_tool(1)).await.unwrap();
        script.push(needs_input(
            json!(1),
            json!({"a": form_input("slow"), "b": form_input("quick")}),
            None,
        ));
        drain(&mut tap, Duration::from_millis(80)).await;
        assert!(retries(&script.sent()).is_empty(), "waits for both");
        drain(&mut tap, Duration::from_millis(200)).await;
        settle().await;
        let sent = script.sent();
        let retries = retries(&sent);
        assert_eq!(retries.len(), 1, "{sent:?}");
        assert_eq!(
            answer_of(&retries[0], "a")["content"]["name"],
            json!("slow")
        );
        assert_eq!(
            answer_of(&retries[0], "b")["content"]["name"],
            json!("quick")
        );
        assert!(retries[0]["params"].get("requestState").is_none());
    }

    #[tokio::test]
    async fn decline_cancel_and_an_invalid_answer_all_reach_the_retry() {
        let invalid = Map::from_iter([("age".to_string(), json!("old"))]);
        let mut rig = rig(Scripted::new(vec![
            ElicitReply::Decline,
            ElicitReply::Cancel,
            ElicitReply::Accept(invalid),
        ]));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script.push(needs_input(
            json!(1),
            json!({"a": form_input("x"), "b": form_input("y"), "c": form_input("z")}),
            None,
        ));
        drain(&mut rig.tap, SHORT).await;
        settle().await;
        let sent = rig.script.sent();
        let retries = retries(&sent);
        assert_eq!(retries.len(), 1, "{sent:?}");
        assert_eq!(answer_of(&retries[0], "a")["action"], json!("decline"));
        assert_eq!(answer_of(&retries[0], "b")["action"], json!("cancel"));
        assert_eq!(answer_of(&retries[0], "c")["action"], json!("decline"));
    }

    #[tokio::test]
    async fn a_url_input_is_confirmed_and_a_non_http_one_declined() {
        let mut rig = rig(Scripted::new(vec![ElicitReply::Accept(Map::default())]));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script.push(needs_input(
            json!(1),
            json!({"ok": url_input("https://example.com/auth"), "bad": url_input("file:///etc/passwd")}),
            None,
        ));
        drain(&mut rig.tap, SHORT).await;
        settle().await;
        assert_eq!(rig.elicitor.urls.lock().unwrap().len(), 1);
        let retries = retries(&rig.script.sent());
        assert_eq!(retries.len(), 1);
        assert_eq!(answer_of(&retries[0], "ok")["action"], json!("accept"));
        assert_eq!(answer_of(&retries[0], "bad")["action"], json!("decline"));
    }

    #[tokio::test]
    async fn a_subagents_call_and_a_headless_run_cancel_without_a_dialog() {
        let mut rig = rig(Scripted::new(vec![]));
        let _call = rig.tracker.enter(false);
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script
            .push(needs_input(json!(1), json!({"a": form_input("x")}), None));
        drain(&mut rig.tap, SHORT).await;
        settle().await;
        assert_eq!(rig.elicitor.asked(), 0);
        let retries_sent = retries(&rig.script.sent());
        assert_eq!(answer_of(&retries_sent[0], "a")["action"], json!("cancel"));

        let (script, _tracker, mut tap) = tap_with(Arc::new(CancelAll));
        tap.send(call_tool(1)).await.unwrap();
        script.push(needs_input(json!(1), json!({"a": form_input("x")}), None));
        drain(&mut tap, SHORT).await;
        settle().await;
        let retries_sent = retries(&script.sent());
        assert_eq!(answer_of(&retries_sent[0], "a")["action"], json!("cancel"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_state_only_round_retries_after_the_back_off() {
        let mut rig = rig(Scripted::new(vec![]));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script
            .push(needs_input(json!(1), json!({}), Some("s1")));
        drain(&mut rig.tap, Duration::from_millis(40)).await;
        assert!(retries(&rig.script.sent()).is_empty());
        drain(&mut rig.tap, Duration::from_millis(20)).await;
        settle().await;
        let first = retries(&rig.script.sent());
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["params"]["requestState"], json!("s1"));
        assert!(first[0]["params"].get("inputResponses").is_none());
        rig.script
            .push(needs_input(first[0]["id"].clone(), json!({}), Some("s2")));
        drain(&mut rig.tap, Duration::from_millis(90)).await;
        assert_eq!(
            retries(&rig.script.sent()).len(),
            1,
            "the second waits 100 ms"
        );
        drain(&mut rig.tap, Duration::from_millis(20)).await;
        settle().await;
        let all = retries(&rig.script.sent());
        assert_eq!(all.len(), 2);
        assert_eq!(all[1]["params"]["requestState"], json!("s2"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_tenth_input_required_result_fails_the_call() {
        let mut rig = rig(Scripted::new(vec![]));
        rig.tap.send(call_tool(1)).await.unwrap();
        let mut id = json!(1);
        let mut out = Vec::new();
        for round in 1..=10 {
            rig.script
                .push(needs_input(id.clone(), json!({}), Some("s")));
            out = drain(&mut rig.tap, Duration::from_secs(1)).await;
            if round < 10 {
                assert!(out.is_empty(), "{out:?}");
                id = retries(&rig.script.sent()).last().unwrap()["id"].clone();
            }
        }
        assert_eq!(retries(&rig.script.sent()).len(), 9);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert!(out[0].get("error").is_some(), "{out:?}");
    }

    #[tokio::test]
    async fn sampling_roots_and_an_empty_result_each_fail_the_call_once() {
        let sampling = json!({
            "method": "sampling/createMessage",
            "params": {"messages": [{"role": "user", "content": {"type": "text", "text": "hi"}}], "maxTokens": 10}
        });
        let roots = json!({"method": "roots/list"});
        for inputs in [json!({"s": sampling}), json!({"r": roots}), json!({})] {
            let mut rig = rig(Scripted::new(vec![]));
            rig.tap.send(call_tool(4)).await.unwrap();
            rig.script.push(needs_input(json!(4), inputs.clone(), None));
            let out = drain(&mut rig.tap, SHORT).await;
            settle().await;
            assert_eq!(out.len(), 1, "{inputs}: {out:?}");
            assert_eq!(out[0]["id"], json!(4));
            assert!(out[0].get("error").is_some(), "{out:?}");
            assert!(retries(&rig.script.sent()).is_empty());
        }
    }

    #[tokio::test]
    async fn a_retry_that_cannot_be_sent_fails_the_call_once() {
        let mut rig = rig(Scripted::new(vec![ElicitReply::Decline]));
        rig.tap.send(call_tool(1)).await.unwrap();
        *rig.script.fail_sends.lock().unwrap() = true;
        rig.script
            .push(needs_input(json!(1), json!({"a": form_input("x")}), None));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert!(out[0].get("error").is_some(), "{out:?}");
    }

    #[tokio::test]
    async fn prompts_and_resources_are_driven_like_tool_calls() {
        for (call, method, result) in [
            (get_prompt(1), "prompts/get", json!({"messages": []})),
            (read_resource(1), "resources/read", json!({"contents": []})),
        ] {
            let mut rig = rig(Scripted::new(vec![ElicitReply::Decline]));
            rig.tap.send(call).await.unwrap();
            rig.script.push(needs_input(
                json!(1),
                json!({"a": form_input("x")}),
                Some("st"),
            ));
            drain(&mut rig.tap, SHORT).await;
            settle().await;
            let retries_sent = retries(&rig.script.sent());
            assert_eq!(retries_sent.len(), 1, "{method}");
            assert_eq!(retries_sent[0]["method"], json!(method));
            assert_eq!(retries_sent[0]["params"]["requestState"], json!("st"));
            assert_eq!(answer_of(&retries_sent[0], "a")["action"], json!("decline"));
            rig.script.push(done(retries_sent[0]["id"].clone(), result));
            let out = drain(&mut rig.tap, SHORT).await;
            assert_eq!(out.len(), 1, "{method}");
            assert_eq!(out[0]["id"], json!(1));
        }
    }

    #[tokio::test]
    async fn an_input_required_result_for_an_unrecorded_id_passes_through() {
        let mut rig = rig(Scripted::new(vec![]));
        rig.script
            .push(needs_input(json!(99), json!({"a": form_input("x")}), None));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(99));
        assert_eq!(rig.elicitor.asked(), 0);
    }

    #[tokio::test]
    async fn cancelling_a_call_with_a_dialog_open_aborts_it_and_sends_nothing() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script
            .push(needs_input(json!(1), json!({"a": form_input("x")}), None));
        drain(&mut rig.tap, SHORT).await;
        assert_eq!(rig.elicitor.asked(), 1);
        rig.tap.send(cancel_call(1)).await.unwrap();
        settle().await;
        let sent = rig.script.sent();
        assert_eq!(sent.len(), 1, "only the call itself: {sent:?}");
        assert_eq!(*rig.elicitor.dropped.lock().unwrap(), 1);
        let out = drain(&mut rig.tap, SHORT).await;
        assert!(out.is_empty());
        assert_eq!(rig.script.sent().len(), 1);
    }

    #[tokio::test]
    async fn cancelling_with_a_retry_in_flight_forwards_it_under_the_retry_id() {
        let mut rig = rig(Scripted::new(vec![ElicitReply::Decline]));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script
            .push(needs_input(json!(1), json!({"a": form_input("x")}), None));
        drain(&mut rig.tap, SHORT).await;
        settle().await;
        let retry_id = retries(&rig.script.sent())[0]["id"].clone();
        rig.tap.send(cancel_call(1)).await.unwrap();
        settle().await;
        let sent = rig.script.sent();
        let forwarded = sent
            .iter()
            .find(|m| m["method"] == json!("notifications/cancelled"))
            .expect("the cancellation is forwarded");
        assert_eq!(forwarded["params"]["requestId"], retry_id);
        assert_eq!(forwarded["params"]["reason"], json!("timed out"));
        rig.script.push(tool_done(retry_id));
        let out = drain(&mut rig.tap, SHORT).await;
        assert!(out.is_empty(), "the late response is swallowed: {out:?}");
    }

    #[tokio::test]
    async fn the_last_call_ending_discards_a_driven_calls_dialogs() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        let call = rig.tracker.enter(true);
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script
            .push(needs_input(json!(1), json!({"a": form_input("x")}), None));
        drain(&mut rig.tap, SHORT).await;
        assert_eq!(rig.elicitor.asked(), 1);
        drop(call);
        let out = drain(&mut rig.tap, SHORT).await;
        settle().await;
        assert!(out.is_empty(), "{out:?}");
        assert_eq!(rig.script.sent().len(), 1, "no answer, no retry");
        assert_eq!(*rig.elicitor.dropped.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn a_closed_transport_discards_a_driven_calls_dialogs() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script
            .push(needs_input(json!(1), json!({"a": form_input("x")}), None));
        drain(&mut rig.tap, SHORT).await;
        *rig.script.hung_up.lock().unwrap() = true;
        rig.script.wake.notify_one();
        assert!(rig.tap.receive().await.is_none());
        settle().await;
        assert_eq!(*rig.elicitor.dropped.lock().unwrap(), 1);
    }

    fn created(id: i64, poll_ms: Option<u64>) -> ServerJsonRpcMessage {
        let mut result = json!({
            "resultType": "task", "taskId": "t1", "status": "working",
            "createdAt": "2026-01-01T00:00:00Z", "lastUpdatedAt": "2026-01-01T00:00:00Z",
            "ttlMs": null,
        });
        if let Some(ms) = poll_ms {
            result["pollIntervalMs"] = json!(ms);
        }
        done(json!(id), result)
    }

    /// A `tasks/get` response; `extra` carries the status's own fields.
    fn task_status(id: Value, status: &str, extra: Value, poll_ms: u64) -> ServerJsonRpcMessage {
        let mut result = json!({
            "resultType": "complete", "taskId": "t1", "status": status,
            "createdAt": "2026-01-01T00:00:00Z", "lastUpdatedAt": "2026-01-01T00:00:01Z",
            "ttlMs": null, "pollIntervalMs": poll_ms,
        });
        for (key, value) in extra.as_object().unwrap() {
            result[key] = value.clone();
        }
        done(id, result)
    }

    fn task_requests(sent: &[Value], method: &str) -> Vec<Value> {
        sent.iter()
            .filter(|m| m["method"] == json!(method))
            .cloned()
            .collect()
    }

    fn rpc_error(id: Value, message: &str) -> ServerJsonRpcMessage {
        serde_json::from_value(json!({
            "jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": message}
        }))
        .expect("an error response")
    }

    fn ack(id: Value) -> ServerJsonRpcMessage {
        done(id, json!({"resultType": "complete"}))
    }

    /// Sends call 1, answers it with a task and waits for the first poll; returns its id.
    async fn start_task(rig: &mut Rig, poll_ms: Option<u64>) -> Value {
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script.push(created(1, poll_ms));
        let out = drain(&mut rig.tap, Duration::from_secs(6)).await;
        assert!(
            out.is_empty(),
            "the task handle never reaches rmcp: {out:?}"
        );
        let gets = task_requests(&rig.script.sent(), "tasks/get");
        assert_eq!(gets.len(), 1, "{gets:?}");
        assert_eq!(gets[0]["params"]["taskId"], json!("t1"));
        gets[0]["id"].clone()
    }

    #[tokio::test(start_paused = true)]
    async fn a_task_is_polled_until_it_completes_and_rmcp_sees_one_result() {
        let mut rig = rig(Scripted::new(vec![]));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script.push(created(1, Some(200)));
        assert!(
            drain(&mut rig.tap, Duration::from_millis(150))
                .await
                .is_empty()
        );
        assert!(task_requests(&rig.script.sent(), "tasks/get").is_empty());
        assert!(
            drain(&mut rig.tap, Duration::from_millis(100))
                .await
                .is_empty()
        );
        settle().await;
        let gets = task_requests(&rig.script.sent(), "tasks/get");
        assert_eq!(gets.len(), 1);
        assert!(
            gets[0]["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("fontaine-task/"))
        );
        rig.script.push(task_status(
            gets[0]["id"].clone(),
            "working",
            json!({}),
            200,
        ));
        assert!(
            drain(&mut rig.tap, Duration::from_millis(300))
                .await
                .is_empty()
        );
        settle().await;
        let gets = task_requests(&rig.script.sent(), "tasks/get");
        assert_eq!(gets.len(), 2);
        rig.script.push(task_status(
            gets[1]["id"].clone(),
            "completed",
            json!({"result": {"content": [{"type": "text", "text": "fin"}]}}),
            200,
        ));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert_eq!(out[0]["result"]["content"][0]["text"], json!("fin"));
        settle().await;
        assert!(task_requests(&rig.script.sent(), "tasks/cancel").is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_task_with_is_error_passes_as_a_normal_result() {
        let mut rig = rig(Scripted::new(vec![]));
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(task_status(
            get,
            "completed",
            json!({"result": {"content": [{"type": "text", "text": "bad"}], "isError": true}}),
            100,
        ));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert_eq!(out[0]["result"]["isError"], json!(true));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_task_is_an_error_built_from_whatever_the_server_sent() {
        for (error, code, message) in [
            (
                json!({"code": -32000, "message": "boom", "data": {"k": 1}}),
                json!(-32000),
                "boom",
            ),
            (
                json!({"code": "x", "message": 7}),
                json!(-32603),
                "the server's task failed",
            ),
            (json!({}), json!(-32603), "the server's task failed"),
        ] {
            let mut rig = rig(Scripted::new(vec![]));
            let get = start_task(&mut rig, Some(100)).await;
            rig.script
                .push(task_status(get, "failed", json!({"error": error}), 100));
            let out = drain(&mut rig.tap, SHORT).await;
            assert_eq!(out.len(), 1, "{out:?}");
            assert_eq!(out[0]["id"], json!(1));
            assert_eq!(out[0]["error"]["code"], code, "{error}");
            assert_eq!(out[0]["error"]["message"], json!(message), "{error}");
            settle().await;
            assert!(task_requests(&rig.script.sent(), "tasks/cancel").is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_task_and_an_unparseable_result_each_fail_the_call() {
        for (status, extra) in [
            ("cancelled", json!({})),
            ("completed", json!({"result": {"content": "not a list"}})),
        ] {
            let mut rig = rig(Scripted::new(vec![]));
            let get = start_task(&mut rig, Some(100)).await;
            rig.script.push(task_status(get, status, extra, 100));
            let out = drain(&mut rig.tap, SHORT).await;
            assert_eq!(out.len(), 1, "{status}: {out:?}");
            assert_eq!(out[0]["id"], json!(1));
            assert!(out[0].get("error").is_some(), "{out:?}");
            settle().await;
            assert!(task_requests(&rig.script.sent(), "tasks/cancel").is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_error_answering_a_poll_fails_the_call() {
        let mut rig = rig(Scripted::new(vec![]));
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(rpc_error(get, "no such task"));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert!(
            out[0]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no such task")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_poll_answered_with_another_result_fails_the_call() {
        let mut rig = rig(Scripted::new(vec![]));
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(done(get, json!({"foo": "bar"})));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].get("error").is_some(), "{out:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_poll_interval_is_clamped() {
        for (poll_ms, expected) in [
            (None, 1000),
            (Some(0), 50),
            (Some(10), 50),
            (Some(u64::MAX), 5000),
        ] {
            let mut rig = rig(Scripted::new(vec![]));
            rig.tap.send(call_tool(1)).await.unwrap();
            rig.script.push(created(1, poll_ms));
            if expected >= 500 {
                drain(&mut rig.tap, Duration::from_millis(expected - 100)).await;
                settle().await;
                assert!(
                    task_requests(&rig.script.sent(), "tasks/get").is_empty(),
                    "{poll_ms:?}: polled early"
                );
                drain(&mut rig.tap, Duration::from_millis(100)).await;
            } else {
                drain(&mut rig.tap, Duration::from_millis(expected + 10)).await;
            }
            settle().await;
            assert_eq!(
                task_requests(&rig.script.sent(), "tasks/get").len(),
                1,
                "{poll_ms:?}"
            );
        }
    }

    fn input_status(get: Value, keys: &[&str]) -> ServerJsonRpcMessage {
        let requests: Map<String, Value> = keys
            .iter()
            .map(|key| (key.to_string(), form_input("Who?")))
            .collect();
        task_status(
            get,
            "input_required",
            json!({"inputRequests": requests}),
            100,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn an_input_required_task_is_updated_with_the_answers_and_polled_again() {
        let answer = Map::from_iter([("name".to_string(), json!("Ada"))]);
        let mut rig = rig(Scripted::new(vec![ElicitReply::Accept(answer)]));
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(input_status(get, &["k"]));
        assert!(drain(&mut rig.tap, SHORT).await.is_empty());
        settle().await;
        let forms = rig.elicitor.forms.lock().unwrap().clone();
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0].id, "fontaine-mrtr/1/1/k");
        let updates = task_requests(&rig.script.sent(), "tasks/update");
        assert_eq!(updates.len(), 1, "{updates:?}");
        assert_eq!(updates[0]["params"]["taskId"], json!("t1"));
        assert_eq!(
            updates[0]["params"]["inputResponses"]["k"]["content"],
            json!({"name": "Ada"})
        );
        assert_eq!(task_requests(&rig.script.sent(), "tasks/get").len(), 1);
        rig.script.push(ack(updates[0]["id"].clone()));
        assert!(
            drain(&mut rig.tap, Duration::from_millis(150))
                .await
                .is_empty()
        );
        settle().await;
        let gets = task_requests(&rig.script.sent(), "tasks/get");
        assert_eq!(gets.len(), 2, "polling resumes after the update's ack");
        // The same key again is not asked twice.
        rig.script.push(input_status(gets[1]["id"].clone(), &["k"]));
        assert!(
            drain(&mut rig.tap, Duration::from_millis(150))
                .await
                .is_empty()
        );
        settle().await;
        assert_eq!(rig.elicitor.asked(), 1);
        assert_eq!(task_requests(&rig.script.sent(), "tasks/get").len(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_subagents_call_cancels_a_tasks_dialog() {
        let mut rig = rig(Scripted::new(vec![]));
        let _sub = rig.tracker.enter(false);
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(input_status(get, &["k"]));
        drain(&mut rig.tap, SHORT).await;
        settle().await;
        assert_eq!(rig.elicitor.asked(), 0);
        let updates = task_requests(&rig.script.sent(), "tasks/update");
        assert_eq!(updates.len(), 1, "{updates:?}");
        assert_eq!(
            updates[0]["params"]["inputResponses"]["k"]["action"],
            json!("cancel")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_error_answering_an_update_fails_the_call() {
        let mut rig = rig(Scripted::new(vec![ElicitReply::Decline]));
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(input_status(get, &["k"]));
        drain(&mut rig.tap, SHORT).await;
        settle().await;
        let update = task_requests(&rig.script.sent(), "tasks/update")[0]["id"].clone();
        rig.script.push(rpc_error(update, "bad answer"));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert!(out[0].get("error").is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn the_tenth_input_required_status_fails_the_call() {
        let mut rig = rig(Scripted::new(vec![]));
        let mut get = start_task(&mut rig, Some(100)).await;
        let mut out = Vec::new();
        for round in 1..=10 {
            rig.script
                .push(input_status(get.clone(), &[&format!("k{round}")]));
            out = drain(&mut rig.tap, Duration::from_millis(300)).await;
            settle().await;
            if round < 10 {
                assert!(out.is_empty(), "{out:?}");
                let update = task_requests(&rig.script.sent(), "tasks/update")
                    .last()
                    .unwrap()["id"]
                    .clone();
                rig.script.push(ack(update));
                drain(&mut rig.tap, Duration::from_millis(300)).await;
                settle().await;
                get = task_requests(&rig.script.sent(), "tasks/get")
                    .last()
                    .unwrap()["id"]
                    .clone();
            }
        }
        assert_eq!(task_requests(&rig.script.sent(), "tasks/update").len(), 9);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert!(out[0].get("error").is_some(), "{out:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn sampling_or_roots_input_in_a_task_fails_the_call_and_cancels_the_task() {
        let sampling = json!({
            "method": "sampling/createMessage",
            "params": {"messages": [{"role": "user", "content": {"type": "text", "text": "hi"}}], "maxTokens": 10}
        });
        for input in [sampling, json!({"method": "roots/list"})] {
            let mut rig = rig(Scripted::new(vec![]));
            let get = start_task(&mut rig, Some(100)).await;
            rig.script.push(task_status(
                get,
                "input_required",
                json!({"inputRequests": {"s": input}}),
                100,
            ));
            let out = drain(&mut rig.tap, SHORT).await;
            settle().await;
            assert_eq!(out.len(), 1, "{out:?}");
            assert_eq!(out[0]["id"], json!(1));
            assert!(out[0].get("error").is_some());
            let cancels = task_requests(&rig.script.sent(), "tasks/cancel");
            assert_eq!(cancels.len(), 1);
            assert_eq!(cancels[0]["params"]["taskId"], json!("t1"));
            rig.script.push(ack(cancels[0]["id"].clone()));
            assert!(drain(&mut rig.tap, SHORT).await.is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_a_task_call_cancels_the_task_and_swallows_late_responses() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(input_status(get, &["k"]));
        drain(&mut rig.tap, SHORT).await;
        assert_eq!(rig.elicitor.asked(), 1);
        rig.tap.send(cancel_call(1)).await.unwrap();
        settle().await;
        let sent = rig.script.sent();
        let cancels = task_requests(&sent, "tasks/cancel");
        assert_eq!(cancels.len(), 1, "{sent:?}");
        assert_eq!(cancels[0]["params"]["taskId"], json!("t1"));
        assert!(task_requests(&sent, "notifications/cancelled").is_empty());
        assert_eq!(*rig.elicitor.dropped.lock().unwrap(), 1);
        rig.script.push(ack(cancels[0]["id"].clone()));
        assert!(drain(&mut rig.tap, SHORT).await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_poll_in_flight_when_the_call_is_cancelled_is_swallowed() {
        let mut rig = rig(Scripted::new(vec![]));
        let get = start_task(&mut rig, Some(100)).await;
        rig.tap.send(cancel_call(1)).await.unwrap();
        settle().await;
        assert_eq!(task_requests(&rig.script.sent(), "tasks/cancel").len(), 1);
        rig.script.push(task_status(get, "working", json!({}), 100));
        assert!(drain(&mut rig.tap, Duration::from_secs(2)).await.is_empty());
        assert_eq!(
            task_requests(&rig.script.sent(), "tasks/get").len(),
            1,
            "no poll follows the late response"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_last_call_ending_cancels_a_tasks_dialogs_and_the_task() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        let call = rig.tracker.enter(true);
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(input_status(get, &["k"]));
        drain(&mut rig.tap, SHORT).await;
        assert_eq!(rig.elicitor.asked(), 1);
        drop(call);
        drain(&mut rig.tap, SHORT).await;
        settle().await;
        assert_eq!(*rig.elicitor.dropped.lock().unwrap(), 1);
        assert_eq!(task_requests(&rig.script.sent(), "tasks/cancel").len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_transport_drops_the_task_without_cancelling_it() {
        let mut rig = rig(Scripted::slow(Duration::from_secs(3600)));
        let get = start_task(&mut rig, Some(100)).await;
        rig.script.push(input_status(get, &["k"]));
        drain(&mut rig.tap, SHORT).await;
        *rig.script.hung_up.lock().unwrap() = true;
        rig.script.wake.notify_one();
        assert!(rig.tap.receive().await.is_none());
        settle().await;
        assert_eq!(*rig.elicitor.dropped.lock().unwrap(), 1);
        assert!(task_requests(&rig.script.sent(), "tasks/cancel").is_empty());
    }

    #[tokio::test]
    async fn a_task_for_a_prompt_or_a_resource_fails_the_call() {
        for call in [get_prompt(1), read_resource(1)] {
            let mut rig = rig(Scripted::new(vec![]));
            rig.tap.send(call).await.unwrap();
            rig.script.push(created(1, Some(50)));
            let out = drain(&mut rig.tap, SHORT).await;
            assert_eq!(out.len(), 1, "{out:?}");
            assert_eq!(out[0]["id"], json!(1));
            assert!(out[0].get("error").is_some());
            settle().await;
            assert_eq!(task_requests(&rig.script.sent(), "tasks/cancel").len(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_poll_without_an_interval_keeps_the_previous_one() {
        let mut rig = rig(Scripted::new(vec![]));
        let get = start_task(&mut rig, Some(200)).await;
        let mut working = json!({
            "resultType": "complete", "taskId": "t1", "status": "working",
            "createdAt": "2026-01-01T00:00:00Z", "lastUpdatedAt": "2026-01-01T00:00:01Z",
            "ttlMs": null,
        });
        working["pollIntervalMs"] = Value::Null;
        rig.script.push(done(get, working));
        drain(&mut rig.tap, Duration::from_millis(300)).await;
        settle().await;
        assert_eq!(task_requests(&rig.script.sent(), "tasks/get").len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_task_poll_or_update_that_cannot_be_sent_fails_the_call_once() {
        let mut first = rig(Scripted::new(vec![]));
        first.tap.send(call_tool(1)).await.unwrap();
        *first.script.fail_sends.lock().unwrap() = true;
        first.script.push(created(1, Some(100)));
        let out = drain(&mut first.tap, Duration::from_millis(400)).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert!(out[0].get("error").is_some(), "{out:?}");

        let mut rig = rig(Scripted::new(vec![ElicitReply::Decline]));
        let get = start_task(&mut rig, Some(100)).await;
        *rig.script.fail_sends.lock().unwrap() = true;
        rig.script.push(input_status(get, &["k"]));
        let out = drain(&mut rig.tap, Duration::from_millis(400)).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert!(out[0].get("error").is_some(), "{out:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_retry_answered_with_a_task_is_polled_under_the_original_id() {
        let mut rig = rig(Scripted::new(vec![ElicitReply::Decline]));
        rig.tap.send(call_tool(1)).await.unwrap();
        rig.script
            .push(needs_input(json!(1), json!({"a": form_input("x")}), None));
        drain(&mut rig.tap, SHORT).await;
        settle().await;
        let retry = retries(&rig.script.sent())[0]["id"].clone();
        let mut task = json!({
            "resultType": "task", "taskId": "t1", "status": "working",
            "createdAt": "2026-01-01T00:00:00Z", "lastUpdatedAt": "2026-01-01T00:00:00Z",
            "ttlMs": null, "pollIntervalMs": 100,
        });
        task["pollIntervalMs"] = json!(100);
        rig.script.push(done(retry, task));
        assert!(
            drain(&mut rig.tap, Duration::from_millis(150))
                .await
                .is_empty()
        );
        settle().await;
        let gets = task_requests(&rig.script.sent(), "tasks/get");
        assert_eq!(gets.len(), 1, "{gets:?}");
        rig.script.push(task_status(
            gets[0]["id"].clone(),
            "completed",
            json!({"result": {"content": [{"type": "text", "text": "fin"}]}}),
            100,
        ));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(1));
        assert_eq!(out[0]["result"]["content"][0]["text"], json!("fin"));
    }

    #[tokio::test]
    async fn a_task_for_an_unrecorded_id_passes_through() {
        let mut rig = rig(Scripted::new(vec![]));
        rig.script.push(created(99, Some(50)));
        let out = drain(&mut rig.tap, SHORT).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["id"], json!(99));
    }
}
