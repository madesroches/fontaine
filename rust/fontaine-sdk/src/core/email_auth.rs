//! Gmail's send-only sign-in: the loopback OAuth flow with PKCE (`fontaine email login gmail`),
//! the refresh grant, and the [`AccessToken`] adapter the `send_email` tool reaches the token
//! source through.
//!
//! The endpoints are fixed here and nothing in `[email]` can change them, so a project file
//! cannot redirect a token request or a message. Tests inject their own [`GmailEndpoints`].

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use url::Url;

use crate::core::config::ConfigError;
use crate::core::credentials::{self, OAuthTokens};
use crate::core::oauth_loopback::{CallbackError, wait_for_callback};
use crate::core::providers::device_flow::{FlowError, RefreshError};
use crate::core::providers::token_source::{self, Refresher, TokenSlot, TokenSource};
use crate::tools::email::{AccessToken, TokenFailure};
use crate::tools::tls::{LoadedNetwork, build_client};

/// The only scope Fontaine asks for: sending, never reading the mailbox.
pub const GMAIL_SEND_SCOPE: &str = "https://www.googleapis.com/auth/gmail.send";
/// Where a built message is posted.
pub const GMAIL_SEND_ENDPOINT: &str =
    "https://gmail.googleapis.com/gmail/v1/users/me/messages/send";
/// The OAuth client metadata the sign-in keeps beside the tokens in `credentials.toml`.
pub const CLIENT_ID_KEY: &str = "client_id";
pub const CLIENT_SECRET_KEY: &str = "client_secret";

/// The two Google endpoints a sign-in talks to. Fixed in production; a test supplies its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GmailEndpoints {
    pub authorize: String,
    pub token: String,
}

impl Default for GmailEndpoints {
    fn default() -> Self {
        GmailEndpoints {
            authorize: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            token: "https://oauth2.googleapis.com/token".to_string(),
        }
    }
}

/// How long the browser has to come back with a code.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// Why a sign-in did not complete.
#[derive(Debug)]
pub enum LoginError {
    /// The loopback listener could not be bound.
    Bind(std::io::Error),
    /// The browser came back with an `error`, or with no `code`.
    Callback(String),
    /// The callback carried a different `state`, or the listener failed.
    Loopback(CallbackError),
    /// The token endpoint refused the exchange.
    Exchange(FlowError),
    /// The sign-in was granted but could not be stored.
    Store(ConfigError),
    /// The browser never came back in time.
    Timeout,
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoginError::Bind(e) => write!(f, "cannot listen for the OAuth callback: {e}"),
            LoginError::Callback(why) => write!(f, "the sign-in was refused: {why}"),
            LoginError::Loopback(e) => write!(f, "{e}"),
            LoginError::Exchange(e) => write!(f, "could not exchange the sign-in code: {e}"),
            LoginError::Store(e) => write!(f, "could not store the sign-in: {e}"),
            LoginError::Timeout => write!(
                f,
                "no OAuth callback arrived within {} minutes; run `fontaine email login gmail` to try again",
                LOGIN_TIMEOUT.as_secs() / 60
            ),
        }
    }
}

impl std::error::Error for LoginError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LoginError::Bind(e) => Some(e),
            LoginError::Loopback(e) => Some(e),
            LoginError::Exchange(e) => Some(e),
            LoginError::Store(e) => Some(e),
            _ => None,
        }
    }
}

/// The `code_verifier` of one PKCE pair: 32 random bytes, base64url-encoded to 43 characters.
pub fn code_verifier() -> String {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The `code_challenge` of a verifier: base64url of its SHA-256.
pub fn code_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A 128-bit random `state`, base64url-encoded.
pub fn state() -> String {
    URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes())
}

impl GmailEndpoints {
    /// The authorize URL this endpoint serves: `gmail.send` only, offline access, consent forced so
    /// a repeat sign-in still returns a refresh token, and the PKCE challenge.
    pub fn authorize_url(
        &self,
        client_id: &str,
        redirect_uri: &str,
        state: &str,
        challenge: &str,
    ) -> String {
        let mut url = Url::parse(&self.authorize).expect("the authorize endpoint is a URL");
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", GMAIL_SEND_SCOPE)
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent")
            .append_pair("state", state)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256");
        url.into()
    }
}

