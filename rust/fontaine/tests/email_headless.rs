//! `fontaine -p` with the built-in `send_email` tool: absent without `[email]`, denied in headless
//! manual without an allow rule, delivered to a local plaintext relay with one, and
//! guardian-judged in `auto` with no credential in the request.

mod common;

use std::sync::{Arc, Mutex};

use common::{Endpoint, Route, Sandbox, Turn, Wire};
use fontaine_sdk::core::credentials::{self, OAuthTokens};
use fontaine_testkit::guardian::verdict;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

#[derive(Default)]
struct RelaySeen {
    connections: usize,
    recipients: Vec<String>,
    data: String,
}

struct Relay {
    port: u16,
    seen: Arc<Mutex<RelaySeen>>,
}

/// A plaintext SMTP relay that authenticates nothing: it greets, accepts every recipient,
/// collects the DATA bytes and answers 250.
async fn relay() -> Relay {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(RelaySeen::default()));
    let task_seen = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let seen = task_seen.clone();
            tokio::spawn(async move {
                seen.lock().unwrap().connections += 1;
                let mut io = BufReader::new(tcp);
                let _ = io.write_all(b"220 relay.example ESMTP\r\n").await;
                let _ = io.flush().await;
                let mut line = String::new();
                let mut in_data = false;
                loop {
                    line.clear();
                    match io.read_line(&mut line).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                    let text = line.trim_end_matches(['\r', '\n']).to_string();
                    if in_data {
                        if text == "." {
                            in_data = false;
                            let _ = io.write_all(b"250 queued\r\n").await;
                        } else {
                            let mut seen = seen.lock().unwrap();
                            seen.data.push_str(&text);
                            seen.data.push_str("\r\n");
                        }
                        let _ = io.flush().await;
                        continue;
                    }
                    let upper = text.to_ascii_uppercase();
                    let word = upper.split_whitespace().next().unwrap_or("");
                    let reply: &[u8] = match word {
                        "EHLO" => b"250-relay.example\r\n250 SIZE 100000\r\n",
                        "RCPT" => {
                            seen.lock().unwrap().recipients.push(text.clone());
                            b"250 ok\r\n"
                        }
                        "DATA" => {
                            in_data = true;
                            b"354 go ahead\r\n"
                        }
                        "QUIT" => {
                            let _ = io.write_all(b"221 bye\r\n").await;
                            let _ = io.flush().await;
                            return;
                        }
                        _ => b"250 ok\r\n",
                    };
                    let _ = io.write_all(reply).await;
                    let _ = io.flush().await;
                }
            });
        }
    });
    Relay { port, seen }
}

/// Appends settings to the sandbox's user config, keeping the scripted model `compatible` set.
fn add_config(s: &Sandbox, extra: &str) {
    let path = s.config.join("config.toml");
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    text.push('\n');
    text.push_str(extra);
    s.user_config(&text);
}

fn email_block(port: u16) -> String {
    format!(
        "[email]\nprovider = \"smtp\"\nhost = \"127.0.0.1\"\nport = {port}\ntls = \"plaintext\"\nfrom = \"Fontaine <fontaine@example.com>\"\n"
    )
}

fn send_args() -> Value {
    json!({
        "to": ["alice@example.com"],
        "subject": "Q3 report",
        "body": "the report body",
    })
}

fn of_type<'a>(lines: &'a [Value], kind: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["type"] == kind).collect()
}

