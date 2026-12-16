use std::collections::VecDeque;

use crate::accounts_screen::{
    AccountsKey, AccountsScreen, Outcome, Secret, log_out_summary, sign_in_failure,
    stored_key_summary,
};
use crate::ui::actions::Deferral;
use crate::{Action, App, Command, Ui};
use fontaine_sdk::core::accounts::{self, AccountsError, ExternalCheckError, NewAccount};
use fontaine_sdk::core::agent::AgentRuntime;
use tokio::sync::mpsc::unbounded_channel;

/// Queues a dialog request for the idle loop. A cancel takes the sign-in it cancels out of the
/// queue, so a sign-in the human already backed out of never starts.
pub(crate) fn queue_accounts_request(queue: &mut VecDeque<AccountsKey>, request: AccountsKey) {
    if request == AccountsKey::CancelSignIn {
        if let Some(at) = queue
            .iter()
            .rposition(|r| matches!(r, AccountsKey::SignIn(_)))
        {
            queue.remove(at);
        }
        return;
    }
    queue.push_back(request);
}

/// Whether `action` drops the sign-in under way. The sign-in loop asks this before
/// `common_action`, which under `Queue` files every provider request, a cancel included.
pub(crate) fn ends_sign_in(action: &Action) -> bool {
    matches!(
        action,
        Action::Accounts(AccountsKey::CancelSignIn) | Action::Interrupt
    )
}

impl<R: FnMut(&mut App)> Ui<R> {
    /// `/login [account]`: opens the accounts screen, on an account's log-in when one is named.
    pub(crate) async fn login(&mut self, runtime: &mut AgentRuntime, target: &str) {
        self.open_accounts(runtime, Some(target).filter(|t| !t.is_empty()))
            .await;
    }

    /// Opens the accounts screen on the list, or on `target`'s log-in.
    pub(crate) async fn open_accounts(&mut self, runtime: &mut AgentRuntime, target: Option<&str>) {
        let Some(rows) = self.account_rows(runtime) else {
            return;
        };
        let (dialog, request) = AccountsScreen::new(rows, target);
        self.app.accounts = Some(dialog);
        self.accounts_request(runtime, request).await;
        self.load_selected_detail(runtime).await;
    }

    /// `/accounts [account]`: the screen on the account's detail when one is named.
    pub(crate) async fn show_accounts(&mut self, runtime: &mut AgentRuntime, target: &str) {
        let Some(rows) = self.account_rows(runtime) else {
            return;
        };
        let (mut dialog, _) = AccountsScreen::new(rows, None);
        let request = if target.is_empty() {
            AccountsKey::None
        } else {
            dialog.show_account(target)
        };
        self.app.accounts = Some(dialog);
        self.accounts_request(runtime, request).await;
        self.load_selected_detail(runtime).await;
    }

    /// `/logout [account]`: the screen on the log-out question of the account, or on the list.
    pub(crate) async fn start_logout(&mut self, runtime: &mut AgentRuntime, target: &str) {
        let Some(rows) = self.account_rows(runtime) else {
            return;
        };
        let (mut dialog, _) = AccountsScreen::new(rows, None);
        if !target.is_empty() {
            dialog.start_log_out(target);
        }
        self.app.accounts = Some(dialog);
        self.load_selected_detail(runtime).await;
    }

    /// Reads the detail of the selected account when the screen has none for it yet.
    async fn load_selected_detail(&mut self, runtime: &mut AgentRuntime) {
        let request = self
            .app
            .accounts
            .as_ref()
            .and_then(AccountsScreen::wanted_detail);
        if let Some(request) = request {
            self.accounts_request(runtime, request).await;
        }
    }

    fn account_rows(&mut self, runtime: &AgentRuntime) -> Option<Vec<accounts::AccountRow>> {
        match accounts::rows(&runtime.config, &self.data_dir, &*self.env) {
            Ok(rows) => Some(rows),
            Err(e) => {
                self.app.transcript.error(format!(
                    "cannot list the accounts: {}",
                    fontaine_sdk::tools::error_chain::chain(&e)
                ));
                None
            }
        }
    }

