//! Account operations behind the accounts screen: listing accounts with their sign-in state,
//! adding one to the user settings file, editing or renaming it, storing or removing a
//! credential, signing in, and removing an account. Nothing here prints; progress goes to a
//! caller-given sink.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::agents::registry::{AgentType, ModelSpec, TypeOrigin};
use crate::core::account_fields::{self, Group, Raw};
use crate::core::config::{
    Account, AccountKind, Column, Config, ConfigError, EnvLookup, OneOrMany, Slot, backend_of,
    check_account, check_composition, parse_settings,
};
use crate::core::credentials::{self, Credentials, StoredCredential};
use crate::core::model_roles::Roles;
use crate::core::models::{Credential, credential};
use crate::core::providers::{self, CredentialPolicy, ExternalLogin, SignInError, SignInProgress};
use crate::core::runtime_error::RuntimeError;
use crate::core::user_config;
use crate::tools::error_chain::chain;
use crate::tools::tls::LoadedNetwork;

pub use crate::core::models::Probe;
pub use crate::core::providers::{BaseUrlPolicy, SignInStep};

/// The facts a new account needs; everything else keeps its default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewAccount {
    pub name: String,
    pub kind: AccountKind,
    pub base_url: Option<String>,
}

/// What an account has to authenticate with, for the dialog's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignInState {
    /// A sign-in is stored; `detail` is the email it was made with.
    SignedIn {
        detail: Option<String>,
    },
    KeyStored,
    /// `api_key_env` is set and the variable is non-empty.
    KeyFromEnv {
        var: String,
    },
    /// `api_key_env` is set and the variable is unset or empty.
    EnvUnset {
        var: String,
    },
    /// A key or sign-in is required and nothing usable is stored.
    NotSignedIn,
    /// A key is optional and none is stored.
    NoKeyNeeded,
    /// An external program owns the login (`claude auth login`); Fontaine holds nothing.
    ExternalCli,
}

