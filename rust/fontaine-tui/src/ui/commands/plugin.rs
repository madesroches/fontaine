use crate::dialogs::{Dialog, DialogKind};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;

use fontaine_sdk::core::agent::{AgentRuntime, EnvLookup, ReloadReport};
use fontaine_sdk::core::extensions::Skill;
use fontaine_sdk::core::plugin_ops::{
    self, Fetch, GitMode, OpError, PreparedInstall, PreparedUpdate, Workdir, commit_install,
    commit_update, prepare_install, prepare_update,
};
use fontaine_sdk::core::plugins;
use fontaine_sdk::core::skill_trust;
use fontaine_sdk::tools::error_chain::chain;

use crate::app::DialogAnswer;
use crate::plugin_prompt::{self, Change, Why};
use crate::skill_trust_prompt::{self, SkillTrustFooter};
use crate::{Action, Ui};

const USAGE: &str = "usage: /plugin, or /plugin install <name>@<marketplace>, uninstall <name>, update [<name>|all], enable <name>, disable <name>, marketplace add <url-or-path> [--name <name>], marketplace list, marketplace update [<name>], marketplace remove <name>";

/// What a shared plugin operation reports to the `/plugins` screen: the one-line outcome and
/// whether it failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginNotice {
    pub text: String,
    pub failed: bool,
}

impl PluginNotice {
    pub(crate) fn ok(text: impl Into<String>) -> PluginNotice {
        PluginNotice {
            text: text.into(),
            failed: false,
        }
    }

    pub(crate) fn failed(text: impl Into<String>) -> PluginNotice {
        PluginNotice {
            text: text.into(),
            failed: true,
        }
    }
}

/// A shared operation's result: the note for the screen and whether the interface is gone.
#[derive(Clone, Debug)]
pub(crate) struct PluginOutcome {
    pub notice: PluginNotice,
    pub quit: bool,
}

impl PluginOutcome {
    pub(crate) fn done(notice: PluginNotice) -> PluginOutcome {
        PluginOutcome {
            notice,
            quit: false,
        }
    }

    pub(crate) fn quit(notice: PluginNotice) -> PluginOutcome {
        PluginOutcome { notice, quit: true }
    }

