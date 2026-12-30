//! The POSIX command shell: `bash` when one was found at startup, `sh` otherwise, for the
//! `shell` tool and for `!` commands alike.
#![cfg(unix)]

#[path = "core_common/mod.rs"]
mod core_common;
#[path = "tools_common/mod.rs"]
mod tools_common;

use std::sync::Arc;

use core_common::World;
use core_common::runtime::build;
use fontaine_sdk::core::config::PermissionMode::Manual;
use rig_core::test_utils::MockStreamEvent;
use serde_json::json;
use tools_common::{AllowAll, Dirs, call, discovered_bash, env_with, registry, scope, text};

#[tokio::test]
async fn the_shell_tool_runs_bash_only_syntax_under_a_found_bash() {
    let Some(bash) = discovered_bash() else {
        return;
    };
    let d = Dirs::new();
    let mut env = env_with(scope(&d.dir("work"), &[]), Arc::new(AllowAll::default()));
    env.shell.posix = bash;
    let tools = registry(&env);
    let out = call(
        &tools,
        "shell",
        json!({"command": "[[ -n $BASH_VERSION ]] && echo ok"}),
    )
    .await
    .expect("the call runs");
    assert!(text(&out).contains("ok"), "{}", text(&out));
}

#[tokio::test]
async fn a_bang_command_runs_the_same_shell_as_the_tool() {
    let Some(bash) = discovered_bash() else {
        return;
    };
    let mut w = World::new();
    w.posix = bash;
    let built = build(&w, Manual, Vec::<Vec<MockStreamEvent>>::new(), true);
    let run = built
        .runtime
        .run_user_shell("[[ -n $BASH_VERSION ]] && echo ok")
        .await
        .expect("the command runs");
    assert!(run.run.output.contains("ok"), "{}", run.run.output);
    assert_eq!(run.exit_code(), Some(0));
}
