//! Scrubs secrets from text that leaves the machine (a bug report) or lands in a file the user
//! shares (a draft). Known secret values are replaced first, then a token-shape pass catches
//! keys Fontaine was never told about. [`json_text`] also serves the opt-in telemetry content
//! and the provider-evidence lines. Nothing here feeds a permission decision.

const REDACTED: &str = "[redacted]";
/// Shorter values are skipped: replacing them would shred ordinary words.
const MIN_SECRET_LEN: usize = 8;
const MIN_TOKEN_TAIL: usize = 16;
const TOKEN_PREFIXES: [&str; 6] = ["sk-", "ghp_", "gho_", "ghs_", "github_pat_", "xox"];

/// A value that must never appear in output.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Secret {
        Secret(value.into())
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The secrets this session knows: stored credentials, the values of the variables the accounts
/// name with `api_key_env`, MCP server `env` values and the variables they pass through by name,
/// and the scanner token variable. `warn` hears about a credentials store that cannot be read.
pub fn session_secrets(
    config: &crate::core::config::Config,
    data_dir: &std::path::Path,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    warn: &dyn Fn(&str),
) -> Vec<Secret> {
    use crate::core::credentials::{Credentials, StoredCredential};
    let mut out = Vec::new();
    let stored = Credentials::load(data_dir).unwrap_or_else(|e| {
        warn(&format!(
            "stored credentials could not be read, so they are not scrubbed from reports: {}",
            crate::tools::error_chain::chain(&e)
        ));
        Credentials::default()
    });
    for (name, account) in &config.accounts {
        match stored.account(name) {
            Some(StoredCredential::ApiKey(key)) => out.push(Secret::new(key)),
            Some(StoredCredential::OAuth(tokens)) => {
                out.push(Secret::new(tokens.access));
                out.push(Secret::new(tokens.refresh));
            }
            None => {}
        }
        if let Some(value) = account.api_key_env.as_deref().and_then(env) {
            out.push(Secret::new(value.to_string_lossy().into_owned()));
        }
    }
    for key in [stored.telemetry(), stored.websearch()]
        .into_iter()
        .flatten()
    {
        out.push(Secret::new(key));
    }
    for secret in [stored.email_password()].into_iter().flatten() {
        out.push(Secret::new(secret));
    }
    if let Some(tokens) = stored.email_oauth() {
        out.push(Secret::new(tokens.access));
        out.push(Secret::new(tokens.refresh));
        if let Some(secret) = tokens
            .extra
            .get(crate::core::email_auth::CLIENT_SECRET_KEY)
            .filter(|s| !s.is_empty())
        {
            out.push(Secret::new(secret.clone()));
        }
    }
    for entry in stored.mcp_entries() {
        let parsed = entry
            .credentials
            .as_deref()
            .and_then(|c| serde_json::from_str::<serde_json::Value>(c).ok());
        let response = parsed.as_ref().and_then(|v| v.get("token_response"));
        for field in ["access_token", "refresh_token"] {
            if let Some(token) = response.and_then(|r| r.get(field)).and_then(|t| t.as_str()) {
                out.push(Secret::new(token));
            }
        }
    }
    for server in config.mcp_servers.values() {
        out.extend(
            server
                .headers
                .iter()
                .flat_map(|h| h.values())
                .map(|v| Secret::new(v.clone())),
        );
        out.extend(
            server
                .env
                .iter()
                .flatten()
                .map(|(_, v)| Secret::new(v.clone())),
        );
        for name in server.env_vars.iter().flatten() {
            if let Some(value) = env(name) {
                out.push(Secret::new(value.to_string_lossy().into_owned()));
            }
        }
    }
    let names = config
        .telemetry
        .api_key_env
        .iter()
        .chain(config.websearch.api_key_env.iter())
        .chain(std::iter::once(&config.guardian.scanner_hf_token_env));
    for name in names {
        if let Some(value) = env(name) {
            out.push(Secret::new(value.to_string_lossy().into_owned()));
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct Redactor {
    /// Longest first, so a secret that contains another is replaced whole.
    values: Vec<String>,
}

impl Redactor {
    pub fn new(secrets: impl IntoIterator<Item = Secret>) -> Redactor {
        let mut values: Vec<String> = secrets
            .into_iter()
            .map(|s| s.0)
            .filter(|v| v.chars().count() >= MIN_SECRET_LEN)
            .collect();
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        values.dedup();
        Redactor { values }
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        for value in &self.values {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), REDACTED);
            }
        }
        scrub_pem(&scrub_tokens(&out))
    }
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=')
}

