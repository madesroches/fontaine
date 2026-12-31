//! The `[email]` configuration and the `[email]` credential entry, the `send_email` tool against a
//! `wiremock` Gmail endpoint and an in-process SMTP relay, and the Gmail loopback sign-in against
//! a `wiremock` token endpoint.

#[path = "core_common/mod.rs"]
mod common;

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::World;
use fontaine_sdk::core::config::{CliRules, Column, ConfigError, LoadParams, parse_settings};
use fontaine_sdk::core::credentials::{self, Credentials, OAuthTokens};
use fontaine_sdk::core::email_auth::{
    CLIENT_ID_KEY, CLIENT_SECRET_KEY, EmailTokenSource, GmailEndpoints, LoginError, LoginRequest,
    run_loopback_login,
};
use fontaine_sdk::core::providers::token_source::now_unix;
use fontaine_sdk::tools::email::mime::parse_mailbox;
use fontaine_sdk::tools::email::smtp::{SmtpSettings, SmtpTls};
use fontaine_sdk::tools::email::{
    AccessToken, EmailArgs, EmailConfig, Provider, Secret, SendEmail, TokenFailure,
};
use fontaine_sdk::tools::tls::{LoadedNetwork, NetworkSettings};
use futures::future::BoxFuture;
use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, SanType,
};
use rig_core::tool::{Tool, ToolContext, ToolErrorKind, ToolExecutionError};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

// ---------------------------------------------------------------------------------------------
// Configuration

const SMTP_EXAMPLE: &str = "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\nfrom = \"Fontaine <fontaine@example.com>\"\n";
const GMAIL_EXAMPLE: &str = "[email]\nprovider = \"gmail\"\nfrom = \"you@example.com\"\n";

fn parse(text: &str, column: Column) -> Result<(), ConfigError> {
    parse_settings(text, Path::new("config.toml"), column).map(|_| ())
}

#[test]
fn the_email_examples_parse_in_the_user_and_cli_columns_only() {
    for text in [SMTP_EXAMPLE, GMAIL_EXAMPLE] {
        parse(text, Column::User).unwrap();
        parse(text, Column::Cli).unwrap();
        for column in [Column::Project, Column::ProjectLocal] {
            match parse(text, column) {
                Err(ConfigError::Scope { key, .. }) => assert_eq!(key, "email", "{text}"),
                other => panic!("{column:?}: expected a scope error, got {other:?}"),
            }
        }
    }
}

#[test]
fn a_password_or_an_api_key_in_the_settings_file_is_an_unknown_key() {
    for key in ["password", "password_env", "api_key", "oauth", "endpoint"] {
        let text = format!(
            "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\nfrom = \"a@example.com\"\n{key} = \"x\"\n"
        );
        match parse(&text, Column::User) {
            Err(ConfigError::Parse { .. }) => {}
            other => panic!("`{key}` should be an unknown key, got {other:?}"),
        }
    }
}

#[test]
fn the_value_rules_refuse_bad_keys() {
    for (text, key) in [
        (SMTP_EXAMPLE.replace("Fontaine <fontaine@example.com>", "not an address"), "email.from"),
        ("[email]\nprovider = \"smtp\"\nhost = \"\"\nfrom = \"a@example.com\"\n".to_string(), "email.host"),
        ("[email]\nprovider = \"smtp\"\nhost = \"h.example.com\"\nport = 0\nfrom = \"a@example.com\"\n".to_string(), "email.port"),
        ("[email]\nprovider = \"smtp\"\nhost = \"h.example.com\"\nusername = \"\"\nfrom = \"a@example.com\"\n".to_string(), "email.username"),
        ("[email]\nprovider = \"smtp\"\nhost = \"h.example.com\"\ntimeout_secs = 0\nfrom = \"a@example.com\"\n".to_string(), "email.timeout_secs"),
        ("[email]\nprovider = \"smtp\"\nhost = \"h.example.com\"\ntimeout_secs = 601\nfrom = \"a@example.com\"\n".to_string(), "email.timeout_secs"),
    ] {
        match parse(&text, Column::User) {
            Err(ConfigError::Invalid { key: got, .. }) => assert_eq!(got, key, "{text}"),
            other => panic!("expected an invalid value for {key}, got {other:?}"),
        }
    }
}

fn email_error(result: Result<fontaine_sdk::core::config::Config, ConfigError>) -> String {
    match result {
        Err(ConfigError::Email { message }) => message,
        other => panic!("expected an [email] error, got {other:?}"),
    }
}

#[test]
fn the_cross_key_rules_name_what_is_wrong() {
    for (text, needle) in [
        (
            "[email]\nprovider = \"gmail\"\nhost = \"smtp.example.com\"\nfrom = \"a@example.com\"\n",
            "only for `provider = \"smtp\"`",
        ),
        (
            "[email]\nprovider = \"smtp\"\nfrom = \"a@example.com\"\n",
            "requires `host`",
        ),
        (
            "[email]\nfrom = \"a@example.com\"\n",
            "`provider` is required",
        ),
        (
            "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\n",
            "`from` is required",
        ),
        (
            "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\ntls = \"plaintext\"\nusername = \"me@example.com\"\nfrom = \"a@example.com\"\n",
            "cannot be combined with `username`",
        ),
    ] {
        let message = email_error({
            let w = World::new();
            w.user_file(text);
            w.load()
        });
        assert!(message.contains(needle), "{text}: {message}");
    }
}

