use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::config::ConfigError;

pub const CREDENTIALS_FILE: &str = "credentials.toml";

pub fn credentials_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CREDENTIALS_FILE)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    accounts: BTreeMap<String, Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    telemetry: Option<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    websearch: Option<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<EmailEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    mcp: BTreeMap<String, McpEntry>,
}

/// One streamable HTTP MCP server's OAuth material. `credentials` and `state` are rmcp's
/// `StoredCredentials` and `StoredAuthorizationState` serialized as opaque JSON strings, so this
/// file's parsing stays decoupled from the pinned rmcp version and a newer one can migrate on
/// read. `resource` is the URL the credentials were issued for: a declaration whose URL differs
/// never receives the token.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
}

impl McpEntry {
    pub fn is_empty(&self) -> bool {
        self.credentials.is_none() && self.state.is_none() && self.resource.is_none()
    }
}

/// `[email]`: the built-in `send_email` tool's credential. Kept apart from `accounts` like
/// `[telemetry]` and `[websearch]`, so no account name can shadow it. Exactly one of `password`
/// (SMTP AUTH, `fontaine email password`) and `oauth` (Gmail, `fontaine email login gmail`) is
/// set; [`check`] enforces it. A missing OAuth client pair is not a parse error, so
/// `Config::email_config` can name the login command and the login can prompt for the pair.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth: Option<OAuthEntry>,
}

/// `extra` is flattened so provider metadata sits beside the tokens in the file. Unknown keys
/// are therefore kept rather than refused.
#[derive(Serialize, Deserialize)]
struct OAuthEntry {
    access: String,
    refresh: String,
    expires_at: u64,
    #[serde(flatten)]
    extra: BTreeMap<String, String>,
}

/// Exactly one of the two is set; [`check`] enforces it after parsing.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth: Option<OAuthEntry>,
}

/// A sign-in's token pair. Not `Debug`-derived: the values are secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthTokens {
    pub access: String,
    pub refresh: String,
    /// Unix seconds.
    pub expires_at: u64,
    /// Provider metadata such as `server`, `org_id` and `email`.
    pub extra: BTreeMap<String, String>,
}

impl std::fmt::Debug for OAuthTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OAuthTokens(..)")
    }
}

impl From<&OAuthTokens> for OAuthEntry {
    fn from(t: &OAuthTokens) -> Self {
        OAuthEntry {
            access: t.access.clone(),
            refresh: t.refresh.clone(),
            expires_at: t.expires_at,
            extra: t.extra.clone(),
        }
    }
}

/// What an account has stored.
#[derive(Clone, PartialEq, Eq)]
pub enum StoredCredential {
    ApiKey(String),
    OAuth(OAuthTokens),
}

impl std::fmt::Debug for StoredCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoredCredential::ApiKey(_) => f.write_str("ApiKey(..)"),
            StoredCredential::OAuth(_) => f.write_str("OAuth(..)"),
        }
    }
}

/// `toml`'s message echoes wrongly typed values and unknown field names, either of which can be
/// a pasted key, so no text from the error is ever reported.
const MALFORMED: &str = "malformed credentials file";

/// Stored API keys, read-only. Not `Debug`: the values are secrets.
#[derive(Default)]
pub struct Credentials(File);

impl Credentials {
    /// A missing file is an empty store; any other I/O error or an unparseable file is a
    /// config error naming the path.
    pub fn load(data_dir: &Path) -> Result<Self, ConfigError> {
        let path = credentials_path(data_dir);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => return Err(ConfigError::Read { path, source }),
        };
        parse(&text, path).map(Credentials)
    }

    pub fn account(&self, name: &str) -> Option<StoredCredential> {
        let entry = self.0.accounts.get(name)?;
        match (&entry.api_key, &entry.oauth) {
            (Some(key), _) if !key.is_empty() => Some(StoredCredential::ApiKey(key.clone())),
            (_, Some(oauth)) => Some(StoredCredential::OAuth(OAuthTokens {
                access: oauth.access.clone(),
                refresh: oauth.refresh.clone(),
                expires_at: oauth.expires_at,
                extra: oauth.extra.clone(),
            })),
            _ => None,
        }
    }

    /// Kept apart from accounts, so an account named `telemetry` cannot shadow it.
    pub fn telemetry(&self) -> Option<&str> {
        self.0
            .telemetry
            .as_ref()
            .and_then(|e| e.api_key.as_deref())
            .filter(|k| !k.is_empty())
    }

    /// Every stored MCP server entry, for scrubbing their tokens from reports.
    pub fn mcp_entries(&self) -> impl Iterator<Item = &McpEntry> {
        self.0.mcp.values()
    }

    /// Kept apart from accounts, like the telemetry key.
    pub fn websearch(&self) -> Option<&str> {
        self.0
            .websearch
            .as_ref()
            .and_then(|e| e.api_key.as_deref())
            .filter(|k| !k.is_empty())
    }

    /// The stored SMTP password, when one is stored.
    pub fn email_password(&self) -> Option<&str> {
        self.0
            .email
            .as_ref()
            .and_then(|e| e.password.as_deref())
            .filter(|p| !p.is_empty())
    }

    /// The stored Gmail sign-in. Its `extra` carries `client_id` and `client_secret`, when the
    /// login was given them.
    pub fn email_oauth(&self) -> Option<OAuthTokens> {
        let oauth = self.0.email.as_ref()?.oauth.as_ref()?;
        Some(OAuthTokens {
            access: oauth.access.clone(),
            refresh: oauth.refresh.clone(),
            expires_at: oauth.expires_at,
            extra: oauth.extra.clone(),
        })
    }
}

