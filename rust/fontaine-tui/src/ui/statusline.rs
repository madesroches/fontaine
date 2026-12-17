//! The state behind the status-line command and script: when a run is due, whether one is in
//! flight, and the channels that carry triggers in and lines out.

use std::time::{Duration, Instant};

use fontaine_sdk::core::statusline::{Payload, StatuslineCommand, StatuslineProgram};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// Minimum time between draw-coalesced status-line script runs.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// Why the status-line command should run.
pub enum StatuslineTrigger {
    /// Startup or the refresh timer: not subject to the draw debounce.
    Scheduled,
    /// A draw happened while no run was in flight.
    Draw,
}

pub(crate) struct StatusLineRunner {
    /// The task running the status-line command, which a quit ends instead of leaving to the
    /// runtime's teardown.
    pub(crate) task: Option<tokio::task::JoinHandle<()>>,
    /// Sends a request to run the configured status-line command. Drained in the run loop.
    pub(crate) tx: Option<UnboundedSender<StatuslineTrigger>>,
    pub(crate) rx: Option<UnboundedReceiver<StatuslineTrigger>>,
    /// Receives the line a status-line command run produced.
    pub(crate) result_tx: UnboundedSender<Option<String>>,
    pub(crate) result_rx: UnboundedReceiver<Option<String>>,
    /// The configured status-line command, when `[statusline] command` is set.
    pub(crate) command: Option<StatuslineCommand>,
    /// The configured `[statusline] script`, which renders the bar's line.
    pub(crate) program: Option<StatuslineProgram>,
    /// The embedded default program: the line when no script is configured, and what renders in
    /// place of a script that fails.
    pub(crate) default: StatuslineProgram,
    /// Whether a failing script was already reported this session.
    pub(crate) warned: bool,
    /// Whether a status-line run is in flight.
    pub(crate) running: bool,
    /// When the last status-line run started, for the draw-trigger minimum interval.
    pub(crate) last_run: Option<Instant>,
    /// A draw trigger was dropped (in flight or debounced), so one trailing run is owed.
    pub(crate) dirty: bool,
    /// The next draw is the redraw of a run's own result and must not owe another run.
    pub(crate) result_redraw: bool,
}

impl StatusLineRunner {
    pub(crate) fn new(
        command: Option<StatuslineCommand>,
        program: Option<StatuslineProgram>,
        default: StatuslineProgram,
    ) -> StatusLineRunner {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (result_tx, result_rx) = tokio::sync::mpsc::unbounded_channel();
        let wired = command.is_some();
        StatusLineRunner {
            task: None,
            tx: wired.then_some(tx),
            rx: wired.then_some(rx),
            result_tx,
            result_rx,
            command,
            program,
            default,
            warned: false,
            running: false,
            last_run: None,
            dirty: false,
            result_redraw: false,
        }
    }

    pub(crate) fn trigger(&mut self, trigger: StatuslineTrigger) {
        let Some(tx) = &self.tx else {
            return;
        };
        let is_draw = matches!(trigger, StatuslineTrigger::Draw);
        let redraw_of_result = is_draw && std::mem::take(&mut self.result_redraw);
        let debounced = is_draw && self.last_run.is_some_and(|t| t.elapsed() < DEBOUNCE);
        if self.running || debounced {
            if is_draw && !redraw_of_result {
                self.dirty = true;
            }
            return;
        }
        if is_draw {
            self.dirty = false;
        }
        let _ = tx.send(trigger);
    }

    /// How long until the next run is due: the refresh timer, or the trailing run a dropped
    /// draw trigger owes.
    pub(crate) fn tick(&self, refresh_interval_secs: Option<u64>) -> Option<Duration> {
        // A scheduled trigger is a no-op without a script or mid-run, so a zero tick there
        // would spin the loop.
        if self.command.is_none() || self.running {
            return None;
        }
        let since = self.last_run.map_or(Duration::MAX, |t| t.elapsed());
        // The owed run waits for the debounce to pass, which keeps it from spinning.
        let owed = self.dirty.then(|| DEBOUNCE.saturating_sub(since));
        let scheduled =
            refresh_interval_secs.map(|secs| Duration::from_secs(secs).saturating_sub(since));
        [owed, scheduled].into_iter().flatten().min()
    }

    /// Spawns the configured command with `payload`; the line comes back on `result_rx`. The
    /// task is `'static` so the run loop never awaits the script.
    pub(crate) fn run(&mut self, payload: Payload) {
        if self.running {
            return;
        }
        let Some(command) = self.command.clone() else {
            return;
        };
        let result_tx = self.result_tx.clone();
        self.running = true;
        self.dirty = false;
        self.last_run = Some(Instant::now());
        self.task = Some(tokio::spawn(async move {
            let _ = result_tx.send(command.run(&payload).await);
        }));
    }

    /// Notes that a run's line arrived. Debounces from the finish: a slow script must not
    /// retrigger on the redraw its own result causes.
    pub(crate) fn result_arrived(&mut self) {
        self.running = false;
        self.result_redraw = true;
        self.last_run = Some(Instant::now());
    }

    /// Drains queued triggers and returns whether at least one was due.
    pub(crate) fn drain_triggers(&mut self) -> bool {
        let Some(rx) = &mut self.rx else {
            return false;
        };
        let mut due = false;
        while let Ok(trigger) = rx.try_recv() {
            due = true;
            if matches!(trigger, StatuslineTrigger::Draw)
                && self.last_run.is_some_and(|t| t.elapsed() < DEBOUNCE)
            {
                due = false;
                self.dirty = true;
            }
        }
        due
    }
}