/// Replaces `sk-…`/`ghp_…`-shaped tokens and the credential after `Bearer`.
fn scrub_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let at_boundary = out.chars().next_back().is_none_or(|c| !is_token_char(c));
        if at_boundary {
            if let Some(len) = token_len(rest) {
                out.push_str(REDACTED);
                rest = &rest[len..];
                continue;
            }
            if let Some(skip) = bearer_prefix(rest) {
                let tail = rest[skip..]
                    .find(|c: char| !is_token_char(c) && c != '+' && c != '/')
                    .unwrap_or(rest.len() - skip);
                if tail >= MIN_SECRET_LEN {
                    out.push_str(&rest[..skip]);
                    out.push_str(REDACTED);
                    rest = &rest[skip + tail..];
                    continue;
                }
            }
        }
        let c = rest.chars().next().expect("rest is not empty");
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn token_len(rest: &str) -> Option<usize> {
    let prefix = TOKEN_PREFIXES.iter().find(|p| rest.starts_with(**p))?;
    let tail = rest[prefix.len()..]
        .find(|c: char| !is_token_char(c))
        .unwrap_or(rest.len() - prefix.len());
    (tail >= MIN_TOKEN_TAIL).then_some(prefix.len() + tail)
}

/// The length of `Bearer ` (any case) when `rest` starts with it.
fn bearer_prefix(rest: &str) -> Option<usize> {
    let head = rest.get(..7)?;
    head.eq_ignore_ascii_case("bearer ").then_some(7)
}

/// Replaces every `-----BEGIN … -----` block through its END line; an unterminated block goes to
/// the end of the text.
fn scrub_pem(text: &str) -> String {
    const BEGIN: &str = "-----BEGIN ";
    const END: &str = "-----END ";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(BEGIN) {
        out.push_str(&rest[..start]);
        out.push_str(REDACTED);
        let after = &rest[start..];
        rest = match after.find(END) {
            Some(end) => {
                let tail = &after[end + END.len()..];
                match tail.find("-----") {
                    Some(close) => &tail[close + 5..],
                    None => "",
                }
            }
            None => "",
        };
    }
    out.push_str(rest);
    out
}

// `json_text` and its helpers come from rig-core 0.46 (MIT), where 0.47 dropped them; string
// literals are redacted by rig's `redact::text`.

/// `json`, serialized JSON such as a JSON line, with every string in it redacted by rig's
/// `redact::text`. Object keys are left as they are. Borrowed when nothing needs redacting, and
/// only a string with an escape in it is decoded to be searched. A string never closed is left
/// as it is.
pub fn json_text(json: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let mut out: Option<String> = None;
    // How much of `json` is in `out`.
    let mut copied = 0;
    let mut at = 0;
    while let Some(open) = json.get(at..).and_then(|rest| rest.find('"')) {
        let open = at + open;
        let Some((close, escaped)) = closing_quote(json, open + 1) else {
            break;
        };
        at = close + 1;
        let is_key = json
            .get(at..)
            .is_some_and(|rest| rest.trim_start().starts_with(':'));
        let Some(inner) = json.get(open + 1..close).filter(|_| !is_key) else {
            continue;
        };
        // The literal, quotes included, redacted; `None` when it holds no secret.
        let redacted = if escaped {
            if !escaped_may_hold_secret(inner.as_bytes()) {
                continue;
            }
            serde_json::from_str::<String>(json.get(open..=close).unwrap_or_default())
                .ok()
                .and_then(|decoded| match rig_core::redact::text(&decoded) {
                    Cow::Owned(redacted) => serde_json::to_string(&redacted).ok(),
                    Cow::Borrowed(_) => None,
                })
        } else {
            // No escape: the literal is its text, and the replacement needs none.
            match rig_core::redact::text(inner) {
                Cow::Owned(redacted) => Some(format!("\"{redacted}\"")),
                Cow::Borrowed(_) => None,
            }
        };
        if let Some(redacted) = redacted {
            let out = out.get_or_insert_with(|| String::with_capacity(json.len()));
            out.push_str(json.get(copied..open).unwrap_or_default());
            out.push_str(&redacted);
            copied = close + 1;
        }
    }
    match out {
        Some(mut out) => {
            out.push_str(json.get(copied..).unwrap_or_default());
            Cow::Owned(out)
        }
        None => Cow::Borrowed(json),
    }
}

