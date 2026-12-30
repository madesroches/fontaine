//! Config accounts to rig provider clients, and `<account>/<model>` references to model
//! handles. One rig client per account, so two accounts of one kind keep separate
//! credentials and endpoints.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use rig_core::DynModel;
use rig_core::catalog::Pricing;
use rig_core::completion::{CheckError, CompletionRequest, GenerationOptions, UnsupportedOption};
use rig_core::error::ProviderError;
use rig_core::operation::Completion;

use crate::core::accounts::ExternalCheckError;
use crate::core::config::{Account, AccountKind, Config, ConfigError, EnvLookup};
use crate::core::credentials::{Credentials, StoredCredential};
use crate::core::effort::Effort;
use crate::core::gate::SessionState;
use crate::core::model_roles::{ModelChain, RoleChains, Roles};
use crate::core::providers::{
    AccountClient, Billing, ConnectContext, ConnectError, CredentialPolicy, PromptCaching,
    RefusedModel, ServedModel,
};
use crate::core::quota::QuotaSource;
use crate::core::turn::{Moved, Unusable};
use crate::guardian::models::{ModelEntry, ModelsFile};
use crate::guardian::{OutputProbe, WireIds};
use crate::tools::tls::LoadedNetwork;

pub type Client = Arc<dyn AccountClient>;

pub use crate::cost::CostBasis;

/// What a client is built from besides the account: the stored credentials, where the data
/// directory is and the session the requests belong to.
struct Sources<'a> {
    stored: Credentials,
    data_dir: &'a Path,
    session_id: Option<&'a str>,
}

impl<'a> Sources<'a> {
    fn load(data_dir: &'a Path, session_id: Option<&'a str>) -> Result<Self, ConfigError> {
        Ok(Sources {
            stored: Credentials::load(data_dir)?,
            data_dir,
            session_id,
        })
    }
}

/// Why a model could not be resolved. The exit code tells the kinds apart: a config or setup
/// problem is the user's to fix or to pick another model for, a provider failure is the run's.
#[derive(Debug)]
pub enum ModelError {
    /// The config is wrong: a bad reference, an unknown account, an account whose network
    /// settings will not load.
    Config(ConfigError),
    /// The entry cannot serve until the user sets something up: no usable credential, an
    /// `api_key_env` that is unset or empty, an unsigned `SignIn` account, or a client the
    /// account's provider would not connect.
    Setup { message: String },
    /// A listing was refused, failed or timed out. `source` is the provider's own error, kept
    /// for a caller that dispatches on its kind; `message` is the text a person reads.
    Unavailable {
        message: String,
        source: Option<Box<ProviderError>>,
    },
    /// The account answered and does not offer (or refuses) this model.
    NotOffered { message: String },
}

impl ModelError {
    pub fn exit_code(&self) -> u8 {
        match self {
            ModelError::Config(e) => e.exit_code(),
            ModelError::Setup { .. } | ModelError::NotOffered { .. } => 2,
            ModelError::Unavailable { .. } => 1,
        }
    }

    /// The `claude-subscription` kind behind an [`ModelError::Unavailable`], when the failure is
    /// the adapter's own.
    fn claude_kind(&self) -> Option<crate::core::providers::claude_subscription::ErrorKind> {
        match self {
            ModelError::Unavailable {
                source: Some(source),
                ..
            } => crate::core::providers::claude_subscription::claude_error(source).map(|c| c.kind),
            _ => None,
        }
    }

    /// Whether the entry cannot serve, which a model list answers by moving to its next entry.
    /// A broken config is never skipped, and neither is a `claude-subscription` failure of a kind
    /// no other model would answer: a malformed protocol or a setup probe that never answered.
    pub fn unusable(&self) -> bool {
        use crate::core::providers::claude_subscription::ErrorKind;
        !matches!(self, ModelError::Config(_))
            && !matches!(
                self.claude_kind(),
                Some(ErrorKind::Protocol | ErrorKind::SetupTimeout)
            )
    }

    /// The class a move off an entry this failure made carries; `None` for a broken config, which
    /// a walk never skips. A failure [`unusable`](Self::unusable) refuses to move off still names
    /// its kind.
    pub fn class(&self) -> Option<&'static str> {
        use crate::core::providers::claude_subscription::ErrorKind;
        match self {
            ModelError::Config(_) => None,
            ModelError::Setup { .. } => Some("setup"),
            ModelError::NotOffered { .. } => Some("not_offered"),
            ModelError::Unavailable { source, .. } => match self.claude_kind() {
                Some(ErrorKind::Auth) => Some("auth"),
                Some(ErrorKind::NotSignedIn) => Some("not_signed_in"),
                Some(ErrorKind::Plan) => Some("plan"),
                Some(ErrorKind::Cli) => Some("cli"),
                Some(ErrorKind::Version) => Some("version"),
                Some(ErrorKind::Environment) => Some("environment"),
                Some(ErrorKind::Catalog) => Some("catalog"),
                Some(ErrorKind::Protocol) => Some("protocol"),
                Some(ErrorKind::SetupTimeout) => Some("setup_timeout"),
                _ => Some(match source.as_deref() {
                    Some(source) if is_unauthorized(source) => "unauthorized",
                    _ => "listing_failed",
                }),
            },
        }
    }
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModelError::Config(e) => e.fmt(f),
            ModelError::Setup { message }
            | ModelError::Unavailable { message, .. }
            | ModelError::NotOffered { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for ModelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ModelError::Unavailable { source, .. } => source
                .as_deref()
                .map(|e| std::error::Error::source(e).unwrap_or(e)),
            _ => None,
        }
    }
}

impl ModelError {
    /// Whether the failure is an external-login account whose CLI has nobody signed in.
    pub fn is_not_signed_in(&self) -> bool {
        match self {
            ModelError::Unavailable {
                source: Some(source),
                ..
            } => {
                crate::core::providers::claude_subscription::claude_error(source).is_some_and(|c| {
                    c.kind == crate::core::providers::claude_subscription::ErrorKind::NotSignedIn
                })
            }
            _ => false,
        }
    }
}

impl From<ConfigError> for ModelError {
    fn from(e: ConfigError) -> Self {
        ModelError::Config(e)
    }
}

fn config_error(message: impl Into<String>) -> ModelError {
    ModelError::Config(ConfigError::model(message))
}

/// `<account>/<model>`, split at the first `/` so a model id may contain its own (`openrouter`
/// style ids) and `:`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRef {
    pub account: String,
    pub model: String,
}

impl ModelRef {
    pub fn parse(text: &str) -> Option<ModelRef> {
        let (account, model) = text.split_once('/')?;
        if account.is_empty() || model.is_empty() {
            return None;
        }
        Some(ModelRef {
            account: account.to_string(),
            model: model.to_string(),
        })
    }
}

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.account, self.model)
    }
}

/// A model ready to complete against, with where it came from.
#[derive(Clone, Debug)]
pub struct ModelHandle {
    pub reference: ModelRef,
    pub kind: AccountKind,
    pub completion: DynModel<Completion>,
    /// Request parameters that turn the model's thinking off, for the calls that force a tool
    /// call (the guardian and the scanner).
    pub thinking_off: Option<serde_json::Value>,
    /// How to learn whether the model takes a forced tool call for the guardian's typed answer;
    /// `None` when it always does.
    pub output_probe: Option<Arc<dyn OutputProbe>>,
    /// Where the account's own subscription quota is read, when it opted in.
    pub quota: Option<Arc<dyn QuotaSource>>,
    /// Whether the model's requests carry prompt-cache markers.
    pub prompt_caching: bool,
    /// The same model's completions with conversation-wide and static-prefix-only caching, when
    /// it was built from a client.
    scopes: Option<Scopes>,
    /// The client the handle was built from, so a completion can be rebuilt for another caller.
    client: Option<ClientRef>,
    /// A warning to show once when the handle's model is resolved: its facts are not the
    /// catalog's own.
    pub facts_notice: Option<String>,
}

/// The client a handle was built from; only its presence shows in debug output.
#[derive(Clone)]
struct ClientRef(Client);

impl fmt::Debug for ClientRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Client")
    }
}

#[derive(Clone, Debug)]
struct Scopes {
    conversation: DynModel<Completion>,
    guardian: DynModel<Completion>,
}

