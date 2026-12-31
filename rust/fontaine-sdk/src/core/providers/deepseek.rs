//! DeepSeek's own API, `https://api.deepseek.com`, over Chat Completions. The reply carries no
//! cost, so the catalog prices every call at the rate DeepSeek charges when it is sent: its peak
//! windows are billed at twice the off-peak rates the catalog lists. Chinese public holidays are
//! not accounted for: the API reports no tier and DeepSeek publishes no holiday feed.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::FutureExt;
use futures::future::BoxFuture;
use jiff::civil::Weekday;
use rig_core::DynModel;
use rig_core::Model;
use rig_core::catalog::{Catalog, ModelFacts, Pricing};
use rig_core::completion::CompletionRequest;
use rig_core::error::{EncodeError, ProviderError};
use rig_core::operation::Completion;
use rig_core::providers::openai::wire::{Chat, DEEPSEEK, OpenAiWire};
use rig_core::providers::openai::{OpenAI as Client, OpenAIConfig, Route};
use rig_core::providers::registry::ProviderId;
use rig_core::wire::{Descriptor, Mode, Wire};
use serde_json::{Value, json};

use super::list_ids;
use super::{
    AccountClient, BaseUrlPolicy, ConnectContext, ConnectError, CredentialPolicy, Provider, vendor,
};
use crate::core::schedule::{Clock, SystemClock};

pub struct DeepSeek;

impl Provider for DeepSeek {
    fn name(&self) -> &'static str {
        "deepseek"
    }

    fn credential(&self) -> CredentialPolicy {
        CredentialPolicy::Required
    }

    fn base_url_policy(&self) -> BaseUrlPolicy {
        BaseUrlPolicy::Optional
    }

    fn default_endpoint(&self) -> Option<&'static str> {
        Some("https://api.deepseek.com")
    }

    fn connect(&self, ctx: ConnectContext<'_>) -> Result<Arc<dyn AccountClient>, ConnectError> {
        let mut config = OpenAIConfig::with_key(&DEEPSEEK, ctx.api_key().unwrap_or_default())
            .with_route(Route::Chat);
        if let Some(url) = ctx.base_url() {
            config = config.with_base_url(url);
        }
        Ok(Arc::new(Connected {
            client: config.connect(ctx.http()?),
            clock: Arc::new(SystemClock),
        }))
    }
}

struct Connected {
    client: Client,
    clock: Arc<dyn Clock>,
}

impl Connected {
    fn model(&self, model: &str) -> DynModel<Completion> {
        let routed = self.client.completion(model);
        let OpenAiWire::Chat(chat) = routed.wire else {
            unreachable!("the client is configured for the Chat route");
        };
        let (off_peak, peak) = tier_facts(model);
        Model::new(
            TierWire {
                inner: chat,
                off_peak,
                peak,
                clock: self.clock.clone(),
            },
            routed.transport,
        )
        .erase()
    }
}

impl AccountClient for Connected {
    fn completion(&self, model: &str) -> DynModel<Completion> {
        self.model(model)
    }

    fn thinking_off(&self, _model: &str) -> Option<Value> {
        Some(json!({"thinking": {"type": "disabled"}}))
    }