/// Where the JSON string whose text starts at `from` in `json` closes, and whether it has an
/// escape; `None` when it never closes.
fn closing_quote(json: &str, from: usize) -> Option<(usize, bool)> {
    let bytes = json.as_bytes().get(from..)?;
    let mut escaped = false;
    let mut at = 0;
    loop {
        let next = bytes
            .get(at..)?
            .iter()
            .position(|&b| b == b'"' || b == b'\\')?;
        at += next;
        if bytes.get(at) == Some(&b'"') {
            return Some((from + at, escaped));
        }
        escaped = true;
        at += 2;
    }
}

/// Whether the text of a JSON string, `raw` as written with its escapes, may hold a secret,
/// without decoding it: an escape decodes to a character no token holds (a control character, a
/// quote, `\\`, `/`), so the decoded text's tokens are the runs between escapes, and none that
/// fails [`may_be_secret`] starts one. A `\u` escape of any other character may, as may a string
/// cut off mid-escape.
fn escaped_may_hold_secret(raw: &[u8]) -> bool {
    let mut at = 0;
    while let Some(&byte) = raw.get(at) {
        if byte == b'\\' {
            if raw.get(at + 1) != Some(&b'u') {
                at += 2;
                continue;
            }
            let code = raw
                .get(at + 2..at + 6)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u32::from_str_radix(hex, 16).ok());
            if code.is_none_or(|code| code >= 0x20) {
                return true;
            }
            at += 6;
            continue;
        }
        if !is_token_byte(byte) {
            at += 1;
            continue;
        }
        let rest = raw.get(at..).unwrap_or_default();
        let len = rest
            .iter()
            .position(|&byte| !is_token_byte(byte))
            .unwrap_or(rest.len());
        if may_be_secret(rest.get(..len).unwrap_or_default()) {
            return true;
        }
        at += len;
    }
    false
}