impl fmt::Display for SignInState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignInState::SignedIn { detail: Some(who) } => write!(f, "signed in ({who})"),
            SignInState::SignedIn { detail: None } => f.write_str("signed in"),
            SignInState::KeyStored => f.write_str("key stored"),
            SignInState::KeyFromEnv { var } => write!(f, "key from ${var}"),
            SignInState::EnvUnset { var } => write!(f, "${var} is not set"),
            SignInState::NotSignedIn => f.write_str("not signed in"),
            SignInState::NoKeyNeeded => f.write_str("no key needed"),
            SignInState::ExternalCli => f.write_str("login owned by the external CLI"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRow {
    pub name: String,
    pub kind: AccountKind,
    /// The account's `base_url`, else the kind's own endpoint, else "default".
    pub endpoint: String,
    pub state: SignInState,
}

/// Why an account change was refused or failed. Only the kinds the dialog tells apart are
/// variants; everything else is an I/O failure with its cause kept as the source.
#[derive(Debug)]
pub enum AccountsError {
    /// The live session or the user settings file uses the account, as `by` says ("the main
    /// model", "`[guardian] model`").
    InUse {
        by: &'static str,
    },
    /// A model setting in the user settings file, such as `[models.roles] coding`, names the
    /// account.
    InSettings {
        key: String,
    },
    /// The account is defined in another settings file than the user's own.
    NotInUserFile,
    /// A credential is already stored under the name a rename or an add wants.
    NameTaken,
    /// Model settings outside the user file, or user agent files, still name the account; each
    /// entry says where, so the user can edit it by hand.
    Dangling {
        keys: Vec<String>,
    },
    Invalid(String),
    /// The edit would leave the account's network settings unable to load at the next launch.
    Network {
        account: String,
        source: crate::tools::tls::NetworkError,
    },
    /// The account is gone from the settings, but its stored credential could not be removed.
    CredentialKept {
        account: String,
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    Io {
        context: String,
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl fmt::Display for AccountsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AccountsError::InUse { by } => write!(f, "the account is in use by {by}"),
            AccountsError::InSettings { key } => write!(f, "the account is in use by `{key}`"),
            AccountsError::NotInUserFile => {
                f.write_str("the account is defined in another settings file than your own")
            }
            AccountsError::NameTaken => {
                f.write_str("a credential is already stored under that name")
            }
            AccountsError::Dangling { keys } => write!(
                f,
                "still named by {}; edit {} by hand first",
                keys.join(", "),
                if keys.len() == 1 { "it" } else { "them" }
            ),
            AccountsError::Invalid(message) => f.write_str(message),
            AccountsError::Network { account, .. } => {
                write!(f, "the network settings of `{account}` would not load")
            }
            AccountsError::CredentialKept { account, .. } => write!(
                f,
                "`{account}` was removed, but its stored credential could not be"
            ),
            AccountsError::Io { context, .. } => f.write_str(context),
        }
    }
}

impl std::error::Error for AccountsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AccountsError::Io { source, .. } | AccountsError::CredentialKept { source, .. } => {
                Some(source.as_ref())
            }
            AccountsError::Network { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn io_error(
    context: impl Into<String>,
    source: impl std::error::Error + Send + Sync + 'static,
) -> AccountsError {
    AccountsError::Io {
        context: context.into(),
        source: Box::new(source),
    }
}

/// Every configured account with what it authenticates with, sorted by name. It asks
/// `credential` so the list says exactly what resolving the account would do.
pub fn rows(
    config: &Config,
    data_dir: &Path,
    env: EnvLookup<'_>,
) -> Result<Vec<AccountRow>, ConfigError> {
    let stored = Credentials::load(data_dir)?;
    Ok(config
        .accounts
        .iter()
        .map(|(name, account)| {
            let policy = account.kind.provider().credential();
            let state = match credential(name, account, env, &stored) {
                _ if policy == CredentialPolicy::ExternalCli => SignInState::ExternalCli,
                Credential::Found(StoredCredential::OAuth(tokens)) => SignInState::SignedIn {
                    detail: tokens.extra.get("email").cloned(),
                },
                Credential::Found(StoredCredential::ApiKey(_)) => match &account.api_key_env {
                    Some(var) => SignInState::KeyFromEnv { var: var.clone() },
                    None => SignInState::KeyStored,
                },
                Credential::Unresolved(_) => SignInState::EnvUnset {
                    var: account.api_key_env.clone().unwrap_or_default(),
                },
                Credential::NoSource if policy == CredentialPolicy::Optional => {
                    SignInState::NoKeyNeeded
                }
                Credential::NoSource => SignInState::NotSignedIn,
            };
            AccountRow {
                name: name.clone(),
                kind: account.kind,
                endpoint: account
                    .base_url
                    .as_deref()
                    .filter(|url| !url.is_empty())
                    .or_else(|| account.kind.provider().default_endpoint())
                    .unwrap_or("default")
                    .to_string(),
                state,
            }
        })
        .collect())
}

/// Whether `name` can be given to a new account. Stricter than what a hand-written file may
/// use, so a dialog-made name is always addressable as `/login <name>` and `<account>/<model>`.
pub fn check_name(name: &str, config: &Config) -> Result<(), RuntimeError> {
    check_name_in(name, &|taken| config.accounts.contains_key(taken))
}

/// [`check_name`] for a caller that knows the existing names but holds no [`Config`].
pub fn check_name_in(name: &str, exists: &dyn Fn(&str) -> bool) -> Result<(), RuntimeError> {
    if name.is_empty() {
        return Err(RuntimeError::new("a name is required"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(RuntimeError::new("use only letters, digits, `-` and `_`"));
    }
    if exists(name) {
        return Err(RuntimeError::new(format!(
            "an account named `{name}` already exists"
        )));
    }
    Ok(())
}

pub(crate) fn check_base_url(url: &str) -> Result<(), RuntimeError> {
    let parsed = url::Url::parse(url)
        .map_err(|e| RuntimeError::caused(format!("`{url}` is not a URL"), e))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(RuntimeError::new(format!(
            "`{url}` is not an http(s) URL with a host"
        )));
    }
    Ok(())
}

/// The account `new` describes, after the checks the settings loader would make on it.
pub fn build(new: &NewAccount, config: &Config) -> Result<Account, RuntimeError> {
    check_name(&new.name, config)?;
    let base_url = new
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty());
    if let Some(url) = base_url {
        check_base_url(url)?;
    }
    let account = Account::new(new.kind, base_url.map(str::to_string));
    check_account(&new.name, &account)
        .map_err(|(key, message)| RuntimeError::new(format!("{key}: {message}")))?;
    Ok(account)
}

/// Writes the new account to the user settings file `user_file` and returns it for the caller to
/// install in the live configuration. A credential already stored under the name is deleted
/// first, so one left behind by a removed account is never sent to the new account's endpoint.
pub fn add(
    user_file: &Path,
    data_dir: &Path,
    new: &NewAccount,
    config: &Config,
) -> Result<Account, AccountsError> {
    let account = build(new, config).map_err(|e| AccountsError::Invalid(chain(&e)))?;
    credentials::remove(data_dir, &new.name).map_err(|e| {
        io_error(
            format!("could not clear the stored credential for `{}`", new.name),
            e,
        )
    })?;
    user_config::add_account(user_file, &new.name, &account).map_err(|e| {
        io_error(
            format!("could not add `{}` to {}", new.name, user_file.display()),
            e,
        )
    })?;
    Ok(account)
}

/// Stores `key` as account `name`'s API key.
pub fn store_key(data_dir: &Path, name: &str, key: &str) -> Result<(), ConfigError> {
    credentials::store(data_dir, name, key)
}

/// Runs the account kind's interactive sign-in and returns its summary line.
pub async fn sign_in(
    name: &str,
    account: &Account,
    data_dir: &Path,
    network: &LoadedNetwork,
    progress: SignInProgress<'_>,
) -> Result<String, SignInError> {
    let Some(sign_in) = account.kind.provider().sign_in() else {
        return Err(SignInError(Box::new(std::io::Error::other(format!(
            "kind `{}` has no sign-in; store a key instead",
            account.kind.as_str()
        )))));
    };
    sign_in
        .sign_in(name, account, data_dir, network, progress)
        .await
}

/// Why the check of an external-login account failed.
#[derive(Debug)]
pub enum ExternalCheckError {
    /// The program says nobody is signed in; `login` is what signs in.
    NotSignedIn {
        account: String,
        login: Box<ExternalLogin>,
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    Failed(String),
}

impl std::fmt::Display for ExternalCheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExternalCheckError::NotSignedIn { source, .. } => {
                f.write_str(&crate::tools::error_chain::chain(&**source))
            }
            ExternalCheckError::Failed(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for ExternalCheckError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ExternalCheckError::NotSignedIn { source, .. } => Some(&**source),
            ExternalCheckError::Failed(_) => None,
        }
    }
}

/// What `/login` does for an account whose login an external program owns: checks that the program
/// is installed, signed in on a plan Fontaine accepts and offers models, and returns the summary.
/// It never starts a login of its own; a caller that owns the terminal runs the login the
/// [`ExternalCheckError::NotSignedIn`] failure carries and checks again.
pub async fn external_check(
    name: &str,
    account: &Account,
    data_dir: &Path,
    network: &LoadedNetwork,
    env: crate::core::models::SharedEnv,
) -> Result<String, ExternalCheckError> {
    crate::core::models::external_check(name, account, data_dir, network, env).await
}

/// What a log-out says for an account whose login an external program owns: Fontaine holds nothing
/// to remove and never touches the program's login.
pub fn external_log_out_summary(account: &str) -> String {
    format!(
        "`{account}` uses the external CLI's own login; Fontaine holds nothing to remove. Sign out with `claude auth logout` outside Fontaine"
    )
}

/// Removes the account's stored credential. The provider-side token is not revoked. `false` when
/// nothing was stored. An external-CLI account has none, and the CLI's own login is never touched.
pub fn log_out(data_dir: &Path, name: &str) -> Result<bool, ConfigError> {
    credentials::remove(data_dir, name)
}

/// Refuses a removal of an account another scope, such as a `--settings` overlay, also defines:
/// that definition would outlive the removal and win again on the next start.
pub fn check_defined_only_in_user_file(config: &Config, name: &str) -> Result<(), AccountsError> {
    if config.shadowed_accounts.contains(name) {
        return Err(AccountsError::NotInUserFile);
    }
    Ok(())
}

/// Refuses a removal that would leave a model role, from any settings layer, naming an account
/// that no longer exists.
pub fn check_roles_survive(config: &Config, name: &str) -> Result<(), AccountsError> {
    let mut without = config.clone();
    without.accounts.remove(name);
    if Roles::from_config(config).is_ok() && Roles::from_config(&without).is_err() {
        return Err(AccountsError::Invalid(
            "the account is in use by a model role in [models.roles]; remove the role entry first"
                .to_string(),
        ));
    }
    Ok(())
}

/// Deletes `[accounts.<name>]` from the user settings file and then the account's stored
/// credential, so no orphaned secret is left. It has no view of the live session: a host that
/// has one refuses a removal of an account in use before calling this. A model setting in the
/// user file that names the account also refuses it, so the file is never left dangling.
pub fn remove(user_file: &Path, data_dir: &Path, name: &str) -> Result<(), AccountsError> {
    let keys = user_config::model_keys_naming(user_file, name)
        .map_err(|e| io_error(format!("could not read {}", user_file.display()), e))?;
    if let Some(first) = keys.into_iter().next() {
        return Err(AccountsError::InSettings { key: first.display });
    }
    let removed = user_config::remove_account(user_file, name).map_err(|e| {
        io_error(
            format!("could not remove `{name}` from {}", user_file.display()),
            e,
        )
    })?;
    if !removed {
        return Err(AccountsError::NotInUserFile);
    }
    credentials::remove(data_dir, name).map_err(|e| AccountsError::CredentialKept {
        account: name.to_string(),
        source: Box::new(e),
    })?;
    Ok(())
}

/// Refuses an edit of an account the user file does not define on its own: another layer's
/// definition shadows it, or only `--settings` defines it. The file is read rather than
/// `Config.sources`, which is built once at load and misses accounts the session added.
pub fn check_editable(user_file: &Path, config: &Config, name: &str) -> Result<(), AccountsError> {
    check_defined_only_in_user_file(config, name)?;
    let defined = user_config::defines_account(user_file, name)
        .map_err(|e| io_error(format!("could not read {}", user_file.display()), e))?;
    if !defined {
        return Err(AccountsError::NotInUserFile);
    }
    Ok(())
}

/// `[accounts.<name>]` as the user file defines it now.
pub fn read_account(user_file: &Path, name: &str) -> Result<Account, AccountsError> {
    let text = match crate::core::file_lock::read_shared(user_file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(io_error(
                format!("could not read {}", user_file.display()),
                e,
            ));
        }
    };
    let settings = parse_settings(&text, user_file, Column::User)
        .map_err(|e| AccountsError::Invalid(chain(&e)))?;
    settings
        .accounts
        .and_then(|mut accounts| accounts.remove(name))
        .ok_or(AccountsError::NotInUserFile)
}