#[test]
fn smtp_refuses_network_proxies_and_client_certificates_and_gmail_does_not() {
    let smtp =
        "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\nfrom = \"a@example.com\"\n";
    for (extra, needle) in [
        (
            "[network]\nhttps_proxy = \"http://127.0.0.1:9\"\n",
            "proxy settings do not apply to SMTP",
        ),
        (
            "[network]\nhttp_proxy = \"http://127.0.0.1:9\"\n",
            "proxy settings do not apply to SMTP",
        ),
    ] {
        let w = World::new();
        w.user_file(&format!("{smtp}{extra}"));
        let message = email_error(w.load());
        assert!(message.contains(needle), "{extra}: {message}");
    }
    // A client identity that loads is refused for SMTP all the same.
    {
        let w = World::new();
        let pki = pki();
        let me = leaf(&pki);
        let cert = w.root.join("client.pem");
        let key = w.root.join("client-key.pem");
        std::fs::write(&cert, me.cert_pem).unwrap();
        std::fs::write(&key, me.key_pem).unwrap();
        w.user_file(&format!(
            "{smtp}[network]\nclient_cert = {:?}\nclient_key = {:?}\n",
            cert.display().to_string(),
            key.display().to_string()
        ));
        let message = email_error(w.load());
        assert!(
            message.contains("client certificates do not apply to SMTP"),
            "{message}"
        );
    }
    // The environment proxy variables are refused as well, in either case.
    for name in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        let w = World::new();
        w.user_file(smtp);
        let env = |key: &str| (key == name).then(|| "http://127.0.0.1:9".into());
        let message = email_error(w.load_from(&w.work, None, &env));
        assert!(message.contains(name), "{name}: {message}");
        assert!(
            message.contains("proxy settings do not apply to SMTP"),
            "{name}: {message}"
        );
    }
    // Gmail goes through the HTTPS client, so a proxy is fine once a sign-in is stored.
    let w = World::new();
    w.user_file(&format!(
        "[network]\nhttps_proxy = \"http://127.0.0.1:9\"\n{GMAIL_EXAMPLE}"
    ));
    store_gmail(&w.data, "at-1", "rt-1", now_unix() + 3600);
    let config = w.load().unwrap();
    let built = config.email_config(&w.data).unwrap().unwrap();
    assert!(matches!(built.provider, Provider::Gmail { .. }));
}

fn store_gmail(data: &Path, access: &str, refresh: &str, expires_at: u64) {
    let extra: BTreeMap<String, String> = [
        (CLIENT_ID_KEY.to_string(), "cid".to_string()),
        (CLIENT_SECRET_KEY.to_string(), "csec".to_string()),
    ]
    .into_iter()
    .collect();
    credentials::store_email_oauth(
        data,
        &OAuthTokens {
            access: access.to_string(),
            refresh: refresh.to_string(),
            expires_at,
            extra,
        },
    )
    .unwrap();
}

#[test]
fn the_port_and_timeout_defaults_follow_the_tls_mode() {
    let base =
        "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\nfrom = \"a@example.com\"\n";
    for (extra, port, tls) in [
        ("", 465, SmtpTls::Implicit),
        ("tls = \"implicit\"\n", 465, SmtpTls::Implicit),
        ("tls = \"starttls\"\n", 587, SmtpTls::Starttls),
        ("tls = \"plaintext\"\n", 25, SmtpTls::Plaintext),
        ("tls = \"starttls\"\nport = 2525\n", 2525, SmtpTls::Starttls),
    ] {
        let w = World::new();
        w.user_file(&format!("{base}{extra}"));
        credentials::store_email_password(&w.data, "hunter2").unwrap();
        let config = w.load().unwrap();
        let built = config.email_config(&w.data).unwrap().expect("configured");
        match &built.provider {
            Provider::Smtp(settings) => {
                assert_eq!(settings.port, port, "{extra}");
                assert_eq!(settings.tls, tls, "{extra}");
                assert!(settings.username.is_none());
                assert!(settings.password.is_none());
            }
            other => panic!("expected smtp, got {other:?}"),
        }
        assert_eq!(built.timeout, Duration::from_secs(30));
    }
    let w = World::new();
    w.user_file(&format!("{base}timeout_secs = 45\n"));
    let built = w.load().unwrap().email_config(&w.data).unwrap().unwrap();
    assert_eq!(built.timeout, Duration::from_secs(45));
}

#[test]
fn an_absent_section_registers_no_tool() {
    let w = World::new();
    let config = w.load().unwrap();
    assert!(config.email_config(&w.data).unwrap().is_none());
}

#[test]
fn a_missing_credential_is_a_startup_error_and_the_email_commands_skip_it() {
    let w = World::new();
    w.user_file(GMAIL_EXAMPLE);
    let message = email_error(w.load());
    assert!(message.contains("fontaine email login gmail"), "{message}");
    // `fontaine email login gmail` still loads the config to read `[network]`.
    let config = load_without_email_credentials(&w).unwrap();
    let message = match config.email_config(&w.data) {
        Err(ConfigError::Email { message }) => message,
        other => panic!("expected an error, got {other:?}"),
    };
    assert!(message.contains("fontaine email login gmail"), "{message}");

    let smtp = "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\nusername = \"me@example.com\"\nfrom = \"a@example.com\"\n";
    for (store, needle) in [(false, "fontaine email password"), (true, "")] {
        let w = World::new();
        w.user_file(smtp);
        if store {
            credentials::store_email_password(&w.data, "hunter2").unwrap();
            w.load().unwrap();
        } else {
            let message = email_error(w.load());
            assert!(message.contains(needle), "{message}");
            assert!(load_without_email_credentials(&w).is_ok());
        }
    }
    // A relay that authenticates nothing needs no credential at all.
    let w = World::new();
    w.user_file(
        "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\nfrom = \"a@example.com\"\n",
    );
    w.load().unwrap();
}

fn load_without_email_credentials(
    w: &World,
) -> Result<fontaine_sdk::core::config::Config, ConfigError> {
    fontaine_sdk::core::config::load(&LoadParams {
        launch_dir: &w.work,
        config_dir: &w.config,
        data_dir: &w.data,
        settings_file: None,
        cli_rules: CliRules::default(),
        env: &common::no_env,
        email_credentials: false,
    })
}

#[test]
fn a_gmail_sign_in_without_the_client_pair_is_refused_at_startup() {
    let w = World::new();
    w.user_file(GMAIL_EXAMPLE);
    credentials::store_email_oauth(
        &w.data,
        &OAuthTokens {
            access: "at".into(),
            refresh: "rt".into(),
            expires_at: now_unix() + 3600,
            extra: BTreeMap::new(),
        },
    )
    .unwrap();
    // The file itself is valid; the missing pair is caught when the tool is built.
    assert!(Credentials::load(&w.data).unwrap().email_oauth().is_some());
    let message = email_error(w.load());
    assert!(
        message.contains("stored Gmail sign-in is incomplete")
            && message.contains("fontaine email login gmail"),
        "{message}"
    );
}

// ---------------------------------------------------------------------------------------------
// Credentials

fn oauth(access: &str, refresh: &str, expires_at: u64) -> OAuthTokens {
    OAuthTokens {
        access: access.to_string(),
        refresh: refresh.to_string(),
        expires_at,
        extra: [
            (CLIENT_ID_KEY.to_string(), "cid".to_string()),
            (CLIENT_SECRET_KEY.to_string(), "csec".to_string()),
        ]
        .into_iter()
        .collect(),
    }
}

