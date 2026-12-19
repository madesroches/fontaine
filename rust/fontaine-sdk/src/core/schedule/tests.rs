use super::*;
use crate::core::warn_slot::tests::Recorder;

fn warnings_of(scheduler: &Scheduler) -> Vec<String> {
    let recorder = Arc::new(Recorder::default());
    scheduler.attach_approver(recorder.clone());
    recorder.messages()
}

fn at(y: i16, mo: i8, d: i8, h: i8, mi: i8) -> ZonedDateTime {
    civil::date(y, mo, d)
        .at(h, mi, 0, 0)
        .to_zoned_datetime(TimeZone::UTC)
        .unwrap()
}

fn next(expr: &str, after: &ZonedDateTime) -> Result<ZonedDateTime, ScheduleError> {
    Cron::parse(expr)?.next_after(after)
}

fn assert_next(expr: &str, after: &ZonedDateTime, expected: ZonedDateTime) {
    assert_eq!(next(expr, after).unwrap(), expected, "{expr} after {after}");
}

#[test]
fn a_local_time_reads_year_to_minute_in_the_zone() {
    // 2026-01-15 12:00:00 UTC.
    let zone = TimeZone::fixed(jiff::tz::Offset::from_seconds(5 * 3600 + 30 * 60).unwrap());
    assert_eq!(local_time_in(1_768_478_400_000, zone), "2026-01-15 17:30");
}

#[test]
fn every_field_form_matches() {
    let start = at(2026, 1, 1, 10, 0);
    assert_next("* * * * *", &start, at(2026, 1, 1, 10, 1));
    assert_next("5 * * * *", &start, at(2026, 1, 1, 10, 5));
    assert_next(
        "*/15 * * * *",
        &at(2026, 1, 1, 10, 15),
        at(2026, 1, 1, 10, 30),
    );
    assert_next("10-20/5 * * * *", &start, at(2026, 1, 1, 10, 10));
    assert_next(
        "10-20/5 * * * *",
        &at(2026, 1, 1, 10, 10),
        at(2026, 1, 1, 10, 15),
    );
    assert_next(
        "1,30,45 * * * *",
        &at(2026, 1, 1, 10, 1),
        at(2026, 1, 1, 10, 30),
    );
    assert_next("0 9 * * *", &start, at(2026, 1, 2, 9, 0));
    assert_next("0 */6 * * *", &start, at(2026, 1, 1, 12, 0));
    assert_next("30 14 15 * *", &start, at(2026, 1, 15, 14, 30));
    assert_next("0 0 1 3 *", &start, at(2026, 3, 1, 0, 0));
    assert_next("0 0 1 1,7 *", &start, at(2026, 7, 1, 0, 0));
}

#[test]
fn the_next_minute_is_strictly_after() {
    let exact = at(2026, 1, 1, 10, 5);
    assert_next("5 10 * * *", &exact, at(2026, 1, 2, 10, 5));
    let mid_minute = civil::date(2026, 1, 1)
        .at(10, 4, 30, 0)
        .to_zoned_datetime(TimeZone::UTC)
        .unwrap();
    assert_next("5 10 * * *", &mid_minute, exact);
}

#[test]
fn sunday_is_zero_or_seven() {
    // 2026-01-01 is a Thursday; the next Sunday is the 4th.
    let start = at(2026, 1, 1, 0, 0);
    assert_next("0 0 * * 0", &start, at(2026, 1, 4, 0, 0));
    assert_next("0 0 * * 7", &start, at(2026, 1, 4, 0, 0));
    assert_next("0 0 * * 5-7", &start, at(2026, 1, 2, 0, 0));
    assert_next("0 0 * * 1-5", &start, at(2026, 1, 2, 0, 0));
    assert_next("0 0 * * */2", &start, at(2026, 1, 3, 0, 0));
}

