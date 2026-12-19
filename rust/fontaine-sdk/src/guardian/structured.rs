//! How a typed answer is obtained from a model: through a forced `submit` tool call, or, for a
//! model that has no tool support, through the provider's schema-constrained output. Both give the
//! same type through the same validation and the same retry loop, so a caller only differs in what
//! it asks for.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use rig_agent::agent::{AgentBuilder, AgentHook, HookContext, OutcomeAction, OutcomeEvent};
use rig_agent::completion::{PromptError, StructuredOutputError};
use rig_agent::extractor::ExtractorBuilder;
use rig_core::DynModel;
use rig_core::completion::Usage;
use rig_core::error::ProviderError;
use rig_core::message::Message;
use rig_core::operation::Completion;
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::OnceCell;

use crate::error_chain::chain;
use crate::guardian::prompt_builder::CLOSING_LINE;

/// How long a probe may take before the call goes ahead on the tool path.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// The transport a typed answer travels on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputMode {
    /// A required `submit` tool call. The benchmarked path.
    #[default]
    Tool,
    /// The provider's schema-constrained output, with no tools in the request.
    Schema,
}

impl OutputMode {
    /// The `verdict_transport` name in the audit log.
    pub fn as_str(self) -> &'static str {
        match self {
            OutputMode::Tool => "tool",
            OutputMode::Schema => "schema",
        }
    }
}

/// What asking a model about its output capabilities came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    Mode(OutputMode),
    /// The model cannot generate text at all, e.g. an embedding model.
    Incapable(String),
    /// The question went unanswered. The call goes ahead on the tool path, and the next call
    /// asks again.
    Unreachable,
}

/// Where a guardian or scanner learns which transport its model can use.
pub trait OutputProbe: Send + Sync + std::fmt::Debug {
    fn probe(&self) -> BoxFuture<'_, ProbeOutcome>;
}

/// A probe with a known answer, for a model whose transport does not depend on the daemon.
#[derive(Debug)]
pub struct FixedProbe(pub OutputMode);

impl OutputProbe for FixedProbe {
    fn probe(&self) -> BoxFuture<'_, ProbeOutcome> {
        Box::pin(async move { ProbeOutcome::Mode(self.0) })
    }
}

/// What the first resolution of a model's output mode found worth telling the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModeNotice {
    /// The model has no tool support, so answers travel as schema-constrained output.
    Schema,
    /// The model cannot generate text; why.
    Incapable(String),
}

/// Told about a [`ModeNotice`] once per resolver.
pub type Notifier = Arc<dyn Fn(ModeNotice) + Send + Sync>;

/// Learns once which transport a model can use and remembers it.
#[derive(Default)]
pub(crate) struct ModeResolver {
    probe: Option<Arc<dyn OutputProbe>>,
    /// Holds only an answer that will not change; an unanswered or incapable probe is asked
    /// again on the next call, so a daemon started later works without a restart.
    mode: OnceCell<OutputMode>,
    notifier: Option<Notifier>,
    incapable_told: AtomicBool,
}

impl ModeResolver {
    pub(crate) fn set_probe(&mut self, probe: Arc<dyn OutputProbe>) {
        self.probe = Some(probe);
    }

    pub(crate) fn set_notifier(&mut self, notifier: Notifier) {
        self.notifier = Some(notifier);
    }

    fn notify(&self, notice: ModeNotice) {
        if let Some(notifier) = &self.notifier {
            notifier(notice);
        }
    }

    /// `Err` is why the model cannot be asked at all. A probe that goes unanswered resolves to
    /// the tool path for this call only. Without a probe the answer is the tool path.
    pub(crate) async fn resolve(&self) -> Result<OutputMode, String> {
        let Some(probe) = &self.probe else {
            return Ok(OutputMode::Tool);
        };
        let resolved = self
            .mode
            .get_or_try_init(|| async {
                match tokio::time::timeout(PROBE_TIMEOUT, probe.probe()).await {
                    Ok(ProbeOutcome::Mode(mode)) => {
                        if mode == OutputMode::Schema {
                            self.notify(ModeNotice::Schema);
                        }
                        Ok(mode)
                    }
                    Ok(ProbeOutcome::Incapable(reason)) => Err(Some(reason)),
                    Ok(ProbeOutcome::Unreachable) | Err(_) => Err(None),
                }
            })
            .await;
        match resolved {
            Ok(mode) => Ok(*mode),
            Err(None) => Ok(OutputMode::Tool),
            Err(Some(reason)) => {
                if !self.incapable_told.swap(true, Ordering::Relaxed) {
                    self.notify(ModeNotice::Incapable(reason.clone()));
                }
                Err(reason.clone())
            }
        }
    }
}