fn write_error(user_file: &Path, what: &str, e: std::io::Error) -> AccountsError {
    // A file that would not load is the user's key being refused, not an I/O failure.
    if e.kind() == std::io::ErrorKind::InvalidData {
        return AccountsError::Invalid(chain(&e));
    }
    io_error(
        format!("could not save {what} to {}", user_file.display()),
        e,
    )
}

fn check_key(config: &Config, name: &str, key: &str, setting: bool) -> Result<(), AccountsError> {
    let row = account_fields::find(key)
        .ok_or_else(|| AccountsError::Invalid(format!("`{key}` is not an account key")))?;
    let account = config
        .accounts
        .get(name)
        .ok_or(AccountsError::NotInUserFile)?;
    let provider = account.kind.provider();
    if setting && !(row.applies)(provider) {
        return Err(AccountsError::Invalid(format!(
            "`{key}` is not used by kind = \"{}\"",
            provider.name()
        )));
    }
    Ok(())
}

/// Refuses an edit that would leave `[guardian.composition]` unloadable at the next launch: the
/// composition checks run on `config` with `after` in place of the account, and a hosted screen
/// account must keep a key (`key_gone` says no stored key will remain).
fn check_composition_holds(
    user_file: &Path,
    config: &Config,
    name: &str,
    after: &Account,
    key_gone: bool,
) -> Result<(), AccountsError> {
    if config.guardian.composition.is_none() {
        return Ok(());
    }
    let mut checked = config.clone();
    checked.accounts.insert(name.to_string(), after.clone());
    let config_dir = user_file.parent().unwrap_or_else(|| Path::new("."));
    check_composition(&mut checked, user_file, config_dir)
        .map_err(|e| AccountsError::Invalid(chain(&e)))?;
    let Some(composition) = &checked.guardian.composition else {
        return Ok(());
    };
    if !key_gone
        || after.api_key_env.is_some()
        || backend_of(after.kind) != Some(crate::guardian::BackendKind::SystemOne)
    {
        return Ok(());
    }
    let spec = composition
        .spec(&checked.accounts)
        .map_err(|e| AccountsError::Invalid(e.to_string()))?;
    let models = spec
        .read_models()
        .map_err(|e| AccountsError::Invalid(e.detail()))?;
    let prefix = format!("{name}/");
    if models.iter().any(|model| model.starts_with(&prefix)) {
        return Err(AccountsError::Invalid(format!(
            "the guardian composition reads through `{name}`, which would be left without a key; \
             set `api_key_env` first or fix [guardian.composition]"
        )));
    }
    Ok(())
}

