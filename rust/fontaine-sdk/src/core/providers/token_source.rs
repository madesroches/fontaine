//! A signed-in account's access token, kept fresh. One `TokenSource` per slot serves every
//! client of that slot in the process, and the refresh is coordinated across processes
//! through `credentials.lock`, because refresh tokens rotate: two unsynchronized refreshes would
//! leave one of them holding a dead token.

use crate::tools::lock::lock;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use futures::future::BoxFuture;

use super::device_flow::{FlowError, RefreshError};
use super::warn::Warn;
use crate::core::credentials::{self, Credentials, OAuthTokens, StoredCredential};

/// A token with less than this left is refreshed before use.
const REFRESH_MARGIN_SECS: u64 = 5 * 60;

/// After a transient refresh failure the still-valid token is served for this long before
/// another refresh is attempted.
const RETRY_BACKOFF_SECS: u64 = 30;

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Exchanges a refresh token for a new pair.
pub trait Refresher: Send + Sync {
    fn refresh<'a>(
        &'a self,
        current: &'a OAuthTokens,
    ) -> BoxFuture<'a, Result<OAuthTokens, RefreshError>>;
}

/// Where a token pair lives in `credentials.toml`, which decides both the entry a refresh
/// rewrites and the sign-in command an error names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TokenSlot {
    /// `[accounts.<name>]`.
    Account(String),
    /// `[email]`.
    Email,
}

impl TokenSlot {
    /// The command the user runs to sign in again.
    fn sign_in(&self) -> String {
        match self {
            TokenSlot::Account(account) => format!("`/login {account}` in `fontaine`"),
            TokenSlot::Email => "`fontaine email login gmail`".to_string(),
        }
    }

    /// What the slot is called in a sentence.
    fn subject(&self) -> String {
        match self {
            TokenSlot::Account(account) => format!("the sign-in for account `{account}`"),
            TokenSlot::Email => "the Gmail sign-in".to_string(),
        }
    }

    /// What the slot is called after "the refreshed": names the entry a save rewrote.
    fn refreshed(&self) -> String {
        match self {
            TokenSlot::Account(account) => format!("sign-in for account `{account}`"),
            TokenSlot::Email => "Gmail sign-in".to_string(),
        }
    }

    fn account(&self) -> Option<&str> {
        match self {
            TokenSlot::Account(account) => Some(account),
            TokenSlot::Email => None,
        }
    }
}

/// Why no access token could be produced. Every case names the sign-in command, so the message
/// reaching the user already says what to do.
#[derive(Debug)]
pub struct TokenError {
    slot: TokenSlot,
    kind: Box<TokenErrorKind>,
}

#[derive(Debug)]
enum TokenErrorKind {
    SignedOut,
    NoSignIn,
    Refresh(FlowError),
    Lock(Box<dyn std::error::Error + Send + Sync>),
    Task(tokio::task::JoinError),
}

impl TokenError {
    fn new(slot: &TokenSlot, kind: TokenErrorKind) -> Self {
        TokenError {
            slot: slot.clone(),
            kind: Box::new(kind),
        }
    }
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let subject = self.slot.subject();
        let sign_in = self.slot.sign_in();
        match &*self.kind {
            TokenErrorKind::SignedOut => {
                write!(f, "{subject} has ended; run {sign_in}")
            }
            TokenErrorKind::NoSignIn => match self.slot.account() {
                Some(account) => write!(f, "account `{account}` is not signed in; run {sign_in}"),
                None => write!(f, "{subject} is missing; run {sign_in}"),
            },
            TokenErrorKind::Refresh(_) => write!(
                f,
                "could not refresh {subject}; if it persists, run {sign_in}"
            ),
            TokenErrorKind::Lock(_) => {
                write!(
                    f,
                    "could not lock the credentials file to refresh {subject}"
                )
            }
            TokenErrorKind::Task(_) => {
                write!(f, "the refresh of {subject} stopped unexpectedly")
            }
        }
    }
}

impl std::error::Error for TokenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &*self.kind {
            TokenErrorKind::Refresh(e) => Some(e),
            TokenErrorKind::Lock(e) => Some(&**e),
            TokenErrorKind::Task(e) => Some(e),
            _ => None,
        }
    }
}

pub struct TokenSource {
    data_dir: PathBuf,
    slot: TokenSlot,
    refresher: Arc<dyn Refresher>,
    cached: Mutex<OAuthTokens>,
    /// Single flight: callers that find the token stale queue here, and the first one refreshes.
    refreshing: tokio::sync::Mutex<()>,
    /// Unix time before which a failed refresh is not retried while the token is still valid.
    retry_after: AtomicU64,
    backoff_secs: AtomicU64,
    /// Set by [`TokenSource::invalidate`], cleared once a refreshed pair is stored. While it is
    /// set every freshness check falls through to the refresh, so a token the server has just
    /// rejected is never served again from this process.
    forced: AtomicBool,
}

