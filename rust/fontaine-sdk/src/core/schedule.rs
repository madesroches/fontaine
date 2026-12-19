//! The session's scheduled prompts: `cron_create` tasks, `/loop` iterations and the wakeups of a
//! self-paced loop. The scheduler only decides what is due; the surface runs it as a turn the
//! harness started, which is not a user message, so what the human asked for stays the only
//! intent the guardian reads.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::tools::error_chain::chain;
use crate::tools::lock::lock;
use crate::tools::schedule::{
    JobInfo, MAX_WAKE_SECONDS, MIN_WAKE_SECONDS, NewJob, ScheduleStore, WakeOutcome, WakeRequest,
};
pub use crate::tools::schedule::{MAX_JOBS, MAX_PROMPT_CHARS, ScheduleError};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{SignedDuration, Timestamp, ZonedDateTime, civil};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::ledger::{Ledger, Record, ScheduleEvent};
use crate::core::owner_only;
use crate::core::permissions::Approver;
use crate::core::warn_slot::WarnSlot;

pub const SCHEDULE_FILE: &str = "schedule.json";

const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// How long after an iteration that scheduled nothing a self-paced loop tries once more.
pub const FALLBACK_SECONDS: u64 = 20 * 60;
/// How far ahead a cron expression is searched for a match before it counts as never firing.
const SEARCH_YEARS: i16 = 5;

/// The time source, so tests can move time without sleeping.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
    }
}

/// A clock that moves only when told to.
#[derive(Debug, Default)]
pub struct ManualClock(AtomicI64);

impl ManualClock {
    pub fn new(now_ms: i64) -> ManualClock {
        ManualClock(AtomicI64::new(now_ms))
    }

    pub fn set(&self, now_ms: i64) {
        self.0.store(now_ms, Ordering::SeqCst);
    }

    pub fn advance(&self, by: Duration) {
        let ms = i64::try_from(by.as_millis()).expect("a test advances by a sane duration");
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn local(ms: i64) -> ZonedDateTime {
    Timestamp::from_millisecond(ms)
        .expect("a representable instant")
        .to_zoned_datetime(TimeZone::system())
}

/// Whether `ms` is an instant jiff can show as a local time; a saved file can hold anything.
fn representable(ms: i64) -> bool {
    Timestamp::from_millisecond(ms).is_ok()
}

/// A time as the user reads it, in their local zone.
pub fn local_time(ms: i64) -> String {
    local_time_in(ms, TimeZone::system())
}

fn local_time_in(ms: i64, zone: TimeZone) -> String {
    Timestamp::from_millisecond(ms)
        .expect("a representable instant")
        .to_zoned_datetime(zone)
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

/// A parsed 5-field cron expression: `*`, values, `a-b`, `*/n`, `a-b/n` and lists, with Sunday
/// as 0 or 7. A day-of-month and a day-of-week that are both restricted match on either.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    text: String,
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    days_unrestricted: bool,
    weekdays_unrestricted: bool,
}

struct Field {
    mask: u64,
    unrestricted: bool,
}

fn parse_number(text: &str, name: &str) -> Result<u32, String> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("`{text}` is not a number in the {name} field"));
    }
    text.parse()
        .map_err(|_| format!("`{text}` is too large in the {name} field"))
}

fn parse_field(text: &str, min: u32, max: u32, name: &str) -> Result<Field, String> {
    let mut mask = 0u64;
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => {
                let step = parse_number(step, name)?;
                if step == 0 {
                    return Err(format!("the step in the {name} field must be at least 1"));
                }
                (range, Some(step))
            }
            None => (item, None),
        };
        let (low, high) = if range == "*" {
            (min, if name == "day-of-week" { 6 } else { max })
        } else if let Some((low, high)) = range.split_once('-') {
            (parse_number(low, name)?, parse_number(high, name)?)
        } else {
            let value = parse_number(range, name)?;
            if step.is_some() {
                return Err(format!(
                    "a step in the {name} field needs `*` or a range, not `{range}`"
                ));
            }
            (value, value)
        };
        if low < min || high > max || low > high || step.is_some_and(|step| step > max) {
            return Err(format!(
                "`{item}` is outside {min}-{max} in the {name} field"
            ));
        }
        let mut value = low;
        while value <= high {
            mask |= 1 << value;
            value += step.unwrap_or(1);
        }
    }
    if name == "day-of-week" && mask & (1 << 7) != 0 {
        mask = (mask & !(1 << 7)) | 1;
    }
    Ok(Field {
        mask,
        unrestricted: text.starts_with('*'),
    })
}