#[test]
fn storing_the_password_or_the_oauth_pair_keeps_the_other_entries() {
    let w = World::new();
    credentials::store(&w.data, "work", "sk-work").unwrap();
    credentials::store_email_password(&w.data, "smtp-pass").unwrap();
    let stored = Credentials::load(&w.data).unwrap();
    assert_eq!(stored.email_password(), Some("smtp-pass"));
    assert!(stored.email_oauth().is_none());
    assert!(matches!(
        stored.account("work"),
        Some(credentials::StoredCredential::ApiKey(k)) if k == "sk-work"
    ));

    let tokens = oauth("at-1", "rt-1", 1_900_000_000);
    credentials::store_email_oauth(&w.data, &tokens).unwrap();
    let stored = Credentials::load(&w.data).unwrap();
    assert!(
        stored.email_password().is_none(),
        "the OAuth pair replaces the password"
    );
    let o = stored.email_oauth().expect("stored");
    assert_eq!((o.access.as_str(), o.refresh.as_str()), ("at-1", "rt-1"));
    assert_eq!(o.extra[CLIENT_ID_KEY], "cid");
    assert_eq!(o.extra[CLIENT_SECRET_KEY], "csec");
    assert!(matches!(
        stored.account("work"),
        Some(credentials::StoredCredential::ApiKey(k)) if k == "sk-work"
    ));
}

#[test]
fn an_entry_holding_both_a_password_and_an_oauth_pair_is_malformed() {
    let w = World::new();
    let text = "[email]\npassword = \"p\"\n\n[email.oauth]\naccess = \"a\"\nrefresh = \"r\"\nexpires_at = 1\n";
    std::fs::write(credentials::credentials_path(&w.data), text).unwrap();
    match Credentials::load(&w.data) {
        Err(ConfigError::Credentials { position: None, .. }) => {}
        Err(other) => panic!("expected a malformed credentials file, got {other:?}"),
        Ok(_) => panic!("expected a malformed credentials file, got a loaded store"),
    }
}

#[test]
fn an_unparseable_file_is_never_overwritten() {
    let w = World::new();
    let path = credentials::credentials_path(&w.data);
    std::fs::write(&path, "not = [valid").unwrap();
    assert!(credentials::store_email_password(&w.data, "p").is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not = [valid");
    assert!(credentials::store_email_oauth(&w.data, &oauth("a", "r", 1)).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not = [valid");
}

#[test]
fn removing_the_email_entry_keeps_the_others_and_reports_false_when_none() {
    let w = World::new();
    credentials::store(&w.data, "work", "sk-work").unwrap();
    assert!(
        !credentials::remove_email(&w.data).unwrap(),
        "nothing stored yet"
    );
    credentials::store_email_password(&w.data, "p").unwrap();
    assert!(credentials::remove_email(&w.data).unwrap());
    let stored = Credentials::load(&w.data).unwrap();
    assert!(stored.email_password().is_none());
    assert!(stored.account("work").is_some());
    assert!(!credentials::remove_email(&w.data).unwrap());
}

#[cfg(unix)]
#[test]
fn the_credentials_file_stays_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    credentials::store_email_password(&w.data, "p").unwrap();
    let mode = std::fs::metadata(credentials::credentials_path(&w.data))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

// ---------------------------------------------------------------------------------------------
// The Gmail provider against wiremock

struct FakeToken {
    tokens: Vec<String>,
    calls: AtomicUsize,
    invalidated: AtomicUsize,
}

impl FakeToken {
    fn new(tokens: &[&str]) -> Arc<FakeToken> {
        Arc::new(FakeToken {
            tokens: tokens.iter().map(|t| t.to_string()).collect(),
            calls: AtomicUsize::new(0),
            invalidated: AtomicUsize::new(0),
        })
    }
}

impl AccessToken for FakeToken {
    fn token(&self) -> BoxFuture<'_, Result<String, TokenFailure>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.tokens[n.min(self.tokens.len() - 1)].clone())
        })
    }

    fn invalidate(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.invalidated.fetch_add(1, Ordering::SeqCst);
        })
    }
}

/// A token source that always fails, with the message a dead sign-in carries.
struct DeadToken;

impl AccessToken for DeadToken {
    fn token(&self) -> BoxFuture<'_, Result<String, TokenFailure>> {
        Box::pin(async {
            Err(Box::new(std::io::Error::other(
                "the Gmail sign-in has ended; run `fontaine email login gmail`",
            )) as TokenFailure)
        })
    }

    fn invalidate(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Sequence {
    replies: Mutex<VecDeque<(u16, Value)>>,
    auth: Mutex<Vec<String>>,
}

impl Sequence {
    fn new(replies: &[(u16, Value)]) -> Arc<Sequence> {
        Arc::new(Sequence {
            replies: Mutex::new(replies.iter().cloned().collect()),
            auth: Mutex::new(Vec::new()),
        })
    }
}

/// `Respond` for a sequence shared with the test, which inspects it after the run.
struct SharedSequence(Arc<Sequence>);

impl Respond for SharedSequence {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        self.0.respond(request)
    }
}

impl Sequence {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let auth = request
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        self.auth.lock().unwrap().push(auth);
        let (status, body) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((500, json!({"error": {"message": "unexpected request"}})));
        ResponseTemplate::new(status).set_body_json(body)
    }
}

fn gmail_tool(
    endpoint: String,
    token: Arc<dyn AccessToken>,
    timeout: Duration,
) -> (SendEmail, Arc<Mutex<Vec<String>>>) {
    let warns = Arc::new(Mutex::new(Vec::new()));
    let sink = warns.clone();
    let config = EmailConfig::new(
        Provider::Gmail {
            endpoint: endpoint.parse().unwrap(),
            token,
        },
        parse_mailbox("Fontaine <fontaine@example.com>").unwrap(),
        timeout,
        Arc::new(LoadedNetwork::default()),
        Arc::new(move |message: &str| sink.lock().unwrap().push(message.to_string())),
    );
    (SendEmail::new(config), warns)
}

fn args() -> EmailArgs {
    EmailArgs {
        to: vec!["alice@example.com".into()],
        cc: Some(vec!["bob@example.com".into()]),
        bcc: Some(vec!["carol@example.com".into()]),
        subject: "Q3 report".into(),
        body: "hello there".into(),
        html: None,
    }
}