type Registry = Mutex<HashMap<(PathBuf, TokenSlot), Arc<TokenSource>>>;

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Drops the registered source for `account`, so a later [`TokenSource::shared`] under the
/// name starts from the tokens it is given and never serves the old account's cached access
/// token. Clients already holding the source keep it until they are rebuilt.
pub fn forget(data_dir: &Path, account: &str) {
    lock(registry(), "registry").remove(&(
        data_dir.to_path_buf(),
        TokenSlot::Account(account.to_string()),
    ));
}

/// Drops the registered Gmail source, as [`forget`] does for an account.
pub fn forget_email(data_dir: &Path) {
    lock(registry(), "registry").remove(&(data_dir.to_path_buf(), TokenSlot::Email));
}

impl TokenSource {
    pub fn new(
        data_dir: &Path,
        account: &str,
        tokens: OAuthTokens,
        refresher: Arc<dyn Refresher>,
    ) -> Arc<TokenSource> {
        TokenSource::new_for(
            data_dir,
            TokenSlot::Account(account.to_string()),
            tokens,
            refresher,
        )
    }

    /// The source of one slot, never registered process-wide.
    pub fn new_for(
        data_dir: &Path,
        slot: TokenSlot,
        tokens: OAuthTokens,
        refresher: Arc<dyn Refresher>,
    ) -> Arc<TokenSource> {
        Arc::new(TokenSource {
            data_dir: data_dir.to_path_buf(),
            slot,
            refresher,
            cached: Mutex::new(tokens),
            refreshing: tokio::sync::Mutex::new(()),
            retry_after: AtomicU64::new(0),
            backoff_secs: AtomicU64::new(RETRY_BACKOFF_SECS),
            forced: AtomicBool::new(false),
        })
    }

    /// The process-wide source for `account`, so clients rebuilt by a model switch and the
    /// guardian share one refresh. Tokens offered later replace the cached pair only when they
    /// are newer.
    pub fn shared(
        data_dir: &Path,
        account: &str,
        tokens: OAuthTokens,
        refresher: Arc<dyn Refresher>,
    ) -> Arc<TokenSource> {
        TokenSource::shared_for(
            data_dir,
            TokenSlot::Account(account.to_string()),
            tokens,
            refresher,
        )
    }

    /// [`TokenSource::shared`] for any slot: the Gmail entry of `credentials.toml` shares one
    /// refresh exactly as an account does.
    pub fn shared_for(
        data_dir: &Path,
        slot: TokenSlot,
        tokens: OAuthTokens,
        refresher: Arc<dyn Refresher>,
    ) -> Arc<TokenSource> {
        let mut sources = lock(registry(), "registry");
        let key = (data_dir.to_path_buf(), slot.clone());
        if let Some(existing) = sources.get(&key) {
            existing.offer(tokens);
            return existing.clone();
        }
        let source = TokenSource::new_for(data_dir, slot, tokens, refresher);
        sources.insert(key, source.clone());
        source
    }

    fn offer(&self, tokens: OAuthTokens) {
        let mut cached = lock(&self.cached, "token");
        if tokens.refresh != cached.refresh && tokens.expires_at >= cached.expires_at {
            *cached = tokens;
        }
    }

    /// Marks the cached pair stale, so the next [`TokenSource::token`] refreshes it whatever its
    /// `expires_at` says. A 401 means the server refused a token this process still believed was
    /// fresh; the flag is cleared only once a refreshed pair has been stored.
    pub fn invalidate(&self) {
        self.forced.store(true, Ordering::SeqCst);
    }

    fn forced(&self) -> bool {
        self.forced.load(Ordering::SeqCst)
    }

    /// Shortens the pause after a failed refresh.
    pub fn set_retry_backoff_secs(&self, secs: u64) {
        self.backoff_secs.store(secs, Ordering::Relaxed);
    }

    /// The cached token, when a recent refresh failure says not to try again yet and it has not
    /// expired.
    fn serve_during_backoff(&self) -> Option<String> {
        if self.forced() {
            return None;
        }
        let now = now_unix();
        if now >= self.retry_after.load(Ordering::Relaxed) {
            return None;
        }
        let cached = lock(&self.cached, "token");
        (cached.expires_at > now).then(|| cached.access.clone())
    }

    fn fresh(&self) -> Option<String> {
        if self.forced() {
            return None;
        }
        let cached = lock(&self.cached, "token");
        (cached.expires_at > now_unix() + REFRESH_MARGIN_SECS).then(|| cached.access.clone())
    }