/// What the loopback login needs to run.
pub struct LoginRequest<'a> {
    pub client_id: &'a str,
    pub client_secret: &'a str,
    pub data_dir: &'a Path,
    pub network: &'a LoadedNetwork,
    pub endpoints: &'a GmailEndpoints,
    /// Told the authorize URL once the listener is bound, so the person can open it.
    pub announce: &'a dyn Fn(&str),
}

/// Runs the loopback sign-in and stores the tokens: bind `127.0.0.1:0`, announce the authorize
/// URL, wait for the `/callback` redirect with the matching `state`, exchange the code, store.
pub async fn run_loopback_login(request: LoginRequest<'_>) -> Result<OAuthTokens, LoginError> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(LoginError::Bind)?;
    let port = listener.local_addr().map_err(LoginError::Bind)?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let state = state();
    let verifier = code_verifier();
    let challenge = code_challenge(&verifier);
    let url = request
        .endpoints
        .authorize_url(request.client_id, &redirect_uri, &state, &challenge);
    (request.announce)(&url);
    let target = tokio::time::timeout(LOGIN_TIMEOUT, wait_for_callback(listener, Some(&state)))
        .await
        .map_err(|_| LoginError::Timeout)?
        .map_err(LoginError::Loopback)?;
    let code = code_of(&target)?;
    let tokens = exchange(
        request.endpoints,
        request.network,
        request.client_id,
        request.client_secret,
        &redirect_uri,
        &code,
        &verifier,
    )
    .await
    .map_err(LoginError::Exchange)?;
    credentials::store_email_oauth(request.data_dir, &tokens).map_err(LoginError::Store)?;
    Ok(tokens)
}

/// The `code` a callback target carries, or the `error` it reported. The redirect's query is
/// form-urlencoded, so its values are percent-decoded once here.
fn code_of(target: &str) -> Result<String, LoginError> {
    let query = target
        .strip_prefix("/callback?")
        .expect("the listener only returns a callback target");
    let query = query.split('#').next().unwrap_or(query);
    let param = |key: &str| {
        url::form_urlencoded::parse(query.as_bytes())
            .find_map(|(name, value)| (name.as_ref() == key).then(|| value.into_owned()))
    };
    if let Some(error) = param("error") {
        return Err(LoginError::Callback(error));
    }
    param("code").ok_or_else(|| LoginError::Callback("no `code` in the callback".to_string()))
}

/// Exchanges the authorization code for a token pair and stores the client metadata beside them.
async fn exchange(
    endpoints: &GmailEndpoints,
    network: &LoadedNetwork,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
) -> Result<OAuthTokens, FlowError> {
    let client = build_client(network, || {
        reqwest::Client::builder()
            .user_agent(crate::tools::FONTAINE_USER_AGENT)
            .timeout(Duration::from_secs(30))
    })
    .map_err(FlowError::Request)?;
    let response = client
        .post(&endpoints.token)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("code_verifier", verifier),
        ]))
        .send()
        .await
        .map_err(|e| FlowError::Request(e.without_url()))?;
    let status = response.status().as_u16();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| FlowError::Request(e.without_url()))?;
    tokens_from_reply(status, &bytes, None, |extra| {
        extra.insert(CLIENT_ID_KEY.to_string(), client_id.to_string());
        extra.insert(CLIENT_SECRET_KEY.to_string(), client_secret.to_string());
    })
}

/// An `application/x-www-form-urlencoded` body. Built here because reqwest's `form` feature is
/// off in this build.
fn form(pairs: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        serializer.append_pair(key, value);
    }
    serializer.finish()
}