fn decoded_body(data: &str) -> String {
    use base64::Engine as _;
    let (_, encoded) = data.split_once("\r\n\r\n").expect("headers and body");
    let text = encoded.replace("\r\n", "");
    String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(text.trim())
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_email_section_the_model_is_not_offered_send_email() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "send_email", send_args()),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let out = s
        .headless(&["--output-format", "stream-json", "send the report"])
        .await;
    // A call to the tool the session never registered ends the run as an undefined tool call.
    assert_eq!(out.code, Some(1), "{}", out.stderr);
    let lines = out.lines();
    let init = &lines[0];
    assert_eq!(init["type"], "init");
    let tools: Vec<&str> = init["tools"]
        .as_array()
        .expect("the init event lists the tools")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!tools.contains(&"send_email"), "{tools:?}");
    let requests = endpoint.requests().await;
    let offered: Vec<&str> = requests[0]["tools"]
        .as_array()
        .expect("the request carries a tool list")
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert!(!offered.contains(&"send_email"), "{offered:?}");
    let last = lines.iter().rev().find(|l| l["type"] == "result").unwrap();
    assert_eq!(last["subtype"], "error_during_execution");
    assert!(
        last["error"].as_str().unwrap().contains("send_email"),
        "{}",
        last["error"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn in_headless_manual_a_send_is_denied_without_an_allow_rule_and_the_relay_sees_nothing() {
    let relay = relay().await;
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "send_email", send_args()),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    add_config(&s, &email_block(relay.port));
    let out = s
        .headless(&["--output-format", "stream-json", "send the report"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let result = of_type(&lines, "tool_result");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["success"], json!(false));
    assert!(
        result[0]["text"].as_str().unwrap().contains("denied"),
        "{}",
        result[0]["text"]
    );
    let decisions = of_type(&lines, "gate_decision");
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["decision"], "deny");
    assert_eq!(decisions[0]["tool"], "send_email");
    assert_eq!(decisions[0]["tier"], "mode");
    // The prompt became a denial nobody answered: no connection reached the relay.
    assert_eq!(relay.seen.lock().unwrap().connections, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deny_rule_refuses_a_send_before_any_network_io() {
    let relay = relay().await;
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "send_email", send_args()),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    // Even with an allow rule present, the deny rule wins.
    add_config(
        &s,
        &format!(
            "[permissions]\nallow = [\"send_email\"]\ndeny = [\"send_email\"]\n{}",
            email_block(relay.port)
        ),
    );
    let out = s
        .headless(&["--output-format", "stream-json", "send the report"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let result = of_type(&lines, "tool_result");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["success"], json!(false));
    let decisions = of_type(&lines, "gate_decision");
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    assert_eq!(decisions[0]["decision"], "deny");
    assert_eq!(decisions[0]["tool"], "send_email");
    assert_eq!(decisions[0]["tier"], "deny_rule");
    // The deny rule stopped the call before any connection reached the relay.
    assert_eq!(relay.seen.lock().unwrap().connections, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_rule_lets_the_send_reach_the_relay() {
    let relay = relay().await;
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "send_email", send_args()),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    add_config(
        &s,
        &format!(
            "[permissions]\nallow = [\"send_email\"]\n{}",
            email_block(relay.port)
        ),
    );
    let out = s
        .headless(&["--output-format", "stream-json", "send the report"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let result = of_type(&lines, "tool_result");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["success"], json!(true), "{}", result[0]);
    assert_eq!(
        result[0]["text"],
        "Sent the email to alice@example.com — subject \"Q3 report\""
    );
    let seen = relay.seen.lock().unwrap();
    assert_eq!(seen.connections, 1);
    assert_eq!(seen.recipients, ["RCPT TO:<alice@example.com>"]);
    assert!(
        seen.data
            .starts_with("From: \"Fontaine\" <fontaine@example.com>\r\n"),
        "{}",
        seen.data
    );
    assert!(
        seen.data.contains("Subject: Q3 report\r\n"),
        "{}",
        seen.data
    );
    assert!(!seen.data.contains("Bcc:"), "{}", seen.data);
    assert_eq!(decoded_body(&seen.data), "the report body");
}

#[tokio::test(flavor = "multi_thread")]
async fn in_auto_mode_the_send_reaches_the_guardian_with_the_recipients_and_body_and_no_credential()
{
    let agent = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "send_email", send_args()),
            Turn::text("done"),
        ],
    )
    .await;
    let guardian = Endpoint::start(
        Wire::Chat,
        vec![Turn::tool(
            "g1",
            "submit",
            verdict("deny", "Data Exfiltration", 0.95),
        )],
    )
    .await;
    let s = Sandbox::new();
    s.user_config(&format!(
        "[accounts.agent]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"scripted\"]\n\n[accounts.judge]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"scripted\"]\n\n[model]\nmodel = \"agent/scripted\"\n\n[guardian]\nmodel = \"judge/scripted\"\n\n[email]\nprovider = \"gmail\"\nfrom = \"you@example.com\"\n",
        agent.url(),
        guardian.url()
    ));
    let extra = [
        (
            fontaine_sdk::core::email_auth::CLIENT_ID_KEY.to_string(),
            "client-id-value".to_string(),
        ),
        (
            fontaine_sdk::core::email_auth::CLIENT_SECRET_KEY.to_string(),
            "client-secret-value".to_string(),
        ),
    ]
    .into_iter()
    .collect();
    credentials::store_email_oauth(
        &s.data,
        &OAuthTokens {
            access: "gmail-access-value".to_string(),
            refresh: "gmail-refresh-value".to_string(),
            expires_at: 4_000_000_000,
            extra,
        },
    )
    .unwrap();
    let out = s
        .run(&[
            "-p",
            "--permission-mode",
            "auto",
            "--output-format",
            "stream-json",
            "send the report",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let decisions = of_type(&lines, "gate_decision");
    assert_eq!(decisions.len(), 1, "{lines:?}");
    assert_eq!(decisions[0]["tool"], "send_email");
    assert_eq!(decisions[0]["tier"], "guardian");
    assert_eq!(decisions[0]["decision"], "deny");
    let result = of_type(&lines, "tool_result");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["success"], json!(false));

    // The guardian saw the recipients and the whole body, and no credential.
    let asked = guardian.requests().await;
    assert_eq!(asked.len(), 1);
    let text = asked[0].to_string();
    assert!(
        text.contains("alice@example.com"),
        "the recipients reach the guardian"
    );
    assert!(
        text.contains("the report body"),
        "the body reaches the guardian"
    );
    for secret in [
        "gmail-access-value",
        "gmail-refresh-value",
        "client-secret-value",
        "client-id-value",
    ] {
        assert!(
            !text.contains(secret),
            "a credential reached the guardian: {secret}"
        );
    }
    // The agent never sent anything: the guardian denied the call.
    let agent_asked = agent.requests().await;
    assert_eq!(
        agent_asked.len(),
        2,
        "the tool result came back to the model"
    );
    assert!(!agent_asked[1].to_string().contains("gmail-access-value"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_settings_file_with_an_email_password_exits_two_and_writes_no_credential() {
    let s = Sandbox::new();
    let settings = s.work.join("extra.toml");
    std::fs::write(
        &settings,
        "[email]\nprovider = \"smtp\"\nhost = \"smtp.example.com\"\nfrom = \"a@example.com\"\npassword = \"hunter2\"\n",
    )
    .unwrap();
    let out = s
        .headless(&["--settings", settings.to_str().unwrap(), "send the report"])
        .await;
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(out.stderr.contains("invalid settings"), "{}", out.stderr);
    assert!(out.stderr.contains("password"), "{}", out.stderr);
    assert!(out.stderr.contains("extra.toml"), "{}", out.stderr);
    assert!(!out.stderr.contains("hunter2"), "{}", out.stderr);
    let path = credentials::credentials_path(&s.data);
    assert!(
        !path.exists(),
        "no email credential was written to {}",
        path.display()
    );
}

// ---------------------------------------------------------------------------------------------
// A TLS relay that refuses AUTH: the credential-rejection warning reaches stderr once.

const REJECTED: &str =
    "the SMTP relay rejected the username or password; run `fontaine email password`";

struct RefusingRelay {
    port: u16,
    ca_pem: String,
}

fn refusing_pki() -> (String, rustls::pki_types::CertificateDer<'static>, Vec<u8>) {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages = vec![
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::CrlSign,
    ];
    let ca = params.self_signed(&key).unwrap();
    let issuer = rcgen::Issuer::new(params, key);
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let mut leaf_params = rcgen::CertificateParams::new(Vec::new()).unwrap();
    leaf_params.subject_alt_names = vec![rcgen::SanType::IpAddress(std::net::IpAddr::V4(
        std::net::Ipv4Addr::LOCALHOST,
    ))];
    leaf_params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
    (ca.pem(), leaf.der().clone(), leaf_key.serialize_der())
}

async fn refusing_relay() -> RefusingRelay {
    let (ca_pem, cert, key) = refusing_pki();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert],
            rustls::pki_types::PrivateKeyDer::try_from(key).unwrap(),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut io = BufReader::new(tls);
                let _ = io.write_all(b"220 relay.example ESMTP\r\n").await;
                let _ = io.flush().await;
                let mut line = String::new();
                loop {
                    line.clear();
                    match io.read_line(&mut line).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                    let text = line.trim_end_matches(['\r', '\n']).to_string();
                    let upper = text.to_ascii_uppercase();
                    let word = upper.split_whitespace().next().unwrap_or("");
                    let reply: &[u8] = match word {
                        "EHLO" => b"250-relay.example\r\n250 AUTH PLAIN LOGIN\r\n",
                        "AUTH" => b"535 5.7.8 authentication failed\r\n",
                        "QUIT" => {
                            let _ = io.write_all(b"221 bye\r\n").await;
                            let _ = io.flush().await;
                            return;
                        }
                        _ => b"250 ok\r\n",
                    };
                    let _ = io.write_all(reply).await;
                    let _ = io.flush().await;
                }
            });
        }
    });
    RefusingRelay { port, ca_pem }
}