async fn call(tool: &SendEmail, args: EmailArgs) -> Result<String, ToolExecutionError> {
    tool.call(&mut ToolContext::new(), args).await
}

fn gmail_path() -> &'static str {
    "/gmail/v1/users/me/messages/send"
}

#[tokio::test]
async fn a_gmail_send_posts_the_base64url_mime_with_bcc_and_reports_the_id() {
    use base64::Engine as _;
    let server = MockServer::start().await;
    let sequence = Sequence::new(&[(200, json!({"id": "msg-42"}))]);
    Mock::given(method("POST"))
        .and(path(gmail_path()))
        .respond_with(SharedSequence(sequence.clone()))
        .mount(&server)
        .await;
    let token = FakeToken::new(&["tok-1"]);
    let (tool, warns) = gmail_tool(
        format!("{}{}", server.uri(), gmail_path()),
        token.clone(),
        Duration::from_secs(5),
    );
    let result = call(&tool, args()).await.unwrap();
    assert_eq!(
        result,
        "Sent the email to alice@example.com (cc: bob@example.com, 1 bcc) — subject \"Q3 report\" (message id msg-42)"
    );
    assert!(warns.lock().unwrap().is_empty());
    assert_eq!(sequence.auth.lock().unwrap().as_slice(), ["Bearer tok-1"]);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let raw = body["raw"].as_str().expect("a raw field");
    assert!(!raw.contains('='), "base64url without padding: {raw}");
    let decoded = String::from_utf8(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(raw)
            .unwrap(),
    )
    .unwrap();
    // The Gmail path keeps the Bcc header; the API strips it on delivery.
    assert!(decoded.contains("Bcc: carol@example.com\r\n"), "{decoded}");
    assert!(
        decoded.starts_with("From: \"Fontaine\" <fontaine@example.com>\r\n"),
        "{decoded}"
    );
    for header in [
        "To: alice@example.com\r\n",
        "Cc: bob@example.com\r\n",
        "Subject: Q3 report\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n",
        "Content-Transfer-Encoding: base64\r\n",
    ] {
        assert!(decoded.contains(header), "missing {header:?} in {decoded}");
    }
    assert!(decoded.contains("Message-ID: <"), "{decoded}");
    assert!(decoded.contains("@example.com>\r\n"), "{decoded}");
    // Every line but the last ends CRLF and no lone LF is present.
    let lone_lf = decoded
        .as_bytes()
        .iter()
        .enumerate()
        .filter(|(i, b)| **b == b'\n' && (*i == 0 || decoded.as_bytes()[i - 1] != b'\r'))
        .count();
    assert_eq!(lone_lf, 0, "{decoded}");
    let (head, encoded) = decoded.split_once("\r\n\r\n").expect("headers and body");
    let _ = head;
    let body_text = encoded.replace("\r\n", "");
    let text = String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(body_text.trim())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(text, "hello there");
}

#[tokio::test]
async fn a_401_refreshes_once_and_the_retry_uses_the_new_token() {
    let server = MockServer::start().await;
    let sequence = Sequence::new(&[
        (401, json!({"error": {"message": "Invalid Credentials"}})),
        (200, json!({"id": "msg-7"})),
    ]);
    Mock::given(method("POST"))
        .and(path(gmail_path()))
        .respond_with(SharedSequence(sequence.clone()))
        .mount(&server)
        .await;
    let token = FakeToken::new(&["tok-old", "tok-new"]);
    let (tool, warns) = gmail_tool(
        format!("{}{}", server.uri(), gmail_path()),
        token.clone(),
        Duration::from_secs(5),
    );
    let result = call(&tool, args()).await.unwrap();
    assert!(result.contains("message id msg-7"), "{result}");
    assert_eq!(token.invalidated.load(Ordering::SeqCst), 1);
    assert_eq!(
        sequence.auth.lock().unwrap().as_slice(),
        ["Bearer tok-old", "Bearer tok-new"]
    );
    assert!(warns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_401_after_the_refresh_fails_naming_the_login_command_and_warns_once() {
    let server = MockServer::start().await;
    let sequence = Sequence::new(&[
        (401, json!({"error": {"message": "Invalid Credentials"}})),
        (401, json!({"error": {"message": "Invalid Credentials"}})),
    ]);
    Mock::given(method("POST"))
        .and(path(gmail_path()))
        .respond_with(SharedSequence(sequence.clone()))
        .mount(&server)
        .await;
    let token = FakeToken::new(&["tok-old", "tok-new"]);
    let (tool, warns) = gmail_tool(
        format!("{}{}", server.uri(), gmail_path()),
        token.clone(),
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    assert_eq!(
        error.message(),
        "the Gmail sign-in has ended; run `fontaine email login gmail`"
    );
    assert_eq!(token.invalidated.load(Ordering::SeqCst), 1);
    assert_eq!(sequence.auth.lock().unwrap().len(), 2);
    assert_eq!(
        warns.lock().unwrap().as_slice(),
        ["the Gmail sign-in has ended; run `fontaine email login gmail`"]
    );
}

#[tokio::test]
async fn a_revoked_refresh_fails_with_the_login_command_and_warns_once_without_sending() {
    let w = World::new();
    let token_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("client_id=cid"))
        .and(body_string_contains("client_secret=csec"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
        .expect(1)
        .mount(&token_server)
        .await;
    let send_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(gmail_path()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "never"})))
        .expect(0)
        .mount(&send_server)
        .await;
    // A token that is already stale, so the first send refreshes before it posts.
    store_gmail(&w.data, "at-old", "rt-1", now_unix() + 1);
    let tokens = Credentials::load(&w.data).unwrap().email_oauth().unwrap();
    let source = EmailTokenSource::shared(
        &w.data,
        tokens,
        &LoadedNetwork::default(),
        &format!("{}/token", token_server.uri()),
    )
    .unwrap();
    let (tool, warns) = gmail_tool(
        format!("{}{}", send_server.uri(), gmail_path()),
        source,
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    assert_eq!(
        error.message(),
        "the Gmail sign-in has ended; run `fontaine email login gmail`"
    );
    assert_eq!(
        warns.lock().unwrap().as_slice(),
        ["the Gmail sign-in has ended; run `fontaine email login gmail`"]
    );
}

#[tokio::test]
async fn a_token_failure_warns_once_and_names_the_login_command() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(gmail_path()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "never"})))
        .expect(0)
        .mount(&server)
        .await;
    let (tool, warns) = gmail_tool(
        format!("{}{}", server.uri(), gmail_path()),
        Arc::new(DeadToken),
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    assert!(
        error.message().contains("fontaine email login gmail"),
        "{}",
        error.message()
    );
    assert_eq!(warns.lock().unwrap().len(), 1);
    assert_eq!(warns.lock().unwrap()[0], error.message());
}

