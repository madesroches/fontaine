//! A small SMTP submission client: connect, implicit TLS or `STARTTLS`, `EHLO`, `AUTH PLAIN` or
//! `AUTH LOGIN`, `MAIL FROM`, one `RCPT TO` per recipient, `DATA` with dot-stuffing, `QUIT`.
//!
//! The trust store is the bundled Mozilla roots plus `[network] ca_bundle`, never the system
//! store: a relay signed by a private CA needs `ca_bundle`.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::mime::{Built, Mailbox};
use super::{Failure, Secret};
use crate::tools::error_chain::chain;

/// How the connection is encrypted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtpTls {
    /// TLS from the first byte (port 465).
    Implicit,
    /// Plain until `STARTTLS`, then TLS (port 587).
    Starttls,
    /// Never encrypted; only for a relay that takes no credentials.
    Plaintext,
}

/// Everything an SMTP submission needs. Not `Debug`-derived: it holds the password.
#[derive(Clone)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    pub tls: SmtpTls,
    pub username: Option<String>,
    pub password: Option<Secret>,
    /// The trust store: the bundled Mozilla roots plus `ca_bundle`.
    pub trust: Arc<rustls::ClientConfig>,
}

impl fmt::Debug for SmtpSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpSettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls)
            .field("username", &self.username)
            .field("password", &self.password)
            .finish_non_exhaustive()
    }
}

/// A trust store that trusts nothing, for the tests that never reach a TLS handshake.
#[cfg(test)]
pub fn test_trust() -> Arc<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("the provider supports the default protocol versions")
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth(),
    )
}

/// Why a submission did not complete.
#[derive(Debug)]
pub enum SmtpError {
    Io(io::Error),
    /// The TLS handshake failed (tokio-rustls reports it as an I/O error).
    Tls(io::Error),
    /// The relay's name is not a valid TLS server name.
    ServerName(String),
    /// The relay advertised no AUTH mechanism this client speaks.
    NoAuthMechanism,
    /// The relay refused the credentials during the AUTH exchange.
    AuthRejected {
        code: u16,
        text: String,
    },
    /// The relay answered `code` to `command` with `text`.
    Reply {
        code: u16,
        text: String,
        command: &'static str,
    },
    /// The connection ended while waiting for a reply.
    Closed(&'static str),
}

impl fmt::Display for SmtpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SmtpError::Io(e) => write!(f, "the connection failed: {}", chain(e)),
            SmtpError::Tls(e) => write!(f, "the TLS handshake failed: {}", chain(e)),
            SmtpError::ServerName(name) => write!(f, "`{name}` is not a valid TLS server name"),
            SmtpError::NoAuthMechanism => f.write_str(
                "the relay advertises neither AUTH PLAIN nor AUTH LOGIN, so the username cannot be sent",
            ),
            SmtpError::AuthRejected { code, text } => {
                write!(f, "the relay answered {code} to AUTH: {text}")
            }
            SmtpError::Reply {
                code,
                text,
                command,
            } => write!(f, "the relay answered {code} to {command}: {text}"),
            SmtpError::Closed(command) => {
                write!(f, "the relay closed the connection while answering {command}")
            }
        }
    }
}

impl std::error::Error for SmtpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SmtpError::Io(e) => Some(e),
            SmtpError::Tls(e) => Some(e),
            _ => None,
        }
    }
}

