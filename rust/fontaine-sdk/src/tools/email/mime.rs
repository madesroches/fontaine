//! Mailbox parsing and the RFC 5322 message both transports send. Header injection is
//! impossible by construction: an address is parsed into a dot-atom and a domain, the display
//! name and the subject are quoted or encoded, and nothing is ever interpolated with CR/LF.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

/// The longest subject accepted, in characters.
pub const MAX_SUBJECT_CHARS: usize = 500;
/// The largest `body` or `html` accepted, in bytes.
pub const MAX_BODY_BYTES: usize = 4096;
/// The most `to`, `cc` and `bcc` addresses one call may name, together.
pub const MAX_RECIPIENTS: usize = 50;
/// The longest mailbox address accepted, in bytes.
pub const MAX_ADDRESS_BYTES: usize = 254;
/// The longest local part of an address accepted, in bytes.
pub const MAX_LOCAL_BYTES: usize = 64;
/// The longest domain of an address accepted, in bytes.
pub const MAX_DOMAIN_BYTES: usize = 253;
/// The longest label of a domain accepted, in bytes.
pub const MAX_LABEL_BYTES: usize = 63;
/// The longest display name accepted, in characters.
pub const MAX_NAME_CHARS: usize = 200;

/// The header line length a long header is folded to stay under.
const FOLD_WIDTH: usize = 78;
/// A base64 encoded-word carries at most this many raw bytes so the word itself stays under the
/// 75 characters RFC 2047 allows: `=?UTF-8?B?` (10) + 60 + `?=` (2).
const ENCODED_WORD_BYTES: usize = 45;
/// Base64 body lines are wrapped at this many characters.
const BASE64_LINE: usize = 76;

/// One mailbox: an optional display name and an address, both already validated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mailbox {
    name: Option<String>,
    addr: String,
}

/// Why a string is not exactly one mailbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MailboxError {
    /// Nothing but whitespace.
    Empty,
    /// A control character, which would break the header line.
    Control,
    /// A list, a group, a comment or a quoted local part: not one plain mailbox.
    NotOne(&'static str),
    /// The address is not `dot-atom@domain`.
    Address(&'static str),
    /// The display name is empty where one was written.
    Name,
    /// The display name is longer than [`MAX_NAME_CHARS`].
    NameTooLong,
}

impl fmt::Display for MailboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MailboxError::Empty => f.write_str("is empty"),
            MailboxError::Control => f.write_str("contains a control character"),
            MailboxError::NotOne(what) => write!(f, "contains {what}; give one plain address"),
            MailboxError::Address(why) => write!(f, "is not a valid address: {why}"),
            MailboxError::Name => f.write_str("has an empty display name"),
            MailboxError::NameTooLong => {
                write!(
                    f,
                    "has a display name longer than {MAX_NAME_CHARS} characters"
                )
            }
        }
    }
}

impl std::error::Error for MailboxError {}

impl Mailbox {
    /// An address with no display name.
    pub fn new(addr: impl Into<String>) -> Result<Mailbox, MailboxError> {
        let addr = addr.into();
        parse_address(&addr)?;
        Ok(Mailbox { name: None, addr })
    }

    /// The address alone, as an SMTP envelope recipient or `MAIL FROM` takes it.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// The display name, when one was written.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The domain part of the address.
    pub fn domain(&self) -> &str {
        self.addr
            .split_once('@')
            .map(|(_, domain)| domain)
            .expect("a parsed address has a domain")
    }
}

/// Parses exactly one mailbox: `addr`, or `display-name <addr>`.
pub fn parse_mailbox(text: &str) -> Result<Mailbox, MailboxError> {
    // Checked before the trim, so a trailing CR or LF is a refusal rather than whitespace.
    if text.chars().any(char::is_control) {
        return Err(MailboxError::Control);
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(MailboxError::Empty);
    }
    if text.contains(',') {
        return Err(MailboxError::NotOne("a comma"));
    }
    if text.contains(';') || text.contains(':') {
        return Err(MailboxError::NotOne("a group separator"));
    }
    if text.contains('(') || text.contains(')') {
        return Err(MailboxError::NotOne("a comment"));
    }
    if text.matches('@').count() > 1 {
        return Err(MailboxError::NotOne("more than one address"));
    }
    let (name, addr) = match text.split_once('<') {
        Some((name, rest)) => {
            let Some(addr) = rest.strip_suffix('>') else {
                return Err(MailboxError::Address("an unclosed `<`"));
            };
            if addr.contains('<') || addr.contains('>') {
                return Err(MailboxError::Address("a stray angle bracket"));
            }
            let name = name.trim();
            if name.is_empty() {
                return Err(MailboxError::Name);
            }
            if name.chars().count() > MAX_NAME_CHARS {
                return Err(MailboxError::NameTooLong);
            }
            (Some(name.to_string()), addr.trim())
        }
        None => {
            if text.contains('>') {
                return Err(MailboxError::Address("a stray `>`"));
            }
            (None, text)
        }
    };
    parse_address(addr)?;
    Ok(Mailbox {
        name,
        addr: addr.to_string(),
    })
}

