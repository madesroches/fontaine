//! Switching the main and guardian models, the model listings, and keeping both in line with
//! accounts and credentials that change mid-session.

use std::path::Path;
use std::sync::{Arc, RwLock};

use crate::tools::error_chain::chain;
use crate::tools::lock::{read, write};
use rig_core::completion::GenerationOptions;

use super::AgentRuntime;
use super::setup::{
    build_agent_types_with, build_composition, build_guardian_telling, warm_output_mode,
};
use crate::core::accounts::{AccountsError, rename_model_ref};
use crate::core::child_runner::MainModel;
use crate::core::config::Account;
use crate::core::config::MainSource;
use crate::core::gate::SessionState;
use crate::core::model_roles::{ModelChain, RoleChains, Roles, Tried, fall_through_notice};
use crate::core::models::{
    AccountListing, GuardianChoice, GuardianModel, Listing, ModelHandle, ModelRef, Probe, Switcher,
};
use crate::core::permissions::Approver;
use crate::core::quota::QuotaSource;
use crate::core::roles::{RoleChange, RolesError};
use crate::core::runtime_error::RuntimeError;
use crate::core::scanner_stage::llm_backend;
use crate::core::turn::Unusable;
use crate::core::usage_ledger::Served;
use crate::core::user_config::{self, UserMain};

/// Whether role `name` is `main` or lists, through other roles, `main` (or `$main`): saving
/// its name as `[model] model` would fold into `main` and make it list itself.
fn reaches_main(roles: &std::collections::BTreeMap<String, Vec<String>>, name: &str) -> bool {
    let mut seen = vec![name];
    let mut pending = vec![name];
    while let Some(role) = pending.pop() {
        if role == crate::core::model_roles::MAIN_ROLE {
            return true;
        }
        for entry in roles.get(role).into_iter().flatten() {
            let target = if entry == "$main" {
                crate::core::model_roles::MAIN_ROLE
            } else {
                entry.as_str()
            };
            if !entry.contains('/') && !seen.contains(&target) {
                seen.push(target);
                pending.push(target);
            }
        }
    }
    false
}

/// A one-shot job's move from one entry of its model list to the next.
pub(super) struct FallThrough<'a> {
    pub agent: &'a str,
    pub subject: &'a str,
    pub chain: &'a ModelChain,
    pub from: &'a ModelRef,
    pub to: &'a ModelRef,
    pub class: &'a str,
    pub why: Unusable,
}

/// Records a one-shot job's move to the next entry of its list, and says so.
pub(super) fn announce_fall_through(
    state: &SessionState,
    approver: &dyn Approver,
    move_: &FallThrough<'_>,
) {
    let FallThrough {
        agent,
        subject,
        chain,
        from,
        to,
        class,
        why,
    } = *move_;
    state.record_model_fall_through(
        agent,
        chain.role.as_deref(),
        &from.to_string(),
        &to.to_string(),
        class,
    );
    approver.warn(&fall_through_notice(subject, from, to, class, why));
}

/// A guardian account's name and the source of its subscription quota.
pub type GuardianQuota = (String, Arc<dyn QuotaSource>);

pub(super) fn guardian_quota_of(model: Option<&GuardianModel>) -> Option<GuardianQuota> {
    match model {
        Some(GuardianModel::Ready(handle)) => handle
            .quota
            .as_ref()
            .map(|source| (handle.reference.account.clone(), source.clone())),
        _ => None,
    }
}

/// The runtime's slot for the guardian's quota, which the session state is told of too, for a
/// pause on the guardian's account.
pub(super) fn guardian_quota_slot(
    model: Option<&GuardianModel>,
    state: &SessionState,
) -> Arc<RwLock<Option<GuardianQuota>>> {
    let quota = guardian_quota_of(model);
    state
        .usage
        .set_guardian_quota(quota.as_ref().map(|(_, source)| source.clone()));
    Arc::new(RwLock::new(quota))
}

/// What a model switch did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Switched {
    pub reference: String,
    /// The guardian moved with the main model because it was on the main-model fallback.
    pub guardian_followed: bool,
    /// Why the choice could not be saved, when it could not.
    pub persist_error: Option<String>,
    /// The installed guardian's facts warning, set where the runtime's own record of the
    /// guardian is not updated and the caller cannot read it from there.
    pub facts_notice: Option<String>,
    /// Why the choice was deliberately not saved, naming the setting to edit instead.
    pub session_only: Option<String>,
}

/// A main model list that moved to its next entry because the serving entry could not serve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FellThrough {
    pub from: ModelRef,
    pub to: ModelRef,
}

/// What a credential change did to the live session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CredentialEffect {
    /// The main model was on the account and was rebuilt on its current credential.
    pub main_rebuilt: bool,
    /// The main model is on the account but could not be rebuilt; it keeps the client it was
    /// built with.
    pub main_error: Option<String>,
    /// The guardian is on the account: whether it can be asked now.
    pub guardian_ready: Option<bool>,
    /// The facts warning of the guardian the retry installed, when it is a derived model.
    pub guardian_notice: Option<String>,
}