/// rig's structured-output errors carry no usage, so every billed response is tallied as it
/// arrives; a fail-closed call, even one abandoned on a timeout, still spent those tokens.
#[derive(Clone, Default)]
pub(crate) struct Tally(Arc<Mutex<Usage>>);

impl Tally {
    pub(crate) fn total(&self) -> Usage {
        *crate::lock::lock(&self.0, "usage tally")
    }
}

impl AgentHook for Tally {
    async fn on_outcome(&self, _ctx: &HookContext, event: OutcomeEvent<'_>) -> OutcomeAction {
        if let Some(response) = event.completion() {
            *crate::lock::lock(&self.0, "usage tally") += response.usage;
        }
        OutcomeAction::Proceed
    }
}

/// The least a retry after a stalled attempt is given, so a short `timeout` is not cut into
/// slices too small to answer.
const ATTEMPT_FLOOR: Duration = Duration::from_secs(5);

/// Why [`run`] gave no answer.
// Boxing would only move rig's large error behind a pointer the callers immediately unwrap.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub(crate) enum RunError {
    /// The budget ran out: the last attempt stalled, or nothing was left to start another with.
    TimedOut,
    Failed(StructuredOutputError),
}

#[derive(Clone)]
pub(crate) struct Options<'a> {
    /// The ceiling on the whole call, retries included. Each attempt gets a slice of what is
    /// left, so one that never answers is dropped and retried instead of using it all.
    pub budget: Duration,
    /// Attempts after the first, so a call is made at most `1 + retries` times.
    pub retries: usize,
    pub max_tokens: u64,
    pub additional_params: Option<&'a serde_json::Value>,
    /// Raised when a refusal blames `additional_params`, so this attempt and every later one
    /// leave them out. The caller owns the flag, so it outlives the call.
    pub params_refused: Option<&'a AtomicBool>,
    /// Turns an answer that did not deserialize into a note for the retry saying why. It must
    /// not repeat the answer: that is model-authored text. `None` retries with the message
    /// unchanged.
    pub rejection: Option<fn(&str) -> String>,
}

fn retry_message(original: &str, note: &str) -> String {
    let section = format!(
        "## Your previous answer was rejected\n\n{note} Answer again, following the answer format.\n\n"
    );
    match original.rfind(CLOSING_LINE) {
        Some(at) => format!("{}{section}{}", &original[..at], &original[at..]),
        None => format!("{original}\n\n{section}"),
    }
}

/// Asks `model` for one `T`. In `Schema` mode `preamble` must already say what the answer looks
/// like, because no tool description does. What the call spent is added to `spent` as it goes,
/// so it is known even when the result never arrives.
///
/// The retry loop is here, not in rig, because rig resends the same prompt and drops the error:
/// the model never learns why its answer was rejected. Each retry carries only the latest
/// attempt's note, and only a rejected answer earns one; a stalled attempt retries with the
/// message it carried, keeping the earlier rejection note. The error of the last attempt is what
/// comes back, or [`RunError::TimedOut`] when the budget ended the call.
// rig's error type is large, and the callers match on it as it comes.
#[allow(clippy::result_large_err)]
pub(crate) async fn run<T>(
    model: &DynModel<Completion>,
    mode: OutputMode,
    preamble: &str,
    user_message: String,
    options: Options<'_>,
    spent: &Tally,
) -> Result<T, RunError>
where
    T: JsonSchema + DeserializeOwned + Serialize + Send + Sync + 'static,
{
    let started = tokio::time::Instant::now();
    let mut message = user_message.clone();
    let mut attempt = 0;
    loop {
        let remaining = options.budget.saturating_sub(started.elapsed());
        let attempts_left = 1 + options.retries - attempt;
        let Some(slice) = attempt_slice(remaining, attempts_left) else {
            return Err(RunError::TimedOut);
        };
        // Read here, not once before the loop: a refusal raises the flag between attempts.
        let attempt_options = Options {
            additional_params: match options.params_refused {
                Some(refused) if refused.load(Ordering::Relaxed) => None,
                _ => options.additional_params,
            },
            ..options.clone()
        };
        let attempted = tokio::time::timeout(
            slice,
            attempt_once::<T>(model, mode, preamble, &message, &attempt_options, spent),
        )
        .await;
        let error = match attempted {
            Ok(Ok(output)) => return Ok(output),
            Ok(Err(error)) => error,
            Err(_) => {
                if attempt >= options.retries {
                    return Err(RunError::TimedOut);
                }
                attempt += 1;
                tracing::warn!(
                    attempt,
                    slice_secs = slice.as_secs_f64(),
                    "the structured answer stalled; retrying"
                );
                continue;
            }
        };
        if let (Some(refused), Some(params)) = (options.params_refused, options.additional_params)
            && !refused.load(Ordering::Relaxed)
            && refuses_params(&error, params)
        {
            refused.store(true, Ordering::Relaxed);
            tracing::warn!(
                error = %error,
                "the provider refused the request's additional parameters; retrying without them"
            );
        }
        if attempt >= options.retries {
            return Err(RunError::Failed(error));
        }
        attempt += 1;
        tracing::warn!(attempt, error = %error, "the structured answer failed; retrying");
        message = match (&error, options.rejection) {
            (error, Some(note)) => match rejected_answer(error) {
                Some(output) => retry_message(&user_message, &note(output)),
                None => user_message.clone(),
            },
            _ => user_message.clone(),
        };
    }
}