impl ModelHandle {
    pub fn new(reference: ModelRef, kind: AccountKind, completion: DynModel<Completion>) -> Self {
        ModelHandle {
            reference,
            kind,
            completion,
            thinking_off: None,
            output_probe: None,
            quota: None,
            prompt_caching: false,
            scopes: None,
            client: None,
            facts_notice: None,
        }
    }

    /// A handle on `reference`, completing through `client`.
    pub fn from_client(reference: ModelRef, kind: AccountKind, client: &Client) -> Self {
        let mut handle = Self::guardian_from_client(reference, kind, client);
        handle.completion = handle.conversation_completion();
        handle
    }

    fn conversation_completion(&self) -> DynModel<Completion> {
        self.scopes
            .as_ref()
            .map_or_else(|| self.completion.clone(), |s| s.conversation.clone())
    }

    /// This model with only the static prefix cacheable, for a guardian that falls back to the
    /// main model.
    pub fn guardian_scoped(&self) -> Self {
        let mut handle = self.clone();
        if let Some(scopes) = &self.scopes {
            handle.completion = scopes.guardian.clone();
        }
        handle
    }

    /// This model with its whole request cacheable, for a subagent that runs on it.
    pub fn conversation_scoped(&self) -> Self {
        let mut handle = self.clone();
        handle.completion = self.conversation_completion();
        handle
    }

    /// This model for the agent `namespace`, with its conversation completion and both cached
    /// scopes rebuilt through the client it came from. A kind that derives nothing from the
    /// namespace gives the same completions back.
    pub fn for_agent(&self, namespace: &str) -> Self {
        let (Some(client), Some(_)) = (&self.client, &self.scopes) else {
            return self.clone();
        };
        let model = &self.reference.model;
        let conversation = client.0.completion_for_agent(model, namespace);
        let mut handle = self.clone();
        handle.completion = conversation.clone();
        handle.scopes = Some(Scopes {
            conversation,
            guardian: client.0.guardian_completion_for_agent(model, namespace),
        });
        handle
    }

    /// Whether this model's account loads deferred tools itself and the model takes it. A handle
    /// built without a client never does.
    pub fn native_deferral(&self) -> bool {
        self.client.is_some()
            && self.kind.provider().native_deferral()
            && crate::core::providers::anthropic::model_defers_natively(&self.reference.model)
    }

    /// This model's conversation completion with the account's own deferred tool loading, for
    /// the main agent or a subagent that runs on it. Unchanged for a model that has none; the
    /// guardian's scope is never touched.
    pub fn deferring(&self, deferral: &crate::tools::mcp::Deferral) -> Self {
        let (Some(client), Some(scopes)) = (&self.client, &self.scopes) else {
            return self.clone();
        };
        if !self.native_deferral() {
            return self.clone();
        }
        let conversation = client
            .0
            .deferring_completion(&self.reference.model, deferral, true);
        let mut handle = self.clone();
        handle.completion = conversation.clone();
        handle.scopes = Some(Scopes {
            conversation,
            guardian: scopes.guardian.clone(),
        });
        handle
    }

    /// A handle for the guardian: the same model, with only the static prefix cacheable.
    pub fn guardian_from_client(reference: ModelRef, kind: AccountKind, client: &Client) -> Self {
        let guardian = client.guardian_completion(&reference.model);
        let thinking_off = client.thinking_off(&reference.model);
        let output_probe = client.output_probe(&reference.model);
        let quota = client.quota_source();
        let conversation = client.completion(&reference.model);
        let facts_notice = client.facts_notice(&reference.model);
        ModelHandle {
            reference,
            kind,
            completion: guardian.clone(),
            thinking_off,
            output_probe,
            quota,
            prompt_caching: false,
            scopes: Some(Scopes {
                conversation,
                guardian,
            }),
            client: Some(ClientRef(client.clone())),
            facts_notice,
        }
    }

    /// The provider options the main agent and subagents attach on this model's account.
    pub fn provider_options(&self) -> Option<rig_core::completion::ProviderOptions> {
        self.client.as_ref()?.0.provider_options()
    }

    /// The provider's `/models` entry for this handle's model; `None` when the handle holds no
    /// client or the endpoint does not say; `Err` is why the lookup failed.
    pub fn served_model(
        &self,
    ) -> futures::future::BoxFuture<'_, Result<Option<ServedModel>, ConnectError>> {
        match &self.client {
            Some(client) => {
                let account = self.reference.account.clone();
                let served = client.0.served_model(&self.reference.model);
                Box::pin(async move { served.await.map_err(|e| ConnectError::new(account, e)) })
            }
            None => Box::pin(std::future::ready(Ok(None))),
        }
    }

    /// The wire's model id and provider name, as `api_request` records them.
    pub fn wire_ids(&self) -> WireIds {
        WireIds {
            provider: self.completion.name().to_string(),
            model: self.completion.id().unwrap_or("unknown").to_string(),
        }
    }

    /// How the cost a call reports is treated: counted at the catalog's price, counted as an
    /// estimate, or dropped. An `Estimated` kind prices only a model the catalog lists; one it
    /// does not stays `Unpriced`, since no cost reaches us for it.
    pub fn cost_basis(&self) -> CostBasis {
        match self.kind.provider().billing() {
            Billing::Catalog => CostBasis::Billed,
            Billing::Unpriced => CostBasis::Unpriced,
            Billing::Estimated if self.listed_price().is_some() => CostBasis::Estimated,
            Billing::Estimated => CostBasis::Unpriced,
        }
    }

    /// The catalog price of this model as the handle's wire knows it.
    fn listed_price(&self) -> Option<Pricing> {
        self.completion.spec().and_then(|spec| spec.pricing)
    }

    /// Whether the cost a call reports is counted at all; `cost_basis` says how.
    pub fn catalog_billed(&self) -> bool {
        self.cost_basis().counted()
    }

    /// The generation options one turn on this model sends for `effort`. `None` sends nothing,
    /// so the model thinks at its own default. A level the model's catalog entry or its wire
    /// refuses (a gateway rig has no option mapping for refuses every level) is left out and
    /// returned as the refusal, because effort is a hint and a session must not fail on it; the
    /// caller tells the user.
    pub fn generation_options(
        &self,
        effort: Option<Effort>,
    ) -> (Option<GenerationOptions>, Option<UnsupportedOption>) {
        let Some(effort) = effort else {
            return (None, None);
        };
        let options = GenerationOptions::new().reasoning(effort.to_reasoning());
        if let Some(Err(refused)) = self.completion.spec().map(|spec| spec.validate(&options)) {
            return (None, Some(refused));
        }
        // Only the options are under test, so any other way the probe fails to build is not
        // this level's refusal.
        let probe = CompletionRequest::new("probe").options(options.clone());
        if let Err(CheckError::Unsupported(refused)) = self.completion.check(&probe)
            && let Some(first) = refused.into_iter().next()
        {
            return (None, Some(first));
        }
        (Some(options), None)
    }

    /// The output cap one turn on this model sends: the user's cap clamped to the model's known
    /// limit, else that limit, else `FALLBACK_MAX_OUTPUT_TOKENS`. `None` (send nothing) with no
    /// known limit and no user cap on `ollama` (the daemon's own default is unbounded) and on the
    /// `claude-subscription` kind (the CLI fills it in itself). On `anthropic` the wire fills a
    /// default only for an id it has facts or a prefix default for; any other id fails the turn
    /// with "`max_tokens` must be set for Anthropic".
    pub fn turn_max_tokens(&self, cap: Option<u32>) -> Option<u64> {
        let limit = self
            .completion
            .spec()
            .and_then(|spec| spec.max_output_tokens);
        match (cap, limit) {
            (Some(cap), Some(limit)) => Some(u64::from(cap.min(limit))),
            (Some(cap), None) => Some(u64::from(cap)),
            (None, Some(limit)) => Some(u64::from(limit)),
            (None, None) => match self.kind.as_str() {
                "ollama" | "anthropic" | "claude-subscription" => None,
                _ => Some(FALLBACK_MAX_OUTPUT_TOKENS),
            },
        }
    }

    /// `generation_options`, telling the human once through `state` when the level is refused.
    pub fn generation_options_warned(
        &self,
        state: &SessionState,
        effort: Option<Effort>,
    ) -> Option<GenerationOptions> {
        let (options, refused) = self.generation_options(effort);
        if let (Some(effort), Some(refused)) = (effort, refused) {
            state.warn_effort_refused(&self.reference.to_string(), effort, &refused);
        }
        options
    }

    /// The levels this model takes. A wire with no option mapping takes none.
    pub fn supported_efforts(&self) -> Vec<Effort> {
        Effort::ALL
            .into_iter()
            .filter(|level| self.generation_options(Some(*level)).1.is_none())
            .collect()
    }

    /// Whether rig's catalog knows a price for this model; a spend cap needs one.
    pub fn priced(&self) -> bool {
        self.listed_price().is_some() && self.catalog_billed()
    }
}

