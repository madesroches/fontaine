//! `fontaine email` drives the binary against a temp config and data directory.

mod common;

use common::Sandbox;
use fontaine_sdk::core::credentials::{self, Credentials, OAuthTokens};
use tokio::io::{AsyncBufReadExt, BufReader};

fn sandbox() -> Sandbox {
    Sandbox::compatible("http://127.0.0.1:9")
}

#[tokio::test]
async fn logout_removes_the_stored_entry_and_reports_when_there_is_none() {
    let s = sandbox();
    let out = s.run(&["email", "logout"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains("no email credential is stored"),
        "{}",
        out.stderr
    );

    credentials::store(&s.data, "work", "sk-work").unwrap();
    credentials::store_email_password(&s.data, "hunter2").unwrap();
    let out = s.run(&["email", "logout"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stdout.contains("Deleted the stored email credential."),
        "{}",
        out.stdout
    );
    let stored = Credentials::load(&s.data).unwrap();
    assert!(stored.email_password().is_none());
    assert!(stored.account("work").is_some(), "other entries are kept");

    let out = s.run(&["email", "logout"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
}

#[tokio::test]
async fn password_refuses_a_stdin_that_is_not_a_terminal_and_stores_nothing() {
    let s = sandbox();
    let out = s.run_with_stdin(&["email", "password"], "hunter2\n").await;
    assert_eq!(out.code, Some(2), "{}\n{}", out.stdout, out.stderr);
    assert!(out.stderr.contains("terminal"), "{}", out.stderr);
    assert!(!out.stdout.contains("hunter2") && !out.stderr.contains("hunter2"));
    assert!(
        Credentials::load(&s.data)
            .unwrap()
            .email_password()
            .is_none(),
        "nothing was stored"
    );
}

#[tokio::test]
async fn login_gmail_without_a_terminal_refuses_when_the_client_pair_must_be_typed() {
    let s = sandbox();
    s.user_config("[email]\nprovider = \"gmail\"\nfrom = \"you@example.com\"\n");
    let out = s
        .run_with_stdin(&["email", "login", "gmail"], "cid\ncsec\n")
        .await;
    assert_eq!(out.code, Some(2), "{}\n{}", out.stdout, out.stderr);
    assert!(out.stderr.contains("not a terminal"), "{}", out.stderr);
    assert!(
        Credentials::load(&s.data).unwrap().email_oauth().is_none(),
        "nothing was stored"
    );
}

#[tokio::test]
async fn a_stored_client_pair_needs_no_terminal_to_start_the_login() {
    let s = sandbox();
    s.user_config("[email]\nprovider = \"gmail\"\nfrom = \"you@example.com\"\n");
    // The client pair is already stored, so the command starts the flow (and waits for the
    // browser) instead of refusing for a non-terminal stdin.
    let extra = [
        (
            fontaine_sdk::core::email_auth::CLIENT_ID_KEY.to_string(),
            "cid".to_string(),
        ),
        (
            fontaine_sdk::core::email_auth::CLIENT_SECRET_KEY.to_string(),
            "csec".to_string(),
        ),
    ]
    .into_iter()
    .collect();
    credentials::store_email_oauth(
        &s.data,
        &OAuthTokens {
            access: "at".into(),
            refresh: "rt".into(),
            expires_at: 1,
            extra,
        },
    )
    .unwrap();
    let mut cmd = s.command(&["email", "login", "gmail"]);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut lines = BufReader::new(stdout).lines();
    let mut url = None;
    let read = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while let Ok(Some(line)) = lines.next_line().await {
            if line.starts_with("https://accounts.google.com/o/oauth2/v2/auth?") {
                url = Some(line);
                break;
            }
        }
    })
    .await;
    let _ = child.kill().await;
    let _ = child.wait().await;
    assert!(read.is_ok(), "the login printed no authorize URL");
    let url = url.expect("the login printed the authorize URL");
    assert!(
        url.contains("client_id=cid"),
        "the stored client pair was used: {url}"
    );
}

#[tokio::test]
async fn email_usage_errors_exit_two() {
    let s = sandbox();
    let out = s.run(&["email"]).await;
    assert_eq!(out.code, Some(2), "{}\n{}", out.stdout, out.stderr);
    let out = s.run(&["email", "login", "imap"]).await;
    assert_eq!(out.code, Some(2), "{}\n{}", out.stdout, out.stderr);
}
