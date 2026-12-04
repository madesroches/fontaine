mod commands;
mod goal;
pub(crate) use commands::Launcher;
mod mcp;
mod providers;
mod remote;
pub(crate) use remote::{RemoteState, StartPlan};
mod schedule;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod turn;

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use crate::agent_list;
use crate::agents_panel::{AgentsPanel, BoardRow, JobRow, PanelRow, trimmed_count};
use crate::config_panel::ConfigKey;
use crate::denials::{DeniedList, UnavailablePrompt};
use crate::input::{MAX_ATTACHMENT_BYTES, PendingAttachment, PendingMedia};
use crate::resume_picker::ResumePicker;
use crate::ui::schedule::IDLE_POLL;
use crate::ui::turn::{CommandOutcome, SkillRun, Submission};
use crate::usage_prompt::UsagePausePrompt;
use crate::{Action, App, Command, Input, Prompt, Ui, parse_command};
use crate::{StatuslineTrigger, reports, statusbar};
use fontaine_sdk::core::afk_report::AfkSource;
use fontaine_sdk::core::agent::{AgentRuntime, Delivered, MessageRefusal, SuggestionInputs};
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::gate::AfkRefusal;
use fontaine_sdk::core::goal::{GoalArg, first_turn_prompt, parse_goal_arg};
use fontaine_sdk::core::instructions;
use fontaine_sdk::core::ledger::Record;
use fontaine_sdk::core::ledger::{MessageOrigin, RemoteSender};
use fontaine_sdk::core::notice::Notice;
use fontaine_sdk::core::prompt;
use fontaine_sdk::core::quota::{AccountUsage, Quota, QuotaSource, UsageRole};
use fontaine_sdk::core::session;
use fontaine_sdk::core::statusline::{self, StatuslineState};
use fontaine_sdk::core::usage_ledger::{UsageLedger, UsageSource};
use fontaine_sdk::tools::error_chain::chain;
use fontaine_sdk::tools::gate::ROOT_AGENT;
use fontaine_sdk::tools::jobs::JobInfo;
use fontaine_sdk::tools::lock::read_recovering;
use std::time::Duration;

/// Running background jobs as (shells, monitors).
fn split(jobs: &[JobInfo]) -> (usize, usize) {
    let monitors = jobs.iter().filter(|job| job.monitor).count();
    (jobs.len() - monitors, monitors)
}

/// The session's cost so far, guardian spend left out, and whether any of it is an estimate.
/// The bar's `{cost}` and the command payload's total both come from here.
fn session_cost(ledger: &UsageLedger) -> (Option<f64>, bool) {
    let buckets: Vec<_> = UsageSource::ALL
        .iter()
        .filter(|source| **source != UsageSource::Guardian)
        .map(|source| ledger.bucket(*source))
        .collect();
    let total = buckets
        .iter()
        .filter_map(|b| b.cost_usd)
        .reduce(|a, b| a + b);
    (total, buckets.iter().any(|b| b.estimated))
}

/// How often the agent list redraws while it lists anything.
const LIST_TICK: Duration = Duration::from_secs(1);

/// How often the spinner redraws while it shows.
const TICK: Duration = Duration::from_millis(crate::spinner::FRAME_MS);

/// Minimum time between draw-coalesced status-line script runs.
const STATUSLINE_DEBOUNCE: Duration = Duration::from_millis(300);

/// The shortest of the waits that apply: the spinner's tick while it shows, and the caller's own.
fn soonest_tick(app: &App, waits: &[Option<Duration>]) -> Option<Duration> {
    waits
        .iter()
        .copied()
        .chain([crate::spinner::tick(app)])
        .flatten()
        .min()
}

/// The account of a guardian model that cannot be asked because nobody is signed in to it.
fn signed_out_guardian_account(runtime: &AgentRuntime) -> Option<&str> {
    match &runtime.models.guardian {
        Some(fontaine_sdk::core::models::GuardianModel::Unavailable {
            reference,
            not_signed_in: true,
            ..
        }) => Some(&reference.account),
        _ => None,
    }
}

impl<R: FnMut(&mut App)> Ui<R> {
    /// Latches the final exit, once: nothing the session still had in mind (queued input, a
    /// picked model, a session switch, a continuation) may start, the session's own work is
    /// cancelled now, and the clock the whole exit shares starts. Idempotent; the first call's
    /// time is the one that counts.
    pub(crate) fn request_quit(&mut self, runtime: &AgentRuntime) {
        if self.quit_started.is_some() {
            return;
        }
        let started = Instant::now();
        self.quit_started = Some(started);
        self.input.close();
        while self.input.try_recv().is_ok() {}
        self.switch = None;
        self.pending_pick = None;
        self.pending_resume = None;
        self.pending_afk_review.clear();
        self.pending_config.clear();
        self.pending_provider.clear();
        if let Some(task) = self.statusline_task.take() {
            task.abort();
        }
        self.app.pending_suggestion = None;
        let deadline = started + self.quit_budget;
        if let Some(on_quit) = self.on_quit.as_mut() {
            on_quit(deadline);
        }
        runtime.begin_final_shutdown();
    }

    /// Whether a quit was requested, after which nothing new may start.
    pub(crate) fn quitting(&self) -> bool {
        self.quit_started.is_some()
    }

    /// When the final exit must be over: the first quit request plus the budget.
    pub(crate) fn quit_deadline(&self) -> Option<Instant> {
        self.quit_started.map(|started| started + self.quit_budget)
    }

    /// What one input does, with a quit key latching the final exit on the way out. Every place
    /// the interface reads input while work runs or a dialog is open goes through here.
    pub(crate) fn act_on(&mut self, runtime: &AgentRuntime, input: Input) -> Action {
        let action = self.dialog_input(runtime, input);
        match action {
            Action::Quit => self.request_quit(runtime),
            Action::CopyTicket => {
                self.copy_ticket();
                return Action::None;
            }
            _ => {}
        }
        action
    }

    /// `c` in the ticket dialog. The ticket goes to the clipboard and nowhere else; the notice
    /// names no part of it.
    pub(crate) fn copy_ticket(&mut self) {
        let Some(ticket) = self
            .app
            .ticket_prompt
            .as_ref()
            .map(|p| p.ticket().to_string())
        else {
            return;
        };
        match (self.clipboard)(&ticket) {
            Ok(()) => self.app.attach_notice = Some("ticket copied to the clipboard".to_string()),
            Err(e) => {
                self.app.attach_notice = Some(format!(
                    "could not copy to the clipboard: {}",
                    fontaine_sdk::tools::error_chain::chain(&e)
                ))
            }
        }
    }

