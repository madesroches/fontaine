//! What the runtime reports about the mode and the workspace roots while a session changes them.

#[path = "core_common/mod.rs"]
mod common;

use common::World;
use common::runtime::build;
use fontaine_sdk::core::config::PermissionMode::{Auto, DontAsk, Manual};

#[tokio::test]
async fn the_mode_follows_the_state_while_the_start_mode_stays() {
    let world = World::new();
    let built = build(&world, Manual, Vec::new(), false);
    assert_eq!(built.runtime.mode(), Manual);

    built
        .runtime
        .state()
        .set_mode(
            DontAsk,
            fontaine_sdk::core::afk_report::AfkSource::Command,
            None,
        )
        .expect("not AFK mode");
    assert_eq!(built.runtime.mode(), DontAsk);
    built
        .runtime
        .state()
        .set_mode(
            Auto,
            fontaine_sdk::core::afk_report::AfkSource::Command,
            None,
        )
        .expect("not AFK mode");
    assert_eq!(built.runtime.mode(), Auto);
    assert_eq!(built.runtime.start_mode(), Manual);
}

#[tokio::test]
async fn add_dir_extends_the_roots() {
    let world = World::new();
    let mut built = build(&world, Manual, Vec::new(), false);
    assert_eq!(built.runtime.roots(), vec![world.work.clone()]);

    let extra = world.root.join("extra");
    std::fs::create_dir_all(&extra).unwrap();
    let added = built.runtime.add_dir(&extra, &world.work).unwrap();

    assert_eq!(built.runtime.roots(), vec![world.work.clone(), added]);
    assert_eq!(built.runtime.primary_root(), world.work);
}

#[tokio::test]
async fn an_added_directory_is_baselined_against_its_own_remotes() {
    let world = World::new();
    let mut built = build(&world, Manual, Vec::new(), false);
    let extra = world.root.join("extra");
    std::fs::create_dir_all(&extra).unwrap();
    common::git(&extra, &["init", "-q"]);
    common::git(
        &extra,
        &["remote", "add", "origin", "https://github.com/me/repo"],
    );
    let added = built.runtime.add_dir(&extra, &world.work).unwrap();
    let roots = built.runtime.roots();
    let changed = |built: &common::runtime::Built| {
        built
            .runtime
            .session
            .ledger
            .view()
            .git_remotes_changed(&roots)
    };

    assert_eq!(changed(&built), (Vec::new(), false));

    common::git(
        &added,
        &["remote", "set-url", "origin", "https://attacker/x"],
    );
    let (remotes, unverifiable) = changed(&built);
    assert_eq!(remotes, vec!["origin https://attacker/x".to_string()]);
    assert!(!unverifiable);
}