    /// The token pair stored in `credentials.toml` for this slot.
    fn stored(&self, stored: &Credentials) -> Option<OAuthTokens> {
        match &self.slot {
            TokenSlot::Account(account) => match stored.account(account) {
                Some(StoredCredential::OAuth(tokens)) => Some(tokens),
                _ => None,
            },
            TokenSlot::Email => stored.email_oauth(),
        }
    }

    /// Writes a refreshed pair to this slot's entry, under the lock the caller holds.
    fn store(
        &self,
        tokens: &OAuthTokens,
        file_lock: &credentials::Lock,
    ) -> Result<(), crate::core::config::ConfigError> {
        match &self.slot {
            TokenSlot::Account(account) => {
                credentials::store_oauth_locked(&self.data_dir, account, tokens, file_lock)
            }
            TokenSlot::Email => {
                credentials::store_email_oauth_locked(&self.data_dir, tokens, file_lock)
            }
        }
    }

    /// An access token with more than the refresh margin left.
    pub async fn token(self: &Arc<Self>) -> Result<String, TokenError> {
        if let Some(token) = self.fresh() {
            return Ok(token);
        }
        if let Some(token) = self.serve_during_backoff() {
            return Ok(token);
        }
        // Detached because callers drop their request futures mid-flight (timeouts, interrupts):
        // a refresh abandoned after the server rotated the token would leave the dead one on disk.
        let source = self.clone();
        tokio::spawn(async move { source.refresh_serialized().await })
            .await
            .map_err(|e| TokenError::new(&self.slot, TokenErrorKind::Task(e)))?
    }

    async fn refresh_serialized(&self) -> Result<String, TokenError> {
        let _turn = self.refreshing.lock().await;
        if let Some(token) = self.fresh().or_else(|| self.serve_during_backoff()) {
            return Ok(token);
        }
        let slot = self.slot.clone();
        let data_dir = self.data_dir.clone();
        let file_lock = tokio::task::spawn_blocking(move || credentials::lock(&data_dir))
            .await
            .map_err(|e| TokenError::new(&slot, TokenErrorKind::Task(e)))?
            .map_err(|e| TokenError::new(&slot, TokenErrorKind::Lock(Box::new(e))))?;

        // Another process may have rotated the pair since this one read it, so the disk can be
        // newer; but after a failed save it is older than the pair held in memory, whose refresh
        // token is the only live one.
        let held = lock(&self.cached, "token").clone();
        let current = match Credentials::load(&self.data_dir) {
            Ok(stored) => match self.stored(&stored) {
                Some(disk) if disk.expires_at > held.expires_at => disk,
                Some(_) => held,
                None => return Err(TokenError::new(&self.slot, TokenErrorKind::NoSignIn)),
            },
            Err(_) => held,
        };
        // A forced refresh ignores the freshness window: the on-disk and in-memory copies are
        // both newer than the wall clock and would otherwise be served unchanged after a 401.
        if !self.forced() && current.expires_at > now_unix() + REFRESH_MARGIN_SECS {
            let access = current.access.clone();
            *lock(&self.cached, "token") = current;
            return Ok(access);
        }

        let refreshed = match self.refresher.refresh(&current).await {
            Ok(tokens) => tokens,
            Err(RefreshError::SignedOut) => {
                return Err(TokenError::new(&self.slot, TokenErrorKind::SignedOut));
            }
            // A transient failure inside the refresh margin is not worth failing a request the
            // still-valid token can serve.
            Err(RefreshError::Failed(_)) if !self.forced() && current.expires_at > now_unix() => {
                let retry = (now_unix() + self.backoff_secs.load(Ordering::Relaxed))
                    .min(current.expires_at);
                self.retry_after.store(retry, Ordering::Relaxed);
                let access = current.access.clone();
                *lock(&self.cached, "token") = current;
                return Ok(access);
            }
            Err(RefreshError::Failed(e)) => {
                return Err(TokenError::new(&self.slot, TokenErrorKind::Refresh(e)));
            }
        };
        // The server has already invalidated the old refresh token, so the new pair must survive
        // in memory even when it cannot reach disk.
        self.retry_after.store(0, Ordering::Relaxed);
        let access = refreshed.access.clone();
        let stored = self.store(&refreshed, &file_lock);
        *lock(&self.cached, "token") = refreshed;
        // Cleared only now: a failed refresh leaves the flag set, so the next call tries again.
        self.forced.store(false, Ordering::SeqCst);
        if let Err(e) = stored {
            let message = format!(
                "could not save the refreshed {}; it is kept in memory for this session only: {}",
                self.slot.refreshed(),
                crate::tools::error_chain::chain(&e)
            );
            Warn::process().emit(&message);
        }
        Ok(access)
    }
}
