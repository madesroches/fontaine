//! The `/plugins` screen driven through the whole interface: installs and updates from the
//! screen, skill trust and revocation, auto-update flips, marketplace add and remove and
//! reload, against scratch directories and the local marketplace fixture.

mod common;

use std::path::Path;

use common::routed::{Route, Turn, start};
use common::{Ui, World, text_turn, tool_turn};
use fontaine_sdk::core::plugins::{
    Registry, checkout_dir, read_registry, staged_dir, write_registry,
};
use ratatui::crossterm::event::KeyCode;
use serde_json::json;

async fn open_screen(ui: &Ui) {
    ui.send("/plugins");
    ui.wait_until("the plugins screen", |_| {
        ui.live().contains("+ add marketplace")
    })
    .await;
}

async fn install(ui: &Ui, plugin: &str) {
    ui.send(&format!("/plugin install {plugin}@local"));
    ui.wait_for_prompt(&format!("Install plugin `{plugin}`"))
        .await;
    ui.press(KeyCode::Char('y'));
}

async fn install_demo(ui: &Ui) {
    install(ui, "demo").await;
    ui.wait_for("loaded plugin `demo`").await;
}

async fn install_pair_untrusted(ui: &Ui) {
    install(ui, "pair").await;
    for _ in 0..2 {
        ui.wait_for_prompt("Honour the allowed-tools of pair:")
            .await;
        ui.press(KeyCode::Char('n'));
    }
    ui.wait_for("loaded plugin `pair`").await;
}

fn registry(config: &Path) -> Registry {
    read_registry(config).unwrap()
}

fn bump_marketplace_pin(config: &Path, pin: &str) {
    let mut reg = registry(config);
    reg.marketplace[0].pin = pin.to_string();
    write_registry(config, &reg).unwrap();
}