/// What a saved role change did to the live session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RolesEffect {
    /// The main chain moved to another entry because the one it served left the list.
    pub main_switched: Option<ModelRef>,
    pub main_error: Option<String>,
    /// A guardian on the main-model fallback moved with the main chain.
    pub guardian_followed: bool,
    /// The `advisor` tool appeared (`true`) or went (`false`).
    pub advisor: Option<bool>,
    /// Subagents still running, which keep the list they started with.
    pub running_subagents: usize,
}

impl AgentRuntime {
    /// Makes `model` the guardian from the next adjudication on. Its verdict cache starts empty.
    pub fn install_guardian(&self, model: &GuardianModel) {
        let guardian = Arc::new(build_guardian_telling(
            Some(model),
            &self.config,
            self.guardian_profile,
            Some(&self.approver),
        ));
        warm_output_mode(&guardian);
        self.state.set_guardian(guardian);
        *write(&self.guardian_quota, "guardian quota") = guardian_quota_of(Some(model));
        self.state
            .usage
            .set_guardian_quota(guardian_quota_of(Some(model)).map(|(_, source)| source));
        self.setup.lifecycle.set_guardian(model);
        if let Some(slot) = &self.llm_scanner {
            let timeout = std::time::Duration::from_secs(self.config.guardian.timeout_secs);
            *write(slot, "scanner model") = llm_backend(Some(model), timeout);
        }
    }

    /// A copy of the shared switcher, so no lock is held across an await.
    pub(super) fn switcher(&self) -> Result<Switcher, RuntimeError> {
        self.setup
            .switcher
            .as_ref()
            .map(|switcher| read(switcher, "model switcher").clone())
            .ok_or_else(|| RuntimeError::new("models cannot be switched in this session"))
    }

    async fn guardian_for(&self, text: &str) -> Result<GuardianModel, RuntimeError> {
        self.switcher()?
            .guardian(
                text,
                Some((
                    &self.models.main.reference,
                    &self.models.main_listing.models,
                )),
            )
            .await
            .map_err(|e| RuntimeError::caused("could not resolve the guardian model", e))
    }

    fn persist(&self, write: impl FnOnce(&Path) -> std::io::Result<()>) -> Option<RuntimeError> {
        match &self.setup.user_config {
            Some(path) => write(path).err().map(|e| {
                RuntimeError::caused(format!("could not save it to {}", path.display()), e)
            }),
            None => Some(RuntimeError::new(
                "there is no user settings file to save it to",
            )),
        }
    }

    /// `/model`: switches the live session's model, rebuilds the agent on it and saves the
    /// choice as `[model] model`, unless the user's settings give the main model as a role or a
    /// list, which a typed choice must not overwrite. The guardian follows only when it is on the
    /// main-model fallback; a pinned or validated guardian stays where it is.
    pub async fn switch_main_model(&mut self, text: &str) -> Result<Switched, RuntimeError> {
        let text = text.trim();
        let guardian_followed = self.install_main_chain(text).await?;
        // The level stays; a new model that cannot take it is told about now, not at the next
        // turn.
        self.turn_generation_options();
        let reference = self.models.main.reference.to_string();
        let (persist_error, session_only) = match self.main_choice_persistence(text) {
            Ok(None) => (
                self.persist(|path| user_config::set_model(path, text))
                    .map(|e| chain(&e)),
                None,
            ),
            Ok(Some(why)) => (None, Some(why)),
            Err(e) => (Some(chain(&e)), None),
        };
        Ok(Switched {
            reference,
            guardian_followed,
            persist_error,
            facts_notice: None,
            session_only,
        })
    }

    /// Switches the live session's model like [`switch_main_model`](Self::switch_main_model), for
    /// this session only: a host program's choice is never written to the user's settings.
    /// `None` returns to the configured main model.
    pub async fn switch_main_model_for_session(
        &mut self,
        text: Option<&str>,
    ) -> Result<Switched, RuntimeError> {
        let text = text.map_or("$main", str::trim);
        let guardian_followed = self.install_main_chain(text).await?;
        self.turn_generation_options();
        Ok(Switched {
            reference: self.models.main.reference.to_string(),
            guardian_followed,
            persist_error: None,
            facts_notice: None,
            session_only: Some("a host program chose it for this session".to_string()),
        })
    }

