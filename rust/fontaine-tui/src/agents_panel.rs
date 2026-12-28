//! The agents panel: every subagent, ended ones included, with its type, model, status
//! and spend against budget, and the background jobs. Enter on an agent shows its transcript, x
//! kills a row. An agent that ended and left the list below the status line is reached from
//! here.

use std::time::Duration;

use fontaine_sdk::agents::budget::est_mark;
use fontaine_sdk::agents::runner::ChildStatus;
use fontaine_sdk::agents::tree::ContextUse;
use fontaine_sdk::core::statusline::used_percentage;
use fontaine_sdk::tools::display::compact_count;
use fontaine_sdk::tools::jobs::format_age;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::overlay_view::{OverlayView, OverlayWidget, PanelLine, PanelText, PanelView};
use crate::picker::ListCursor;

/// One row, as the driver reads it from the agent tree.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelRow {
    pub id: String,
    pub name: String,
    pub agent_type: String,
    pub model: String,
    pub status: ChildStatus,
    pub tokens: u64,
    pub token_budget: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_budget: Option<f64>,
    /// Tokens of `tokens` that carried no price; `cost_usd` leaves them out.
    pub unpriced_tokens: u64,
    /// Whether `cost_usd` is a list-price estimate, which its figure then says.
    pub estimated: bool,
    pub depth: usize,
    /// Characters the model has written in its current step.
    pub writing: u64,
    /// What its latest request carries against its own model's window.
    pub context: Option<ContextUse>,
    /// Why it stopped early, when its budget ran out.
    pub stopped_because: Option<String>,
    /// Its turn ended and it can be woken, which is not the same as done.
    pub idle: bool,
}

/// One background job or monitor of any agent, as the driver reads it from the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRow {
    pub id: String,
    /// The name of the subagent that started it; `None` for the main agent.
    pub owner_name: Option<String>,
    pub command: String,
    pub monitor: bool,
    pub age: Duration,
    pub running: bool,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelKey {
    None,
    Close,
    Kill(String),
    KillJob(String),
    /// Enter on an agent: close the panel and show its transcript.
    View(String),
}

/// One task of an agent's board, as the driver reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardRow {
    /// The name of the agent that owns the board the task is on.
    pub board: String,
    pub id: String,
    /// Written by an agent: shown with its control characters taken out.
    pub title: String,
    pub status: String,
    /// The owner's name, when it has one.
    pub owner: Option<String>,
    pub blocked_by: Vec<String>,
}

#[derive(Default)]
pub struct AgentsPanel {
    rows: Vec<PanelRow>,
    /// The task boards, each under its owner's name, shown below the agents and the jobs; they
    /// are not selectable.
    board: Vec<BoardRow>,
    /// The background jobs, listed below the agents; the selection runs through both.
    jobs: Vec<JobRow>,
    selected: ListCursor,
}

pub fn status_label(status: ChildStatus) -> &'static str {
    match status {
        ChildStatus::Running => "running",
        ChildStatus::WaitingOnPermission => "waiting-on-permission",
        ChildStatus::Done => "done",
        ChildStatus::Killed => "killed",
        ChildStatus::BudgetExhausted => "budget-exhausted",
        ChildStatus::Failed => "failed",
    }
}

/// What a row says about its agent: one that finished its turn and can be woken is `idle`, not
/// `done`.
pub fn row_label(status: ChildStatus, idle: bool) -> &'static str {
    if idle && status == ChildStatus::Done {
        "idle"
    } else {
        status_label(status)
    }
}

/// `compact_count` without a trailing `.0` (`110k`, not `110.0k`).
pub(crate) fn trimmed_count(n: u64) -> String {
    let text = compact_count(n);
    match text.strip_suffix('k').or_else(|| text.strip_suffix('M')) {
        Some(digits) if digits.ends_with(".0") => {
            format!("{}{}", &digits[..digits.len() - 2], &text[text.len() - 1..])
        }
        _ => text,
    }
}

/// The figures `spend_text` renders.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SpendView {
    pub tokens: u64,
    pub token_budget: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_budget: Option<f64>,
    /// Tokens of `tokens` that carried no price, so `cost_usd` leaves them out.
    pub unpriced_tokens: u64,
    /// Whether `cost_usd` is a list-price estimate, which its figure then says.
    pub estimated: bool,
}