    fn draw(&mut self, runtime: &AgentRuntime) {
        self.app.mode = runtime.state.mode();
        self.app.guardian_off = runtime.state.guardian_off();
        let afk = runtime.state.afk();
        self.app.afk = runtime.state.afk_on();
        self.app.afk_stopped = afk.stopped.is_some();
        self.app.model = runtime.models.main.reference.to_string();
        self.app.effort = runtime.state.effort();
        self.app.model_accepts_images = runtime
            .models
            .main
            .completion
            .spec()
            .is_some_and(|spec| spec.input.image);
        self.sync_usage(runtime);
        self.app.prune_closed();
        self.app.home = runtime.home().map(Path::to_path_buf);
        self.app.set_cwd(&runtime.shell_cwd());
        self.app.set_link_root(&runtime.primary_root());
        self.app.session_identity = fontaine_remote::SessionIdentity {
            computer: crate::host::computer_name().unwrap_or_default().to_string(),
            root: runtime.primary_root().display().to_string(),
            name: runtime.session.current_name(),
            task: runtime.session.suggested_name(),
        };
        let rows = runtime.state.agents().rows();
        self.app.running_agents = rows.iter().filter(|r| r.status.is_running()).count();
        (self.app.background_shells, self.app.background_monitors) =
            split(&runtime.jobs().running_background());
        let main_writing = runtime.state.agents().writing_of(ROOT_AGENT);
        let task_owners: HashSet<String> = runtime
            .state
            .agents()
            .teams()
            .map_or_else(HashSet::new, |teams| teams.boards.in_progress_owners());
        self.refresh_agent_list(&rows, &task_owners, main_writing);
        if self.app.agents.is_some() {
            self.refresh_panel(runtime, &rows);
        }
        self.show_delivered_to_agents(runtime);
        self.sync_remote(runtime);
        self.app.queued = runtime
            .steering
            .queued_entries()
            .into_iter()
            .map(|line| match line.remote {
                Some(from) => format!(
                    "[remote {}] {}",
                    remote::device_name(&self.remote, &from.node),
                    line.raw
                ),
                None => line.raw,
            })
            .collect();
        self.app.queued_agent = self
            .app
            .viewing
            .as_deref()
            .map(|id| runtime.steering.queued_for(id))
            .unwrap_or_default();
        let scheduler = runtime.session.scheduler();
        let scheduling = runtime.config.schedule.enabled;
        self.app.bug_drafts = (runtime.config.feedback.drafts
            == fontaine_sdk::core::config::DraftsMode::On)
            .then(|| self.pending_drafts.count(&self.data_dir))
            .filter(|n| *n > 0);
        self.app.scheduled = if scheduling { scheduler.count() } else { 0 };
        self.app.wakeup_pending = scheduling && scheduler.wakeup_pending();
        self.app.goal = runtime.session.goal().indicator();
        self.app.spinner_frame =
            (self.spinner_epoch.elapsed().as_millis() / TICK.as_millis()) as u64;
        let pause = runtime.state.usage_pause();
        let paused = pause.total_paused();
        if self.paused_base_for != self.app.turn_started {
            self.paused_base_for = self.app.turn_started;
            self.paused_base = paused;
        }
        // Time spent waiting for a usage window is not the turn's.
        self.app.turn_elapsed = self.app.turn_started.map(|started| {
            started
                .elapsed()
                .saturating_sub(paused.saturating_sub(self.paused_base))
        });
        self.app.usage_pause_text = pause.info().map(|info| {
            fontaine_sdk::core::usage_pause::status_line(
                &info,
                pause.next_check(),
                std::time::SystemTime::now(),
            )
        });
        // The completion index is advisory: a stale list only misses a suggestion.
        let files = read_recovering(&runtime.files).clone();
        self.app.set_files(files);
        let mentions = read_recovering(&runtime.mcp_mentions).clone();
        self.app.set_mentions(mentions);
        // The menu was built before any server connected, so its MCP prompt rows can only
        // follow the listings here: a listing revision change re-merges them, like the
        // set_files slot. The revision is a cheap atomic read, so the rows are rebuilt only
        // when the listings may have moved, not on every draw. The revision is sampled before
        // the rows are read and that sample is stored: the watcher callback bumps it from a
        // tokio worker thread, concurrent with this draw, and storing a fresh read could mark
        // rows the next draw never installed as consumed.
        let revision = runtime.slash_prompts_revision();
        if self.prompts_revision != Some(revision) {
            let prompts = runtime.slash_prompts();
            self.refresh_menu_with(runtime, &prompts);
            self.prompts_revision = Some(revision);
        }
        self.trigger_statusline(StatuslineTrigger::Draw);
        if let (Some(kind), _) = self.hook_notifier.observe_opened(self.app.pending_prompt())
            && let Some(hook_type) = kind.hook_type()
        {
            runtime.notify_hooks(hook_type, kind.message(), "Fontaine");
        }
        self.publish_remote();
        self.refresh_statusline(runtime);
        (self.render)(&mut self.app);
    }

    /// Reads the context window's figures into `App`, where every snapshot reads them: the
    /// bar never awaits it. They hold their last value between refreshes.
    pub(crate) async fn refresh_context(&mut self, runtime: &AgentRuntime) {
        self.app.context =
            runtime
                .context_usage()
                .await
                .ok()
                .map(|usage| crate::app::ContextFigures {
                    used: usage.total(),
                    window: usage.window,
                });
    }

    /// Renders the status line over the session as it stands and keeps the runs in `App`, which
    /// the frame draws without evaluating anything. A script that fails is replaced by the
    /// default program over the same session, so the bar is never blank and its live segments
    /// never go stale; the first failure of a session is reported.
    pub(crate) fn refresh_statusline(&mut self, runtime: &AgentRuntime) {
        let ledger = runtime.state.usage_ledger();
        let (cost_total_usd, cost_estimated) = session_cost(ledger);
        let mut data = statusbar::SnapshotData {
            session_id: runtime.session.id.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            cost_total_usd,
            cost_estimated,
            scripted: self.statusline_program.is_some(),
        };
        let rendered = self.statusline_program.as_ref().map(|program| {
            statusbar::render_program(program, &statusbar::snapshot(&self.app, &data))
        });
        let runs = match rendered {
            Some(Ok(runs)) => Some(runs),
            Some(Err(reason)) => {
                self.warn_statusline_failed(&reason);
                None
            }
            None => None,
        };
        let runs = runs.unwrap_or_else(|| {
            // A failed script leaves the command's line to the default's hint.
            data.scripted = false;
            statusbar::render_program(
                &self.statusline_default,
                &statusbar::snapshot(&self.app, &data),
            )
            .expect("the embedded status line renders over any snapshot")
        });
        self.app.statusline = Some(StatuslineState { runs });
    }

    fn warn_statusline_failed(&mut self, reason: &str) {
        if std::mem::replace(&mut self.statusline_warned, true) {
            return;
        }
        let message = format!("{reason}; the default status line is shown instead");
        self.app.remember_warning(&message);
        self.app.transcript.push_notice(Notice {
            severity: fontaine_sdk::core::notice::Severity::Warning,
            headline: message,
            hint: None,
        });
    }

    fn trigger_statusline(&mut self, trigger: StatuslineTrigger) {
        let Some(tx) = &self.statusline_tx else {
            return;
        };
        let is_draw = matches!(trigger, StatuslineTrigger::Draw);
        let redraw_of_result = is_draw && std::mem::take(&mut self.statusline_result_redraw);
        let debounced = is_draw
            && self
                .statusline_last_run
                .is_some_and(|t| t.elapsed() < STATUSLINE_DEBOUNCE);
        if self.statusline_running || debounced {
            if is_draw && !redraw_of_result {
                self.statusline_dirty = true;
            }
            return;
        }
        if is_draw {
            self.statusline_dirty = false;
        }
        let _ = tx.send(trigger);
    }

    /// The status-line refresh timer, when configured.
    fn statusline_tick(&self, runtime: &AgentRuntime) -> Option<Duration> {
        // A scheduled trigger is a no-op without a script or mid-run, so a zero tick there
        // would spin the loop.
        if self.statusline_command.is_none() || self.statusline_running {
            return None;
        }
        let since = self
            .statusline_last_run
            .map_or(Duration::MAX, |t| t.elapsed());
        // The trailing run owed for a dropped draw trigger; waking only once the debounce
        // has passed keeps it from spinning.
        let owed = self
            .statusline_dirty
            .then(|| STATUSLINE_DEBOUNCE.saturating_sub(since));
        let scheduled = runtime
            .config
            .statusline
            .refresh_interval_secs
            .map(|secs| Duration::from_secs(secs).saturating_sub(since));
        [owed, scheduled].into_iter().flatten().min()
    }

    /// Builds the status-line payload from live state.
    async fn build_statusline_payload(&self, runtime: &AgentRuntime) -> statusline::Payload {
        let app = &self.app;
        let model = app.model.clone();
        let cwd = app.cwd.clone();
        let project_dir = app.primary_root.clone();
        let added_dirs: Vec<String> = runtime
            .state
            .scope()
            .roots()
            .iter()
            .skip(1)
            .filter(|root| {
                Some(root.as_path()) != runtime.state.scratch.as_deref()
                    && Some(root.as_path()) != runtime.state.memory_root.as_deref()
            })
            .map(|root| root.display().to_string())
            .collect();
        let session_id = runtime.session.id.clone();
        let version = env!("CARGO_PKG_VERSION").to_string();
        let effort = app.effort;
        let mode = app.mode;
        let guardian = runtime.state.guardian();
        let guardian_model = guardian
            .unavailable_reason()
            .is_none()
            .then(|| guardian.label().to_string());
        let guardian_off = app.guardian_off;
        let recent_verdicts = app.recent_verdicts();
        let account_usage = app.usage.clone();
        let context = match runtime.context_usage().await {
            Ok(usage) => (Some(usage.total()), usage.window),
            Err(_) => (None, None),
        };
        let (cost_total_usd, _) = session_cost(runtime.state.usage_ledger());
        statusline::build_payload(
            model,
            &cwd,
            &project_dir,
            added_dirs,
            session_id,
            version,
            effort,
            mode,
            guardian_model,
            guardian_off,
            recent_verdicts,
            account_usage,
            context.0,
            context.1,
            cost_total_usd,
        )
        .with_afk(self.app.afk, self.app.afk_stopped)
        .with_activity(&runtime.activity().borrow())
    }