#[tokio::test]
async fn a_403_names_the_missing_grant_and_a_400_names_from() {
    let cases: [(u16, &str, &[&str]); 4] = [
        (
            403,
            "Request had insufficient authentication scopes.",
            &["gmail.send", "fontaine email login gmail"],
        ),
        (400, "Invalid From header", &["`from`", "SendAs"]),
        (429, "User-rate limit exceeded", &["429"]),
        (500, "Backend Error", &["500"]),
    ];
    for (status, detail, needles) in cases {
        let server = MockServer::start().await;
        let sequence = Sequence::new(&[(status, json!({"error": {"message": detail}}))]);
        Mock::given(method("POST"))
            .and(path(gmail_path()))
            .respond_with(SharedSequence(sequence.clone()))
            .mount(&server)
            .await;
        let (tool, _) = gmail_tool(
            format!("{}{}", server.uri(), gmail_path()),
            FakeToken::new(&["tok-1"]),
            Duration::from_secs(5),
        );
        let error = call(&tool, args()).await.unwrap_err();
        let message = error.message().to_string();
        assert!(message.contains(detail), "{status}: {message}");
        for needle in needles {
            assert!(
                message.contains(needle),
                "{status}: {needle} not in {message}"
            );
        }
        assert_eq!(error.kind(), ToolErrorKind::Other, "{status}");
    }
}

#[tokio::test]
async fn a_gmail_timeout_is_a_timeout_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(gmail_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": "late"}))
                .set_delay(Duration::from_secs(5)),
        )
        .mount(&server)
        .await;
    let (tool, warns) = gmail_tool(
        format!("{}{}", server.uri(), gmail_path()),
        FakeToken::new(&["tok-1"]),
        Duration::from_millis(200),
    );
    let error = call(&tool, args()).await.unwrap_err();
    assert_eq!(error.kind(), ToolErrorKind::Timeout, "{}", error.message());
    assert!(error.message().contains("timed out"), "{}", error.message());
    assert!(warns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_invalid_argument_is_refused_before_any_network_call() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(gmail_path()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "never"})))
        .expect(0)
        .mount(&server)
        .await;
    let (tool, _) = gmail_tool(
        format!("{}{}", server.uri(), gmail_path()),
        FakeToken::new(&["tok-1"]),
        Duration::from_secs(5),
    );
    let mut bad = args();
    bad.to = vec!["alice@example.com, bob@example.com".into()];
    let error = call(&tool, bad).await.unwrap_err();
    assert_eq!(
        error.kind(),
        ToolErrorKind::InvalidArgs,
        "{}",
        error.message()
    );
    let mut bad = args();
    bad.to.clear();
    let error = call(&tool, bad).await.unwrap_err();
    assert_eq!(
        error.kind(),
        ToolErrorKind::InvalidArgs,
        "{}",
        error.message()
    );
}

// ---------------------------------------------------------------------------------------------
// The Gmail loopback sign-in against a wiremock token endpoint

fn callback_for(url: &str) -> (String, String) {
    let parsed = url::Url::parse(url).unwrap();
    let pairs: BTreeMap<String, String> = parsed.query_pairs().into_owned().collect();
    (pairs["redirect_uri"].clone(), pairs["state"].clone())
}

fn browser_to(target: String) {
    tokio::spawn(async move {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let _ = client.get(target).send().await;
    });
}

#[tokio::test]
async fn the_loopback_login_stores_the_pair_and_the_client_it_came_from() {
    let w = World::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=the-code"))
        .and(body_string_contains("client_id=cid"))
        .and(body_string_contains("client_secret=csec"))
        .and(body_string_contains("code_verifier="))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-1",
            "refresh_token": "rt-1",
            "expires_in": 3600,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let endpoints = GmailEndpoints {
        authorize: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
        token: format!("{}/token", server.uri()),
    };
    let before = now_unix();
    let announce = |url: &str| {
        assert!(url.contains("code_challenge_method=S256"), "{url}");
        let (redirect, state) = callback_for(url);
        browser_to(format!("{redirect}?state={state}&code=the-code"));
    };
    let tokens = run_loopback_login(LoginRequest {
        client_id: "cid",
        client_secret: "csec",
        data_dir: &w.data,
        network: &LoadedNetwork::default(),
        endpoints: &endpoints,
        announce: &announce,
    })
    .await
    .unwrap();
    assert_eq!(tokens.access, "at-1");
    assert_eq!(tokens.refresh, "rt-1");
    assert!(tokens.expires_at >= before + 3590, "{}", tokens.expires_at);
    let stored = Credentials::load(&w.data).unwrap().email_oauth().unwrap();
    assert_eq!(stored.access, "at-1");
    assert_eq!(stored.refresh, "rt-1");
    assert_eq!(stored.extra[CLIENT_ID_KEY], "cid");
    assert_eq!(stored.extra[CLIENT_SECRET_KEY], "csec");
}

#[tokio::test]
async fn a_percent_encoded_code_is_form_encoded_once_in_the_token_request() {
    let w = World::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("code=4%2F0A%2Bx"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-1",
            "refresh_token": "rt-1",
            "expires_in": 3600,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let endpoints = GmailEndpoints {
        authorize: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
        token: format!("{}/token", server.uri()),
    };
    let announce = |url: &str| {
        let (redirect, state) = callback_for(url);
        browser_to(format!("{redirect}?state={state}&code=4%2F0A%2Bx"));
    };
    let tokens = run_loopback_login(LoginRequest {
        client_id: "cid",
        client_secret: "csec",
        data_dir: &w.data,
        network: &LoadedNetwork::default(),
        endpoints: &endpoints,
        announce: &announce,
    })
    .await
    .unwrap();
    assert_eq!(tokens.access, "at-1");
}

#[tokio::test]
async fn a_callback_with_a_different_state_is_refused_and_nothing_is_stored() {
    let w = World::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-1",
            "refresh_token": "rt-1",
        })))
        .expect(0)
        .mount(&server)
        .await;
    let endpoints = GmailEndpoints {
        authorize: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
        token: format!("{}/token", server.uri()),
    };
    let announce = |url: &str| {
        let (redirect, _state) = callback_for(url);
        browser_to(format!("{redirect}?state=not-the-state&code=the-code"));
    };
    let error = run_loopback_login(LoginRequest {
        client_id: "cid",
        client_secret: "csec",
        data_dir: &w.data,
        network: &LoadedNetwork::default(),
        endpoints: &endpoints,
        announce: &announce,
    })
    .await
    .unwrap_err();
    assert!(matches!(error, LoginError::Loopback(_)), "{error}");
    assert!(error.to_string().contains("`state`"), "{error}");
    assert!(Credentials::load(&w.data).unwrap().email_oauth().is_none());
}

