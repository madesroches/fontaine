mod common;

use common::Sandbox;

/// The exit code of an interactive start with no terminal, which these runs end in: config
/// and the debug sink are set up first.
const NO_TERMINAL: i32 = 2;

#[tokio::test]
async fn debug_file_records_the_config_loaded_event() {
    let s = Sandbox::new();
    let file = s.work.join("debug.log");
    let out = s.run(&["--debug-file", file.to_str().unwrap()]).await;
    assert_eq!(out.code, Some(NO_TERMINAL));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("DEBUG"), "{text}");
    assert!(text.contains("config loaded"), "{text}");
    assert!(text.contains("scope_stack"), "{text}");
    assert!(text.contains("managed"), "{text}");
}

#[tokio::test]
async fn the_debug_file_is_owner_only() {
    let s = Sandbox::new();
    let file = s.work.join("debug.log");
    // A pre-existing world-readable file is tightened before it is written.
    std::fs::write(&file, "old\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let out = s.run(&["--debug-file", file.to_str().unwrap()]).await;
    assert_eq!(out.code, Some(NO_TERMINAL));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("old\n"), "appends rather than truncates");
}

#[tokio::test]
async fn fontaine_log_warn_drops_the_debug_events() {
    let mut s = Sandbox::new();
    s.set_env("FONTAINE_LOG", "warn");
    let file = s.work.join("debug.log");
    let out = s.run(&["--debug-file", file.to_str().unwrap()]).await;
    assert_eq!(out.code, Some(NO_TERMINAL));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("config loaded"), "{text}");
}

#[tokio::test]
async fn fontaine_log_alone_writes_no_file_and_nothing_to_stderr() {
    let mut s = Sandbox::new();
    s.set_env("FONTAINE_LOG", "debug");
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(NO_TERMINAL));
    // Only the start-up refusal: no debug output leaks to the terminal.
    assert_eq!(out.stderr.lines().count(), 1, "{}", out.stderr);
    assert!(out.stdout.is_empty());
    let entries: Vec<_> = std::fs::read_dir(&s.work).unwrap().collect();
    assert!(entries.is_empty(), "{entries:?}");
}

#[tokio::test]
async fn an_unparseable_fontaine_log_directive_exits_two_naming_the_variable() {
    let mut s = Sandbox::new();
    s.set_env("FONTAINE_LOG", "[[bad");
    let file = s.work.join("debug.log");
    let out = s.run(&["--debug-file", file.to_str().unwrap()]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("FONTAINE_LOG"));
}

#[tokio::test]
async fn an_unopenable_debug_file_exits_two_naming_the_flag() {
    let s = Sandbox::new();
    let file = s.work.join("missing-dir/debug.log");
    let out = s.run(&["--debug-file", file.to_str().unwrap()]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("--debug-file"));
}

#[tokio::test]
async fn a_config_error_still_exits_two_with_a_debug_file() {
    let s = Sandbox::new();
    std::fs::write(s.config.join("config.toml"), "bogus = 1\n").unwrap();
    let file = s.work.join("debug.log");
    let out = s.run(&["--debug-file", file.to_str().unwrap()]).await;
    assert_eq!(out.code, Some(2));
}
