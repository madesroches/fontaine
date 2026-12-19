//! `claude-subscription`: the user's installed, unmodified Claude Code CLI as a model-only
//! transport. The CLI owns the Claude login and its subscription billing; Fontaine keeps its own
//! agent loop, guardian, tools and sessions. Requests are rig's Anthropic Messages wire with
//! its HTTP transport replaced by one that runs a CLI process per request and reads the model's
//! reply from the process's stream-json output.
//!
//! Fontaine never reads or forwards a Claude credential: the CLI is launched with a rebuilt
//! environment and only ever authenticates itself. The one request that reaches Fontaine is the
//! reminder probe's, sent to a loopback listener that reads only its body and drops its headers.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use futures::FutureExt;
use futures::future::BoxFuture;
use rig_core::DynModel;
use rig_core::catalog::{Catalog, ModelFacts};
use rig_core::driver::Model;
use rig_core::error::ProviderError;
use rig_core::operation::Completion;
use rig_core::providers::anthropic::AnthropicConfig;
use rig_core::providers::registry::ProviderId;

use super::derived_facts::{derive, notice};
use super::{
    AccountClient, Billing, ConnectContext, ConnectError, CredentialPolicy, ExternalLogin,
    Provider, RefusedModel, vendor,
};
use crate::core::RuntimeError;
use crate::core::config::Account;
use crate::core::models::SharedEnv;
use crate::core::quota::QuotaSource;
use crate::tools::lock::{read, write};
use usage::Usage;

pub mod capture;
mod child;
pub mod cli;
mod context;
pub mod inventory;
pub mod listing;
pub mod protocol;
mod reminder;
pub mod transport;
pub mod usage;

pub use cli::{CONFLICTING_ENV, Cli, MIN_VERSION, Timeouts, inherited_env_names, login_command};
pub use inventory::INVENTORY_FLAG;
pub use transport::{ClaudeTransport, InventoryCommand};

/// Where the account's own extra-usage setting is changed.
pub const USAGE_SETTINGS_URL: &str = "https://claude.ai/settings/usage";

/// The namespace the root agent's requests derive their CLI session id from.
pub const ROOT_NAMESPACE: &str = "root";
/// The namespace of the guardian's requests.
pub const GUARDIAN_NAMESPACE: &str = "guardian";

/// What kind of failure a CLI problem is. None of them is worth a retry: each needs the user to
/// change something, or is a bug the next attempt would repeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The program cannot be started, or a probe of it failed.
    Cli,
    /// The version is missing, malformed, too old or its probe timed out.
    Version,
    /// A login that was refused, or cannot be used.
    Auth,
    /// Nobody is signed in: signing in is the fix.
    NotSignedIn,
    /// Signed in with a method or plan this adapter does not accept.
    Plan,
    /// An inherited variable would change which backend or account bills.
    Environment,
    /// The model draws from paid usage credits.
    UsageCredits,
    /// The CLI's output is not the protocol this adapter qualified.
    Protocol,
    /// The request or its history cannot be represented without loss.
    Unsupported,
    /// A model without the facts the request needs.
    Catalog,
    /// The CLI reported a plan limit, allowance or billing failure.
    Limit,
    /// An auth or discovery process produced nothing in time.
    SetupTimeout,
}

/// Which of the CLI's limit failures an [`ErrorKind::Limit`] is. They share one kind because
/// each is reported once and not retried, but only a spent plan window ends by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LimitForm {
    /// A short-term throttle with nothing to say about a window.
    RateLimit,
    /// The subscription's usage window is spent and resets on its own.
    PlanLimit,
    /// Credit or billing: it never resets.
    Billing,
}