fn parse_address(addr: &str) -> Result<(), MailboxError> {
    if addr.contains('"') {
        return Err(MailboxError::NotOne("a quoted local part"));
    }
    if addr.len() > MAX_ADDRESS_BYTES {
        return Err(MailboxError::Address("an address longer than 254 bytes"));
    }
    let Some((local, domain)) = addr.split_once('@') else {
        return Err(MailboxError::Address("no `@`"));
    };
    if local.is_empty() {
        return Err(MailboxError::Address("an empty local part"));
    }
    if local.len() > MAX_LOCAL_BYTES {
        return Err(MailboxError::Address("a local part longer than 64 bytes"));
    }
    if let Some(bad) = local.chars().find(|c| !is_atom_char(*c)) {
        return Err(MailboxError::Address(if bad == '.' {
            "an empty, leading or trailing dot in the local part"
        } else {
            "a character the local part cannot hold"
        }));
    }
    if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return Err(MailboxError::Address(
            "an empty, leading or trailing dot in the local part",
        ));
    }
    if domain.len() > MAX_DOMAIN_BYTES {
        return Err(MailboxError::Address("a domain longer than 253 bytes"));
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return Err(MailboxError::Address("a domain needs at least one dot"));
    }
    if labels.iter().any(|label| label.len() > MAX_LABEL_BYTES) {
        return Err(MailboxError::Address("a domain label longer than 63 bytes"));
    }
    if labels.iter().any(|label| {
        label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    }) {
        return Err(MailboxError::Address(
            "a domain label is not letters, digits or `-`",
        ));
    }
    Ok(())
}

/// The dot-atom characters an unquoted local part may use.
fn is_atom_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~.".contains(c)
}

/// The header tokens of this mailbox: the display name (a quoted-string or RFC 2047 encoded-words)
/// followed by `<addr>`, or the bare address.
impl Mailbox {
    fn tokens(&self) -> Vec<String> {
        let Some(name) = &self.name else {
            return vec![self.addr.clone()];
        };
        let phrase = if is_printable_ascii(name) {
            vec![quote_phrase(name)]
        } else {
            encoded_words(name)
        };
        let mut tokens = phrase;
        let last = tokens.len() - 1;
        tokens[last].push_str(&format!(" <{}>", self.addr));
        tokens
    }
}

fn is_printable_ascii(text: &str) -> bool {
    text.chars().all(|c| (' '..='~').contains(&c))
}

/// A quoted-string with `\` and `"` escaped, so a comma, a `<` or a phrase special stays inside
/// the display name.
fn quote_phrase(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    for c in name.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// RFC 2047 base64 encoded-words, each holding whole UTF-8 characters.
fn encoded_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        if !current.is_empty() && current.len() + c.len_utf8() > ENCODED_WORD_BYTES {
            out.push(encoded_word(&current));
            current.clear();
        }
        current.push(c);
    }
    if !current.is_empty() {
        out.push(encoded_word(&current));
    }
    out
}

fn encoded_word(text: &str) -> String {
    format!("=?UTF-8?B?{}?=", STANDARD.encode(text.as_bytes()))
}

/// Joins header tokens under `name`, folding with CRLF + space where a line would grow past
/// [`FOLD_WIDTH`]. A token is never split, so a quoted-string, an encoded-word and an address all
/// stay whole.
fn fold(name: &str, tokens: &[String]) -> String {
    let mut out = format!("{name}:");
    let mut width = name.len() + 1;
    for token in tokens {
        if width + 1 + token.len() > FOLD_WIDTH && width > name.len() + 1 {
            // The space pushed below is the continuation line's leading space too.
            out.push_str("\r\n");
            width = 1 + token.len();
        } else {
            width += 1 + token.len();
        }
        out.push(' ');
        out.push_str(token);
    }
    out.push_str("\r\n");
    out
}