/// What an agent has spent, against its budget when it has one: the priced tokens next to their
/// price, then the unpriced tokens on their own.
pub(crate) fn spend_text(view: &SpendView) -> String {
    let SpendView {
        tokens,
        token_budget,
        cost_usd,
        cost_budget,
        unpriced_tokens,
        estimated,
    } = *view;
    let mut parts = Vec::new();
    match token_budget {
        // The cap binds on the total, so the budgeted figure is the total.
        Some(cap) => parts.push(format!(
            "{} / {} tok",
            trimmed_count(tokens),
            trimmed_count(cap)
        )),
        None => {
            let priced = tokens.saturating_sub(unpriced_tokens);
            if priced > 0 || unpriced_tokens == 0 {
                parts.push(format!("{} tok", trimmed_count(priced)));
            }
        }
    }
    let mark = est_mark(estimated);
    match (cost_usd, cost_budget) {
        (Some(spent), Some(cap)) => parts.push(format!("${spent:.4}{mark} / ${cap:.2}")),
        (Some(spent), None) => parts.push(format!("${spent:.4}{mark}")),
        (None, Some(_)) => parts.push("cost n/a".to_string()),
        (None, None) => {}
    }
    if unpriced_tokens > 0 {
        parts.push(format!("{} unpriced tok", trimmed_count(unpriced_tokens)));
    }
    parts.join(" · ")
}

/// `writing 4.2k chars`: the model's progress through a step that has not reported usage yet.
pub(crate) fn writing_text(chars: u64) -> String {
    format!("writing {} chars", trimmed_count(chars))
}

/// The share of its own model's window an agent's request fills; `None` without a figure or a
/// known window.
pub(crate) fn context_percentage(context: Option<ContextUse>) -> Option<u32> {
    let context = context?;
    used_percentage(context.used, context.window?)
}

/// `ctx 42%`: an agent's context use, rounded to the nearest percent.
pub(crate) fn context_text(percentage: u32) -> String {
    format!("ctx {percentage}%")
}

impl AgentsPanel {
    pub fn new() -> AgentsPanel {
        AgentsPanel::default()
    }

    /// Replaces the rows, keeping the selection on the same agent.
    pub fn set_rows(&mut self, rows: Vec<PanelRow>) {
        let id = self.selected_entry_id();
        self.rows = rows;
        self.reselect(id);
    }

    /// Replaces the job rows, keeping the selection on the same entry.
    pub fn set_jobs(&mut self, jobs: Vec<JobRow>) {
        let id = self.selected_entry_id();
        self.jobs = jobs;
        self.reselect(id);
    }

    /// Replaces the board's rows.
    pub fn set_board(&mut self, board: Vec<BoardRow>) {
        self.board = board;
    }

    fn reselect(&mut self, id: Option<String>) {
        let at = id.and_then(|id| {
            self.rows.iter().position(|r| r.id == id).or_else(|| {
                self.jobs
                    .iter()
                    .position(|j| j.id == id)
                    .map(|at| at + self.rows.len())
            })
        });
        self.selected = ListCursor::at(
            at.unwrap_or_else(|| self.selected.get().min(self.len().saturating_sub(1))),
        );
    }

    fn len(&self) -> usize {
        self.rows.len() + self.jobs.len()
    }

    fn selected_entry_id(&self) -> Option<String> {
        match self.selected.get().checked_sub(self.rows.len()) {
            None => self.rows.get(self.selected.get()).map(|r| r.id.clone()),
            Some(job) => self.jobs.get(job).map(|j| j.id.clone()),
        }
    }

    pub fn jobs(&self) -> &[JobRow] {
        &self.jobs
    }

    pub fn rows(&self) -> &[PanelRow] {
        &self.rows
    }

    /// The selected agent; none when a job is selected.
    pub fn selected_id(&self) -> Option<String> {
        self.rows.get(self.selected.get()).map(|r| r.id.clone())
    }
}

impl OverlayWidget for AgentsPanel {
    type Key = PanelKey;

