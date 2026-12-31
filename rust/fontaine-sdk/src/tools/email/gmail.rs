//! The Gmail API path: one `messages/send` POST carrying the base64url MIME message, over the
//! same `[network]`-configured client `webfetch` uses.

use std::time::Duration;

use reqwest::StatusCode;
use url::Url;

use super::mime::Built;
use super::{AccessToken, Failure};
use crate::tools::error_chain::chain;
use crate::tools::tls::{LoadedNetwork, build_client};

/// Sends `built` to the Gmail API. Returns the message id the API reports.
pub(crate) async fn send(
    endpoint: &Url,
    token: &dyn AccessToken,
    built: &Built,
    network: &LoadedNetwork,
    timeout: Duration,
) -> Result<Option<String>, Failure> {
    let client = build_client(network, || {
        reqwest::Client::builder()
            .user_agent(crate::tools::FONTAINE_USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
    })
    .map_err(|e| {
        Failure::Network(format!(
            "cannot build the client for the Gmail send: {}",
            chain(&e.without_url())
        ))
    })?;
    let body = serde_json::json!({ "raw": base64url(built.with_bcc.as_bytes()) });
    let mut retried = false;
    loop {
        let access = token.token().await.map_err(Failure::Token)?;
        let response = client
            .post(endpoint.clone())
            .bearer_auth(&access)
            .json(&body)
            .send()
            .await
            .map_err(|e| request_error(e, timeout))?;
        let status = response.status();
        let bytes = response.bytes().await.unwrap_or_default();
        if status == StatusCode::UNAUTHORIZED && !retried {
            // The cached token was stale or revoked; force one refresh and try once more.
            token.invalidate().await;
            retried = true;
            continue;
        }
        if status.is_success() {
            let id = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| v.get("id").and_then(|id| id.as_str()).map(str::to_string));
            return Ok(id);
        }
        return Err(reply_failure(status, &bytes, retried));
    }
}

fn request_error(error: reqwest::Error, timeout: Duration) -> Failure {
    if error.is_timeout() {
        return Failure::Timeout(format!(
            "the Gmail send timed out after {} seconds",
            timeout.as_secs()
        ));
    }
    Failure::Network(format!(
        "the Gmail send failed: {}",
        chain(&error.without_url())
    ))
}

/// Maps a non-success reply to the message the model and the person both see.
fn reply_failure(status: StatusCode, bytes: &[u8], retried: bool) -> Failure {
    let detail = error_message(bytes);
    match status.as_u16() {
        401 => Failure::DeadGrant,
        403 => Failure::Other(format!(
            "the Gmail API refused the send (HTTP 403): {detail}. The sign-in is missing the \
             `gmail.send` grant; run `fontaine email login gmail` to grant it"
        )),
        400 => {
            let lower = detail.to_ascii_lowercase();
            if lower.contains("from") || lower.contains("sendas") {
                Failure::Other(format!(
                    "the Gmail API refused the `from` address (HTTP 400): {detail}. `from` must \
                     be the signed-in Gmail account or one of its verified `SendAs` aliases"
                ))
            } else {
                Failure::Other(format!(
                    "the Gmail API refused the message (HTTP 400): {detail}"
                ))
            }
        }
        429 => Failure::Other(format!(
            "the Gmail API is rate limiting sends (HTTP 429): {detail}"
        )),
        code if (500..600).contains(&code) => Failure::Other(format!(
            "the Gmail API failed with HTTP {code}: {detail}; try again"
        )),
        code if retried => Failure::Other(format!(
            "the Gmail API answered HTTP {code} even after refreshing the sign-in: {detail}; if \
             it persists, run `fontaine email login gmail`"
        )),
        code => Failure::Other(format!("the Gmail API answered HTTP {code}: {detail}")),
    }
}

/// Google's own error text, never the request or the token.
fn error_message(bytes: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message").or(Some(e)))
                .and_then(|m| m.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "no error message".to_string())
}

/// base64url without padding, as the Gmail API's `raw` field takes it.
fn base64url(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// A token source that hands out one fixed token, for tests that only exercise the HTTP shape.
#[cfg(test)]
pub fn fixed_token(
    token: &str,
    invalidated: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> std::sync::Arc<dyn AccessToken> {
    struct Fixed(String, std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl AccessToken for Fixed {
        fn token(&self) -> futures::future::BoxFuture<'_, Result<String, super::TokenFailure>> {
            Box::pin(async { Ok(self.0.clone()) })
        }
        fn invalidate(&self) -> futures::future::BoxFuture<'_, ()> {
            Box::pin(async move {
                self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        }
    }
    std::sync::Arc::new(Fixed(token.to_string(), invalidated))
}