    /// Runs the configured command with the given payload, publishing the result back to
    /// `app.command_line`. Spawns a `'static` task so the run loop never awaits the script.
    fn run_statusline(&mut self, payload: statusline::Payload) {
        if self.statusline_running {
            return;
        }
        let Some(command) = self.statusline_command.clone() else {
            return;
        };
        let result_tx = self.statusline_result_tx.clone();
        self.statusline_running = true;
        self.statusline_dirty = false;
        self.statusline_last_run = Some(std::time::Instant::now());
        self.statusline_task = Some(tokio::spawn(async move {
            let _ = result_tx.send(command.run(&payload).await);
        }));
    }

    /// Applies finished status-line results if any arrived. Returns true when a new line
    /// landed, so the caller can redraw before parking in the select.
    fn finish_statusline(&mut self) -> bool {
        let mut landed = false;
        while let Ok(line) = self.statusline_result_rx.try_recv() {
            self.statusline_running = false;
            self.statusline_result_redraw = true;
            // Debounce from the finish: a slow script must not retrigger on the redraw
            // its own result causes.
            self.statusline_last_run = Some(std::time::Instant::now());
            if let Some(line) = line {
                self.app.command_line = Some(line);
                landed = true;
            }
        }
        landed
    }

    /// Drains queued status-line triggers and returns whether at least one was pending.
    fn drain_statusline_triggers(&mut self) -> bool {
        let rx = match &mut self.statusline_rx {
            Some(rx) => rx,
            None => return false,
        };
        let mut due = false;
        while let Ok(trigger) = rx.try_recv() {
            due = true;
            if matches!(trigger, StatuslineTrigger::Draw)
                && self
                    .statusline_last_run
                    .is_some_and(|t| t.elapsed() < STATUSLINE_DEBOUNCE)
            {
                due = false;
                self.statusline_dirty = true;
            }
        }
        due
    }

    /// Points each role's poller at its account's quota source and takes the last snapshots.
    fn sync_usage(&mut self, runtime: &AgentRuntime) {
        let guardian = runtime.guardian_quota();
        let targets = usage_targets([
            (
                UsageRole::Main,
                &runtime.models.main.reference.account,
                runtime.models.main.quota.as_ref(),
            ),
            (
                UsageRole::Guardian,
                guardian.as_ref().map_or("", |(account, _)| account),
                guardian.as_ref().map(|(_, source)| source),
            ),
        ]);
        let mut quotas = [None, None];
        for (i, target) in targets.iter().enumerate() {
            self.quota[i].point(target.as_ref().map(|t| t.source));
            let snapshot = self.quota_rx[i].borrow_and_update().clone();
            let Some(target) = target else { continue };
            if let Some(error) = &snapshot.error
                && warn_once(&mut self.quota_warned, target.account)
            {
                runtime.approver().warn(&format!(
                    "could not read the {} quota: {}",
                    snapshot.name,
                    chain(error.as_ref())
                ));
            }
            quotas[i] = snapshot.quota;
        }
        self.app.usage = usage_entries(&targets, quotas);
        self.app.usage_as_of = SystemTime::now();
    }

    /// The list below the status line, from the tree as it stands now.
    fn refresh_agent_list(
        &mut self,
        rows: &[fontaine_sdk::agents::tree::AgentRow],
        task_owners: &HashSet<String>,
        main_writing: u64,
    ) {
        let list = &mut self.app.agent_list;
        list.forget_running(rows);
        let shown = agent_list::rows(
            rows,
            self.app.viewing.as_deref(),
            self.app.agent_list.dismissed(),
            task_owners,
            std::time::Instant::now(),
            main_writing,
        );
        self.app.agent_list.set_rows(shown);
        self.app.agent_summaries = crate::remote::summarize_agents(rows);
        // A call whose agent stopped never gets a result, and would hold the live area.
        for row in rows.iter().filter(|row| !row.status.is_running()) {
            if let Some(view) = self.app.agent_views.get_mut(&row.id) {
                view.transcript.interrupt_pending();
            }
        }
    }

    /// Brings the agents panel up to date with the tree and the jobs.
    fn refresh_panel(
        &mut self,
        runtime: &AgentRuntime,
        rows: &[fontaine_sdk::agents::tree::AgentRow],
    ) {
        let panel_rows: Vec<PanelRow> = rows
            .iter()
            .map(|row| PanelRow {
                id: row.id.clone(),
                name: row.name.clone(),
                agent_type: row.agent_type.clone(),
                model: row.model.clone(),
                status: row.status,
                tokens: row.spend.tokens(),
                token_budget: row.budget.tokens,
                cost_usd: row.spend.cost_usd,
                cost_budget: row.budget.cost_usd,
                unpriced_tokens: row.spend.unpriced_tokens,
                estimated: row.spend.estimated,
                depth: row.depth,
                writing: row.writing,
                idle: row.idle,
                stopped_because: row.exhausted.map(|why| why.describe_with(trimmed_count)),
            })
            .collect();
        let job_rows: Vec<JobRow> = runtime
            .jobs()
            .snapshot()
            .into_iter()
            .map(|job| JobRow {
                id: job.id,
                command: job.command,
                monitor: job.monitor,
                age: job.age,
                running: job.running,
                state: job.state,
            })
            .collect();
        let tree = runtime.state.agents();
        let board: Vec<BoardRow> = tree.teams().map_or_else(Vec::new, |teams| {
            teams
                .boards
                .all()
                .into_iter()
                .flat_map(|(board_owner, tasks)| {
                    let board = tree.name_of(&board_owner);
                    tasks.into_iter().map(move |task| (board.clone(), task))
                })
                .map(|(board, task)| BoardRow {
                    board,
                    id: task.id,
                    title: task.title,
                    status: task.status.as_str().to_string(),
                    owner: task.owner.as_deref().map(|owner| tree.name_of(owner)),
                    blocked_by: task.blocked_by,
                })
                .collect()
        });
        if let Some(panel) = &mut self.app.agents {
            panel.set_rows(panel_rows);
            panel.set_jobs(job_rows);
            panel.set_board(board);
        }
    }

    fn on_prompt(&mut self, runtime: Option<&AgentRuntime>, prompt: Prompt) {
        let prompt = if self.app.afk {
            match answer_unattended(prompt) {
                Ok(()) => return,
                Err(prompt) => prompt,
            }
        } else {
            prompt
        };
        match prompt {
            // The call's turn was cut short while the prompt sat in the queue.
            Prompt::Ask(_, reply, _) if reply.is_closed() => {}
            Prompt::Unavailable(_, reply) if reply.is_closed() => {}
            Prompt::UsagePaused(_, reply) if reply.is_closed() => {}
            Prompt::Question(_, _, reply, _) if reply.is_closed() => {}
            Prompt::Elicit(_, reply) if reply.is_closed() => {}
            Prompt::Elicit(request, reply) => self.app.begin_elicitation(*request, reply),
            Prompt::Question(agent, questions, reply, by) => {
                self.app
                    .begin_question_with(agent, questions, reply, Some(by));
            }
            Prompt::Ask(request, reply, by) => {
                self.app.begin_approval_with(*request, reply, Some(by));
            }
            Prompt::Unavailable(info, reply) => {
                let candidates = runtime.map_or_else(Vec::new, AgentRuntime::guardian_candidates);
                self.app
                    .begin_unavailable(UnavailablePrompt::new(*info, candidates, reply));
            }
            Prompt::UsagePaused(info, reply) => {
                let candidates =
                    runtime.map_or_else(Vec::new, |runtime| runtime.usage_switch_candidates(&info));
                self.app
                    .begin_usage_pause(UsagePausePrompt::new(*info, candidates, reply));
            }
            Prompt::Notice(severity, message) => {
                if severity == fontaine_sdk::core::notice::Severity::Warning {
                    self.app.remember_warning(&message);
                }
                self.app.transcript.push_notice(Notice {
                    severity,
                    headline: message,
                    hint: None,
                })
            }
        }
    }