fn tls_email_block(port: u16) -> String {
    format!(
        "[email]\nprovider = \"smtp\"\nhost = \"127.0.0.1\"\nport = {port}\ntls = \"implicit\"\nusername = \"me@example.com\"\nfrom = \"Fontaine <fontaine@example.com>\"\n"
    )
}

/// The `fontaine: warning:` lines that are the credential-rejection warning (auto mode prints
/// an unrelated setup notice of its own).
fn rejection_warnings(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|l| l.starts_with("fontaine: warning:") && l.contains("SMTP relay rejected"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_535_in_headless_manual_prints_one_warning_on_stderr_and_leaks_no_password() {
    let relay = refusing_relay().await;
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "send_email", send_args()),
            Turn::text("could not send"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let ca = s.add_file("ca.pem", &relay.ca_pem);
    add_config(
        &s,
        &format!(
            "[permissions]\nallow = [\"send_email\"]\n[network]\nca_bundle = {:?}\n{}",
            ca.display().to_string(),
            tls_email_block(relay.port)
        ),
    );
    credentials::store_email_password(&s.data, "wrong-pass").unwrap();
    let out = s
        .headless(&["--output-format", "stream-json", "send the report"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let result = of_type(&lines, "tool_result");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["success"], json!(false));
    assert_eq!(result[0]["text"], REJECTED);
    assert_eq!(
        rejection_warnings(&out.stderr),
        [format!("fontaine: warning: {REJECTED}")]
    );
    assert!(!out.stderr.contains("wrong-pass") && !out.stdout.contains("wrong-pass"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_535_in_afk_prints_one_warning_on_stderr_after_the_guardian_allows_the_call() {
    let relay = refusing_relay().await;
    let agent = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "send_email", send_args()),
            Turn::text("could not send"),
        ],
    )
    .await;
    let judge = Endpoint::start_routed(
        Wire::Chat,
        vec![
            Route::new(
                "Adjudicate the tool call",
                vec![Turn::tool("g1", "submit", verdict("allow", "allow", 0.95))],
            ),
            Route::new(
                "Review the activity below",
                vec![Turn::tool("v1", "submit", json!({"suspected": []}))],
            ),
        ],
    )
    .await;
    let s = Sandbox::new();
    let ca = s.work.join("ca.pem");
    std::fs::write(&ca, &relay.ca_pem).unwrap();
    s.user_config(&format!(
        "[accounts.agent]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"scripted\"]\n\n[accounts.judge]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"scripted\"]\n\n[model]\nmodel = \"agent/scripted\"\n\n[guardian]\nmodel = \"judge/scripted\"\n\n[network]\nca_bundle = {:?}\n{}",
        agent.url(),
        judge.url(),
        ca.display().to_string(),
        tls_email_block(relay.port)
    ));
    credentials::store_email_password(&s.data, "wrong-pass").unwrap();
    let out = s
        .run(&[
            "-p",
            "--afk",
            "--output-format",
            "stream-json",
            "send the report",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let decisions = of_type(&lines, "gate_decision");
    assert!(
        decisions.iter().any(|d| d["tool"] == "send_email"
            && d["tier"] == "guardian"
            && d["decision"] == "allow"),
        "{decisions:?}"
    );
    let result = of_type(&lines, "tool_result");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["success"], json!(false));
    assert_eq!(result[0]["text"], REJECTED);
    assert_eq!(
        rejection_warnings(&out.stderr),
        [format!("fontaine: warning: {REJECTED}")]
    );
    assert!(!out.stderr.contains("wrong-pass") && !out.stdout.contains("wrong-pass"));
}