/// The guardian's model. A missing or invalid credential on its account never stops startup:
/// the guardian is then unavailable and every adjudication that needs it fails closed.
#[derive(Clone, Debug)]
pub enum GuardianModel {
    Ready(ModelHandle),
    Unavailable {
        reference: ModelRef,
        reason: String,
        /// The account's external login has nobody signed in: `reason` then names the account
        /// and nothing of how to sign in, which only the surface knows.
        not_signed_in: bool,
    },
}

impl GuardianModel {
    /// How a call on this model's cost is treated; `Billed` when there is no model to ask.
    pub fn cost_basis(&self) -> CostBasis {
        match self {
            GuardianModel::Ready(handle) => handle.cost_basis(),
            GuardianModel::Unavailable { .. } => CostBasis::Billed,
        }
    }

    pub fn reference(&self) -> &ModelRef {
        match self {
            GuardianModel::Ready(handle) => &handle.reference,
            GuardianModel::Unavailable { reference, .. } => reference,
        }
    }
}

/// How the guardian's model was chosen. Only an explicit choice is ever pinned; the other two
/// follow the configured accounts and the main model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardianChoice {
    /// `[guardian] model` named it, in the settings file or the roles dialog. It is never
    /// substituted.
    Pinned,
    /// The highest-ranked benchmark-validated model an account offers.
    Default,
    /// Nothing validated is available, so the main model judges.
    MainFallback,
}

#[derive(Debug)]
pub struct Models {
    pub main: ModelHandle,
    /// The preference list the session's main model is served from; `main` is its active
    /// entry. Shared with the children that run on `$main`.
    pub main_chain: Arc<ModelChain>,
    /// What the main model's account listed when it was resolved.
    pub main_listing: Listing,
    pub guardian: Option<GuardianModel>,
    pub guardian_choice: GuardianChoice,
    /// Things the user should be told once at startup.
    pub notices: Vec<crate::core::notice::Notice>,
}

pub struct ResolveParams<'a> {
    pub config: &'a Config,
    pub data_dir: &'a Path,
    pub env: SharedEnv,
    /// `--model`, a reference or a role name, which wins over `[model] model` and
    /// `[models.roles] main`.
    pub model_override: Option<&'a str>,
    /// Sent to gateways that ask which session a request belongs to.
    pub session_id: Option<String>,
}

/// Where an account's credential comes from, and what it resolved to.
pub(crate) enum Credential {
    Found(StoredCredential),
    /// Nothing is configured to supply one.
    NoSource,
    /// A source is configured but yields nothing.
    Unresolved(String),
}

pub(crate) fn credential(
    name: &str,
    account: &Account,
    env: EnvLookup<'_>,
    stored: &Credentials,
) -> Credential {
    // The external program owns the login: nothing stored or named here may stand in for it.
    if account.kind.provider().credential() == CredentialPolicy::ExternalCli {
        return Credential::NoSource;
    }
    match &account.api_key_env {
        Some(var) => match env(var).and_then(|v| v.into_string().ok()) {
            Some(value) if !value.is_empty() => Credential::Found(StoredCredential::ApiKey(value)),
            _ => Credential::Unresolved(format!(
                "environment variable {var}, named by `api_key_env`, is unset or empty"
            )),
        },
        None => match stored.account(name) {
            // A sign-in left by a changed `kind` is no key for a provider that takes keys.
            Some(StoredCredential::OAuth(_))
                if account.kind.provider().credential() != CredentialPolicy::SignIn =>
            {
                Credential::NoSource
            }
            // A key left by a changed `kind` is no sign-in for a provider that needs one.
            Some(StoredCredential::ApiKey(_))
                if account.kind.provider().credential() == CredentialPolicy::SignIn =>
            {
                Credential::NoSource
            }
            Some(found) => Credential::Found(found),
            None => Credential::NoSource,
        },
    }
}

/// Whether the kind cannot be used without a credential.
fn needs_credential(kind: AccountKind) -> bool {
    matches!(
        kind.provider().credential(),
        CredentialPolicy::Required | CredentialPolicy::SignIn
    )
}

fn missing_credential_hint(name: &str) -> String {
    format!("set `api_key_env` in [accounts.{name}] or run `/login {name}` in `fontaine`")
}

/// A client for `name`, or the reason none can be built: the credential is missing or a
/// configured source yields nothing.
fn client_for(
    name: &str,
    account: &Account,
    env: &SharedEnv,
    src: &Sources<'_>,
    network: &LoadedNetwork,
) -> Result<Client, String> {
    let provider = account.kind.provider();
    let credential = match credential(name, account, &**env, &src.stored) {
        Credential::Found(found) => Some(found),
        Credential::NoSource => match provider.credential() {
            CredentialPolicy::Optional | CredentialPolicy::ExternalCli => None,
            CredentialPolicy::Required => {
                return Err(format!(
                    "account `{name}` has no credential; {}",
                    missing_credential_hint(name)
                ));
            }
            CredentialPolicy::SignIn => {
                return Err(format!(
                    "account `{name}` is not signed in; run `/login {name}` in `fontaine`"
                ));
            }
        },
        Credential::Unresolved(why) => return Err(format!("account `{name}`: {why}")),
    };
    provider
        .connect(ConnectContext {
            account_name: name,
            account,
            credential,
            data_dir: src.data_dir,
            session_id: src.session_id,
            network,
            env: env.clone(),
            warn: crate::core::providers::warn::Warn::process(),
        })
        .map_err(|e| crate::tools::error_chain::chain(&e))
}

/// The loaded network settings for one account, or why they cannot be loaded.
pub fn account_network(config: &Config, account: &str) -> Result<LoadedNetwork, String> {
    config.loaded_network(Some(account)).map_err(|e| {
        format!(
            "account `{account}`: {}",
            crate::tools::error_chain::chain(&e)
        )
    })
}

/// A transport error's own message rarely says why the request failed; the reason (refused,
/// reset, timed out) is further down the source chain. rig's `ProviderError::source` drops the
/// transport error, so the walk starts from it directly. Causes whose text is already shown are
/// skipped, since wrappers often repeat their source's message.
fn with_causes(error: &ProviderError) -> String {
    // The Claude CLI adapter's failures are already complete sentences for a person.
    if let Some(claude) = crate::core::providers::claude_subscription::claude_error(error) {
        return crate::tools::error_chain::chain(claude);
    }
    let mut text = error.to_string();
    let mut source = match error {
        ProviderError::Http(transport) => std::error::Error::source(&**transport),
        other => std::error::Error::source(other),
    };
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

/// Whether the provider answered that the credential is not accepted.
fn is_unauthorized(error: &ProviderError) -> bool {
    match error {
        ProviderError::InvalidAuthentication(_) => true,
        ProviderError::ProviderResponse(response) => response
            .status
            .is_some_and(|status| matches!(status.as_u16(), 401 | 403)),
        _ => false,
    }
}

/// The accounts the config names, or what to do when it names none.
pub fn known_accounts(config: &Config) -> String {
    if config.accounts.is_empty() {
        return "no accounts are configured; add an [accounts.<name>] table".to_string();
    }
    let names: Vec<&str> = config.accounts.keys().map(String::as_str).collect();
    format!("configured accounts: {}", names.join(", "))
}

fn account_of<'a>(
    config: &'a Config,
    reference: &ModelRef,
    what: &str,
) -> Result<&'a Account, ModelError> {
    config.accounts.get(&reference.account).ok_or_else(|| {
        config_error(format!(
            "{what} `{reference}` names unknown account `{}`; {}",
            reference.account,
            known_accounts(config)
        ))
    })
}