/// The token pair a token-endpoint reply holds. `previous` is the pair being refreshed: its
/// refresh token stands when the reply rotates none.
fn tokens_from_reply(
    status: u16,
    bytes: &[u8],
    previous: Option<&OAuthTokens>,
    with_client: impl FnOnce(&mut std::collections::BTreeMap<String, String>),
) -> Result<OAuthTokens, FlowError> {
    let reply: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| FlowError::Invalid(format!("the token endpoint answered HTTP {status}")))?;
    if !(200..300).contains(&status) {
        return match reply.get("error").and_then(|e| e.as_str()) {
            Some(code) => Err(FlowError::Rejected(code.to_string())),
            None => Err(FlowError::Invalid(format!(
                "the token endpoint answered HTTP {status}"
            ))),
        };
    }
    let access = reply
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| FlowError::Invalid("the token reply has no access_token".to_string()))?
        .to_string();
    let refresh = reply
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| previous.map(|p| p.refresh.clone()));
    let expires_in = reply
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    let mut extra = match previous {
        Some(previous) => previous.extra.clone(),
        None => std::collections::BTreeMap::new(),
    };
    with_client(&mut extra);
    match refresh {
        Some(refresh) => Ok(OAuthTokens {
            access,
            refresh,
            expires_at: token_source::now_unix().saturating_add(expires_in),
            extra,
        }),
        None => Err(FlowError::Invalid(
            "the token reply carried no refresh token; remove Fontaine's access at \
             https://myaccount.google.com/permissions, then run `fontaine email login gmail` \
             again"
                .to_string(),
        )),
    }
}

/// Refreshes the Gmail pair with Google's refresh grant, carrying the OAuth client pair the login
/// stored beside the tokens.
pub struct GoogleRefresher {
    client: reqwest::Client,
    endpoint: String,
}

impl GoogleRefresher {
    /// Builds the client over `[network]`, with a 30-second timeout.
    pub fn new(network: &LoadedNetwork, endpoint: &str) -> Result<Self, reqwest::Error> {
        let client = build_client(network, || {
            reqwest::Client::builder()
                .user_agent(crate::tools::FONTAINE_USER_AGENT)
                .timeout(Duration::from_secs(30))
        })?;
        Ok(GoogleRefresher {
            client,
            endpoint: endpoint.to_string(),
        })
    }
}

impl Refresher for GoogleRefresher {
    fn refresh<'a>(
        &'a self,
        current: &'a OAuthTokens,
    ) -> BoxFuture<'a, Result<OAuthTokens, RefreshError>> {
        Box::pin(async move {
            let client_id = current
                .extra
                .get(CLIENT_ID_KEY)
                .cloned()
                .unwrap_or_default();
            let client_secret = current
                .extra
                .get(CLIENT_SECRET_KEY)
                .cloned()
                .unwrap_or_default();
            let response = self
                .client
                .post(&self.endpoint)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", current.refresh.as_str()),
                    ("client_id", client_id.as_str()),
                    ("client_secret", client_secret.as_str()),
                ]))
                .send()
                .await
                .map_err(|e| RefreshError::Failed(FlowError::Request(e.without_url())))?;
            let status = response.status().as_u16();
            let bytes = response
                .bytes()
                .await
                .map_err(|e| RefreshError::Failed(FlowError::Request(e.without_url())))?;
            if reply_error(&bytes).as_deref() == Some("invalid_grant") {
                return Err(RefreshError::SignedOut);
            }
            tokens_from_reply(status, &bytes, Some(current), |_| {}).map_err(RefreshError::Failed)
        })
    }
}

/// The `error` code a reply body carries, if it carries one.
fn reply_error(bytes: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
}

/// The tool's view of the Gmail token: the tokens come from the process-wide source, and the tool
/// never reads `credentials.toml` itself.
pub struct EmailTokenSource {
    source: Arc<TokenSource>,
}

impl EmailTokenSource {
    pub fn new(source: Arc<TokenSource>) -> Self {
        EmailTokenSource { source }
    }

    /// The process-wide Gmail source, offered the tokens just read from disk.
    pub fn shared(
        data_dir: &Path,
        tokens: OAuthTokens,
        network: &LoadedNetwork,
        endpoint: &str,
    ) -> Result<Arc<Self>, String> {
        let refresher = GoogleRefresher::new(network, endpoint)
            .map_err(|e| crate::tools::error_chain::chain(&e))?;
        let source =
            TokenSource::shared_for(data_dir, TokenSlot::Email, tokens, Arc::new(refresher));
        Ok(Arc::new(EmailTokenSource::new(source)))
    }
}