/// Whether a secret may start at `token`, a run of token characters: it starts as a key's
/// prefix, a private key's header or a JSON Web Token does, or it is upper case and ends as a
/// secret name does. A cheap test before the full one.
fn may_be_secret(token: &[u8]) -> bool {
    let first = token.first().copied().unwrap_or_default();
    let second = token.get(1).copied().unwrap_or_default();
    let shaped = matches!(
        (first, second),
        (b's' | b'r', b'k')
            | (b'A', b'I' | b'K' | b'S')
            | (b'g', b'h' | b'i' | b'l')
            | (b'x', b'o')
            | (b'h', b'f')
            | (b'e', b'y')
            | (b'-', b'-')
    );
    let named =
        first.is_ascii_uppercase() && matches!(token.last(), Some(b'T' | b'N' | b'D' | b'Y'));
    shaped || named
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_text_redacts_a_secret_in_an_escaped_string() {
        let secret = format!("sk-{}", "a".repeat(40));
        let line = format!(r#"{{"text":"env\nOPENAI_API_KEY={secret}"}}"#);
        let redacted = json_text(&line);
        assert!(!redacted.contains(&secret), "{redacted}");
        // rig's `redact::text` marks with its own uppercase marker, not this module's constant.
        assert!(redacted.contains("[REDACTED]"), "{redacted}");
        assert!(redacted.starts_with(r#"{"text":"env\n"#), "{redacted}");
        let parsed: serde_json::Value = serde_json::from_str(&redacted).unwrap();
        assert!(parsed["text"].as_str().unwrap().starts_with("env\n"));
    }

    #[test]
    fn json_text_borrows_what_it_does_not_change_and_leaves_keys() {
        assert!(matches!(
            json_text(r#"{"a":"line\none","b":[1,"two"]}"#),
            std::borrow::Cow::Borrowed(_)
        ));
        let key = r#"{"OPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwxyz1234567890":"stays"}"#;
        assert_eq!(json_text(key), key);
    }

    #[test]
    fn json_text_decodes_an_escaped_letter_before_the_search() {
        let escaped = r#"{"a":"id \u0041KIA0123456789ABCDEF\n"}"#;
        let redacted = json_text(escaped);
        assert!(!redacted.contains("KIA0123456789ABCDEF"), "{redacted}");
        assert!(!redacted.contains("u0041"), "{redacted}");
    }

    #[test]
    fn json_text_leaves_an_unterminated_string_as_it_is() {
        let unclosed = r#"{"a":"AKIA0123456789ABCDEF"#;
        assert_eq!(json_text(unclosed), unclosed);
    }

    fn redactor(values: &[&str]) -> Redactor {
        Redactor::new(values.iter().map(|v| Secret::new(*v)))
    }

    #[test]
    fn known_values_are_replaced_everywhere() {
        let r = redactor(&["hunter2-long-secret"]);
        let text = "key=hunter2-long-secret and again hunter2-long-secret.";
        assert_eq!(r.redact(text), "key=[redacted] and again [redacted].");
    }

    #[test]
    fn short_values_are_skipped() {
        let r = redactor(&["abc", "1234567"]);
        assert_eq!(r.redact("abc 1234567"), "abc 1234567");
    }

    #[test]
    fn a_longer_secret_wins_over_one_it_contains() {
        let r = redactor(&["secretvalue", "secretvalue-and-more"]);
        assert_eq!(r.redact("x secretvalue-and-more y"), "x [redacted] y");
    }

    #[test]
    fn token_shapes_are_caught() {
        let r = Redactor::default();
        let text = "a sk-abcdefghijklmnopqrstuv b ghp_abcdefghijklmnopqrstuvwx c";
        assert_eq!(r.redact(text), "a [redacted] b [redacted] c");
        // Too short to be a key, and not at a word boundary.
        assert_eq!(r.redact("sk-short"), "sk-short");
        assert_eq!(
            r.redact("task-abcdefghijklmnopqrstuvwxyz"),
            "task-abcdefghijklmnopqrstuvwxyz"
        );
    }

    #[test]
    fn bearer_credentials_are_caught() {
        let r = Redactor::default();
        assert_eq!(
            r.redact("Authorization: Bearer abc123def456ghi789"),
            "Authorization: Bearer [redacted]"
        );
        assert_eq!(r.redact("bearer tiny"), "bearer tiny");
    }

    #[test]
    fn pem_blocks_are_removed() {
        let r = Redactor::default();
        let text = "before\n-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----\nafter";
        assert_eq!(r.redact(text), "before\n[redacted]\nafter");
        assert_eq!(
            r.redact("x\n-----BEGIN RSA PRIVATE KEY-----\nMIIE"),
            "x\n[redacted]"
        );
    }

    #[test]
    fn multibyte_text_passes_through() {
        let r = Redactor::default();
        assert_eq!(r.redact("héllo — ✓"), "héllo — ✓");
    }

    #[test]
    fn variables_named_by_websearch_and_mcp_are_secrets() {
        use crate::core::config::{Config, McpServer};
        let mut config = Config::defaults(std::path::PathBuf::from("."));
        config.websearch.api_key_env = Some("SEARCH_KEY".into());
        config.mcp_servers.insert(
            "s".into(),
            McpServer {
                command: Some("x".into()),
                args: None,
                env_vars: Some(vec!["MCP_TOKEN".into()]),
                env: None,
                url: None,
                headers: None,
                headers_helper: None,
                expand: false,
            },
        );
        let env = |name: &str| -> Option<std::ffi::OsString> {
            match name {
                "SEARCH_KEY" => Some("search-key-value".into()),
                "MCP_TOKEN" => Some("mcp-token-value".into()),
                _ => None,
            }
        };
        let data = tempfile::tempdir().unwrap();
        let secrets = session_secrets(&config, data.path(), &env, &|_| {});
        let r = Redactor::new(secrets);
        assert_eq!(
            r.redact("a search-key-value b mcp-token-value c"),
            "a [redacted] b [redacted] c"
        );
    }

    #[test]
    fn mcp_headers_and_stored_oauth_tokens_are_secrets() {
        use crate::core::config::{Config, McpServer};
        let mut config = Config::defaults(std::path::PathBuf::from("."));
        config.mcp_servers.insert(
            "s".into(),
            McpServer {
                command: None,
                args: None,
                env_vars: None,
                env: None,
                url: Some("https://h/mcp".into()),
                headers: Some(
                    [("X-Api-Key".to_string(), "header-secret-value".to_string())].into(),
                ),
                headers_helper: None,
                expand: false,
            },
        );
        let data = tempfile::tempdir().unwrap();
        crate::core::credentials::mcp_put(
            data.path(),
            "s",
            crate::core::credentials::McpEntry {
                credentials: Some(
                    r#"{"client_id":"c","token_response":{"access_token":"access-token-value","refresh_token":"refresh-token-value","token_type":"Bearer"}}"#
                        .to_string(),
                ),
                state: None,
                resource: Some("https://h/mcp".to_string()),
            },
        )
        .unwrap();
        let secrets = session_secrets(&config, data.path(), &|_| None, &|_| {});
        let r = Redactor::new(secrets);
        assert_eq!(
            r.redact("a header-secret-value b access-token-value c refresh-token-value"),
            "a [redacted] b [redacted] c [redacted]"
        );
    }

    #[test]
    fn an_unreadable_credentials_store_warns() {
        use std::cell::RefCell;
        let config = crate::core::config::Config::defaults(std::path::PathBuf::from("."));
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("credentials.toml"), "not [valid").unwrap();
        let warned = RefCell::new(Vec::new());
        session_secrets(&config, data.path(), &|_| None, &|m| {
            warned.borrow_mut().push(m.to_string())
        });
        assert_eq!(warned.borrow().len(), 1);
    }

    #[test]
    fn debug_does_not_show_the_value() {
        assert_eq!(format!("{:?}", Secret::new("topsecretvalue")), "Secret(..)");
    }

    #[test]
    fn the_email_password_and_the_gmail_sign_in_are_secrets() {
        use crate::core::config::Config;
        let config = Config::defaults(std::path::PathBuf::from("."));
        let data = tempfile::tempdir().unwrap();
        crate::core::credentials::store_email_password(data.path(), "smtp-password-value").unwrap();
        let secrets = session_secrets(&config, data.path(), &|_| None, &|_| {});
        let r = Redactor::new(secrets);
        assert_eq!(r.redact("a smtp-password-value b"), "a [redacted] b");

        let extra = [
            (
                crate::core::email_auth::CLIENT_ID_KEY.to_string(),
                "client-id-value".to_string(),
            ),
            (
                crate::core::email_auth::CLIENT_SECRET_KEY.to_string(),
                "client-secret-value".to_string(),
            ),
        ]
        .into_iter()
        .collect();
        crate::core::credentials::store_email_oauth(
            data.path(),
            &crate::core::credentials::OAuthTokens {
                access: "gmail-access-value".to_string(),
                refresh: "gmail-refresh-value".to_string(),
                expires_at: 1,
                extra,
            },
        )
        .unwrap();
        let secrets = session_secrets(&config, data.path(), &|_| None, &|_| {});
        let r = Redactor::new(secrets);
        assert_eq!(
            r.redact("a gmail-access-value b gmail-refresh-value c client-secret-value d"),
            "a [redacted] b [redacted] c [redacted] d"
        );
    }
}
