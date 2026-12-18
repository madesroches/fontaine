//! `/bug` end to end: the preview, cancelling, filing with a fake `gh`, and the URL fallback.

#![cfg(unix)]

mod common;

use common::{World, text_turn};
use ratatui::crossterm::event::KeyCode;
use std::path::Path;

fn bundles(data: &Path) -> Vec<String> {
    std::fs::read_dir(data.join("bug-reports"))
        .map(|dir| {
            dir.filter_map(Result::ok)
                .map(|e| std::fs::read_to_string(e.path()).unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn bug_records(w: &World) -> Vec<serde_json::Value> {
    w.audit()
        .into_iter()
        .filter(|r| r["tool"] == "bug")
        .collect()
}

fn fake_gh(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("gh");
    std::fs::write(
        &path,
        "#!/bin/sh\nif [ \"$1\" = auth ]; then exit 0; fi\necho https://github.com/madesroches/fontaine/issues/77\n",
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A world whose `PATH` holds only `bin`, so `gh` is found there or not at all.
fn world_with_path(turns: Vec<Vec<rig_core::test_utils::MockStreamEvent>>, bin: &Path) -> World {
    let mut w = World::new(turns);
    w.env.push(("PATH".to_string(), bin.display().to_string()));
    w
}

#[tokio::test(flavor = "multi_thread")]
async fn bug_preview_then_esc_writes_and_records_nothing() {
    let bin = tempfile::tempdir().unwrap();
    let w = world_with_path(vec![], bin.path());
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/bug it crashes when I press x");
        ui.wait_for_live("This is everything that will be sent")
            .await;
        assert!(ui.live().contains("title: it crashes when I press x"));
        ui.press(KeyCode::Esc);
        ui.wait_for("nothing was written or sent").await;
    })
    .await;
    assert!(bundles(&w.data).is_empty());
    assert!(bug_records(&w).is_empty());
    assert!(!w.ledger_text().contains("BugReport"));
}

#[tokio::test(flavor = "multi_thread")]
async fn bug_without_gh_falls_back_to_a_url_and_keeps_the_transcript_out_of_it() {
    // No gh on PATH: the URL fallback writes the bundle and the transcript stays out of the URL.
    let bin = tempfile::tempdir().unwrap();
    let w = world_with_path(vec![text_turn("the answer")], bin.path());
    w.run(|ui| async move {
        ui.send("a distinctive question");
        ui.wait_for("the answer").await;
        ui.idle().await;
        ui.send("/bug it crashes");
        ui.wait_for_live("This is everything that will be sent")
            .await;
        ui.press(KeyCode::Char('f'));
        ui.wait_for_live("level: full").await;
        ui.press(KeyCode::Enter);
        ui.wait_for("open this URL to file the bug report").await;
    })
    .await;
    let saved = bundles(&w.data);
    assert_eq!(saved.len(), 1);
    assert!(saved[0].contains("a distinctive question"), "{}", saved[0]);
    let records = bug_records(&w);
    assert_eq!(records.len(), 1, "{records:?}");
    let ledger = w.ledger_text();
    let filed = ledger
        .lines()
        .find(|l| l.contains("bug_report"))
        .expect("the ledger records the report");
    assert!(filed.contains("\"url\""), "{filed}");
    assert!(!filed.contains("distinctive"), "{filed}");
    assert!(!records[0].to_string().contains("distinctive"));
}

#[tokio::test(flavor = "multi_thread")]
async fn bug_with_a_logged_in_gh_files_the_issue() {
    let bin = tempfile::tempdir().unwrap();
    fake_gh(bin.path());
    let w = world_with_path(vec![], bin.path());
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("/bug gh path");
        ui.wait_for_live("via gh issue create").await;
        ui.press(KeyCode::Enter);
        ui.wait_for("filed the bug report: https://github.com/madesroches/fontaine/issues/77")
            .await;
    })
    .await;
    assert_eq!(bundles(&w.data).len(), 1);
    assert!(w.ledger_text().contains("issues/77"));
    assert!(bug_records(&w)[0].to_string().contains("filed by gh"));
}
