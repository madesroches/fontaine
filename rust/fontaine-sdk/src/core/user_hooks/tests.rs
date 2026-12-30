use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::{Value, json};

use super::answer::{Answer, cap_context, discards_system_message, hook_note};
use super::gates::{HookSet, Streak};
use super::transport::{HookProcess, interpolate};
use super::{
    BuiltHooks, CONTEXT_CAP_CHARS, CallbackHook, HookDeps, HookTransport, STOP_CONTINUATION_CAP,
    UserHook,
};
use crate::core::config::{HandlerKind, Hook, HookEvent};
use crate::core::permissions::{GIT_BASH_FAIL_CLOSED, HookError, PreToolUseHook};
use crate::tools::command_shell::{CommandShell, PosixShell};

fn lookup(name: &str) -> Option<OsString> {
    match name {
        "TOKEN" => Some("t0k".into()),
        "OTHER" => Some("leak".into()),
        _ => None,
    }
}

fn allowed(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

#[test]
fn the_activity_event_discards_a_system_message() {
    assert!(discards_system_message(HookEvent::ActivityChanged));
}

#[test]
fn only_listed_variables_expand_and_any_other_becomes_empty() {
    let names = allowed(&["TOKEN"]);
    assert_eq!(interpolate("Bearer $TOKEN", &names, &lookup), "Bearer t0k");
    assert_eq!(
        interpolate("Bearer ${TOKEN}!", &names, &lookup),
        "Bearer t0k!"
    );
    assert_eq!(interpolate("a$OTHER-b", &names, &lookup), "a-b");
    assert_eq!(interpolate("${OTHER}", &names, &lookup), "");
    assert_eq!(
        interpolate("$UNSET and ${UNSET}", &allowed(&["UNSET"]), &lookup),
        " and "
    );
}

#[test]
fn text_that_is_not_a_reference_is_left_alone() {
    let names = allowed(&["TOKEN"]);
    assert_eq!(
        interpolate("cost: $5 or $", &names, &lookup),
        "cost: $5 or $"
    );
    assert_eq!(interpolate("${unclosed", &names, &lookup), "${unclosed");
    assert_eq!(
        interpolate("no references", &names, &lookup),
        "no references"
    );
    assert_eq!(interpolate("ünï$TOKENcode", &names, &lookup), "ünï");
}

#[test]
fn model_context_is_cut_at_ten_thousand_characters_with_a_marker() {
    let short = "é".repeat(CONTEXT_CAP_CHARS);
    assert_eq!(cap_context(&short), short);
    let long = "é".repeat(CONTEXT_CAP_CHARS + 1);
    let cut = cap_context(&long);
    assert!(cut.starts_with(&short));
    assert!(cut.ends_with("[hook output truncated at 10000 characters]"));
}

#[test]
fn a_hook_note_names_the_event_and_says_it_is_not_the_user() {
    assert_eq!(
        hook_note(HookEvent::SubagentStop, "write a test"),
        "[Hook context from subagent_stop, not the user's words: write a test]"
    );
}

#[test]
fn an_answer_reads_block_reasons_context_and_plain_text() {
    let object = |text: &str| match serde_json::from_str::<Value>(text).unwrap() {
        Value::Object(object) => Answer::from_object(object),
        _ => unreachable!(),
    };
    let blocked = object(r#"{"decision": "block", "reason": " no "}"#);
    assert_eq!(blocked.reason().as_deref(), Some("no"));
    let silent = object(r#"{"decision": "block"}"#);
    assert!(silent.blocked.is_some() && silent.reason().is_none());
    let approve = object(r#"{"decision": "approve"}"#);
    assert!(approve.blocked.is_none());
    let context = object(
        r#"{"hookSpecificOutput": {"hookEventName": "Stop", "additionalContext": " more "}}"#,
    );
    assert_eq!(
        context.context(HookEvent::Stop).unwrap().as_deref(),
        Some("more")
    );
    assert!(
        context.context(HookEvent::SessionStart).is_err(),
        "a hook answering for another event is unreadable"
    );
    let plain = Answer {
        plain: Some("  text ".into()),
        ..Answer::default()
    };
    assert_eq!(
        plain
            .context_or_plain(HookEvent::SessionStart)
            .unwrap()
            .as_deref(),
        Some("text")
    );
    assert!(plain.context(HookEvent::SessionStart).unwrap().is_none());
    assert!(plain.require_json().is_err());
}

#[test]
fn a_streak_resets_when_the_agent_made_tool_calls_and_stops_at_the_cap() {
    let mut streak = Streak::default();
    for _ in 0..STOP_CONTINUATION_CAP {
        assert!(streak.admit(0));
        streak.count += 1;
    }
    assert!(!streak.admit(0));
    assert!(
        streak.admit(1),
        "a tool call since the last stop starts over"
    );
    assert_eq!(streak.count, 0);
}

fn command_hook(command: &str, timeout_secs: u64) -> UserHook {
    let hook = Hook {
        kind: HandlerKind::Command,
        command: Some(command.into()),
        timeout_secs: Some(timeout_secs),
        ..Hook::default()
    };
    let process = Arc::new(HookProcess {
        scrub_env: Vec::new(),
        set_env: Vec::new(),
        shell: CommandShell::Posix(PosixShell::sh()),
        project_dir: std::env::temp_dir(),
    });
    UserHook::new(HookEvent::SessionEnd, &hook, &HookDeps::new(process))
}

#[tokio::test]
async fn a_timed_out_command_hook_loses_its_whole_tree() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let hook = command_hook(&crate::core::test_pid::sleeper_command(&pid_file), 1);
    let result = hook.answer_within(json!({})).await;
    assert!(result.is_err(), "{result:?}");
    crate::core::test_pid::assert_gone(&pid_file).await;
}

#[tokio::test]
async fn a_command_hook_that_finishes_is_answered_normally() {
    let hook = command_hook("echo done", 10);
    let answer = hook.answer_within(json!({})).await.expect("an answer");
    assert_eq!(answer.plain.as_deref(), Some("done"));
}

#[test]
fn the_label_names_the_target_and_a_prompt_hooks_id_is_cut() {
    let hook = Hook {
        kind: HandlerKind::Http,
        command: None,
        url: Some("https://example.test/h".into()),
        ..Hook::default()
    };
    let process = Arc::new(HookProcess {
        scrub_env: Vec::new(),
        set_env: Vec::new(),
        shell: CommandShell::Posix(PosixShell::sh()),
        project_dir: std::env::temp_dir(),
    });
    let user = UserHook::new(
        HookEvent::SessionEnd,
        &hook,
        &HookDeps::new(process.clone()),
    );
    assert_eq!(user.id(), "session_end:https://example.test/h");
    assert_eq!(user.label(), "https://example.test/h");
    let prompt = Hook {
        kind: HandlerKind::Prompt,
        command: None,
        prompt: Some("x".repeat(60)),
        ..Hook::default()
    };
    let user = UserHook::new(HookEvent::Stop, &prompt, &HookDeps::new(process));
    assert_eq!(user.id(), format!("stop:prompt:{}", "x".repeat(40)));
}

struct Transport(std::sync::Mutex<Option<Result<Value, ()>>>);

impl HookTransport for Transport {
    fn call<'a>(
        &'a self,
        _callback_id: &'a str,
        _input: &'a Value,
    ) -> BoxFuture<'a, Result<Value, HookError>> {
        Box::pin(async move {
            let reply = self.0.lock().unwrap().take();
            match reply {
                Some(Ok(value)) => Ok(value),
                Some(Err(())) => Err(HookError::failed("the host went away")),
                None => {
                    futures::future::pending::<()>().await;
                    unreachable!("pending never completes")
                }
            }
        })
    }
}

fn callback(
    fails_closed: bool,
    reply: Option<Result<Value, ()>>,
    timeout: Option<Duration>,
) -> UserHook {
    let process = Arc::new(HookProcess {
        scrub_env: Vec::new(),
        set_env: Vec::new(),
        shell: CommandShell::Posix(PosixShell::sh()),
        project_dir: std::env::temp_dir(),
    });
    UserHook::callback(
        &CallbackHook {
            event: HookEvent::PreToolUse,
            matcher: Some("shell".into()),
            callback_id: "hook_0".into(),
            timeout,
            fails_closed,
            transport: Arc::new(Transport(std::sync::Mutex::new(reply))),
        },
        &HookDeps::new(process),
    )
}

#[test]
fn a_callback_hook_fails_closed_only_as_its_registration_says_and_never_allows() {
    let blocking = callback(true, None, None);
    let continuing = callback(false, None, None);
    assert!(PreToolUseHook::fails_closed(&blocking));
    assert!(!PreToolUseHook::fails_closed(&continuing));
    // Like a repository's hook: it can tighten, never approve.
    assert!(!PreToolUseHook::can_allow(&blocking));
    assert_eq!(
        PreToolUseHook::id(&blocking),
        "pre_tool_use:callback:hook_0"
    );
    assert_eq!(
        PreToolUseHook::timeout(&blocking),
        HookEvent::PreToolUse.default_timeout()
    );
    assert_eq!(
        PreToolUseHook::timeout(&callback(false, None, Some(Duration::from_secs(5)))),
        Duration::from_secs(5)
    );
}

#[test]
fn the_fail_closed_reason_names_the_setting_for_a_callback_and_keeps_git_bash_for_a_command() {
    let reason = PreToolUseHook::fail_closed_reason(&callback(true, None, None), "it timed out");
    assert!(
        reason.contains("onFailure: block") && reason.contains("it timed out"),
        "{reason}"
    );
    assert!(!reason.contains("Git Bash"));
    let command = PreToolUseHook::fail_closed_reason(&command_hook("true", 1), "x");
    assert!(command.contains(GIT_BASH_FAIL_CLOSED), "{command}");
}

#[tokio::test]
async fn a_callback_hook_answers_through_the_output_parser_and_a_transport_error_is_a_failure() {
    use crate::core::permissions::PreToolUseEvent;
    let hook = callback(
        false,
        Some(Ok(json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": "no",
        }}))),
        None,
    );
    let roots: Vec<String> = Vec::new();
    let event = |args| PreToolUseEvent {
        tool: "shell",
        args,
        agent: "root",
        tool_use_id: Some("t1"),
        session_id: "s",
        cwd: std::path::Path::new("."),
        permission_mode: "manual",
        workspace_roots: &roots,
    };
    let args = json!({"command": "ls"});
    let decision = PreToolUseHook::run(&hook, event(&args))
        .await
        .expect("a decision");
    assert_eq!(
        decision.permission,
        Some(crate::core::permissions::HookPermission::Deny)
    );
    assert_eq!(decision.reason.as_deref(), Some("no"));
    let failing = callback(true, Some(Err(())), None);
    let error = PreToolUseHook::run(&failing, event(&args))
        .await
        .unwrap_err();
    assert!(matches!(error, HookError::Failed { .. }), "{error:?}");
}

