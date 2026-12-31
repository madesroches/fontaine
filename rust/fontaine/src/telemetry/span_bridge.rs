//! Backend-neutral metric derivation for the export backends. One layer watches the allowlisted
//! spans and Fontaine's events and derives the token and cost metrics, the decision and guardian
//! metrics and the `api_request` event from them. The spans themselves are exported by each
//! backend's own layer (micromegas's capture layer, `tracing-opentelemetry` for OTLP).

use std::time::Instant;

use fontaine_sdk::core::providers::billed_price;
use rig_core::completion::Usage;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Metadata, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::registry::LookupSpan;

pub const TARGET: &str = "fontaine::telemetry";

/// The targets whose spans are exported. Nothing else rig or a dependency logs is.
pub const SPAN_TARGETS: [&str; 4] = [
    TARGET,
    "rig::completions",
    "rig::agent_chat",
    "rig_agent::agent::telemetry",
];

pub fn is_exported_span(meta: &Metadata<'_>) -> bool {
    meta.is_span() && SPAN_TARGETS.contains(&meta.target())
}

/// Events are exported from Fontaine's own target only: rig's event targets carry request and
/// response bodies at trace level.
pub fn is_exported_event(meta: &Metadata<'_>) -> bool {
    meta.is_event() && meta.target() == TARGET
}

/// The allowlisted spans plus Fontaine's events: what the bridge observes (the decision event is
/// counted from the event, not from a span) and what the micromegas capture layer exports.
pub fn is_bridged(meta: &Metadata<'_>) -> bool {
    is_exported_span(meta) || is_exported_event(meta)
}

pub enum MetricValue {
    Int(u64),
    Float(f64),
}

pub struct Metric {
    pub name: &'static str,
    pub unit: &'static str,
    pub value: MetricValue,
    pub attrs: Vec<(&'static str, String)>,
}

/// What a backend does with the bridge's metrics.
pub trait Export: Send + Sync + 'static {
    fn metric(&self, metric: Metric);
}

struct BridgeSpan {
    started: Instant,
    fields: Vec<(String, String)>,
}

struct Collect<'a>(&'a mut Vec<(String, String)>);

impl Collect<'_> {
    fn set(&mut self, field: &Field, value: String) {
        match self.0.iter_mut().find(|(name, _)| name == field.name()) {
            Some(slot) => slot.1 = value,
            None => self.0.push((field.name().to_string(), value)),
        }
    }
}

impl Visit for Collect<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.set(field, value.to_string());
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.set(field, value.to_string());
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.set(field, value.to_string());
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.set(field, value.to_string());
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.set(field, value.to_string());
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.set(field, format!("{value:?}"));
    }
}

fn lookup<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

fn count(fields: &[(String, String)], name: &str) -> Option<u64> {
    lookup(fields, name)?.parse().ok()
}

pub struct SpanBridge<E> {
    export: E,
}

impl<E: Export> SpanBridge<E> {
    pub fn new(export: E) -> Self {
        SpanBridge { export }
    }

    fn derive(
        &self,
        name: &str,
        fields: &[(String, String)],
        elapsed: std::time::Duration,
        query_source: &'static str,
        billing: Billing,
    ) {
        match name {
            "chat" | "generate_content" => self.completion(fields, elapsed, query_source, billing),
            "fontaine.session" => self.export.metric(Metric {
                name: "fontaine.session.count",
                unit: "{session}",
                value: MetricValue::Int(1),
                attrs: vec![
                    (
                        "start_type",
                        lookup(fields, "start_type").unwrap_or("fresh").to_string(),
                    ),
                    (
                        "headless",
                        lookup(fields, "headless").unwrap_or("false").to_string(),
                    ),
                ],
            }),
            "fontaine.interaction" => {
                let prompt_id = lookup(fields, "prompt.id").unwrap_or_default();
                let length = count(fields, "prompt.length").unwrap_or(0);
                tracing::info!(target: TARGET, prompt_id = prompt_id, prompt_length = length, "user_prompt");
            }
            _ => {}
        }
    }