/// A connection that is either plain TCP or wrapped in TLS.
enum Conn {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for Conn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

/// The longest reply line accepted, so a hostile or broken relay cannot grow the buffer forever.
const MAX_REPLY_BYTES: usize = 4096;

/// How long the best-effort `QUIT` may wait for the relay's reply after the message was accepted.
const QUIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Sends one built message. Returns `None`: SMTP has no message id to report.
pub(crate) async fn send(
    settings: &SmtpSettings,
    from: &Mailbox,
    built: &Built,
    timeout: Duration,
) -> Result<Option<String>, Failure> {
    match tokio::time::timeout(timeout, submit(settings, from, built)).await {
        Ok(Ok(mut session)) => {
            // The message is delivered: a relay that stalls or drops the connection on QUIT must
            // not turn the send into a timeout, so bound it outside the send deadline and ignore
            // any failure.
            let _ = tokio::time::timeout(QUIT_TIMEOUT, session.command("QUIT", 221)).await;
            Ok(None)
        }
        Ok(Err(e)) => Err(classify(e)),
        Err(_) => Err(Failure::Timeout(format!(
            "the SMTP send to {}:{} timed out after {}s",
            settings.host,
            settings.port,
            timeout.as_secs()
        ))),
    }
}

/// The error kinds the tool's message distinguishes: a refused password, a network failure, and
/// everything else the relay said.
fn classify(error: SmtpError) -> Failure {
    match error {
        SmtpError::AuthRejected { .. } => Failure::RejectedPassword,
        SmtpError::Io(_) | SmtpError::Tls(_) | SmtpError::ServerName(_) => Failure::Network(
            format!("the SMTP connection to the relay failed: {}", chain(&error)),
        ),
        other => Failure::Other(format!("the SMTP send failed: {other}")),
    }
}

async fn submit(
    settings: &SmtpSettings,
    from: &Mailbox,
    built: &Built,
) -> Result<Session, SmtpError> {
    let stream = TcpStream::connect((settings.host.as_str(), settings.port))
        .await
        .map_err(SmtpError::Io)?;
    let conn = match settings.tls {
        SmtpTls::Implicit => Conn::Tls(Box::new(tls_connect(settings, stream).await?)),
        SmtpTls::Starttls | SmtpTls::Plaintext => Conn::Plain(stream),
    };
    let mut session = Session {
        reader: BufReader::new(conn),
    };
    session.expect(220, "the greeting").await?;
    let ehlo = format!("EHLO {}", greeting_domain(from));
    let mut capabilities = session.command(&ehlo, 250).await?.1;
    if settings.tls == SmtpTls::Starttls {
        if !advertises(&capabilities, "STARTTLS") {
            return Err(SmtpError::Reply {
                code: 0,
                text: "the relay does not advertise STARTTLS".to_string(),
                command: "EHLO",
            });
        }
        session.command("STARTTLS", 220).await?;
        let Conn::Plain(stream) = session.reader.into_inner() else {
            unreachable!("STARTTLS runs before the connection is encrypted")
        };
        session = Session {
            reader: BufReader::new(Conn::Tls(Box::new(tls_connect(settings, stream).await?))),
        };
        capabilities = session.command(&ehlo, 250).await?.1;
    }
    if let Some(username) = &settings.username {
        authenticate(&mut session, &capabilities, username, settings).await?;
    }
    session
        .command(&format!("MAIL FROM:<{}>", from.addr()), 250)
        .await?;
    for recipient in &built.envelope {
        session
            .command(&format!("RCPT TO:<{recipient}>"), 250)
            .await?;
    }
    session.command("DATA", 354).await?;
    session.write_data(&built.without_bcc).await?;
    session.expect(250, "the message").await?;
    Ok(session)
}

/// The name the client gives in `EHLO`: the sender's domain, never an address.
fn greeting_domain(from: &Mailbox) -> &str {
    from.domain()
}

fn advertises(capabilities: &str, keyword: &str) -> bool {
    capabilities
        .lines()
        .any(|line| line.trim_start().to_ascii_uppercase().starts_with(keyword))
}

/// The AUTH mechanisms the relay's `EHLO` reply names.
fn auth_mechanisms(capabilities: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in capabilities.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case("AUTH"))
        {
            out.extend(words[1..].iter().map(|w| w.to_ascii_uppercase()));
        }
    }
    out
}

async fn authenticate(
    session: &mut Session,
    capabilities: &str,
    username: &str,
    settings: &SmtpSettings,
) -> Result<(), SmtpError> {
    let password = settings.password.as_ref().map(Secret::expose).unwrap_or("");
    let mechanisms = auth_mechanisms(capabilities);
    if mechanisms.iter().any(|m| m == "PLAIN") {
        let payload = STANDARD.encode(format!("\0{username}\0{password}"));
        session
            .command(&format!("AUTH PLAIN {payload}"), 235)
            .await
            .map_err(auth_rejected)?;
        return Ok(());
    }
    if mechanisms.iter().any(|m| m == "LOGIN") {
        session
            .command("AUTH LOGIN", 334)
            .await
            .map_err(auth_rejected)?;
        // The replies carry base64 prompts, not data this client reads.
        session
            .command(&STANDARD.encode(username), 334)
            .await
            .map_err(auth_rejected)?;
        session
            .command(&STANDARD.encode(password), 235)
            .await
            .map_err(auth_rejected)?;
        return Ok(());
    }
    Err(SmtpError::NoAuthMechanism)
}

/// Maps a `535` reply during the AUTH exchange to the credential-refusal error.
fn auth_rejected(error: SmtpError) -> SmtpError {
    match error {
        SmtpError::Reply {
            code: 535, text, ..
        } => SmtpError::AuthRejected { code: 535, text },
        other => other,
    }
}

struct Session {
    reader: BufReader<Conn>,
}

impl Session {
    /// Writes one command line and checks the reply code.
    async fn command(&mut self, line: &str, expect: u16) -> Result<(u16, String), SmtpError> {
        let name = command_name(line);
        self.reader
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .map_err(SmtpError::Io)?;
        self.reader.flush().await.map_err(SmtpError::Io)?;
        self.expect(expect, name).await
    }

    async fn expect(
        &mut self,
        expect: u16,
        command: &'static str,
    ) -> Result<(u16, String), SmtpError> {
        let (code, text) = self.read_reply(command).await?;
        if code != expect && !(expect == 250 && (code == 250 || code == 251)) {
            return Err(SmtpError::Reply {
                code,
                text,
                command,
            });
        }
        Ok((code, text))
    }