    /// Whether a typed `/model` choice may be saved as `[model] model`: `None` when it may, else
    /// why it stays with this session. A role or a list in the settings is the user's own
    /// document, and a second `main` key beside it would stop the next start.
    fn main_choice_persistence(&self, text: &str) -> Result<Option<String>, RuntimeError> {
        use crate::agents::registry::ModelSpec;
        match ModelSpec::parse(text) {
            Ok(ModelSpec::Model(_)) => {}
            Ok(ModelSpec::Named(name)) => {
                if reaches_main(&self.config.roles, &name) {
                    return Ok(Some(format!(
                        "`{name}` reaches `main`, so saving it as `[model] model` would make the roles loop; edit the `{name}` role under `[models.roles]` to change it for later sessions"
                    )));
                }
            }
            Ok(ModelSpec::Main) => {
                return Ok(Some(
                    "`$main` is already the configured main model".to_string(),
                ));
            }
            _ => {
                return Ok(Some(
                    "a list is not saved; set `[model] model` to it in your settings".to_string(),
                ));
            }
        }
        let held = match self.config.main_source {
            MainSource::Role => Some("`main` under `[models.roles]`"),
            MainSource::ModelKeyList => Some("`[model] model`, which is a list"),
            MainSource::Unset | MainSource::ModelKeyString => None,
        };
        if let Some(held) = held {
            return Ok(Some(format!(
                "the main model is set by {held}; edit it there to change it for later sessions"
            )));
        }
        let Some(path) = &self.setup.user_config else {
            return Ok(None);
        };
        let shape = user_config::main_model_shape(path)
            .map_err(|e| RuntimeError::caused("could not read the settings file", e))?;
        Ok(match shape {
            user_config::MainShape::Role => Some(
                "the main model is set by `main` under `[models.roles]` in your settings; edit it there to change it for later sessions"
                    .to_string(),
            ),
            user_config::MainShape::List => Some(
                "`[model] model` in your settings is a list; edit it there to change it for later sessions"
                    .to_string(),
            ),
            user_config::MainShape::Other => None,
        })
    }

    /// The role and model the main conversation's calls are recorded against in the usage ledger.
    pub fn served(&self) -> Served {
        Served::new(
            self.models.main_chain.role.as_deref(),
            &self.models.main.reference,
        )
    }

    /// The chain of the role `name`, shared by everything running on it, when the user defined it.
    pub fn role_chain(&self, name: &str) -> Option<Arc<ModelChain>> {
        self.setup
            .role_chains
            .chain_of_role(&self.setup.roles, name)
    }

    /// The switcher and the chain of the role `name`, for a one-shot job that outlives a borrow of
    /// the runtime. `None` when the user did not define the role or no switcher is available.
    pub fn job_chain(&self, name: &str) -> Option<(Switcher, Arc<ModelChain>)> {
        Some((self.switcher().ok()?, self.role_chain(name)?))
    }

    /// Records a one-shot job's move to the next entry of its list, and says so.
    pub(super) fn announce_fall_through(&self, move_: &FallThrough<'_>) {
        announce_fall_through(&self.state, self.approver(), move_);
    }

    /// The reasoning effort the next main turn sends, checked against the current model. A level
    /// the model cannot take is left out and the human told once.
    pub fn turn_generation_options(&self) -> Option<GenerationOptions> {
        self.models
            .main
            .generation_options_warned(&self.state, self.state.effort())
    }

    /// The output cap the next main turn sends: the current model's limit or the fallback,
    /// lowered to `[model] max_output_tokens` when set. See `ModelHandle::turn_max_tokens`.
    pub fn turn_max_tokens(&self) -> Option<u64> {
        self.models
            .main
            .turn_max_tokens(self.config.max_output_tokens)
    }

    /// Resolves the first entry of the list `text` names that can serve, rebuilds the agent on
    /// it and makes the list the session's main chain and its entry the model of the session and
    /// its subagents, without saving anything. Returns whether the guardian followed.
    async fn install_main_chain(&mut self, text: &str) -> Result<bool, RuntimeError> {
        let switcher = self.switcher()?;
        let list = Arc::new(
            switcher
                .main_chain(text)
                .map_err(|e| RuntimeError::caused("could not resolve the model", e))?,
        );
        let subject = list.role.as_deref().unwrap_or("main").to_string();
        let approver = self.approver();
        let entry = switcher
            .chain_entry(&list, 0, "model", |reference, why| {
                approver.warn(&format!("{subject}: skipping {reference}: {why}"));
            })
            .await
            .map_err(|e| RuntimeError::caused("could not resolve the model", e))?;
        list.settle(entry.index);
        self.install_handle(entry.handle, entry.listing, Some(list))
    }

    /// Resolves entry `index` of the session's main chain and rebuilds the agent on it, keeping
    /// the chain. Does not move the chain's active entry.
    async fn install_main_entry(&mut self, index: usize) -> Result<bool, RuntimeError> {
        let switcher = self.switcher()?;
        let reference = self.models.main_chain.entries[index].clone();
        let (handle, listing) = switcher
            .main(&reference.to_string())
            .await
            .map_err(|e| RuntimeError::caused("could not resolve the model", e))?;
        self.install_handle(handle, listing, None)
    }

    /// Makes `handle` the model of the session, and `chain` its list when it starts a new one.
    fn install_handle(
        &mut self,
        handle: ModelHandle,
        listing: Listing,
        chain: Option<Arc<ModelChain>>,
    ) -> Result<bool, RuntimeError> {
        let previous = std::mem::replace(&mut self.models.main, handle);
        let previous_listing = std::mem::replace(&mut self.models.main_listing, listing);
        if let Err(e) = self.rebuild() {
            self.models.main = previous;
            self.models.main_listing = previous_listing;
            return Err(e);
        }
        if let Some(chain) = chain {
            self.models.main_chain = chain;
        }
        *write(&self.main, "main model") = MainModel {
            handle: self.models.main.clone(),
            chain: self.models.main_chain.clone(),
            listing: self.models.main_listing.clone(),
        };
        self.state
            .agents()
            .set_root_model(self.models.main.reference.to_string());
        let guardian_followed = self.models.guardian_choice == GuardianChoice::MainFallback;
        if guardian_followed {
            let model = GuardianModel::Ready(self.models.main.guardian_scoped());
            self.install_guardian(&model);
            self.models.guardian = Some(model);
        }
        Ok(guardian_followed)
    }