/// The `To`/`Cc`/`Bcc` header value for a list, with a comma on every mailbox but the last.
fn address_tokens(mailboxes: &[Mailbox]) -> Vec<String> {
    let mut tokens = Vec::new();
    for (i, mailbox) in mailboxes.iter().enumerate() {
        let mut own = mailbox.tokens();
        if i + 1 < mailboxes.len() {
            own.last_mut()
                .expect("a mailbox has at least its address token")
                .push(',');
        }
        tokens.extend(own);
    }
    tokens
}

/// A string cut into single-space-separated tokens, so folding never collapses a run of spaces.
fn word_tokens(text: &str) -> Vec<String> {
    text.split(' ').map(str::to_string).collect()
}

/// Base64 as CRLF-terminated lines of [`BASE64_LINE`] characters.
fn base64_lines(bytes: &[u8]) -> String {
    let encoded = STANDARD.encode(bytes);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / BASE64_LINE * 2 + 2);
    let mut rest = encoded.as_str();
    while !rest.is_empty() {
        let take = BASE64_LINE.min(rest.len());
        out.push_str(&rest[..take]);
        out.push_str("\r\n");
        rest = &rest[take..];
    }
    out
}

/// The message to build: everything but the headers the builder derives.
pub struct Message<'a> {
    pub from: &'a Mailbox,
    pub to: &'a [Mailbox],
    pub cc: &'a [Mailbox],
    pub bcc: &'a [Mailbox],
    pub subject: &'a str,
    pub body: &'a str,
    pub html: Option<&'a str>,
}

/// The built message, in the two shapes the transports need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    /// Every header including `Bcc`; the Gmail API strips `Bcc` on delivery.
    pub with_bcc: String,
    /// The message without `Bcc`, whose addresses go in `RCPT TO` only.
    pub without_bcc: String,
    /// Every recipient address: `to`, then `cc`, then `bcc`.
    pub envelope: Vec<String>,
}

/// Builds the RFC 5322 message, dated now with a fresh message id.
pub fn build(message: &Message<'_>) -> Built {
    build_with(
        message,
        &jiff::Timestamp::now(),
        &uuid::Uuid::new_v4().to_string(),
    )
}

/// [`build`] with the date and the message-id's local part given, for tests.
pub fn build_with(message: &Message<'_>, at: &jiff::Timestamp, id: &str) -> Built {
    let mut head = String::new();
    head.push_str(&fold("From", &message.from.tokens()));
    head.push_str(&fold("To", &address_tokens(message.to)));
    if !message.cc.is_empty() {
        head.push_str(&fold("Cc", &address_tokens(message.cc)));
    }
    let bcc = if message.bcc.is_empty() {
        String::new()
    } else {
        fold("Bcc", &address_tokens(message.bcc))
    };
    head.push_str(&fold("Subject", &subject_tokens(message.subject)));
    let date = jiff::fmt::rfc2822::to_string(&at.to_zoned_datetime(jiff::tz::TimeZone::UTC))
        .unwrap_or_else(|_| "Thu, 01 Jan 1970 00:00:00 +0000".to_string());
    head.push_str(&format!("Date: {date}\r\n"));
    head.push_str(&format!("Message-ID: <{id}@{}>\r\n", message.from.domain()));
    head.push_str("MIME-Version: 1.0\r\n");
    let body = content(message);

    let mut envelope: Vec<String> = message
        .to
        .iter()
        .chain(message.cc)
        .chain(message.bcc)
        .map(|mailbox| mailbox.addr().to_string())
        .collect();
    // One address may be named twice (to and cc, or cc and bcc); it still gets one envelope entry.
    let mut seen = std::collections::BTreeSet::new();
    envelope.retain(|addr| seen.insert(addr.to_ascii_lowercase()));

    Built {
        with_bcc: format!("{head}{bcc}{body}"),
        without_bcc: format!("{head}{body}"),
        envelope,
    }
}

fn subject_tokens(subject: &str) -> Vec<String> {
    if is_printable_ascii(subject) {
        word_tokens(subject)
    } else {
        encoded_words(subject)
    }
}