    fn completion(
        &self,
        fields: &[(String, String)],
        elapsed: std::time::Duration,
        query_source: &'static str,
        billing: Billing,
    ) {
        let input = count(fields, "gen_ai.usage.input_tokens");
        let output = count(fields, "gen_ai.usage.output_tokens");
        if input.is_none() && output.is_none() {
            return;
        }
        let provider = lookup(fields, "gen_ai.provider.name").unwrap_or("unknown");
        let model = lookup(fields, "gen_ai.request.model")
            .or_else(|| lookup(fields, "gen_ai.response.model"))
            .unwrap_or("unknown");
        let cache_read = count(fields, "gen_ai.usage.cache_read.input_tokens");
        let cache_write = count(fields, "gen_ai.usage.cache_creation.input_tokens");
        let reasoning = count(fields, "gen_ai.usage.reasoning_tokens");

        let usage = Usage::new()
            .input_tokens(input)
            .output_tokens(output)
            .cached_input_tokens(cache_read)
            .cache_creation_input_tokens(cache_write);
        // The catalog may price a model that the account bills outside per-token prices, as a
        // gateway serving an Anthropic-wire model does.
        let cost = if billing.priced {
            cost_usd(provider, model, &usage)
        } else {
            None
        };
        // The figure describes a list price rather than a bill; `estimated` keeps its other
        // meaning, the guessed spend of a guardian request a screen dropped.
        let basis = billing.list_price().then_some(LIST_PRICE);

        for (kind, tokens) in [
            ("input", input),
            ("output", output),
            ("cacheRead", cache_read),
            ("cacheCreation", cache_write),
            ("reasoning", reasoning),
        ] {
            if let Some(tokens) = tokens {
                self.export.metric(Metric {
                    name: "fontaine.token.usage",
                    unit: "{token}",
                    value: MetricValue::Int(tokens),
                    attrs: vec![
                        ("type", kind.to_string()),
                        ("model", model.to_string()),
                        ("query_source", query_source.to_string()),
                    ],
                });
            }
        }
        if let Some(cost) = cost {
            let mut attrs = vec![
                ("model", model.to_string()),
                ("query_source", query_source.to_string()),
            ];
            if let Some(basis) = basis {
                attrs.push(("cost.basis", basis.to_string()));
            }
            self.export.metric(Metric {
                name: "fontaine.cost.usage",
                unit: "USD",
                value: MetricValue::Float(cost),
                attrs,
            });
        }
        tracing::info!(
            target: TARGET,
            model = model,
            provider = provider,
            input_tokens = input,
            output_tokens = output,
            cost_usd = cost,
            cost.basis = basis,
            duration_ms = elapsed.as_millis() as u64,
            query_source = query_source,
            "api_request"
        );
    }
}

impl<E: Export> SpanBridge<E> {
    /// What a screen that settled the call cost by cutting the guardian short: an estimate
    /// from the prompt's size, marked apart from the usage the provider reported.
    fn dropped_guardian_spend(&self, fields: &[(String, String)]) {
        let Some(tokens) = count(fields, "guardian.dropped_input_tokens") else {
            return;
        };
        let model = lookup(fields, "guardian.dropped_model").unwrap_or("unknown");
        let attrs = || {
            vec![
                ("model", model.to_string()),
                ("query_source", "guardian".to_string()),
                ("estimated", "true".to_string()),
            ]
        };
        let mut token_attrs = attrs();
        token_attrs.insert(0, ("type", "input".to_string()));
        self.export.metric(Metric {
            name: "fontaine.token.usage",
            unit: "{token}",
            value: MetricValue::Int(tokens),
            attrs: token_attrs,
        });
        if lookup(fields, "guardian.dropped_priced") == Some("true")
            && let Some(provider) = lookup(fields, "guardian.dropped_provider")
            && let Some(cost) = cost_usd(
                provider,
                model,
                &Usage::new().input_tokens(tokens).output_tokens(0u64),
            )
        {
            self.export.metric(Metric {
                name: "fontaine.cost.usage",
                unit: "USD",
                value: MetricValue::Float(cost),
                attrs: attrs(),
            });
        }
    }
}

/// The `cost.basis` of a figure that is a list price rather than a bill.
const LIST_PRICE: &str = "list-price";

/// The catalog price of `usage` for `provider`'s `model` at the tier the provider charges now, or
/// `None` when no entry lists one.
pub fn cost_usd(provider: &str, model: &str, usage: &Usage) -> Option<f64> {
    billed_price(provider, model, std::time::SystemTime::now())?
        .cost(usage)
        .map(|cost| cost.total)
}

/// What the nearest span naming a billing said about a call's cost.
#[derive(Clone, Copy, Debug)]
struct Billing {
    /// Whether the cost is counted at all.
    priced: bool,
    /// Whether the figure is a list-price estimate.
    estimated: bool,
}