    /// The main model could not serve: moves the session to the next entry of its list that can
    /// serve, rebuilding the agent on it, and warns. The entry becomes the one later turns start
    /// on. `tried` holds the entries this request has already failed on, which are not tried
    /// again. `None` when the list is spent: every other entry failed, failed to resolve, was
    /// skipped under a cost cap, or there is none.
    pub async fn fall_through(
        &mut self,
        class: &str,
        why: Unusable,
        tried: &mut Tried,
    ) -> Option<FellThrough> {
        let list = self.models.main_chain.clone();
        let failed = list.active();
        let from = list.entries[failed].clone();
        let switcher = self.switcher().ok()?;
        for index in tried.order(&list, failed) {
            let to = list.entries[index].clone();
            let resolved = switcher.main(&to.to_string()).await;
            let (handle, listing) = match resolved {
                Ok(resolved) => resolved,
                Err(e) => {
                    self.approver.warn(&format!("skipping {to}: {}", chain(&e)));
                    tried.note(index);
                    continue;
                }
            };
            if self.setup.explicit_budget_cap && !handle.priced() {
                tried.note(index);
                continue;
            }
            if let Err(e) = self.install_handle(handle, listing, None) {
                self.approver.warn(&format!("skipping {to}: {}", chain(&e)));
                tried.note(index);
                continue;
            }
            list.settle(index);
            tried.note(index);
            self.announce_fall_through(&FallThrough {
                agent: crate::tools::gate::ROOT_AGENT,
                subject: list.role.as_deref().unwrap_or("main"),
                chain: &list,
                from: &from,
                to: &to,
                class,
                why,
            });
            return Some(FellThrough { from, to });
        }
        None
    }

    /// Whether the main list has an entry this request has not tried that a failure could move
    /// to.
    pub fn can_fall_through(&self, tried: &Tried) -> bool {
        let list = &self.models.main_chain;
        !tried.remaining(list, list.active()).is_empty()
    }

    /// What to add to a failure when the main model's list has nothing left to fall through to.
    pub fn fall_through_spent(&self) -> Option<String> {
        let list = &self.models.main_chain;
        (list.entries.len() > 1).then(|| format!("every model in {} failed", list.label()))
    }

    /// The models of every configured account, for `/model` and the roles dialog's model
    /// picker. The first call fetches them; later calls fetch only the accounts that failed
    /// before or were not listed yet, so a credential or account added mid-session shows up
    /// while cached successes make no request. The main account's entry always follows the
    /// current listing. With `account`, that account is fetched whether cached or not and only
    /// its listing is returned.
    pub async fn model_listings(
        &mut self,
        account: Option<&str>,
    ) -> Result<Vec<AccountListing>, RuntimeError> {
        let switcher = self.switcher()?;
        let wanted: Option<Vec<String>> = match account {
            Some(name) => Some(vec![name.to_string()]),
            None if self.listings.is_empty() => None,
            None => Some(
                switcher
                    .config
                    .accounts
                    .keys()
                    .filter(|name| {
                        self.listings
                            .iter()
                            .find(|l| l.account == **name)
                            .is_none_or(|l| l.models.is_err())
                    })
                    .cloned()
                    .collect(),
            ),
        };
        let fetched = switcher
            .listings(
                Some((&self.models.main.reference, &self.models.main_listing)),
                wanted.as_deref(),
            )
            .await;
        for listing in fetched {
            match self
                .listings
                .iter_mut()
                .find(|l| l.account == listing.account)
            {
                Some(slot) => *slot = listing,
                None => self.listings.push(listing),
            }
        }
        self.listings.sort_by(|a, b| a.account.cmp(&b.account));
        let main = &self.models.main.reference.account;
        if let Some(slot) = self.listings.iter_mut().find(|l| l.account == *main) {
            slot.models = Ok(self.models.main_listing.models.clone());
            slot.refused = self.models.main_listing.refused.clone();
        }
        Ok(match account {
            Some(name) => self
                .listings
                .iter()
                .filter(|l| l.account == name)
                .cloned()
                .collect(),
            None => self.listings.clone(),
        })
    }

    /// Installs an account the accounts screen added, in the session's configuration and in the
    /// switcher the subagents share. It is listed by the next [`AgentRuntime::model_listings`].
    pub fn account_added(&mut self, name: &str, account: Account) {
        self.config
            .accounts
            .insert(name.to_string(), account.clone());
        if let Some(switcher) = &self.setup.switcher {
            write(switcher, "model switcher")
                .config
                .accounts
                .insert(name.to_string(), account);
        }
    }

