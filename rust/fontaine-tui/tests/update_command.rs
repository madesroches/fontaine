//! `/update` in the terminal UI: the handler reports at once and the shell's job — here a fake
//! that only records its start — publishes the state the welcome shows and sends the notice on
//! the feed.

mod common;

use std::sync::{Arc, Mutex};

use common::World;
use fontaine_sdk::core::notice::Notice;
use fontaine_tui::{DriveOptions, UpdateState, Updater};
use tokio::sync::watch;

type Calls = Arc<Mutex<Vec<(bool, UpdateState)>>>;

/// A state channel whose `Updater` records every job start beside the state `Updating` replaced.
fn updater() -> (watch::Sender<UpdateState>, Updater, Calls) {
    let (tx, _rx) = watch::channel(UpdateState::Idle);
    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let updater = Updater::new(tx.clone(), move |rollback, replaced| {
        seen.lock().unwrap().push((rollback, replaced));
    });
    (tx, updater, calls)
}

fn options(update: Option<Updater>) -> DriveOptions {
    DriveOptions {
        update,
        ..DriveOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn update_reports_at_once_runs_the_job_once_and_shows_what_it_publishes() {
    let (state, update, calls) = updater();
    let (notices, feed) = fontaine_tui::notice_feed();
    let mut w = World::new(vec![]);
    w.feed = Some(feed);
    w.run_with(options(Some(update)), |ui, _| async move {
        ui.idle().await;
        ui.send("/update");
        ui.wait_for("checking for a newer build…").await;
        assert_eq!(
            *calls.lock().unwrap(),
            vec![(false, UpdateState::Idle)],
            "the job runs once, with the plain form, and `Updating` replaced `Idle`"
        );
        ui.wait_for("updating…").await;

        // A second `/update` while the first runs is refused and starts nothing.
        ui.send("/update");
        ui.wait_for("an update is already running").await;
        assert_eq!(calls.lock().unwrap().len(), 1);

        // What the job publishes reaches the frame with no key press, and its notice lands in
        // the transcript.
        let from_job = state.clone();
        tokio::task::spawn_blocking(move || {
            from_job.send_replace(UpdateState::Installed {
                version: "v0.4.1".into(),
            });
        })
        .await
        .unwrap();
        ui.wait_for("updated to v0.4.1 · restart to use it").await;
        let _ = notices.send(Notice::info("updated to 0.4.1 — restart to use it"));
        ui.wait_for("updated to 0.4.1 — restart to use it").await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_runs_the_job_with_rollback_and_says_nothing_about_checking() {
    let (_state, update, calls) = updater();
    let w = World::new(vec![]);
    w.run_with(options(Some(update)), |ui, _| async move {
        ui.idle().await;
        ui.send("/update --rollback");
        ui.wait_for("updating…").await;
        assert_eq!(*calls.lock().unwrap(), vec![(true, UpdateState::Idle)]);
        assert!(
            !ui.screen().contains("checking for a newer build"),
            "{}",
            ui.screen()
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_argument_is_the_usage_line_and_runs_nothing() {
    let (_state, update, calls) = updater();
    let w = World::new(vec![]);
    w.run_with(options(Some(update)), |ui, _| async move {
        ui.idle().await;
        ui.send("/update x");
        ui.wait_for("usage: /update [--rollback]").await;
        assert!(
            calls.lock().unwrap().is_empty(),
            "{:?}",
            calls.lock().unwrap()
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_updater_update_says_it_is_unavailable() {
    let w = World::new(vec![]);
    w.run_with(options(None), |ui, _| async move {
        ui.idle().await;
        ui.send("/update");
        ui.wait_for("/update is not available in this terminal session")
            .await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_published_from_another_thread_reaches_the_frame_with_no_key_press() {
    let (state, update, _calls) = updater();
    let w = World::new(vec![]);
    w.run_with(options(Some(update)), |ui, _| async move {
        ui.idle().await;
        let publisher = state.clone();
        std::thread::spawn(move || {
            publisher.send_replace(UpdateState::Staged {
                version: "v0.4.1".into(),
            });
        })
        .join()
        .unwrap();
        ui.wait_for("v0.4.1 staged · installs when you quit").await;

        state.send_replace(UpdateState::Updating);
        ui.wait_for("updating…").await;
    })
    .await;
}