const NETWORK_KEYS: [&str; 6] = [
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "ca_bundle",
    "client_cert",
    "client_key",
];

fn set_network_key(account: &mut Account, key: &str, value: Option<&toml_edit::Value>) {
    let text = value.map(account_fields::value_text);
    match key {
        "https_proxy" => account.https_proxy = text,
        "http_proxy" => account.http_proxy = text,
        "no_proxy" => account.no_proxy = text,
        "ca_bundle" => account.ca_bundle = text.map(PathBuf::from),
        "client_cert" => account.client_cert = text.map(PathBuf::from),
        "client_key" => account.client_key = text.map(PathBuf::from),
        _ => {}
    }
}

/// Refuses an edit whose network settings, laid over `[network]`, the next launch could not load:
/// a certificate without its key, `no_proxy` without a proxy, a bad proxy URL, or a file that is
/// missing or not PEM.
fn check_network_holds(config: &Config, name: &str, after: &Account) -> Result<(), AccountsError> {
    let mut checked = config.clone();
    checked.accounts.insert(name.to_string(), after.clone());
    checked
        .loaded_network(Some(name))
        .map(|_| ())
        .map_err(|source| AccountsError::Network {
            account: name.to_string(),
            source,
        })
}

/// Sets (`Some((cert, key))`) or removes both `client_cert` and `client_key` of
/// `[accounts.<name>]` in one write, since the pair loads only together, and returns the account
/// as the file now defines it.
pub fn set_client_identity(
    user_file: &Path,
    name: &str,
    identity: Option<(String, String)>,
    config: &Config,
) -> Result<Account, AccountsError> {
    check_editable(user_file, config, name)?;
    check_key(config, name, "client_cert", identity.is_some())?;
    check_key(config, name, "client_key", identity.is_some())?;
    let (cert, key) = match identity {
        Some((cert, key)) => (
            Some(toml_edit::Value::from(cert)),
            Some(toml_edit::Value::from(key)),
        ),
        None => (None, None),
    };
    let mut after = read_account(user_file, name)?;
    set_network_key(&mut after, "client_cert", cert.as_ref());
    set_network_key(&mut after, "client_key", key.as_ref());
    check_network_holds(config, name, &after)?;
    user_config::set_values(
        user_file,
        vec![
            (vec!["accounts", name, "client_cert"], cert),
            (vec!["accounts", name, "client_key"], key),
        ],
    )
    .map_err(|e| write_error(user_file, "client_cert and client_key", e))?;
    read_account(user_file, name)
}