/// A CLI failure with a message that is safe to show and to export: fixed text or text built
/// from names, never raw CLI output or a credential value.
#[derive(Clone)]
pub struct ClaudeError {
    pub kind: ErrorKind,
    message: String,
    source: Option<std::sync::Arc<std::io::Error>>,
    /// Set on a [`ErrorKind::Limit`].
    pub limit_form: Option<LimitForm>,
    /// When the CLI's rejected rate-limit frame said the window resets.
    pub reset_at: Option<std::time::SystemTime>,
    /// Redacted raw CLI lines behind a protocol rejection. Deliberately outside `Display`,
    /// `source()` and equality, so the message stays safe to show and export.
    evidence: Option<std::sync::Arc<[String]>>,
}

impl std::fmt::Debug for ClaudeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeError")
            .field("kind", &self.kind)
            .field("message", &self.message)
            .field("source", &self.source)
            .field("limit_form", &self.limit_form)
            .field("reset_at", &self.reset_at)
            .field("evidence_lines", &self.evidence().len())
            .finish()
    }
}

impl PartialEq for ClaudeError {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.message == other.message
    }
}

impl Eq for ClaudeError {}

impl ClaudeError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        ClaudeError {
            kind,
            message: message.into(),
            source: None,
            limit_form: None,
            reset_at: None,
            evidence: None,
        }
    }

    /// Attaches the redacted raw CLI lines the rejection came from.
    pub fn with_evidence(mut self, lines: Vec<String>) -> Self {
        self.evidence = Some(lines.into());
        self
    }

    /// The raw CLI lines behind a protocol rejection, redacted and bounded; empty otherwise.
    /// They can hold model text and tool output, so they never go into a message.
    pub fn evidence(&self) -> &[String] {
        self.evidence.as_deref().unwrap_or_default()
    }

    /// Marks a limit failure's form and the reset time the CLI reported for it.
    pub fn with_limit(mut self, form: LimitForm, reset_at: Option<std::time::SystemTime>) -> Self {
        self.limit_form = Some(form);
        self.reset_at = reset_at;
        self
    }

    /// Keeps the I/O failure behind this error as its `source()`, out of the message.
    pub fn with_source(mut self, source: std::io::Error) -> Self {
        self.source = Some(std::sync::Arc::new(source));
        self
    }

    /// Appends `detail` to the message, keeping the source.
    pub fn with_detail(mut self, detail: &str) -> Self {
        self.message.push_str(detail);
        self
    }

    /// The failure as a non-retryable provider error that keeps the typed error as its source.
    pub fn provider(self) -> ProviderError {
        ProviderError::request(self)
    }

    pub fn boxed(self) -> Box<ProviderError> {
        Box::new(self.provider())
    }
}

impl std::fmt::Display for ClaudeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ClaudeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_deref().map(|e| e as _)
    }
}

tokio::task_local! {
    /// Where a protocol rejection leaves its evidence for the turn that failed on it. A streamed
    /// failure reaches the turn as a relayed report that keeps only the message, so the typed
    /// error and its evidence are gone by then. The provider stream is polled in the task that
    /// runs the request, so a scope per request keeps concurrent agents and sessions apart.
    static REJECTION: std::cell::RefCell<Option<std::sync::Arc<[String]>>>;
}

/// Runs `request`, returning with it the evidence of the last protocol rejection raised inside it.
pub async fn with_rejection_evidence<F: std::future::Future>(
    request: F,
) -> (F::Output, Vec<String>) {
    // Boxed so a large `request` lives on the heap instead of inline in every caller's future.
    let request = Box::pin(request);
    REJECTION
        .scope(std::cell::RefCell::new(None), async {
            let out = request.await;
            let lines = REJECTION.with(|slot| slot.borrow_mut().take());
            (out, lines.map(|l| l.to_vec()).unwrap_or_default())
        })
        .await
}

/// Leaves a rejection's evidence for the enclosing [`with_rejection_evidence`], if any.
pub(crate) fn note_evidence(error: &ClaudeError) {
    let Some(lines) = error.evidence.clone() else {
        return;
    };
    let _ = REJECTION.try_with(|slot| *slot.borrow_mut() = Some(lines));
}

#[cfg(test)]
mod evidence_scope_tests {
    use super::*;