#[test]
fn a_hook_set_is_empty_only_without_a_plugin_layer_and_frozen_hooks() {
    let hook = command_hook("true", 1);
    let mut set = HookSet::default();
    assert!(set.is_empty(&[&[], &[]]));
    assert!(!set.is_empty(&[&[], std::slice::from_ref(&hook)]));
    set.with_plugins(Arc::new(crate::tools::live::Live::new(
        BuiltHooks::default(),
    )));
    assert!(
        !set.is_empty(&[&[], &[]]),
        "a reload may fill an empty layer later"
    );
}

#[test]
fn a_hook_set_layers_the_plugins_hooks_after_the_frozen_ones() {
    let frozen = command_hook("echo frozen", 1);
    let plugin = command_hook("echo plugin", 1);
    let mut set = HookSet::default();
    let only_frozen = set.layered(std::slice::from_ref(&frozen), |l| &l.post);
    assert_eq!(only_frozen.len(), 1);
    assert_eq!(only_frozen[0].id(), frozen.id());
    let layer = BuiltHooks {
        post: vec![plugin.clone()],
        ..BuiltHooks::default()
    };
    set.with_plugins(Arc::new(crate::tools::live::Live::new(layer)));
    let both = set.layered(std::slice::from_ref(&frozen), |l| &l.post);
    let ids: Vec<&str> = both.iter().map(UserHook::id).collect();
    assert_eq!(ids, [frozen.id(), plugin.id()]);
}