    /// Forgets an account the accounts screen removed.
    pub fn account_removed(&mut self, name: &str) {
        self.config.accounts.remove(name);
        if let Some(switcher) = &self.setup.switcher {
            write(switcher, "model switcher")
                .config
                .accounts
                .remove(name);
        }
        self.listings.retain(|l| l.account != name);
    }

    /// Whether the account may be removed: not while the live main model, the live guardian or
    /// the guardian's composition uses it.
    pub fn removable(&self, name: &str) -> Result<(), AccountsError> {
        crate::core::accounts::check_defined_only_in_user_file(&self.config, name)?;
        crate::core::accounts::check_roles_survive(&self.config, name)?;
        let on = |reference: &str| ModelRef::parse(reference).is_some_and(|r| r.account == name);
        if self.models.main.reference.account == name {
            return Err(AccountsError::InUse {
                by: "the main model",
            });
        }
        if on(self.state.guardian().label()) {
            return Err(AccountsError::InUse { by: "the guardian" });
        }
        if self
            .config
            .guardian
            .composition
            .as_ref()
            .is_some_and(|composition| composition.models().iter().any(|model| on(model)))
        {
            return Err(AccountsError::InUse {
                by: "the guardian's composition",
            });
        }
        Ok(())
    }

    /// Brings the session in line with a credential stored, replaced or removed for `name`: its
    /// cached listing is dropped, the main model is rebuilt when it is on the account, and the
    /// guardian is tried again when it is. A missing or invalid credential leaves the guardian
    /// unavailable, which fails closed. Nothing is saved to the settings.
    pub async fn credentials_changed(&mut self, name: &str) -> CredentialEffect {
        self.rebuild_on(name).await
    }

    /// Rebuilds what is built on account `name`: drops its cached listing, rebuilds the main model
    /// when it is on the account, retries the guardian, and builds the guardian composition again
    /// when one of its readers is on it, since that stage is built once at startup.
    async fn rebuild_on(&mut self, name: &str) -> CredentialEffect {
        self.listings.retain(|l| l.account != name);
        let mut effect = CredentialEffect::default();
        if self.models.main.reference.account == name {
            let at = self
                .models
                .main_chain
                .entries
                .iter()
                .position(|entry| *entry == self.models.main.reference)
                .unwrap_or_else(|| self.models.main_chain.active());
            match self.install_main_entry(at).await {
                Ok(_) => effect.main_rebuilt = true,
                Err(e) => effect.main_error = Some(chain(&e)),
            }
        }
        let guardian_on_account = ModelRef::parse(self.state.guardian().label())
            .is_some_and(|reference| reference.account == name);
        if guardian_on_account {
            let (ready, notice) = self.retry_guardian().await.unwrap_or((false, None));
            effect.guardian_ready = Some(ready);
            effect.guardian_notice = notice;
        }
        let composition_on_account =
            self.config
                .guardian
                .composition
                .as_ref()
                .is_some_and(|composition| {
                    composition.models().iter().any(|model| {
                        ModelRef::parse(model).is_some_and(|reference| reference.account == name)
                    })
                });
        if composition_on_account {
            match build_composition(
                &self.config,
                self.guardian_profile,
                &*self.setup.env,
                &self.setup.data_dir,
            ) {
                Ok(stage) => self.state.set_composition(stage),
                Err(e) => {
                    self.state.set_composition(None);
                    self.approver
                        .warn(&format!("the guardian composition is off: {}", chain(&e)));
                }
            }
        }
        effect
    }

    /// Installs `account`, as the user file now defines it, in the session's configuration and in
    /// the switcher the subagents share, and rebuilds the live clients on it.
    pub async fn account_changed(&mut self, name: &str, account: Account) -> CredentialEffect {
        self.account_added(name, account);
        self.rebuild_on(name).await
    }

    /// Asks account `name` for its models, ignoring its `models` list. The account's cached
    /// listing is dropped, so an unfiltered probe never reaches `/model`; the next `/model`
    /// fetches it again.
    pub async fn probe_account(
        &mut self,
        name: &str,
        timeout: std::time::Duration,
    ) -> Result<Probe, RuntimeError> {
        let switcher = self.switcher()?;
        let probe = switcher.probe(name, timeout).await;
        self.listings.retain(|l| l.account != name);
        Ok(probe)
    }