/// Sets or, for `None`, removes one key of `[accounts.<name>]` in the user file and returns the
/// account as the file now defines it, for the caller to install. Changing `base_url` first
/// drops the stored credential, after checking the change would load, so a key never reaches an
/// endpoint it was not stored for and a refused URL never costs the key.
pub fn set_field(
    user_file: &Path,
    data_dir: &Path,
    name: &str,
    key: &str,
    value: Option<toml_edit::Value>,
    config: &Config,
) -> Result<Account, AccountsError> {
    check_editable(user_file, config, name)?;
    check_key(config, name, key, value.is_some())?;
    let current = read_account(user_file, name)?;
    let mut value = value;
    if key == "base_url" {
        let wanted = value
            .as_ref()
            .map(account_fields::value_text)
            .map(|text| text.trim().to_string());
        let wanted = wanted.filter(|text| !text.is_empty());
        if wanted == current.base_url {
            return Ok(current);
        }
        let mut after = current.clone();
        after.base_url.clone_from(&wanted);
        if let Some(url) = &wanted {
            check_base_url(url).map_err(|e| AccountsError::Invalid(chain(&e)))?;
        }
        check_account(name, &after)
            .map_err(|(key, message)| AccountsError::Invalid(format!("{key}: {message}")))?;
        let had_credential = credentials::has_entry(data_dir, name)
            .map_err(|e| io_error("could not read the credentials file", e))?;
        check_composition_holds(user_file, config, name, &after, had_credential)?;
        value = wanted.map(toml_edit::Value::from);
        credentials::remove(data_dir, name).map_err(|e| {
            io_error(
                format!("could not remove the stored credential for `{name}`"),
                e,
            )
        })?;
    }
    if key == "api_key_env" && value.is_none() {
        let mut after = current.clone();
        after.api_key_env = None;
        let stored = credentials::has_entry(data_dir, name)
            .map_err(|e| io_error("could not read the credentials file", e))?;
        check_composition_holds(user_file, config, name, &after, !stored)?;
    }
    if NETWORK_KEYS.contains(&key) {
        let mut after = current.clone();
        set_network_key(&mut after, key, value.as_ref());
        check_network_holds(config, name, &after)?;
    }
    user_config::set_value(user_file, &["accounts", name, key], value)
        .map_err(|e| write_error(user_file, key, e))?;
    read_account(user_file, name)
}

/// Replaces the table `[accounts.<name>.<key>]` (`context_editing`, `model_facts`, `wires`) in
/// one write and returns the account as the file now defines it.
pub fn set_table(
    user_file: &Path,
    name: &str,
    key: &str,
    table: toml_edit::Table,
    config: &Config,
) -> Result<Account, AccountsError> {
    check_editable(user_file, config, name)?;
    check_key(config, name, key, true)?;
    user_config::set_table(user_file, &["accounts", name, key], table)
        .map_err(|e| write_error(user_file, key, e))?;
    read_account(user_file, name)
}

/// Sets the account's `models` list, or removes it for `None` so the provider's own listing
/// applies. An empty list loads but offers nothing, so it is refused.
pub fn set_models(
    user_file: &Path,
    name: &str,
    models: Option<Vec<String>>,
    config: &Config,
) -> Result<Account, AccountsError> {
    if models.as_ref().is_some_and(Vec::is_empty) {
        return Err(AccountsError::Invalid(
            "an empty list offers no model; choose \"every model\" to remove the list".to_string(),
        ));
    }
    check_editable(user_file, config, name)?;
    let value = models.map(|models| {
        let mut list = toml_edit::Array::new();
        for model in models {
            list.push(model);
        }
        toml_edit::Value::Array(list)
    });
    user_config::set_value(user_file, &["accounts", name, "models"], value)
        .map_err(|e| write_error(user_file, "models", e))?;
    read_account(user_file, name)
}