#[allow(clippy::result_large_err)]
async fn attempt_once<T>(
    model: &DynModel<Completion>,
    mode: OutputMode,
    preamble: &str,
    user_message: &str,
    options: &Options<'_>,
    spent: &Tally,
) -> Result<T, StructuredOutputError>
where
    T: JsonSchema + DeserializeOwned + Serialize + Send + Sync + 'static,
{
    let message = Message::user(user_message);
    match mode {
        OutputMode::Tool => {
            let mut builder = ExtractorBuilder::<T>::new(model.clone())
                .add_hook(spent.clone())
                .append_preamble(preamble)
                .max_tokens(options.max_tokens)
                .retries(0);
            if let Some(params) = options.additional_params {
                builder = builder.additional_params(params.clone());
            }
            builder
                .build()
                .extract(message)
                .await
                .map(|response| response.output)
        }
        OutputMode::Schema => {
            let mut builder = AgentBuilder::new(model.clone())
                .add_hook(spent.clone())
                .preamble(preamble)
                .max_tokens(options.max_tokens);
            if let Some(params) = options.additional_params {
                builder = builder.additional_params(params.clone());
            }
            builder
                .build()
                .prompt_typed::<T>(message)
                .max_turns(1)
                .retries(0)
                .await
                .map(|response| response.output)
        }
    }
}

/// How long the next attempt may take, or `None` when nothing is left. It keeps the remainder
/// minus a floor for each later attempt, so a model that is merely slow still answers on the
/// first; the last attempt gets everything that is left.
fn attempt_slice(remaining: Duration, attempts_left: usize) -> Option<Duration> {
    if remaining.is_zero() {
        return None;
    }
    let later = u32::try_from(attempts_left.saturating_sub(1)).unwrap_or(u32::MAX);
    let slice = remaining
        .saturating_sub(ATTEMPT_FLOOR.saturating_mul(later))
        .max(ATTEMPT_FLOOR);
    Some(slice.min(remaining))
}

/// Whether the model daemon answered a failed call: a refusal surfaces its status and body,
/// a transport failure keeps the generic wording, an unusable reply is named as such.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ModelReachability {
    /// No provider reply was obtained, or the failure is not a provider error at all.
    Unreachable,
    /// The daemon answered and refused.
    Refused { status: Option<u16>, body: String },
    /// The daemon answered, but its reply carried no usable answer (rig's decoded reply that
    /// does not answer the request, or mismatched embedding dimensions).
    Unusable,
}

impl ModelReachability {
    /// The phrase that names what happened, placed after "the guardian model".
    pub(crate) fn phrase(&self) -> &'static str {
        match self {
            ModelReachability::Unreachable => "could not be reached",
            ModelReachability::Refused { .. } => "refused the request",
            ModelReachability::Unusable => "returned a response that could not be used",
        }
    }

    /// What follows the phrase: the preserved status and body when there are any, otherwise
    /// the error's own message.
    pub(crate) fn detail(&self, error: &PromptError) -> String {
        match self {
            ModelReachability::Unreachable => chain(error),
            ModelReachability::Refused { status, body } => match (status, body.is_empty()) {
                (Some(status), false) => format!("HTTP {status}: {body}"),
                (Some(status), true) => format!("HTTP {status}"),
                (None, false) => body.clone(),
                (None, true) => chain(error),
            },
            ModelReachability::Unusable => chain(error),
        }
    }
}