    /// Whether the account may be saved as `after`: the main model, the main list, the guardian,
    /// its composition and the roles must still be offered by it when `models` narrows, and no
    /// background agent may be running, since its client would keep the old endpoint or name.
    pub fn check_edit(&self, name: &str, after: &Account) -> Result<(), AccountsError> {
        let running = self.state.agents().running_ids().len();
        if running > 0 {
            return Err(AccountsError::Invalid(format!(
                "wait for {running} running agent{}",
                if running == 1 { "" } else { "s" }
            )));
        }
        let before = self
            .config
            .accounts
            .get(name)
            .and_then(|a| a.models.as_ref());
        let Some(list) = after.models.as_ref().filter(|list| Some(*list) != before) else {
            return Ok(());
        };
        let dropped =
            |reference: &ModelRef| reference.account == name && !list.contains(&reference.model);
        let dropped_text = |text: &str| ModelRef::parse(text).is_some_and(|r| dropped(&r));
        if dropped(&self.models.main.reference)
            || self.models.main_chain.entries.iter().any(dropped)
        {
            return Err(AccountsError::InUse {
                by: "the main model",
            });
        }
        if dropped_text(self.state.guardian().label()) {
            return Err(AccountsError::InUse { by: "the guardian" });
        }
        if self
            .config
            .guardian
            .composition
            .as_ref()
            .is_some_and(|composition| composition.models().iter().any(|m| dropped_text(m)))
        {
            return Err(AccountsError::InUse {
                by: "the guardian's composition",
            });
        }
        for role in self.setup.roles.names() {
            if self
                .setup
                .roles
                .get(role)
                .into_iter()
                .flatten()
                .any(dropped)
            {
                return Err(AccountsError::InSettings {
                    key: format!("[models.roles] {role}"),
                });
            }
        }
        Ok(())
    }

    /// Rebuilds the guardian on the new name when it is on `from`, drops the old listing and
    /// rebuilds the agent types from the renamed configuration.
    async fn move_guardian_and_types(&mut self, from: &str, to: &str) {
        let rename_ref = |reference: &ModelRef| rename_model_ref(reference, from, to);
        let guardian_label = self.state.guardian().label().to_string();
        if let Some(reference) = ModelRef::parse(&guardian_label).filter(|r| r.account == from) {
            let renamed = rename_ref(&reference).to_string();
            match self.guardian_for(&renamed).await {
                Ok(model) => {
                    self.install_guardian(&model);
                    self.models.guardian = Some(model);
                }
                Err(e) => self.approver.warn(&format!(
                    "the guardian could not move to `{renamed}`: {}",
                    chain(&e)
                )),
            }
        }

        self.listings.retain(|l| l.account != from);
        self.rebuild_agent_types("the rename");
    }

    /// Builds the agent types again from the session's configuration and roles. `after` names
    /// what changed, for the warning when it cannot be done.
    fn rebuild_agent_types(&mut self, after: &str) {
        match build_agent_types_with(
            &self.config,
            &self.extensions.get(),
            &self.setup.roles,
            &self.setup.session_agents,
        ) {
            Ok((types, warnings)) => {
                self.agent_types.set(Arc::new(types));
                for notice in warnings {
                    self.approver.warn(&notice.headline);
                }
            }
            Err(e) => self.approver.warn(&format!(
                "the agent types were not rebuilt after {after}: {}",
                chain(&e)
            )),
        }
    }

    /// Installs `roles` and their `chains` in the switcher the subagents share and in the
    /// session's setup.
    fn install_roles(&mut self, roles: Roles, chains: RoleChains) {
        let (roles, chains) = (Arc::new(roles), Arc::new(chains));
        if let Some(switcher) = &self.setup.switcher {
            write(switcher, "model switcher").set_roles(roles.clone(), chains.clone());
        }
        self.setup.roles = roles;
        self.setup.role_chains = chains;
    }

    /// Moves every live reference from `from` to `to` and rebuilds the clients on the account,
    /// which `account` is as the user file now defines it. There is no alias: the old name is
    /// gone from the session. The session's roles are replaced with fresh ones, since they cannot
    /// be edited in place; an OAuth client is rebuilt so that its token source is the one
    /// registered under the new name.
    pub async fn account_renamed(
        &mut self,
        from: &str,
        to: &str,
        account: Account,
    ) -> CredentialEffect {
        let mut early_error = None;
        let roles_changed = crate::core::accounts::rename_in_config(&mut self.config, from, to);
        self.config.accounts.insert(to.to_string(), account);
        if let Some(switcher) = &self.setup.switcher {
            let mut switcher = write(switcher, "model switcher");
            crate::core::accounts::rename_in_config(&mut switcher.config, from, to);
            switcher
                .config
                .accounts
                .insert(to.to_string(), self.config.accounts[to].clone());
        }
        match Roles::from_config(&self.config) {
            Ok(roles) => self.install_roles(roles, RoleChains::default()),
            Err(e) => early_error = Some(chain(&e)),
        }

        let rename_ref = |reference: &ModelRef| rename_model_ref(reference, from, to);
        let old_chain = self.models.main_chain.clone();
        if old_chain.entries.iter().any(|entry| entry.account == from) {
            let renamed = ModelChain::new(
                old_chain.role.clone(),
                old_chain.entries.iter().map(rename_ref).collect(),
            );
            renamed.settle(old_chain.active());
            self.models.main_chain = Arc::new(renamed);
        }
        self.models.main.reference = rename_ref(&self.models.main.reference);
        *write(&self.main, "main model") = MainModel {
            handle: self.models.main.clone(),
            chain: self.models.main_chain.clone(),
            listing: self.models.main_listing.clone(),
        };
        self.state
            .agents()
            .set_root_model(self.models.main.reference.to_string());

        self.move_guardian_and_types(from, to).await;

        let mut effect = self.rebuild_on(to).await;
        if roles_changed && !effect.main_rebuilt {
            // The advisor tool and the system prompt's roles text are fixed at build.
            if let Err(e) = self.rebuild() {
                effect.main_error.get_or_insert_with(|| chain(&e));
            }
        }
        if let Some(error) = early_error {
            effect.main_error.get_or_insert(error);
        }
        effect
    }