#[tokio::test]
async fn a_callback_reporting_an_error_stores_nothing() {
    let w = World::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let endpoints = GmailEndpoints {
        authorize: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
        token: format!("{}/token", server.uri()),
    };
    let announce = |url: &str| {
        let (redirect, state) = callback_for(url);
        browser_to(format!("{redirect}?state={state}&error=access_denied"));
    };
    let error = run_loopback_login(LoginRequest {
        client_id: "cid",
        client_secret: "csec",
        data_dir: &w.data,
        network: &LoadedNetwork::default(),
        endpoints: &endpoints,
        announce: &announce,
    })
    .await
    .unwrap_err();
    assert!(matches!(error, LoginError::Callback(_)), "{error}");
    assert!(error.to_string().contains("access_denied"), "{error}");
    assert!(Credentials::load(&w.data).unwrap().email_oauth().is_none());
}

// ---------------------------------------------------------------------------------------------
// SMTP against an in-process fake relay

struct Pki {
    ca_pem: String,
    issuer: Issuer<'static, KeyPair>,
}

struct Leaf {
    cert_der: rustls::pki_types::CertificateDer<'static>,
    key_der: Vec<u8>,
    cert_pem: String,
    key_pem: String,
}

fn pki() -> Pki {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca = params.self_signed(&key).unwrap();
    Pki {
        ca_pem: ca.pem(),
        issuer: Issuer::new(params, key),
    }
}

fn leaf(pki: &Pki) -> Leaf {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.subject_alt_names = vec![SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST))];
    params.extended_key_usages = vec![
        ExtendedKeyUsagePurpose::ServerAuth,
        ExtendedKeyUsagePurpose::ClientAuth,
    ];
    let cert = params.signed_by(&key, &pki.issuer).unwrap();
    Leaf {
        cert_der: cert.der().clone(),
        key_der: key.serialize_der(),
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
    }
}

fn acceptor(leaf: &Leaf) -> TlsAcceptor {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.cert_der.clone()],
            rustls::pki_types::PrivateKeyDer::try_from(leaf.key_der.clone()).unwrap(),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

#[derive(Default, Clone)]
struct SmtpCfg {
    implicit_tls: bool,
    starttls: bool,
    /// The mechanisms the EHLO reply advertises, such as `PLAIN LOGIN`; `None` advertises none.
    auth: Option<&'static str>,
    reject_auth: bool,
    reject_mail: Option<(u16, &'static str)>,
    reject_rcpt: Option<(u16, &'static str)>,
    reject_data_end: Option<(u16, &'static str)>,
    /// The relay never answers the EHLO, so the client times out.
    stall: bool,
    /// The relay answers the EHLO with a newline-free line longer than the reply cap.
    overlong_reply: bool,
    /// The relay accepts the message but never answers QUIT, keeping the connection open.
    stall_quit: bool,
}

#[derive(Default)]
struct Seen {
    tls: bool,
    lines: Vec<String>,
    recipients: Vec<String>,
    auth: Vec<String>,
    data: String,
}

enum Action {
    Done,
    StartTls,
}

async fn smtp_session<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    cfg: &SmtpCfg,
    seen: &Arc<Mutex<Seen>>,
    tls_active: bool,
    greet: bool,
) -> std::io::Result<Action> {
    if tls_active {
        seen.lock().unwrap().tls = true;
    }
    let mut io = BufReader::new(stream);
    let mut line = String::new();
    if greet {
        io.write_all(b"220 fake.example ESMTP\r\n").await?;
        io.flush().await?;
    }
    let mut in_data = false;
    loop {
        line.clear();
        let n = io.read_line(&mut line).await?;
        if n == 0 {
            return Ok(Action::Done);
        }
        let text = line.trim_end_matches(['\r', '\n']).to_string();
        if in_data {
            if text == "." {
                in_data = false;
                let reply = match cfg.reject_data_end {
                    Some((code, why)) => format!("{code} {why}\r\n"),
                    None => "250 queued\r\n".to_string(),
                };
                io.write_all(reply.as_bytes()).await?;
                io.flush().await?;
            } else {
                let mut seen = seen.lock().unwrap();
                seen.data.push_str(&text);
                seen.data.push_str("\r\n");
            }
            continue;
        }
        seen.lock().unwrap().lines.push(text.clone());
        let upper = text.to_ascii_uppercase();
        let word = upper.split_whitespace().next().unwrap_or("");
        let reply = match word {
            "EHLO" => {
                if cfg.stall {
                    return std::future::pending().await;
                }
                if cfg.overlong_reply {
                    io.write_all(b"250 ").await?;
                    io.write_all(&[b'x'; 8192]).await?;
                    io.write_all(&[b'x'; 8192]).await?;
                    io.flush().await?;
                    return Ok(Action::Done);
                }
                let mut caps = vec!["250-fake.example".to_string()];
                if cfg.starttls && !tls_active {
                    caps.push("250-STARTTLS".to_string());
                }
                if let Some(auth) = cfg.auth {
                    caps.push(format!("250-AUTH {auth}"));
                }
                caps.push("250 SIZE 100000".to_string());
                format!("{}\r\n", caps.join("\r\n"))
            }
            "STARTTLS" => {
                io.write_all(b"220 go ahead\r\n").await?;
                io.flush().await?;
                return Ok(Action::StartTls);
            }
            "AUTH" => {
                let mech = upper.split_whitespace().nth(1).unwrap_or("");
                if cfg.reject_auth {
                    "535 5.7.8 authentication failed\r\n".to_string()
                } else if mech == "PLAIN" {
                    let payload = text.split_whitespace().nth(2).unwrap_or("").to_string();
                    seen.lock().unwrap().auth.push(payload);
                    "235 2.7.0 ok\r\n".to_string()
                } else if mech == "LOGIN" {
                    io.write_all(b"334 VXNlcm5hbWU6\r\n").await?;
                    io.flush().await?;
                    let mut user = String::new();
                    io.read_line(&mut user).await?;
                    seen.lock()
                        .unwrap()
                        .auth
                        .push(user.trim_end_matches(['\r', '\n']).to_string());
                    io.write_all(b"334 UGFzc3dvcmQ6\r\n").await?;
                    io.flush().await?;
                    let mut pass = String::new();
                    io.read_line(&mut pass).await?;
                    seen.lock()
                        .unwrap()
                        .auth
                        .push(pass.trim_end_matches(['\r', '\n']).to_string());
                    "235 2.7.0 ok\r\n".to_string()
                } else {
                    "504 5.5.4 unrecognized mechanism\r\n".to_string()
                }
            }
            "MAIL" => match cfg.reject_mail {
                Some((code, why)) => format!("{code} {why}\r\n"),
                None => "250 2.1.0 ok\r\n".to_string(),
            },
            "RCPT" => {
                seen.lock().unwrap().recipients.push(text.clone());
                match cfg.reject_rcpt {
                    Some((code, why)) => format!("{code} {why}\r\n"),
                    None => "250 2.1.5 ok\r\n".to_string(),
                }
            }
            "DATA" => {
                in_data = true;
                "354 go ahead\r\n".to_string()
            }
            "QUIT" => {
                if cfg.stall_quit {
                    return std::future::pending().await;
                }
                io.write_all(b"221 bye\r\n").await?;
                io.flush().await?;
                return Ok(Action::Done);
            }
            _ => "250 ok\r\n".to_string(),
        };
        io.write_all(reply.as_bytes()).await?;
        io.flush().await?;
    }
}

struct FakeSmtp {
    addr: SocketAddr,
    ca_pem: String,
    seen: Arc<Mutex<Seen>>,
}

async fn fake_smtp(cfg: SmtpCfg) -> FakeSmtp {
    let pki = pki();
    let leaf = leaf(&pki);
    let acceptor = acceptor(&leaf);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let task_seen = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            let cfg = cfg.clone();
            let seen = task_seen.clone();
            tokio::spawn(async move {
                if cfg.stall {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    return;
                }
                if cfg.implicit_tls {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let _ = smtp_session(&mut tls, &cfg, &seen, true, true).await;
                    return;
                }
                let mut tcp = tcp;
                if let Ok(Action::StartTls) = smtp_session(&mut tcp, &cfg, &seen, false, true).await
                {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let _ = smtp_session(&mut tls, &cfg, &seen, true, false).await;
                }
            });
        }
    });
    FakeSmtp {
        addr,
        ca_pem: pki.ca_pem,
        seen,
    }
}