    /// Handles what queued up during a turn that has ended: the asks belong to calls that no
    /// longer exist, so they are dropped, but notices still count.
    fn drain_prompts(&mut self) {
        while let Ok(prompt) = self.prompts.try_recv() {
            let prompt = if self.app.afk {
                match answer_unattended(prompt) {
                    Ok(()) => continue,
                    Err(prompt) => prompt,
                }
            } else {
                prompt
            };
            match prompt {
                Prompt::Notice(severity, message) => {
                    if severity == fontaine_sdk::core::notice::Severity::Warning {
                        self.app.remember_warning(&message);
                    }
                    self.app.transcript.push_notice(Notice {
                        severity,
                        headline: message,
                        hint: None,
                    })
                }
                // A subagent's call is still waiting for its answer.
                Prompt::Ask(request, reply, by)
                    if request.agent != ROOT_AGENT && !reply.is_closed() =>
                {
                    self.app.begin_approval_with(*request, reply, Some(by));
                }
                // Asked while no call was in flight, so the request is still open.
                Prompt::Elicit(request, reply) if !reply.is_closed() => {
                    self.app.begin_elicitation(*request, reply);
                }
                // The pause outlives the turn that met it.
                Prompt::UsagePaused(info, reply) if !reply.is_closed() => {
                    self.app
                        .begin_usage_pause(UsagePausePrompt::new(*info, Vec::new(), reply));
                }
                Prompt::Ask(..)
                | Prompt::Unavailable(..)
                | Prompt::UsagePaused(..)
                | Prompt::Question(..)
                | Prompt::Elicit(..) => {}
            }
        }
    }

    /// Switches the session's mode and keeps what the surface reads of it in step. A stretch the
    /// switch ends waits in `pending_afk_review`; entering AFK closes the prompts already open.
    /// Returns whether the mode changed.
    pub(crate) fn change_mode(
        &mut self,
        runtime: &AgentRuntime,
        to: PermissionMode,
        source: AfkSource,
        remote: Option<RemoteSender>,
    ) -> Result<bool, AfkRefusal> {
        let change = runtime.state.set_mode(to, source, remote)?;
        self.app.mode = runtime.state.mode();
        self.app.afk = runtime.state.afk_on();
        if let Some(stretch) = change.closed_stretch {
            self.pending_afk_review.push(stretch);
        }
        if change.changed && to == PermissionMode::Afk {
            let closed = self.app.answer_for_afk();
            if closed > 0 {
                self.app.transcript.notice(format!(
                    "AFK mode: {closed} open prompt(s) answered as denied or unavailable"
                ));
            }
        }
        Ok(change.changed)
    }

    /// Switches to `to` and tells the human what the new mode means: the one path under both the
    /// mode key and a paired device's mode control. `deferred` is true while work is in progress,
    /// when leaving AFK mode only queues the stretch's review for when that work ends. A mode the
    /// session already has changes nothing and says nothing.
    pub(crate) fn switch_mode(
        &mut self,
        runtime: &AgentRuntime,
        to: PermissionMode,
        source: AfkSource,
        remote: Option<RemoteSender>,
        deferred: bool,
    ) -> Result<bool, AfkRefusal> {
        let pending_before = self.pending_afk_review.len();
        if !self.change_mode(runtime, to, source, remote)? {
            return Ok(false);
        }
        if to.rules() == PermissionMode::Auto {
            self.announce_auto(runtime);
        }
        if to == PermissionMode::Afk {
            let leave =
                statusbar::cycle_keys(&self.app).unwrap_or_else(|| "the mode key".to_string());
            self.app.transcript.notice(format!(
                "AFK mode on: nothing is asked of you while you are away. Each call that would have needed approval is denied, and the model is told to finish the work that is allowed or stop and report. {leave} leaves it; /afk report shows what happened."
            ));
        } else if deferred && self.pending_afk_review.len() > pending_before {
            self.app
                .transcript
                .notice("AFK mode off; the stretch is reviewed when this work ends");
        }
        Ok(true)
    }

    /// One press of the mode key; AFK mode, when refused, is skipped.
    pub(crate) fn cycle_mode(&mut self, runtime: &AgentRuntime, deferred: bool) {
        let mut to = statusbar::next_mode(runtime.state.mode());
        if let Err(refusal) = self.switch_mode(runtime, to, AfkSource::Cycle, None, deferred) {
            self.app.transcript.error(refusal.to_string());
            to = statusbar::next_mode(to);
            self.switch_mode(runtime, to, AfkSource::Cycle, None, deferred)
                .expect("only entering AFK mode is refused");
        }
    }

    /// Reviews the AFK stretches the human left since the last review: the evasion assessment,
    /// then the outcome. Runs at once when nothing is in progress and otherwise when it ends.
    pub(crate) async fn review_afk_exits(&mut self, runtime: &AgentRuntime) {
        if self.quitting() || self.pending_afk_review.is_empty() {
            return;
        }
        // The assessment is a guardian round-trip that must not read as an idle session, whichever
        // loop reached this.
        let _scope = runtime.state.activity().turn_scope();
        for stretch in std::mem::take(&mut self.pending_afk_review) {
            self.app
                .transcript
                .notice("AFK mode off. Reviewing what happened…");
            self.draw(runtime);
            runtime.assess_afk(stretch).await;
            match runtime.afk_reports(true) {
                Ok(reports) => {
                    if let Some(report) = reports
                        .iter()
                        .find(|report| report.stretch.started_seq == stretch)
                    {
                        self.app
                            .transcript
                            .notice(reports::afk_outcome_notice(report));
                    }
                }
                Err(e) => self.app.transcript.error(chain(&e)),
            }
        }
    }

    /// What the human should know on entering `auto`: the allow rules it sets aside, and a
    /// guardian that cannot be asked.
    pub(crate) fn announce_auto(&mut self, runtime: &AgentRuntime) {
        if let Some(notice) = runtime.setup_notice_on_auto() {
            self.app.transcript.push_notice(notice);
        }
        let suspended = runtime.state.suspended_allow_rules();
        if !suspended.is_empty() {
            self.app.transcript.notice(format!(
                "auto mode sets aside these broad allow rules while it is on: {}",
                suspended.join(", ")
            ));
        }
        let guardian = runtime.state.guardian();
        if let Some(reason) = guardian.unavailable_reason() {
            let fix = match signed_out_guardian_account(runtime) {
                Some(account) => format!("sign it in with /login {account}"),
                None => "fix it with /guardian-model".to_string(),
            };
            self.app.transcript.error(format!(
                "the guardian model {} is unavailable ({reason}); calls that need it are denied until you {fix}",
                guardian.label()
            ));
        }
    }

    /// A guardian whose account is signed out, told at startup in the modes that have no other
    /// notice of it.
    pub(crate) fn announce_signed_out_guardian(&mut self, runtime: &AgentRuntime) {
        if let Some(account) = signed_out_guardian_account(runtime) {
            self.app.transcript.warning(
                format!(
                    "the guardian's account `{account}` is not signed in; /login {account} signs it in"
                ),
                None,
            );
        }
    }

