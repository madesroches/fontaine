mod common;

use std::path::{Path, PathBuf};

use common::{Output, Sandbox};
use fontaine_testkit::example_bin;
use serde_json::Value;

/// A sandbox whose one account has a static model list, so nothing is contacted.
fn sandbox() -> Sandbox {
    Sandbox::compatible("http://127.0.0.1:9")
}

fn report(out: &Output) -> Value {
    serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", out.stdout))
}

fn findings<'a>(report: &'a Value, title: &str) -> &'a Vec<Value> {
    report["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["title"] == title)
        .unwrap_or_else(|| panic!("no section {title}"))["findings"]
        .as_array()
        .unwrap()
}

fn finding<'a>(report: &'a Value, title: &str, subject: &str) -> &'a Value {
    findings(report, title)
        .iter()
        .find(|f| f["subject"] == subject)
        .unwrap_or_else(|| panic!("no finding {subject} in {title}"))
}

#[tokio::test]
async fn a_clean_setup_exits_0_with_valid_json_and_a_ready_guardian() {
    let s = sandbox();
    let out = s.run(&["doctor", "--format=json"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    let report = report(&out);
    assert_eq!(report["failed"], false);
    assert_eq!(finding(&report, "Trust", "workspace")["level"], "warn");
    let titles: Vec<&str> = report["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Install",
            "Config layers",
            "Effective settings",
            "Trust",
            "Guardian and models",
            "MCP servers",
            "Instructions, hooks, skills",
            "Memory"
        ]
    );
    let guardian = finding(&report, "Guardian and models", "guardian model");
    assert_eq!(guardian["level"], "ok");
    assert!(guardian["detail"].as_str().unwrap().contains("ready"));
    let model = finding(&report, "Effective settings", "model.model");
    assert!(
        model["detail"]
            .as_str()
            .unwrap()
            .contains("mock/scripted (user)")
    );
}

#[tokio::test]
async fn a_project_key_the_scope_refuses_exits_1_and_is_named() {
    let s = sandbox();
    s.add_file(
        ".fontaine/settings.toml",
        "[permissions]\ndefault_mode = \"auto\"\n",
    );
    let out = s.run(&["doctor"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stdout.contains("[fail] project:") && out.stdout.contains("permissions.default_mode"),
        "{}",
        out.stdout
    );
    // The other layers and the sections that do not need the configuration still report.
    assert!(out.stdout.contains("[ok] user:"), "{}", out.stdout);
    assert!(
        out.stdout.contains("skipped: config did not load"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("Memory"), "{}", out.stdout);
}

#[tokio::test]
async fn all_lists_the_settings_nothing_set() {
    let s = sandbox();
    let few = report(&s.run(&["doctor", "--format=json"]).await);
    let all = report(&s.run(&["doctor", "--all", "--format=json"]).await);
    assert!(
        findings(&all, "Effective settings").len() > findings(&few, "Effective settings").len()
    );
}

#[tokio::test]
async fn a_user_mcp_server_is_started_and_its_tools_counted() {
    let s = sandbox();
    let mut config = std::fs::read_to_string(s.config.join("config.toml")).unwrap();
    config.push_str(&format!(
        "\n[mcp.servers.repo]\ncommand = '{}'\n",
        example_bin("fontaine", "repo_mcp_server")
            .to_string_lossy()
            .into_owned()
    ));
    s.user_config(&config);
    let out = s.run(&["doctor", "--format=json"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    let parsed = report(&out);
    let row = finding(&parsed, "MCP servers", "repo");
    assert_eq!(row["level"], "ok");
    assert!(
        row["detail"]
            .as_str()
            .unwrap()
            .contains("connected (4 tools)"),
        "{row}"
    );

    let out = s.run(&["doctor", "--connect=no", "--format=json"]).await;
    let parsed = report(&out);
    let row = finding(&parsed, "MCP servers", "repo");
    assert!(
        row["detail"]
            .as_str()
            .unwrap()
            .contains("not started: probe skipped")
    );
}

#[tokio::test]
async fn a_repository_server_is_not_started_in_an_untrusted_workspace() {
    let s = sandbox();
    s.add_file(
        ".fontaine/settings.toml",
        &format!(
            "[mcp.servers.repo]\ncommand = '{}'\n",
            example_bin("fontaine", "repo_mcp_server")
                .to_string_lossy()
                .into_owned()
        ),
    );
    let out = s.run(&["doctor", "--format=json"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    let parsed = report(&out);
    let row = finding(&parsed, "MCP servers", "repo");
    assert!(
        row["detail"]
            .as_str()
            .unwrap()
            .contains("not started: the workspace is not trusted"),
        "{row}"
    );
}

#[tokio::test]
async fn a_memory_index_pointing_at_a_missing_file_fails() {
    let s = sandbox();
    let dir = fontaine_sdk::core::memory::dir(&s.data, &s.work);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("MEMORY.md"), "- [gone](gone.md)\n").unwrap();
    std::fs::write(dir.join("loose.md"), "x").unwrap();
    let out = s.run(&["doctor"]).await;
    assert_eq!(out.code, Some(1), "{}", out.stdout);
    assert!(
        out.stdout.contains("line 1 refers to gone.md"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("[warn] loose.md"), "{}", out.stdout);
}

#[tokio::test]
async fn a_hand_written_dangling_memory_entry_fails_the_check() {
    let s = sandbox();
    let dir = memory_store(&s);
    std::fs::write(dir.join("MEMORY.md"), "- `gone.md` — a topic\n").unwrap();
    let out = s.run(&["doctor"]).await;
    assert_eq!(out.code, Some(1), "{}", out.stdout);
    assert!(
        out.stdout
            .contains("line 1 refers to gone.md, which does not exist"),
        "{}",
        out.stdout
    );
    assert!(
        !out.stdout.contains("the index and the topic files agree"),
        "{}",
        out.stdout
    );
}

#[tokio::test]
async fn doctor_fix_refuses_a_hand_written_dangling_entry_when_stdin_is_not_a_terminal() {
    let s = sandbox();
    let dir = memory_store(&s);
    std::fs::write(dir.join("MEMORY.md"), "- `gone.md` — a topic\n").unwrap();
    let before = store_files(&dir);
    let out = s.run(&["doctor", "--fix"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains("without a terminal to confirm on"),
        "{}",
        out.stderr
    );
    assert!(
        out.stdout
            .contains("line 1 refers to gone.md, which does not exist"),
        "{}",
        out.stdout
    );
    assert_eq!(store_files(&dir), before);
    assert!(!s.data.join("audit").exists());
}

#[tokio::test]
async fn doctor_reports_the_version_that_version_prints() {
    let s = sandbox();
    let version = s.run(&["--version"]).await;
    let out = s.run(&["doctor", "--connect=no", "--format=json"]).await;
    let parsed = report(&out);
    let row = finding(&parsed, "Install", "version");
    assert_eq!(
        version.stdout.trim(),
        format!("fontaine {}", row["detail"].as_str().unwrap())
    );
}

/// The project's auto-memory store, created.
fn memory_store(s: &Sandbox) -> PathBuf {
    let dir = fontaine_sdk::core::memory::dir(&s.data, &s.work);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Every file of the store with its bytes, so a test can assert the store was left alone.
fn store_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

#[tokio::test]
async fn doctor_fix_refuses_a_store_with_findings_when_stdin_is_not_a_terminal() {
    let s = sandbox();
    let dir = memory_store(&s);
    std::fs::write(
        dir.join("MEMORY.md"),
        "- [a](a.md)\n- [again](a.md)\n- [gone](gone.md)\n",
    )
    .unwrap();
    std::fs::write(dir.join("a.md"), "the note\n").unwrap();
    std::fs::write(dir.join("notes.md"), "Build and test commands\n").unwrap();
    let before = store_files(&dir);
    let out = s.run(&["doctor", "--fix"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains("without a terminal to confirm on"),
        "{}",
        out.stderr
    );
    assert_eq!(store_files(&dir), before);
    assert!(!s.data.join("audit").exists());
    // The report still renders, with the findings the repair would have cured.
    assert!(out.stdout.contains("Memory"), "{}", out.stdout);
    assert!(
        out.stdout.contains("line 3 refers to gone.md"),
        "{}",
        out.stdout
    );
}

#[tokio::test]
async fn doctor_fix_refuses_an_append_when_the_check_itself_has_no_failure() {
    let s = sandbox();
    let dir = memory_store(&s);
    std::fs::write(dir.join("notes.md"), "Build and test commands\n").unwrap();
    let before = store_files(&dir);
    let out = s.run(&["doctor", "--fix"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains("without a terminal to confirm on"),
        "{}",
        out.stderr
    );
    assert_eq!(store_files(&dir), before);
    assert!(!s.data.join("audit").exists());
}

#[tokio::test]
async fn doctor_fix_refuses_a_duplicate_removal_when_the_check_itself_has_no_failure() {
    let s = sandbox();
    let dir = memory_store(&s);
    std::fs::write(dir.join("MEMORY.md"), "- [a](a.md)\n- [again](a.md)\n").unwrap();
    std::fs::write(dir.join("a.md"), "the note\n").unwrap();
    let before = store_files(&dir);
    let out = s.run(&["doctor", "--fix"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains("without a terminal to confirm on"),
        "{}",
        out.stderr
    );
    assert_eq!(store_files(&dir), before);
    assert!(!s.data.join("audit").exists());
}

#[tokio::test]
async fn doctor_fix_on_a_clean_store_exits_0_and_changes_nothing() {
    let s = sandbox();
    let dir = memory_store(&s);
    std::fs::write(dir.join("MEMORY.md"), "- [a](a.md)\n").unwrap();
    std::fs::write(dir.join("a.md"), "the note\n").unwrap();
    let before = store_files(&dir);
    let out = s.run(&["doctor", "--fix"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert!(!out.stderr.contains("doctor --fix"), "{}", out.stderr);
    assert_eq!(store_files(&dir), before);
    assert!(!s.data.join("audit").exists());
}

#[tokio::test]
async fn doctor_fix_reports_the_store_and_no_fixed_row_when_nothing_was_applied() {
    let s = sandbox();
    let dir = memory_store(&s);
    std::fs::write(dir.join("MEMORY.md"), "- [gone](gone.md)\n").unwrap();
    let out = s.run(&["doctor", "--fix", "--format=json"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    let parsed = report(&out);
    let memory = findings(&parsed, "Memory");
    assert!(
        memory.iter().any(|f| f["detail"]
            .as_str()
            .unwrap()
            .contains("line 1 refers to gone.md")),
        "{memory:?}"
    );
    assert!(memory.iter().all(|f| f["subject"] != "fixed"), "{memory:?}");
    assert!(!s.data.join("audit").exists());
}

#[tokio::test]
async fn doctor_fix_refuses_an_index_it_cannot_read_in_full() {
    let s = sandbox();
    let dir = memory_store(&s);
    // One byte over the repair's read limit.
    let size = 4 * 1024 * 1024 + 1;
    std::fs::write(dir.join("MEMORY.md"), vec![b'x'; size]).unwrap();
    let out = s.run(&["doctor", "--fix"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stderr
            .contains("larger than the memory tool can rewrite"),
        "{}",
        out.stderr
    );
    assert_eq!(
        std::fs::metadata(dir.join("MEMORY.md")).unwrap().len(),
        size as u64
    );
    assert!(!s.data.join("audit").exists());
}

#[tokio::test]
async fn doctor_fix_prints_the_skip_reason_of_an_orphan_it_will_not_link() {
    let s = sandbox();
    let dir = memory_store(&s);
    std::fs::write(dir.join("my notes.md"), "a note\n").unwrap();
    let before = store_files(&dir);
    let out = s.run(&["doctor", "--fix"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stderr
            .contains("skipped my notes.md: its name is not a topic slug"),
        "{}",
        out.stderr
    );
    assert_eq!(store_files(&dir), before);
    assert!(!s.data.join("audit").exists());
}