fn parse_reference(text: &str, what: &str) -> Result<ModelRef, ModelError> {
    ModelRef::parse(text)
        .ok_or_else(|| config_error(format!("{what} `{text}`: expected `<account>/<model>`")))
}

fn lists(kind: AccountKind, available: &[String], model: &str) -> bool {
    kind.provider().lists(available, model)
}

fn unknown_model(reference: &ModelRef, available: &[String]) -> ModelError {
    let mut sample: Vec<&str> = available.iter().map(String::as_str).take(8).collect();
    if available.len() > sample.len() {
        sample.push("...");
    }
    ModelError::NotOffered {
        message: format!(
            "account `{}` does not offer model `{}`; it offers: {}",
            reference.account,
            reference.model,
            if sample.is_empty() {
                "nothing".to_string()
            } else {
                sample.join(", ")
            }
        ),
    }
}

/// The output cap a turn sends when the model's own limit is unknown and the user set none.
pub const FALLBACK_MAX_OUTPUT_TOKENS: u64 = 32_000;

/// How long listing one account's models may take while a model is being resolved. The kinds that
/// discover through a local program need more than a picker's wait, but nothing is unbounded.
pub const RESOLVE_LISTING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(240);

/// What an account offers: the ids a model can be selected by, and the rows it listed but refuses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub models: Vec<String>,
    pub refused: Vec<RefusedModel>,
}

impl Listing {
    /// This listing narrowed to the ids in `allowed`.
    fn narrowed(self, allowed: &[String]) -> Listing {
        Listing {
            models: self
                .models
                .into_iter()
                .filter(|id| allowed.contains(id))
                .collect(),
            refused: self
                .refused
                .into_iter()
                .filter(|row| allowed.contains(&row.id))
                .collect(),
        }
    }
}

/// The ids `account` offers and the rows it refuses: its provider's listing. Bounded by
/// [`RESOLVE_LISTING_TIMEOUT`].
async fn list_models(client: &Client, name: &str) -> Result<Listing, ModelError> {
    match tokio::time::timeout(RESOLVE_LISTING_TIMEOUT, client.list()).await {
        Ok(Ok(models)) => Ok(Listing {
            models,
            refused: client.refused(),
        }),
        Ok(Err(e)) => Err(ModelError::Unavailable {
            message: format!(
                "cannot list the models of account `{name}`: {}",
                with_causes(&e)
            ),
            source: Some(e),
        }),
        Err(_) => Err(ModelError::Unavailable {
            message: format!(
                "listing the models of account `{name}` timed out after {RESOLVE_LISTING_TIMEOUT:?}"
            ),
            source: None,
        }),
    }
}

/// The ids to check a requested model against. A configured `models` list stands in for a
/// listing, except for a kind whose models can only be built after a listing: there it narrows
/// the completed listing and never replaces it.
async fn models_of(client: &Client, name: &str, account: &Account) -> Result<Listing, ModelError> {
    match &account.models {
        Some(list) if !account.kind.provider().requires_discovery() => Ok(Listing {
            models: list.clone(),
            refused: Vec::new(),
        }),
        Some(allowed) => Ok(list_models(client, name).await?.narrowed(allowed)),
        None => list_models(client, name).await,
    }
}

/// The error for a model that is not in the checked list: the kind's own reason when it has one.
fn not_offered(client: &Client, reference: &ModelRef, available: &[String]) -> ModelError {
    match client.unavailable_reason(&reference.model) {
        Some(reason) => ModelError::NotOffered { message: reason },
        None => unknown_model(reference, available),
    }
}

/// The main model's client, its listing and its handle.
async fn resolve_main_model(
    config: &Config,
    src: &Sources<'_>,
    env: &SharedEnv,
    text: &str,
    what: &str,
) -> Result<(ModelRef, Client, Listing, ModelHandle), ModelError> {
    let main_ref = parse_reference(text, what)?;
    let main_account = account_of(config, &main_ref, what)?;
    let main_client = {
        let network = account_network(config, &main_ref.account).map_err(config_error)?;
        client_for(&main_ref.account, main_account, env, src, &network)
            .map_err(|message| ModelError::Setup { message })?
    };
    let main_models = models_of(&main_client, &main_ref.account, main_account).await?;
    if !lists(main_account.kind, &main_models.models, &main_ref.model) {
        return Err(not_offered(&main_client, &main_ref, &main_models.models));
    }
    let mut main = ModelHandle::from_client(main_ref.clone(), main_account.kind, &main_client);
    main.prompt_caching = main_account.kind.provider().accepts_prompt_caching()
        && PromptCaching::of(main_account).enabled;
    Ok((main_ref, main_client, main_models, main))
}

/// What one entry of a chain resolved to: the client is kept for `resolve_guardian`.
pub struct ChainEntry {
    pub index: usize,
    pub client: Client,
    pub handle: ModelHandle,
    pub listing: Listing,
}

/// Resolves the first entry of `chain` from `start` on that can serve, calling `skipped` for each
/// unusable entry when the chain has more than one. An error that is not `unusable` — `Config`,
/// or a `claude-subscription` failure of a kind no other model answers — from any entry, the
/// start's or a later one's, is returned at once. When nothing can serve, the start entry's
/// failure is returned, so a broken list fails exactly as it does today.
async fn chain_entry(
    config: &Config,
    src: &Sources<'_>,
    env: &SharedEnv,
    chain: &ModelChain,
    start: usize,
    what: &str,
    mut skipped: impl FnMut(&ModelRef, &ModelError),
) -> Result<ChainEntry, ModelError> {
    let mut start_error = None;
    for index in std::iter::once(start).chain(chain.fall_through_order(start)) {
        let reference = &chain.entries[index];
        match resolve_main_model(config, src, env, &reference.to_string(), what).await {
            Ok((_, client, listing, handle)) => {
                return Ok(ChainEntry {
                    index,
                    client,
                    handle,
                    listing,
                });
            }
            Err(e) if !e.unusable() => return Err(e),
            Err(e) => {
                // A lone reference has no entry to be skipped to: its error is the whole report.
                if chain.entries.len() > 1 {
                    skipped(reference, &e);
                }
                if index == start {
                    start_error = Some(e);
                }
            }
        }
    }
    Err(start_error.expect("the start entry was tried"))
}

/// The main model [`resolve`] starts from, for a caller that has only its failure.
pub fn main_reference(config: &Config, model_override: Option<&str>) -> Option<ModelRef> {
    let roles = Roles::from_config(config).ok()?;
    let chain = match model_override {
        Some(text) => roles.chain_from_text(text).ok()?,
        None => roles.main_chain()?,
    };
    chain.entries.first().cloned()
}

/// Resolves the main model and the guardian model.
///
/// An account without a `models` list is listed through the provider, lazily, as the walk
/// reaches its entry. The guardian's model is checked against a list only when that list is
/// known without a call to the guardian's own credentials; its availability is otherwise the
/// guardian's startup concern and fails closed. A kind that needs its listing to build a model
/// is always listed, for the main model and the guardian alike. With no `[guardian] model`, the
/// default is the highest-ranked validated model an account offers, and the main model when none
/// does.
pub async fn resolve(params: &ResolveParams<'_>) -> Result<Models, ModelError> {
    resolve_with(params, &validated_models()).await
}