#[test]
fn day_of_month_and_day_of_week_match_on_either_when_both_are_restricted() {
    let start = at(2026, 1, 1, 0, 0);
    // The 15th, or a Monday.
    assert_next("0 0 15 * 1", &start, at(2026, 1, 5, 0, 0));
    assert_next("0 0 15 * 1", &at(2026, 1, 12, 0, 0), at(2026, 1, 15, 0, 0));
    // A star on one side leaves the other to decide.
    assert_next("0 0 15 * *", &start, at(2026, 1, 15, 0, 0));
    assert_next("0 0 * * 1", &start, at(2026, 1, 5, 0, 0));
}

#[test]
fn the_search_rolls_over_months_and_years() {
    assert_next("0 0 1 1 *", &at(2026, 1, 1, 0, 0), at(2027, 1, 1, 0, 0));
    assert_next(
        "59 23 31 12 *",
        &at(2026, 1, 1, 0, 0),
        at(2026, 12, 31, 23, 59),
    );
    assert_next("0 0 * * *", &at(2026, 12, 31, 12, 0), at(2027, 1, 1, 0, 0));
    assert_next("0 0 31 * *", &at(2026, 1, 31, 0, 0), at(2026, 3, 31, 0, 0));
}

#[test]
fn february_the_twenty_ninth_waits_for_a_leap_year() {
    assert_next("0 0 29 2 *", &at(2026, 1, 1, 0, 0), at(2028, 2, 29, 0, 0));
    assert_next("0 0 29 2 *", &at(2028, 3, 1, 0, 0), at(2032, 2, 29, 0, 0));
}

#[test]
fn syntax_outside_the_five_numeric_fields_is_rejected() {
    for bad in [
        "",
        "* * * *",
        "* * * * * *",
        "L * * * *",
        "0 0 L * *",
        "0 0 15W * *",
        "0 0 ? * *",
        "0 0 * JAN *",
        "0 0 * * MON",
        "60 * * * *",
        "* 24 * * *",
        "* * 0 * *",
        "* * 32 * *",
        "* * * 0 *",
        "* * * 13 *",
        "* * * * 8",
        "5-1 * * * *",
        "*/0 * * * *",
        "5/10 * * * *",
        "-5 * * * *",
        "1,,2 * * * *",
        "*/x * * * *",
    ] {
        assert!(
            matches!(Cron::parse(bad), Err(ScheduleError::BadCron(_))),
            "`{bad}` should be rejected"
        );
    }
    assert!(Cron::parse("  0   9  *  * 1-5 ").is_ok());
}

#[test]
fn an_expression_that_never_matches_is_an_error() {
    assert!(matches!(
        next("0 0 31 2 *", &at(2026, 1, 1, 0, 0)),
        Err(ScheduleError::NeverFires)
    ));
    assert!(matches!(
        next("0 0 30 2 *", &at(2026, 1, 1, 0, 0)),
        Err(ScheduleError::NeverFires)
    ));
}

fn paris(dt: civil::DateTime) -> ZonedDateTime {
    dt.in_tz("Europe/Paris").unwrap()
}

#[test]
fn a_local_time_the_clock_skips_is_passed_over() {
    // Paris skips 02:00-03:00 on 2026-03-29.
    let before = paris(civil::date(2026, 3, 28).at(12, 0, 0, 0));
    let cron = Cron::parse("30 2 * * *").unwrap();
    let fired = cron.next_after(&before).unwrap();
    // 02:30 does not exist on the 29th, so the run is the next day's.
    assert_eq!(fired.datetime(), civil::date(2026, 3, 30).at(2, 30, 0, 0));
    // A time either side of the gap is unaffected.
    let after_gap = Cron::parse("30 3 * * *")
        .unwrap()
        .next_after(&before)
        .unwrap();
    assert_eq!(after_gap.day(), 29);
}