/// Sorts a failed call by whether the model daemon answered, so the denial can say "could not
/// be reached" only for transport failures. Every current `ProviderError` variant is classified
/// explicitly; the enum is `#[non_exhaustive]`, so a future variant falls back to
/// `Unreachable`: a refusal is claimed only when a provider reply is certain.
pub(crate) fn classify_prompt_error(error: &PromptError) -> ModelReachability {
    match error {
        PromptError::Provider(provider) => match provider {
            ProviderError::ProviderResponse(response)
            | ProviderError::InvalidAuthentication(response) => ModelReachability::Refused {
                status: response.status.map(|status| status.as_u16()),
                body: response.body.clone(),
            },
            ProviderError::CacheExpired { response, .. } => ModelReachability::Refused {
                status: response.status.map(|status| status.as_u16()),
                body: response.body.clone(),
            },
            // rig's `Response` is a decoded reply that does not answer the request (no
            // choices, no valid message) — a valid but unusable response, not a refusal.
            ProviderError::Response(_) | ProviderError::MismatchedDimensions { .. } => {
                ModelReachability::Unusable
            }
            ProviderError::Http(_)
            | ProviderError::Json(_)
            | ProviderError::Url(_)
            | ProviderError::Request(_)
            | ProviderError::Provider(_)
            | ProviderError::UnsupportedOption(_)
            | ProviderError::Truncated
            | ProviderError::Stalled(_) => ModelReachability::Unreachable,
            _ => ModelReachability::Unreachable,
        },
        // A relayed failure reports as its inner report; it is reached when the report carries
        // an HTTP status or a preserved provider response.
        PromptError::Report(report) => {
            if report.http_status.is_none() && report.provider_response.is_none() {
                return ModelReachability::Unreachable;
            }
            let (status, body) = match &report.provider_response {
                Some(response) => (
                    report
                        .http_status
                        .or_else(|| response.status.map(|status| status.as_u16())),
                    response.body.clone(),
                ),
                None => (report.http_status, String::new()),
            };
            ModelReachability::Refused { status, body }
        }
        PromptError::Memory { .. }
        | PromptError::MaxTurns { .. }
        | PromptError::Cancelled { .. }
        | PromptError::UnknownToolCall { .. } => ModelReachability::Unreachable,
        _ => ModelReachability::Unreachable,
    }
}

/// Whether a failed run is the provider refusing a request because the model has no tool
/// support. Read from the typed response (status and body), not from rendered error text.
pub(crate) fn lacks_tool_support(error: &PromptError) -> bool {
    const REFUSAL: &str = "does not support tools";
    match error {
        PromptError::Provider(ProviderError::ProviderResponse(response)) => {
            response.status.is_some_and(|s| s.as_u16() == 400) && response.body.contains(REFUSAL)
        }
        PromptError::Report(report) => {
            report.http_status == Some(400)
                && report
                    .provider_response
                    .as_ref()
                    .is_some_and(|response| response.body.contains(REFUSAL))
        }
        _ => false,
    }
}

/// The model's answer when it was refused for not matching the schema or the type: an answer
/// that arrived and cannot be used, as opposed to a call that failed.
pub(crate) fn rejected_answer(error: &StructuredOutputError) -> Option<&str> {
    match error {
        StructuredOutputError::Deserialization { output, .. }
        | StructuredOutputError::Prompt(PromptError::OutputSchemaMismatch { output, .. }) => {
            Some(output)
        }
        _ => None,
    }
}