/// [`resolve`] against a given ranked list of validated guardian models instead of the shipped
/// one.
pub async fn resolve_with(
    params: &ResolveParams<'_>,
    validated: &[ModelEntry],
) -> Result<Models, ModelError> {
    let config = params.config;
    let roles = Roles::from_config(config)?;
    let main_chain = match params.model_override {
        Some(text) => roles.chain_from_text(text).map_err(config_error)?,
        None => roles.main_chain().ok_or_else(|| {
            config_error("no main model: set `[model] model` in the settings or pass `--model <account>/<model>`")
        })?,
    };
    let main_chain = Arc::new(main_chain);
    let stored = Sources::load(params.data_dir, params.session_id.as_deref())?;
    let subject = main_chain.role.as_deref().unwrap_or("main");
    let mut notices = Vec::new();
    let entry = chain_entry(
        config,
        &stored,
        &params.env,
        &main_chain,
        0,
        "model",
        |reference, why| {
            notices.push(
                crate::core::notice::Notice::warning(
                    format!("{subject}: skipping {reference}: {why}"),
                    None,
                )
                .with_kind(crate::core::notice::Kind::SkippedEntry),
            );
        },
    )
    .await?;
    main_chain.settle(entry.index);
    let ChainEntry {
        client: main_client,
        handle: main,
        listing: main_models,
        ..
    } = entry;
    let main_ref = main.reference.clone();

    notices.extend(main.facts_notice.clone().map(facts_warning));
    let main_ids = main_models.models.as_slice();
    let (guardian, guardian_choice) = match config.guardian.model.as_deref() {
        Some(text) => (
            resolve_guardian(
                config,
                &stored,
                &params.env,
                text,
                (&main_ref, &main_client, main_ids),
            )
            .await?,
            GuardianChoice::Pinned,
        ),
        None => match default_guardian(
            validated,
            config,
            &stored,
            &params.env,
            (&main_ref, &main_client, main_ids),
        )
        .await
        {
            Some(guardian) => (guardian, GuardianChoice::Default),
            None => {
                notices.push(crate::core::notice::Notice::warning(
                    format!("Guardian is running on your main model `{main_ref}`"),
                    Some("No benchmark-validated guardian model is available on your accounts — set `[guardian] model`, or pick one in the roles dialog (/roles)".into()),
                ));
                (
                    GuardianModel::Ready(main.guardian_scoped()),
                    GuardianChoice::MainFallback,
                )
            }
        },
    };
    if let GuardianModel::Ready(handle) = &guardian
        && handle.reference != main_ref
    {
        notices.extend(handle.facts_notice.clone().map(facts_warning));
    }
    Ok(Models {
        main,
        main_chain,
        main_listing: main_models,
        guardian: Some(guardian),
        guardian_choice,
        notices,
    })
}

fn facts_warning(notice: String) -> crate::core::notice::Notice {
    crate::core::notice::Notice::warning(notice, None)
        .with_kind(crate::core::notice::Kind::ModelFacts)
}

async fn resolve_guardian(
    config: &Config,
    stored: &Sources<'_>,
    env: &SharedEnv,
    text: &str,
    main: (&ModelRef, &Client, &[String]),
) -> Result<GuardianModel, ModelError> {
    let (main_ref, main_client, main_models) = main;
    build_guardian(
        config,
        stored,
        env,
        text,
        Some((main_ref, main_models)),
        Some(main_client),
    )
    .await
}

/// The guardian `text` names. The main model's account listing vouches for a guardian on that
/// account, and reuses the main client rather than building another. A kind that must be listed
/// to build a model is listed here whatever else is known, so its model facts exist.
async fn build_guardian(
    config: &Config,
    stored: &Sources<'_>,
    env: &SharedEnv,
    text: &str,
    main: Option<(&ModelRef, &[String])>,
    main_client: Option<&Client>,
) -> Result<GuardianModel, ModelError> {
    let reference = parse_reference(text, "guardian model")?;
    let account = account_of(config, &reference, "guardian model")?;
    let same_account = main.is_some_and(|(main_ref, _)| reference.account == main_ref.account);
    let discovers = account.kind.provider().requires_discovery();

    let known: Option<&[String]> = match (&account.models, main) {
        (Some(list), _) if !discovers => Some(list),
        (None, Some((_, listing))) if same_account => Some(listing),
        // The main account's listing is a completed discovery narrowed by `models`.
        (Some(_), Some((_, listing))) if same_account && main_client.is_some() => Some(listing),
        _ => None,
    };
    if let Some(list) = known
        && !lists(account.kind, list, &reference.model)
    {
        return Err(match main_client.filter(|_| same_account) {
            Some(client) => not_offered(client, &reference, list),
            None => unknown_model(&reference, list),
        });
    }

    let reused = main_client.filter(|_| same_account && (known.is_some() || !discovers));
    let client = match reused {
        Some(client) => Ok(client.clone()),
        None => account_network(config, &reference.account)
            .and_then(|network| client_for(&reference.account, account, env, stored, &network))
            .map_err(|reason| (reason, false)),
    };
    let client = match client {
        Ok(client) if discovers && reused.is_none() => {
            match models_of(&client, &reference.account, account).await {
                Ok(listing) if lists(account.kind, &listing.models, &reference.model) => Ok(client),
                Ok(listing) => {
                    return Err(not_offered(&client, &reference, &listing.models));
                }
                Err(e) if e.is_not_signed_in() => Err((
                    format!(
                        "the guardian's account `{}` is not signed in",
                        reference.account
                    ),
                    true,
                )),
                Err(e) => Err((e.to_string(), false)),
            }
        }
        other => other,
    };
    Ok(match client {
        Ok(client) => GuardianModel::Ready(ModelHandle::guardian_from_client(
            reference,
            account.kind,
            &client,
        )),
        Err((reason, not_signed_in)) => GuardianModel::Unavailable {
            reference,
            reason,
            not_signed_in,
        },
    })
}

/// The shipped list of validated guardian models, best first.
pub fn validated_models() -> Vec<ModelEntry> {
    let file: ModelsFile = toml::from_str(crate::guardian::models::MODELS_TOML)
        .expect("the shipped validated-models table parses");
    crate::guardian::models::ranked(&file.models)
}

/// Whether `account` offers `model`, judged without a call to a guardian account: by its
/// explicit `models` list, by the listing already fetched for the main account, or, for any
/// other account that lists nothing, by its kind matching and a credential being present.
fn account_has(
    name: &str,
    account: &Account,
    model: &str,
    main: (&ModelRef, &[String]),
    env: EnvLookup<'_>,
    stored: &Sources<'_>,
) -> bool {
    let stored = &stored.stored;
    // Its listing is how a discovering kind says what it offers, so only a configured list can
    // rule it out here; the guardian's resolution lists it.
    if account.kind.provider().requires_discovery() {
        return account
            .models
            .as_ref()
            .is_none_or(|list| lists(account.kind, list, model));
    }
    if needs_credential(account.kind)
        && !matches!(credential(name, account, env, stored), Credential::Found(_))
    {
        return false;
    }
    match &account.models {
        Some(list) => lists(account.kind, list, model),
        None if name == main.0.account => lists(account.kind, main.1, model),
        None => matches!(credential(name, account, env, stored), Credential::Found(_)),
    }
}

/// The validated guardian models the configured accounts offer, best first.
fn available_validated(
    validated: &[ModelEntry],
    config: &Config,
    stored: &Sources<'_>,
    env: EnvLookup<'_>,
    main: (&ModelRef, &[String]),
) -> Vec<ModelRef> {
    let mut out = Vec::new();
    for entry in validated {
        for (name, account) in &config.accounts {
            if account.kind.as_str() == entry.kind
                && account_has(name, account, &entry.model, main, env, stored)
            {
                out.push(ModelRef {
                    account: name.clone(),
                    model: entry.model.clone(),
                });
            }
        }
    }
    out
}

async fn default_guardian(
    validated: &[ModelEntry],
    config: &Config,
    stored: &Sources<'_>,
    env: &SharedEnv,
    main: (&ModelRef, &Client, &[String]),
) -> Option<GuardianModel> {
    for reference in available_validated(validated, config, stored, &**env, (main.0, main.2)) {
        let text = reference.to_string();
        if let Ok(ready @ GuardianModel::Ready(_)) =
            resolve_guardian(config, stored, env, &text, main).await
        {
            return Some(ready);
        }
    }
    None
}

/// How long one account may take to list its models before the picker shows it as failed.
pub const LISTING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// What asking an account for its models, whatever its `models` list says, came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Listed(Listing),
    /// The provider refused the credential (HTTP 401 or 403).
    Unauthorized,
    Failed(String),
    TimedOut,
}

/// One configured account's models, or why they could not be listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountListing {
    pub account: String,
    pub kind: AccountKind,
    pub models: Result<Vec<String>, String>,
    /// The rows the account listed but refuses; empty when `models` is an error.
    pub refused: Vec<RefusedModel>,
}

/// Resolves models again while a session runs, for `/model` and the roles dialog's model
/// picker. It owns what it needs, so it can be used from an interface that holds no borrow of
/// the startup state.
#[derive(Clone)]
pub struct Switcher {
    pub config: Config,
    pub data_dir: std::path::PathBuf,
    pub env: SharedEnv,
    pub session_id: Option<String>,
    roles: Arc<Roles>,
    chains: Arc<RoleChains>,
}

