//! The `send_email` tool: one message to a set of recipients, through the Gmail API with a
//! send-only grant or any SMTP relay. The credential material is injected, never read here.

pub mod gmail;
pub mod mime;
pub mod smtp;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use rig_core::tool::{Tool, ToolContext, ToolExecutionError};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::tools::email::mime::{
    MAX_ADDRESS_BYTES, MAX_BODY_BYTES, MAX_NAME_CHARS, MAX_RECIPIENTS, MAX_SUBJECT_CHARS, Mailbox,
};
use crate::tools::email::smtp::SmtpSettings;
use crate::tools::tls::LoadedNetwork;

/// The tool's name in every rule, skill and event.
pub const NAME: &str = "send_email";

/// How long a send may take, when the configuration does not say.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// A value nothing in this module prints: an SMTP password. Not `Debug`-derived.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// The secret itself, for the one place that puts it on the wire.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Why the access token could not be produced, as the core reports it. Its `Display` is the
/// sign-in message the user and the model both see.
pub type TokenFailure = Box<dyn std::error::Error + Send + Sync>;

/// The bearer token the Gmail provider sends, injected by the core over its token source.
pub trait AccessToken: Send + Sync {
    fn token(&self) -> BoxFuture<'_, Result<String, TokenFailure>>;
    /// Marks the cached token stale, so the next [`AccessToken::token`] refreshes it.
    fn invalidate(&self) -> BoxFuture<'_, ()>;
}

/// Where a message goes.
#[derive(Clone)]
pub enum Provider {
    Gmail {
        endpoint: Url,
        token: Arc<dyn AccessToken>,
    },
    Smtp(SmtpSettings),
}

impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Provider::Gmail { endpoint, .. } => f
                .debug_struct("Gmail")
                .field("endpoint", endpoint)
                .finish_non_exhaustive(),
            Provider::Smtp(settings) => f.debug_tuple("Smtp").field(settings).finish(),
        }
    }
}

/// Everything `send_email` needs to send one message. Built by the core; its `Debug` prints no
/// secret.
#[derive(Clone)]
pub struct EmailConfig {
    pub provider: Provider,
    pub from: Mailbox,
    pub timeout: Duration,
    /// The `[network]` settings the Gmail client is built with.
    pub network: Arc<LoadedNetwork>,
    /// Warns the person of a rejected credential even when the model ignores the result.
    pub warn: Arc<dyn Fn(&str) + Send + Sync>,
}