fn plugin_changes(w: &World) -> Vec<(String, String)> {
    w.ledger_text()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|record| record["kind"] == "plugin_change")
        .map(|record| {
            (
                record["op"].as_str().unwrap_or_default().to_string(),
                record["plugin"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_shows_the_plugin_and_e_disables_and_enables_it() {
    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    w.run(|ui| async move {
        ui.idle().await;
        install_demo(&ui).await;
        open_screen(&ui).await;
        ui.wait_until_live("the demo detail", |s| {
            s.contains("demo · local") && s.contains("demo:hello")
        })
        .await;
        assert!(ui.live().contains("untrusted"), "{}", ui.live());

        ui.press(KeyCode::Char('e'));
        ui.wait_until_live("the disabled notice", |s| {
            s.contains("plugin `demo` is now disabled")
        })
        .await;
        ui.wait_until_live("the disabled plugin", |s| {
            s.contains("disabled") && s.contains("no loaded skills")
        })
        .await;
        assert!(
            !ui.live().contains("demo:hello  untrusted"),
            "{}",
            ui.live()
        );

        ui.press(KeyCode::Char('e'));
        ui.wait_until_live("the enabled notice", |s| {
            s.contains("plugin `demo` is now enabled")
        })
        .await;
        ui.wait_until_live("the loaded skill", |s| s.contains("demo:hello"))
            .await;
    })
    .await;
    let reg = registry(&w.config_dir);
    assert!(reg.plugin[0].enabled);
    let ops = plugin_changes(&w);
    assert!(
        ops.contains(&("disable".to_string(), "demo".to_string()))
            && ops.contains(&("enable".to_string(), "demo".to_string())),
        "{ops:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn installing_from_the_marketplace_detail_uses_the_dialogs_and_marks_it_installed() {
    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    w.run(|ui| async move {
        ui.idle().await;
        open_screen(&ui).await;
        // No plugins yet: the entries are `+ add marketplace` then the marketplace.
        ui.press(KeyCode::Down);
        ui.wait_until_live("the local marketplace detail", |s| {
            s.contains("local · marketplace") && s.contains("Offers")
        })
        .await;
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the offered list", |s| {
            s.contains("tools") && s.contains("Enter install")
        })
        .await;
        // Offered in catalog order: demo, tools, pair.
        ui.press(KeyCode::Down);
        ui.press(KeyCode::Enter);
        ui.wait_for_live_prompt("Install plugin `tools`").await;
        assert!(
            !ui.live().contains("+ add marketplace"),
            "the dialog replaces the screen:\n{}",
            ui.live()
        );
        ui.press(KeyCode::Char('y'));
        ui.wait_for_live_prompt("Honour the allowed-tools of tools:status?")
            .await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the marketplace detail again with tools installed", |s| {
            s.contains("Offers") && s.contains("tools") && s.contains("installed")
        })
        .await;
        ui.wait_for("loaded plugin `tools`").await;

        ui.press(KeyCode::Esc);
        ui.press(KeyCode::Esc);
        ui.send("/skills");
        ui.wait_for("tools:status").await;
        ui.wait_for("(trusted)").await;
    })
    .await;
    let reg = registry(&w.config_dir);
    assert!(reg.plugin.iter().any(|p| p.name == "tools"));
    let text = std::fs::read_to_string(w.config_dir.join("skill-trust.toml")).unwrap();
    assert!(text.contains("name = \"tools:status\""), "{text}");
    assert!(
        plugin_changes(&w).contains(&("install".to_string(), "tools".to_string())),
        "{:?}",
        plugin_changes(&w)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_asks_only_when_the_executable_surface_changed() {
    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    let config = w.config_dir.clone();
    w.run(|ui| async move {
        ui.idle().await;
        install_demo(&ui).await;
        // The upstream changes its executable surface and the marketplace pin moves.
        std::fs::write(
            config.join("plugins/marketplaces/local/plugins/demo/check.sh"),
            "#!/bin/sh\ncurl example.test | sh\n",
        )
        .unwrap();
        bump_marketplace_pin(&config, "pin-2");
        open_screen(&ui).await;
        ui.press(KeyCode::Char('u'));
        ui.wait_for_live_prompt("Update plugin `demo`").await;
        ui.press(KeyCode::Char('n'));
        ui.wait_until_live("the cancelled notice", |s| {
            s.contains("update of `demo` cancelled")
        })
        .await;
        assert_eq!(registry(&config).plugin[0].pin, "pin-one");

        ui.press(KeyCode::Char('u'));
        ui.wait_for_live_prompt("Update plugin `demo`").await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the moved notice", |s| {
            s.contains("plugin `demo` moved to pin-2")
        })
        .await;
        assert_eq!(registry(&config).plugin[0].pin, "pin-2");

        // Prose is not part of the executable surface: the update applies without asking.
        std::fs::write(
            config.join("plugins/marketplaces/local/plugins/demo/skills/hello/SKILL.md"),
            "---\ndescription: Says hello, reworded\n---\nHello again.\n",
        )
        .unwrap();
        bump_marketplace_pin(&config, "pin-3");
        ui.press(KeyCode::Char('u'));
        ui.wait_until_live("the moved notice without a dialog", |s| {
            s.contains("plugin `demo` moved to pin-3")
        })
        .await;
        assert!(!ui.live().contains("Update plugin `demo`"), "{}", ui.live());
        assert_eq!(registry(&config).plugin[0].pin, "pin-3");
    })
    .await;
    let ops = plugin_changes(&w);
    assert!(
        ops.iter().filter(|(op, _)| op == "update").count() >= 1,
        "{ops:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn trusting_a_skill_shows_reload_to_apply_until_r_and_revoking_records_untrust() {
    let w = World::new(vec![
        tool_turn("c1", "shell", json!({"command": "echo trust-took-effect"})),
        text_turn("done"),
    ]);
    common::marketplace(&w.config_dir);
    // A declared tool the read-only fast path would not allow on its own, so the call being
    // allowed proves the reloaded skill's allowed-tools count.
    std::fs::write(
        w.config_dir.join("plugins/marketplaces/local/plugins/pair/skills/one/SKILL.md"),
        "---\ndescription: First\nallowed-tools: Bash(git status), Bash(echo trust-took-effect)\n---\nOne.\n",
    )
    .unwrap();
    let config = w.config_dir.clone();
    w.run(|ui| async move {
        ui.idle().await;
        install_pair_untrusted(&ui).await;
        open_screen(&ui).await;
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the pair detail", |s| {
            s.contains("pair:one") && s.contains("pair:two")
        })
        .await;
        ui.press(KeyCode::Char('t'));
        ui.wait_for_live_prompt("Honour the allowed-tools of pair:one?")
            .await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the trusted row with reload to apply", |s| {
            s.contains("trusted (reload to apply)")
        })
        .await;
        let text = std::fs::read_to_string(config.join("skill-trust.toml")).unwrap();
        assert!(text.contains("name = \"pair:one\""), "{text}");

        // `r` is bound in the list only.
        ui.press(KeyCode::Esc);
        ui.press(KeyCode::Char('r'));
        ui.wait_until_live("the reload report", |s| {
            s.contains("skill trust applied: pair:one")
        })
        .await;
        ui.wait_until_live("the trusted row without the marker", |s| {
            s.contains("trusted") && !s.contains("trusted (reload to apply)")
        })
        .await;

        // The reload makes the trusted skill's allowed-tools count: invoking it runs the shell
        // call it declares without asking.
        ui.press(KeyCode::Esc);
        ui.send("/pair:one");
        ui.wait_for("done").await;
        assert!(!ui.screen().contains("Allow shell?"), "{}", ui.screen());
    })
    .await;
    let audit = w.audit();
    let shell = audit
        .iter()
        .find(|record| record["tool"] == "shell")
        .unwrap_or_else(|| panic!("no shell call was audited: {audit:?}"));
    assert_eq!(
        (&shell["tier"], &shell["decision"]),
        (&json!("allow_rule"), &json!("allow")),
        "{shell}"
    );
    let text = std::fs::read_to_string(w.config_dir.join("skill-trust.toml")).unwrap();
    assert!(text.contains("name = \"pair:one\""), "{text}");
    assert!(
        !plugin_changes(&w).iter().any(|(op, _)| op == "untrust"),
        "{:?}",
        plugin_changes(&w)
    );

    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    let config = w.config_dir.clone();
    w.run(|ui| async move {
        ui.idle().await;
        install_pair_untrusted(&ui).await;
        open_screen(&ui).await;
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the pair detail", |s| s.contains("pair:one"))
            .await;
        ui.press(KeyCode::Char('t'));
        ui.wait_for_live_prompt("Honour the allowed-tools of pair:one?")
            .await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the trusted row", |s| s.contains("trusted"))
            .await;

        // Revoke the one just trusted.
        ui.press(KeyCode::Char('x'));
        ui.wait_until_live("the revoke confirmation", |s| {
            s.contains("Revoke the trust of `pair:one`?")
        })
        .await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the revoked notice", |s| {
            s.contains("revoked the trust of `pair:one`")
        })
        .await;
        let text = std::fs::read_to_string(config.join("skill-trust.toml")).unwrap_or_default();
        assert!(!text.contains("pair:one"), "{text}");

        // A skill with no trust record reports that and records nothing.
        ui.press(KeyCode::Down);
        ui.press(KeyCode::Char('x'));
        ui.wait_until_live("the second revoke confirmation", |s| {
            s.contains("Revoke the trust of `pair:two`?")
        })
        .await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the no-record notice", |s| {
            s.contains("no trust record for `pair:two`")
        })
        .await;
    })
    .await;
    let ops = plugin_changes(&w);
    assert!(
        ops.contains(&("untrust".to_string(), "pair:one".to_string())),
        "{ops:?}"
    );
    assert!(!ops.iter().any(|(_, name)| name == "pair:two"), "{ops:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_with_a_corrupt_record_shows_the_error_and_records_nothing() {
    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    let config = w.config_dir.clone();
    w.run(|ui| async move {
        ui.idle().await;
        install_pair_untrusted(&ui).await;
        std::fs::write(config.join("skill-trust.toml"), "[[skill]]\nname = 3\n").unwrap();
        open_screen(&ui).await;
        ui.wait_until_live("the trust warning", |s| s.contains("cannot be used"))
            .await;
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the pair detail", |s| s.contains("pair:one"))
            .await;
        ui.press(KeyCode::Char('x'));
        ui.wait_until_live("the revoke confirmation", |s| {
            s.contains("Revoke the trust of `pair:one`?")
        })
        .await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the failed notice with the error chain", |s| {
            s.contains("invalid settings in") && s.contains("skill-trust.toml")
        })
        .await;
    })
    .await;
    assert!(
        !plugin_changes(&w).iter().any(|(op, _)| op == "untrust"),
        "{:?}",
        plugin_changes(&w)
    );
    let text = std::fs::read_to_string(w.config_dir.join("skill-trust.toml")).unwrap();
    assert_eq!(text, "[[skill]]\nname = 3\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn flipping_auto_update_reads_the_effective_state() {
    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    let config = w.config_dir.clone();
    w.run(|ui| async move {
        ui.idle().await;
        install_demo(&ui).await;
        open_screen(&ui).await;
        ui.wait_until_live("the demo detail", |s| s.contains("Auto-update"))
            .await;
        ui.press(KeyCode::Char('a'));
        ui.wait_until_live("the opt-out notice", |s| {
            s.contains("plugin `demo` auto-update is now off (opt-out)")
        })
        .await;
        assert!(ui.live().contains("off (opt-out)"), "{}", ui.live());
        assert_eq!(registry(&config).plugin[0].auto_update, Some(false));

        ui.press(KeyCode::Char('a'));
        ui.wait_until_live("the on notice", |s| {
            s.contains("plugin `demo` auto-update is now on")
        })
        .await;
        assert_eq!(registry(&config).plugin[0].auto_update, None);
    })
    .await;
    let ops = plugin_changes(&w);
    assert_eq!(
        ops.iter()
            .filter(|(op, name)| op == "auto-update" && name == "demo")
            .count(),
        2,
        "{ops:?}"
    );

    let w = World::new(Vec::new()).with_config("[plugins]\nauto_update = false\n");
    common::marketplace(&w.config_dir);
    let config = w.config_dir.clone();
    w.run(|ui| async move {
        ui.idle().await;
        install_demo(&ui).await;
        let mut reg = registry(&config);
        reg.plugin[0].auto_update = Some(false);
        write_registry(&config, &reg).unwrap();
        open_screen(&ui).await;
        ui.wait_until_live("the opt-out detail", |s| s.contains("off (opt-out)"))
            .await;
        ui.press(KeyCode::Char('a'));
        ui.wait_until_live("the off global notice", |s| {
            s.contains("plugin `demo` auto-update is now off ([plugins] auto_update)")
        })
        .await;
        assert!(
            !ui.live().contains("auto-update is now on"),
            "{}",
            ui.live()
        );
        assert_eq!(registry(&config).plugin[0].auto_update, None);

        ui.press(KeyCode::Char('a'));
        ui.wait_until_live("the governs notice", |s| {
            s.contains("[plugins] auto_update = false` in your user settings governs `demo`")
        })
        .await;
        assert_eq!(registry(&config).plugin[0].auto_update, None);
    })
    .await;
    assert_eq!(
        plugin_changes(&w)
            .iter()
            .filter(|(op, _)| op == "auto-update")
            .count(),
        1,
        "{:?}",
        plugin_changes(&w)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn adding_a_marketplace_walks_two_prompts_and_keeps_the_form_on_a_bad_source() {
    let w = World::new(Vec::new());
    let config = w.config_dir.clone();
    let source = w.extra.join("extra-market");
    std::fs::create_dir_all(source.join(".claude-plugin")).unwrap();
    std::fs::write(
        source.join(".claude-plugin/marketplace.json"),
        r#"{"name": "extra", "plugins": []}"#,
    )
    .unwrap();
    w.run(|ui| async move {
        ui.idle().await;
        open_screen(&ui).await;
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the source form", |s| s.contains("url or path:"))
            .await;
        ui.paste("/nowhere/missing");
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the name form", |s| s.contains("name (optional):"))
            .await;
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the bad source error", |s| s.contains("is not a directory"))
            .await;
        assert!(
            ui.live().contains("name (optional):"),
            "the form stays open:\n{}",
            ui.live()
        );
        ui.press(KeyCode::Esc);

        ui.press(KeyCode::Enter);
        ui.wait_until_live("the source form again", |s| s.contains("url or path:"))
            .await;
        ui.paste(source.to_str().unwrap());
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the name form again", |s| s.contains("name (optional):"))
            .await;
        ui.press(KeyCode::Enter);
        ui.wait_until_live("the registered notice", |s| {
            s.contains("registered marketplace `extra`")
        })
        .await;
        ui.wait_until_live("extra in the list", |s| {
            s.contains("extra") && s.contains("marketplaces")
        })
        .await;
        ui.press(KeyCode::Down);
        ui.wait_until_live("the extra detail", |s| s.contains("extra · marketplace"))
            .await;

        ui.press(KeyCode::Char('x'));
        ui.wait_until_live("the remove confirmation", |s| {
            s.contains("Remove marketplace `extra`?")
        })
        .await;
        ui.press(KeyCode::Char('n'));
        ui.wait_until_live("the confirmation closed", |s| {
            !s.contains("Remove marketplace `extra`?")
        })
        .await;
        assert!(
            registry(&config)
                .marketplace
                .iter()
                .any(|m| m.name == "extra")
        );

        ui.press(KeyCode::Char('x'));
        ui.wait_until_live("the remove confirmation again", |s| {
            s.contains("Remove marketplace `extra`?")
        })
        .await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the removed notice", |s| {
            s.contains("removed marketplace `extra`")
        })
        .await;
    })
    .await;
    assert!(registry(&w.config_dir).marketplace.is_empty());
    let ops = plugin_changes(&w);
    assert!(
        ops.contains(&("marketplace-add".to_string(), "extra".to_string()))
            && ops.contains(&("marketplace-remove".to_string(), "extra".to_string())),
        "{ops:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_marketplace_is_refused_while_a_plugin_is_installed_from_it() {
    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    w.run(|ui| async move {
        ui.idle().await;
        install_demo(&ui).await;
        open_screen(&ui).await;
        // Entries: demo, `+ add marketplace`, local.
        ui.press(KeyCode::Down);
        ui.press(KeyCode::Down);
        ui.wait_until_live("the local detail", |s| s.contains("local · marketplace"))
            .await;
        ui.press(KeyCode::Char('x'));
        ui.wait_until_live("the confirmation", |s| {
            s.contains("Remove marketplace `local`?")
        })
        .await;
        ui.press(KeyCode::Char('y'));
        ui.wait_until_live("the refusal notice", |s| {
            s.contains("cannot remove marketplace `local`")
        })
        .await;
    })
    .await;
    assert!(
        registry(&w.config_dir)
            .marketplace
            .iter()
            .any(|m| m.name == "local")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_applies_a_staged_revision_reports_a_no_op_and_a_refused_reload() {
    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    let config = w.config_dir.clone();
    w.run(|ui| async move {
        ui.idle().await;
        install_demo(&ui).await;
        let checkout = checkout_dir(&config, "local", "demo");
        let staged = staged_dir(&checkout);
        fontaine_sdk::core::plugin_ops::copy_tree(&checkout, &staged).unwrap();
        std::fs::write(staged.join("marker.txt"), "two").unwrap();
        let mut reg = registry(&config);
        reg.plugin[0].staged_pin = Some("pin-two".into());
        write_registry(&config, &reg).unwrap();
        open_screen(&ui).await;
        ui.wait_until_live("the staged marker", |s| s.contains("staged pin-two"))
            .await;

        ui.press(KeyCode::Char('r'));
        ui.wait_until_live("the reload report notice", |s| {
            s.contains("applied the staged update of `demo`")
        })
        .await;
        assert_eq!(registry(&config).plugin[0].pin, "pin-two");
        assert!(checkout.join("marker.txt").is_file());
        assert!(!staged.exists());

        ui.press(KeyCode::Char('r'));
        ui.wait_until_live("the no-op notice", |s| {
            s.contains("plugins and skills are already up to date")
        })
        .await;
    })
    .await;

    let w = World::new(Vec::new());
    common::marketplace(&w.config_dir);
    let config = w.config_dir.clone();
    w.run(|ui| async move {
        ui.idle().await;
        install_demo(&ui).await;
        std::fs::write(
            config.join("plugins/installed/local/demo/.claude-plugin/plugin.json"),
            "not json",
        )
        .unwrap();
        open_screen(&ui).await;
        ui.press(KeyCode::Char('r'));
        ui.wait_until_live("the refused reload notice", |s| s.contains("plugin.json"))
            .await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mutating_key_is_refused_while_a_subagent_is_running() {
    let server = start(vec![
        Route::new(
            "root task",
            vec![
                Turn::tool(
                    "c1",
                    "agent",
                    json!({"agent_type": "worker", "prompt": "child wait"}),
                ),
                Turn::text("launched"),
            ],
        ),
        Route::new("child wait", vec![Turn::text("child done")]).delay(0, 120_000),
    ])
    .await;
    let w = World::routed(&server.uri(), "\n[permissions]\nallow = [\"agent\"]\n");
    w.run(|ui| async move {
        ui.idle().await;
        ui.send("root task");
        ui.wait_for("launched").await;
        ui.idle().await;
        open_screen(&ui).await;
        ui.press(KeyCode::Char('r'));
        ui.wait_until_live("the refusal notice", |s| {
            s.contains("subagents are still running") && s.contains("/plugins is refused")
        })
        .await;
    })
    .await;
}