/// The switcher a session and its subagents share, so an account added or removed mid-session
/// reaches both.
pub type SharedSwitcher = Arc<std::sync::RwLock<Switcher>>;

pub type SharedEnv = std::sync::Arc<dyn Fn(&str) -> Option<std::ffi::OsString> + Send + Sync>;

impl Switcher {
    pub fn new(
        config: Config,
        data_dir: std::path::PathBuf,
        env: SharedEnv,
        session_id: Option<String>,
    ) -> Switcher {
        // A caller that edits accounts after load (the setup screen) refuses edits that
        // dangle a role; if one slips through, no roles beats a panic: the listings this
        // switcher serves do not use them.
        let roles = Roles::from_config(&config).unwrap_or_default();
        Switcher {
            config,
            data_dir,
            env,
            session_id,
            roles: Arc::new(roles),
            chains: Arc::new(RoleChains::default()),
        }
    }

    /// The session's model roles, fixed when it started.
    pub fn roles(&self) -> &Roles {
        &self.roles
    }

    pub fn shared_roles(&self) -> Arc<Roles> {
        self.roles.clone()
    }

    /// The chains of the session's roles, shared by every clone of the switcher.
    pub fn role_chains(&self) -> &Arc<RoleChains> {
        &self.chains
    }

    /// The shared chain of the role `name`, when the user defined it.
    pub fn role_chain(&self, name: &str) -> Option<Arc<ModelChain>> {
        self.chains.chain_of_role(&self.roles, name)
    }

    /// A chain of its own for `text`: a reference, a role name or a list.
    pub fn main_chain(&self, text: &str) -> Result<ModelChain, ModelError> {
        self.roles.chain_from_text(text).map_err(config_error)
    }

    fn sources(&self) -> Result<Sources<'_>, ConfigError> {
        Sources::load(&self.data_dir, self.session_id.as_deref())
    }

    /// The main model `text` names, checked against what its account offers, and that listing.
    pub async fn main(&self, text: &str) -> Result<(ModelHandle, Listing), ModelError> {
        let stored = self.sources()?;
        let (_, _, listing, handle) =
            resolve_main_model(&self.config, &stored, &self.env, text, "model").await?;
        Ok((handle, listing))
    }

    /// Runs a one-shot job on `chain`: `call` on the active entry's handle and, on an error
    /// `falls_through` accepts, on the entries in `fall_through_order(start)`. An entry that
    /// cannot serve, the start one included, is skipped (`unresolved` turns the failure into the
    /// job's error, which is returned if nothing serves); a broken config, or a
    /// `claude-subscription` `Protocol` or `SetupTimeout` failure, from the start entry is
    /// returned at once. With `explicit_cap` an entry that has no known price, the first included,
    /// is skipped. With `settle` the entry that served becomes the chain's active one. `moved`
    /// classifies a run-time failure that moved the job.
    #[allow(clippy::too_many_arguments)] // the chain, its two switches, the job and its four hooks
    pub async fn run_through<T, E, C, Cf>(
        &self,
        chain: &ModelChain,
        settle: bool,
        explicit_cap: bool,
        call: C,
        falls_through: impl Fn(&E) -> bool,
        moved: impl Fn(&E) -> Option<Moved>,
        unresolved: impl Fn(&ModelRef, ModelError) -> E,
    ) -> Result<crate::core::model_roles::Through<T>, E>
    where
        C: FnMut(ModelHandle) -> Cf,
        Cf: std::future::Future<Output = Result<T, E>>,
    {
        let unresolved = &unresolved;
        let start_class: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
        let mut through = chain
            .run_through(
                settle,
                |index, fallback| {
                    let reference = &chain.entries[index];
                    let start_class = &start_class;
                    async move {
                        match self.main(&reference.to_string()).await {
                            Ok((handle, _)) if explicit_cap && !handle.priced() => {
                                Ok(Err(unresolved(
                                    reference,
                                    config_error("it has no known price under --max-budget-usd"),
                                )))
                            }
                            Ok((handle, _)) => Ok(Ok(handle)),
                            Err(e) if e.unusable() => {
                                if !fallback && let Some(class) = e.class() {
                                    let _ = start_class.set(class);
                                }
                                Ok(Err(unresolved(reference, e)))
                            }
                            Err(e) if !fallback => Err(unresolved(reference, e)),
                            Err(e) => Ok(Err(unresolved(reference, e))),
                        }
                    }
                },
                call,
                falls_through,
                moved,
            )
            .await?;
        if through.moved.is_none()
            && through.from.is_some()
            && let Some(class) = start_class.get().copied()
        {
            through.moved = Some(Moved {
                why: Unusable::Unavailable,
                class,
            });
        }
        Ok(through)
    }

    /// Resolves the first entry that can serve, as the free `chain_entry` function does, with the
    /// session's config and stored credential sources.
    pub async fn chain_entry(
        &self,
        chain: &ModelChain,
        start: usize,
        what: &str,
        skipped: impl FnMut(&ModelRef, &ModelError),
    ) -> Result<ChainEntry, ModelError> {
        let stored = self.sources()?;
        chain_entry(
            &self.config,
            &stored,
            &self.env,
            chain,
            start,
            what,
            skipped,
        )
        .await
    }

    /// The guardian model `text` names. An account without a credential gives an unavailable
    /// guardian, not an error: it fails closed and the user is asked what to do. `main` is the
    /// main model and the listing of its account, which vouches for a guardian on that account.
    pub async fn guardian(
        &self,
        text: &str,
        main: Option<(&ModelRef, &[String])>,
    ) -> Result<GuardianModel, ModelError> {
        let stored = self.sources()?;
        build_guardian(&self.config, &stored, &self.env, text, main, None).await
    }

    /// The model `$guardian_default` stands for: the top-ranked validated guardian model an
    /// account offers, or `None` when none is available.
    pub async fn guardian_default(
        &self,
        main: &ModelRef,
        main_models: &[String],
    ) -> Option<ModelHandle> {
        let stored = self.sources().ok()?;
        let candidates = available_validated(
            &validated_models(),
            &self.config,
            &stored,
            &*self.env,
            (main, main_models),
        );
        for reference in candidates {
            if let Ok(GuardianModel::Ready(handle)) = build_guardian(
                &self.config,
                &stored,
                &self.env,
                &reference.to_string(),
                Some((main, main_models)),
                None,
            )
            .await
            {
                return Some(handle);
            }
        }
        None
    }

    /// The models of every account, or only of those named in `only`, sorted by account name.
    /// An explicit `models` list and the main account's already-fetched `main` listing (none
    /// before a session has a main model) cost no call; the others are listed concurrently. A
    /// failure keeps the account's entry.
    pub async fn listings(
        &self,
        main: Option<(&ModelRef, &Listing)>,
        only: Option<&[String]>,
    ) -> Vec<AccountListing> {
        self.listings_within(main, only, LISTING_TIMEOUT).await
    }

    /// Asks the account for its models, ignoring any `models` list it sets, with its own client,
    /// credential and network settings.
    pub async fn probe(&self, name: &str, timeout: std::time::Duration) -> Probe {
        let Some(account) = self.config.accounts.get(name) else {
            return Probe::Failed(format!("no account named `{name}`"));
        };
        let stored = match self.sources() {
            Ok(stored) => stored,
            Err(e) => return Probe::Failed(crate::tools::error_chain::chain(&e)),
        };
        let client = account_network(&self.config, name)
            .and_then(|network| client_for(name, account, &self.env, &stored, &network));
        let client = match client {
            Ok(client) => client,
            Err(reason) => return Probe::Failed(reason),
        };
        match tokio::time::timeout(timeout, client.list()).await {
            Ok(Ok(models)) => Probe::Listed(Listing {
                models,
                refused: client.refused(),
            }),
            Ok(Err(e)) if is_unauthorized(&e) => Probe::Unauthorized,
            Ok(Err(e)) => Probe::Failed(with_causes(&e)),
            Err(_) => Probe::TimedOut,
        }
    }

    /// Installs the roles and chains of a renamed configuration. The chains cache one
    /// [`ModelChain`] per role, so they are replaced with the roles rather than edited.
    pub fn set_roles(&mut self, roles: Arc<Roles>, chains: Arc<RoleChains>) {
        self.roles = roles;
        self.chains = chains;
    }

    /// Tests only: [`Switcher::listings`] with its own per-account timeout.
    pub async fn listings_within(
        &self,
        main: Option<(&ModelRef, &Listing)>,
        only: Option<&[String]>,
        timeout: std::time::Duration,
    ) -> Vec<AccountListing> {
        let wanted = self
            .config
            .accounts
            .iter()
            .filter(|(name, _)| only.is_none_or(|only| only.contains(name)));
        let stored = match self.sources() {
            Ok(stored) => stored,
            Err(e) => {
                let reason = e.to_string();
                return wanted
                    .map(|(name, account)| AccountListing {
                        account: name.clone(),
                        kind: account.kind,
                        models: Err(reason.clone()),
                        refused: Vec::new(),
                    })
                    .collect();
            }
        };
        let stored = &stored;
        futures::future::join_all(wanted.map(|(name, account)| async move {
            let discovers = account.kind.provider().requires_discovery();
            let listed: Result<Listing, String> =
                if let Some(list) = account.models.as_ref().filter(|_| !discovers) {
                    Ok(Listing {
                        models: list.clone(),
                        refused: Vec::new(),
                    })
                } else if let Some(main) = main.filter(|main| *name == main.0.account) {
                    Ok(main.1.clone())
                } else {
                    let client = account_network(&self.config, name)
                        .and_then(|network| client_for(name, account, &self.env, stored, &network));
                    match client {
                        Err(reason) => Err(reason),
                        Ok(client) => match tokio::time::timeout(timeout, client.list()).await {
                            Ok(Ok(models)) => {
                                let listing = Listing {
                                    models,
                                    refused: client.refused(),
                                };
                                Ok(match &account.models {
                                    Some(allowed) => listing.narrowed(allowed),
                                    None => listing,
                                })
                            }
                            Ok(Err(e)) => Err(with_causes(&e)),
                            Err(_) => Err(format!("listing timed out after {timeout:?}")),
                        },
                    }
                };
            let (models, refused) = match listed {
                Ok(listing) => (Ok(listing.models), listing.refused),
                Err(reason) => (Err(reason), Vec::new()),
            };
            AccountListing {
                account: name.clone(),
                kind: account.kind,
                models,
                refused,
            }
        }))
        .await
    }

    /// Guardian models to offer when the pinned one is unavailable: the validated list entries
    /// the accounts offer, then every model an account lists explicitly.
    pub fn candidates(&self, main: &ModelRef, main_models: &[String]) -> Vec<ModelRef> {
        let Ok(stored) = self.sources() else {
            return Vec::new();
        };
        let mut out = available_validated(
            &validated_models(),
            &self.config,
            &stored,
            &*self.env,
            (main, main_models),
        );
        for (name, account) in &self.config.accounts {
            if !matches!(
                credential(name, account, &*self.env, &stored.stored),
                Credential::Found(_)
            ) && needs_credential(account.kind)
            {
                continue;
            }
            for model in account.models.iter().flatten() {
                let reference = ModelRef {
                    account: name.clone(),
                    model: model.clone(),
                };
                if !out.contains(&reference) {
                    out.push(reference);
                }
            }
        }
        out
    }

    /// The model a bare name stands for when no role has that name: the main account's listing
    /// first, then the accounts with an explicit `models` list. No account is listed over the
    /// network, so a model-chosen string never fans out to credentialed endpoints.
    pub fn bare_model(
        &self,
        name: &str,
        main: &ModelRef,
        main_kind: AccountKind,
        main_models: &[String],
    ) -> Result<ModelRef, String> {
        let explicit = explicit_candidates(&self.config, &main.account);
        pick_bare(
            name,
            (&main.account, main_kind, main_models),
            &explicit,
            &self.roles.unknown(name),
        )
    }
}