impl AccessToken for EmailTokenSource {
    fn token(&self) -> BoxFuture<'_, Result<String, TokenFailure>> {
        let source = self.source.clone();
        Box::pin(async move {
            source
                .token()
                .await
                .map_err(|e| Box::new(e) as TokenFailure)
        })
    }

    fn invalidate(&self) -> BoxFuture<'_, ()> {
        let source = self.source.clone();
        Box::pin(async move {
            source.invalidate();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authorize_url_asks_for_the_send_scope_only_with_pkce_and_offline_access() {
        let endpoints = GmailEndpoints::default();
        let verifier = code_verifier();
        assert_eq!(verifier.len(), 43, "{verifier}");
        let challenge = code_challenge(&verifier);
        let url = endpoints.authorize_url(
            "client-1.apps.googleusercontent.com",
            "http://127.0.0.1:1234/callback",
            "the-state",
            &challenge,
        );
        let parsed = Url::parse(&url).unwrap();
        let pairs: std::collections::BTreeMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(pairs["response_type"], "code");
        assert_eq!(pairs["scope"], GMAIL_SEND_SCOPE);
        assert_eq!(pairs["access_type"], "offline");
        assert_eq!(pairs["prompt"], "consent");
        assert_eq!(pairs["code_challenge"], challenge);
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(pairs["state"], "the-state");
        assert_eq!(pairs["redirect_uri"], "http://127.0.0.1:1234/callback");
        // No other scope is ever requested.
        assert_eq!(pairs["scope"].matches(' ').count(), 0);
        assert!(!pairs.contains_key("client_secret"));
    }

    #[test]
    fn the_verifier_and_the_state_are_random() {
        assert_ne!(code_verifier(), code_verifier());
        assert_ne!(state(), state());
        assert!(!state().contains('='), "unpadded base64url");
    }

    #[test]
    fn a_refresh_reply_keeps_the_client_pair_and_takes_the_rotation_it_carries() {
        let previous = OAuthTokens {
            access: "old".into(),
            refresh: "rt-old".into(),
            expires_at: 1,
            extra: [
                (CLIENT_ID_KEY.to_string(), "cid".to_string()),
                (CLIENT_SECRET_KEY.to_string(), "csec".to_string()),
            ]
            .into_iter()
            .collect(),
        };
        let tokens = tokens_from_reply(
            200,
            br#"{"access_token":"new","expires_in":3600}"#,
            Some(&previous),
            |_| {},
        )
        .unwrap();
        assert_eq!(tokens.access, "new");
        assert_eq!(tokens.refresh, "rt-old");
        assert_eq!(tokens.extra[CLIENT_ID_KEY], "cid");
        assert_eq!(tokens.extra[CLIENT_SECRET_KEY], "csec");
        let rotated = tokens_from_reply(
            200,
            br#"{"access_token":"new","refresh_token":"rt-new","expires_in":60}"#,
            Some(&previous),
            |_| {},
        )
        .unwrap();
        assert_eq!(rotated.refresh, "rt-new");
    }

    #[test]
    fn a_reply_with_no_refresh_token_and_none_kept_is_an_error() {
        let err = tokens_from_reply(200, br#"{"access_token":"new"}"#, None, |_| {}).unwrap_err();
        assert!(err.to_string().contains("refresh token"), "{err}");
        let err =
            tokens_from_reply(400, br#"{"error":"invalid_grant"}"#, None, |_| {}).unwrap_err();
        assert!(err.to_string().contains("invalid_grant"), "{err}");
    }

    #[test]
    fn the_callback_carries_the_code_or_the_error() {
        assert_eq!(code_of("/callback?state=a&code=xyz").unwrap(), "xyz");
        assert_eq!(
            code_of("/callback?state=a&code=4%2F0A%2Bx").unwrap(),
            "4/0A+x"
        );
        let denied = code_of("/callback?state=a&error=access_denied").unwrap_err();
        assert!(denied.to_string().contains("access_denied"), "{denied}");
        assert!(code_of("/callback?state=a").is_err());
    }
}