    pub(crate) fn queue_accounts(&mut self, request: AccountsKey) {
        queue_accounts_request(&mut self.pending_accounts, request);
    }

    /// Gives the dialog a result; what it asks for next comes back.
    fn tell_dialog(&mut self, outcome: Outcome) -> AccountsKey {
        self.app
            .accounts
            .as_mut()
            .map_or(AccountsKey::None, |dialog| dialog.finish(outcome))
    }

    fn refresh_rows(&mut self, runtime: &AgentRuntime) {
        if let Some(rows) = self.account_rows(runtime) {
            self.tell_dialog(Outcome::Rows(rows));
        }
    }

    /// Carries out what the dialog asked for, and what its answer asks for in turn.
    pub(crate) async fn accounts_request(
        &mut self,
        runtime: &mut AgentRuntime,
        mut request: AccountsKey,
    ) {
        loop {
            if self.quitting() {
                return;
            }
            let next = match request {
                AccountsKey::None | AccountsKey::Close | AccountsKey::CancelSignIn => return,
                AccountsKey::Add(new) => self.add_account(runtime, &new),
                AccountsKey::StoreKey { account, key } => {
                    self.store_key(runtime, &account, key).await
                }
                AccountsKey::SignIn(account) => self.sign_in(runtime, &account).await,
                AccountsKey::ExternalCheck(account) => {
                    self.external_check(runtime, &account, true).await
                }
                AccountsKey::ExternalLogin(account) => self.external_login(runtime, &account).await,
                AccountsKey::LogOut(account) => self.log_out(runtime, &account).await,
                AccountsKey::Remove(account) => self.remove_account(runtime, &account),
                AccountsKey::PickModel(account) => {
                    self.app.accounts = None;
                    self.open_model_picker(runtime, Some(&account)).await;
                    return;
                }
                AccountsKey::LoadDetail(account) => self.load_detail(runtime, &account),
                AccountsKey::SetField {
                    account,
                    key,
                    value,
                } => self.set_field(runtime, &account, key, value).await,
                AccountsKey::SetClientIdentity { account, identity } => {
                    self.set_client_identity(runtime, &account, identity).await
                }
                AccountsKey::SetTable {
                    account,
                    key,
                    table,
                } => self.set_table(runtime, &account, key, table).await,
                AccountsKey::SetModels { account, models } => {
                    self.set_models(runtime, &account, models).await
                }
                AccountsKey::Rename { from, to } => self.rename_account(runtime, &from, &to).await,
                AccountsKey::Probe(account) | AccountsKey::OpenModels(account) => {
                    self.probe(runtime, &account).await
                }
            };
            if next == AccountsKey::None {
                return;
            }
            request = next;
        }
    }