/// The accounts besides the main one that can answer a bare model name without a network call:
/// those with an explicit `models` list, discovery-kind accounts excluded.
fn explicit_candidates<'a>(
    config: &'a Config,
    main_account: &str,
) -> Vec<(&'a str, AccountKind, &'a [String])> {
    config
        .accounts
        .iter()
        .filter(|(account, _)| account.as_str() != main_account)
        .filter(|(_, account)| !account.kind.provider().requires_discovery())
        .filter_map(|(account, a)| Some((account.as_str(), a.kind, a.models.as_deref()?)))
        .collect()
}

/// Picks the account that offers the bare model `name` from the candidates that cost no
/// network call. The main account wins on a hit; otherwise exactly one other account must offer it.
fn pick_bare(
    name: &str,
    main: (&str, AccountKind, &[String]),
    explicit: &[(&str, AccountKind, &[String])],
    unknown: &str,
) -> Result<ModelRef, String> {
    let (main_account, main_kind, main_models) = main;
    let reference = |account: &str| ModelRef {
        account: account.to_string(),
        model: name.to_string(),
    };
    if lists(main_kind, main_models, name) {
        return Ok(reference(main_account));
    }
    let offers: Vec<ModelRef> = explicit
        .iter()
        .filter(|(_, kind, models)| lists(*kind, models, name))
        .map(|(account, _, _)| reference(account))
        .collect();
    match offers.as_slice() {
        [one] => Ok(one.clone()),
        [] => {
            let checked: Vec<&str> = std::iter::once(main_account)
                .chain(explicit.iter().map(|(account, _, _)| *account))
                .collect();
            Err(format!(
                "{unknown}; or use `$main`, `$guardian_default`, `<account>/<model>` or a bare model name the main account or an account with a `models` list offers (checked accounts: {}); for any other model use `<account>/<model>`",
                checked.join(", ")
            ))
        }
        many => Err(format!(
            "`{name}` is offered by several accounts: {}; use one `<account>/<model>`",
            many.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// The check `/login` runs for an account whose login an external program owns: connect the
/// kind, list its models (which makes the program's own checks) and summarize.
pub(crate) async fn external_check(
    name: &str,
    account: &Account,
    data_dir: &Path,
    network: &LoadedNetwork,
    env: SharedEnv,
) -> Result<String, ExternalCheckError> {
    let stored = Credentials::default();
    let src = Sources {
        stored,
        data_dir,
        session_id: None,
    };
    let client =
        client_for(name, account, &env, &src, network).map_err(ExternalCheckError::Failed)?;
    let models = match models_of(&client, name, account).await {
        Ok(models) => models,
        Err(e) => {
            let login = e
                .is_not_signed_in()
                .then(|| account.kind.provider().external_login(account, &env))
                .flatten();
            return Err(match login {
                Some(login) => ExternalCheckError::NotSignedIn {
                    account: name.to_string(),
                    login: Box::new(login),
                    source: Box::new(e),
                },
                None => ExternalCheckError::Failed(crate::tools::error_chain::chain(&e)),
            });
        }
    };
    Ok(format!(
        "`{name}` is ready: {} model(s) available through the external login",
        models.models.len()
    ))
}

#[cfg(test)]
mod error_tests {
    use super::*;
    use crate::core::config::ConfigError;
    use http::StatusCode;

    #[test]
    fn each_variant_keeps_its_exit_code_and_classification() {
        let config = ModelError::Config(ConfigError::model("bad reference"));
        assert_eq!(config.exit_code(), 2);
        assert!(!config.unusable());
        assert_eq!(config.class(), None);

        let setup = ModelError::Setup {
            message: "no credential".into(),
        };
        assert_eq!(setup.exit_code(), 2);
        assert!(setup.unusable());
        assert_eq!(setup.class(), Some("setup"));

        let unavailable = ModelError::Unavailable {
            message: "listing failed".into(),
            source: None,
        };
        assert_eq!(unavailable.exit_code(), 1);
        assert!(unavailable.unusable());
        assert_eq!(unavailable.class(), Some("listing_failed"));

        let not_offered = ModelError::NotOffered {
            message: "not offered".into(),
        };
        assert_eq!(not_offered.exit_code(), 2);
        assert!(not_offered.unusable());
        assert_eq!(not_offered.class(), Some("not_offered"));
    }

    #[test]
    fn an_unavailable_listing_takes_its_class_from_the_provider_error() {
        use crate::core::providers::claude_subscription::{ClaudeError, ErrorKind};
        let claude = |kind| ModelError::Unavailable {
            message: "listing failed".into(),
            source: Some(Box::new(ProviderError::Request(std::sync::Arc::new(
                ClaudeError::new(kind, "the CLI said so"),
            )))),
        };
        for (kind, class) in [
            (ErrorKind::Auth, "auth"),
            (ErrorKind::NotSignedIn, "not_signed_in"),
            (ErrorKind::Plan, "plan"),
            (ErrorKind::Cli, "cli"),
            (ErrorKind::Version, "version"),
            (ErrorKind::Environment, "environment"),
            (ErrorKind::Catalog, "catalog"),
            (ErrorKind::SetupTimeout, "setup_timeout"),
            (ErrorKind::Protocol, "protocol"),
        ] {
            assert_eq!(claude(kind).class(), Some(class), "{kind:?}");
        }
        for kind in [ErrorKind::Protocol, ErrorKind::SetupTimeout] {
            assert!(!claude(kind).unusable(), "{kind:?}");
        }
        for kind in [ErrorKind::Auth, ErrorKind::Catalog] {
            assert!(claude(kind).unusable(), "{kind:?}");
        }
        assert!(claude(ErrorKind::NotSignedIn).is_not_signed_in());
        assert!(!claude(ErrorKind::Auth).is_not_signed_in());

        let unauthorized = ModelError::Unavailable {
            message: "listing failed".into(),
            source: Some(Box::new(ProviderError::from_http_response(
                StatusCode::UNAUTHORIZED,
                "no key",
            ))),
        };
        assert_eq!(unauthorized.class(), Some("unauthorized"));
    }
}

#[cfg(test)]
mod bare_tests {
    use super::*;

    fn kind() -> AccountKind {
        AccountKind::named("openai-compatible")
    }

    fn ids(models: &[&str]) -> Vec<String> {
        models.iter().map(|m| m.to_string()).collect()
    }

    #[test]
    fn the_main_account_wins_without_consulting_the_others() {
        let main = ids(&["sonnet-x"]);
        let other = ids(&["sonnet-x"]);
        let got = pick_bare(
            "sonnet-x",
            ("a", kind(), &main),
            &[("b", kind(), &other)],
            "unknown",
        );
        assert_eq!(got.unwrap().to_string(), "a/sonnet-x");
    }

    #[test]
    fn one_explicit_list_account_is_chosen_on_a_main_miss() {
        let main = ids(&["other"]);
        let b = ids(&["m1"]);
        let got = pick_bare("m1", ("a", kind(), &main), &[("b", kind(), &b)], "unknown");
        assert_eq!(got.unwrap().to_string(), "b/m1");
    }

    #[test]
    fn several_offering_accounts_are_an_error_listing_the_candidates() {
        let main = ids(&[]);
        let b = ids(&["m1"]);
        let c = ids(&["m1"]);
        let err = pick_bare(
            "m1",
            ("a", kind(), &main),
            &[("b", kind(), &b), ("c", kind(), &c)],
            "unknown",
        )
        .unwrap_err();
        assert!(err.contains("b/m1") && err.contains("c/m1"), "{err}");
    }

    #[test]
    fn no_offer_names_the_checked_accounts_and_the_reference_form() {
        let main = ids(&["x"]);
        let b = ids(&["y"]);
        let err = pick_bare(
            "m1",
            ("a", kind(), &main),
            &[("b", kind(), &b)],
            "`m1` is not a defined model role",
        )
        .unwrap_err();
        assert!(err.contains("not a defined model role"), "{err}");
        assert!(err.contains("checked accounts: a, b"), "{err}");
        assert!(err.contains("<account>/<model>"), "{err}");
    }

    #[test]
    fn candidates_leave_out_the_main_account_discovery_kinds_and_accounts_without_a_models_list() {
        let account = |toml: &str| -> Account { toml::from_str(toml).unwrap() };
        let mut config = Config::defaults(std::env::temp_dir());
        for (name, body) in [
            ("main", "kind = \"openai-compatible\"\nmodels = [\"m\"]"),
            ("listed", "kind = \"openai-compatible\"\nmodels = [\"m\"]"),
            ("unlisted", "kind = \"openai-compatible\""),
            (
                "discovered",
                "kind = \"claude-subscription\"\nmodels = [\"m\"]",
            ),
        ] {
            config.accounts.insert(name.to_string(), account(body));
        }
        let names: Vec<&str> = explicit_candidates(&config, "main")
            .into_iter()
            .map(|(name, _, _)| name)
            .collect();
        assert_eq!(names, ["listed"]);
    }
}

#[cfg(test)]
mod cost_tests {
    use super::*;
    use crate::core::providers::derived_facts::{Price, facts_as};
    use crate::core::providers::vendor;
    use rig_core::catalog::{ModelFacts, ModelSpec};
    use rig_core::driver::{Exchange, Opening, Transport};
    use rig_core::providers::ollama::{Chat, OllamaConfig};
    use rig_core::providers::registry::ProviderId;
    use rig_core::wire::Wire;

    /// Stands in for the HTTP client: the tests never make a call.
    #[derive(Clone)]
    struct Silent;

    impl<W: Wire> Transport<W> for Silent {
        fn send(&self, _payload: W::Payload, _exchange: Exchange) -> Opening<W::Frame> {
            Opening::new(std::future::pending())
        }
    }

    /// A model whose facts (and so its price) the wire describes; no call is ever made, so any
    /// wire serves.
    fn completion(id: &str, facts: Option<ModelFacts>) -> DynModel<Completion> {
        let wire = Chat::new(OllamaConfig::new(), id);
        let wire = match facts {
            Some(facts) => wire.with_facts(facts),
            None => wire,
        };
        rig_core::Model::new(wire, Silent).erase()
    }

    fn handle(kind: &str, model: &str, facts: Option<ModelFacts>) -> ModelHandle {
        ModelHandle::new(
            ModelRef::parse(&format!("a/{model}")).expect("a reference"),
            AccountKind::named(kind),
            completion(model, facts),
        )
    }

    /// The facts of a model the catalog lists, under the id the gateway serves it as.
    fn listed() -> ModelFacts {
        let served = ProviderId::declare("databricks").expect("declares");
        let (facts, ..) = facts_as(
            vendor("anthropic"),
            served,
            "claude-haiku-5-5",
            "system.ai.claude-haiku-5-5",
            Price::Keep,
        )
        .expect("listed");
        facts
    }

    /// The facts of a model no catalog entry lists, such as a `glm-*` endpoint.
    fn unlisted() -> ModelFacts {
        let served = ProviderId::declare("databricks").expect("declares");
        ModelFacts::new(ModelSpec::new(served, "system.ai.glm-5-3"))
    }

    #[test]
    fn a_catalog_kind_bills_at_the_catalogs_price() {
        let handle = handle("anthropic", "claude-haiku-5-5", None);
        assert_eq!(handle.cost_basis(), CostBasis::Billed);
        assert!(handle.catalog_billed());
    }

    #[test]
    fn an_unpriced_kind_drops_whatever_cost_reaches_it() {
        for kind in ["kimi", "claude-subscription"] {
            let handle = handle(kind, "kimi-k3", Some(listed()));
            assert_eq!(handle.cost_basis(), CostBasis::Unpriced, "{kind}");
            assert!(!handle.catalog_billed(), "{kind}");
            assert!(!handle.priced(), "{kind}");
        }
    }

    #[test]
    fn an_estimate_kind_prices_only_a_model_the_catalog_lists() {
        let listed = handle("databricks", "system.ai.claude-haiku-5-5", Some(listed()));
        assert_eq!(listed.cost_basis(), CostBasis::Estimated);
        assert!(listed.catalog_billed());
        assert!(listed.priced());

        let unlisted = handle("databricks", "system.ai.glm-5-3", Some(unlisted()));
        assert_eq!(unlisted.cost_basis(), CostBasis::Unpriced);
        assert!(!unlisted.catalog_billed());
        assert!(!unlisted.priced());
    }

    #[test]
    fn a_guardian_with_no_model_answers_billed() {
        let gone = GuardianModel::Unavailable {
            reference: ModelRef::parse("a/gone").expect("a reference"),
            reason: "no credential".into(),
            not_signed_in: false,
        };
        assert_eq!(gone.cost_basis(), CostBasis::Billed);
    }
}