#[test]
fn a_repeated_local_time_fires_on_its_first_occurrence() {
    // Paris repeats 02:00-03:00 on 2026-10-25: first at +02:00, then at +01:00.
    let before = paris(civil::date(2026, 10, 25).at(1, 0, 0, 0));
    let fired = Cron::parse("30 2 * * *")
        .unwrap()
        .next_after(&before)
        .unwrap();
    assert_eq!(fired.datetime(), civil::date(2026, 10, 25).at(2, 30, 0, 0));
    assert_eq!(fired.offset().seconds(), 2 * 3600);
}

#[test]
fn a_repeated_local_time_fires_on_its_second_occurrence_when_the_first_has_passed() {
    // 01:10 UTC is 02:10 in Paris on the second pass, so the first 02:30 (00:30 UTC) is behind.
    let after = "2026-10-25T01:10:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .to_zoned_datetime(TimeZone::get("Europe/Paris").unwrap());
    assert_eq!(after.offset().seconds(), 3600);
    let fired = Cron::parse("30 2 * * *")
        .unwrap()
        .next_after(&after)
        .unwrap();
    assert_eq!(fired.datetime(), civil::date(2026, 10, 25).at(2, 30, 0, 0));
    assert_eq!(fired.offset().seconds(), 3600);
}

#[test]
fn describe_words_the_common_cadences() {
    let d = |expr: &str| Cron::parse(expr).unwrap().describe();
    assert_eq!(d("* * * * *"), "every minute");
    assert_eq!(d("*/5 * * * *"), "every 5 minutes");
    assert_eq!(d("*/1 * * * *"), "every minute");
    assert_eq!(d("0 * * * *"), "every hour");
    assert_eq!(d("0 */2 * * *"), "every 2 hours");
    assert_eq!(d("30 9 * * *"), "daily at 09:30");
    assert_eq!(d("0 0 */3 * *"), "every 3 days");
    assert_eq!(d("0 9 * * 1-5"), "cron `0 9 * * 1-5`");
}

// ---- Scheduler ----

struct Rig {
    dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    ledger: Arc<Ledger>,
    scheduler: Scheduler,
}

// 2026-01-15 12:00:00 UTC; local minutes are aligned in every zone whose offset is a whole
// number of quarter hours.
const START_MS: i64 = 1_768_478_400_000;

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(START_MS));
    let ledger = Arc::new(Ledger::create(dir.path()).unwrap());
    let scheduler = Scheduler::new(dir.path(), ledger.clone(), clock.clone());
    Rig {
        dir,
        clock,
        ledger,
        scheduler,
    }
}

impl Rig {
    fn reopen(&self) -> Scheduler {
        Scheduler::load(self.dir.path(), self.ledger.clone(), self.clock.clone())
    }

    fn events(&self) -> Vec<(ScheduleEvent, String)> {
        self.ledger
            .read()
            .unwrap()
            .into_iter()
            .filter_map(|entry| match entry.record {
                Record::Scheduled { event, id, .. } => Some((event, id)),
                _ => None,
            })
            .collect()
    }
}

fn spec(cron: &str, recurring: bool) -> JobSpec {
    JobSpec {
        cron: cron.to_string(),
        prompt: "check the build".to_string(),
        recurring,
        origin: Origin::Model,
    }
}

const MINUTE: Duration = Duration::from_secs(60);