/// An entry holds exactly one of `api_key` and `oauth`, `[telemetry]` and `[websearch]` only an
/// `api_key`, and `[email]` exactly one of `password` and `oauth`.
fn check(file: &File) -> bool {
    let one = |e: &Entry| e.api_key.is_some() != e.oauth.is_some();
    file.accounts.values().all(one)
        && [&file.telemetry, &file.websearch]
            .into_iter()
            .all(|entry| entry.as_ref().is_none_or(|e| one(e) && e.oauth.is_none()))
        && file
            .email
            .as_ref()
            .is_none_or(|e| e.password.is_some() != e.oauth.is_some())
}

fn parse_toml(text: &str) -> Result<File, Option<(usize, usize)>> {
    let file: File = toml::from_str(text).map_err(|e| Some(line_col(text, &e)))?;
    if check(&file) { Ok(file) } else { Err(None) }
}

fn parse(text: &str, path: PathBuf) -> Result<File, ConfigError> {
    parse_toml(text).map_err(|position| ConfigError::Credentials {
        path,
        position,
        message: MALFORMED.to_string(),
    })
}

/// Holds the exclusive lock on `<data_dir>/credentials.lock` until dropped. Every writer of
/// `credentials.toml` takes it, so a rotated refresh token is never overwritten by a stale
/// read-modify-write.
pub struct Lock(#[expect(dead_code, reason = "held for Drop")] crate::core::file_lock::FileLock);

/// Blocks until the lock is held.
pub fn lock(data_dir: &Path) -> Result<Lock, ConfigError> {
    let path = data_dir.join(CREDENTIALS_FILE);
    crate::core::file_lock::lock(&path)
        .map(Lock)
        .map_err(|source| ConfigError::Write {
            path: path.with_extension("lock"),
            source,
        })
}

/// Stores `secret` as the API key of account `name`, keeping every other entry. Read-modify-write
/// through the owner-only writer. A trailing newline is trimmed; an empty secret is a usage error
/// and an unparseable existing file is a config error, neither touching the file.
pub fn store(data_dir: &Path, name: &str, secret: &str) -> Result<(), ConfigError> {
    let secret = secret.trim_end_matches(['\n', '\r']);
    if secret.is_empty() {
        return Err(ConfigError::usage(
            "the secret is empty; nothing was stored",
        ));
    }
    let entry = Entry {
        api_key: Some(secret.to_string()),
        oauth: None,
    };
    let _lock = lock(data_dir)?;
    write_entry(data_dir, name, entry)
}

/// Stores a sign-in's tokens for `name`, replacing whatever the account had.
pub fn store_oauth(data_dir: &Path, name: &str, tokens: &OAuthTokens) -> Result<(), ConfigError> {
    let lock = lock(data_dir)?;
    store_oauth_locked(data_dir, name, tokens, &lock)
}

/// [`store_oauth`] for a caller that already holds the lock, which it proves by passing it.
pub fn store_oauth_locked(
    data_dir: &Path,
    name: &str,
    tokens: &OAuthTokens,
    _lock: &Lock,
) -> Result<(), ConfigError> {
    let entry = Entry {
        api_key: None,
        oauth: Some(tokens.into()),
    };
    write_entry(data_dir, name, entry)
}

fn write_entry(data_dir: &Path, name: &str, entry: Entry) -> Result<(), ConfigError> {
    let path = credentials_path(data_dir);
    let read_err = |source| ConfigError::Read {
        path: path.clone(),
        source,
    };
    let mut file = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text, path.clone())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => File::default(),
        Err(e) => return Err(read_err(e)),
    };
    file.accounts.insert(name.to_string(), entry);
    write_file(data_dir, &path, &file)
}