impl Cron {
    pub fn parse(text: &str) -> Result<Cron, ScheduleError> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err(ScheduleError::BadCron(format!(
                "expected 5 fields (minute hour day-of-month month day-of-week), got {}",
                fields.len()
            )));
        };
        let bad = ScheduleError::BadCron;
        let minutes = parse_field(minute, 0, 59, "minute").map_err(bad)?;
        let hours = parse_field(hour, 0, 23, "hour").map_err(bad)?;
        let days = parse_field(day, 1, 31, "day-of-month").map_err(bad)?;
        let months = parse_field(month, 1, 12, "month").map_err(bad)?;
        let weekdays = parse_field(weekday, 0, 7, "day-of-week").map_err(bad)?;
        Ok(Cron {
            text: fields.join(" "),
            minutes: minutes.mask,
            hours: hours.mask,
            days: days.mask,
            months: months.mask,
            weekdays: weekdays.mask,
            days_unrestricted: days.unrestricted,
            weekdays_unrestricted: weekdays.unrestricted,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    fn day_matches(&self, date: civil::Date) -> bool {
        let day = self.days & (1 << date.day()) != 0;
        let weekday = self.weekdays & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        if !self.days_unrestricted && !self.weekdays_unrestricted {
            day || weekday
        } else {
            day && weekday
        }
    }

    /// The first matching local minute at or after `from`, as a wall-clock time.
    fn first_match(
        &self,
        mut t: civil::DateTime,
        last_year: i16,
    ) -> Result<civil::DateTime, ScheduleError> {
        let never = || ScheduleError::NeverFires;
        loop {
            if t.year() > last_year {
                return Err(never());
            }
            if self.months & (1 << t.month()) == 0 {
                let (year, month) = if t.month() == 12 {
                    (t.year() + 1, 1)
                } else {
                    (t.year(), t.month() + 1)
                };
                t = civil::DateTime::new(year, month, 1, 0, 0, 0, 0).map_err(|_| never())?;
            } else if !self.day_matches(t.date()) {
                t = t.date().tomorrow().map_err(|_| never())?.at(0, 0, 0, 0);
            } else if self.hours & (1 << t.hour()) == 0 {
                t = t
                    .with()
                    .minute(0)
                    .build()
                    .and_then(|t| t.checked_add(SignedDuration::from_hours(1)))
                    .map_err(|_| never())?;
            } else if self.minutes & (1 << t.minute()) == 0 {
                t = t
                    .checked_add(SignedDuration::from_mins(1))
                    .map_err(|_| never())?;
            } else {
                return Ok(t);
            }
        }
    }

    /// The next matching minute after `after`, in `after`'s zone. A local time the zone skips
    /// (a clock change forward) is passed over; one it repeats fires on the first occurrence.
    /// An expression that matches nothing within 5 years is an error.
    pub fn next_after(&self, after: &ZonedDateTime) -> Result<ZonedDateTime, ScheduleError> {
        let never = |_| ScheduleError::NeverFires;
        let zone = after.time_zone();
        let wall = after.datetime();
        let last_year = wall.year().saturating_add(SEARCH_YEARS);
        let mut t = wall
            .with()
            .second(0)
            .subsec_nanosecond(0)
            .build()
            .and_then(|t| t.checked_add(SignedDuration::from_mins(1)))
            .map_err(never)?;
        loop {
            t = self.first_match(t, last_year)?;
            let ambiguous = zone.to_ambiguous_zoned_datetime(t);
            let found = match ambiguous.offset() {
                AmbiguousOffset::Unambiguous { .. } => {
                    ambiguous.compatible().ok().filter(|at| at > after)
                }
                AmbiguousOffset::Fold { .. } => ambiguous
                    .clone()
                    .earlier()
                    .ok()
                    .filter(|at| at > after)
                    .or_else(|| ambiguous.later().ok().filter(|at| at > after)),
                AmbiguousOffset::Gap { .. } => None,
            };
            if let Some(at) = found {
                return Ok(at);
            }
            t = t.checked_add(SignedDuration::from_mins(1)).map_err(never)?;
        }
    }

    /// The cadence in words, for the cadences people write most; the expression otherwise.
    pub fn describe(&self) -> String {
        let fields: Vec<&str> = self.text.split(' ').collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return format!("cron `{}`", self.text);
        };
        let every_day = day == "*" && month == "*" && weekday == "*";
        let plural = |n: &str, unit: &str| {
            if n == "1" {
                format!("every {unit}")
            } else {
                format!("every {n} {unit}s")
            }
        };
        if every_day && hour == "*" {
            if minute == "*" {
                return "every minute".to_string();
            }
            if let Some(n) = minute
                .strip_prefix("*/")
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
            {
                return plural(n, "minute");
            }
            if minute == "0" {
                return "every hour".to_string();
            }
        }
        if every_day
            && minute == "0"
            && let Some(n) = hour
                .strip_prefix("*/")
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        {
            return plural(n, "hour");
        }
        if minute == "0"
            && hour == "0"
            && month == "*"
            && weekday == "*"
            && let Some(n) = day
                .strip_prefix("*/")
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        {
            return plural(n, "day");
        }
        if every_day && let (Ok(m), Ok(h)) = (minute.parse::<u32>(), hour.parse::<u32>()) {
            return format!("daily at {h:02}:{m:02}");
        }
        format!("cron `{}`", self.text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The user typed it (`/loop`).
    User,
    /// The model scheduled it (`cron_create`).
    Model,
}

impl Origin {
    /// Who set a task, as the model reads it: "you" would read as the model itself.
    pub fn who(self) -> &'static str {
        match self {
            Origin::User => "the user",
            Origin::Model => "the model",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Origin::User => "user",
            Origin::Model => "model",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Kind {
    Cron,
    /// The next iteration of a self-paced loop.
    Wakeup {
        loop_id: String,
        fallback: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    /// Five fields in local time; for a wakeup, the minute it was pinned to.
    pub cron: String,
    pub prompt: String,
    pub recurring: bool,
    pub origin: Origin,
    pub kind: Kind,
    pub created_ms: i64,
    pub next_ms: i64,
}

impl Job {
    /// The cadence in words.
    pub fn cadence(&self) -> String {
        match (&self.kind, self.recurring) {
            (Kind::Wakeup { .. }, _) => "self-paced loop".to_string(),
            (Kind::Cron, false) => format!("once at {}", local_time(self.next_ms)),
            (Kind::Cron, true) => Cron::parse(&self.cron)
                .map_or_else(|_| format!("cron `{}`", self.cron), |cron| cron.describe()),
        }
    }

    fn info(&self) -> JobInfo {
        JobInfo {
            id: self.id.clone(),
            cadence: self.cadence(),
            origin: self.origin.who(),
            next_run: local_time(self.next_ms),
            prompt: self.prompt.clone(),
        }
    }
}

/// What to schedule.
#[derive(Clone, Debug)]
pub struct JobSpec {
    pub cron: String,
    pub prompt: String,
    pub recurring: bool,
    pub origin: Origin,
}

/// A job that came due, as it was before it was re-armed or removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fired {
    pub job: Job,
    /// The recurring job reached its 7 days with this run and is gone.
    pub last_run: bool,
}

/// Tells the model it is in a self-paced loop, which only `schedule_wakeup` can keep going.
pub const SELF_PACED_NOTE: &str = "[Harness note: this is an iteration of a self-paced loop. When it is done, call `schedule_wakeup` with the delay before the next iteration, or with `stop: true` if the work is finished.]";

/// The self-paced loop the user started, which `schedule_wakeup` paces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveLoop {
    pub id: String,
    pub prompt: String,
}

/// What the end of a self-paced iteration led to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopStep {
    NoLoop,
    /// The model scheduled the next iteration.
    Continues,
    /// It did not, so one more is armed after [`FALLBACK_SECONDS`].
    FallbackArmed,
    /// It did not twice in a row, so the loop is over.
    Ended,
}

struct LoopState {
    active: ActiveLoop,
    started_ms: i64,
    last_was_fallback: bool,
}

#[derive(Default)]
struct State {
    jobs: Vec<Job>,
    active: Option<LoopState>,
}

pub struct Scheduler {
    path: PathBuf,
    ledger: Arc<Ledger>,
    clock: Arc<dyn Clock>,
    // Orders concurrent changes with their saves, so the file never lags a newer list.
    state: Mutex<State>,
    warnings: WarnSlot,
    expired: Mutex<Vec<Job>>,
}

fn validate_prompt(prompt: &str) -> Result<(), ScheduleError> {
    if prompt.trim().is_empty() {
        return Err(ScheduleError::EmptyPrompt);
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(ScheduleError::PromptTooLong);
    }
    Ok(())
}

fn fresh_id(taken: &[Job]) -> String {
    loop {
        let id = Uuid::new_v4().simple().to_string()[..8].to_string();
        if taken.iter().all(|job| job.id != id) {
            return id;
        }
    }
}

/// The minute a wakeup fires at, as the five fields of a cron expression.
fn pinned_minute(ms: i64) -> String {
    let at = local(ms);
    format!(
        "{} {} {} {} *",
        at.minute(),
        at.hour(),
        at.day(),
        at.month()
    )
}

impl Scheduler {
    /// A scheduler with no tasks.
    pub fn new(session_dir: &Path, ledger: Arc<Ledger>, clock: Arc<dyn Clock>) -> Scheduler {
        Scheduler {
            path: session_dir.join(SCHEDULE_FILE),
            ledger,
            clock,
            state: Mutex::default(),
            warnings: WarnSlot::default(),
            expired: Mutex::new(Vec::new()),
        }
    }

    /// The saved tasks that are still worth running. Wakeups of a self-paced loop, recurring
    /// tasks past their 7 days and one-shots whose time passed are dropped (see
    /// [`settle_expired`](Self::settle_expired)), and the rest are re-armed from now, so nothing replays what was missed. An unreadable file leaves an empty
    /// scheduler and a warning for the approver given to [`attach_approver`](Self::attach_approver).
    pub fn load(session_dir: &Path, ledger: Arc<Ledger>, clock: Arc<dyn Clock>) -> Scheduler {
        let scheduler = Scheduler::new(session_dir, ledger, clock);
        let saved = match std::fs::read(&scheduler.path) {
            Ok(bytes) => serde_json::from_slice::<Vec<Job>>(&bytes).map_err(|e| chain(&e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return scheduler,
            Err(e) => Err(chain(&e)),
        };
        let saved = match saved {
            Ok(saved) => saved,
            Err(reason) => {
                scheduler.warn(format!(
                    "the saved schedule {} was not loaded: {reason}",
                    scheduler.path.display()
                ));
                return scheduler;
            }
        };
        let now = scheduler.clock.now_ms();
        let mut kept = Vec::new();
        let mut dropped = Vec::new();
        for mut job in saved {
            let alive = representable(job.next_ms)
                && representable(job.created_ms)
                && match job.kind {
                    Kind::Wakeup { .. } => false,
                    Kind::Cron if !job.recurring => job.next_ms > now,
                    Kind::Cron => {
                        now < job.created_ms.saturating_add(WEEK_MS)
                            && Cron::parse(&job.cron)
                                .and_then(|cron| cron.next_after(&local(now)))
                                .map(|next| job.next_ms = next.timestamp().as_millisecond())
                                .is_ok()
                    }
                };
            if alive {
                kept.push(job);
            } else {
                dropped.push(job);
            }
        }
        // Held back until the session knows scheduling is on: a session with it off leaves
        // what was saved as it was, and says nothing about it.
        lock(&scheduler.state, "schedule").jobs = kept;
        *lock(&scheduler.expired, "schedule") = dropped;
        scheduler
    }

    /// Makes the drops of [`load`](Self::load) final: the file is rewritten without them, each is
    /// recorded, and one warning counts them. A later resume then finds nothing to repeat.
    pub fn settle_expired(&self) {
        let dropped = std::mem::take(&mut *lock(&self.expired, "schedule"));
        if dropped.is_empty() {
            return;
        }
        let saved = {
            let state = lock(&self.state, "schedule");
            self.save(&state.jobs)
        };
        if let Err(e) = saved {
            self.warn(chain(&e));
        }
        for job in &dropped {
            self.record(ScheduleEvent::Expired, job);
        }
        let n = dropped.len();
        self.warn(format!(
            "{n} scheduled task{} expired while the session was closed",
            if n == 1 { "" } else { "s" }
        ));
    }

    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    fn warn(&self, message: String) {
        self.warnings.warn(message);
    }

    /// Sends what goes wrong without a caller to tell to `approver`: what is already pending, and
    /// every later one as it happens.
    pub fn attach_approver(&self, approver: Arc<dyn Approver>) {
        self.warnings.attach(approver);
    }

    fn save(&self, jobs: &[Job]) -> Result<(), ScheduleError> {
        let text = serde_json::to_vec(jobs).expect("a list of plain jobs serializes");
        owner_only::write_atomic(&self.path, &text).map_err(|source| ScheduleError::Persist {
            path: self.path.clone(),
            source,
        })
    }

    fn record(&self, event: ScheduleEvent, job: &Job) {
        let result = self.ledger.append(Record::Scheduled {
            event,
            id: job.id.clone(),
            origin: job.origin.as_str().to_string(),
            cron: job.cron.clone(),
            recurring: job.recurring,
        });
        if let Err(e) = result {
            self.warn(format!(
                "the ledger could not record a scheduled task: {}",
                chain(&e)
            ));
        }
    }

    pub fn create(&self, spec: JobSpec) -> Result<Job, ScheduleError> {
        validate_prompt(&spec.prompt)?;
        let cron = Cron::parse(&spec.cron)?;
        let now = self.clock.now_ms();
        let next = cron.next_after(&local(now))?.timestamp().as_millisecond();
        let job = {
            let mut state = lock(&self.state, "schedule");
            self.insert(
                &mut state,
                Job {
                    id: String::new(),
                    cron: cron.text().to_string(),
                    prompt: spec.prompt,
                    recurring: spec.recurring,
                    origin: spec.origin,
                    kind: Kind::Cron,
                    created_ms: now,
                    next_ms: next,
                },
            )?
        };
        self.record(ScheduleEvent::Created, &job);
        Ok(job)
    }

    /// Gives `job` its id and adds it.
    fn insert(&self, state: &mut State, mut job: Job) -> Result<Job, ScheduleError> {
        if state.jobs.len() >= MAX_JOBS {
            return Err(ScheduleError::TooMany);
        }
        job.id = fresh_id(&state.jobs);
        state.jobs.push(job.clone());
        if let Err(e) = self.save(&state.jobs) {
            state.jobs.pop();
            return Err(e);
        }
        Ok(job)
    }

    /// Every task, soonest first.
    pub fn list(&self) -> Vec<Job> {
        let mut jobs = lock(&self.state, "schedule").jobs.clone();
        jobs.sort_by_key(|job| job.next_ms);
        jobs
    }

    pub fn count(&self) -> usize {
        lock(&self.state, "schedule").jobs.len()
    }

    /// Cancels a task; false when there is none with this id.
    pub fn delete(&self, id: &str) -> Result<bool, ScheduleError> {
        let removed = {
            let mut state = lock(&self.state, "schedule");
            let Some(index) = state.jobs.iter().position(|job| job.id == id) else {
                return Ok(false);
            };
            let job = state.jobs.remove(index);
            // A loop whose only wakeup is gone would stay active yet never fire.
            let ended_loop = match (&job.kind, &state.active) {
                (Kind::Wakeup { loop_id, .. }, Some(active)) if *loop_id == active.active.id => {
                    state.active.take()
                }
                _ => None,
            };
            if let Err(e) = self.save(&state.jobs) {
                state.jobs.insert(index, job);
                state.active = state.active.take().or(ended_loop);
                return Err(e);
            }
            job
        };
        self.record(ScheduleEvent::Deleted, &removed);
        Ok(true)
    }

    /// Cancels every task and ends a self-paced loop. Returns how many tasks there were.
    pub fn clear(&self) -> Result<usize, ScheduleError> {
        let removed = {
            let mut state = lock(&self.state, "schedule");
            let previous = std::mem::take(&mut state.jobs);
            if let Err(e) = self.save(&[]) {
                state.jobs = previous;
                return Err(e);
            }
            state.active = None;
            previous
        };
        for job in &removed {
            self.record(ScheduleEvent::Deleted, job);
        }
        Ok(removed.len())
    }

    /// Takes the earliest task that is due. A recurring one is re-armed from now, so one that
    /// fell due while the model was busy runs once; a one-shot is removed, and so is a recurring
    /// one that has run for 7 days.
    pub fn due(&self) -> Option<Fired> {
        let now = self.clock.now_ms();
        let fired = {
            let mut state = lock(&self.state, "schedule");
            let index = state
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, job)| job.next_ms <= now)
                .min_by_key(|(_, job)| job.next_ms)
                .map(|(index, _)| index)?;
            let job = state.jobs[index].clone();
            let last_run = job.recurring && now >= job.created_ms + WEEK_MS;
            let rearmed = (job.recurring && !last_run)
                .then(|| {
                    Cron::parse(&job.cron)
                        .and_then(|cron| cron.next_after(&local(now)))
                        .map(|next| next.timestamp().as_millisecond())
                        .ok()
                })
                .flatten();
            match rearmed {
                Some(next) => state.jobs[index].next_ms = next,
                None => {
                    state.jobs.remove(index);
                }
            }
            let warning = self
                .save(&state.jobs)
                .err()
                .map(|e| format!("the schedule was not saved: {}", chain(&e)));
            (Fired { job, last_run }, warning)
        };
        // Warned once the state lock is released: the approver may do anything.
        let (fired, warning) = fired;
        if let Some(warning) = warning {
            self.warn(warning);
        }
        self.record(ScheduleEvent::Fired, &fired.job);
        if fired.last_run {
            self.record(ScheduleEvent::Expired, &fired.job);
        }
        Some(fired)
    }

    /// When the next task is due, in epoch milliseconds.
    pub fn next_wake(&self) -> Option<i64> {
        lock(&self.state, "schedule")
            .jobs
            .iter()
            .map(|job| job.next_ms)
            .min()
    }

    /// How long until the next task is due; zero when one already is.
    pub fn until_next_wake(&self) -> Option<Duration> {
        let wake = self.next_wake()?;
        let ms = u64::try_from(wake - self.clock.now_ms()).unwrap_or(0);
        Some(Duration::from_millis(ms))
    }

    /// Starts a self-paced loop over `prompt`, which the user typed. Only one runs at a time.
    pub fn begin_loop(&self, prompt: &str) -> Result<ActiveLoop, ScheduleError> {
        validate_prompt(prompt)?;
        let mut state = lock(&self.state, "schedule");
        if state.active.is_some() {
            return Err(ScheduleError::LoopActive);
        }
        let active = ActiveLoop {
            id: fresh_id(&state.jobs),
            prompt: prompt.to_string(),
        };
        state.active = Some(LoopState {
            active: active.clone(),
            started_ms: self.clock.now_ms(),
            last_was_fallback: false,
        });
        Ok(active)
    }

    pub fn active_loop(&self) -> Option<ActiveLoop> {
        lock(&self.state, "schedule")
            .active
            .as_ref()
            .map(|state| state.active.clone())
    }

    /// Whether the self-paced loop has an iteration scheduled.
    pub fn wakeup_pending(&self) -> bool {
        let state = lock(&self.state, "schedule");
        state
            .active
            .as_ref()
            .is_some_and(|active| Self::pending_wakeup(&state.jobs, &active.active.id).is_some())
    }

    fn pending_wakeup<'a>(jobs: &'a [Job], loop_id: &str) -> Option<&'a Job> {
        jobs.iter()
            .find(|job| matches!(&job.kind, Kind::Wakeup { loop_id: id, .. } if id == loop_id))
    }

    /// Ends the self-paced loop and cancels its pending wakeup. False when none was running.
    pub fn end_loop(&self) -> Result<bool, ScheduleError> {
        let removed = {
            let mut state = lock(&self.state, "schedule");
            let Some(active) = state.active.take() else {
                return Ok(false);
            };
            match self.drop_wakeups(&mut state, &active.active.id) {
                Ok(removed) => removed,
                Err(e) => {
                    state.active = Some(active);
                    return Err(e);
                }
            }
        };
        for job in &removed {
            self.record(ScheduleEvent::Deleted, job);
        }
        Ok(true)
    }

    fn drop_wakeups(&self, state: &mut State, loop_id: &str) -> Result<Vec<Job>, ScheduleError> {
        let (removed, kept): (Vec<Job>, Vec<Job>) =
            std::mem::take(&mut state.jobs).into_iter().partition(
                |job| matches!(&job.kind, Kind::Wakeup { loop_id: id, .. } if id == loop_id),
            );
        state.jobs = kept;
        if !removed.is_empty()
            && let Err(e) = self.save(&state.jobs)
        {
            state.jobs.extend(removed);
            return Err(e);
        }
        Ok(removed)
    }

    /// Arms the next iteration of the self-paced loop `seconds` from now, replacing one that is
    /// pending. The loop's own prompt runs; nothing the caller supplies does.
    pub fn wake(&self, seconds: u64, fallback: bool) -> Result<Job, ScheduleError> {
        if !fallback && !(MIN_WAKE_SECONDS..=MAX_WAKE_SECONDS).contains(&seconds) {
            return Err(ScheduleError::BadDelay);
        }
        let (job, replaced) = {
            let mut state = lock(&self.state, "schedule");
            if self.loop_expired(&state) {
                let removed = self.finish_loop(&mut state)?;
                drop(state);
                for job in &removed {
                    self.record(ScheduleEvent::Deleted, job);
                }
                return Err(ScheduleError::NoLoop);
            }
            self.arm(&mut state, seconds, fallback)?
        };
        if let Some(old) = &replaced {
            self.record(ScheduleEvent::Deleted, old);
        }
        self.record(ScheduleEvent::Created, &job);
        Ok(job)
    }

    fn arm(
        &self,
        state: &mut State,
        seconds: u64,
        fallback: bool,
    ) -> Result<(Job, Option<Job>), ScheduleError> {
        let active = state
            .active
            .as_ref()
            .ok_or(ScheduleError::NoLoop)?
            .active
            .clone();
        let before = state.jobs.clone();
        let replaced = self.drop_wakeups_in_memory(state, &active.id);
        let now = self.clock.now_ms();
        let next = now + i64::try_from(seconds).unwrap_or(i64::MAX / 2) * 1000;
        let result = self.insert(
            state,
            Job {
                id: String::new(),
                cron: pinned_minute(next),
                prompt: active.prompt,
                recurring: false,
                origin: Origin::User,
                kind: Kind::Wakeup {
                    loop_id: active.id,
                    fallback,
                },
                created_ms: now,
                next_ms: next,
            },
        );
        match result {
            Ok(job) => Ok((job, replaced)),
            Err(e) => {
                state.jobs = before;
                Err(e)
            }
        }
    }

    /// The loop has run its 7 days, like any recurring task.
    fn loop_expired(&self, state: &State) -> bool {
        state
            .active
            .as_ref()
            .is_some_and(|active| self.clock.now_ms() >= active.started_ms.saturating_add(WEEK_MS))
    }

    /// Ends the loop and cancels its wakeup; the loop stays active if the save fails.
    fn finish_loop(&self, state: &mut State) -> Result<Vec<Job>, ScheduleError> {
        let Some(previous) = state.active.take() else {
            return Ok(Vec::new());
        };
        self.drop_wakeups(state, &previous.active.id)
            .inspect_err(|_| {
                state.active = Some(previous);
            })
    }

    fn drop_wakeups_in_memory(&self, state: &mut State, loop_id: &str) -> Option<Job> {
        let index = state.jobs.iter().position(
            |job| matches!(&job.kind, Kind::Wakeup { loop_id: id, .. } if id == loop_id),
        )?;
        Some(state.jobs.remove(index))
    }

    /// Called when an iteration of the self-paced loop has returned: sees whether the model
    /// scheduled the next one, and if not arms a fallback once, then ends the loop. A loop that
    /// cannot arm its fallback, or is 7 days old, ends too; an `Err` for the former leaves it ended.
    pub fn iteration_ended(&self) -> Result<LoopStep, ScheduleError> {
        let mut ended = Vec::new();
        let mut armed = None;
        let step = {
            let mut state = lock(&self.state, "schedule");
            let Some(active) = state.active.as_ref() else {
                return Ok(LoopStep::NoLoop);
            };
            let id = active.active.id.clone();
            let was_fallback = active.last_was_fallback;
            if self.loop_expired(&state) {
                ended = self.finish_loop(&mut state)?;
                LoopStep::Ended
            } else if Self::pending_wakeup(&state.jobs, &id).is_some() {
                state
                    .active
                    .as_mut()
                    .expect("checked above")
                    .last_was_fallback = false;
                LoopStep::Continues
            } else if !was_fallback {
                match self.arm(&mut state, FALLBACK_SECONDS, true) {
                    Ok((job, _)) => armed = Some(job),
                    Err(e) => {
                        // Nothing pends and nothing will fire, so the loop cannot stay open.
                        state.active = None;
                        return Err(e);
                    }
                }
                state
                    .active
                    .as_mut()
                    .expect("checked above")
                    .last_was_fallback = true;
                LoopStep::FallbackArmed
            } else {
                let previous = state.active.take();
                match self.drop_wakeups(&mut state, &id) {
                    Ok(removed) => ended = removed,
                    Err(e) => {
                        state.active = previous;
                        return Err(e);
                    }
                }
                LoopStep::Ended
            }
        };
        if let Some(job) = &armed {
            self.record(ScheduleEvent::Created, job);
        }
        for job in &ended {
            self.record(ScheduleEvent::Deleted, job);
        }
        Ok(step)
    }
}