#[test]
fn create_list_and_delete() {
    let rig = rig();
    let a = rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    let b = rig.scheduler.create(spec("* * * * *", true)).unwrap();
    assert_eq!(a.id.len(), 8);
    assert!(
        a.id.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_eq!(rig.scheduler.count(), 2);
    let listed = rig.scheduler.list();
    assert_eq!(listed.len(), 2);
    assert!(listed[0].next_ms <= listed[1].next_ms);
    assert!(rig.scheduler.delete(&a.id).unwrap());
    assert!(!rig.scheduler.delete(&a.id).unwrap());
    assert_eq!(rig.scheduler.list()[0].id, b.id);
    assert_eq!(
        rig.events(),
        vec![
            (ScheduleEvent::Created, a.id.clone()),
            (ScheduleEvent::Created, b.id.clone()),
            (ScheduleEvent::Deleted, a.id),
        ]
    );
}

#[test]
fn limits_and_bad_input_are_refused_without_changing_anything() {
    let rig = rig();
    for n in 0..MAX_JOBS {
        rig.scheduler
            .create(spec("* * * * *", true))
            .unwrap_or_else(|e| panic!("{n}: {e}"));
    }
    assert!(matches!(
        rig.scheduler.create(spec("* * * * *", true)),
        Err(ScheduleError::TooMany)
    ));
    assert_eq!(rig.scheduler.count(), MAX_JOBS);

    let rig = self::rig();
    let mut long = spec("* * * * *", true);
    long.prompt = "x".repeat(MAX_PROMPT_CHARS + 1);
    assert!(matches!(
        rig.scheduler.create(long),
        Err(ScheduleError::PromptTooLong)
    ));
    let mut exact = spec("* * * * *", true);
    exact.prompt = "x".repeat(MAX_PROMPT_CHARS);
    assert!(rig.scheduler.create(exact).is_ok());
    let mut blank = spec("* * * * *", true);
    blank.prompt = "  \n".to_string();
    assert!(matches!(
        rig.scheduler.create(blank),
        Err(ScheduleError::EmptyPrompt)
    ));
    assert!(matches!(
        rig.scheduler.create(spec("0 0 31 2 *", false)),
        Err(ScheduleError::NeverFires)
    ));
    assert!(matches!(
        rig.scheduler.create(spec("nope", true)),
        Err(ScheduleError::BadCron(_))
    ));
    assert_eq!(rig.scheduler.count(), 1);
}

#[test]
fn a_job_is_due_only_once_its_time_has_come() {
    let rig = rig();
    let job = rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    assert!(rig.scheduler.due().is_none());
    assert_eq!(rig.scheduler.next_wake(), Some(job.next_ms));
    rig.clock.set(job.next_ms - 1);
    assert!(rig.scheduler.due().is_none());
    rig.clock.set(job.next_ms);
    let fired = rig.scheduler.due().expect("due");
    assert_eq!(fired.job.id, job.id);
    assert!(!fired.last_run);
    assert!(rig.scheduler.due().is_none(), "re-armed past now");
}

#[test]
fn a_one_shot_is_removed_when_it_fires() {
    let rig = rig();
    let job = rig.scheduler.create(spec("* * * * *", false)).unwrap();
    rig.clock.set(job.next_ms);
    assert_eq!(rig.scheduler.due().unwrap().job.id, job.id);
    assert_eq!(rig.scheduler.count(), 0);
    assert_eq!(rig.scheduler.next_wake(), None);
    assert!(rig.scheduler.due().is_none());
    assert_eq!(rig.events().last().unwrap().0, ScheduleEvent::Fired);
}

#[test]
fn a_recurring_job_that_fell_due_while_busy_fires_once_without_catching_up() {
    let rig = rig();
    let job = rig.scheduler.create(spec("* * * * *", true)).unwrap();
    rig.clock.set(job.next_ms + 3 * 60 * 60 * 1000 + 17_000);
    assert!(rig.scheduler.due().is_some());
    assert!(rig.scheduler.due().is_none(), "no missed runs are replayed");
    let rearmed = rig.scheduler.list()[0].next_ms;
    let now = rig.clock.now_ms();
    assert!(
        rearmed > now && rearmed - now <= 60_000,
        "{rearmed} vs {now}"
    );
    let fired_events = rig
        .events()
        .into_iter()
        .filter(|(event, _)| *event == ScheduleEvent::Fired)
        .count();
    assert_eq!(fired_events, 1);
}

#[test]
fn the_earliest_due_job_goes_first() {
    let rig = rig();
    let every_five = rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    let every_minute = rig.scheduler.create(spec("* * * * *", true)).unwrap();
    rig.clock.set(every_five.next_ms.max(every_minute.next_ms));
    let first = rig.scheduler.due().unwrap().job;
    assert_eq!(
        first.id,
        if every_five.next_ms <= every_minute.next_ms {
            every_five.id
        } else {
            every_minute.id
        }
    );
    assert!(rig.scheduler.due().is_some());
    assert!(rig.scheduler.due().is_none());
}

#[test]
fn a_recurring_job_fires_one_last_time_after_seven_days_and_is_removed() {
    let rig = rig();
    let job = rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    rig.clock.set(job.created_ms + WEEK_MS - 1);
    let near = rig.scheduler.due();
    assert!(near.is_some_and(|f| !f.last_run));
    assert_eq!(rig.scheduler.count(), 1);
    rig.clock.set(job.created_ms + WEEK_MS + 10 * 60 * 1000);
    let last = rig.scheduler.due().expect("final run");
    assert!(last.last_run);
    assert_eq!(rig.scheduler.count(), 0);
    let events = rig.events();
    assert_eq!(events[events.len() - 1].0, ScheduleEvent::Expired);
}

#[test]
fn tasks_survive_a_reopen_and_the_file_is_owner_only() {
    let rig = rig();
    let job = rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    let text = std::fs::read_to_string(rig.dir.path().join(SCHEDULE_FILE)).unwrap();
    assert!(text.contains(&job.id));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(rig.dir.path().join(SCHEDULE_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }
    rig.clock.advance(MINUTE);
    let reopened = rig.reopen();
    assert!(warnings_of(&reopened).is_empty());
    let listed = reopened.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, job.id);
    assert_eq!(listed[0].prompt, job.prompt);
    assert!(listed[0].next_ms > rig.clock.now_ms());
}

#[test]
fn restoring_drops_what_expired_what_passed_and_wakeups_and_says_so_once() {
    let rig = rig();
    let recurring = rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    let soon = rig.scheduler.create(spec("* * * * *", false)).unwrap();
    let far = rig.scheduler.create(spec("0 0 1 1 *", false)).unwrap();
    let active = rig.scheduler.begin_loop("watch").unwrap();
    let wakeup = rig.scheduler.wake(120, false).unwrap();
    assert!(matches!(wakeup.kind, Kind::Wakeup { ref loop_id, .. } if *loop_id == active.id));

    // Eight minutes later the one-shot has passed and the wakeup is stale.
    rig.clock.advance(MINUTE * 8);
    let reopened = rig.reopen();
    reopened.settle_expired();
    let ids: Vec<String> = reopened.list().into_iter().map(|j| j.id).collect();
    assert!(ids.contains(&recurring.id) && ids.contains(&far.id));
    assert!(!ids.contains(&soon.id) && !ids.contains(&wakeup.id));
    assert_eq!(
        warnings_of(&reopened),
        ["2 scheduled tasks expired while the session was closed"]
    );
    assert!(reopened.active_loop().is_none(), "a loop is not restored");
    let on_disk = std::fs::read_to_string(rig.dir.path().join(SCHEDULE_FILE)).unwrap();
    assert!(
        !on_disk.contains(&wakeup.id) && on_disk.contains(&recurring.id),
        "settling rewrites the file with the kept jobs"
    );
    assert!(
        rig.events()
            .contains(&(ScheduleEvent::Expired, soon.id.clone()))
    );

    // A week later the recurring job has run out too.
    rig.clock.advance(Duration::from_millis(WEEK_MS as u64));
    let later = rig.reopen();
    later.settle_expired();
    assert!(later.list().iter().all(|j| j.id != recurring.id));
    assert_eq!(later.list().len(), 1, "only the far one-shot is left");
    // The earlier drops were already settled, so only the recurring job counts now.
    assert_eq!(
        warnings_of(&later),
        ["1 scheduled task expired while the session was closed"]
    );

    let disabled = rig.reopen();
    assert!(
        warnings_of(&disabled).is_empty(),
        "loading alone says nothing"
    );
}

#[test]
fn a_restored_recurring_job_does_not_replay_missed_runs() {
    let rig = rig();
    rig.scheduler.create(spec("* * * * *", true)).unwrap();
    rig.clock.advance(MINUTE * 90);
    let reopened = rig.reopen();
    assert!(reopened.due().is_none());
}

#[test]
fn an_unparseable_file_is_an_empty_scheduler_with_one_warning() {
    let rig = rig();
    std::fs::write(rig.dir.path().join(SCHEDULE_FILE), "{not json").unwrap();
    let reopened = rig.reopen();
    assert_eq!(reopened.count(), 0);
    let warnings = warnings_of(&reopened);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("schedule.json"), "{warnings:?}");
}