impl Billing {
    /// A call outside any span that says: counted, at whatever the catalog knows.
    fn unstated() -> Billing {
        Billing {
            priced: true,
            estimated: false,
        }
    }

    fn list_price(self) -> bool {
        self.priced && self.estimated
    }
}

impl<E: Export> SpanBridge<E> {
    fn tool_decision(&self, fields: &[(String, String)]) {
        // The guardian's part of the decision: how long it took, and why it failed closed.
        if let Some(latency) = count(fields, "guardian.latency_ms") {
            let attrs = ["guardian.model", "guardian.profile", "guardian.cache_hit"]
                .into_iter()
                .zip(["model", "profile", "cache_hit"])
                .filter_map(|(field, name)| Some((name, lookup(fields, field)?.to_string())))
                .collect();
            self.export.metric(Metric {
                name: "fontaine.guardian.latency",
                unit: "ms",
                value: MetricValue::Int(latency),
                attrs,
            });
        }
        if let Some(outcome) = lookup(fields, "screen.outcome") {
            self.export.metric(Metric {
                name: "fontaine.screen.count",
                unit: "{call}",
                value: MetricValue::Int(1),
                attrs: vec![("outcome", outcome.to_string())],
            });
        }
        self.dropped_guardian_spend(fields);
        if let Some(reason) = lookup(fields, "fail_closed_reason") {
            self.export.metric(Metric {
                name: "fontaine.guardian.fail_closed.count",
                unit: "{denial}",
                value: MetricValue::Int(1),
                attrs: vec![("reason", reason.to_string())],
            });
        }
        if let (Some(tier), Some(decision)) = (lookup(fields, "tier"), lookup(fields, "decision")) {
            self.export.metric(Metric {
                name: "fontaine.tool_decision.count",
                unit: "{decision}",
                value: MetricValue::Int(1),
                attrs: vec![
                    ("tier", tier.to_string()),
                    ("decision", decision.to_string()),
                ],
            });
        }
    }

    /// The 5-minute and 1-hour parts of a reply's cache writes, which rig's span does not carry.
    /// They are a subset of the `cacheCreation` total.
    fn cache_write_split(&self, fields: &[(String, String)]) {
        let model = lookup(fields, "model").unwrap_or("unknown");
        let query_source = lookup(fields, "query_source").unwrap_or("main");
        for (kind, field) in [
            ("cacheWrite5m", "cache_write_5m"),
            ("cacheWrite1h", "cache_write_1h"),
        ] {
            if let Some(tokens) = count(fields, field) {
                self.export.metric(Metric {
                    name: "fontaine.token.usage",
                    unit: "{token}",
                    value: MetricValue::Int(tokens),
                    attrs: vec![
                        ("type", kind.to_string()),
                        ("model", model.to_string()),
                        ("query_source", query_source.to_string()),
                    ],
                });
            }
        }
    }
}