    fn catalog_vendor(&self) -> Option<ProviderId> {
        Some(vendor("deepseek"))
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<String>, Box<ProviderError>>> {
        list_ids(self.client.list_models()).boxed()
    }
}

/// Whether DeepSeek bills `at` at its peak rate: 01:00–04:00 and 06:00–10:00 UTC, Monday to
/// Friday. Every other hour, weekends in full included, is off-peak.
pub(crate) fn is_peak(at: SystemTime) -> bool {
    let Ok(timestamp) = jiff::Timestamp::try_from(at) else {
        return false;
    };
    let at = timestamp.to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let weekday = matches!(
        at.weekday(),
        Weekday::Monday
            | Weekday::Tuesday
            | Weekday::Wednesday
            | Weekday::Thursday
            | Weekday::Friday
    );
    weekday && matches!(at.hour(), 1..=3 | 6..=9)
}

/// `pricing` at DeepSeek's peak rate, which is twice the off-peak rate on every line.
pub(crate) fn doubled(pricing: Pricing) -> Pricing {
    let mut peak = Pricing::new(pricing.input * 2.0, pricing.output * 2.0);
    if let Some(rate) = pricing.cache_read {
        peak = peak.with_cache_read(rate * 2.0);
    }
    if let Some(rate) = pricing.cache_write {
        peak = peak.with_cache_write(rate * 2.0);
    }
    peak
}

/// The off-peak and peak facts of `model`. An id the catalog does not list gets neither: no
/// price and no facts to derive from.
fn tier_facts(model: &str) -> (ModelFacts, ModelFacts) {
    let deepseek = vendor("deepseek");
    if Catalog::builtin().get(deepseek, model).is_none() {
        return (ModelFacts::default(), ModelFacts::default());
    }
    (
        Catalog::builtin().facts(deepseek, model),
        peak_catalog().facts(deepseek, model),
    )
}

/// The built-in catalog with every `deepseek` row priced at its peak rate, built once. A peak
/// request whose id resolves only through the catalog's snapshot rule is priced from these rows.
fn peak_catalog() -> &'static Catalog {
    static PEAK: OnceLock<Catalog> = OnceLock::new();
    PEAK.get_or_init(|| {
        let builtin = Catalog::builtin();
        let mut catalog = builtin.clone();
        for spec in builtin
            .iter()
            .filter(|spec| spec.provider.vendor() == "deepseek")
        {
            if let Some(pricing) = spec.pricing {
                catalog.insert(spec.clone().with_pricing(doubled(pricing)));
            }
        }
        catalog
    })
}

/// Picks the facts a reply is priced from once per request, so a long session's calls follow
/// the clock across DeepSeek's tier changes.
#[derive(Clone)]
struct TierWire {
    inner: Chat,
    off_peak: ModelFacts,
    peak: ModelFacts,
    clock: Arc<dyn Clock>,
}

impl TierWire {
    fn facts(&self) -> &ModelFacts {
        if is_peak(now(&*self.clock)) {
            &self.peak
        } else {
            &self.off_peak
        }
    }
}

fn now(clock: &dyn Clock) -> SystemTime {
    u64::try_from(clock.now_ms())
        .ok()
        .and_then(|ms| UNIX_EPOCH.checked_add(Duration::from_millis(ms)))
        .unwrap_or(UNIX_EPOCH)
}

impl Wire for TierWire {
    type Op = Completion;
    type Payload = <Chat as Wire>::Payload;
    type Frame = <Chat as Wire>::Frame;
    type Event = <Chat as Wire>::Event;
    type Decoder<'id> = <Chat as Wire>::Decoder<'id>;
    type Reassembler = <Chat as Wire>::Reassembler;