#[test]
fn a_missing_file_is_empty_without_a_warning() {
    let rig = rig();
    let reopened = rig.reopen();
    assert_eq!(reopened.count(), 0);
    assert!(warnings_of(&reopened).is_empty());
}

#[test]
fn clear_deletes_every_job_records_each_and_empties_the_file() {
    let rig = rig();
    let a = rig.scheduler.create(spec("* * * * *", true)).unwrap();
    let b = rig.scheduler.create(spec("*/5 * * * *", false)).unwrap();
    rig.scheduler.begin_loop("watch").unwrap();
    assert_eq!(rig.scheduler.clear().unwrap(), 2);
    assert_eq!(rig.scheduler.count(), 0);
    assert!(rig.scheduler.active_loop().is_none());
    let events = rig.events();
    assert!(events.contains(&(ScheduleEvent::Deleted, a.id)));
    assert!(events.contains(&(ScheduleEvent::Deleted, b.id)));
    assert_eq!(rig.reopen().count(), 0);
    let text = std::fs::read_to_string(rig.dir.path().join(SCHEDULE_FILE)).unwrap();
    assert_eq!(text.trim(), "[]");
}

#[test]
fn a_failed_save_leaves_the_schedule_as_it_was() {
    let rig = rig();
    let missing = rig.dir.path().join("gone");
    let scheduler = Scheduler::new(&missing, rig.ledger.clone(), rig.clock.clone());
    let error = scheduler.create(spec("* * * * *", true)).unwrap_err();
    assert!(matches!(error, ScheduleError::Persist { .. }));
    assert_eq!(scheduler.count(), 0);
}