fn renamed_ref(text: &str, from: &str, to: &str) -> Option<String> {
    let reference = crate::core::models::ModelRef::parse(text)?;
    (reference.account == from).then(|| format!("{to}/{}", reference.model))
}

/// `reference` moved to `to` when it is on `from`.
pub fn rename_model_ref(
    reference: &crate::core::models::ModelRef,
    from: &str,
    to: &str,
) -> crate::core::models::ModelRef {
    let mut reference = reference.clone();
    if reference.account == from {
        reference.account = to.to_string();
    }
    reference
}

fn rename_entries(entries: &mut [String], from: &str, to: &str) -> bool {
    let mut changed = false;
    for entry in entries {
        if let Some(renamed) = renamed_ref(entry, from, to) {
            *entry = renamed;
            changed = true;
        }
    }
    changed
}

fn rename_one_or_many(value: &mut OneOrMany, from: &str, to: &str) -> bool {
    match value {
        OneOrMany::One(one) => rename_entries(std::slice::from_mut(one), from, to),
        OneOrMany::Many(many) => rename_entries(many, from, to),
    }
}

/// Renames an account inside a [`Config`]: the account, and every model reference to it in the
/// roles, `[model] model`, the guardian, its composition and the agent types. Pure; no I/O.
/// Returns whether a role (or `[model] model`, which is the `main` role) changed.
pub fn rename_in_config(config: &mut Config, from: &str, to: &str) -> bool {
    if let Some(account) = config.accounts.remove(from) {
        config.accounts.insert(to.to_string(), account);
    }
    if config.shadowed_accounts.remove(from) {
        config.shadowed_accounts.insert(to.to_string());
    }
    let prefix = format!("accounts.{from}");
    let moved: Vec<String> = config
        .sources
        .keys()
        .filter(|key| **key == prefix || key.starts_with(&format!("{prefix}.")))
        .cloned()
        .collect();
    for key in moved {
        if let Some(slots) = config.sources.remove(&key) {
            config
                .sources
                .insert(format!("accounts.{to}{}", &key[prefix.len()..]), slots);
        }
    }
    let mut roles_changed = false;
    for entries in config.roles.values_mut() {
        roles_changed |= rename_entries(entries, from, to);
    }
    if let Some(model) = &mut config.model {
        roles_changed |= rename_one_or_many(model, from, to);
    }
    if let Some(model) = &mut config.guardian.model
        && let Some(renamed) = renamed_ref(model, from, to)
    {
        *model = renamed;
    }
    if let Some(composition) = &mut config.guardian.composition {
        if let Some(model) = &mut composition.model
            && let Some(renamed) = renamed_ref(model, from, to)
        {
            *model = renamed;
        }
        for read in composition.reads.values_mut() {
            if let Some(model) = &mut read.model
                && let Some(renamed) = renamed_ref(model, from, to)
            {
                *model = renamed;
            }
        }
    }
    for agent in config.agents.types.values_mut() {
        if let Some(model) = &mut agent.model {
            rename_one_or_many(model, from, to);
        }
    }
    roles_changed
}

/// The model keys of the merged configuration that name `name`, spelled as
/// [`user_config::KeyPath::display`] spells the user file's.
fn config_keys_naming(config: &Config, name: &str) -> Vec<String> {
    let on = |text: &str| renamed_ref(text, name, "").is_some();
    let naming =
        |entries: &[String]| -> Vec<String> { entries.iter().filter(|e| on(e)).cloned().collect() };
    let mut keys: Vec<String> = Vec::new();
    let mut push = |key: String, entries: Vec<String>| {
        if !entries.is_empty() && !keys.contains(&key) {
            keys.push(key);
        }
    };
    if let Some(model) = &config.model {
        push("[model] model".to_string(), naming(model.entries()));
    }
    if let Some(model) = &config.guardian.model {
        push(
            "[guardian] model".to_string(),
            naming(std::slice::from_ref(model)),
        );
    }
    if let Some(composition) = &config.guardian.composition {
        if let Some(model) = &composition.model {
            push(
                "[guardian.composition] model".to_string(),
                naming(std::slice::from_ref(model)),
            );
        }
        for read in composition.reads.values() {
            if let Some(model) = &read.model {
                push(
                    "[guardian.composition.reads] model".to_string(),
                    naming(std::slice::from_ref(model)),
                );
            }
        }
    }
    for (role, entries) in &config.roles {
        push(format!("[models.roles] {role}"), naming(entries));
    }
    for (ty, agent) in &config.agents.types {
        if let Some(model) = &agent.model {
            push(
                format!("[agents.types.{ty}] model"),
                naming(model.entries()),
            );
        }
    }
    keys
}