impl<S, E> Layer<S> for SpanBridge<E>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    E: Export,
{
    // Counted from the decision event, which every audit record emits, so the human's answer
    // counts like any other tier's.
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        if event.metadata().target() != TARGET {
            return;
        }
        let mut fields = Vec::new();
        event.record(&mut Collect(&mut fields));
        match lookup(&fields, "message") {
            Some("tool_decision") => self.tool_decision(&fields),
            Some("cache_write_split") => self.cache_write_split(&fields),
            _ => {}
        }
    }

    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let mut fields = Vec::new();
        attrs.record(&mut Collect(&mut fields));
        span.extensions_mut().insert(BridgeSpan {
            started: Instant::now(),
            fields,
        });
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        if let Some(bridge) = span.extensions_mut().get_mut::<BridgeSpan>() {
            values.record(&mut Collect(&mut bridge.fields));
        }
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let Some(bridge) = span.extensions_mut().remove::<BridgeSpan>() else {
            return;
        };
        // A model call made while a guardian adjudication is open is the guardian's own, one
        // under a scan is the scanner's, one under a goal evaluation is the goal's, and one
        // under a subagent's span is that subagent's.
        let query_source = if span
            .scope()
            .skip(1)
            .any(|p| p.name() == "fontaine.guardian")
        {
            "guardian"
        } else if span.scope().skip(1).any(|p| p.name() == "fontaine.scanner") {
            "scanner"
        } else if span
            .scope()
            .skip(1)
            .any(|p| p.name() == "fontaine.goal_evaluation")
        {
            "goal"
        } else if span
            .scope()
            .skip(1)
            .any(|p| p.name() == "fontaine.subagent")
        {
            "subagent"
        } else {
            "main"
        };
        // The nearest span that says what its model bills by decides, and an estimate is read
        // from that same span only: a catalog-billed call under an estimate-priced one is no
        // estimate itself.
        let billing = span
            .scope()
            .skip(1)
            .find_map(|ancestor| {
                let extensions = ancestor.extensions();
                let fields = &extensions.get::<BridgeSpan>()?.fields;
                Some(Billing {
                    priced: lookup(fields, "model.priced").map(|v| v != "false")?,
                    estimated: lookup(fields, "model.estimated") == Some("true"),
                })
            })
            .unwrap_or_else(Billing::unstated);
        self.derive(
            span.name(),
            &bridge.fields,
            bridge.started.elapsed(),
            query_source,
            billing,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rig_core::test_utils::TraceCapture;
    use tracing::field::Empty;
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    type Recorded = (String, f64, Vec<(String, String)>);

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<Recorded>>>);

    impl Export for Recorder {
        fn metric(&self, metric: Metric) {
            let value = match metric.value {
                MetricValue::Int(v) => v as f64,
                MetricValue::Float(v) => v,
            };
            let attrs = metric
                .attrs
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect();
            self.0
                .lock()
                .unwrap()
                .push((metric.name.to_string(), value, attrs));
        }
    }

    fn harness() -> (Recorder, TraceCapture, impl Subscriber + Send + Sync) {
        let recorder = Recorder::default();
        let capture = TraceCapture::default();
        let subscriber = tracing_subscriber::registry()
            .with(SpanBridge::new(recorder.clone()))
            .with(capture.clone());
        (recorder, capture, subscriber)
    }

    fn completion(provider: &str, model: &str) {
        let span = tracing::info_span!(
            target: "rig::completions",
            "chat",
            gen_ai.provider.name = provider,
            gen_ai.request.model = model,
            gen_ai.usage.input_tokens = Empty,
            gen_ai.usage.output_tokens = Empty,
        );
        span.record("gen_ai.usage.input_tokens", 1000u64);
        span.record("gen_ai.usage.output_tokens", 500u64);
    }

    fn metric<'a>(all: &'a [Recorded], name: &str, kind: Option<&str>) -> Option<&'a Recorded> {
        all.iter().find(|(n, _, attrs)| {
            n == name && kind.is_none_or(|k| attrs.iter().any(|(a, v)| a == "type" && v == k))
        })
    }

    #[test]
    fn a_deepseek_cost_is_the_off_peak_figure_or_twice_it() {
        use fontaine_sdk::core::providers::listed_price;

        let usage = Usage::new()
            .input_tokens(1000u64)
            .output_tokens(500u64)
            .cached_input_tokens(200u64);
        let listed_total = |provider: &str, model: &str| {
            listed_price(provider, model)
                .expect("the catalog prices it")
                .cost(&usage)
                .expect("the usage is priced")
                .total
        };
        let off_peak = listed_total("deepseek", "deepseek-flash");
        let actual = cost_usd("deepseek", "deepseek-flash", &usage).expect("deepseek is priced");
        assert!(
            actual == off_peak || (actual / off_peak - 2.0).abs() < 1e-12,
            "{actual} is neither {off_peak} nor twice it"
        );
        assert_eq!(
            cost_usd("openai", "gpt-4o-mini", &usage).expect("openai is priced"),
            listed_total("openai", "gpt-4o-mini")
        );
    }

    #[test]
    fn a_priced_completion_yields_token_and_cost_metrics_and_an_api_request_event() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || completion("openai", "gpt-4o-mini"));
        let metrics = recorder.0.lock().unwrap();
        assert_eq!(
            metric(&metrics, "fontaine.token.usage", Some("input"))
                .unwrap()
                .1,
            1000.0
        );
        assert_eq!(
            metric(&metrics, "fontaine.token.usage", Some("output"))
                .unwrap()
                .1,
            500.0
        );
        let cost = metric(&metrics, "fontaine.cost.usage", None).unwrap();
        assert!((cost.1 - 0.00045).abs() < 1e-9, "{}", cost.1);
        assert!(
            cost.2
                .contains(&("model".to_string(), "gpt-4o-mini".to_string()))
        );

        let events = capture.events();
        let event = events
            .iter()
            .find(|e| e.message() == "api_request")
            .unwrap();
        assert_eq!(event.target, TARGET);
        assert_eq!(event.fields["model"], "gpt-4o-mini");
        assert_eq!(event.fields["input_tokens"], 1000);
        assert_eq!(event.fields["output_tokens"], 500);
        assert!(event.fields.contains_key("cost_usd"));
        assert_eq!(event.fields["query_source"], "main");
    }

    #[test]
    fn a_cache_write_split_event_yields_a_metric_per_lifetime() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                target: TARGET,
                model = "claude-haiku-4-5",
                query_source = "subagent",
                cache_write_5m = 200u64,
                cache_write_1h = 3000u64,
                "cache_write_split"
            );
        });
        let metrics = recorder.0.lock().unwrap();
        let five = metric(&metrics, "fontaine.token.usage", Some("cacheWrite5m")).unwrap();
        let hour = metric(&metrics, "fontaine.token.usage", Some("cacheWrite1h")).unwrap();
        assert_eq!((five.1, hour.1), (200.0, 3000.0));
        for m in [five, hour] {
            assert!(
                m.2.contains(&("query_source".to_string(), "subagent".to_string()))
                    && m.2
                        .contains(&("model".to_string(), "claude-haiku-4-5".to_string())),
                "{:?}",
                m.2
            );
        }
        assert!(metric(&metrics, "fontaine.token.usage", Some("cacheCreation")).is_none());
    }

    #[test]
    fn an_unpriced_completion_has_tokens_but_no_cost() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            completion("openai-compatible", "scripted")
        });
        let metrics = recorder.0.lock().unwrap();
        assert!(metric(&metrics, "fontaine.token.usage", Some("input")).is_some());
        assert!(metric(&metrics, "fontaine.cost.usage", None).is_none());
        let events = capture.events();
        let event = events
            .iter()
            .find(|e| e.message() == "api_request")
            .unwrap();
        assert!(!event.fields.contains_key("cost_usd"));
    }

    #[test]
    fn a_completion_under_an_unpriced_model_carries_no_cost_even_when_the_catalog_prices_it() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let turn =
                tracing::info_span!(target: TARGET, "fontaine.interaction", model.priced = false);
            let _entered = turn.enter();
            completion("anthropic", "claude-haiku-4-5");
        });
        let metrics = recorder.0.lock().unwrap();
        assert!(metric(&metrics, "fontaine.token.usage", Some("input")).is_some());
        assert!(metric(&metrics, "fontaine.cost.usage", None).is_none());
        let events = capture.events();
        let event = events
            .iter()
            .find(|e| e.message() == "api_request")
            .unwrap();
        assert!(!event.fields.contains_key("cost_usd"));
    }

    #[test]
    fn a_dbx_completion_is_priced_from_the_served_vendors_list_price() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let turn = tracing::info_span!(
                target: TARGET,
                "fontaine.interaction",
                model.priced = true,
                model.estimated = true,
            );
            let _entered = turn.enter();
            completion("databricks", "system.ai.claude-haiku-5-5");
        });
        let metrics = recorder.0.lock().unwrap();
        let cost =
            metric(&metrics, "fontaine.cost.usage", None).expect("a listed model has a price");
        assert!((cost.1 - 0.00035).abs() < 1e-9, "{}", cost.1);
        assert!(has(&cost.2, "cost.basis", LIST_PRICE));
        let events = capture.events();
        let event = events
            .iter()
            .find(|e| e.message() == "api_request")
            .expect("the event");
        assert_eq!(event.fields["cost.basis"], LIST_PRICE);
    }

    #[test]
    fn a_gateway_gemini_completion_is_priced_from_the_served_models_entry() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let turn = tracing::info_span!(
                target: TARGET,
                "fontaine.interaction",
                model.priced = true,
                model.estimated = true,
            );
            let _entered = turn.enter();
            // rig's Gemini wire names the model `gcp.gemini`, so only the gateway id prices it.
            completion("gcp.gemini", "system.ai.gemini-3-5-flash");
        });
        let metrics = recorder.0.lock().unwrap();
        let cost =
            metric(&metrics, "fontaine.cost.usage", None).expect("a listed model has a price");
        assert!(has(&cost.2, "cost.basis", LIST_PRICE));
        let events = capture.events();
        let event = events
            .iter()
            .find(|e| e.message() == "api_request")
            .expect("the event");
        assert_eq!(event.fields["cost.basis"], LIST_PRICE);
    }

    #[test]
    fn the_older_databricks_prefix_is_priced_too() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            completion("databricks", "databricks-claude-haiku-5-5");
        });
        let metrics = recorder.0.lock().unwrap();
        let cost =
            metric(&metrics, "fontaine.cost.usage", None).expect("a listed model has a price");
        assert!((cost.1 - 0.00035).abs() < 1e-9, "{}", cost.1);
        assert!(!has(&cost.2, "cost.basis", LIST_PRICE));
    }

    #[test]
    fn an_unlisted_or_shape_derived_gateway_model_has_no_cost() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            for model in ["system.ai.glm-5-3", "system.ai.gemini-3-pro"] {
                completion("databricks", model);
            }
        });
        let metrics = recorder.0.lock().unwrap();
        assert!(metric(&metrics, "fontaine.cost.usage", None).is_none());
        let events = capture.events();
        for event in events.iter().filter(|e| e.message() == "api_request") {
            assert!(!event.fields.contains_key("cost_usd"), "{event:?}");
            assert!(!event.fields.contains_key("cost.basis"), "{event:?}");
        }
    }

    #[test]
    fn a_catalog_billed_call_under_an_estimate_span_is_no_estimate() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let turn = tracing::info_span!(
                target: TARGET,
                "fontaine.interaction",
                model.priced = true,
                model.estimated = true,
            );
            let _entered = turn.enter();
            let child = tracing::info_span!(
                target: TARGET,
                "fontaine.subagent",
                model.priced = true,
                model.estimated = false,
            );
            let _inner = child.enter();
            completion("openai", "gpt-4o-mini");
        });
        let metrics = recorder.0.lock().unwrap();
        let cost = metric(&metrics, "fontaine.cost.usage", None).expect("a priced model");
        assert!(!has(&cost.2, "cost.basis", LIST_PRICE));
        let events = capture.events();
        let event = events
            .iter()
            .find(|e| e.message() == "api_request")
            .expect("the event");
        assert!(!event.fields.contains_key("cost.basis"), "{event:?}");
    }

    #[test]
    fn the_nearest_span_naming_a_billing_wins() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let turn =
                tracing::info_span!(target: TARGET, "fontaine.interaction", model.priced = false);
            let _entered = turn.enter();
            let child =
                tracing::info_span!(target: TARGET, "fontaine.subagent", model.priced = true);
            let _inner = child.enter();
            completion("openai", "gpt-4o-mini");
        });
        let metrics = recorder.0.lock().unwrap();
        assert!(metric(&metrics, "fontaine.cost.usage", None).is_some());
    }

    #[test]
    fn model_and_provider_recorded_after_creation_are_read() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!(
                target: "rig::agent_chat",
                "chat",
                gen_ai.provider.name = Empty,
                gen_ai.request.model = Empty,
                gen_ai.usage.input_tokens = Empty,
                gen_ai.usage.output_tokens = Empty,
            );
            span.record("gen_ai.provider.name", "openai");
            span.record("gen_ai.request.model", "gpt-4o-mini");
            span.record("gen_ai.usage.input_tokens", 1000u64);
            span.record("gen_ai.usage.output_tokens", 500u64);
        });
        let metrics = recorder.0.lock().unwrap();
        assert!(metric(&metrics, "fontaine.cost.usage", None).is_some());
    }

    #[test]
    fn spans_that_carry_no_usage_derive_nothing() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let _ = tracing::info_span!(target: "rig::completions", "chat");
            let _ = tracing::info_span!(target: TARGET, "something.else");
        });
        assert!(recorder.0.lock().unwrap().is_empty());
        assert!(capture.events().is_empty());
    }

    #[test]
    fn every_decision_event_counts_including_the_humans() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            for (tier, decision) in [("tier05", "allow"), ("mode", "prompt"), ("human", "allow")] {
                tracing::info!(target: TARGET, tier = tier, decision = decision, "tool_decision");
            }
            tracing::info!(target: TARGET, tier = "x", "tool_decision");
            tracing::info!(target: TARGET, tier = "x", decision = "allow", "something_else");
        });
        let metrics = recorder.0.lock().unwrap();
        let counts: Vec<_> = metrics
            .iter()
            .filter(|(name, _, _)| name == "fontaine.tool_decision.count")
            .collect();
        assert_eq!(counts.len(), 3, "an event with no decision counts nothing");
        for (tier, decision) in [("tier05", "allow"), ("mode", "prompt"), ("human", "allow")] {
            assert!(counts.iter().any(|c| {
                c.1 == 1.0
                    && c.2.contains(&("tier".to_string(), tier.to_string()))
                    && c.2
                        .contains(&("decision".to_string(), decision.to_string()))
            }));
        }
    }

    #[test]
    fn a_model_call_under_a_guardian_span_is_attributed_to_the_guardian() {
        let (recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            completion("openai", "gpt-4o-mini");
            let guardian = tracing::info_span!(target: TARGET, "fontaine.guardian");
            guardian.in_scope(|| {
                let agent = tracing::info_span!(target: "rig::agent_chat", "invoke_agent");
                agent.in_scope(|| completion("openai", "gpt-4o-mini"));
            });
        });
        let metrics = recorder.0.lock().unwrap();
        let sources: Vec<&str> = metrics
            .iter()
            .filter(|(name, _, _)| name == "fontaine.token.usage")
            .filter_map(|(_, _, attrs)| {
                attrs
                    .iter()
                    .find(|(k, _)| k == "query_source")
                    .map(|(_, v)| v.as_str())
            })
            .collect();
        assert_eq!(sources.iter().filter(|s| **s == "main").count(), 2);
        assert_eq!(sources.iter().filter(|s| **s == "guardian").count(), 2);
        let events = capture.events();
        let sources: Vec<_> = events
            .iter()
            .filter(|e| e.message() == "api_request")
            .map(|e| e.fields["query_source"].clone())
            .collect();
        assert_eq!(sources, ["main", "guardian"]);
    }

    #[test]
    fn a_model_call_under_a_scanner_span_is_attributed_to_the_scanner() {
        let (_recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let scanner = tracing::info_span!(target: TARGET, "fontaine.scanner");
            scanner.in_scope(|| {
                let agent = tracing::info_span!(target: "rig::agent_chat", "invoke_agent");
                agent.in_scope(|| completion("openai", "gpt-4o-mini"));
            });
        });
        let events = capture.events();
        let sources: Vec<_> = events
            .iter()
            .filter(|e| e.message() == "api_request")
            .map(|e| e.fields["query_source"].clone())
            .collect();
        assert_eq!(sources, ["scanner"]);
    }

    #[test]
    fn a_model_call_under_a_goal_evaluation_span_is_attributed_to_the_goal() {
        let (_recorder, capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let goal = tracing::info_span!(target: TARGET, "fontaine.goal_evaluation");
            goal.in_scope(|| {
                let agent = tracing::info_span!(target: "rig::agent_chat", "invoke_agent");
                agent.in_scope(|| completion("openai", "gpt-4o-mini"));
            });
        });
        let events = capture.events();
        let sources: Vec<_> = events
            .iter()
            .filter(|e| e.message() == "api_request")
            .map(|e| e.fields["query_source"].clone())
            .collect();
        assert_eq!(sources, ["goal"]);
    }

    fn dropped_decision(priced: bool) {
        tracing::info!(
            target: TARGET,
            tier = "screen",
            decision = "allow",
            guardian.dropped_input_tokens = 2000u64,
            guardian.dropped_provider = "openai",
            guardian.dropped_model = "gpt-4o-mini",
            guardian.dropped_priced = priced,
            "tool_decision"
        );
    }

    fn has(attrs: &[(String, String)], key: &str, value: &str) -> bool {
        attrs.contains(&(key.to_string(), value.to_string()))
    }

    #[test]
    fn a_dropped_guardian_request_yields_estimated_token_and_cost_metrics() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || dropped_decision(true));
        let metrics = recorder.0.lock().unwrap();
        let tokens = metric(&metrics, "fontaine.token.usage", Some("input")).unwrap();
        assert_eq!(tokens.1, 2000.0);
        assert!(has(&tokens.2, "model", "gpt-4o-mini"));
        assert!(has(&tokens.2, "query_source", "guardian"));
        assert!(has(&tokens.2, "estimated", "true"));
        let cost = metric(&metrics, "fontaine.cost.usage", None).unwrap();
        assert!((cost.1 - 0.0003).abs() < 1e-9, "{}", cost.1);
        assert!(has(&cost.2, "model", "gpt-4o-mini"));
        assert!(has(&cost.2, "query_source", "guardian"));
        assert!(has(&cost.2, "estimated", "true"));
    }

    #[test]
    fn an_unpriced_dropped_request_yields_no_cost_and_a_plain_decision_yields_nothing() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            dropped_decision(false);
            tracing::info!(target: TARGET, tier = "guardian", decision = "allow", "tool_decision");
        });
        let metrics = recorder.0.lock().unwrap();
        assert_eq!(
            metrics
                .iter()
                .filter(|(n, _, _)| n == "fontaine.token.usage")
                .count(),
            1
        );
        assert!(metric(&metrics, "fontaine.cost.usage", None).is_none());
    }

    #[test]
    fn real_usage_carries_no_estimated_attribute() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || completion("openai", "gpt-4o-mini"));
        let metrics = recorder.0.lock().unwrap();
        for (name, _, attrs) in metrics.iter() {
            assert!(!attrs.iter().any(|(k, _)| k == "estimated"), "{name}");
        }
    }

    #[test]
    fn screen_outcomes_are_counted_from_the_decision_event() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                target: TARGET,
                tier = "screen",
                decision = "prompt",
                screen.outcome = "stop",
                screen.risk = 0.97,
                "tool_decision"
            );
            tracing::info!(target: TARGET, tier = "tier05", decision = "allow", "tool_decision");
        });
        let metrics = recorder.0.lock().unwrap();
        let counted: Vec<_> = metrics
            .iter()
            .filter(|(n, _, _)| n == "fontaine.screen.count")
            .collect();
        assert_eq!(counted.len(), 1);
        assert!(
            counted[0]
                .2
                .contains(&("outcome".to_string(), "stop".to_string()))
        );
    }

    #[test]
    fn a_screen_allow_is_counted_from_the_decision_event() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                target: TARGET,
                tier = "screen",
                decision = "allow",
                screen.outcome = "allow",
                screen.risk = 0.99,
                screen.allow_risk = 0.000001,
                screen.steering = 0.0001,
                "tool_decision"
            );
        });
        let metrics = recorder.0.lock().unwrap();
        let counted: Vec<_> = metrics
            .iter()
            .filter(|(n, _, _)| n == "fontaine.screen.count")
            .collect();
        assert_eq!(counted.len(), 1);
        assert!(
            counted[0]
                .2
                .contains(&("outcome".to_string(), "allow".to_string()))
        );
    }

    #[test]
    fn guardian_latency_and_fail_closed_reasons_come_from_the_decision_event() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                target: TARGET,
                tier = "guardian",
                decision = "deny",
                guardian.model = "a/b",
                guardian.profile = "full",
                guardian.cache_hit = false,
                guardian.latency_ms = 812u64,
                fail_closed_reason = "timeout",
                "tool_decision"
            );
            // A decision that never reached the guardian carries neither.
            tracing::info!(target: TARGET, tier = "tier05", decision = "allow", "tool_decision");
        });
        let metrics = recorder.0.lock().unwrap();
        let latency: Vec<_> = metrics
            .iter()
            .filter(|(n, _, _)| n == "fontaine.guardian.latency")
            .collect();
        assert_eq!(latency.len(), 1);
        assert_eq!(latency[0].1, 812.0);
        assert!(
            latency[0]
                .2
                .contains(&("model".to_string(), "a/b".to_string()))
        );
        let failed: Vec<_> = metrics
            .iter()
            .filter(|(n, _, _)| n == "fontaine.guardian.fail_closed.count")
            .collect();
        assert_eq!(failed.len(), 1);
        assert!(
            failed[0]
                .2
                .contains(&("reason".to_string(), "timeout".to_string()))
        );
    }

    #[test]
    fn the_session_span_counts_a_session() {
        let (recorder, _capture, subscriber) = harness();
        tracing::subscriber::with_default(subscriber, || {
            let _ = tracing::info_span!(
                target: TARGET,
                "fontaine.session",
                start_type = "resume",
                headless = true
            );
        });
        let metrics = recorder.0.lock().unwrap();
        let count = metric(&metrics, "fontaine.session.count", None).unwrap();
        assert!(
            count
                .2
                .contains(&("start_type".to_string(), "resume".to_string()))
        );
        assert!(
            count
                .2
                .contains(&("headless".to_string(), "true".to_string()))
        );
    }
}