#[test]
fn a_failed_save_is_also_told_to_the_human() {
    let rig = rig();
    let missing = rig.dir.path().join("gone");
    let approver = Arc::new(Recorder::default());
    let store = ReportedSchedule {
        scheduler: Arc::new(Scheduler::new(
            &missing,
            rig.ledger.clone(),
            rig.clock.clone(),
        )),
        approver: approver.clone(),
    };
    let job = NewJob {
        cron: "* * * * *".into(),
        prompt: "p".into(),
        recurring: true,
    };
    assert!(ScheduleStore::create(&store, job).is_err());
    assert_eq!(approver.messages().len(), 1);
}

#[test]
fn a_failed_save_in_due_reaches_an_attached_approver_with_no_drain() {
    let rig = rig();
    let own = tempfile::tempdir().unwrap();
    let scheduler = Scheduler::new(own.path(), rig.ledger.clone(), rig.clock.clone());
    let approver = Arc::new(Recorder::default());
    scheduler.attach_approver(approver.clone());
    scheduler.create(spec("* * * * *", false)).unwrap();
    std::fs::remove_dir_all(own.path()).unwrap();
    rig.clock.advance(MINUTE * 2);
    assert!(scheduler.due().is_some());
    let messages = approver.messages();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("not saved"), "{messages:?}");
}