fn trust_for(ca_pem: &str) -> rustls::ClientConfig {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ca.pem");
    std::fs::write(&path, ca_pem).unwrap();
    let network = NetworkSettings {
        ca_bundle: Some(path),
        ..Default::default()
    }
    .load()
    .unwrap();
    (*network.smtp_client_config().unwrap()).clone()
}

fn smtp_tool(
    relay: &FakeSmtp,
    tls: SmtpTls,
    username: Option<&str>,
    password: Option<&str>,
    timeout: Duration,
) -> (SendEmail, Arc<Mutex<Vec<String>>>) {
    let warns = Arc::new(Mutex::new(Vec::new()));
    let sink = warns.clone();
    let settings = SmtpSettings {
        host: "127.0.0.1".to_string(),
        port: relay.addr.port(),
        tls,
        username: username.map(str::to_string),
        password: password.map(Secret::new),
        trust: Arc::new(trust_for(&relay.ca_pem)),
    };
    let config = EmailConfig::new(
        Provider::Smtp(settings),
        parse_mailbox("Fontaine <fontaine@example.com>").unwrap(),
        timeout,
        Arc::new(LoadedNetwork::default()),
        Arc::new(move |message: &str| sink.lock().unwrap().push(message.to_string())),
    );
    (SendEmail::new(config), warns)
}

fn decoded_data(seen: &Seen) -> String {
    use base64::Engine as _;
    let (_, encoded) = seen.data.split_once("\r\n\r\n").expect("headers and body");
    let text = encoded.replace("\r\n", "");
    String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(text.trim())
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn a_plaintext_relay_with_no_auth_gets_the_envelope_without_bcc() {
    let relay = fake_smtp(SmtpCfg::default()).await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        None,
        None,
        Duration::from_secs(5),
    );
    let result = call(&tool, args()).await.unwrap();
    assert_eq!(
        result,
        "Sent the email to alice@example.com (cc: bob@example.com, 1 bcc) — subject \"Q3 report\""
    );
    assert!(warns.lock().unwrap().is_empty());
    let seen = relay.seen.lock().unwrap();
    assert!(!seen.tls);
    assert!(seen.auth.is_empty(), "no AUTH without a username");
    assert_eq!(
        seen.recipients,
        [
            "RCPT TO:<alice@example.com>",
            "RCPT TO:<bob@example.com>",
            "RCPT TO:<carol@example.com>",
        ]
    );
    assert!(
        seen.lines
            .iter()
            .any(|l| l == "MAIL FROM:<fontaine@example.com>"),
        "{:?}",
        seen.lines
    );
    assert!(
        seen.lines.iter().any(|l| l == "EHLO example.com"),
        "{:?}",
        seen.lines
    );
    assert!(!seen.data.contains("Bcc:"), "{}", seen.data);
    assert!(
        seen.data
            .starts_with("From: \"Fontaine\" <fontaine@example.com>\r\n"),
        "{}",
        seen.data
    );
    assert!(
        seen.data.contains("Content-Transfer-Encoding: base64\r\n"),
        "{}",
        seen.data
    );
    assert_eq!(decoded_data(&seen), "hello there");
}

