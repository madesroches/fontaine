//! OpenCode Go's subscription quota: `GET https://opencode.ai/zen/go/v1/usage`.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures::FutureExt;
use futures::future::BoxFuture;
use http::header::{HeaderName, HeaderValue, USER_AGENT};
use serde_json::Value;

use crate::core::RuntimeError;
use crate::core::providers::token_source::TokenSource;
use crate::core::quota::{Quota, QuotaSource, QuotaWindow};
use crate::core::transport::reqwest_client;
use crate::tools::FONTAINE_USER_AGENT;
use crate::tools::tls::LoadedNetwork;

const DEFAULT_USAGE_URL: &str = "https://opencode.ai/zen/go/v1/usage";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The windows the endpoint reports, longest-period first.
const WINDOWS: [(&str, &str); 3] = [("monthly", "month"), ("weekly", "7d"), ("rolling", "5h")];

pub struct GoQuota {
    client: reqwest::Client,
    url: String,
    /// The `x-opencode-session` header, when the request had a session id.
    headers: Vec<(HeaderName, HeaderValue)>,
    token: Arc<TokenSource>,
    timeout: Duration,
}

/// Never prints the sign-in.
impl std::fmt::Debug for GoQuota {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoQuota")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl GoQuota {
    pub fn new(
        network: &LoadedNetwork,
        base_url: Option<&str>,
        headers: Vec<(HeaderName, HeaderValue)>,
        token: Arc<TokenSource>,
    ) -> Result<Self, RuntimeError> {
        Ok(GoQuota {
            client: reqwest_client(network)?,
            url: usage_url(base_url),
            headers,
            token,
            timeout: REQUEST_TIMEOUT,
        })
    }

    /// Tests only: a paused clock auto-advances during real I/O and would fire any timeout.
    #[cfg(test)]
    fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    async fn get(&self) -> Result<Quota, RuntimeError> {
        let token = self
            .token
            .token()
            .await
            .map_err(|e| RuntimeError::caused("could not read the opencode-go sign-in", e))?;
        let mut request = self
            .client
            .get(&self.url)
            .timeout(self.timeout)
            .bearer_auth(token)
            .header(USER_AGENT, FONTAINE_USER_AGENT);
        for (name, value) in &self.headers {
            request = request.header(name.clone(), value.clone());
        }
        let response = request.send().await.map_err(|e| {
            RuntimeError::caused("could not reach the quota endpoint", e.without_url())
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(RuntimeError::new(format!(
                "the quota endpoint replied {status}"
            )));
        }
        let body = response
            .text()
            .await
            .map_err(|e| RuntimeError::caused("could not read the quota reply", e.without_url()))?;
        parse_usage(&body)
    }
}

impl QuotaSource for GoQuota {
    fn name(&self) -> &str {
        "opencode-go"
    }

    fn fetch(&self) -> BoxFuture<'_, Result<Quota, RuntimeError>> {
        self.get().boxed()
    }
}

/// Where to read Go's quota. The account endpoint lives on the first-party host even when the
/// configured base is a prefix of it; a custom gateway answers under its own `<base>/v1/usage`
/// after a trailing `/` or `/v1` is stripped.
pub fn usage_url(base_url: Option<&str>) -> String {
    let Some(base) = base_url.map(str::trim).filter(|base| !base.is_empty()) else {
        return DEFAULT_USAGE_URL.to_string();
    };
    let host = url::Url::parse(base)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase));
    if host.as_deref() == Some("opencode.ai") {
        return DEFAULT_USAGE_URL.to_string();
    }
    let mut base = base.trim_end_matches('/');
    if let Some(stripped) = base.strip_suffix("/v1") {
        base = stripped.trim_end_matches('/');
    }
    format!("{base}/v1/usage")
}

