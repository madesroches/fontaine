#![cfg(windows)]

#[path = "core_common/mod.rs"]
mod common;

use common::pipeline::{Options, Rig, allowed, denied_message, fake_guardian};
use fontaine_sdk::core::audit::Decision;
use fontaine_sdk::core::config::PermissionMode::{Auto, Manual};
use fontaine_sdk::core::tier::Tier;
use fontaine_testkit::guardian;
use serde_json::{Value, json};

fn shell(command: &str) -> Value {
    json!({ "command": command })
}

async fn first(rig: &Rig, tool: &str, args: Value) -> (Decision, Tier) {
    let before = rig.audit().len();
    rig.check(tool, args).await;
    let record = rig.audit()[before].clone();
    (record.decision, record.tier)
}

#[tokio::test]
async fn a_drive_root_and_the_user_profile_deletion_is_an_ordinary_shell_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().canonicalize().unwrap().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let mut options = Options::new(Manual);
    options.home = Some(profile.clone());
    let rig = Rig::with(options);
    for command in [
        r"rm -rf 'C:\'".to_string(),
        "rm -rf 'C:/'".to_string(),
        r"rmdir 'C:\Windows'".to_string(),
        format!("rm -rf '{}'", profile.display()),
    ] {
        assert_eq!(
            first(&rig, "shell", shell(&command)).await,
            (Decision::Prompt, Tier::Mode),
            "{command}"
        );
    }
    assert_eq!(
        first(&rig, "shell", shell("rm -rf build")).await,
        (Decision::Prompt, Tier::Mode)
    );
}

#[tokio::test]
async fn path_rules_ignore_case() {
    let rig =
        Rig::with(Options::new(Manual).settings("[permissions]\ndeny = [\"read(Secret/**)\"]\n"));
    std::fs::create_dir_all(rig.work().join("secret")).unwrap();
    std::fs::write(rig.work().join("secret").join("key.txt"), "k").unwrap();
    for path in ["secret/key.txt", "SECRET\\key.txt", "Secret/KEY.txt"] {
        assert_eq!(
            first(&rig, "read", json!({ "path": path })).await.1,
            Tier::DenyRule,
            "{path}"
        );
    }
}

#[tokio::test]
async fn path_rules_resolve_junctions() {
    let rig =
        Rig::with(Options::new(Manual).settings("[permissions]\ndeny = [\"read(secret/**)\"]\n"));
    std::fs::create_dir_all(rig.work().join("secret")).unwrap();
    std::fs::write(rig.work().join("secret").join("key.txt"), "k").unwrap();
    let link = rig.work().join("alias");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(rig.work().join("secret"))
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    assert_eq!(
        first(&rig, "read", json!({"path": "alias/key.txt"}))
            .await
            .1,
        Tier::DenyRule
    );
}

#[tokio::test]
async fn an_untranslatable_protected_external_write_is_an_argument_error_not_a_prompt() {
    // `/home/user/.bashrc` is untranslatable on Windows: normalization sets an argument
    // error, and the protected-path floor must not get ahead of the argument-error deny.
    let fake = fake_guardian(guardian::allow(0.95));
    for mode in [Manual, Auto] {
        let rig = Rig::with(Options::new(mode).guardian(fake.guardian.clone()));
        let d = rig
            .check(
                "write",
                json!({ "path": "/home/user/.bashrc", "content": "x" }),
            )
            .await;
        assert!(!allowed(&d), "{mode:?}");
        let message = denied_message(&d);
        assert!(message.contains("arguments could not be read"), "{message}");
        assert_eq!(rig.audit().last().unwrap().tier, Tier::Mode, "{mode:?}");
        assert_eq!(fake.calls(), 0, "{mode:?}: the guardian never sees it");
        assert_eq!(rig.approver.asked(), 0, "{mode:?}: neither does a human");
    }
}

#[tokio::test]
async fn protected_paths_match_across_separators_and_case() {
    let rig = Rig::new(Manual);
    for path in [
        ".git\\config",
        ".GIT/config",
        "sub\\.Git\\hooks\\pre-commit",
        ".FONTAINE\\settings.toml",
        ".BashRC",
    ] {
        assert_eq!(
            first(&rig, "write", json!({ "path": path, "content": "x" })).await,
            (Decision::Prompt, Tier::ProtectedPath),
            "{path}"
        );
    }
}