    pub(crate) async fn run(&mut self, runtime: &mut AgentRuntime, launch_dir: &Path) {
        self.trigger_statusline(StatuslineTrigger::Scheduled);
        let tree = runtime.state.agents().clone();
        loop {
            // Registered before the tree is read: a child that finishes between the read and
            // the wait would otherwise go unseen until the next key.
            let changed = tree.changed().notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let display = tree.display_changed().notified();
            tokio::pin!(display);
            display.as_mut().enable();
            if self.quitting() {
                return;
            }
            // Input already waiting is served before anything starts on its own, so a quit
            // that is queued cannot lose to a notification, a scheduled prompt or a goal step.
            let buffered = match self.input.try_recv() {
                Ok(input) => Some(input),
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => return,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => None,
            };
            if buffered.is_none() && self.drain_deferred(runtime).await.is_break() {
                return;
            }
            if buffered.is_none() {
                self.announce_blocked(runtime).await;
            }
            // What devices queued runs like typed input, even while AFK is blocked: a paired
            // device is the user's own. Checked every pass, not only on a wake-up, so a line a
            // closed dialog or picker had been holding is not stranded.
            if buffered.is_none()
                && Box::pin(self.remote_idle(runtime, launch_dir))
                    .await
                    .is_break()
            {
                return;
            }
            // While AFK is blocked or stopped nothing the user did not type may start a turn:
            // not news, not a scheduled prompt, not a goal step. Jobs stay listed, not deleted.
            let held = buffered.is_some() || runtime.unattended_blocked().is_some();
            // A subagent that finished while nothing was running has news for the
            // main conversation, which gets a turn of its own to read it.
            if !held && tree.has_notifications(ROOT_AGENT) {
                if self.notification_turn(runtime, launch_dir).await.is_break() {
                    return;
                }
                continue;
            }
            let mut tick = None;
            if runtime.config.schedule.enabled && !held {
                let scheduler = runtime.session.scheduler().clone();
                if let Some(fired) = scheduler.due() {
                    self.show_scheduler_warning(runtime);
                    if self
                        .scheduled_turn(runtime, launch_dir, fired)
                        .await
                        .is_break()
                    {
                        return;
                    }
                    continue;
                }
                self.show_scheduler_warning(runtime);
                tick = scheduler.until_next_wake().map(|wait| wait.min(IDLE_POLL));
            }
            if !held && let Some(flow) = self.goal_step(runtime, launch_dir).await {
                if flow.is_break() {
                    return;
                }
                continue;
            }
            if !held && std::mem::take(&mut self.app.suggestion_due) {
                self.start_suggestion(runtime).await;
            }
            // Elapsed times in the agent list, and the end of an ended row's 30 seconds there,
            // are shown without anything else happening.
            self.draw(runtime);
            let list_tick = self.app.agent_list.counts_time().then_some(LIST_TICK);
            let statusline_tick = self.statusline_tick(runtime);
            let checkin_tick = if held {
                None
            } else {
                runtime.goal_checkin_wait(true)
            };
            let tick = soonest_tick(&self.app, &[tick, list_tick, statusline_tick, checkin_tick]);
            if self.finish_statusline() {
                // A run finished between wakeups: redraw now rather than parking with an
                // undrawn line.
                continue;
            }
            if self.drain_statusline_triggers() {
                let payload = self.build_statusline_payload(runtime).await;
                self.run_statusline(payload);
            }
            let [main_quota, guardian_quota] = &mut self.quota_rx;
            let mut statusline_rx = self.statusline_rx.as_mut();
            let statusline_result_rx = &mut self.statusline_result_rx;
            let afk_stops = &mut self.afk_stops;
            let activity = &mut self.activity;
            let mut activity_changed = false;
            let mut suggestion_reply = self
                .app
                .pending_suggestion
                .as_mut()
                .map(|pending| &mut pending.reply);
            let mut stopped = false;
            let action = if let Some(input) = buffered {
                self.act_on(runtime, input)
            } else {
                tokio::select! {
                    // A stop tripped while the main turn is idle, such as by a running subagent.
                    Ok(()) = afk_stops.changed() => {
                        stopped = true;
                        Action::None
                    }
                    input = self.input.recv() => match input {
                        Some(input) => self.act_on(runtime, input),
                        None => return,
                    },
                    Some(prompt) = self.prompts.recv() => {
                        self.on_prompt(Some(runtime), prompt);
                        Action::None
                    }
                    Some(first) = self.agent_events.recv() => {
                        self.on_agent_events(runtime, first);
                        Action::None
                    }
                    Some(_trigger) = async {
                        match statusline_rx.as_mut() {
                            Some(rx) => rx.recv().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let payload = self.build_statusline_payload(runtime).await;
                        self.run_statusline(payload);
                        Action::None
                    }
                    // A finished run wakes the loop so its line lands in the bar without
                    // waiting for an unrelated event.
                    Some(line) = statusline_result_rx.recv() => {
                        self.statusline_running = false;
                        self.statusline_result_redraw = true;
                        self.statusline_last_run = Some(std::time::Instant::now());
                        if let Some(line) = line {
                            self.app.command_line = Some(line);
                        }
                        Action::None
                    }
                    // A task that was ended without an answer reads as no suggestion.
                    reply = async {
                        match suggestion_reply.as_mut() {
                            Some(reply) => reply.await.ok().flatten(),
                            None => std::future::pending().await,
                        }
                    } => {
                        self.app.pending_suggestion = None;
                        if let Some(text) = reply {
                            self.app.set_suggestion(text);
                        }
                        Action::None
                    }
                    _ = &mut changed => Action::None,
                    _ = &mut display => Action::None,
                    Ok(()) = main_quota.changed() => Action::None,
                    Ok(()) = guardian_quota.changed() => Action::None,
                    // Marked seen here, so a publish made while the loop was not parked is
                    // not seen twice and the arm does not spin.
                    Ok(()) = activity.changed() => {
                        activity.borrow_and_update();
                        activity_changed = true;
                        Action::None
                    }
                    () = async {
                        match tick {
                            Some(wait) => tokio::time::sleep(wait).await,
                            None => std::future::pending().await,
                        }
                    } => Action::None,
                }
            };
            if activity_changed {
                self.trigger_statusline(StatuslineTrigger::Draw);
            }
            if stopped {
                self.afk_stopped(runtime).await;
            }
            self.finish_statusline();
            if matches!(action, Action::None)
                && statusline_tick.is_some_and(|t| t == Duration::ZERO)
            {
                self.trigger_statusline(StatuslineTrigger::Scheduled);
            }
            match action {
                Action::Quit => return,
                Action::CycleMode => {
                    self.cycle_mode(runtime, false);
                    self.review_afk_exits(runtime).await;
                }
                Action::Submit(text, attachments) => {
                    self.remember(&text);
                    if self
                        .submit(runtime, launch_dir, text, attachments)
                        .await
                        .is_break()
                    {
                        return;
                    }
                }
                Action::AttachClipboard => self.attach_clipboard(runtime).await,
                Action::Shell(command) => {
                    self.remember(&format!("!{command}"));
                    if self.shell(runtime, command).await.is_break() {
                        return;
                    }
                }
                Action::EditQueued => self.edit_queued(runtime),
                Action::CancelWakeup => self.cancel_wakeup(runtime),
                Action::RetryDenied(index) => self.retry_denied(runtime, index),
                Action::Guardian(answer) => self.answer_unavailable(runtime, answer).await,
                Action::UsagePause(answer) => self.answer_usage_pause(runtime, answer).await,
                Action::ResumeSession(id) => {
                    if self.switch_to(runtime, &id).is_break() {
                        return;
                    }
                }
                Action::OpenRewind => self.open_rewind(runtime),
                Action::SelectRewind(turn) => self.offer_rewind(runtime, turn),
                Action::Rewind {
                    plan,
                    what,
                    overwrite_changed,
                } => {
                    self.run_rewind(runtime, plan, what, overwrite_changed)
                        .await
                }
                Action::KillAgent(id) => self.kill_agent(runtime, &id),
                Action::MessageAgent { id, text } => self.message_agent(runtime, id, text),
                Action::KillJob(id) => self.kill_job(runtime, &id),
                Action::PickModel(purpose, reference) => {
                    self.apply_pick(runtime, purpose, &reference).await;
                }
                Action::Providers(request) => self.provider_request(runtime, request).await,
                Action::Config(change) => self.config_change(runtime, change),
                Action::OpenPicker(slot) => self.open_config_picker(runtime, slot).await,
                Action::Server(_)
                | Action::None
                | Action::Interrupt
                | Action::Queue(_)
                | Action::Command { .. }
                | Action::GuardianOff(_)
                | Action::Pairing(_)
                | Action::CopyTicket
                | Action::Bug(_)
                | Action::AfkReview(_)
                | Action::SkillTrust(_)
                | Action::PluginApprove(_)
                | Action::SetupReview(_)
                | Action::SetupComposition(_) => {}
            }
        }
    }

    /// Asks for a prompt suggestion on a task, so the idle loop is never held up by the model.
    /// The skip checks and the transcript read are a short store read, awaited here.
    async fn start_suggestion(&mut self, runtime: &AgentRuntime) {
        if !self.app.input.is_empty()
            || self.app.viewing.is_some()
            || self.app.wakeup_pending
            || self.app.linear
        {
            return;
        }
        let inputs = SuggestionInputs {
            enabled: runtime.config.tui.prompt_suggestions,
            mode: runtime.state.mode(),
            last_turn_finished: self.app.last_turn_finished,
            completed_turns: self.app.completed_turns,
            unused_streak: self.app.unused_suggestions,
            last_turn_automatic: self.app.automatic_turn,
        };
        let Some(prepared) = runtime.prepare_prompt_suggestion(&inputs).await else {
            return;
        };
        let (reply, answer) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = reply.send(prepared.run().await);
        });
        self.app.pending_suggestion = Some(crate::app::PendingSuggestion::new(task, answer));
    }

    /// The notice lands where the human is looking: an agent's view, or the main chat.
    fn kill_agent(&mut self, runtime: &AgentRuntime, id: &str) {
        let label = agent_label(runtime, id);
        if runtime.kill_agent(id) {
            self.app.shown_mut().notice(format!("killed {label}"));
        }
    }

    /// Delivers what the human typed in an agent's view. A running agent reads it with its next
    /// tool result, which the view shows dimmed until then; an ended one starts another run.
    pub(crate) fn message_agent(&mut self, runtime: &AgentRuntime, id: String, text: String) {
        let outcome = runtime.message_agent(&id, text.clone());
        self.delivered(&agent_label(runtime, &id), &text, outcome);
    }

    fn delivered(&mut self, label: &str, text: &str, outcome: Result<Delivered, MessageRefusal>) {
        match outcome {
            Ok(Delivered::Queued) => self.remember(text),
            Ok(Delivered::Resumed) => {
                self.remember(text);
                self.app.transcript.notice(format!("you resumed {label}"));
            }
            Ok(Delivered::HandedToResume) => {
                self.remember(text);
                self.app.shown_mut().notice(format!(
                    "{label} ended as your message arrived; it was handed to its resume (a warning follows if that resume was refused)"
                ));
            }
            Err(refusal) => {
                self.app.shown_mut().notice(refusal.notice(label));
                self.app.restore_to_input(text);
            }
        }
    }

    /// A background job killed from the panel; the model is told by the job's own note.
    fn kill_job(&mut self, runtime: &AgentRuntime, id: &str) {
        if runtime.jobs().kill_by_user(id) {
            self.app.transcript.notice(format!("killed {id}"));
        }
    }

    async fn submit(
        &mut self,
        runtime: &mut AgentRuntime,
        launch_dir: &Path,
        text: String,
        attachments: Vec<PendingAttachment>,
    ) -> std::ops::ControlFlow<()> {
        use std::ops::ControlFlow::{Break, Continue};
        // From the prompt hook and a skill's expansion through the turn that follows.
        let _scope = runtime.state.activity().turn_scope();
        match parse_command(&text) {
            // /loop is never dispatched here or queued: it needs the loop's own
            // first-iteration bookkeeping.
            Some(Command::Loop(argument)) => {
                self.return_attachments(attachments);
                return self
                    .loop_command(runtime, launch_dir, &text, &argument)
                    .await;
            }
            Some(command) => {
                if !attachments.is_empty() {
                    // Commands run, not send; the chips wait for a real message.
                    self.return_attachments(attachments);
                    self.app.transcript.notice(
                        "attachments are sent with a message, not a command; they stay in the input",
                    );
                }
                match self
                    .dispatch_command(runtime, launch_dir, command, &text, false)
                    .await
                {
                    Break(()) => Break(()),
                    // A picker or dialog the command opened is served by the idle loop.
                    Continue(
                        CommandOutcome::Done
                        | CommandOutcome::Cleared
                        | CommandOutcome::AwaitingModal,
                    ) => Continue(()),
                    Continue(CommandOutcome::Turn(submission)) => {
                        self.converse(
                            runtime,
                            launch_dir,
                            VecDeque::from([submission]),
                            MessageOrigin::Prompt,
                        )
                        .await
                    }
                }
            }
            None => {
                let submission = if attachments.is_empty() {
                    Submission::Message(text)
                } else {
                    Submission::Attached { text, attachments }
                };
                self.converse(
                    runtime,
                    launch_dir,
                    VecDeque::from([submission]),
                    MessageOrigin::Prompt,
                )
                .await
            }
        }
    }

    /// Puts attachments the input sent with a command or a refused send back as chips.
    fn return_attachments(&mut self, attachments: Vec<PendingAttachment>) {
        for pending in attachments {
            self.app.input.attach(pending);
        }
    }

    /// Ctrl+V: read the clipboard image into the session scratch directory and chip it. No
    /// image on the clipboard is a one-line notice, not an error. Blocking clipboard
    /// programs run off the executor's threads.
    async fn attach_clipboard(&mut self, runtime: &AgentRuntime) {
        if self.app.viewing.is_some() {
            self.app
                .shown_mut()
                .notice("attachments can only be sent from the main conversation");
            return;
        }
        let Some(scratch) = runtime.state.scratch.clone() else {
            self.app.attach_notice =
                Some("this session has no scratch directory for attachments".into());
            return;
        };
        let launcher = rig_tools::process::Launcher::default()
            .without_env(runtime.scrub_env().iter().cloned());
        let read =
            tokio::task::spawn_blocking(move || crate::clipboard::read_image(&launcher, &scratch))
                .await;
        match read {
            Ok(Ok(crate::clipboard::ImageRead {
                path: Some(path), ..
            })) => {
                let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                let label = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "clipboard".to_string());
                // `read_image` sniffs before saving and names the file by the type.
                let media = match path.extension().and_then(|ext| ext.to_str()) {
                    Some("jpg" | "jpeg") => {
                        PendingMedia::Image(rig_core::message::ImageMediaType::JPEG)
                    }
                    Some("gif") => PendingMedia::Image(rig_core::message::ImageMediaType::GIF),
                    Some("webp") => PendingMedia::Image(rig_core::message::ImageMediaType::WEBP),
                    _ => PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
                };
                if size > MAX_ATTACHMENT_BYTES {
                    self.app.attach_notice = Some(format!(
                        "{label} is {} and was not attached: attachments are capped at {}",
                        fontaine_sdk::tools::notebook::human_size(size),
                        fontaine_sdk::tools::notebook::human_size(MAX_ATTACHMENT_BYTES),
                    ));
                    return;
                }
                self.app.input.attach(PendingAttachment {
                    label,
                    path,
                    media,
                    size,
                });
                if !self.app.model_accepts_images {
                    self.app.attach_notice = Some("model does not accept images".into());
                }
            }
            Ok(Ok(read)) => self.app.attach_notice = Some(crate::clipboard::no_image_notice(&read)),
            Ok(Err(e)) => {
                self.app.attach_notice = Some(format!("the clipboard could not be read: {e}"));
            }
            Err(e) => self.app.attach_notice = Some(format!("the clipboard read failed: {e}")),
        }
    }

    /// Dispatches one parsed command exactly as the idle prompt would, so a queued command
    /// that executes after a turn does what it would have done had it been typed then.
    /// `raw` is the line as typed, recorded for skills, `/goal` and `/init`. `has_pending` is
    /// whether older queued submissions still wait, which refuses session switches. Turn-
    /// starting arms hand the turn back as a submission instead of running it, so no async
    /// recursion forms.
    pub(crate) async fn dispatch_command(
        &mut self,
        runtime: &mut AgentRuntime,
        launch_dir: &Path,
        command: Command,
        raw: &str,
        has_pending: bool,
    ) -> std::ops::ControlFlow<(), CommandOutcome> {
        // In an agent's view the command's notices belong in the view the human is looking at.
        let mark = self.app.notice_mark();
        let outcome = self
            .dispatch_inner(runtime, launch_dir, command, raw, has_pending)
            .await;
        self.app.move_notices_to_shown(mark);
        outcome
    }

    async fn dispatch_inner(
        &mut self,
        runtime: &mut AgentRuntime,
        launch_dir: &Path,
        command: Command,
        raw: &str,
        has_pending: bool,
    ) -> std::ops::ControlFlow<(), CommandOutcome> {
        use std::ops::ControlFlow::{Break, Continue};
        if command.runs_mid_turn() {
            self.run_immediate(runtime, &command);
            return Continue(CommandOutcome::Done);
        }
        match command {
            Command::Exit => {
                self.request_quit(runtime);
                Break(())
            }
            // /loop never reaches here: the idle path keeps its direct arm, and mid-turn it
            // is refused, not queued.
            Command::Loop(_) => Continue(CommandOutcome::Done),
            Command::AddDir(path) => {
                self.add_dir(runtime, launch_dir, &path);
                Continue(CommandOutcome::Done)
            }
            Command::OutputStyle(name) => {
                self.output_style(runtime, &name);
                Continue(CommandOutcome::Done)
            }
            Command::Model(reference) => {
                if reference.is_empty() {
                    self.open_model_picker(runtime, None).await;
                    Continue(CommandOutcome::AwaitingModal)
                } else {
                    self.model(runtime, &reference).await;
                    Continue(CommandOutcome::Done)
                }
            }
            Command::Effort(level) => {
                self.effort(runtime, &level).await;
                Continue(CommandOutcome::Done)
            }
            Command::GuardianModel(reference) => {
                if reference.is_empty() {
                    self.open_guardian_picker(runtime).await;
                    Continue(CommandOutcome::AwaitingModal)
                } else {
                    self.guardian_model(runtime, &reference).await;
                    Continue(CommandOutcome::Done)
                }
            }
            Command::GuardianDisable => match self.guardian_disable(runtime).await {
                Break(()) => Break(()),
                Continue(()) => Continue(CommandOutcome::Done),
            },
            Command::Mcp(argument) => {
                self.mcp_command(runtime, &argument).await;
                Continue(CommandOutcome::Done)
            }
            Command::Skills(argument) if !argument.is_empty() => {
                match self.skills_command(runtime, &argument).await {
                    Break(()) => Break(()),
                    Continue(()) => Continue(CommandOutcome::Done),
                }
            }
            Command::Plugin(argument) if !argument.is_empty() => {
                match self.plugin_command(runtime, &argument).await {
                    Break(()) => Break(()),
                    Continue(()) => Continue(CommandOutcome::Done),
                }
            }
            Command::ReloadPlugins => {
                self.reload_plugins(runtime).await;
                Continue(CommandOutcome::Done)
            }
            Command::AutoModeSetup => match self.auto_mode_setup(runtime).await {
                Break(()) => Break(()),
                Continue(()) => Continue(CommandOutcome::Done),
            },
            Command::GuardianEnable => {
                self.guardian_enable(runtime);
                Continue(CommandOutcome::Done)
            }
            Command::Afk(argument) => match self.afk_command(runtime, &argument).await {
                Break(()) => Break(()),
                Continue(()) => Continue(CommandOutcome::Done),
            },
            Command::Login(account) => {
                self.login(runtime, &account).await;
                // The dialog stays open after the log-in it started; replay waits for it.
                Continue(CommandOutcome::AwaitingModal)
            }
            Command::Goal(argument) => match parse_goal_arg(&argument) {
                GoalArg::Status => {
                    let status = runtime.session.goal().status(runtime.tree_spend());
                    self.app.transcript.notice(status.describe());
                    Continue(CommandOutcome::Done)
                }
                GoalArg::Clear => {
                    match runtime.clear_goal() {
                        Some(cleared) => self
                            .app
                            .transcript
                            .notice(format!("Goal cleared: {}", cleared.condition)),
                        None => self.app.transcript.notice("No goal set"),
                    }
                    Continue(CommandOutcome::Done)
                }
                GoalArg::Set(condition) => {
                    if self.refuse_if_stopped(runtime, raw) {
                        return Continue(CommandOutcome::Done);
                    }
                    match self.prompt_passes(runtime, raw).await {
                        Break(()) => return Break(()),
                        Continue(false) => return Continue(CommandOutcome::Done),
                        Continue(true) => {}
                    }
                    if let Err(e) = runtime.set_goal(&condition) {
                        runtime.clear_prompt_context();
                        self.app
                            .transcript
                            .error(fontaine_sdk::tools::error_chain::chain(&e));
                        return Continue(CommandOutcome::Done);
                    }
                    self.app
                        .transcript
                        .notice(format!("Goal set: {}", condition.trim()));
                    // The first turn is the user's: the line they typed is the intent the
                    // guardian reads, and later goal turns are harness notes.
                    runtime.append(Record::UserMessage {
                        remote: self.current_remote.clone(),
                        origin: Default::default(),
                        text: raw.to_string(),
                        attachments: Vec::new(),
                        agent: None,
                    });
                    Continue(CommandOutcome::Turn(Submission::Expanded {
                        text: raw.to_string(),
                        prompt: first_turn_prompt(&condition),
                    }))
                }
            },
            Command::Copy(argument) => {
                self.copy(&argument);
                Continue(CommandOutcome::Done)
            }
            Command::Memory(argument) => {
                self.memory(runtime, &argument);
                Continue(CommandOutcome::Done)
            }
            Command::Init(argument) => {
                if !argument.is_empty() {
                    self.app
                        .transcript
                        .error(format!("/init takes no argument, not `{argument}`"));
                    return Continue(CommandOutcome::Done);
                }
                if self.refuse_if_stopped(runtime, raw) {
                    return Continue(CommandOutcome::Done);
                }
                match self.prompt_passes(runtime, raw).await {
                    Break(()) => return Break(()),
                    Continue(false) => return Continue(CommandOutcome::Done),
                    Continue(true) => {}
                }
                let (target, existing) = instructions::init_target(&runtime.primary_root());
                // Recorded before the turn so the guardian judging the write has this intent.
                runtime.append(Record::UserMessage {
                    remote: self.current_remote.clone(),
                    origin: Default::default(),
                    text: format!("/init: create or improve {}", target.display()),
                    attachments: Vec::new(),
                    agent: None,
                });
                Continue(CommandOutcome::Turn(Submission::Expanded {
                    text: "/init".to_string(),
                    prompt: prompt::init_prompt(&target, existing),
                }))
            }
            Command::Resume(argument) => {
                if argument.is_empty() {
                    let others = session::list(&self.data_dir, Some(&self.app.primary_root))
                        .into_iter()
                        .filter(|info| info.id != runtime.session.id)
                        // Every launch writes a start, so a session nothing was said in is only noise.
                        .filter(|info| info.name.is_some() || info.first_prompt.is_some())
                        .collect();
                    self.app.resume = Some(ResumePicker::new(others, SystemTime::now()));
                    Continue(CommandOutcome::AwaitingModal)
                } else if has_pending {
                    self.refuse_switch("/resume");
                    Continue(CommandOutcome::Done)
                } else {
                    match self.switch_to(runtime, &argument) {
                        Break(()) => Break(()),
                        Continue(()) => Continue(CommandOutcome::Done),
                    }
                }
            }
            Command::Rewind(argument) => {
                if !argument.is_empty() {
                    self.app.transcript.error(format!(
                        "/rewind takes no argument, not `{argument}`; it opens a list of your prompts"
                    ));
                    Continue(CommandOutcome::Done)
                } else {
                    self.open_rewind(runtime);
                    Continue(CommandOutcome::AwaitingModal)
                }
            }
            Command::Branch(name) => {
                if has_pending {
                    self.refuse_switch("/branch");
                    Continue(CommandOutcome::Done)
                } else {
                    match self.branch(runtime, &name) {
                        Break(()) => Break(()),
                        Continue(()) => Continue(CommandOutcome::Done),
                    }
                }
            }
            Command::Rename(name) => {
                self.rename(runtime, &name);
                Continue(CommandOutcome::Done)
            }
            Command::Bug(description) => match self.bug(runtime, &description).await {
                Break(()) => Break(()),
                Continue(()) => Continue(CommandOutcome::Done),
            },
            Command::Export(path) => {
                self.export(runtime, launch_dir, &path).await;
                Continue(CommandOutcome::Done)
            }
            Command::Clear(name) => {
                if self.clear(runtime, &name).await {
                    Continue(CommandOutcome::Cleared)
                } else {
                    Continue(CommandOutcome::Done)
                }
            }
            Command::Compact(focus) => match self.compact(runtime, focus).await {
                Break(()) => Break(()),
                Continue(()) => Continue(CommandOutcome::Done),
            },
            Command::Btw(question) => match self.btw(runtime, question).await {
                Break(()) => Break(()),
                Continue(()) => Continue(CommandOutcome::Done),
            },
            Command::Context(argument) => {
                self.context(runtime, &argument).await;
                Continue(CommandOutcome::Done)
            }
            Command::Other { name, argument } => {
                // Dispatch follows the menu's priority: a skill named `mcp__*` shadows the
                // prompt row, so the skill lookup runs first; MCP dispatch takes the name
                // only when no skill answers to it and a connected prompt holds it.
                let known = runtime
                    .slash_skills()
                    .iter()
                    .any(|(skill, _, _)| *skill == name);
                if !known && name.starts_with("mcp__") {
                    let listed = runtime
                        .slash_prompts()
                        .iter()
                        .any(|(prompt, _, _)| *prompt == name);
                    if listed {
                        return self
                            .run_mcp_prompt_command(runtime, raw, &name, &argument)
                            .await;
                    }
                }
                if !known {
                    self.app.transcript.error(format!(
                        "unknown command /{name}; type / to see the commands and skills"
                    ));
                    return Continue(CommandOutcome::Done);
                }
                if self.refuse_if_stopped(runtime, raw) {
                    return Continue(CommandOutcome::Done);
                }
                match self
                    .expand_skill_command(runtime, raw, &name, &argument)
                    .await
                {
                    Break(()) => Break(()),
                    Continue(SkillRun::Prompt(prompt)) => {
                        Continue(CommandOutcome::Turn(Submission::Expanded {
                            text: raw.to_string(),
                            prompt,
                        }))
                    }
                    Continue(SkillRun::Spent) => Continue(CommandOutcome::Done),
                }
            }
            // The immediate UI set, already handled above by `runs_mid_turn`.
            _ => Continue(CommandOutcome::Done),
        }
    }

    /// Runs one of the immediate UI commands, the set [`Command::runs_mid_turn`] marks:
    /// synchronous handlers that touch only UI state, so both input loops can run them
    /// mid-turn exactly as `submit` would at an idle prompt.
    pub(crate) fn run_immediate(&mut self, runtime: &AgentRuntime, command: &Command) {
        let mark = self.app.notice_mark();
        self.run_immediate_inner(runtime, command);
        self.app.move_notices_to_shown(mark);
    }

    /// An immediate command the person typed while a remote-started turn runs: it must not
    /// inherit that turn's sender.
    pub(crate) fn run_typed_immediate(&mut self, runtime: &AgentRuntime, command: &Command) {
        let remote = self.current_remote.take();
        self.run_immediate(runtime, command);
        self.current_remote = remote;
    }

    fn run_immediate_inner(&mut self, runtime: &AgentRuntime, command: &Command) {
        match command {
            Command::Help => {
                let (skills, _) = crate::commands::skill_menu(runtime.slash_skills());
                self.app
                    .transcript
                    .notice(reports::help(&skills, &self.app.keymap));
            }
            Command::Status => self.status(runtime),
            Command::Theme(name) => self.theme(name),
            Command::Todos => self.app.toggle_todos(),
            Command::Transcript => self.app.toggle_transcript(),
            Command::Agents => self.app.agents = Some(AgentsPanel::new()),
            Command::Denied => {
                self.app.denied = Some(DeniedList::new(runtime.state.denied_calls()));
            }
            Command::Permissions => self.permissions(runtime),
            Command::Hooks => {
                self.app.transcript.notice(reports::hooks(
                    &runtime.config.hooks,
                    runtime.project_executables(),
                ));
            }
            Command::Skills(_) => {
                self.app
                    .transcript
                    .notice(reports::skills(&runtime.extensions()));
            }
            Command::Plugins | Command::Plugin(_) => self.plugins(runtime),
            // Only the bare `/mcp` runs here; `reconnect` waits on the servers and is dispatched
            // where the runtime can be borrowed mutably.
            Command::Mcp(_) => self.mcp(runtime),
            Command::Expand(argument) => self.expand(argument),
            Command::Config => self.open_config(runtime),
            Command::Recap => self.recap(runtime),
            Command::Cost => self.cost(runtime),
            Command::Vim => self.vim(),
            Command::Keybindings => self.keybindings(),
            Command::Exit => self.request_quit(runtime),
            Command::Remote(command) => self.remote_command(runtime, command),
            _ => {}
        }
    }

    /// Carries out what queued up while a turn ran and only the idle loop may do: a picked
    /// model, a session switch, settings changes and provider requests.
    pub(crate) async fn drain_deferred(
        &mut self,
        runtime: &mut AgentRuntime,
    ) -> std::ops::ControlFlow<()> {
        if self.quitting() {
            return std::ops::ControlFlow::Break(());
        }
        self.review_afk_exits(runtime).await;
        if let Some((purpose, reference)) = self.pending_pick.take() {
            self.apply_pick(runtime, purpose, &reference).await;
        }
        if let Some(id) = self.pending_resume.take() {
            // Switching now would strand undelivered input in this session's steering queue.
            if runtime.steering.has_typed() {
                self.refuse_switch("/resume");
            } else if self.switch_to(runtime, &id).is_break() {
                return std::ops::ControlFlow::Break(());
            }
        }
        while let Some(change) = self.pending_config.pop_front() {
            match change {
                ConfigKey::OpenPicker(slot) => self.open_config_picker(runtime, slot).await,
                change => self.config_change(runtime, change),
            }
        }
        while let Some(request) = self.pending_provider.pop_front() {
            self.provider_request(runtime, request).await;
        }
        if self.quitting() {
            return std::ops::ControlFlow::Break(());
        }
        std::ops::ControlFlow::Continue(())
    }

    /// Adds a submitted input to the prompt history; a history file that cannot be written is
    /// reported once.
    fn remember(&mut self, text: &str) {
        if let Some(error) = self.app.history.push(text) {
            self.app.transcript.notice(error);
        }
    }

    /// Up with messages queued: they come back into the input to be edited.
    fn edit_queued(&mut self, runtime: &AgentRuntime) {
        // Remote entries stay queued: only what the human typed goes back to the draft.
        let entries = runtime.steering.retract_typed();
        if entries.is_empty() {
            // The hook delivered them since the last draw, so the display is stale.
            self.app.queued.clear();
            self.app.recall_older();
        } else {
            let raws: Vec<&str> = entries.iter().map(|entry| entry.raw()).collect();
            self.app.restore_to_input(&raws.join("\n\n"));
        }
    }
}