/// Whether a failed run is the provider refusing a request because of one of `params`' top-level
/// keys: a 400 or 422 whose body names one, compared case-insensitively. Read from the typed
/// response, like [`lacks_tool_support`]. A body that merely mentions the name makes this a false
/// positive, and that costs one attempt without the parameters, not a wrong decision.
pub(crate) fn refuses_params(error: &StructuredOutputError, params: &serde_json::Value) -> bool {
    let StructuredOutputError::Prompt(error) = error else {
        return false;
    };
    let (status, body) = match error {
        PromptError::Provider(ProviderError::ProviderResponse(response)) => {
            (response.status.map(|s| s.as_u16()), response.body.as_str())
        }
        PromptError::Report(report) => match &report.provider_response {
            Some(response) => (report.http_status, response.body.as_str()),
            None => return false,
        },
        _ => return false,
    };
    if !matches!(status, Some(400 | 422)) {
        return false;
    }
    let body = body.to_lowercase();
    params
        .as_object()
        .is_some_and(|keys| keys.keys().any(|key| body.contains(&key.to_lowercase())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn the_first_attempt_keeps_the_budget_minus_a_floor_per_retry() {
        assert_eq!(attempt_slice(secs(30), 3), Some(secs(20)));
        assert_eq!(attempt_slice(secs(10), 2), Some(secs(5)));
        assert_eq!(attempt_slice(secs(5), 1), Some(secs(5)));
    }

    #[test]
    fn a_slow_but_working_answer_fits_the_first_attempt() {
        assert!(attempt_slice(secs(30), 3).is_some_and(|slice| slice >= secs(18)));
    }

    #[test]
    fn a_short_budget_still_gives_the_floor() {
        assert_eq!(attempt_slice(secs(12), 3), Some(secs(5)));
    }

    #[test]
    fn the_floor_is_clamped_to_what_is_left() {
        assert_eq!(attempt_slice(secs(3), 3), Some(secs(3)));
        assert_eq!(
            attempt_slice(Duration::from_millis(300), 3),
            Some(Duration::from_millis(300))
        );
    }

    #[test]
    fn the_last_attempt_gets_the_remainder() {
        assert_eq!(attempt_slice(secs(17), 1), Some(secs(17)));
    }

    #[test]
    fn nothing_left_is_none() {
        assert_eq!(attempt_slice(Duration::ZERO, 3), None);
        assert_eq!(attempt_slice(Duration::ZERO, 1), None);
    }

    fn refused(status: u16, body: &str) -> StructuredOutputError {
        StructuredOutputError::Prompt(PromptError::Provider(ProviderError::ProviderResponse(
            rig_core::ProviderResponseError::new(
                http::StatusCode::from_u16(status).expect("a valid status"),
                body,
            ),
        )))
    }

    fn thinking() -> serde_json::Value {
        serde_json::json!({"thinking": {"type": "disabled"}})
    }

    #[test]
    fn openrouter_refusing_to_turn_reasoning_off_is_a_refusal_of_it() {
        let body = r#"{"error":{"message":"Reasoning is mandatory for this endpoint and cannot be disabled.","code":400}}"#;
        let params = serde_json::json!({"reasoning": {"enabled": false}});
        assert!(refuses_params(&refused(400, body), &params));
    }

    #[test]
    fn a_400_naming_the_parameter_is_a_refusal_of_it() {
        let body = r#"{"message":"Unrecognized request argument supplied: Thinking"}"#;
        assert!(refuses_params(&refused(400, body), &thinking()));
        assert!(refuses_params(&refused(422, body), &thinking()));
    }

    #[test]
    fn a_server_error_is_not_a_refusal_of_the_parameters() {
        assert!(!refuses_params(
            &refused(500, r#"{"message":"thinking failed"}"#),
            &thinking()
        ));
    }

    #[test]
    fn a_400_naming_nothing_the_request_carried_is_not_one() {
        assert!(!refuses_params(
            &refused(400, r#"{"message":"max_tokens is too large"}"#),
            &thinking()
        ));
    }

    #[test]
    fn a_relayed_report_with_a_400_and_a_body_is_read_the_same() {
        let response = rig_core::ProviderResponseError::new(
            http::StatusCode::BAD_REQUEST,
            r#"{"message":"unknown field thinking"}"#,
        );
        let report = rig_core::error::ErrorReport::from(&ProviderError::ProviderResponse(response));
        let error = StructuredOutputError::Prompt(PromptError::Report(report));
        assert!(refuses_params(&error, &thinking()));
    }

    #[test]
    fn an_unreachable_detail_includes_the_error_source() {
        let cause = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        let cause_text = cause.to_string();
        let error = PromptError::Provider(ProviderError::Json(std::sync::Arc::new(cause)));
        let reachability = classify_prompt_error(&error);
        assert_eq!(reachability, ModelReachability::Unreachable);
        assert!(reachability.detail(&error).contains(&cause_text));
    }
}