    fn handle_key(&mut self, key: KeyEvent) -> PanelKey {
        if key.kind == KeyEventKind::Release {
            return PanelKey::None;
        }
        let n = self.len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return PanelKey::Close,
            KeyCode::Up | KeyCode::Char('k') => self.selected.step(n, true),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.selected.step(n, false),
            KeyCode::Enter | KeyCode::Char('i') if self.selected.get() < self.rows.len() => {
                return PanelKey::View(self.rows[self.selected.get()].id.clone());
            }
            KeyCode::Char('x') | KeyCode::Char('K')
                if n > 0 && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                match self.selected.get().checked_sub(self.rows.len()) {
                    None => {
                        let row = &self.rows[self.selected.get()];
                        if row.status.is_running() || row.idle {
                            return PanelKey::Kill(row.id.clone());
                        }
                    }
                    Some(job) => {
                        if let Some(row) = self.jobs.get(job).filter(|row| row.running) {
                            return PanelKey::KillJob(row.id.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        PanelKey::None
    }

    fn view_model(&self) -> OverlayView {
        let text = |text: String, dim: bool| PanelText { text, dim };
        let mut out = Vec::new();
        let mut selected = None;
        if !self.rows.is_empty() {
            out.push(PanelLine::Heading {
                text: "Subagents".into(),
            });
        }
        for (i, row) in self.rows.iter().enumerate() {
            if i == self.selected.get() {
                selected = Some(out.len());
            }
            let indent = "  ".repeat(row.depth.saturating_sub(1));
            let head = format!(
                "{indent}{} ({}) {} {} {}",
                row.name,
                row.id,
                row.agent_type,
                row.model,
                row_label(row.status, row.idle)
            );
            let mut details = Vec::new();
            let mut spend = spend_text(&SpendView {
                tokens: row.tokens,
                token_budget: row.token_budget,
                cost_usd: row.cost_usd,
                cost_budget: row.cost_budget,
                unpriced_tokens: row.unpriced_tokens,
                estimated: row.estimated,
            });
            if let Some(percentage) = context_percentage(row.context) {
                spend.push_str(" · ");
                spend.push_str(&context_text(percentage));
            }
            let spend = if row.status.is_running() && row.writing > 0 {
                format!("{spend} · {}", writing_text(row.writing))
            } else {
                spend
            };
            details.push(text(format!("    {spend}"), true));
            if let Some(why) = &row.stopped_because {
                details.push(text(format!("    stopped: {why}"), true));
            }
            out.push(PanelLine::Entry {
                head,
                dim_tag: Some(format!("({})", row.id)),
                details,
            });
        }
        if !self.jobs.is_empty() {
            out.push(PanelLine::Heading {
                text: "Background jobs".into(),
            });
        }
        for (i, job) in self.jobs.iter().enumerate() {
            if self.rows.len() + i == self.selected.get() {
                selected = Some(out.len());
            }
            let kind = if job.monitor { "monitor " } else { "" };
            let owner = job
                .owner_name
                .as_ref()
                .map_or_else(String::new, |name| format!(" ({name})"));
            let head = format!(
                "{}{owner} {kind}{} {}",
                job.id,
                job.state,
                format_age(job.age)
            );
            let command = job.command.lines().next().unwrap_or_default();
            out.push(PanelLine::Entry {
                head,
                dim_tag: None,
                details: vec![text(format!("    {command}"), true)],
            });
        }
        let mut shown: Option<&str> = None;
        for task in &self.board {
            if shown != Some(task.board.as_str()) {
                out.push(PanelLine::Heading {
                    text: format!("Board of {}", task.board),
                });
                shown = Some(task.board.as_str());
            }
            let title: String = task
                .title
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            out.push(PanelLine::Text(text(
                format!("  {} {} {title}", task.id, task.status),
                false,
            )));
            let owner = task.owner.as_deref().unwrap_or("nobody");
            let blocked = if task.blocked_by.is_empty() {
                String::new()
            } else {
                format!(" · blocked by {}", task.blocked_by.join(", "))
            };
            out.push(PanelLine::Text(text(
                format!("    owner: {owner}{blocked}"),
                true,
            )));
        }
        let keys = if self.len() == 0 {
            "Esc closes"
        } else {
            "up/down select · Enter views an agent · x kills · Esc closes"
        };
        OverlayView::Panel(PanelView {
            rows: out,
            selected,
            empty: Some("No subagents or background jobs have been started.".into()),
            keys: keys.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    fn row(id: &str, status: ChildStatus) -> PanelRow {
        PanelRow {
            id: id.into(),
            name: id.into(),
            agent_type: "worker".into(),
            model: "m/x".into(),
            status,
            tokens: 1200,
            token_budget: Some(200_000),
            cost_usd: Some(0.0042),
            cost_budget: Some(2.0),
            unpriced_tokens: 0,
            estimated: false,
            depth: 1,
            writing: 0,
            context: None,
            idle: false,
            stopped_because: None,
        }
    }

    fn body_of(panel: &AgentsPanel, width: usize) -> Vec<ratatui::text::Line<'static>> {
        crate::overlay_view::render(&panel.view_model(), width, 20, &Theme::default(), false).0
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn a_row_shows_status_and_spend_against_budget() {
        let mut panel = AgentsPanel::new();
        panel.set_rows(vec![row("agent-1", ChildStatus::Killed)]);
        let text: String = body_of(&panel, 80)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("killed"), "{text}");
        assert!(text.contains("1.2k / 200k tok"), "{text}");
        assert!(text.contains("$0.0042 / $2.00"), "{text}");
    }

    fn view(cost_budget: Option<f64>, unpriced_tokens: u64) -> SpendView {
        SpendView {
            tokens: 238_000,
            token_budget: None,
            cost_usd: Some(0.0066),
            cost_budget,
            unpriced_tokens,
            estimated: false,
        }
    }

    #[test]
    fn priced_tokens_sit_next_to_their_price_and_unpriced_ones_follow() {
        assert_eq!(
            spend_text(&view(None, 128_000)),
            "110k tok · $0.0066 · 128k unpriced tok"
        );
        assert_eq!(
            spend_text(&view(Some(2.0), 128_000)),
            "110k tok · $0.0066 / $2.00 · 128k unpriced tok"
        );
    }

    #[test]
    fn an_estimate_marks_the_dollar_segment_only() {
        assert_eq!(
            spend_text(&SpendView {
                estimated: true,
                ..view(None, 128_000)
            }),
            "110k tok · $0.0066 est. · 128k unpriced tok"
        );
        assert_eq!(
            spend_text(&SpendView {
                estimated: true,
                ..view(Some(2.0), 0)
            }),
            "238k tok · $0.0066 est. / $2.00"
        );
        // A budget with no price to measure it is still `n/a`, estimate or not.
        assert_eq!(
            spend_text(&SpendView {
                cost_usd: None,
                estimated: true,
                ..view(Some(2.0), 0)
            }),
            "238k tok · cost n/a"
        );
    }

    #[test]
    fn a_token_budget_keeps_the_total() {
        let capped = SpendView {
            token_budget: Some(500_000),
            ..view(None, 128_000)
        };
        assert_eq!(
            spend_text(&capped),
            "238k / 500k tok · $0.0066 · 128k unpriced tok"
        );
    }

    #[test]
    fn a_fully_unpriced_agent_shows_only_unpriced_tokens() {
        let none = SpendView {
            tokens: 4_863_024,
            cost_usd: None,
            ..view(None, 4_863_024)
        };
        assert_eq!(spend_text(&none), "4.9M unpriced tok");
        let budgeted = SpendView {
            cost_budget: Some(2.0),
            ..none
        };
        assert_eq!(spend_text(&budgeted), "cost n/a · 4.9M unpriced tok");
        let both = SpendView {
            token_budget: Some(5_000_000),
            ..budgeted
        };
        assert_eq!(
            spend_text(&both),
            "4.9M / 5M tok · cost n/a · 4.9M unpriced tok"
        );
    }

    #[test]
    fn a_fully_priced_agent_has_no_unpriced_segment() {
        assert_eq!(spend_text(&view(None, 0)), "238k tok · $0.0066");
        let no_price = SpendView {
            cost_usd: None,
            ..view(Some(2.0), 0)
        };
        assert_eq!(spend_text(&no_price), "238k tok · cost n/a");
    }

    #[test]
    fn counts_drop_a_trailing_zero_decimal() {
        assert_eq!(trimmed_count(999), "999");
        assert_eq!(trimmed_count(1_000), "1k");
        assert_eq!(trimmed_count(1_050), "1.1k");
        assert_eq!(trimmed_count(200_000), "200k");
        assert_eq!(trimmed_count(4_900_000), "4.9M");
        assert_eq!(trimmed_count(5_000_000), "5M");
    }

    #[test]
    fn a_stopped_row_formats_its_token_budget_with_trimmed_counts() {
        let why = fontaine_sdk::agents::budget::Exhausted::Tokens {
            spent: 200_000,
            cap: 500_000,
        };
        assert_eq!(
            why.describe_with(trimmed_count),
            "its token budget is spent (200k of 500k)"
        );
    }

    #[test]
    fn an_uncapped_row_shows_only_what_it_spent() {
        let mut panel = AgentsPanel::new();
        let mut uncapped = row("agent-1", ChildStatus::Running);
        uncapped.token_budget = None;
        uncapped.cost_budget = None;
        panel.set_rows(vec![uncapped]);
        let text: String = body_of(&panel, 80)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("1.2k tok"), "{text}");
        assert!(!text.contains("1.2k /"), "{text}");
        assert!(text.contains("$0.0042"), "{text}");
        assert!(!text.contains("/ $"), "{text}");
    }

    #[test]
    fn only_a_running_agent_can_be_killed_and_selection_survives_a_refresh() {
        let mut panel = AgentsPanel::new();
        panel.set_rows(vec![
            row("agent-1", ChildStatus::Done),
            row("agent-2", ChildStatus::Running),
        ]);
        assert_eq!(panel.handle_key(key(KeyCode::Char('x'))), PanelKey::None);
        panel.handle_key(key(KeyCode::Down));
        assert_eq!(
            panel.handle_key(key(KeyCode::Char('x'))),
            PanelKey::Kill("agent-2".into())
        );
        panel.set_rows(vec![
            row("agent-0", ChildStatus::Running),
            row("agent-1", ChildStatus::Done),
            row("agent-2", ChildStatus::Running),
        ]);
        assert_eq!(panel.selected_id().as_deref(), Some("agent-2"));
    }

    #[test]
    fn an_idle_teammate_can_be_killed() {
        let mut panel = AgentsPanel::new();
        let mut idle = row("agent-1", ChildStatus::Done);
        idle.idle = true;
        panel.set_rows(vec![idle]);
        assert_eq!(
            panel.handle_key(key(KeyCode::Char('x'))),
            PanelKey::Kill("agent-1".into())
        );
    }

    fn job(id: &str, running: bool) -> JobRow {
        JobRow {
            id: id.into(),
            owner_name: None,
            command: "npm start".into(),
            monitor: false,
            age: Duration::from_secs(252),
            running,
            state: if running { "running" } else { "exit code 0" }.into(),
        }
    }

    #[test]
    fn jobs_are_listed_below_the_agents_and_only_a_running_one_is_killed_by_its_own_key() {
        let mut panel = AgentsPanel::new();
        panel.set_rows(vec![row("agent-1", ChildStatus::Running)]);
        panel.set_jobs(vec![job("job-3f2a", true), job("job-9c01", false)]);
        let text: String = body_of(&panel, 80)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Background jobs"), "{text}");
        assert!(text.contains("job-3f2a running 4m12s"), "{text}");
        assert!(text.contains("npm start"), "{text}");
        assert_eq!(
            panel.handle_key(key(KeyCode::Char('x'))),
            PanelKey::Kill("agent-1".into())
        );
        panel.handle_key(key(KeyCode::Down));
        assert_eq!(panel.selected_id(), None);
        assert_eq!(
            panel.handle_key(key(KeyCode::Char('x'))),
            PanelKey::KillJob("job-3f2a".into())
        );
        panel.handle_key(key(KeyCode::Down));
        assert_eq!(panel.handle_key(key(KeyCode::Char('x'))), PanelKey::None);
        // A refresh keeps the selection on the same job.
        panel.set_jobs(vec![job("job-0000", true), job("job-9c01", false)]);
        assert_eq!(panel.selected_entry_id().as_deref(), Some("job-9c01"));
    }

    #[test]
    fn a_subagents_job_row_names_its_owner() {
        let mut panel = AgentsPanel::new();
        let mut owned = job("job-3f2a", true);
        owned.owner_name = Some("fixer".into());
        panel.set_jobs(vec![owned]);
        let text: String = body_of(&panel, 80)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("job-3f2a (fixer) running 4m12s"), "{text}");
    }

    #[test]
    fn a_waiting_agent_is_labelled_with_what_it_waits_on() {
        assert_eq!(
            status_label(ChildStatus::WaitingOnPermission),
            "waiting-on-permission"
        );
    }

    #[test]
    fn writing_is_counted_in_chars_then_thousands() {
        assert_eq!(writing_text(999), "writing 999 chars");
        assert_eq!(writing_text(1000), "writing 1k chars");
        assert_eq!(writing_text(12_345), "writing 12.3k chars");
    }

    #[test]
    fn context_percentage_rounds_and_needs_a_known_window() {
        let figure = |used, window| Some(ContextUse { used, window });
        assert_eq!(context_percentage(figure(420, Some(1000))), Some(42));
        assert_eq!(context_percentage(figure(1_250, Some(3_000))), Some(42));
        assert_eq!(context_percentage(figure(1, Some(3))), Some(33));
        assert_eq!(context_percentage(figure(50, None)), None);
        assert_eq!(context_percentage(figure(50, Some(0))), None);
        assert_eq!(context_percentage(None), None);
        assert_eq!(context_text(42), "ctx 42%");
    }

    fn spend_lines(panel: &AgentsPanel) -> String {
        body_of(panel, 120)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_spend_line_shows_context_use_then_writing() {
        let mut panel = AgentsPanel::new();
        let mut running = row("agent-1", ChildStatus::Running);
        running.context = Some(ContextUse {
            used: 420,
            window: Some(1000),
        });
        panel.set_rows(vec![running]);
        let text = spend_lines(&panel);
        assert!(
            text.contains("1.2k / 200k tok · $0.0042 / $2.00 · ctx 42%"),
            "{text}"
        );
        assert!(!text.contains("writing"), "{text}");

        let mut panel = AgentsPanel::new();
        let mut running = row("agent-1", ChildStatus::Running);
        running.context = Some(ContextUse {
            used: 420,
            window: Some(1000),
        });
        running.writing = 4200;
        panel.set_rows(vec![running]);
        let text = spend_lines(&panel);
        assert!(
            text.contains("1.2k / 200k tok · $0.0042 / $2.00 · ctx 42% · writing 4.2k chars"),
            "{text}"
        );

        let mut panel = AgentsPanel::new();
        let mut ended = row("agent-1", ChildStatus::Done);
        ended.context = Some(ContextUse {
            used: 420,
            window: Some(1000),
        });
        panel.set_rows(vec![ended]);
        assert!(
            spend_lines(&panel).contains(" · ctx 42%"),
            "{}",
            spend_lines(&panel)
        );
    }

    fn task(board: &str, id: &str, title: &str, owner: Option<&str>) -> BoardRow {
        BoardRow {
            board: board.into(),
            id: id.into(),
            title: title.into(),
            status: "open".into(),
            owner: owner.map(str::to_string),
            blocked_by: if id == "t2" {
                vec!["t1".into()]
            } else {
                vec![]
            },
        }
    }

    fn boards() -> Vec<BoardRow> {
        vec![
            task("lead", "t1", "write the\x1b[31m printer", Some("fixer")),
            task("lead", "t2", "ship it", None),
            task("fixer", "t1", "review", Some("lead")),
        ]
    }

    fn fixture(select: usize) -> AgentsPanel {
        let mut panel = AgentsPanel::new();
        let mut nested = row("agent-3", ChildStatus::Running);
        nested.depth = 2;
        nested.writing = 4200;
        nested.stopped_because = Some("its token budget is spent".into());
        let mut owned = job("job-3f2a", true);
        owned.owner_name = Some("fixer".into());
        panel.set_rows(vec![row("agent-1", ChildStatus::Done), nested]);
        panel.set_jobs(vec![owned]);
        panel.set_board(boards());
        panel.selected = ListCursor::at(select);
        panel
    }

    fn drawn(panel: &AgentsPanel, width: usize) -> Vec<String> {
        crate::overlay_view::drawn(&panel.view_model(), width)
    }

    #[test]
    fn the_panel_with_a_job_selected_is_drawn_exactly() {
        assert_eq!(drawn(&fixture(2), 100), job_selected());
    }

    #[test]
    fn the_panel_with_the_nested_agent_selected_is_drawn_exactly() {
        assert_eq!(drawn(&fixture(1), 100), nested_selected());
    }

    #[test]
    fn a_wrapped_nested_head_splits_the_id_tag_exactly() {
        let mut panel = fixture(1);
        panel.set_board(Vec::new());
        panel.set_jobs(Vec::new());
        assert_eq!(drawn(&panel, 20), narrow());
    }

    #[test]
    fn an_empty_panel_is_drawn_exactly() {
        assert_eq!(drawn(&AgentsPanel::new(), 80), EMPTY);
    }

    #[test]
    fn a_boards_only_panel_is_drawn_exactly() {
        let mut panel = AgentsPanel::new();
        panel.set_board(boards());
        assert_eq!(drawn(&panel, 80), boards_only());
    }

    const KEYS: &str = "[D] «up/down select · Enter views an agent · x kills · Esc closes»-";

    const BOARDS: [&str; 8] = [
        "[BH] «Board of lead»-",
        "[-] «  t1 open write the [31m printer»-",
        "[D] «    owner: fixer»-",
        "[-] «  t2 open ship it»-",
        "[D] «    owner: nobody · blocked by t1»-",
        "[BH] «Board of fixer»-",
        "[-] «  t1 open review»-",
        "[D] «    owner: lead»-",
    ];

    fn expected(parts: &[&[&str]]) -> Vec<String> {
        parts
            .iter()
            .flat_map(|p| p.iter())
            .map(|s| s.to_string())
            .collect()
    }

    fn job_selected() -> Vec<String> {
        expected(&[
            &[
                "[BH] «Subagents»-",
                "[-] «  agent-1 »- «(agent-1)»D « worker m/x done»-",
                "[D] «    1.2k / 200k tok · $0.0042 / $2.00»-",
                "[-] «    agent-3 »- «(agent-3)»D « worker m/x running»-",
                "[D] «    1.2k / 200k tok · $0.0042 / $2.00 · writing 4.2k chars»-",
                "[D] «    stopped: its token budget is spent»-",
                "[BH] «Background jobs»-",
                "[BR] «> job-3f2a (fixer) running 4m12s»-",
                "[D] «    npm start»-",
            ],
            &BOARDS,
            &[KEYS],
        ])
    }

    fn nested_selected() -> Vec<String> {
        expected(&[
            &[
                "[BH] «Subagents»-",
                "[-] «  agent-1 »- «(agent-1)»D « worker m/x done»-",
                "[D] «    1.2k / 200k tok · $0.0042 / $2.00»-",
                "[BR] «>   agent-3 »- «(agent-3)»D « worker m/x running»-",
                "[D] «    1.2k / 200k tok · $0.0042 / $2.00 · writing 4.2k chars»-",
                "[D] «    stopped: its token budget is spent»-",
                "[BH] «Background jobs»-",
                "[-] «  job-3f2a (fixer) running 4m12s»-",
                "[D] «    npm start»-",
            ],
            &BOARDS,
            &[KEYS],
        ])
    }

    fn narrow() -> Vec<String> {
        expected(&[&[
            "[BH] «Subagents»-",
            "[-] «  agent-1 »- «(agent-1)»D « »-",
            "[-] «»- «»D «worker m/x done»-",
            "[D] «    1.2k / 200k tok »-",
            "[D] «· $0.0042 / $2.00»-",
            "[BR] «>   agent-3 »- «(agent-3»D «»-",
            "[BR] «»- «)»D « worker m/x running»-",
            "[D] «    1.2k / 200k tok »-",
            "[D] «· $0.0042 / $2.00 · »-",
            "[D] «writing 4.2k chars»-",
            "[D] «    stopped: its tok»-",
            "[D] «en budget is spent»-",
            KEYS,
        ]])
    }

    const EMPTY: [&str; 2] = [
        "[D] «No subagents or background jobs have been started.»-",
        "[D] «Esc closes»-",
    ];

    fn boards_only() -> Vec<String> {
        expected(&[&BOARDS, &["[D] «Esc closes»-"]])
    }

    #[test]
    fn a_running_row_shows_writing_on_the_spend_line_and_a_done_row_does_not() {
        let mut panel = AgentsPanel::new();
        let mut running = row("agent-1", ChildStatus::Running);
        running.writing = 4200;
        let mut done = row("agent-2", ChildStatus::Done);
        done.writing = 4200;
        panel.set_rows(vec![running, done]);
        let text: Vec<String> = body_of(&panel, 120)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(
            text.iter()
                .filter(|l| l.contains("writing 4.2k chars"))
                .count(),
            1
        );
    }
}