impl fmt::Debug for EmailConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailConfig")
            .field("provider", &self.provider)
            .field("from", &self.from)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl EmailConfig {
    pub fn new(
        provider: Provider,
        from: Mailbox,
        timeout: Duration,
        network: Arc<LoadedNetwork>,
        warn: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        EmailConfig {
            provider,
            from,
            timeout,
            network,
            warn,
        }
    }

    /// Which provider a prompt or a log line names: `"gmail"` or `"smtp"`.
    pub fn provider_name(&self) -> &'static str {
        match self.provider {
            Provider::Gmail { .. } => "gmail",
            Provider::Smtp(_) => "smtp",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmailArgs {
    pub to: Vec<String>,
    pub cc: Option<Vec<String>>,
    pub bcc: Option<Vec<String>>,
    pub subject: String,
    pub body: String,
    pub html: Option<String>,
}

/// How a send failed, classified once so the tool's name for it is the same for both providers.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Gmail answered that the grant has ended.
    DeadGrant,
    /// The access token could not be produced; its `Display` names the sign-in command.
    Token(TokenFailure),
    /// The SMTP relay refused the username and password.
    RejectedPassword,
    Timeout(String),
    Network(String),
    Other(String),
}

impl Failure {
    /// The tool error the model sees, and the one warning line a rejected credential emits so the
    /// person sees it whichever way the model takes the result.
    pub(crate) fn into_error(self, warn: &dyn Fn(&str)) -> ToolExecutionError {
        match self {
            Failure::DeadGrant => {
                warn(DEAD_GRANT);
                ToolExecutionError::other(DEAD_GRANT)
            }
            Failure::Token(error) => {
                let message = crate::tools::error_chain::chain(&*error);
                warn(&message);
                ToolExecutionError::other(message)
            }
            Failure::RejectedPassword => {
                warn(REJECTED_PASSWORD);
                ToolExecutionError::other(REJECTED_PASSWORD)
            }
            Failure::Timeout(message) => ToolExecutionError::timeout(message),
            Failure::Network(message) => ToolExecutionError::network(message),
            Failure::Other(message) => ToolExecutionError::other(message),
        }
    }
}

pub(crate) const DEAD_GRANT: &str = "the Gmail sign-in has ended; run `fontaine email login gmail`";
pub(crate) const REJECTED_PASSWORD: &str =
    "the SMTP relay rejected the username or password; run `fontaine email password`";

/// Sends one email.
#[derive(Debug, Clone)]
pub struct SendEmail {
    config: EmailConfig,
}

impl SendEmail {
    pub fn new(config: EmailConfig) -> Self {
        SendEmail { config }
    }

    pub fn config(&self) -> &EmailConfig {
        &self.config
    }

    async fn send(&self, message: &Validated) -> Result<String, Failure> {
        let built = mime::build(&mime::Message {
            from: &self.config.from,
            to: &message.to,
            cc: &message.cc,
            bcc: &message.bcc,
            subject: &message.subject,
            body: &message.body,
            html: message.html.as_deref(),
        });
        let id = match &self.config.provider {
            Provider::Gmail { endpoint, token } => {
                gmail::send(
                    endpoint,
                    &**token,
                    &built,
                    &self.config.network,
                    self.config.timeout,
                )
                .await?
            }
            Provider::Smtp(settings) => {
                smtp::send(settings, &self.config.from, &built, self.config.timeout).await?
            }
        };
        Ok(sent_line(
            &message.to,
            &message.cc,
            &message.bcc,
            &message.subject,
            id.as_deref(),
        ))
    }
}

/// An argument the tool accepts, parsed and within its limits.
struct Validated {
    to: Vec<Mailbox>,
    cc: Vec<Mailbox>,
    bcc: Vec<Mailbox>,
    subject: String,
    body: String,
    html: Option<String>,
}

/// The argument checks, run before any network I/O; the error is what `invalid_args` reports.
fn validate(args: &EmailArgs) -> Result<Validated, String> {
    if args.to.is_empty() {
        return Err("`to` must name at least one recipient".to_string());
    }
    let to = parse_list(&args.to, "to")?;
    let cc = parse_list(args.cc.as_deref().unwrap_or_default(), "cc")?;
    let bcc = parse_list(args.bcc.as_deref().unwrap_or_default(), "bcc")?;
    let total = to.len() + cc.len() + bcc.len();
    if total > MAX_RECIPIENTS {
        return Err(format!(
            "a call names at most {MAX_RECIPIENTS} recipients together; this one names {total}"
        ));
    }
    if args.subject.contains(['\r', '\n']) {
        return Err("`subject` must not contain a line break".to_string());
    }
    let chars = args.subject.chars().count();
    if chars > MAX_SUBJECT_CHARS {
        return Err(format!(
            "`subject` is {chars} characters; the limit is {MAX_SUBJECT_CHARS}"
        ));
    }
    check_body("body", &args.body)?;
    if let Some(html) = &args.html {
        check_body("html", html)?;
    }
    Ok(Validated {
        to,
        cc,
        bcc,
        subject: args.subject.clone(),
        body: args.body.clone(),
        html: args.html.clone(),
    })
}

fn parse_list(texts: &[String], key: &str) -> Result<Vec<Mailbox>, String> {
    texts
        .iter()
        .map(|text| mime::parse_mailbox(text).map_err(|e| format!("`{key}` entry `{text}` {e}")))
        .collect()
}

fn check_body(key: &str, body: &str) -> Result<(), String> {
    let bytes = body.len();
    if bytes > MAX_BODY_BYTES {
        return Err(format!(
            "`{key}` is {bytes} bytes; the limit is {MAX_BODY_BYTES}"
        ));
    }
    Ok(())
}

/// The result line: the recipients, the subject, and the provider's message id when it has one.
fn sent_line(
    to: &[Mailbox],
    cc: &[Mailbox],
    bcc: &[Mailbox],
    subject: &str,
    id: Option<&str>,
) -> String {
    let addresses = |list: &[Mailbox]| {
        list.iter()
            .map(|m| m.addr().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut notes: Vec<String> = Vec::new();
    if !cc.is_empty() {
        notes.push(format!("cc: {}", addresses(cc)));
    }
    if !bcc.is_empty() {
        notes.push(format!("{} bcc", bcc.len()));
    }
    let notes = if notes.is_empty() {
        String::new()
    } else {
        format!(" ({})", notes.join(", "))
    };
    let id = id
        .filter(|id| !id.is_empty())
        .map(|id| format!(" (message id {id})"))
        .unwrap_or_default();
    format!(
        "Sent the email to {}{notes} — subject \"{subject}\"{id}",
        addresses(to)
    )
}

/// The argument checks of [`Tool::call`], before any network I/O, as the shape the tool refuses
/// with `invalid_args`.
#[cfg(test)]
fn check(args: &EmailArgs) -> Result<(), String> {
    validate(args).map(|_| ())
}

impl Tool for SendEmail {
    const NAME: &'static str = NAME;
    type Args = EmailArgs;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        format!(
            "Send one email through the configured provider ({}). Takes `to` (at least one \
             address), a `subject` and a plain-text `body`, and optionally `cc`, `bcc` and an \
             `html` body. Give plain `addr` or `Name <addr>` mailboxes, never a list in one \
             entry; a call names at most {MAX_RECIPIENTS} recipients together, each address at \
             most {MAX_ADDRESS_BYTES} bytes with a display name at most {MAX_NAME_CHARS} \
             characters, the subject is at most {MAX_SUBJECT_CHARS} characters and each body at \
             most {MAX_BODY_BYTES} bytes. No attachments. Only call it for mail the user asked \
             for, to the recipients they named. Times out after {} seconds.",
            self.config.provider_name(),
            self.config.timeout.as_secs()
        )
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "to": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "The recipients, one plain mailbox per entry.",
                },
                "cc": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Carbon-copy recipients, one plain mailbox per entry.",
                },
                "bcc": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Blind-carbon-copy recipients, one plain mailbox per entry.",
                },
                "subject": { "type": "string", "description": "The subject line." },
                "body": { "type": "string", "description": "The plain-text body." },
                "html": { "type": "string", "description": "An optional HTML body." },
            },
            "required": ["to", "subject", "body"],
            "additionalProperties": false,
        })
    }

    fn annotations(&self) -> rig_core::completion::ToolAnnotations {
        rig_core::completion::ToolAnnotations::default().with_title("Send email")
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: EmailArgs,
    ) -> Result<String, ToolExecutionError> {
        let message = validate(&args).map_err(ToolExecutionError::invalid_args)?;
        self.send(&message)
            .await
            .map_err(|failure| failure.into_error(&*self.config.warn))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> EmailArgs {
        EmailArgs {
            to: vec!["alice@example.com".into()],
            cc: Some(vec!["bob@example.com".into()]),
            bcc: Some(vec!["carol@example.com".into()]),
            subject: "Q3 report".into(),
            body: "hello".into(),
            html: None,
        }
    }

    #[test]
    fn the_result_line_names_the_recipients_the_count_and_the_subject() {
        let to = vec![mime::parse_mailbox("alice@example.com").unwrap()];
        let cc = vec![mime::parse_mailbox("bob@example.com").unwrap()];
        let bcc = vec![
            mime::parse_mailbox("carol@example.com").unwrap(),
            mime::parse_mailbox("dan@example.com").unwrap(),
        ];
        assert_eq!(
            sent_line(&to, &cc, &bcc, "Q3 report", None),
            "Sent the email to alice@example.com (cc: bob@example.com, 2 bcc) — subject \"Q3 report\""
        );
        assert_eq!(
            sent_line(&to, &[], &[], "Q3 report", Some("abc")),
            "Sent the email to alice@example.com — subject \"Q3 report\" (message id abc)"
        );
    }

    #[test]
    fn an_empty_to_a_bad_address_and_an_over_long_subject_are_refused() {
        let mut a = args();
        a.to.clear();
        assert!(
            check(&a).unwrap_err().contains("at least one recipient"),
            "{:?}",
            check(&a)
        );
        let mut a = args();
        a.to = vec!["not an address".into()];
        assert!(check(&a).is_err());
        let mut a = args();
        a.subject = "x".repeat(MAX_SUBJECT_CHARS + 1);
        assert!(check(&a).unwrap_err().contains("500"));
        let mut a = args();
        a.subject = "a\nb".into();
        assert!(check(&a).is_err());
        let mut a = args();
        a.body = "x".repeat(MAX_BODY_BYTES + 1);
        assert!(check(&a).unwrap_err().contains("4096"));
        let mut a = args();
        a.html = Some("x".repeat(MAX_BODY_BYTES + 1));
        assert!(check(&a).unwrap_err().contains("html"));
        let mut a = args();
        a.bcc = Some(vec!["d@example.com".into(); MAX_RECIPIENTS]);
        assert!(check(&a).unwrap_err().contains("50"));
    }

    #[test]
    fn the_configuration_prints_no_secret() {
        let settings = SmtpSettings {
            host: "smtp.example.com".into(),
            port: 465,
            tls: smtp::SmtpTls::Implicit,
            username: Some("me@example.com".into()),
            password: Some(Secret::new("hunter2")),
            trust: smtp::test_trust(),
        };
        let config = EmailConfig::new(
            Provider::Smtp(settings),
            mime::parse_mailbox("me@example.com").unwrap(),
            DEFAULT_TIMEOUT,
            Arc::new(LoadedNetwork::default()),
            Arc::new(|_| {}),
        );
        let text = format!("{config:?}");
        assert!(!text.contains("hunter2"), "{text}");
    }
}