#[test]
fn the_store_marks_what_the_model_schedules_as_the_models() {
    let rig = rig();
    let info = ScheduleStore::create(
        &rig.scheduler,
        NewJob {
            cron: "*/5 * * * *".into(),
            prompt: "p".into(),
            recurring: true,
        },
    )
    .unwrap();
    assert_eq!(info.origin, "the model");
    assert_eq!(info.cadence, "every 5 minutes");
    assert_eq!(rig.scheduler.list()[0].origin, Origin::Model);
}

// ---- the self-paced loop ----

#[test]
fn deleting_the_wakeup_ends_the_loop() {
    let rig = rig();
    rig.scheduler.begin_loop("watch").unwrap();
    let wake = rig.scheduler.wake(120, false).unwrap();
    assert!(rig.scheduler.delete(&wake.id).unwrap());
    assert!(rig.scheduler.active_loop().is_none());
    rig.scheduler.begin_loop("again").unwrap();
}

#[test]
fn a_fallback_that_cannot_be_armed_ends_the_loop() {
    let rig = rig();
    for _ in 0..MAX_JOBS {
        rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    }
    rig.scheduler.begin_loop("watch").unwrap();
    assert!(matches!(
        rig.scheduler.iteration_ended(),
        Err(ScheduleError::TooMany)
    ));
    assert!(rig.scheduler.active_loop().is_none());
    rig.scheduler.begin_loop("again").unwrap();
}

#[test]
fn a_loop_ends_seven_days_after_it_began() {
    let rig = rig();
    rig.scheduler.begin_loop("watch").unwrap();
    rig.scheduler.wake(600, false).unwrap();
    rig.clock.set(START_MS + WEEK_MS);
    assert_eq!(rig.scheduler.iteration_ended().unwrap(), LoopStep::Ended);
    assert!(rig.scheduler.active_loop().is_none());
    assert_eq!(rig.scheduler.count(), 0);

    rig.scheduler.begin_loop("again").unwrap();
    rig.clock.set(START_MS + 2 * WEEK_MS);
    assert!(matches!(
        rig.scheduler.wake(600, false),
        Err(ScheduleError::NoLoop)
    ));
    assert!(rig.scheduler.active_loop().is_none());
}

#[test]
fn a_saved_time_jiff_cannot_show_is_dropped_not_a_panic() {
    let rig = rig();
    let job = rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    let mut bad = job.clone();
    bad.id = "bad00001".into();
    bad.next_ms = i64::MAX;
    let mut worse = job.clone();
    worse.id = "bad00002".into();
    worse.created_ms = i64::MIN;
    let file = rig.dir.path().join(SCHEDULE_FILE);
    std::fs::write(
        &file,
        serde_json::to_vec(&[job.clone(), bad, worse]).unwrap(),
    )
    .unwrap();
    let loaded = rig.reopen();
    assert_eq!(loaded.list().len(), 1);
    loaded.settle_expired();
    assert!(warnings_of(&loaded)[0].contains("2 scheduled tasks expired"));
}

#[test]
fn a_huge_step_is_rejected_not_overflowed() {
    assert!(matches!(
        Cron::parse("1-59/4294967295 * * * *"),
        Err(ScheduleError::BadCron(_))
    ));
}

#[test]
fn a_wakeup_needs_a_loop_and_rearms_the_loops_own_prompt() {
    let rig = rig();
    assert!(matches!(
        rig.scheduler.wake(120, false),
        Err(ScheduleError::NoLoop)
    ));
    let active = rig.scheduler.begin_loop("keep watching CI").unwrap();
    assert!(matches!(
        rig.scheduler.begin_loop("again"),
        Err(ScheduleError::LoopActive)
    ));
    assert!(!rig.scheduler.wakeup_pending());
    let first = rig.scheduler.wake(120, false).unwrap();
    assert_eq!(first.prompt, "keep watching CI");
    assert!(!first.recurring);
    assert_eq!(first.origin, Origin::User);
    assert_eq!(first.next_ms, START_MS + 120_000);
    assert_eq!(first.cron.split(' ').count(), 5);
    assert!(rig.scheduler.wakeup_pending());
    // A later wakeup replaces the pending one.
    let second = rig.scheduler.wake(300, false).unwrap();
    assert_eq!(rig.scheduler.count(), 1);
    assert_eq!(rig.scheduler.list()[0].id, second.id);
    assert!(matches!(
        rig.scheduler.wake(59, false),
        Err(ScheduleError::BadDelay)
    ));
    assert!(matches!(
        rig.scheduler.wake(3601, false),
        Err(ScheduleError::BadDelay)
    ));
    assert_eq!(rig.scheduler.active_loop().unwrap(), active);
}