/// The body headers and the body: one base64 text part, or a `multipart/alternative` of the text
/// and the HTML.
fn content(message: &Message<'_>) -> String {
    match message.html {
        None => format!(
            "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
            base64_lines(message.body.as_bytes())
        ),
        Some(_) => {
            let boundary = format!("=_fontaine_{}", uuid::Uuid::new_v4());
            let mut out =
                format!("Content-Type: multipart/alternative; boundary=\"{boundary}\"\r\n\r\n");
            for (kind, body) in [
                ("text/plain", message.body),
                ("text/html", message.html.unwrap_or_default()),
            ] {
                out.push_str(&format!("--{boundary}\r\n"));
                out.push_str(&format!("Content-Type: {kind}; charset=utf-8\r\n"));
                out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
                out.push_str(&base64_lines(body.as_bytes()));
            }
            out.push_str(&format!("--{boundary}--\r\n"));
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mailbox(text: &str) -> Mailbox {
        parse_mailbox(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn at(secs: i64) -> jiff::Timestamp {
        jiff::Timestamp::from_second(secs).unwrap()
    }

    const NOW: i64 = 1_798_000_000;

    #[test]
    fn a_bare_address_parses_with_no_display_name() {
        let m = mailbox("alice@example.com");
        assert_eq!((m.addr(), m.name()), ("alice@example.com", None));
        assert_eq!(m.domain(), "example.com");
    }

    #[test]
    fn a_display_name_parses_and_renders_quoted() {
        let m = mailbox("Alice \"A. C.\" Smith <alice@example.com>");
        assert_eq!(m.name(), Some("Alice \"A. C.\" Smith"));
        let rendered = m.tokens().join(" ");
        assert_eq!(rendered, r#""Alice \"A. C.\" Smith" <alice@example.com>"#);
    }

    #[test]
    fn a_non_ascii_display_name_becomes_an_encoded_word() {
        let m = mailbox("Zoë <zoe@example.com>");
        let rendered = m.tokens().join(" ");
        assert!(rendered.contains("=?UTF-8?B?"), "{rendered}");
        assert!(!rendered.contains("Zoë"), "{rendered}");
        assert!(rendered.ends_with("<zoe@example.com>"), "{rendered}");
    }

    #[test]
    fn a_local_part_may_use_every_atom_character() {
        for addr in [
            "a.b@example.com",
            "a+b@example.com",
            "a!#$%&'*+-/=?^_`{|}~@sub.example.com",
            "A-1@a-b.example",
        ] {
            assert!(parse_mailbox(addr).is_ok(), "{addr}");
        }
    }

    #[test]
    fn one_bad_character_refuses_the_address() {
        for bad in [
            "",
            "   ",
            "alice",
            "alice@",
            "@example.com",
            "alice@localhost",
            "alice@-example.com",
            "alice@example-.com",
            "alice@exa mple.com",
            ".alice@example.com",
            "alice.@example.com",
            "a..b@example.com",
            "alice example@example.com",
            "\"alice smith\"@example.com",
            "alice@example.com, bob@example.com",
            "group: alice@example.com;",
            "alice@example.com (Alice)",
            "Alice <alice@example.com",
            "Alice alice@example.com>",
            "<>",
            "Alice <>",
            "a@b@c.com",
        ] {
            assert!(parse_mailbox(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn addresses_and_display_names_beyond_their_caps_are_refused() {
        let long_local = format!("{}@example.com", "x".repeat(MAX_LOCAL_BYTES + 1));
        assert!(parse_mailbox(&long_local).is_err(), "{long_local}");
        let long_label = format!("a@{}.com", "x".repeat(MAX_LABEL_BYTES + 1));
        assert!(parse_mailbox(&long_label).is_err(), "{long_label}");
        let long_domain = format!(
            "a@{}",
            (0..5)
                .map(|_| "x".repeat(MAX_LABEL_BYTES))
                .collect::<Vec<_>>()
                .join(".")
        );
        assert!(parse_mailbox(&long_domain).is_err(), "{long_domain}");
        let long_addr = format!(
            "{}@{}",
            "x".repeat(63),
            ["x".repeat(63), "y".repeat(63), "z".repeat(63)].join(".")
        );
        assert!(long_addr.len() > MAX_ADDRESS_BYTES);
        assert!(parse_mailbox(&long_addr).is_err(), "{long_addr}");
        let long_name = format!("{} <a@example.com>", "N".repeat(MAX_NAME_CHARS + 1));
        assert!(parse_mailbox(&long_name).is_err());
        let longest_name = format!("{} <a@example.com>", "N".repeat(MAX_NAME_CHARS));
        assert!(parse_mailbox(&longest_name).is_ok());
    }

    #[test]
    fn a_cr_or_lf_in_a_name_or_address_is_refused() {
        for bad in [
            "Alice\r\nBcc: evil@example.com <alice@example.com>",
            "alice@example.com\n",
            "alice@example.com\r",
            "A\nddress <alice@example.com>",
        ] {
            assert!(parse_mailbox(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_ascii_subject_stays_literal() {
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com")];
        let built = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[],
                bcc: &[],
                subject: "Q3 report",
                body: "hello",
                html: None,
            },
            &at(NOW),
            "id-1",
        );
        assert!(
            built.without_bcc.contains("Subject: Q3 report\r\n"),
            "{}",
            built.without_bcc
        );
        assert!(!built.without_bcc.contains("=?UTF-8?"));
    }

    #[test]
    fn a_utf8_subject_round_trips_as_an_encoded_word() {
        let subject = "Rapport trimestriel — 4e trimestre";
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com")];
        let built = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[],
                bcc: &[],
                subject,
                body: "hello",
                html: None,
            },
            &at(NOW),
            "id-1",
        );
        let line = built
            .without_bcc
            .split("\r\n")
            .find(|l| l.starts_with("Subject:"))
            .expect("a subject header");
        assert!(!line.contains("—"), "{line}");
        let decoded = decode_encoded_words(&built.without_bcc);
        assert!(decoded.contains(subject), "{decoded}");
    }

    fn decode_encoded_words(text: &str) -> String {
        let mut out = text.to_string();
        while let Some(at) = out.find("=?UTF-8?B?") {
            let rest = &out[at + "=?UTF-8?B?".len()..];
            let end = rest.find("?=").expect("a closed encoded word");
            let bytes = STANDARD.decode(&rest[..end]).unwrap();
            let word = String::from_utf8(bytes).unwrap();
            out.replace_range(at..at + "=?UTF-8?B?".len() + end + 2, &word);
        }
        out
    }

    #[test]
    fn a_long_ascii_subject_folds_with_crlf_and_space() {
        let subject = "word ".repeat(40).trim_end().to_string();
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com")];
        let built = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[],
                bcc: &[],
                subject: &subject,
                body: "hello",
                html: None,
            },
            &at(NOW),
            "id-1",
        );
        assert!(
            built.without_bcc.contains("Subject: word word"),
            "{}",
            built.without_bcc
        );
        assert!(built.without_bcc.contains("\r\n "), "the header is folded");
        assert!(
            built
                .without_bcc
                .lines()
                .filter(|l| l.starts_with("Subject:") || l.starts_with(' '))
                .all(|l| l.len() <= FOLD_WIDTH + 1)
        );
        let unfolded = built
            .without_bcc
            .replace("\r\n ", " ")
            .split("\r\n\r\n")
            .next()
            .unwrap()
            .to_string();
        assert!(
            unfolded.contains(&format!("Subject: {subject}")),
            "{unfolded}"
        );
    }

    #[test]
    fn every_header_line_ends_in_crlf() {
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com"), mailbox("c@example.com")];
        let built = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[mailbox("d@example.com")],
                bcc: &[mailbox("e@example.com")],
                subject: "hi",
                body: "line one\nline two\n",
                html: Some("<p>line one</p>"),
            },
            &at(NOW),
            "id-1",
        );
        for raw in [&built.with_bcc, &built.without_bcc] {
            let lone_lf = raw
                .as_bytes()
                .iter()
                .enumerate()
                .filter(|(i, b)| **b == b'\n' && (*i == 0 || raw.as_bytes()[i - 1] != b'\r'))
                .count();
            assert_eq!(lone_lf, 0, "{raw}");
            assert!(raw.ends_with("\r\n"), "{raw}");
        }
    }

    #[test]
    fn several_to_and_cc_addresses_each_keep_their_own_header_slot() {
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com"), mailbox("Carol <c@example.com>")];
        let built = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[mailbox("d@example.com"), mailbox("e@example.com")],
                bcc: &[],
                subject: "hi",
                body: "b",
                html: None,
            },
            &at(NOW),
            "id-1",
        );
        let unfolded = built.without_bcc.replace("\r\n ", " ");
        assert!(
            unfolded.contains("To: b@example.com, \"Carol\" <c@example.com>\r\n"),
            "{unfolded}"
        );
        assert!(
            unfolded.contains("Cc: d@example.com, e@example.com\r\n"),
            "{unfolded}"
        );
        assert_eq!(
            built.envelope,
            [
                "b@example.com",
                "c@example.com",
                "d@example.com",
                "e@example.com"
            ]
        );
    }

    #[test]
    fn bcc_is_in_the_envelope_and_the_gmail_message_but_never_the_smtp_bytes() {
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com")];
        let built = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[],
                bcc: &[mailbox("secret@example.com")],
                subject: "hi",
                body: "b",
                html: None,
            },
            &at(NOW),
            "id-1",
        );
        assert!(built.with_bcc.contains("Bcc: secret@example.com\r\n"));
        assert!(!built.without_bcc.contains("secret@example.com"));
        assert!(built.envelope.contains(&"secret@example.com".to_string()));
    }

    #[test]
    fn the_body_is_base64_wrapped_at_76_columns() {
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com")];
        let body = "x".repeat(300);
        let built = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[],
                bcc: &[],
                subject: "hi",
                body: &body,
                html: None,
            },
            &at(NOW),
            "id-1",
        );
        let (_, payload) = built.without_bcc.split_once("\r\n\r\n").unwrap();
        let lines: Vec<&str> = payload.trim_end_matches("\r\n").split("\r\n").collect();
        assert!(lines.len() > 1);
        for line in &lines[..lines.len() - 1] {
            assert_eq!(line.len(), BASE64_LINE, "{line}");
        }
        let joined: String = lines.concat();
        assert_eq!(STANDARD.decode(joined).unwrap(), body.as_bytes());
    }

    #[test]
    fn html_makes_a_multipart_alternative_of_text_then_html() {
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com")];
        let plain = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[],
                bcc: &[],
                subject: "hi",
                body: "text body",
                html: None,
            },
            &at(NOW),
            "id-1",
        );
        assert!(
            plain
                .without_bcc
                .contains("Content-Type: text/plain; charset=utf-8")
        );
        assert!(!plain.without_bcc.contains("multipart"));

        let both = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[],
                bcc: &[],
                subject: "hi",
                body: "text body",
                html: Some("<p>html body</p>"),
            },
            &at(NOW),
            "id-1",
        );
        assert!(
            both.without_bcc
                .contains("Content-Type: multipart/alternative; boundary=\"")
        );
        let text_at = both.without_bcc.find("text/plain").unwrap();
        let html_at = both.without_bcc.find("text/html").unwrap();
        assert!(text_at < html_at, "text comes first");
        assert!(both.without_bcc.contains("--="));
        assert!(both.without_bcc.trim_end().ends_with("--"));
        let boundary = both
            .without_bcc
            .split("boundary=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_string();
        assert!(both.without_bcc.contains(&format!("--{boundary}\r\n")));
        assert!(both.without_bcc.contains(&format!("--{boundary}--\r\n")));
    }

    #[test]
    fn the_date_is_rfc5322_utc_and_the_message_id_carries_the_from_domain() {
        let from = mailbox("a@example.com");
        let to = [mailbox("b@example.com")];
        let built = build_with(
            &Message {
                from: &from,
                to: &to,
                cc: &[],
                bcc: &[],
                subject: "hi",
                body: "b",
                html: None,
            },
            &at(NOW),
            "abc",
        );
        let date_line = built
            .without_bcc
            .split("\r\n")
            .find(|l| l.starts_with("Date: "))
            .unwrap();
        let date = date_line.strip_prefix("Date: ").unwrap();
        assert!(date.ends_with("+0000"), "{date}");
        jiff::fmt::rfc2822::parse(date).expect("the date is RFC 2822");
        assert!(
            built
                .without_bcc
                .contains("Message-ID: <abc@example.com>\r\n")
        );
        assert!(built.without_bcc.contains("MIME-Version: 1.0\r\n"));
    }
}