pub fn parse_usage(body: &str) -> Result<Quota, RuntimeError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|e| RuntimeError::caused("the quota reply is not JSON", e))?;
    let usage = value.get("usage").and_then(Value::as_object);
    let windows: Vec<QuotaWindow> = WINDOWS
        .iter()
        .filter_map(|(key, label)| {
            let entry = usage?.get(*key)?.as_object()?;
            let status = entry.get("status")?.as_str()?;
            if !matches!(status, "ok" | "rate-limited") {
                return None;
            }
            let percent = entry.get("percent")?.as_f64()?;
            if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
                return None;
            }
            let used_ratio = if status == "rate-limited" {
                1.0
            } else {
                percent / 100.0
            };
            let reset_at = entry
                .get("resetsAt")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                .and_then(|t| SystemTime::try_from(t).ok());
            Some(QuotaWindow {
                label: (*label).to_string(),
                used_ratio,
                reset_at,
            })
        })
        .collect();
    if windows.is_empty() {
        return Err(RuntimeError::new("the quota reply has no usable window"));
    }
    Ok(Quota { windows })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::core::credentials::OAuthTokens;
    use crate::core::providers::device_flow::RefreshError;
    use crate::core::providers::token_source::{Refresher, now_unix};
    use crate::tools::error_chain::chain;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    const CAPTURED: &str = r#"{"usage": {
        "rolling": {"status": "ok", "percent": 12, "resetsAt": "2026-08-12T15:09:04.847Z"},
        "weekly":  {"status": "ok", "percent": 8,  "resetsAt": "2026-08-17T00:00:00.847Z"},
        "monthly": {"status": "rate-limited", "percent": 100, "resetsAt": "2026-08-19T00:31:53.847Z"}
    }}"#;

    fn reset_at(iso: &str) -> Option<SystemTime> {
        iso.parse::<jiff::Timestamp>()
            .ok()
            .and_then(|t| SystemTime::try_from(t).ok())
    }

    #[test]
    fn the_captured_reply_lists_the_longest_window_first() {
        let quota = parse_usage(CAPTURED).unwrap();
        assert_eq!(
            quota.windows,
            vec![
                QuotaWindow {
                    label: "month".into(),
                    used_ratio: 1.0,
                    reset_at: reset_at("2026-08-19T00:31:53.847Z"),
                },
                QuotaWindow {
                    label: "7d".into(),
                    used_ratio: 0.08,
                    reset_at: reset_at("2026-08-17T00:00:00.847Z"),
                },
                QuotaWindow {
                    label: "5h".into(),
                    used_ratio: 0.12,
                    reset_at: reset_at("2026-08-12T15:09:04.847Z"),
                },
            ]
        );
    }

    #[test]
    fn rate_limited_is_spent_whatever_its_percent() {
        let quota =
            parse_usage(r#"{"usage": {"rolling": {"status": "rate-limited", "percent": 3}}}"#)
                .unwrap();
        assert_eq!(quota.windows.len(), 1);
        assert_eq!(quota.windows[0].used_ratio, 1.0);
        assert_eq!(quota.windows[0].reset_at, None);
    }

    #[test]
    fn missing_windows_are_left_out() {
        let quota =
            parse_usage(r#"{"usage": {"weekly": {"status": "ok", "percent": 40}}}"#).unwrap();
        let labels: Vec<&str> = quota.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["7d"]);
    }

    #[test]
    fn a_bad_entry_drops_only_its_window_and_a_bad_reset_only_the_reset() {
        let quota = parse_usage(
            r#"{"usage": {
                "monthly": {"status": "paused", "percent": 10},
                "weekly": {"status": "ok", "percent": "lots"},
                "rolling": {"status": "ok", "percent": 12, "resetsAt": "tomorrow"}
            }}"#,
        )
        .unwrap();
        assert_eq!(
            quota.windows,
            vec![QuotaWindow {
                label: "5h".into(),
                used_ratio: 0.12,
                reset_at: None,
            }]
        );
    }

    #[test]
    fn out_of_range_percents_and_unknown_statuses_drop_the_window() {
        for body in [
            r#"{"usage": {"rolling": {"status": "ok", "percent": 101}}}"#,
            r#"{"usage": {"rolling": {"status": "ok", "percent": -1}}}"#,
            r#"{"usage": {"rolling": {"status": "unknown", "percent": 12}}}"#,
        ] {
            assert!(parse_usage(body).is_err(), "{body}");
        }
    }

    #[test]
    fn a_reply_with_nothing_usable_is_an_error() {
        for body in ["{}", r#"{"usage": {}}"#, "not json"] {
            assert!(parse_usage(body).is_err(), "{body}");
        }
    }

    #[test]
    fn the_usage_url_resolves_first_party_and_custom_gateways() {
        let default = "https://opencode.ai/zen/go/v1/usage";
        assert_eq!(usage_url(None), default);
        assert_eq!(usage_url(Some("")), default);
        assert_eq!(usage_url(Some("https://opencode.ai/inference/go")), default);
        assert_eq!(
            usage_url(Some("https://opencode.ai/inference/go/v1")),
            default
        );
        for base in [
            "https://gateway.example/opencode-go/v1",
            "https://gateway.example/opencode-go/",
        ] {
            assert_eq!(
                usage_url(Some(base)),
                "https://gateway.example/opencode-go/v1/usage",
                "{base}"
            );
        }
    }

    struct Rotating(AtomicUsize);

    impl Refresher for Rotating {
        fn refresh<'a>(
            &'a self,
            current: &'a OAuthTokens,
        ) -> BoxFuture<'a, Result<OAuthTokens, RefreshError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let mut next = tokens("at-new", now_unix() + 3600);
            next.extra = current.extra.clone();
            Box::pin(async move { Ok(next) })
        }
    }

    struct SignedOut;

    impl Refresher for SignedOut {
        fn refresh<'a>(
            &'a self,
            _current: &'a OAuthTokens,
        ) -> BoxFuture<'a, Result<OAuthTokens, RefreshError>> {
            Box::pin(async move { Err(RefreshError::SignedOut) })
        }
    }

    fn tokens(access: &str, expires_at: u64) -> OAuthTokens {
        OAuthTokens {
            access: access.to_string(),
            refresh: "rt-1".to_string(),
            expires_at,
            extra: Default::default(),
        }
    }

    fn fresh(access: &str) -> Arc<TokenSource> {
        let dir = tempfile::tempdir().unwrap();
        TokenSource::new(
            dir.path(),
            "go",
            tokens(access, now_unix() + 3600),
            Arc::new(SignedOut),
        )
    }

    fn expiring(dir: &tempfile::TempDir, refresher: Arc<dyn Refresher>) -> Arc<TokenSource> {
        let held = tokens("at-old", now_unix().saturating_sub(60));
        crate::core::credentials::store_oauth(dir.path(), "go", &held).unwrap();
        TokenSource::new(dir.path(), "go", held, refresher)
    }

    fn session(id: &str) -> (HeaderName, HeaderValue) {
        (
            HeaderName::from_static("x-opencode-session"),
            HeaderValue::from_str(id).unwrap(),
        )
    }

    fn source(
        server: &MockServer,
        headers: Vec<(HeaderName, HeaderValue)>,
        token: Arc<TokenSource>,
    ) -> GoQuota {
        GoQuota::new(
            &LoadedNetwork::default(),
            Some(&server.uri()),
            headers,
            token,
        )
        .expect("the client builds")
    }

    #[tokio::test]
    async fn sends_the_token_user_agent_and_session_header() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/usage"))
            .and(header("authorization", "Bearer at-1"))
            .and(header("user-agent", FONTAINE_USER_AGENT))
            .and(header("x-opencode-session", "session-1"))
            .respond_with(ResponseTemplate::new(200).set_body_string(CAPTURED))
            .expect(1)
            .mount(&server)
            .await;
        let quota = source(&server, vec![session("session-1")], fresh("at-1"));
        assert_eq!(quota.name(), "opencode-go");
        let fetched = quota.fetch().await.unwrap();
        assert_eq!(fetched.windows.len(), 3);
    }

    #[tokio::test]
    async fn without_a_session_no_session_header_is_sent() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_string(CAPTURED))
            .mount(&server)
            .await;
        source(&server, Vec::new(), fresh("at-1"))
            .fetch()
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert!(!requests.is_empty());
        assert!(
            requests
                .iter()
                .all(|r: &Request| !r.headers.contains_key("x-opencode-session"))
        );
    }

    #[tokio::test]
    async fn an_expired_token_is_refreshed_for_the_request() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/usage"))
            .and(header("authorization", "Bearer at-new"))
            .respond_with(ResponseTemplate::new(200).set_body_string(CAPTURED))
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let refresher = Arc::new(Rotating(AtomicUsize::new(0)));
        let token = expiring(&dir, refresher.clone());
        source(&server, Vec::new(), token).fetch().await.unwrap();
        assert_eq!(refresher.0.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_non_success_reply_is_an_error_without_the_token() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401).set_body_string("bad token at-1"))
            .mount(&server)
            .await;
        let error = source(&server, Vec::new(), fresh("at-1"))
            .fetch()
            .await
            .unwrap_err();
        let text = chain(&error);
        assert!(text.contains("401"), "{text}");
        assert!(text.contains("the quota endpoint replied"), "{text}");
        assert!(!text.contains("at-1"), "{text}");
    }

    #[tokio::test]
    async fn a_sign_in_failure_is_an_error_with_no_request() {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let token = expiring(&dir, Arc::new(SignedOut));
        let error = source(&server, Vec::new(), token)
            .fetch()
            .await
            .unwrap_err();
        let text = chain(&error);
        assert!(
            text.contains("could not read the opencode-go sign-in"),
            "{text}"
        );
        assert!(text.contains("has ended"), "{text}");
        assert!(text.contains("/login go"), "{text}");
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_slow_endpoint_times_out() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(CAPTURED)
                    .set_delay(Duration::from_secs(3)),
            )
            .mount(&server)
            .await;
        let slow =
            source(&server, Vec::new(), fresh("at-1")).with_timeout(Duration::from_millis(200));
        let started = std::time::Instant::now();
        assert!(slow.fetch().await.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