impl ScheduleStore for Scheduler {
    fn create(&self, job: NewJob) -> Result<JobInfo, ScheduleError> {
        self.create(JobSpec {
            cron: job.cron,
            prompt: job.prompt,
            recurring: job.recurring,
            origin: Origin::Model,
        })
        .map(|job| job.info())
    }

    fn list(&self) -> Vec<JobInfo> {
        Scheduler::list(self).iter().map(Job::info).collect()
    }

    fn delete(&self, id: &str) -> Result<bool, ScheduleError> {
        Scheduler::delete(self, id)
    }

    fn wake(&self, request: WakeRequest) -> Result<WakeOutcome, ScheduleError> {
        match request {
            WakeRequest::Stop => {
                if self.end_loop()? {
                    Ok(WakeOutcome::Stopped)
                } else {
                    Err(ScheduleError::NoLoop)
                }
            }
            WakeRequest::After { seconds, .. } => self
                .wake(seconds, false)
                .map(|job| WakeOutcome::Armed(job.info())),
        }
    }
}

/// The store the tools are given: a failed save is also told to the human, not only to the model.
pub struct ReportedSchedule {
    pub scheduler: Arc<Scheduler>,
    pub approver: Arc<dyn Approver>,
}

impl ReportedSchedule {
    fn reported<T>(&self, result: Result<T, ScheduleError>) -> Result<T, ScheduleError> {
        if let Err(e @ ScheduleError::Persist { .. }) = &result {
            self.approver
                .warn(&format!("the schedule was not saved: {}", chain(e)));
        }
        result
    }
}

impl ScheduleStore for ReportedSchedule {
    fn create(&self, job: NewJob) -> Result<JobInfo, ScheduleError> {
        self.reported(ScheduleStore::create(self.scheduler.as_ref(), job))
    }

    fn list(&self) -> Vec<JobInfo> {
        ScheduleStore::list(self.scheduler.as_ref())
    }

    fn delete(&self, id: &str) -> Result<bool, ScheduleError> {
        self.reported(Scheduler::delete(&self.scheduler, id))
    }

    fn wake(&self, request: WakeRequest) -> Result<WakeOutcome, ScheduleError> {
        self.reported(ScheduleStore::wake(self.scheduler.as_ref(), request))
    }
}

#[cfg(test)]
mod tests;