#[test]
fn an_iteration_that_schedules_nothing_arms_one_fallback_then_ends_the_loop() {
    let rig = rig();
    rig.scheduler.begin_loop("watch").unwrap();
    assert_eq!(
        rig.scheduler.iteration_ended().unwrap(),
        LoopStep::FallbackArmed
    );
    let fallback = rig.scheduler.list().remove(0);
    assert!(matches!(fallback.kind, Kind::Wakeup { fallback: true, .. }));
    assert_eq!(
        fallback.next_ms,
        START_MS + (FALLBACK_SECONDS as i64) * 1000
    );
    // The fallback fires and the iteration schedules nothing again.
    rig.clock.set(fallback.next_ms);
    assert!(rig.scheduler.due().is_some());
    assert_eq!(rig.scheduler.iteration_ended().unwrap(), LoopStep::Ended);
    assert!(rig.scheduler.active_loop().is_none());
    assert_eq!(rig.scheduler.iteration_ended().unwrap(), LoopStep::NoLoop);
}

#[test]
fn scheduling_a_wakeup_resets_the_fallback_allowance() {
    let rig = rig();
    rig.scheduler.begin_loop("watch").unwrap();
    assert_eq!(
        rig.scheduler.iteration_ended().unwrap(),
        LoopStep::FallbackArmed
    );
    let job = rig.scheduler.list().remove(0);
    rig.clock.set(job.next_ms);
    rig.scheduler.due().unwrap();
    rig.scheduler.wake(600, false).unwrap();
    assert_eq!(
        rig.scheduler.iteration_ended().unwrap(),
        LoopStep::Continues
    );
    let job = rig.scheduler.list().remove(0);
    rig.clock.set(job.next_ms);
    rig.scheduler.due().unwrap();
    assert_eq!(
        rig.scheduler.iteration_ended().unwrap(),
        LoopStep::FallbackArmed
    );
}

#[test]
fn stopping_a_loop_cancels_its_wakeup() {
    let rig = rig();
    assert!(!rig.scheduler.end_loop().unwrap());
    rig.scheduler.begin_loop("watch").unwrap();
    rig.scheduler.wake(120, false).unwrap();
    assert!(rig.scheduler.end_loop().unwrap());
    assert_eq!(rig.scheduler.count(), 0);
    assert!(!rig.scheduler.wakeup_pending());
    assert_eq!(rig.scheduler.iteration_ended().unwrap(), LoopStep::NoLoop);
    // The store's stop says so when there is no loop.
    assert!(matches!(
        ScheduleStore::wake(&rig.scheduler, WakeRequest::Stop),
        Err(ScheduleError::NoLoop)
    ));
}

#[test]
fn until_next_wake_counts_down_to_zero() {
    let rig = rig();
    assert_eq!(rig.scheduler.until_next_wake(), None);
    let job = rig.scheduler.create(spec("*/5 * * * *", true)).unwrap();
    let wait = rig.scheduler.until_next_wake().unwrap();
    assert_eq!(wait.as_millis() as i64, job.next_ms - START_MS);
    rig.clock.set(job.next_ms + 5000);
    assert_eq!(rig.scheduler.until_next_wake(), Some(Duration::ZERO));
}