    fn failed(&mut self, error: &(dyn std::error::Error + 'static)) -> AccountsKey {
        self.tell_dialog(Outcome::Failed(fontaine_sdk::tools::error_chain::chain(
            error,
        )))
    }

    fn add_account(&mut self, runtime: &mut AgentRuntime, new: &NewAccount) -> AccountsKey {
        let Some(user_file) = self.user_config.clone() else {
            return self.tell_dialog(Outcome::Failed(
                "there is no user settings file to add the account to".to_string(),
            ));
        };
        match accounts::add(&user_file, &self.data_dir, new, &runtime.config) {
            Ok(account) => {
                runtime.account_added(&new.name, account);
                self.app.transcript.notice(format!(
                    "added account `{}` to {}",
                    new.name,
                    user_file.display()
                ));
                self.refresh_rows(runtime);
                self.tell_dialog(Outcome::Added {
                    account: new.name.clone(),
                })
            }
            Err(e) => self.failed(&e),
        }
    }

    /// What a changed credential did to the session, as text to append to the summary line.
    async fn credential_effects(
        &mut self,
        runtime: &mut AgentRuntime,
        account: &str,
        logged_out: bool,
    ) -> String {
        let effect = runtime.credentials_changed(account).await;
        self.describe_effect(runtime, effect, logged_out)
    }

    /// What a rebuild did to the session, as text to append to a summary line.
    fn describe_effect(
        &mut self,
        runtime: &AgentRuntime,
        effect: fontaine_sdk::core::agent::CredentialEffect,
        logged_out: bool,
    ) -> String {
        let mut text = String::new();
        if effect.main_rebuilt {
            text.push_str(if logged_out {
                "; the main model was rebuilt without the stored credential"
            } else {
                "; the main model now uses it"
            });
        }
        if let Some(why) = effect.main_error {
            text.push_str(&format!(
                "; the main model keeps the credential it started with until you switch models or restart ({why})"
            ));
        }
        match effect.guardian_ready {
            Some(true) => text.push_str("; the guardian is ready"),
            Some(false) => text.push_str(
                "; the guardian is unavailable, so calls that need it are denied until it has a credential",
            ),
            None => {}
        }
        // A guardian that is the main model was announced with it.
        let guardian_is_main =
            runtime.state.guardian().label() == runtime.models.main.reference.to_string();
        if let Some(notice) = effect.guardian_notice.filter(|_| !guardian_is_main) {
            self.app.transcript.warning(notice, None);
        }
        text
    }

    async fn store_key(
        &mut self,
        runtime: &mut AgentRuntime,
        account: &str,
        key: Secret,
    ) -> AccountsKey {
        let stored = accounts::store_key(&self.data_dir, account, key.expose());
        drop(key);
        if let Err(e) = stored {
            return self.failed(&e);
        }
        let effects = self.credential_effects(runtime, account, false).await;
        let api_key_env = runtime
            .config
            .accounts
            .get(account)
            .and_then(|a| a.api_key_env.as_deref());
        let summary = stored_key_summary(account, &effects, api_key_env);
        self.finish_login(runtime, account, summary)
    }

    fn finish_login(
        &mut self,
        runtime: &AgentRuntime,
        account: &str,
        summary: String,
    ) -> AccountsKey {
        self.app.transcript.notice(summary.clone());
        self.refresh_rows(runtime);
        self.tell_dialog(Outcome::LoggedIn {
            account: account.to_string(),
            summary,
        })
    }

    /// Signs in while still serving keys and prompts: Esc in the dialog drops the sign-in.
    async fn sign_in(&mut self, runtime: &mut AgentRuntime, name: &str) -> AccountsKey {
        let Some(account) = runtime.config.accounts.get(name).cloned() else {
            return self.tell_dialog(Outcome::Failed(format!("unknown account `{name}`")));
        };
        let network = match fontaine_sdk::core::models::account_network(&runtime.config, name) {
            Ok(network) => network,
            Err(reason) => return self.tell_dialog(Outcome::Failed(reason)),
        };
        let (steps_tx, mut steps) = unbounded_channel();
        let progress = move |step| {
            let _ = steps_tx.send(step);
        };
        let data_dir = self.data_dir.clone();
        let result = {
            let mut run = Box::pin(accounts::sign_in(
                name, &account, &data_dir, &network, &progress,
            ));
            loop {
                self.draw(runtime);
                // A device's mode change leaves AFK from inside the sign-in's wake.
                self.review_afk_exits(runtime).await;
                tokio::select! {
                    biased;
                    result = &mut run => break Some(result),
                    Some(step) = steps.recv() => self.sign_in_step(step),
                    input = self.input.recv() => match input {
                        None => break None,
                        Some(input) => {
                            let action = self.act_on(runtime, input);
                            if ends_sign_in(&action) {
                                break None;
                            }
                            let Some(action) = self
                                .common_action(runtime, action, Deferral::Queue, true)
                                .await
                            else {
                                continue;
                            };
                            match action {
                                // Leaving is not a cancelled sign-in: the session is over, and the
                                // idle loop that called this sees the latch.
                                Action::Quit => break None,
                                Action::Command { command: Command::Exit, .. } => {
                                    self.request_quit(runtime);
                                    break None;
                                }
                                // No turn ends here to review AFK exits later, so review them at once.
                                Action::CycleMode => {
                                    self.cycle_mode(runtime, false);
                                    self.review_afk_exits(runtime).await;
                                }
                                // A turn or a sign-in is under way, so a rewind cannot start: the picker closes.
                                Action::SelectRewind(_) => self.app.rewind = None,
                                Action::OpenRewind | Action::Rewind { .. } => {}
                                Action::RetryDenied(_)
                                | Action::Guardian(_)
                                | Action::UsagePause(_)
                                | Action::KillAgent(_)
                                | Action::MessageAgent { .. }
                                | Action::KillJob(_)
                                | Action::PickModel(..)
                                | Action::ResumeSession(_)
                                | Action::Accounts(_)
                                | Action::Config(_)
                                | Action::OpenPicker(_)
                                | Action::OpenAccounts
                                | Action::Roles(_)
                                | Action::OpenRoles
                                | Action::Server(_)
                                | Action::None
                                | Action::CopyTicket
                                | Action::Submit(..)
                                | Action::AttachClipboard
                                | Action::Queue(_)
                                | Action::Command { .. }
                                | Action::EditQueued
                                | Action::Shell(_)
                                | Action::GuardianOff(_)
                                | Action::Pairing(_)
                                | Action::Bug(_)
                                | Action::AfkReview(_)
                                | Action::SkillTrust(_)
                                | Action::PluginApprove(_)
                                | Action::SetupReview(_)
                                | Action::SetupComposition(_)
                                | Action::CancelWakeup
                                | Action::Interrupt => {}
                            }
                        }
                    },
                    Some(prompt) = self.prompts.recv() => self.on_prompt(Some(runtime), prompt),
                    Some(first) = self.agent_events.recv() => self.on_agent_events(runtime, first),
                }
            }
        };
        while let Ok(step) = steps.try_recv() {
            self.sign_in_step(step);
        }
        match result {
            Some(Ok(summary)) => {
                let mut summary = summary;
                summary.push_str(&self.credential_effects(runtime, name, false).await);
                self.finish_login(runtime, name, summary)
            }
            Some(Err(e)) => self.tell_dialog(Outcome::Failed(sign_in_failure(e))),
            None => {
                if let Some(dialog) = self.app.accounts.as_mut() {
                    dialog.cancel_sign_in();
                }
                if !self.quitting() {
                    self.app.transcript.notice("sign-in cancelled");
                }
                AccountsKey::None
            }
        }
    }

    /// `/login` on an account whose login an external program owns: the program's checks, then
    /// the model picker. When nobody is signed in and `offer` is set, the dialog offers to run
    /// the program's own login, which `external_login` carries out and checks again with no
    /// second offer.
    async fn external_check(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
        offer: bool,
    ) -> AccountsKey {
        let Some(account) = runtime.config.accounts.get(name).cloned() else {
            return self.tell_dialog(Outcome::Failed(format!("unknown account `{name}`")));
        };
        let network = match fontaine_sdk::core::models::account_network(&runtime.config, name) {
            Ok(network) => network,
            Err(reason) => return self.tell_dialog(Outcome::Failed(reason)),
        };
        self.draw(runtime);
        let checked =
            accounts::external_check(name, &account, &self.data_dir, &network, self.env.clone())
                .await;
        match checked {
            Ok(mut summary) => {
                summary.push_str(&self.credential_effects(runtime, name, false).await);
                self.app.transcript.notice(summary.clone());
                self.refresh_rows(runtime);
                self.tell_dialog(Outcome::LoggedIn {
                    account: name.to_string(),
                    summary,
                });
                AccountsKey::PickModel(name.to_string())
            }
            Err(e) => {
                let text = e.to_string();
                self.tell_dialog(match e {
                    ExternalCheckError::NotSignedIn { login, .. } if offer => Outcome::OfferLogin {
                        account: name.to_string(),
                        login: login.display,
                        reason: format!("{text}; `/login {name}` offers to sign in"),
                    },
                    ExternalCheckError::NotSignedIn { .. } => Outcome::Failed(format!(
                        "{text}; the login ended without signing `{name}` in"
                    )),
                    ExternalCheckError::Failed(_) => Outcome::Failed(text),
                })
            }
        }
    }

    /// Hands the terminal to the account's own login, then checks again: the exit status is
    /// reported but never trusted, because the program's own answer decides.
    async fn external_login(&mut self, runtime: &mut AgentRuntime, name: &str) -> AccountsKey {
        let Some(login) = runtime
            .config
            .accounts
            .get(name)
            .and_then(|account| account.kind.provider().external_login(account, &self.env))
        else {
            return self.tell_dialog(Outcome::Failed(format!(
                "`{name}` has no login Fontaine can run"
            )));
        };
        let mut command = login.command();
        let mut outcome = None;
        (self.suspend)(&mut || outcome = Some(command.status()));
        match outcome {
            Some(Ok(status)) if status.success() => {}
            Some(Ok(status)) => self
                .app
                .transcript
                .error(format!("`{}` ended with {status}", login.display)),
            Some(Err(e)) => self.app.transcript.error(format!(
                "could not run `{}`: {}",
                login.display,
                fontaine_sdk::tools::error_chain::chain(&e)
            )),
            None => {}
        }
        self.external_check(runtime, name, false).await
    }

    fn sign_in_step(&mut self, step: accounts::SignInStep) {
        if let accounts::SignInStep::Warning(text) = &step {
            self.app.transcript.notice(text.clone());
        }
        self.tell_dialog(Outcome::Step(step));
    }

    async fn log_out(&mut self, runtime: &mut AgentRuntime, account: &str) -> AccountsKey {
        if runtime.config.accounts.get(account).is_some_and(|a| {
            a.kind.provider().credential()
                == fontaine_sdk::core::providers::CredentialPolicy::ExternalCli
        }) {
            let summary = accounts::external_log_out_summary(account);
            self.app.transcript.notice(summary.clone());
            return self.tell_dialog(Outcome::Done(summary));
        }
        let removed = match accounts::log_out(&self.data_dir, account) {
            Ok(removed) => removed,
            Err(e) => return self.failed(&e),
        };
        let mut summary = log_out_summary(account, removed);
        summary.push_str(&self.credential_effects(runtime, account, true).await);
        self.app.transcript.notice(summary.clone());
        self.refresh_rows(runtime);
        self.tell_dialog(Outcome::Done(summary))
    }

    fn live_uses(runtime: &AgentRuntime, account: &str) -> Vec<String> {
        let mut uses = Vec::new();
        if runtime.models.main.reference.account == account {
            uses.push(format!(
                "the main model ({})",
                runtime.models.main.reference
            ));
        }
        let guardian = runtime.state.guardian().label().to_string();
        if fontaine_sdk::core::models::ModelRef::parse(&guardian)
            .is_some_and(|reference| reference.account == account)
        {
            uses.push(format!("the guardian ({guardian})"));
        }
        uses
    }

    fn load_detail(&mut self, runtime: &AgentRuntime, account: &str) -> AccountsKey {
        let Some(user_file) = self.user_config.clone() else {
            return self.tell_dialog(Outcome::Failed(
                "there is no user settings file to read the account from".to_string(),
            ));
        };
        match accounts::detail(
            &runtime.config,
            &user_file,
            &self.data_dir,
            &*self.env,
            account,
            &Self::live_uses(runtime, account),
        ) {
            Ok(detail) => self.tell_dialog(Outcome::Detail(Box::new(detail))),
            Err(e) => self.failed(&e),
        }
    }

    /// Installs an account the user file now defines differently and rebuilds the live clients
    /// on it, then reports.
    async fn installed(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
        account: fontaine_sdk::core::config::Account,
        said: String,
    ) -> AccountsKey {
        let effect = runtime.account_changed(name, account).await;
        let mut text = said;
        text.push_str(&self.describe_effect(runtime, effect, false));
        self.app.transcript.notice(text);
        self.refresh_rows(runtime);
        self.load_detail(runtime, name)
    }

    fn check_edit(
        &mut self,
        runtime: &AgentRuntime,
        name: &str,
        change: impl FnOnce(&mut fontaine_sdk::core::config::Account),
    ) -> Result<(), Box<AccountsKey>> {
        let Some(mut after) = runtime.config.accounts.get(name).cloned() else {
            return Err(Box::new(
                self.tell_dialog(Outcome::Failed(format!("unknown account `{name}`"))),
            ));
        };
        change(&mut after);
        runtime
            .check_edit(name, &after)
            .map_err(|e| Box::new(self.failed(&e)))
    }

    fn user_file_for(&mut self, what: &str) -> Result<std::path::PathBuf, Box<AccountsKey>> {
        self.user_config.clone().ok_or_else(|| {
            Box::new(self.tell_dialog(Outcome::Failed(format!(
                "there is no user settings file to {what}"
            ))))
        })
    }

    async fn set_field(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
        key: &'static str,
        value: Option<toml_edit::Value>,
    ) -> AccountsKey {
        let user_file = match self.user_file_for("save the change to") {
            Ok(file) => file,
            Err(next) => return *next,
        };
        let rebuilds =
            fontaine_sdk::core::account_fields::find(key).is_some_and(|row| row.rebuilds_clients);
        if rebuilds && let Err(next) = self.check_edit(runtime, name, |_| {}) {
            return *next;
        }
        let had_credential = key == "base_url"
            && fontaine_sdk::core::credentials::has_entry(&self.data_dir, name).unwrap_or(false);
        match accounts::set_field(
            &user_file,
            &self.data_dir,
            name,
            key,
            value,
            &runtime.config,
        ) {
            Ok(account) => {
                let mut said = format!("`{name}`: {key} saved");
                if had_credential
                    && !fontaine_sdk::core::credentials::has_entry(&self.data_dir, name)
                        .unwrap_or(true)
                {
                    said.push_str("; the stored key was removed, log in again");
                }
                self.installed(runtime, name, account, said).await
            }
            Err(e) => self.failed(&e),
        }
    }

    async fn set_client_identity(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
        identity: Option<(String, String)>,
    ) -> AccountsKey {
        let user_file = match self.user_file_for("save the change to") {
            Ok(file) => file,
            Err(next) => return *next,
        };
        if let Err(next) = self.check_edit(runtime, name, |_| {}) {
            return *next;
        }
        match accounts::set_client_identity(&user_file, name, identity, &runtime.config) {
            Ok(account) => {
                self.installed(
                    runtime,
                    name,
                    account,
                    format!("`{name}`: client_cert and client_key saved"),
                )
                .await
            }
            Err(e) => self.failed(&e),
        }
    }

    async fn set_table(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
        key: &'static str,
        table: toml_edit::Table,
    ) -> AccountsKey {
        let user_file = match self.user_file_for("save the change to") {
            Ok(file) => file,
            Err(next) => return *next,
        };
        if let Err(next) = self.check_edit(runtime, name, |_| {}) {
            return *next;
        }
        match accounts::set_table(&user_file, name, key, table, &runtime.config) {
            Ok(account) => {
                self.installed(runtime, name, account, format!("`{name}`: {key} saved"))
                    .await
            }
            Err(e) => self.failed(&e),
        }
    }

    async fn set_models(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
        models: Option<Vec<String>>,
    ) -> AccountsKey {
        let user_file = match self.user_file_for("save the change to") {
            Ok(file) => file,
            Err(next) => return *next,
        };
        let wanted = models.clone();
        if let Err(next) = self.check_edit(runtime, name, |account| account.models = wanted) {
            return *next;
        }
        match accounts::set_models(&user_file, name, models.clone(), &runtime.config) {
            Ok(account) => {
                let said = match &models {
                    Some(list) => format!("`{name}`: models limited to {}", list.join(", ")),
                    None => {
                        format!("`{name}`: models list removed; every model the provider lists")
                    }
                };
                self.installed(runtime, name, account, said).await
            }
            Err(e) => self.failed(&e),
        }
    }

    async fn rename_account(
        &mut self,
        runtime: &mut AgentRuntime,
        from: &str,
        to: &str,
    ) -> AccountsKey {
        let user_file = match self.user_file_for("rename the account in") {
            Ok(file) => file,
            Err(next) => return *next,
        };
        if let Err(next) = self.check_edit(runtime, from, |_| {}) {
            return *next;
        }
        let user_agents = accounts::user_agent_models(&runtime.extensions().agent_types);
        let renamed = match accounts::rename(
            &user_file,
            &self.data_dir,
            from,
            to,
            &runtime.config,
            &user_agents,
        ) {
            Ok(renamed) => renamed,
            Err(e) => return self.failed(&e),
        };
        let effect = runtime.account_renamed(from, to, renamed.account).await;
        if let Some(problem) = self.recent.rename_account(from, to) {
            self.app.transcript.warning(problem, None);
        }
        let mut said = format!(
            "renamed account `{from}` to `{to}` ({} setting{} rewritten{})",
            renamed.rewritten.len(),
            if renamed.rewritten.len() == 1 {
                ""
            } else {
                "s"
            },
            if renamed.credential_moved {
                "; the stored key moved"
            } else {
                ""
            }
        );
        said.push_str(&self.describe_effect(runtime, effect, false));
        self.app.transcript.notice(said);
        if let Some(e) = renamed.old_entry_kept {
            self.app.transcript.warning(
                format!(
                    "renamed; the old name's stored copy could not be removed: {}",
                    fontaine_sdk::tools::error_chain::chain(&e)
                ),
                None,
            );
        }
        self.refresh_rows(runtime);
        self.tell_dialog(Outcome::Renamed {
            from: from.to_string(),
            to: to.to_string(),
        })
    }

    async fn probe(&mut self, runtime: &mut AgentRuntime, name: &str) -> AccountsKey {
        self.draw(runtime);
        match runtime
            .probe_account(name, fontaine_sdk::core::models::LISTING_TIMEOUT)
            .await
        {
            Ok(probe) => self.tell_dialog(Outcome::Listed {
                account: name.to_string(),
                probe,
            }),
            Err(e) => self.failed(&e),
        }
    }

    fn remove_account(&mut self, runtime: &mut AgentRuntime, account: &str) -> AccountsKey {
        if let Err(e) = runtime.removable(account) {
            return self.failed(&e);
        }
        let Some(user_file) = self.user_config.clone() else {
            return self.tell_dialog(Outcome::Failed(
                "there is no user settings file to remove the account from".to_string(),
            ));
        };
        match accounts::remove(&user_file, &self.data_dir, account) {
            Ok(()) => {}
            Err(e @ AccountsError::CredentialKept { .. }) => {
                runtime.account_removed(account);
                self.refresh_rows(runtime);
                return self.failed(&e);
            }
            Err(e) => return self.failed(&e),
        }
        runtime.account_removed(account);
        self.app
            .transcript
            .notice(format!("removed account `{account}`"));
        self.refresh_rows(runtime);
        self.tell_dialog(Outcome::Done(format!("removed account `{account}`")))
    }
}