    fn rejected(line: &str) -> ClaudeError {
        ClaudeError::new(ErrorKind::Protocol, "rejected").with_evidence(vec![line.to_string()])
    }

    #[tokio::test]
    async fn concurrent_scopes_keep_their_own_evidence() {
        let task = |name: &'static str| async move {
            with_rejection_evidence(async {
                tokio::task::yield_now().await;
                note_evidence(&rejected(name));
                tokio::task::yield_now().await;
            })
            .await
            .1
        };
        let (a, b) = tokio::join!(task("a"), task("b"));
        assert_eq!(a, vec!["a".to_string()]);
        assert_eq!(b, vec!["b".to_string()]);
    }

    #[tokio::test]
    async fn outside_a_scope_nothing_is_kept() {
        note_evidence(&rejected("x"));
        let (_, lines) = with_rejection_evidence(async {}).await;
        assert!(lines.is_empty());
    }
}

/// The typed error inside a provider error this adapter made.
pub fn claude_error(error: &ProviderError) -> Option<&ClaudeError> {
    match error {
        ProviderError::Request(inner) => inner.downcast_ref::<ClaudeError>(),
        _ => None,
    }
}

/// A read-idle expiry of a model process: a retryable transport timeout.
#[derive(Debug)]
pub(crate) struct ReadIdle(pub std::time::Duration);

impl std::fmt::Display for ReadIdle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the Claude CLI sent no output for {} seconds",
            self.0.as_secs()
        )
    }
}

impl std::error::Error for ReadIdle {}

pub(crate) fn read_idle_error(idle: std::time::Duration) -> ProviderError {
    ProviderError::Http(Arc::new(rig_core::http_client::Error::Transient(Box::new(
        ReadIdle(idle),
    ))))
}

pub struct ClaudeSubscription;

/// The provider's account `kind`.
pub const PROVIDER_NAME: &str = "claude-subscription";

impl Provider for ClaudeSubscription {
    fn name(&self) -> &'static str {
        PROVIDER_NAME
    }

    fn credential(&self) -> CredentialPolicy {
        CredentialPolicy::ExternalCli
    }

    fn billing(&self) -> Billing {
        Billing::Unpriced
    }

    fn requires_discovery(&self) -> bool {
        true
    }

    fn native_web_search(&self) -> Option<serde_json::Value> {
        Some(super::anthropic_web_search())
    }

    fn validate(&self, account: &Account) -> Result<(), (&'static str, String)> {
        let refuse = |key: &'static str, why: &str| Err((key, why.to_string()));
        if account.api_key_env.is_some() {
            return refuse(
                "api_key_env",
                "`claude-subscription` accounts use the Claude CLI's own login; `api_key_env` is not used",
            );
        }
        if account.base_url.is_some() {
            return refuse("base_url", "`claude-subscription` has no endpoint to set");
        }
        for (key, set) in [
            ("context_tokens", account.context_tokens.is_some()),
            ("think", account.think.is_some()),
        ] {
            if set {
                return refuse(key, "not used by kind = \"claude-subscription\"");
            }
        }
        for (key, set) in [
            ("https_proxy", account.https_proxy.is_some()),
            ("http_proxy", account.http_proxy.is_some()),
            ("no_proxy", account.no_proxy.is_some()),
            ("ca_bundle", account.ca_bundle.is_some()),
            ("client_cert", account.client_cert.is_some()),
            ("client_key", account.client_key.is_some()),
        ] {
            if set {
                return refuse(
                    key,
                    "the Claude CLI reads its own proxy and TLS environment; set it there",
                );
            }
        }
        for (key, path) in [
            ("cli_path", &account.cli_path),
            ("claude_config_dir", &account.claude_config_dir),
        ] {
            if let Some(path) = path
                && !path.is_absolute()
            {
                return refuse(key, "must be an absolute path");
            }
        }
        Ok(())
    }

    fn injected_context(&self) -> &'static [&'static str] {
        &["account_email", "date"]
    }

    fn external_login(&self, account: &Account, env: &SharedEnv) -> Option<ExternalLogin> {
        Some(login_command(
            account.cli_path.as_deref(),
            account.claude_config_dir.as_deref(),
            env,
        ))
    }

    fn connect(&self, ctx: ConnectContext<'_>) -> Result<Arc<dyn AccountClient>, ConnectError> {
        let timeouts = Timeouts::from_env(&*ctx.env);
        // git ignores a relative GIT_CEILING_DIRECTORIES entry, so the CLI's data dir must be absolute.
        let data_dir = std::path::absolute(ctx.data_dir).map_err(|e| {
            ctx.error(RuntimeError::caused(
                format!(
                    "cannot resolve the data directory {}",
                    ctx.data_dir.display()
                ),
                e,
            ))
        })?;
        let session = ctx
            .session_id
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_string);
        let capture = capture::Capture::from_env(&*ctx.env, &data_dir, &session, ctx.warn.clone());
        let cli = Cli::new(
            ctx.account.cli_path.clone(),
            ctx.account.claude_config_dir.clone(),
            &data_dir,
            ctx.env.clone(),
            timeouts,
            ctx.warn.clone(),
        )
        .with_capture(capture);
        prepare_workdir(&data_dir, cli.workdir()).map_err(|e| ctx.error(e))?;
        let inventory = InventoryCommand::current_exe().map_err(|e| {
            ctx.error(RuntimeError::caused(
                "cannot locate the fontaine executable for model discovery",
                e,
            ))
        })?;
        Ok(Arc::new(Connected {
            cli: Arc::new(cli),
            session,
            inventory,
            usage: Arc::new(Usage::new()),
            discovered: RwLock::new(BTreeMap::new()),
            refused: RwLock::new(Vec::new()),
        }))
    }
}