    /// Whether `change` may be saved in this session: every check of the roles editor, and
    /// the session's own refusal of removing the role its main chain is on. Returns the
    /// validated roles, which [`AgentRuntime::roles_changed`] installs.
    pub fn check_role_change(
        &self,
        user_main: &UserMain,
        change: &RoleChange,
    ) -> Result<Roles, RolesError> {
        let extensions = self.extensions.get();
        let roles =
            crate::core::roles::check(&self.config, user_main, &extensions.agent_types, change)?;
        if let RoleChange::Remove { name } = change
            && self.models.main_chain.role.as_deref() == Some(name.as_str())
        {
            return Err(RolesError::refused(format!(
                "the session runs on `{name}`; switch with /model first"
            )));
        }
        Ok(roles)
    }

    /// Brings the session in line with a role change already saved to the user file: the shared
    /// chains keep the entry they serve when it survives, the main chain follows an edited role
    /// it is on, the agent types are rebuilt, and a rebuild refreshes the `advisor` tool and the
    /// role listings of the `agent` and `models` tools. `roles` is what
    /// [`AgentRuntime::check_role_change`] returned for `change`. Running subagents keep the
    /// chain they started with.
    pub async fn roles_changed(&mut self, change: &RoleChange, roles: Roles) -> RolesEffect {
        use crate::core::model_roles::ADVISOR_ROLE;
        let mut effect = RolesEffect::default();
        let advisor_before = self.setup.roles.contains(ADVISOR_ROLE);
        change.apply(&mut self.config);
        if let Some(switcher) = &self.setup.switcher {
            change.apply(&mut write(switcher, "model switcher").config);
        }
        let chains = self.setup.role_chains.rebased(&roles, change);
        self.install_roles(roles, chains);

        let mut rebuilt = false;
        if let Some(on) = self.models.main_chain.role.clone() {
            let target = match change {
                RoleChange::Rename { from, to } if *from == on => to.clone(),
                _ => on,
            };
            let renamed = Some(&target) != self.models.main_chain.role.as_ref();
            if let Some(list) = self.setup.roles.get(&target).map(<[ModelRef]>::to_vec)
                && (renamed || list != self.models.main_chain.entries)
            {
                let serving = self.models.main.reference.clone();
                match list.iter().position(|entry| *entry == serving) {
                    Some(at) => {
                        let kept = ModelChain::new(Some(target), list);
                        kept.settle(at);
                        self.models.main_chain = Arc::new(kept);
                        *write(&self.main, "main model") = MainModel {
                            handle: self.models.main.clone(),
                            chain: self.models.main_chain.clone(),
                            listing: self.models.main_listing.clone(),
                        };
                    }
                    None => match self.install_main_chain(&target).await {
                        Ok(followed) => {
                            rebuilt = true;
                            effect.guardian_followed = followed;
                            effect.main_switched = Some(self.models.main.reference.clone());
                        }
                        Err(e) => effect.main_error = Some(chain(&e)),
                    },
                }
            }
        }

        self.rebuild_agent_types("the role change");
        if !rebuilt && let Err(e) = self.rebuild() {
            effect.main_error.get_or_insert_with(|| chain(&e));
        }
        let advisor_after = self.setup.roles.contains(ADVISOR_ROLE);
        if !advisor_after {
            // A rebuild only registers tools, so the one it no longer builds is dropped here.
            self.tool_server.remove_tool(
                <crate::tools::advisor_tool::AdvisorTool as rig_core::tool::Tool>::NAME,
            );
        }
        if advisor_before != advisor_after {
            effect.advisor = Some(advisor_after);
        }
        effect.running_subagents = self.state.agents().running_ids().len();
        effect
    }

    /// Pins the guardian to `model` and saves it as `[guardian] model`, or removes the key when
    /// `None` so the guardian returns to the validated default, else the main model. An account
    /// with no credential gives an unavailable guardian rather than an error, which the next
    /// adjudication reports.
    pub async fn set_guardian_choice(
        &mut self,
        model: Option<&str>,
    ) -> Result<Switched, RuntimeError> {
        let (model, choice) = match model {
            Some(text) => (self.guardian_for(text).await?, GuardianChoice::Pinned),
            None => {
                let switcher = self.switcher()?;
                let main = self.models.main.reference.clone();
                let default = switcher
                    .guardian_default(&main, &self.models.main_listing.models)
                    .await;
                match default {
                    Some(handle) => (GuardianModel::Ready(handle), GuardianChoice::Default),
                    None => (
                        GuardianModel::Ready(self.models.main.guardian_scoped()),
                        GuardianChoice::MainFallback,
                    ),
                }
            }
        };
        self.install_guardian(&model);
        let reference = model.reference().to_string();
        self.models.guardian = Some(model);
        self.models.guardian_choice = choice;
        let pinned = choice == GuardianChoice::Pinned;
        let persist_error = self
            .persist(|path| {
                if pinned {
                    user_config::set_guardian_model(path, &reference)
                } else {
                    user_config::clear_guardian_model(path).map(|_| ())
                }
            })
            .map(|e| chain(&e));
        Ok(Switched {
            reference,
            guardian_followed: false,
            persist_error,
            facts_notice: None,
            session_only: None,
        })
    }