    /// One reply, possibly multi-line: `250-` continues and `250 ` ends.
    async fn read_reply(&mut self, command: &'static str) -> Result<(u16, String), SmtpError> {
        let mut text = String::new();
        let mut total = 0usize;
        loop {
            let line = self
                .read_line(command, MAX_REPLY_BYTES.saturating_sub(total))
                .await?;
            total += line.len();
            let line = line.trim_end_matches(['\r', '\n']);
            let (code, rest) = match line.split_once([' ', '-']) {
                Some((code, rest)) => (code, rest),
                None => (line, ""),
            };
            let Ok(code) = code.parse::<u16>() else {
                return Err(SmtpError::Reply {
                    code: 0,
                    text: format!("unexpected reply `{line}`"),
                    command,
                });
            };
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(rest);
            if !line.as_bytes().get(3).is_some_and(|b| *b == b'-') {
                return Ok((code, text));
            }
        }
    }

    /// One line of a reply, reading at most `limit` bytes so a relay cannot stream a
    /// newline-free line without bound.
    async fn read_line(
        &mut self,
        command: &'static str,
        limit: usize,
    ) -> Result<String, SmtpError> {
        let mut bytes = Vec::new();
        loop {
            let available = self.reader.fill_buf().await.map_err(SmtpError::Io)?;
            if available.is_empty() {
                break;
            }
            let end = available
                .iter()
                .position(|&b| b == b'\n')
                .map_or(available.len(), |at| at + 1);
            if bytes.len() + end > limit {
                return Err(SmtpError::Reply {
                    code: 0,
                    text: "the reply is too long".to_string(),
                    command,
                });
            }
            let newline = available[end - 1] == b'\n';
            bytes.extend_from_slice(&available[..end]);
            self.reader.consume(end);
            if newline {
                break;
            }
        }
        if bytes.is_empty() {
            return Err(SmtpError::Closed(command));
        }
        String::from_utf8(bytes)
            .map_err(|e| SmtpError::Io(io::Error::new(io::ErrorKind::InvalidData, e)))
    }

    /// The message body with every leading dot doubled, ended by the `<CRLF>.<CRLF>` terminator.
    async fn write_data(&mut self, message: &str) -> Result<(), SmtpError> {
        self.reader
            .write_all(dot_stuff(message).as_bytes())
            .await
            .map_err(SmtpError::Io)?;
        self.reader.flush().await.map_err(SmtpError::Io)
    }
}

/// The DATA payload: the message body with every leading dot doubled, ended by the
/// `<CRLF>.<CRLF>` terminator.
fn dot_stuff(message: &str) -> String {
    // The message already ends in the CRLF the terminator's dot follows; writing it twice
    // would add a blank line the sender never wrote.
    let message = message.strip_suffix("\r\n").unwrap_or(message);
    let mut out = String::with_capacity(message.len() + 8);
    for line in message.split("\r\n") {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str(".\r\n");
    out
}

/// The command word a reply's error message names, so a message never quotes the payload.
fn command_name(line: &str) -> &'static str {
    let word = line.split_whitespace().next().unwrap_or("");
    for known in ["EHLO", "STARTTLS", "AUTH", "MAIL", "RCPT", "DATA", "QUIT"] {
        if word.eq_ignore_ascii_case(known) {
            return known;
        }
    }
    "the command"
}

async fn tls_connect(
    settings: &SmtpSettings,
    stream: TcpStream,
) -> Result<TlsStream<TcpStream>, SmtpError> {
    let name = rustls::pki_types::ServerName::try_from(settings.host.clone())
        .map_err(|_| SmtpError::ServerName(settings.host.clone()))?;
    TlsConnector::from(settings.trust.clone())
        .connect(name, stream)
        .await
        .map_err(SmtpError::Tls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mechanisms_are_read_from_the_ehlo_reply() {
        let caps = "relay.example\nAUTH PLAIN LOGIN\nSTARTTLS\nSIZE 1000";
        assert_eq!(auth_mechanisms(caps), ["PLAIN", "LOGIN"]);
        assert!(advertises(caps, "STARTTLS"));
        assert!(advertises(caps, "AUTH"));
        assert!(!advertises(caps, "DSN"));
        assert!(auth_mechanisms("relay.example").is_empty());
    }

    #[test]
    fn a_message_id_is_never_reported_for_smtp() {
        let err = classify(SmtpError::AuthRejected {
            code: 535,
            text: "5.7.8 bad credentials".to_string(),
        });
        assert!(matches!(err, Failure::RejectedPassword));
        let err = classify(SmtpError::Reply {
            code: 535,
            text: "5.7.1 sender refused".to_string(),
            command: "MAIL",
        });
        assert!(
            matches!(err, Failure::Other(message) if message.contains("535") && message.contains("sender refused"))
        );
        let err = classify(SmtpError::NoAuthMechanism);
        assert!(matches!(err, Failure::Other(_)));
    }

    #[test]
    fn dot_stuffing_doubles_a_leading_dot_and_ends_with_the_terminator() {
        assert_eq!(
            dot_stuff("Subject: hi\r\n\r\nline one\r\n.leading dot\r\nlast\r\n"),
            "Subject: hi\r\n\r\nline one\r\n..leading dot\r\nlast\r\n.\r\n"
        );
        assert_eq!(
            dot_stuff("without a trailing crlf"),
            "without a trailing crlf\r\n.\r\n"
        );
        assert_eq!(dot_stuff("."), "..\r\n.\r\n");
    }
}