/// `name (id)` for an agent in a notice, or just the id when it has no other name.
fn agent_label(runtime: &AgentRuntime, id: &str) -> String {
    let name = runtime.state.agents().name_of(id);
    if name == id {
        id.to_string()
    } else {
        format!("{name} ({id})")
    }
}

/// A role, its account name and the quota source of its model, if any.
type UsageInput<'a> = (UsageRole, &'a str, Option<&'a Arc<dyn QuotaSource>>);

/// A role's account and the source its poller is pointed at.
struct UsageTarget<'a> {
    role: UsageRole,
    account: &'a str,
    source: &'a Arc<dyn QuotaSource>,
}

/// What each role's poller points at, main first: a role without a source gets none, and the
/// guardian gets none when it is on the main account, so one account is never polled or shown
/// twice.
fn usage_targets<'a>(inputs: [UsageInput<'a>; 2]) -> [Option<UsageTarget<'a>>; 2] {
    let main_account = inputs[0].2.map(|_| inputs[0].1);
    inputs.map(|(role, account, source)| {
        if role == UsageRole::Guardian && main_account == Some(account) {
            return None;
        }
        source.map(|source| UsageTarget {
            role,
            account,
            source,
        })
    })
}

/// One entry per target; `quotas` holds each poller's last good value, `None` while there is
/// none.
fn usage_entries(
    targets: &[Option<UsageTarget<'_>>; 2],
    quotas: [Option<Quota>; 2],
) -> Vec<AccountUsage> {
    targets
        .iter()
        .zip(quotas)
        .filter_map(|(target, quota)| {
            let target = target.as_ref()?;
            Some(AccountUsage {
                role: target.role,
                account: target.account.to_string(),
                label: target.source.name().to_string(),
                quota,
            })
        })
        .collect()
}

/// A failing quota is reported once per account, not on every redraw or re-point.
fn warn_once(warned: &mut std::collections::HashSet<String>, account: &str) -> bool {
    warned.insert(account.to_string())
}

/// Answers a prompt the way `AfkApprover` would, since nobody is asked during AFK mode; hands
/// back the prompts that ask nothing.
fn answer_unattended(prompt: Prompt) -> Result<(), Prompt> {
    match prompt {
        Prompt::Ask(_, reply, _) => {
            let _ = reply.send(fontaine_sdk::core::permissions::Answer::Deny { feedback: None });
        }
        Prompt::Unavailable(_, reply) => {
            let _ = reply.send(fontaine_sdk::core::permissions::UnavailableChoice::Deny);
        }
        Prompt::Question(_, _, reply, _) => {
            let _ = reply.send(fontaine_sdk::tools::ask_user::QuestionReply::Unavailable);
        }
        Prompt::Elicit(_, reply) => {
            let _ = reply.send(fontaine_sdk::tools::mcp::ElicitReply::Cancel);
        }
        // Nobody can answer while AFK, so the pause runs to its deadline.
        Prompt::UsagePaused(_, reply) => {
            let _ = reply.send(fontaine_sdk::core::permissions::PauseChoice::Wait);
        }
        other @ Prompt::Notice(..) => return Err(other),
    }
    Ok(())
}