/// Creates the CLI's working directory, or accepts the one already there, and refuses one that
/// holds anything: the CLI would read its contents into the prompt.
fn prepare_workdir(
    data_dir: &std::path::Path,
    workdir: &std::path::Path,
) -> Result<(), RuntimeError> {
    let failed = |e: std::io::Error| {
        RuntimeError::caused(
            format!(
                "cannot prepare the Claude CLI's working directory {}",
                workdir.display()
            ),
            e,
        )
    };
    std::fs::create_dir_all(data_dir).map_err(failed)?;
    crate::core::memory::create_if_missing(workdir).map_err(failed)?;
    let mut entries = std::fs::read_dir(workdir).map_err(failed)?;
    if entries.next().is_some() {
        return Err(RuntimeError::new(format!(
            "the Claude CLI's working directory {} is not empty; empty it, because the CLI would read its contents into the prompt",
            workdir.display()
        )));
    }
    Ok(())
}

/// What discovery learned about one listed model.
#[derive(Clone, Debug)]
pub(crate) enum Entry {
    Usable(Route),
    /// Listed but not usable, with the reason a selection is refused for.
    Refused(String),
}

/// A model the CLI offers: the alias the user selects, the canonical id both rig and the CLI
/// receive, and rig's facts for it.
#[derive(Clone, Debug)]
pub struct Route {
    pub alias: String,
    pub canonical: String,
    pub facts: ModelFacts,
    /// The catalog id the facts were derived from, for a model the catalog does not list.
    pub derived_from: Option<String>,
}

struct Connected {
    cli: Arc<Cli>,
    session: String,
    inventory: InventoryCommand,
    usage: Arc<Usage>,
    discovered: RwLock<BTreeMap<String, Entry>>,
    /// The refused rows of the last listing, in the order the CLI listed them.
    refused: RwLock<Vec<RefusedModel>>,
}