/// Stores `secret` as the SMTP password, keeping every other entry. A trailing newline is
/// trimmed; an empty secret is a usage error and an unparseable existing file is a config
/// error, neither touching the file.
pub fn store_email_password(data_dir: &Path, secret: &str) -> Result<(), ConfigError> {
    let secret = secret.trim_end_matches(['\n', '\r']);
    if secret.is_empty() {
        return Err(ConfigError::usage(
            "the password is empty; nothing was stored",
        ));
    }
    let _lock = lock(data_dir)?;
    write_email(data_dir, Some(email_password_entry(secret)))
}

/// Stores the Gmail sign-in's tokens, replacing whatever `[email]` held.
pub fn store_email_oauth(data_dir: &Path, tokens: &OAuthTokens) -> Result<(), ConfigError> {
    let lock = lock(data_dir)?;
    store_email_oauth_locked(data_dir, tokens, &lock)
}

/// [`store_email_oauth`] for a caller that already holds the lock, which it proves by passing it.
pub fn store_email_oauth_locked(
    data_dir: &Path,
    tokens: &OAuthTokens,
    _lock: &Lock,
) -> Result<(), ConfigError> {
    write_email(data_dir, Some(email_oauth_entry(tokens)))
}

fn email_password_entry(secret: &str) -> EmailEntry {
    EmailEntry {
        password: Some(secret.to_string()),
        oauth: None,
    }
}

fn email_oauth_entry(tokens: &OAuthTokens) -> EmailEntry {
    EmailEntry {
        password: None,
        oauth: Some(tokens.into()),
    }
}

fn write_email(data_dir: &Path, entry: Option<EmailEntry>) -> Result<(), ConfigError> {
    let path = credentials_path(data_dir);
    let mut file = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text, path.clone())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => File::default(),
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    file.email = entry;
    write_file(data_dir, &path, &file)
}

/// Removes the `[email]` entry and keeps every other one. `false` when nothing was stored. An
/// unparseable existing file is a config error and is left untouched.
///
/// The process-wide Gmail token source is forgotten too, so a later sign-in never inherits its
/// cached access token.
pub fn remove_email(data_dir: &Path) -> Result<bool, ConfigError> {
    let _lock = lock(data_dir)?;
    let path = credentials_path(data_dir);
    let mut file = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text, path.clone())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            crate::core::providers::token_source::forget_email(data_dir);
            return Ok(false);
        }
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    if file.email.take().is_none() {
        crate::core::providers::token_source::forget_email(data_dir);
        return Ok(false);
    }
    write_file(data_dir, &path, &file)?;
    crate::core::providers::token_source::forget_email(data_dir);
    Ok(true)
}

fn write_file(data_dir: &Path, path: &Path, file: &File) -> Result<(), ConfigError> {
    let write_err = |source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    };
    let text = toml::to_string(file).map_err(|e| ConfigError::Parse {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    std::fs::create_dir_all(data_dir).map_err(write_err)?;
    crate::core::owner_only::write_atomic(path, text.as_bytes()).map_err(write_err)
}

/// Removes account `name`'s entry and keeps every other one. `false` when nothing was stored.
/// An unparseable existing file is a config error and is left untouched.
///
/// The process-wide OAuth token source under that name is forgotten too, so an account later
/// given the name never inherits its cached access token.
pub fn remove(data_dir: &Path, name: &str) -> Result<bool, ConfigError> {
    let _lock = lock(data_dir)?;
    let path = credentials_path(data_dir);
    let mut file = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text, path.clone())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            crate::core::providers::token_source::forget(data_dir, name);
            return Ok(false);
        }
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    if file.accounts.remove(name).is_none() {
        crate::core::providers::token_source::forget(data_dir, name);
        return Ok(false);
    }
    write_file(data_dir, &path, &file)?;
    crate::core::providers::token_source::forget(data_dir, name);
    Ok(true)
}