#[tokio::test]
async fn an_implicit_tls_relay_gets_auth_plain_and_the_password_never_leaks() {
    let relay = fake_smtp(SmtpCfg {
        implicit_tls: true,
        auth: Some("PLAIN LOGIN"),
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Implicit,
        Some("fontaine@example.com"),
        Some("hunter2"),
        Duration::from_secs(5),
    );
    let result = call(&tool, args()).await.unwrap();
    assert!(result.starts_with("Sent the email"), "{result}");
    assert!(warns.lock().unwrap().is_empty());
    let seen = relay.seen.lock().unwrap();
    assert!(seen.tls, "the connection was TLS");
    assert_eq!(seen.auth.len(), 1, "{:?}", seen.auth);
    use base64::Engine as _;
    let payload = base64::engine::general_purpose::STANDARD
        .decode(&seen.auth[0])
        .unwrap();
    assert_eq!(payload, b"\0fontaine@example.com\0hunter2");
    assert!(!result.contains("hunter2"));
}

#[tokio::test]
async fn a_starttls_relay_gets_auth_login_after_the_upgrade() {
    let relay = fake_smtp(SmtpCfg {
        starttls: true,
        auth: Some("LOGIN"),
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Starttls,
        Some("me@example.com"),
        Some("hunter2"),
        Duration::from_secs(5),
    );
    call(&tool, args()).await.unwrap();
    assert!(warns.lock().unwrap().is_empty());
    let seen = relay.seen.lock().unwrap();
    assert!(seen.tls, "STARTTLS upgraded the connection");
    use base64::Engine as _;
    let decoded: Vec<String> = seen
        .auth
        .iter()
        .map(|a| {
            String::from_utf8(base64::engine::general_purpose::STANDARD.decode(a).unwrap()).unwrap()
        })
        .collect();
    assert_eq!(decoded, ["me@example.com", "hunter2"]);
    let starttls_at = seen
        .lines
        .iter()
        .position(|l| l == "STARTTLS")
        .expect("STARTTLS was sent");
    let data_at = seen.lines.iter().position(|l| l == "DATA").unwrap();
    assert!(starttls_at < data_at);
}

#[tokio::test]
async fn a_535_refusal_names_the_password_command_and_warns_once() {
    let relay = fake_smtp(SmtpCfg {
        auth: Some("PLAIN"),
        reject_auth: true,
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        Some("me@example.com"),
        Some("wrong-pass"),
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    assert_eq!(
        error.message(),
        "the SMTP relay rejected the username or password; run `fontaine email password`"
    );
    assert!(!error.message().contains("wrong-pass"));
    assert_eq!(
        warns.lock().unwrap().as_slice(),
        ["the SMTP relay rejected the username or password; run `fontaine email password`"]
    );
    assert!(
        relay.seen.lock().unwrap().recipients.is_empty(),
        "nothing was sent"
    );
}

#[tokio::test]
async fn a_relay_advertising_no_auth_mechanism_is_an_error_and_nothing_is_sent() {
    let relay = fake_smtp(SmtpCfg {
        auth: None,
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        Some("me@example.com"),
        Some("hunter2"),
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    assert!(
        error
            .message()
            .contains("advertises neither AUTH PLAIN nor AUTH LOGIN"),
        "{}",
        error.message()
    );
    assert!(
        warns.lock().unwrap().is_empty(),
        "not a credential rejection"
    );
    assert!(relay.seen.lock().unwrap().recipients.is_empty());
}

#[tokio::test]
async fn a_535_on_mail_from_carries_the_code_and_text_without_a_password_warning() {
    let relay = fake_smtp(SmtpCfg {
        reject_mail: Some((535, "5.7.1 sender denied")),
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        None,
        None,
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    let message = error.message();
    assert!(message.contains("535"), "{message}");
    assert!(message.contains("sender denied"), "{message}");
    assert!(!message.contains("username or password"), "{message}");
    assert_eq!(error.kind(), ToolErrorKind::Other, "{message}");
    assert!(warns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_5xx_reply_carries_the_code_and_the_relays_text() {
    let relay = fake_smtp(SmtpCfg {
        reject_data_end: Some((554, "5.7.1 rejected for policy")),
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        None,
        None,
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    let message = error.message();
    assert!(message.contains("554"), "{message}");
    assert!(message.contains("rejected for policy"), "{message}");
    assert_eq!(error.kind(), ToolErrorKind::Other, "{message}");
    assert!(warns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_recipient_is_reported_with_the_command_and_code() {
    let relay = fake_smtp(SmtpCfg {
        reject_rcpt: Some((550, "5.1.1 no such user")),
        ..Default::default()
    })
    .await;
    let (tool, _) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        None,
        None,
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    let message = error.message();
    assert!(message.contains("550"), "{message}");
    assert!(message.contains("no such user"), "{message}");
    assert!(message.contains("RCPT"), "{message}");
}

#[tokio::test]
async fn a_relay_that_never_answers_is_a_timeout_error() {
    let relay = fake_smtp(SmtpCfg {
        stall: true,
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        None,
        None,
        Duration::from_millis(200),
    );
    let error = call(&tool, args()).await.unwrap_err();
    assert_eq!(error.kind(), ToolErrorKind::Timeout, "{}", error.message());
    assert!(error.message().contains("timed out"), "{}", error.message());
    assert!(warns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_relay_that_never_answers_quit_still_reports_the_send_as_delivered() {
    let relay = fake_smtp(SmtpCfg {
        stall_quit: true,
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        None,
        None,
        Duration::from_secs(1),
    );
    let started = std::time::Instant::now();
    let result = call(&tool, args()).await.unwrap();
    assert_eq!(
        result,
        "Sent the email to alice@example.com (cc: bob@example.com, 1 bcc) — subject \"Q3 report\""
    );
    assert!(warns.lock().unwrap().is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the stalled QUIT waited for the send timeout"
    );
}

#[tokio::test]
async fn an_overlong_reply_line_is_refused_without_waiting_for_the_timeout() {
    let relay = fake_smtp(SmtpCfg {
        overlong_reply: true,
        ..Default::default()
    })
    .await;
    let (tool, warns) = smtp_tool(
        &relay,
        SmtpTls::Plaintext,
        None,
        None,
        Duration::from_secs(10),
    );
    let started = std::time::Instant::now();
    let error = call(&tool, args()).await.unwrap_err();
    let message = error.message();
    assert!(
        message.contains("the SMTP send failed") && message.contains("the reply is too long"),
        "{message}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "it waited for the timeout instead of refusing the line"
    );
    assert!(warns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_starttls_relay_that_does_not_advertise_it_is_refused() {
    let relay = fake_smtp(SmtpCfg::default()).await;
    let (tool, _) = smtp_tool(
        &relay,
        SmtpTls::Starttls,
        None,
        None,
        Duration::from_secs(5),
    );
    let error = call(&tool, args()).await.unwrap_err();
    assert!(
        error.message().contains("does not advertise STARTTLS"),
        "{}",
        error.message()
    );
}