impl Connected {
    fn model(&self, model: &str, namespace: &str) -> DynModel<Completion> {
        let entry = read(&self.discovered, "claude model catalog")
            .get(model)
            .cloned();
        let (route, refused) = match entry {
            Some(Entry::Usable(route)) => (Some(route), None),
            Some(Entry::Refused(reason)) => (None, Some(reason)),
            None => (
                None,
                Some(format!(
                    "the Claude CLI's model `{model}` was not discovered; its models are listed before it is used"
                )),
            ),
        };
        let canonical = route
            .as_ref()
            .map_or_else(|| model.to_string(), |r| r.canonical.clone());
        let mut wire = AnthropicConfig::new("").completion(canonical.clone());
        if let Some(route) = &route {
            wire = wire.with_facts(route.facts.clone());
        }
        let transport = ClaudeTransport::new(
            self.cli.clone(),
            transport::Selection {
                alias: model.to_string(),
                canonical,
                session: self.session.clone(),
                namespace: namespace.to_string(),
                refused: refused.map(|reason| ClaudeError::new(ErrorKind::Catalog, reason)),
            },
            self.inventory.clone(),
            self.usage.clone(),
        );
        Model::new(wire, transport).erase()
    }
}

impl AccountClient for Connected {
    fn completion(&self, model: &str) -> DynModel<Completion> {
        self.model(model, ROOT_NAMESPACE)
    }

    fn guardian_completion(&self, model: &str) -> DynModel<Completion> {
        self.model(model, GUARDIAN_NAMESPACE)
    }

    fn completion_for_agent(&self, model: &str, namespace: &str) -> DynModel<Completion> {
        self.model(model, namespace)
    }

    fn guardian_completion_for_agent(&self, model: &str, namespace: &str) -> DynModel<Completion> {
        self.model(model, namespace)
    }

    fn quota_source(&self) -> Option<Arc<dyn QuotaSource>> {
        Some(self.usage.clone())
    }

    fn unavailable_reason(&self, model: &str) -> Option<String> {
        match read(&self.discovered, "claude model catalog").get(model) {
            Some(Entry::Refused(reason)) => Some(reason.clone()),
            _ => None,
        }
    }

    fn refused(&self) -> Vec<RefusedModel> {
        read(&self.refused, "claude refused models").clone()
    }

    fn facts_notice(&self, model: &str) -> Option<String> {
        match read(&self.discovered, "claude model catalog").get(model) {
            Some(Entry::Usable(Route {
                canonical,
                derived_from: Some(from),
                ..
            })) => Some(notice(
                model,
                canonical,
                from,
                Some("the Claude CLI's own capability flags"),
            )),
            _ => None,
        }
    }

