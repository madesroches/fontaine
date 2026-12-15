mod common;

use common::{Sandbox, write};

#[tokio::test]
async fn an_interactive_start_with_no_terminal_is_a_usage_error() {
    let s = Sandbox::new();
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(out.stdout.is_empty());
    assert!(out.stderr.contains("needs a terminal"), "{}", out.stderr);
}

#[tokio::test]
async fn a_valid_settings_overlay_is_accepted() {
    let s = Sandbox::new();
    let file = s.work.join("extra.toml");
    write(&file, "[permissions]\ndefault_mode = \"manual\"\n");
    let out = s.run(&["--settings", file.to_str().unwrap()]).await;
    // Past config loading, the start ends at the missing terminal.
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(out.stderr.contains("needs a terminal"), "{}", out.stderr);
}

#[tokio::test]
async fn auto_is_accepted_by_the_interactive_start_as_it_is_by_print() {
    let s = Sandbox::new();
    let interactive = s.run(&["--permission-mode", "auto"]).await;
    let headless = s.run(&["-p", "--permission-mode", "auto", "hello"]).await;
    // Neither stops at the mode: the interactive start reaches the missing terminal, the
    // headless one the missing model.
    assert_eq!(interactive.code, Some(2), "{}", interactive.stderr);
    assert!(
        interactive.stderr.contains("needs a terminal"),
        "{}",
        interactive.stderr
    );
    assert_eq!(headless.code, Some(2), "{}", headless.stderr);
    assert!(
        headless.stderr.contains("no main model"),
        "{}",
        headless.stderr
    );
    for out in [&interactive, &headless] {
        assert!(!out.stderr.contains("not available"), "{}", out.stderr);
    }
}

#[tokio::test]
async fn an_unknown_key_in_the_user_file_exits_two() {
    let s = Sandbox::new();
    write(&s.config.join("config.toml"), "[permisions]\n");
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("config.toml"), "{}", out.stderr);
}

#[tokio::test]
async fn a_scope_violation_in_project_settings_exits_two() {
    let s = Sandbox::new();
    write(
        &s.work.join(".fontaine/settings.toml"),
        "[permissions]\nallow = [\"shell\"]\n",
    );
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("permissions.allow"), "{}", out.stderr);
}

#[tokio::test]
async fn keybindings_and_editor_mode_in_the_user_file_load() {
    let s = Sandbox::new();
    write(
        &s.config.join("config.toml"),
        "[keybindings]\n\"ctrl+t\" = \"todos\"\n[tui]\neditor_mode = \"vim\"\n",
    );
    // Past config loading, the start ends at the missing terminal.
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(out.stderr.contains("needs a terminal"), "{}", out.stderr);
}

#[tokio::test]
async fn an_invalid_keybinding_in_the_user_file_exits_two() {
    let s = Sandbox::new();
    write(
        &s.config.join("config.toml"),
        "[keybindings]\n\"ctrl+c\" = \"quit\"\n",
    );
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("keybindings.ctrl+c"), "{}", out.stderr);
}

#[tokio::test]
async fn a_keybindings_table_in_project_settings_exits_two() {
    let s = Sandbox::new();
    write(
        &s.work.join(".fontaine/settings.toml"),
        "[keybindings]\n\"ctrl+t\" = \"todos\"\n",
    );
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("keybindings"), "{}", out.stderr);
}

#[tokio::test]
async fn a_missing_settings_file_exits_two_naming_the_path() {
    let s = Sandbox::new();
    let out = s.run(&["--settings", "nope.toml"]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("nope.toml"));
}

#[tokio::test]
async fn default_mode_auto_in_the_user_file_loads() {
    let s = Sandbox::new();
    write(
        &s.config.join("config.toml"),
        "[permissions]\ndefault_mode = \"auto\"\n",
    );
    // Past config loading, the start ends at the missing terminal.
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(out.stderr.contains("needs a terminal"), "{}", out.stderr);
}

#[tokio::test]
async fn default_mode_auto_in_project_settings_exits_two() {
    let s = Sandbox::new();
    write(
        &s.work.join(".fontaine/settings.toml"),
        "[permissions]\ndefault_mode = \"auto\"\n",
    );
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2));
    assert!(
        out.stderr.contains("permissions.default_mode"),
        "{}",
        out.stderr
    );
}

#[tokio::test]
async fn telemetry_enabled_without_an_endpoint_exits_two() {
    let s = Sandbox::new();
    write(
        &s.config.join("config.toml"),
        "[telemetry]\nenabled = true\n",
    );
    let out = s.run(&[]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("endpoint"));
}

#[tokio::test]
async fn a_usage_error_exits_two() {
    let s = Sandbox::new();
    assert_eq!(s.run(&["--no-such-flag"]).await.code, Some(2));
}

#[tokio::test]
async fn help_and_version_exit_zero() {
    let s = Sandbox::new();
    for flag in ["--help", "--version"] {
        let out = s.run(&[flag]).await;
        assert_eq!(out.code, Some(0), "{flag}");
        assert!(!out.stdout.is_empty());
    }
}

#[tokio::test]
async fn print_accepts_the_screen_reader_flag_and_prints_no_confirmation() {
    let s = Sandbox::new();
    let out = s.run(&["-p", "--ax-screen-reader", "hello"]).await;
    // The run gets past argument parsing to the missing model, as without the flag.
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(out.stderr.contains("no main model"), "{}", out.stderr);
    assert!(!out.stdout.contains("Screen Reader Mode"), "{}", out.stdout);
}