/// Whether a layer other than the user file wins the model key `display` (spelled as
/// [`config_keys_naming`] spells it). Decided by provenance, not value: the session persists
/// `/model` and the roles dialog's guardian row to the user file without refreshing its merged
/// config, so a key the user file wins may hold a stale value, while a key another layer wins
/// cannot change.
pub(crate) fn won_outside_user_file(config: &Config, display: &str) -> bool {
    let wins = |path: &str| {
        config
            .sources
            .get(path)
            .and_then(|slots| slots.first())
            .is_some_and(|slot| *slot != Slot::User)
    };
    let reads = |prefix: &str| {
        config.sources.iter().any(|(path, slots)| {
            path.starts_with(prefix)
                && path.ends_with(".model")
                && slots.first().is_some_and(|slot| *slot != Slot::User)
        })
    };
    match display {
        "[model] model" => wins("model.model") || wins("models.roles.main"),
        "[guardian] model" => wins("guardian.model"),
        "[guardian.composition] model" => wins("guardian.composition.model"),
        "[guardian.composition.reads] model" => reads("guardian.composition.reads."),
        _ => {
            if let Some(role) = display.strip_prefix("[models.roles] ") {
                wins(&format!("models.roles.{role}"))
            } else if let Some(ty) = display
                .strip_prefix("[agents.types.")
                .and_then(|rest| rest.strip_suffix("] model"))
            {
                wins(&format!("agents.types.{ty}.model"))
            } else {
                false
            }
        }
    }
}

/// The user-file agent types of a session: their file and the `model` they name, for
/// [`rename`]. Types from other origins live in other files this never edits.
pub fn user_agent_models(types: &[AgentType]) -> Vec<(PathBuf, String)> {
    types
        .iter()
        .filter_map(|ty| match (&ty.origin, &ty.model) {
            (TypeOrigin::UserFile(path), Some(spec)) => {
                let text = match spec {
                    ModelSpec::Model(text) | ModelSpec::Named(text) => text.clone(),
                    ModelSpec::List(list) => list.join(","),
                    ModelSpec::Main | ModelSpec::GuardianDefault => return None,
                };
                Some((path.clone(), text))
            }
            _ => None,
        })
        .collect()
}

/// What a rename did.
#[derive(Debug)]
pub struct Renamed {
    /// The account as the user file now defines it, under its new name.
    pub account: Account,
    /// The settings keys whose `from/<model>` references were rewritten.
    pub rewritten: Vec<String>,
    /// The old name had a stored credential, now copied under the new name.
    pub credential_moved: bool,
    /// The old name's stored credential could not be removed. The settings are renamed and the
    /// old name is no longer an account, so this is safe; the host words the warning.
    pub old_entry_kept: Option<ConfigError>,
}

/// Renames account `from` to `to`: its settings table, every model reference to it in the user
/// file, and its stored credential. `user_agents` are the user-file agent types and the `model`
/// each names; one on `from` refuses the rename, as does a model key outside the user file.
pub fn rename(
    user_file: &Path,
    data_dir: &Path,
    from: &str,
    to: &str,
    config: &Config,
    user_agents: &[(PathBuf, String)],
) -> Result<Renamed, AccountsError> {
    rename_with(
        user_file,
        data_dir,
        from,
        to,
        config,
        user_agents,
        &credentials::remove,
    )
}

fn rename_with(
    user_file: &Path,
    data_dir: &Path,
    from: &str,
    to: &str,
    config: &Config,
    user_agents: &[(PathBuf, String)],
    remove_old: &dyn Fn(&Path, &str) -> Result<bool, ConfigError>,
) -> Result<Renamed, AccountsError> {
    check_name(to, config).map_err(|e| AccountsError::Invalid(chain(&e)))?;
    check_editable(user_file, config, from)?;
    // The user file's own keys are rewritten below; only a key another layer wins would dangle.
    let mut dangling: Vec<String> = config_keys_naming(config, from)
        .into_iter()
        .filter(|key| won_outside_user_file(config, key))
        .collect();
    for (file, model) in user_agents {
        if model
            .split(',')
            .any(|entry| renamed_ref(entry.trim(), from, to).is_some())
        {
            dangling.push(format!("model in {}", file.display()));
        }
    }
    if !dangling.is_empty() {
        return Err(AccountsError::Dangling { keys: dangling });
    }
    let copied = {
        let lock = credentials::lock(data_dir)
            .map_err(|e| io_error("could not lock the credentials file", e))?;
        if credentials::has_entry(data_dir, to)
            .map_err(|e| io_error("could not read the credentials file", e))?
        {
            return Err(AccountsError::NameTaken);
        }
        credentials::copy_entry_locked(data_dir, from, to, &lock).map_err(|e| {
            io_error(
                format!("could not copy the stored credential of `{from}`"),
                e,
            )
        })?
    };
    let rewritten = match user_config::rename_account(user_file, from, to) {
        Ok(rewritten) => rewritten,
        Err(e) => {
            if copied {
                // Best effort: a copy left behind would refuse the retry as `NameTaken`.
                let _ = credentials::remove(data_dir, to);
            }
            return Err(write_error(user_file, &format!("the rename to `{to}`"), e));
        }
    };
    let old_entry_kept = remove_old(data_dir, from).err();
    let account = read_account(user_file, to)?;
    Ok(Renamed {
        account,
        rewritten,
        credential_moved: copied,
        old_entry_kept,
    })
}