    fn catalog_vendor(&self) -> Option<ProviderId> {
        Some(vendor("anthropic"))
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<String>, Box<ProviderError>>> {
        async move {
            let rows = self.cli.discover().await.map_err(ClaudeError::boxed)?;
            let mut entries = BTreeMap::new();
            let mut usable = Vec::new();
            let mut refused = Vec::new();
            for row in rows {
                if entries.contains_key(&row.id) {
                    continue;
                }
                let entry = entry_of(&row);
                match &entry {
                    Entry::Usable(_) => usable.push(row.id.clone()),
                    Entry::Refused(reason) => refused.push(RefusedModel {
                        id: row.id.clone(),
                        reason: reason.clone(),
                    }),
                }
                entries.insert(row.id, entry);
            }
            *write(&self.discovered, "claude model catalog") = entries;
            *write(&self.refused, "claude refused models") = refused;
            Ok(usable)
        }
        .boxed()
    }
}

/// The facts for a discovered row, or why the row is refused.
fn entry_of(row: &listing::ModelRow) -> Entry {
    if row.credits {
        return Entry::Refused(format!(
            "the Claude CLI marks model `{}` as drawing from paid usage credits, which this \
             adapter never selects; choose another model or see {USAGE_SETTINGS_URL}",
            row.id
        ));
    }
    let vendor = vendor("anthropic");
    let catalog = Catalog::builtin();
    let facts = catalog.facts(vendor, &row.canonical);
    let listed = facts
        .spec()
        .is_some_and(|spec| spec.max_output_tokens.is_some());
    if listed {
        return Entry::Usable(Route {
            alias: row.id.clone(),
            canonical: row.canonical.clone(),
            facts,
            derived_from: None,
        });
    }
    match derive(catalog, vendor, &row.canonical, &row.capabilities) {
        Some(derived) => Entry::Usable(Route {
            alias: row.id.clone(),
            canonical: row.canonical.clone(),
            facts: derived.facts,
            derived_from: Some(derived.from),
        }),
        None => Entry::Refused(format!(
            "model `{}` resolves to `{}`, which this build of Fontaine has no model facts for and \
             no listed model of the same name pattern to take them from; update Fontaine",
            row.id, row.canonical
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::providers::derived_facts::Capabilities;

    fn row(id: &str, canonical: &str, credits: bool) -> listing::ModelRow {
        listing::ModelRow {
            id: id.to_string(),
            canonical: canonical.to_string(),
            credits,
            capabilities: Capabilities::default(),
        }
    }

    fn route(entry: Entry) -> Route {
        match entry {
            Entry::Usable(route) => route,
            Entry::Refused(reason) => panic!("refused: {reason}"),
        }
    }

    #[test]
    fn a_listed_model_is_not_derived() {
        let route = route(entry_of(&row("haiku", "claude-haiku-4-5", false)));
        assert_eq!(route.derived_from, None);
    }

    #[test]
    fn an_unlisted_model_of_a_listed_shape_is_derived() {
        let route = route(entry_of(&row("haiku", "claude-haiku-9-9", false)));
        let from = route.derived_from.expect("derived");
        assert!(from.starts_with("claude-haiku-"), "{from}");
        let spec = route.facts.spec().expect("bound");
        assert_eq!(spec.id, "claude-haiku-9-9");
        assert!(spec.pricing.is_none());
        assert!(spec.max_output_tokens.is_some());
    }

    #[test]
    fn an_unknown_shape_is_refused_with_the_reason() {
        let Entry::Refused(reason) = entry_of(&row("future", "claude-quantum-9", false)) else {
            panic!("an unknown shape is refused");
        };
        assert!(reason.contains("same name pattern"), "{reason}");
    }

    #[test]
    fn a_credit_row_is_refused_before_derivation() {
        let Entry::Refused(reason) = entry_of(&row("haiku", "claude-haiku-9-9", true)) else {
            panic!("a credit row is refused");
        };
        assert!(reason.contains("usage credits"), "{reason}");
    }

    #[test]
    fn the_notice_and_refused_rows_follow_the_listing() {
        let mut entries = BTreeMap::new();
        for r in [
            row("haiku", "claude-haiku-9-9", false),
            row("sonnet", "claude-sonnet-4-5", false),
            row("future", "claude-quantum-9", false),
        ] {
            entries.insert(r.id.clone(), entry_of(&r));
        }
        let connected = Connected {
            cli: Arc::new(Cli::new(
                None,
                None,
                std::path::Path::new("/nonexistent"),
                Arc::new(|_: &str| None),
                Timeouts::default(),
                crate::core::providers::warn::Warn::process(),
            )),
            session: String::new(),
            inventory: InventoryCommand::current_exe().expect("test executable"),
            usage: Arc::new(Usage::new()),
            discovered: RwLock::new(entries),
            refused: RwLock::new(vec![RefusedModel {
                id: "future".into(),
                reason: "why".into(),
            }]),
        };
        let notice = connected.facts_notice("haiku").expect("derived");
        assert!(notice.starts_with("Model `haiku` resolves to `claude-haiku-9-9`"));
        assert!(notice.contains("Update Fontaine for its exact facts."));
        assert_eq!(connected.facts_notice("sonnet"), None);
        assert_eq!(connected.facts_notice("future"), None);
        assert_eq!(connected.facts_notice("missing"), None);
        assert_eq!(connected.refused().len(), 1);
        assert_eq!(connected.refused()[0].id, "future");
    }
}