/// Copies account `from`'s entry (API key or sign-in) to `to`, for the caller that holds the lock.
/// `false` when `from` has nothing stored. A `to` that already has an entry is refused, so a
/// copy never overwrites another account's credential; an unparseable file is left untouched.
pub fn copy_entry_locked(
    data_dir: &Path,
    from: &str,
    to: &str,
    _lock: &Lock,
) -> Result<bool, ConfigError> {
    let path = credentials_path(data_dir);
    let mut file = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text, path.clone())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    if file.accounts.contains_key(to) {
        return Err(ConfigError::usage(format!(
            "a credential is already stored under `{to}`"
        )));
    }
    let Some(entry) = file.accounts.get(from) else {
        return Ok(false);
    };
    let copy = Entry {
        api_key: entry.api_key.clone(),
        oauth: entry.oauth.as_ref().map(|o| OAuthEntry {
            access: o.access.clone(),
            refresh: o.refresh.clone(),
            expires_at: o.expires_at,
            extra: o.extra.clone(),
        }),
    };
    file.accounts.insert(to.to_string(), copy);
    write_file(data_dir, &path, &file)?;
    Ok(true)
}

/// Whether the credentials file holds an entry for account `name`.
pub fn has_entry(data_dir: &Path, name: &str) -> Result<bool, ConfigError> {
    Ok(Credentials::load(data_dir)?.0.accounts.contains_key(name))
}

/// The MCP server `name`'s OAuth entry, if one is stored. Takes no lock: writers replace the file
/// atomically, so a read sees a whole file, and a refresh holding the lock across a network call
/// must not stall read-only callers. Not for read-modify-write; use [`mcp_get_locked`] there.
pub fn mcp_get(data_dir: &Path, name: &str) -> Result<Option<McpEntry>, ConfigError> {
    read_mcp_entry(data_dir, name)
}

/// [`mcp_get`] for a caller that already holds the lock, which it proves by passing it.
pub fn mcp_get_locked(
    data_dir: &Path,
    name: &str,
    _lock: &Lock,
) -> Result<Option<McpEntry>, ConfigError> {
    read_mcp_entry(data_dir, name)
}

fn read_mcp_entry(data_dir: &Path, name: &str) -> Result<Option<McpEntry>, ConfigError> {
    let path = credentials_path(data_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    Ok(parse(&text, path)?.mcp.get(name).cloned())
}

/// Stores `entry` as the MCP server `name`'s OAuth entry, keeping every other entry. An
/// unparseable existing file is a config error and is left untouched.
pub fn mcp_put(data_dir: &Path, name: &str, entry: McpEntry) -> Result<(), ConfigError> {
    let lock = lock(data_dir)?;
    mcp_put_locked(data_dir, name, entry, &lock)
}

/// [`mcp_put`] for a caller that already holds the lock, which it proves by passing it.
pub fn mcp_put_locked(
    data_dir: &Path,
    name: &str,
    entry: McpEntry,
    _lock: &Lock,
) -> Result<(), ConfigError> {
    let path = credentials_path(data_dir);
    let read_err = |source| ConfigError::Read {
        path: path.clone(),
        source,
    };
    let mut file = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text, path.clone())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => File::default(),
        Err(e) => return Err(read_err(e)),
    };
    if entry.is_empty() {
        file.mcp.remove(name);
    } else {
        file.mcp.insert(name.to_string(), entry);
    }
    write_file(data_dir, &path, &file)
}

/// Removes the MCP server `name`'s OAuth entry and keeps every other one. `false` when nothing
/// was stored. An unparseable existing file is a config error and is left untouched.
pub fn mcp_remove(data_dir: &Path, name: &str) -> Result<bool, ConfigError> {
    let lock = lock(data_dir)?;
    mcp_remove_locked(data_dir, name, &lock)
}

/// [`mcp_remove`] for a caller that already holds the lock, which it proves by passing it.
pub fn mcp_remove_locked(data_dir: &Path, name: &str, _lock: &Lock) -> Result<bool, ConfigError> {
    let path = credentials_path(data_dir);
    let mut file = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text, path.clone())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    if file.mcp.remove(name).is_none() {
        return Ok(false);
    }
    write_file(data_dir, &path, &file)?;
    Ok(true)
}

/// Schema check for `credentials.toml` text, used by the docs check.
pub fn validate_credentials_toml(text: &str) -> Result<(), String> {
    parse_toml(text)
        .map(|_| ())
        .map_err(|position| match position {
            Some((line, column)) => format!("{line}:{column}: {MALFORMED}"),
            None => MALFORMED.to_string(),
        })
}

/// 1-based position of the error. `toml::de::Error`'s `Display` quotes the source line, which
/// would leak the key, so only the position is ever reported.
fn line_col(text: &str, e: &toml::de::Error) -> (usize, usize) {
    let start = e.span().map_or(0, |s| s.start).min(text.len());
    let before = &text.as_bytes()[..start];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let column = start
        - before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
        + 1;
    (line, column)
}