    fn describe(&self) -> Descriptor<'_> {
        Descriptor {
            facts: Some(self.facts()),
            ..self.inner.describe()
        }
    }

    fn encode(&self, request: CompletionRequest, mode: Mode) -> Result<Self::Payload, EncodeError> {
        self.inner.encode(request, mode)
    }

    fn decoder<'id>(&self) -> Self::Decoder<'id> {
        self.inner.decoder()
    }

    fn reassembler(&self) -> Self::Reassembler {
        self.inner.reassembler()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::schedule::ManualClock;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// `year-month-day hour:minute` UTC, in milliseconds since the Unix epoch.
    fn utc_ms(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> i64 {
        jiff::civil::date(year, month, day)
            .at(hour, minute, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .expect("a UTC time")
            .timestamp()
            .as_millisecond()
    }

    fn instant(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> SystemTime {
        SystemTime::try_from(
            jiff::Timestamp::from_millisecond(utc_ms(year, month, day, hour, minute))
                .expect("a representable instant"),
        )
        .expect("a representable instant")
    }

    #[test]
    fn peak_windows_are_the_two_weekday_ranges_in_utc() {
        for (hour, minute, peak) in [
            (0, 59, false),
            (1, 0, true),
            (3, 59, true),
            (4, 0, false),
            (5, 59, false),
            (6, 0, true),
            (9, 59, true),
            (10, 0, false),
        ] {
            assert_eq!(
                is_peak(instant(2027, 1, 4, hour, minute)),
                peak,
                "Monday {hour:02}:{minute:02} UTC"
            );
        }
        assert!(!is_peak(instant(2027, 1, 9, 2, 0)), "Saturday");
        assert!(!is_peak(instant(2027, 1, 10, 2, 0)), "Sunday");
    }

    #[test]
    fn the_peak_price_doubles_every_line() {
        let off_peak = Pricing::new(0.15, 0.6)
            .with_cache_read(0.003)
            .with_cache_write(0.3);
        let peak = doubled(off_peak);
        assert_eq!(peak.input, 0.3);
        assert_eq!(peak.output, 1.2);
        assert_eq!(peak.cache_read, Some(0.006));
        assert_eq!(peak.cache_write, Some(0.6));
        let bare = doubled(Pricing::new(1.0, 2.0));
        assert_eq!(bare.cache_read, None);
        assert_eq!(bare.cache_write, None);
    }

    #[test]
    fn thinking_off_disables_thinking_on_the_chat_wire() {
        let client = OpenAIConfig::with_key(&DEEPSEEK, "sk-test")
            .with_route(Route::Chat)
            .client();
        let connected = Connected {
            client,
            clock: Arc::new(SystemClock),
        };
        assert_eq!(
            connected.thinking_off("deepseek-flash"),
            Some(json!({"thinking": {"type": "disabled"}}))
        );
    }

    const REPLY: &str = r#"{
        "id": "c1",
        "object": "chat.completion",
        "created": 1,
        "model": "deepseek-flash",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"},
                     "finish_reason": "stop"}],
        "usage": {
            "prompt_tokens": 1000,
            "completion_tokens": 500,
            "total_tokens": 1500,
            "prompt_cache_hit_tokens": 200,
            "prompt_cache_miss_tokens": 800,
            "prompt_tokens_details": {"cached_tokens": 200},
            "completion_tokens_details": {"reasoning_tokens": 100}
        }
    }"#;

    fn connected(server: &MockServer, at_ms: i64) -> Connected {
        let config = OpenAIConfig::with_key(&DEEPSEEK, "sk-test")
            .with_route(Route::Chat)
            .with_base_url(server.uri());
        Connected {
            client: config.client(),
            clock: Arc::new(ManualClock::new(at_ms)),
        }
    }

    async fn cost_at(server: &MockServer, at_ms: i64) -> f64 {
        let model = connected(server, at_ms).completion("deepseek-flash");
        let reply = model
            .call(CompletionRequest::new("hi"))
            .await
            .expect("the reply arrives");
        reply.usage.cost.expect("the catalog prices the call").total
    }

    #[tokio::test]
    async fn an_off_peak_call_is_priced_from_the_catalog_and_a_peak_call_at_twice_it() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(REPLY))
            .mount(&server)
            .await;

        // A Sunday, then the Monday after it, both at 02:00 UTC.
        let off_peak = cost_at(&server, utc_ms(2027, 1, 3, 2, 0)).await;
        let peak = cost_at(&server, utc_ms(2027, 1, 4, 2, 0)).await;
        // 800 uncached input tokens at 0.15, 200 cache reads at 0.003 and 500 output at 0.6, all
        // per million.
        let expected = (800.0 * 0.15 + 200.0 * 0.003 + 500.0 * 0.6) / 1_000_000.0;
        assert!(
            (off_peak - expected).abs() < 1e-12,
            "{off_peak} is not {expected}"
        );
        assert_eq!(peak, 2.0 * off_peak);
    }

    #[tokio::test]
    async fn an_unlisted_id_is_priced_nowhere() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(REPLY))
            .mount(&server)
            .await;

        let model = connected(&server, utc_ms(2027, 1, 4, 2, 0)).completion("deepseek-v4.1-flash");
        let reply = model
            .call(CompletionRequest::new("hi"))
            .await
            .expect("the reply arrives");
        assert_eq!(reply.usage.cost, None);
    }
}