    /// The `Some` form of [`set_guardian_choice`](Self::set_guardian_choice), kept for SDK
    /// callers.
    pub async fn set_guardian_model(&mut self, text: &str) -> Result<Switched, RuntimeError> {
        self.set_guardian_choice(Some(text)).await
    }

    /// Tries the guardian model again, for when its credential has appeared since startup.
    /// Returns whether it can be asked now, and the facts warning of the model it installed.
    pub async fn retry_guardian(&self) -> Result<(bool, Option<String>), RuntimeError> {
        let current = self.state.guardian();
        let model = self.guardian_for(current.label()).await?;
        self.install_guardian(&model);
        Ok(match &model {
            GuardianModel::Ready(handle) => (true, handle.facts_notice.clone()),
            _ => (false, None),
        })
    }

    /// The "pick another" answer to an unavailable guardian: switches the guardian and, when it
    /// can be asked, saves it as `[guardian] model`. `None` when the pick is unavailable too,
    /// which is not saved so the next session does not open on it.
    ///
    /// It takes `&self` because it answers a prompt raised mid-turn, so the runtime's own record
    /// of the guardian is not updated; the live guardian is the gate state's.
    pub async fn use_guardian(&self, text: &str) -> Result<Option<Switched>, RuntimeError> {
        let model = self.guardian_for(text).await?;
        self.install_guardian(&model);
        let GuardianModel::Ready(handle) = &model else {
            return Ok(None);
        };
        let facts_notice = handle.facts_notice.clone();
        let reference = model.reference().to_string();
        let persist_error = self
            .persist(|path| user_config::set_guardian_model(path, &reference))
            .map(|e| chain(&e));
        Ok(Some(Switched {
            reference,
            guardian_followed: false,
            persist_error,
            facts_notice,
            session_only: None,
        }))
    }

    /// The models the role a usage pause is for could move to, on other accounts, for the human
    /// to switch to. Empty for a pause on an account this session's main and guardian models
    /// are not on, such as a subagent's own.
    pub fn usage_switch_candidates(
        &self,
        info: &crate::core::usage_pause::PauseInfo,
    ) -> Vec<ModelRef> {
        use crate::core::quota::UsageRole;
        let from = |account: &str, model: &String| ModelRef {
            account: account.to_string(),
            model: model.clone(),
        };
        match info.role {
            UsageRole::Guardian => self
                .guardian_candidates()
                .into_iter()
                .filter(|reference| reference.account != info.account)
                .collect(),
            UsageRole::Main if self.models.main.reference.account == info.account => {
                // The models `/model` lists, from what it last fetched, then any an account
                // names explicitly that the fetch did not reach.
                let mut out: Vec<ModelRef> = self
                    .listings
                    .iter()
                    .filter(|l| l.account != info.account)
                    .flat_map(|l| l.models.iter().flatten().map(|m| from(&l.account, m)))
                    .collect();
                for (name, account) in &self.config.accounts {
                    if *name == info.account {
                        continue;
                    }
                    for model in account.models.iter().flatten() {
                        let reference = from(name, model);
                        if !out.contains(&reference) {
                            out.push(reference);
                        }
                    }
                }
                out
            }
            UsageRole::Main => Vec::new(),
        }
    }

    /// Moves the main model to `text` for the live session after the human chose to leave a
    /// spent account, without saving anything.
    pub async fn use_main_after_usage_limit(&mut self, text: &str) -> Result<(), RuntimeError> {
        self.install_main_chain(text).await.map(|_| ())
    }

    /// Guardian models to offer in place of an unavailable one.
    pub fn guardian_candidates(&self) -> Vec<ModelRef> {
        self.switcher().map_or_else(
            |_| Vec::new(),
            |switcher| {
                switcher.candidates(
                    &self.models.main.reference,
                    &self.models.main_listing.models,
                )
            },
        )
    }
}

#[cfg(test)]
mod reaches_main_tests {
    use super::reaches_main;
    use std::collections::BTreeMap;

    #[test]
    fn a_role_listing_main_would_loop_when_saved_as_the_main_model() {
        let roles = BTreeMap::from([
            (
                "thinking".to_string(),
                vec!["$main".to_string(), "b/y".to_string()],
            ),
            ("plain".to_string(), vec!["b/y".to_string()]),
            ("outer".to_string(), vec!["thinking".to_string()]),
        ]);
        assert!(reaches_main(&roles, "main"));
        assert!(reaches_main(&roles, "thinking"));
        assert!(reaches_main(&roles, "outer"));
        assert!(!reaches_main(&roles, "plain"));
    }
}