    fn control_flow(&self) -> ControlFlow<()> {
        if self.quit {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

/// Fetching and committing shell out to git and touch the disk, so they run off the interface's
/// thread. Git never prompts on the terminal here: a credential request fails.
struct Work {
    config_dir: PathBuf,
    env: EnvLookup,
}

impl Work {
    fn of(runtime: &AgentRuntime) -> Work {
        Work {
            config_dir: runtime.config_dir().to_path_buf(),
            env: Arc::clone(runtime.env()),
        }
    }

    async fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Fetch<'_>) -> Result<T, OpError> + Send + 'static,
    ) -> Result<T, OpError> {
        let config_dir = self.config_dir.clone();
        let env = Arc::clone(&self.env);
        tokio::task::spawn_blocking(move || {
            let fetch = Fetch::new(&config_dir, &*env, GitMode::Unattended);
            job(&fetch)
        })
        .await
        .map_err(|e| OpError::caused("the plugin operation did not finish", e))?
    }
}

impl<R: FnMut(&mut crate::App)> Ui<R> {
    /// The command-menu rows follow the skills and MCP prompts the session has now. Prompt
    /// rows shadow like skills: a prompt named like a built-in or a skill is hidden, with one
    /// notice per name per session.
    pub(crate) fn refresh_menu(&mut self, runtime: &AgentRuntime) {
        // Sample the revision before reading the rows, as the draw loop does: a watcher bump
        // landing between the read and the store must not mark rows the draw loop never
        // installed as consumed.
        let revision = runtime.slash_prompts_revision();
        let prompts = runtime.slash_prompts();
        self.refresh_menu_with(runtime, &prompts);
        // The draw loop keys its own rebuild on the listing revision; keep the cache in step
        // so the next draw does not pay for a rebuild the menu already took.
        self.prompts_revision = Some(revision);
    }

    /// [`refresh_menu`](Self::refresh_menu) against a prompt listing the caller already read,
    /// so the draw loop's divergence check pays for one `slash_prompts` call, not two.
    pub(crate) fn refresh_menu_with(
        &mut self,
        runtime: &AgentRuntime,
        prompts: &[(String, Option<String>, String)],
    ) {
        let skills = runtime.slash_skills();
        let (skill_rows, _hidden_skills) = crate::commands::skill_menu(skills.clone());
        let (prompt_rows, hidden_prompts) = crate::commands::prompt_menu(prompts.to_vec(), &skills);
        self.app.device_skills = crate::commands::skill_summaries(&skill_rows);
        self.app.slash.menu = crate::commands::builtin_menu();
        self.app.slash.menu.extend(skill_rows);
        self.app.slash.menu.extend(prompt_rows);
        self.app.slash.menu.sort_by(|a, b| a.name.cmp(&b.name));
        self.app.slash.menu_prompts = prompts.to_vec();
        for name in hidden_prompts {
            if !self.app.noticed_hidden_prompt(&name) {
                self.app.mark_hidden_prompt_noticed(&name);
                self.app.transcript.notice(format!(
                    "MCP prompt /{name} is hidden by the command or skill of the same name"
                ));
            }
        }
    }

    /// A plugin change runs between turns, with nothing in the background that the changed
    /// toolset could surprise. Says so, prints the refusal and returns its text when a subagent
    /// is still live.
    pub(crate) fn plugins_idle(
        &mut self,
        runtime: &AgentRuntime,
        command: &str,
    ) -> Result<(), String> {
        if runtime.subagents_idle() {
            return Ok(());
        }
        let message = format!(
            "subagents are still running or have reports, messages or board reminders to deliver; {command} is refused until they finish or are killed"
        );
        self.app.transcript.error(message.clone());
        Err(message)
    }

    /// Applies what the registry and the extension directories hold now, then tells the command
    /// menu. The report reaches the transcript through the session's notices.
    pub(crate) async fn apply_plugin_changes(
        &mut self,
        runtime: &mut AgentRuntime,
        changed: &[String],
    ) -> ReloadReport {
        let report = runtime.reload_extensions(changed).await;
        self.refresh_menu(runtime);
        report
    }

    /// `/reload-plugins`: picks up added, edited and removed skills, agents and output styles in
    /// the user, project and plugin directories and applies staged plugin updates, without
    /// losing the conversation.
    pub(crate) async fn reload_plugins(&mut self, runtime: &mut AgentRuntime) -> ReloadReport {
        if let Err(refusal) = self.plugins_idle(runtime, "/reload-plugins") {
            return ReloadReport {
                lines: vec![refusal],
                failed: true,
                rebuilt: false,
            };
        }
        self.apply_plugin_changes(runtime, &[]).await
    }

    /// `/plugin <subcommand>`: installs, updates, removes, enables and disables plugins, and
    /// registers, updates and removes marketplaces, then loads the result into this session.
    pub(crate) async fn plugin_command(
        &mut self,
        runtime: &mut AgentRuntime,
        argument: &str,
    ) -> ControlFlow<()> {
        let words: Vec<&str> = argument.split_whitespace().collect();
        match words.as_slice() {
            ["install", spec] => {
                if self.plugins_idle(runtime, "/plugin install").is_err() {
                    return ControlFlow::Continue(());
                }
                self.plugin_install(runtime, spec).await.control_flow()
            }
            ["update"] | ["update", "all"] => {
                if self.plugins_idle(runtime, "/plugin update").is_err() {
                    return ControlFlow::Continue(());
                }
                self.plugin_update(runtime, None).await.control_flow()
            }
            ["update", name] => {
                if self.plugins_idle(runtime, "/plugin update").is_err() {
                    return ControlFlow::Continue(());
                }
                self.plugin_update(runtime, Some(name)).await.control_flow()
            }
            ["uninstall", name] => {
                if self.plugins_idle(runtime, "/plugin uninstall").is_ok() {
                    self.plugin_uninstall(runtime, name).await;
                }
                ControlFlow::Continue(())
            }
            [verb @ ("enable" | "disable"), name] => {
                if self
                    .plugins_idle(runtime, &format!("/plugin {verb}"))
                    .is_ok()
                {
                    self.plugin_toggle(runtime, name, *verb == "enable").await;
                }
                ControlFlow::Continue(())
            }
            ["marketplace", "list"] => {
                self.marketplace_list(runtime);
                ControlFlow::Continue(())
            }
            ["marketplace", "add", source] => {
                if self
                    .plugins_idle(runtime, "/plugin marketplace add")
                    .is_err()
                {
                    return ControlFlow::Continue(());
                }
                self.marketplace_add(runtime, source, None)
                    .await
                    .control_flow()
            }
            ["marketplace", "add", source, "--name", name] => {
                if self
                    .plugins_idle(runtime, "/plugin marketplace add")
                    .is_err()
                {
                    return ControlFlow::Continue(());
                }
                self.marketplace_add(runtime, source, Some(name))
                    .await
                    .control_flow()
            }
            ["marketplace", "update"] => {
                if self
                    .plugins_idle(runtime, "/plugin marketplace update")
                    .is_err()
                {
                    return ControlFlow::Continue(());
                }
                self.marketplace_update(runtime, None).await.control_flow()
            }
            ["marketplace", "update", name] => {
                if self
                    .plugins_idle(runtime, "/plugin marketplace update")
                    .is_err()
                {
                    return ControlFlow::Continue(());
                }
                self.marketplace_update(runtime, Some(name))
                    .await
                    .control_flow()
            }
            ["marketplace", "remove", name] => {
                if self
                    .plugins_idle(runtime, "/plugin marketplace remove")
                    .is_err()
                {
                    return ControlFlow::Continue(());
                }
                self.marketplace_remove(runtime, name).await.control_flow()
            }
            _ => {
                self.app.transcript.error(USAGE);
                ControlFlow::Continue(())
            }
        }
    }

    /// Shows the surface for approval and waits for the answer. `None` means the interface is
    /// gone.
    async fn confirm_plugin(
        &mut self,
        runtime: &AgentRuntime,
        change: Change,
        plugin: &str,
        summary: &[String],
        fingerprint: Option<&str>,
    ) -> Option<bool> {
        // The dialog is cut to fit; the transcript keeps all of it.
        self.app.transcript.notice(summary.join("\n"));
        self.app.dialogs.begin(Dialog::Plugin(plugin_prompt::new(
            change,
            plugin,
            summary,
            fingerprint,
        )));
        loop {
            self.draw(runtime);
            let Some(input) = self.input.recv().await else {
                self.app.dialogs.close(DialogKind::Plugin);
                return None;
            };
            match self.dialog_input(runtime, input) {
                Action::Dialog(DialogAnswer::PluginApprove(answer)) => return Some(answer),
                Action::Quit => return None,
                _ => {}
            }
        }
    }

    /// The `/skills trust` question for one skill of an install in progress. `None` means the
    /// interface is gone.
    async fn ask_skill_trust(
        &mut self,
        runtime: &AgentRuntime,
        skill: &Skill,
        previous: Option<&skill_trust::TrustRecord>,
    ) -> Option<bool> {
        self.app
            .dialogs
            .begin(Dialog::SkillTrust(skill_trust_prompt::new(
                skill,
                previous,
                SkillTrustFooter::Install,
            )));
        loop {
            self.draw(runtime);
            let Some(input) = self.input.recv().await else {
                self.app.dialogs.close(DialogKind::SkillTrust);
                return None;
            };
            match self.dialog_input(runtime, input) {
                Action::Dialog(DialogAnswer::SkillTrust(answer)) => return Some(answer),
                Action::Quit => return None,
                _ => {}
            }
        }
    }

    /// Installs `<name>@<marketplace>` after the executable-surface and skill-trust dialogs,
    /// loading the result into the session. Every line it reports goes to the transcript here;
    /// the returned notice is the outcome for the `/plugins` screen.
    pub(crate) async fn plugin_install(
        &mut self,
        runtime: &mut AgentRuntime,
        spec: &str,
    ) -> PluginOutcome {
        let work = Work::of(runtime);
        let owned = spec.to_string();
        let prepared: PreparedInstall = match work
            .run(move |fx| prepare_install(fx, &owned, Workdir::Auto))
            .await
        {
            Ok(prepared) => prepared,
            Err(e) => {
                let hint = if e.is_unknown_marketplace() {
                    " (register it first with `/plugin marketplace add <url-or-path>`)".to_string()
                } else {
                    String::new()
                };
                let notice = PluginNotice::failed(format!("/plugin install: {}{hint}", chain(&e)));
                self.app.transcript.error(notice.text.clone());
                return PluginOutcome::done(notice);
            }
        };
        for warning in prepared.warnings.iter().chain(&prepared.build.warnings) {
            self.app.transcript.warning(warning.clone(), None);
        }
        if let Some(warning) = &prepared.fingerprint_warning {
            self.app.transcript.warning(warning.clone(), None);
        }
        let name = prepared.name.clone();
        let fingerprint = prepared.fingerprint.clone();
        let summary = prepared.summary.clone();
        let answer = self
            .confirm_plugin(
                runtime,
                Change::Install,
                &name,
                &summary,
                fingerprint.as_deref(),
            )
            .await;
        match answer {
            None => return PluginOutcome::quit(PluginNotice::ok("install cancelled")),
            Some(false) => {
                // Dropping the prepared install removes its scratch directory.
                drop(prepared);
                let notice = PluginNotice::ok("install cancelled");
                self.app.transcript.notice(notice.text.clone());
                return PluginOutcome::done(notice);
            }
            Some(true) => {}
        }
        let (recorded, unreadable) = skill_trust::load(runtime.config_dir());
        if let Some(message) = unreadable {
            self.app.transcript.warning(message, None);
        }
        let trustable: Vec<Skill> =
            match skill_trust::untrusted_with_tools(&prepared.build.dir, &recorded) {
                Ok(skills) => skills,
                Err(e) => {
                    drop(prepared);
                    let notice = PluginNotice::failed(format!("/plugin install: {}", chain(&e)));
                    self.app.transcript.error(notice.text.clone());
                    self.app.transcript.notice("install cancelled");
                    return PluginOutcome::done(notice);
                }
            };
        let mut accepted: Vec<Skill> = Vec::new();
        let mut declined: Vec<String> = Vec::new();
        for skill in trustable {
            let previous = recorded.record(&skill.name);
            match self.ask_skill_trust(runtime, &skill, previous).await {
                None => {
                    drop(prepared);
                    let notice = PluginNotice::ok("install cancelled");
                    self.app.transcript.notice(notice.text.clone());
                    return PluginOutcome::quit(notice);
                }
                Some(true) => accepted.push(skill),
                Some(false) => declined.push(skill.name),
            }
        }
        let notice = match work.run(move |fx| commit_install(fx, prepared)).await {
            Ok(installed) => {
                runtime.state.record_plugin_change(
                    "install",
                    &installed.name,
                    installed.fingerprint.as_deref().unwrap_or(""),
                );
                let notice = PluginNotice::ok(format!(
                    "installed plugin `{}` ({})",
                    installed.name,
                    plugins::short_pin(&installed.pin)
                ));
                self.app.transcript.notice(notice.text.clone());
                if !accepted.is_empty() {
                    match skill_trust::trust(
                        runtime.config_dir(),
                        accepted.iter().map(skill_trust::record_of).collect(),
                    ) {
                        Ok(()) => {
                            for skill in &accepted {
                                runtime.state.record_skill_trust(&skill.name, &skill.digest);
                                self.app.transcript.notice(format!(
                                    "`{}` trusted: its allowed-tools count from this reload onward",
                                    skill.name
                                ));
                            }
                        }
                        Err(e) => self
                            .app
                            .transcript
                            .error(format!("could not record the trust: {}", chain(&e))),
                    }
                }
                if !declined.is_empty() {
                    self.app.transcript.notice(format!(
                        "left untrusted: {}; `/skills trust {}:*` or `fontaine plugin trust {}` honours them later",
                        declined.join(", "),
                        installed.name,
                        installed.name
                    ));
                }
                self.apply_plugin_changes(runtime, &[]).await;
                notice
            }
            Err(e) => {
                let notice = PluginNotice::failed(format!("/plugin install: {}", chain(&e)));
                self.app.transcript.error(notice.text.clone());
                notice
            }
        };
        PluginOutcome::done(notice)
    }

    /// Updates one plugin or every installed one. It asks when the executable surface changed
    /// and says so for each plugin; the returned notice is the per-plugin lines joined.
    pub(crate) async fn plugin_update(
        &mut self,
        runtime: &mut AgentRuntime,
        only: Option<&str>,
    ) -> PluginOutcome {
        let names: Vec<String> = match only {
            Some(name) => vec![name.to_string()],
            None => match plugins::read_registry(runtime.config_dir()) {
                Ok(registry) => registry.plugin.into_iter().map(|p| p.name).collect(),
                Err(e) => {
                    let notice = PluginNotice::failed(format!("/plugin update: {}", chain(&e)));
                    self.app.transcript.error(notice.text.clone());
                    return PluginOutcome::done(notice);
                }
            },
        };
        if names.is_empty() {
            let notice = PluginNotice::ok("no plugins are installed");
            self.app.transcript.notice(notice.text.clone());
            return PluginOutcome::done(notice);
        }
        let work = Work::of(runtime);
        let mut touched: Vec<String> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let mut failed = false;
        for name in names {
            let owned = name.clone();
            let prepared: PreparedUpdate = match work
                .run(move |fx| prepare_update(fx, &owned, Workdir::Auto))
                .await
            {
                Ok(prepared) => prepared,
                Err(e) => {
                    let line = format!("/plugin update {name}: {}", chain(&e));
                    self.app.transcript.error(line.clone());
                    lines.push(line);
                    failed = true;
                    continue;
                }
            };
            if prepared.new_pin == prepared.old_pin && !prepared.needs_confirmation() {
                let line = format!(
                    "plugin `{name}` is already up to date ({})",
                    plugins::short_pin(&prepared.old_pin)
                );
                self.app.transcript.notice(line.clone());
                lines.push(line);
                continue;
            }
            for warning in prepared.warnings.iter().chain(&prepared.build.warnings) {
                self.app.transcript.warning(warning.clone(), None);
            }
            if let Some(warning) = &prepared.fingerprint_warning {
                self.app.transcript.warning(warning.clone(), None);
            }
            if prepared.needs_confirmation() {
                let fingerprint = prepared.fingerprint.clone();
                let summary = prepared.summary.clone();
                let why = if fingerprint.is_none() {
                    Why::NoFingerprint
                } else if prepared.recorded.is_none() {
                    Why::NoRecordedApproval
                } else {
                    Why::Differs
                };
                match self
                    .confirm_plugin(
                        runtime,
                        Change::Update(why),
                        &name,
                        &summary,
                        fingerprint.as_deref(),
                    )
                    .await
                {
                    None => {
                        self.apply_plugin_changes(runtime, &touched).await;
                        return PluginOutcome::quit(PluginNotice {
                            text: lines.join("\n"),
                            failed,
                        });
                    }
                    Some(false) => {
                        drop(prepared);
                        let line = format!("update of `{name}` cancelled");
                        self.app.transcript.notice(line.clone());
                        lines.push(line);
                        continue;
                    }
                    Some(true) => {}
                }
            }
            // Nothing may run from the old checkout while it is replaced.
            runtime.stop_plugin_servers(&name).await;
            touched.push(name.clone());
            let fingerprint = prepared.fingerprint.clone().unwrap_or_default();
            match work.run(move |fx| commit_update(fx, prepared)).await {
                Ok(updated) => {
                    runtime
                        .state
                        .record_plugin_change("update", &name, &fingerprint);
                    let line = format!(
                        "plugin `{name}` moved to {}",
                        plugins::short_pin(&updated.new_pin)
                    );
                    self.app.transcript.notice(line.clone());
                    lines.push(line);
                }
                Err(e) => {
                    let line = format!("/plugin update {name}: {}", chain(&e));
                    self.app.transcript.error(line.clone());
                    lines.push(line);
                    failed = true;
                }
            }
        }
        // One reload after every commit; a failed update is in it too, so what was stopped starts
        // again.
        if !touched.is_empty() {
            self.apply_plugin_changes(runtime, &touched).await;
        }
        PluginOutcome::done(PluginNotice {
            text: lines.join("\n"),
            failed,
        })
    }

    /// Stops the plugin's servers, removes the checkout and the entry, and unloads it.
    pub(crate) async fn plugin_uninstall(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
    ) -> PluginOutcome {
        // Stopped before the checkout goes, so nothing runs from a directory that is deleted.
        let stopped = runtime.stop_plugin_servers(name).await;
        let config_dir = runtime.config_dir().to_path_buf();
        let owned = name.to_string();
        let removed =
            tokio::task::spawn_blocking(move || plugin_ops::uninstall(&config_dir, &owned))
                .await
                .map_err(|e| OpError::caused("the plugin operation did not finish", e))
                .and_then(|result| result);
        match removed {
            Ok(removed) => {
                for warning in &removed.warnings {
                    self.app.transcript.warning(warning.clone(), None);
                }
                runtime.state.record_plugin_change("uninstall", name, "");
                let notice = PluginNotice::ok(format!("uninstalled plugin `{name}`"));
                self.app.transcript.notice(notice.text.clone());
                self.apply_plugin_changes(runtime, &[]).await;
                PluginOutcome::done(notice)
            }
            Err(e) => {
                let notice = PluginNotice::failed(format!("/plugin uninstall: {}", chain(&e)));
                self.app.transcript.error(notice.text.clone());
                // A typo touched nothing: no reload then. A registry entry that is still there may
                // have lost its checkout, and what was stopped starts again.
                let still_installed = plugins::read_registry(runtime.config_dir())
                    .map_or(true, |r| r.plugin.iter().any(|p| p.name == name));
                if !stopped.is_empty() || still_installed {
                    self.apply_plugin_changes(runtime, &[name.to_string()])
                        .await;
                }
                PluginOutcome::done(notice)
            }
        }
    }

    /// Enables or disables a plugin and reloads the session so it loads or unloads.
    pub(crate) async fn plugin_toggle(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
        enabled: bool,
    ) -> PluginOutcome {
        let verb = if enabled { "enable" } else { "disable" };
        let config_dir = runtime.config_dir().to_path_buf();
        let owned = name.to_string();
        let result = tokio::task::spawn_blocking(move || {
            plugin_ops::set_enabled(&config_dir, &owned, enabled)
        })
        .await
        .map_err(|e| OpError::caused("the plugin operation did not finish", e))
        .and_then(|result| result);
        match result {
            Ok(()) => {
                runtime.state.record_plugin_change(verb, name, "");
                let notice = PluginNotice::ok(format!("plugin `{name}` is now {verb}d"));
                self.app.transcript.notice(notice.text.clone());
                self.apply_plugin_changes(runtime, &[]).await;
                PluginOutcome::done(notice)
            }
            Err(e) => {
                let notice = PluginNotice::failed(format!("/plugin {verb}: {}", chain(&e)));
                self.app.transcript.error(notice.text.clone());
                PluginOutcome::done(notice)
            }
        }
    }

    /// `/plugin marketplace add`: registers the marketplace so `/plugin install` can name it.
    /// A marketplace loads nothing by itself, so the session is not reloaded.
    pub(crate) async fn marketplace_add(
        &mut self,
        runtime: &mut AgentRuntime,
        source: &str,
        name: Option<&str>,
    ) -> PluginOutcome {
        let work = Work::of(runtime);
        let owned = source.to_string();
        let owned_name = name.map(str::to_string);
        let added = work
            .run(move |fx| {
                plugin_ops::add_marketplace(fx, &owned, owned_name.as_deref(), Workdir::Auto)
            })
            .await;
        match added {
            Ok(added) => {
                runtime
                    .state
                    .record_plugin_change("marketplace-add", &added.name, "");
                let notice = PluginNotice::ok(format!(
                    "registered marketplace `{}` ({} plugin(s))",
                    added.name, added.plugins
                ));
                self.app.transcript.notice(notice.text.clone());
                PluginOutcome::done(notice)
            }
            Err(e) => {
                let notice =
                    PluginNotice::failed(format!("/plugin marketplace add: {}", chain(&e)));
                self.app.transcript.error(notice.text.clone());
                PluginOutcome::done(notice)
            }
        }
    }

    /// `/plugin marketplace list`: one line per registered marketplace, like the CLI.
    fn marketplace_list(&mut self, runtime: &AgentRuntime) {
        let registry = match plugins::read_registry(runtime.config_dir()) {
            Ok(registry) => registry,
            Err(e) => {
                self.app
                    .transcript
                    .error(format!("/plugin marketplace list: {}", chain(&e)));
                return;
            }
        };
        if registry.marketplace.is_empty() {
            self.app.transcript.notice("no marketplaces registered");
            return;
        }
        for marketplace in &registry.marketplace {
            let installed = registry
                .plugin
                .iter()
                .filter(|p| p.marketplace == marketplace.name)
                .count();
            let offered = match plugin_ops::read_catalog(&plugins::marketplace_dir(
                runtime.config_dir(),
                &marketplace.name,
            )) {
                Ok(catalog) => Some(catalog.plugins.len()),
                Err(e) => {
                    self.app.transcript.warning(
                        format!("marketplace `{}`: {}", marketplace.name, chain(&e)),
                        None,
                    );
                    None
                }
            };
            self.app.transcript.notice(plugin_ops::marketplace_line(
                marketplace,
                offered,
                installed,
            ));
        }
    }

    /// `/plugin marketplace update`: moves the pin to the upstream revision. Installed plugins
    /// are not touched; a path-source plugin follows on its next update.
    pub(crate) async fn marketplace_update(
        &mut self,
        runtime: &mut AgentRuntime,
        name: Option<&str>,
    ) -> PluginOutcome {
        let work = Work::of(runtime);
        let owned = name.map(str::to_string);
        let updated = work
            .run(move |fx| plugin_ops::update_marketplace_named(fx, owned.as_deref()))
            .await;
        match updated {
            Ok(plugin_ops::MarketplaceUpdate::UpToDate { name, pin }) => {
                let notice = PluginNotice::ok(format!(
                    "marketplace `{name}` is already up to date ({})",
                    plugins::short_pin(&pin)
                ));
                self.app.transcript.notice(notice.text.clone());
                PluginOutcome::done(notice)
            }
            Ok(plugin_ops::MarketplaceUpdate::Moved { name, old, new }) => {
                runtime
                    .state
                    .record_plugin_change("marketplace-update", &name, "");
                let notice = PluginNotice::ok(format!(
                    "marketplace `{name}` moved {} -> {}",
                    plugins::short_pin(&old),
                    plugins::short_pin(&new)
                ));
                self.app.transcript.notice(notice.text.clone());
                PluginOutcome::done(notice)
            }
            Err(e) => {
                let notice =
                    PluginNotice::failed(format!("/plugin marketplace update: {}", chain(&e)));
                self.app.transcript.error(notice.text.clone());
                PluginOutcome::done(notice)
            }
        }
    }

    /// `/plugin marketplace remove`: drops the checkout and the entry. Refuses while an
    /// installed plugin names the marketplace.
    pub(crate) async fn marketplace_remove(
        &mut self,
        runtime: &mut AgentRuntime,
        name: &str,
    ) -> PluginOutcome {
        let config_dir = runtime.config_dir().to_path_buf();
        let owned = name.to_string();
        let removed = tokio::task::spawn_blocking(move || {
            plugin_ops::remove_marketplace(&config_dir, &owned)
        })
        .await
        .map_err(|e| OpError::caused("the plugin operation did not finish", e))
        .and_then(|result| result);
        match removed {
            Ok(()) => {
                runtime
                    .state
                    .record_plugin_change("marketplace-remove", name, "");
                let notice = PluginNotice::ok(format!("removed marketplace `{name}`"));
                self.app.transcript.notice(notice.text.clone());
                PluginOutcome::done(notice)
            }
            Err(e) => {
                let notice =
                    PluginNotice::failed(format!("/plugin marketplace remove: {}", chain(&e)));
                self.app.transcript.error(notice.text.clone());
                PluginOutcome::done(notice)
            }
        }
    }
}
