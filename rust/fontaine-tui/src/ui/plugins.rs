//! The `/plugins` screen's host: reads the registry, the trust record and the catalogs, opens
//! the screen, carries out what it asks for through the same bodies the `/plugin` and
//! `/skills trust` commands use, and feeds the result back.

use std::collections::BTreeMap;

use crate::plugins_screen::{AutoTarget, Outcome, PluginsKey, PluginsScreen};
use crate::ui::commands::{PluginNotice, PluginOutcome};
use crate::{App, Ui};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::plugin_ops::{self, OpError};
use fontaine_sdk::core::plugin_rows::{self, PluginData};
use fontaine_sdk::core::plugins::{self, Catalog};
use fontaine_sdk::core::skill_trust;
use fontaine_sdk::tools::error_chain::chain;

impl<R: FnMut(&mut App)> Ui<R> {
    /// Opens the plugins screen on the installed plugins, marketplaces and skill trust as they
    /// are now. A registry that cannot be read is reported and no screen opens.
    pub(crate) async fn open_plugins(&mut self, runtime: &mut AgentRuntime) {
        match self.read_plugins(runtime) {
            Ok(data) => {
                self.warn_plugin_reads(&data);
                self.app.plugins = Some(PluginsScreen::new(data));
            }
            Err(error) => self
                .app
                .transcript
                .error(format!("cannot read the plugin registry: {error}")),
        }
    }

    /// Warns the transcript of the reads a newly opened screen found degraded. The screen keeps
    /// showing them itself, so the refresh after each action repeats none.
    fn warn_plugin_reads(&mut self, data: &PluginData) {
        if let Some(message) = &data.trust_warning {
            self.app.transcript.warning(message.clone(), None);
        }
        for marketplace in &data.marketplaces {
            if let Some(message) = &marketplace.catalog_error {
                self.app.transcript.warning(
                    format!("marketplace `{}`: {message}", marketplace.name),
                    None,
                );
            }
        }
    }

    /// Reads the registry, the fresh trust record and each marketplace's catalog, and builds the
    /// rows the screen and the report share. A degraded read is carried in the rows, never warned
    /// here, since every refresh would say it again.
    fn read_plugins(&self, runtime: &AgentRuntime) -> Result<PluginData, String> {
        let config_dir = runtime.config_dir();
        let registry = plugins::read_registry(config_dir).map_err(|e| chain(&e))?;
        let (trusted, trust_warning) = skill_trust::load(config_dir);
        let mut catalogs: BTreeMap<String, Result<Catalog, String>> = BTreeMap::new();
        for marketplace in &registry.marketplace {
            let entry =
                plugin_ops::read_catalog(&plugins::marketplace_dir(config_dir, &marketplace.name))
                    .map_err(|e| chain(&e));
            catalogs.insert(marketplace.name.clone(), entry);
        }
        Ok(plugin_rows::rows(
            &registry,
            &runtime.extensions(),
            &runtime.config.hooks,
            &runtime.config.mcp_servers,
            &runtime.config.mcp_origins,
            &trusted,
            trust_warning,
            runtime.config.plugins.auto_update,
            &catalogs,
        ))
    }

    /// Gives the screen a result; what it asks for next comes back.
    fn tell_plugins(&mut self, outcome: Outcome) -> PluginsKey {
        self.app
            .plugins
            .as_mut()
            .map_or(PluginsKey::None, |screen| screen.finish(outcome))
    }

    /// Rebuilds the rows from a fresh registry read and hands them to the screen.
    fn refresh_plugins(&mut self, runtime: &AgentRuntime) {
        match self.read_plugins(runtime) {
            Ok(data) => {
                self.tell_plugins(Outcome::Rows(data));
            }
            Err(error) => self
                .app
                .transcript
                .error(format!("cannot read the plugin registry: {error}")),
        }
    }