/// Where an account's definition comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefinedIn {
    UserFile,
    /// Shadowed by another layer, or defined only in `--settings`; the screen never writes it.
    Settings,
}

/// One row of the detail pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldView {
    pub key: &'static str,
    pub group: Group,
    /// The value in force, or the kind's default marked as one.
    pub effective: String,
    /// Whether the account sets the key itself.
    pub set: bool,
    /// What an editor starts from.
    pub raw: Raw,
}

/// Everything the detail pane shows about one account, built by the host so the screen does no
/// I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountDetail {
    pub name: String,
    pub kind: AccountKind,
    pub defined_in: DefinedIn,
    pub state: SignInState,
    pub endpoint: String,
    pub fields: Vec<FieldView>,
    /// The settings and live uses that name the account, as `[model] model`.
    pub used_by: Vec<String>,
}

/// The detail of account `name`: the keys its kind accepts with their effective values, which
/// settings use it, and its sign-in state. `live_uses` are the session's own uses (the main
/// model, the guardian) the settings files do not show.
pub fn detail(
    config: &Config,
    user_file: &Path,
    data_dir: &Path,
    env: EnvLookup<'_>,
    name: &str,
    live_uses: &[String],
) -> Result<AccountDetail, AccountsError> {
    let account = config
        .accounts
        .get(name)
        .ok_or(AccountsError::NotInUserFile)?;
    let row = rows(config, data_dir, env)
        .map_err(|e| io_error("could not read the credentials file", e))?
        .into_iter()
        .find(|row| row.name == name)
        .ok_or(AccountsError::NotInUserFile)?;
    let defined_in = match check_editable(user_file, config, name) {
        Ok(()) => DefinedIn::UserFile,
        Err(AccountsError::NotInUserFile) => DefinedIn::Settings,
        Err(e) => return Err(e),
    };
    let provider = account.kind.provider();
    let fields = account_fields::FIELDS
        .iter()
        .filter(|field| (field.applies)(provider))
        .map(|field| {
            let raw = account_fields::raw(account, field.key);
            FieldView {
                key: field.key,
                group: field.group,
                effective: (field.effective)(account, account.kind),
                set: raw != Raw::Unset,
                raw,
            }
        })
        .collect();
    let mut used_by: Vec<String> = live_uses.to_vec();
    for key in config_keys_naming(config, name) {
        if !used_by.contains(&key) {
            used_by.push(key);
        }
    }
    Ok(AccountDetail {
        name: name.to_string(),
        kind: account.kind,
        defined_in,
        state: row.state,
        endpoint: row.endpoint,
        fields,
        used_by,
    })
}

/// The kinds the dialog offers, in registry order.
pub fn kinds() -> Vec<AccountKind> {
    providers::names().map(AccountKind::named).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_removal_of_the_old_entry_still_returns_the_rename() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(
            &file,
            "[accounts.work]\nkind = \"openai-compatible\"\nbase_url = \"http://h\"\n",
        )
        .unwrap();
        let data = dir.path().join("data");
        credentials::store(&data, "work", "sk").unwrap();
        let config = crate::core::config::load(&crate::core::config::LoadParams {
            launch_dir: dir.path(),
            config_dir: dir.path(),
            data_dir: &data,
            settings_file: None,
            cli_rules: Default::default(),
            env: &|_| None,
            email_credentials: true,
        })
        .unwrap();
        let failing = |_: &Path, _: &str| -> Result<bool, ConfigError> {
            Err(ConfigError::usage("disk full"))
        };
        let renamed = rename_with(&file, &data, "work", "home", &config, &[], &failing).unwrap();
        assert!(renamed.old_entry_kept.is_some());
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("[accounts.home]")
        );
        let stored = Credentials::load(&data).unwrap();
        assert!(stored.account("home").is_some(), "the copy survives");
    }
}