    /// Carries out what the screen asked for and reports its outcome.
    pub(crate) async fn plugins_request(
        &mut self,
        runtime: &mut AgentRuntime,
        request: PluginsKey,
    ) {
        if self.quitting() {
            return;
        }
        let mutating = !matches!(
            request,
            PluginsKey::None | PluginsKey::Close | PluginsKey::Trust(_) | PluginsKey::Untrust(_)
        );
        if mutating && let Err(refusal) = self.plugins_idle(runtime, "/plugins") {
            self.tell_plugins(Outcome::Notice {
                text: refusal,
                failed: true,
            });
            return;
        }
        match request {
            PluginsKey::None => {}
            PluginsKey::Close => self.app.plugins = None,
            PluginsKey::ToggleEnabled { plugin, enabled } => {
                let outcome = self.plugin_toggle(runtime, &plugin, enabled).await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::Update { only } => {
                let outcome = self.plugin_update(runtime, only.as_deref()).await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::Uninstall(name) => {
                let outcome = self.plugin_uninstall(runtime, &name).await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::Install(spec) => {
                let outcome = self.plugin_install(runtime, &spec).await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::MarketplaceUpdate(name) => {
                let outcome = self.marketplace_update(runtime, name.as_deref()).await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::MarketplaceRemove(name) => {
                let outcome = self.marketplace_remove(runtime, &name).await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::MarketplaceAdd { source, name } => {
                let outcome = self
                    .marketplace_add(runtime, &source, name.as_deref())
                    .await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::SetAutoUpdate { target, on } => {
                let outcome = self.set_auto_update(runtime, target, on).await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::Reload => {
                let report = self.reload_plugins(runtime).await;
                self.finish_plugin_op(
                    runtime,
                    PluginOutcome::done(PluginNotice {
                        text: report.lines.join("\n"),
                        failed: report.failed,
                    }),
                );
            }
            PluginsKey::Trust(target) => {
                // The trust dialog judges what is pending against the record as it is now; the
                // refresh reads it again, since a grant has changed it by then.
                let (trusted, _) = skill_trust::load(runtime.config_dir());
                let outcome = self.trust_skills(runtime, &target, &trusted).await;
                self.finish_plugin_op(runtime, outcome);
            }
            PluginsKey::Untrust(name) => {
                let outcome = self.untrust_skill(runtime, &name);
                self.finish_plugin_op(runtime, outcome);
            }
        }
    }

    /// Latches a quit a reused dialog asked for, or delivers the fresh rows and the outcome
    /// notice to the screen.
    fn finish_plugin_op(&mut self, runtime: &mut AgentRuntime, outcome: PluginOutcome) {
        if outcome.quit {
            self.request_quit(runtime);
            return;
        }
        self.refresh_plugins(runtime);
        self.tell_plugins(Outcome::Notice {
            text: outcome.notice.text,
            failed: outcome.notice.failed,
        });
    }

    /// Flips or clears one entry's auto-update override and words the notice from the
    /// resulting effective state.
    async fn set_auto_update(
        &mut self,
        runtime: &mut AgentRuntime,
        target: AutoTarget,
        on: bool,
    ) -> PluginOutcome {
        let config_dir = runtime.config_dir().to_path_buf();
        let global = runtime.config.plugins.auto_update;
        let (kind, name) = match &target {
            AutoTarget::Plugin(name) => ("plugin", name.clone()),
            AutoTarget::Marketplace(name) => ("marketplace", name.clone()),
        };
        let result = match target {
            AutoTarget::Plugin(name) => {
                let dir = config_dir.clone();
                tokio::task::spawn_blocking(move || {
                    plugin_ops::set_plugin_auto_update(&dir, &name, on, global)
                })
                .await
            }
            AutoTarget::Marketplace(name) => {
                let dir = config_dir.clone();
                tokio::task::spawn_blocking(move || {
                    plugin_ops::set_marketplace_auto_update(&dir, &name, on, global)
                })
                .await
            }
        }
        .map_err(|e| OpError::caused("the plugin operation did not finish", e))
        .and_then(|result| result);
        match result {
            Ok(state) => {
                runtime.state.record_plugin_change("auto-update", &name, "");
                let notice = PluginNotice::ok(format!(
                    "{kind} `{name}` auto-update is now {}",
                    state.label()
                ));
                self.app.transcript.notice(notice.text.clone());
                PluginOutcome::done(notice)
            }
            Err(e) => {
                let notice =
                    PluginNotice::failed(format!("auto-update of `{name}`: {}", chain(&e)));
                self.app.transcript.error(notice.text.clone());
                PluginOutcome::done(notice)
            }
        }
    }

    /// Revokes one skill's recorded trust.
    fn untrust_skill(&mut self, runtime: &AgentRuntime, name: &str) -> PluginOutcome {
        let config_dir = runtime.config_dir().to_path_buf();
        match skill_trust::untrust(&config_dir, &[name.to_string()]) {
            Ok(missing) if missing.iter().any(|held| held == name) => {
                let notice = PluginNotice::ok(format!("no trust record for `{name}`"));
                self.app.transcript.warning(notice.text.clone(), None);
                PluginOutcome::done(notice)
            }
            Ok(_) => {
                runtime.state.record_plugin_change("untrust", name, "");
                let notice = PluginNotice::ok(format!(
                    "revoked the trust of `{name}`; it takes effect after /reload-plugins or from the next session start"
                ));
                self.app.transcript.notice(notice.text.clone());
                PluginOutcome::done(notice)
            }
            Err(e) => {
                let text = chain(&e);
                self.app.transcript.warning(text.clone(), None);
                PluginOutcome::done(PluginNotice::failed(text))
            }
        }
    }
}
