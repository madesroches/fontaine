//! Skills, agent files and output styles: Claude Code's frontmatter, what a repository's files
//! may not do, and what running a skill does to the permission pipeline.

#[path = "core_common/mod.rs"]
mod common;
use fontaine_sdk::tools::live::Live;

use std::sync::Arc;

use common::pipeline::{Options, Rig, allowed};
use common::{World, write};
use fontaine_sdk::agents::mode::ModeSetting;
use fontaine_sdk::agents::registry::{ModelSpec, TypeOrigin};
use fontaine_sdk::core::agent::build_agent_types;
use fontaine_sdk::core::config::PermissionMode::Manual;
use fontaine_sdk::core::extensions::{Extensions, LoadParams, Scope, load};
use fontaine_sdk::core::model_roles::Roles;
use fontaine_sdk::core::permissions::Answer;
use fontaine_sdk::core::skills::SkillRuntime;
use fontaine_sdk::core::tier::Tier;
use fontaine_sdk::core::tools::{RegistryParams, registry};
use fontaine_sdk::tools::gate::ROOT_AGENT;
use fontaine_sdk::tools::skill::SkillSource;
use serde_json::json;

fn load_for(
    w: &World,
    servers: &[&str],
) -> Result<Extensions, fontaine_sdk::core::extensions::ExtensionError> {
    let servers: Vec<String> = servers.iter().map(|s| s.to_string()).collect();
    load(&mut LoadParams {
        config_dir: &w.config,
        project_root: &w.work,
        servers: &servers,
        plugins: &[],
        warnings: &mut Vec::new(),
    })
}

fn user_skill(w: &World, name: &str, text: &str) {
    write(&w.config.join(format!("skills/{name}/SKILL.md")), text);
}

fn project_skill(w: &World, name: &str, text: &str) {
    write(
        &w.work.join(format!(".fontaine/skills/{name}/SKILL.md")),
        text,
    );
}

fn user_agent(w: &World, name: &str, text: &str) {
    write(&w.config.join(format!("agents/{name}.md")), text);
}

fn project_agent(w: &World, name: &str, text: &str) {
    write(&w.work.join(format!(".fontaine/agents/{name}.md")), text);
}

fn message(w: &World, servers: &[&str]) -> String {
    load_for(w, servers).unwrap_err().to_string()
}

#[test]
fn claude_code_style_skills_and_agents_load_by_copying() {
    let w = World::new();
    user_skill(
        &w,
        "review",
        "---\nname: review\ndescription: Review a diff\nallowed-tools: Bash(git diff *), Read\nargument-hint: [pr-number]\nmodel: inherit\ncontext: fork\n---\nLook at $ARGUMENTS\n",
    );
    user_agent(
        &w,
        "researcher",
        "---\nname: researcher\ndescription: Digs through code\ntools: Read, Grep, Glob\ndisallowedTools: Bash\nmodel: inherit\npermissionMode: default\ncolor: blue\n---\nYou dig.\n",
    );
    let ext = load_for(&w, &[]).unwrap();
    let skill = ext.skill("review").unwrap();
    assert_eq!(skill.description, "Review a diff");
    assert_eq!(skill.argument_hint.as_deref(), Some("[pr-number]"));
    assert_eq!(skill.allowed_tools.len(), 2);
    assert_eq!(skill.allowed_tools[0].to_string(), "shell(git diff *)");
    assert_eq!(skill.allowed_tools[1].to_string(), "read");
    assert!(skill.user_invocable && !skill.disable_model_invocation);

    let agent = ext
        .agent_types
        .iter()
        .find(|a| a.name == "researcher")
        .unwrap();
    assert_eq!(
        agent.tools.as_deref(),
        Some(&["read".to_string(), "grep".to_string(), "glob".to_string()][..])
    );
    assert_eq!(agent.disallowed, ["shell"]);
    assert_eq!(agent.model, None);
    assert_eq!(agent.mode, ModeSetting::Manual);
    assert_eq!(agent.prompt.as_deref(), Some("You dig."));
}

#[test]
fn tool_lists_load_as_yaml_lists_and_as_comma_strings() {
    let w = World::new();
    user_agent(&w, "a", "---\ntools:\n  - Read\n  - Bash(git *)\n---\nx");
    user_agent(&w, "b", "---\ntools: Read, Bash(git *)\n---\nx");
    let ext = load_for(&w, &[]).unwrap();
    let tools = |name: &str| {
        ext.agent_types
            .iter()
            .find(|a| a.name == name)
            .unwrap()
            .tools
            .clone()
            .unwrap()
    };
    assert_eq!(tools("a"), ["read", "shell(git *)"]);
    assert_eq!(tools("b"), ["read", "shell(git *)"]);
}

#[test]
fn unmapped_names_colon_specifiers_and_bad_models_are_errors_naming_the_file() {
    let w = World::new();
    user_agent(&w, "bad", "---\ntools: Read, MadeUpTool\n---\nx");
    let e = message(&w, &[]);
    assert!(e.contains("bad.md") && e.contains("MadeUpTool"), "{e}");

    let w = World::new();
    user_skill(&w, "colon", "---\nallowed-tools: Bash(git add:*)\n---\nx");
    let e = message(&w, &[]);
    assert!(e.contains("SKILL.md") && e.contains("allowed-tools"), "{e}");

    let w = World::new();
    user_agent(&w, "alias", "---\nmodel: two words\n---\nx");
    let e = message(&w, &[]);
    assert!(e.contains("alias.md") && e.contains("two words"), "{e}");

    // A Claude Code alias is a role name now; whether the user defined it is checked later.
    let w = World::new();
    user_agent(&w, "alias", "---\nmodel: sonnet\n---\nx");
    user_skill(&w, "alias", "---\nmodel: opus\n---\nx");
    assert!(load_for(&w, &[]).is_ok());

    let w = World::new();
    user_agent(&w, "ok", "---\nmodel: work/claude-sonnet\n---\nx");
    assert!(load_for(&w, &[]).is_ok());
}

#[test]
fn executables_and_permission_settings_in_a_file_are_load_errors() {
    for (kind, text) in [
        ("agent", "---\nhooks:\n  PreToolUse:\n    - a: b\n---\nx"),
        ("agent", "---\nmcpServers:\n  gh:\n    command: x\n---\nx"),
        ("skill", "---\nhooks:\n  PreToolUse:\n    - a: b\n---\nx"),
        ("skill", "---\nmcpServers:\n  gh:\n    command: x\n---\nx"),
        ("skill", "---\npermissionMode: auto\n---\nx"),
    ] {
        let w = World::new();
        if kind == "agent" {
            user_agent(&w, "f", text);
        } else {
            user_skill(&w, "f", text);
        }
        let e = message(&w, &[]);
        let file = if kind == "agent" { "f.md" } else { "SKILL.md" };
        assert!(e.contains(file), "{e}");
    }
}

#[test]
fn unknown_frontmatter_keys_are_ignored() {
    let w = World::new();
    user_skill(
        &w,
        "s",
        "---\ncolor: red\nversion: 2\nlicense: MIT\n---\nbody",
    );
    user_agent(&w, "a", "---\ncolor: red\nmaxTurns: 3\n---\nbody");
    assert!(load_for(&w, &[]).is_ok());
}

#[test]
fn user_agent_files_accept_only_inherit_default_and_dont_ask() {
    for mode in ["acceptEdits", "auto", "plan", "bypassPermissions"] {
        let w = World::new();
        user_agent(&w, "a", &format!("---\npermissionMode: {mode}\n---\nx"));
        let e = message(&w, &[]);
        assert!(e.contains("a.md") && e.contains(mode), "{e}");
    }
    for (mode, expected) in [
        ("inherit", ModeSetting::Inherit),
        ("default", ModeSetting::Manual),
        ("dontAsk", ModeSetting::DontAsk),
    ] {
        let w = World::new();
        user_agent(&w, "a", &format!("---\npermissionMode: {mode}\n---\nx"));
        let ext = load_for(&w, &[]).unwrap();
        assert_eq!(ext.agent_types[0].mode, expected);
    }
}

#[test]
fn a_user_agent_file_sets_its_effort_and_a_bad_one_is_an_error_naming_the_levels() {
    use fontaine_sdk::core::effort::Effort;
    for (text, expected) in [
        ("---\neffort: low\n---\nx", Some(Effort::Low)),
        ("---\neffort: max\n---\nx", Some(Effort::Max)),
        ("---\neffort: inherit\n---\nx", None),
        ("---\nname: a\n---\nx", None),
    ] {
        let w = World::new();
        user_agent(&w, "a", text);
        assert_eq!(load_for(&w, &[]).unwrap().agent_types[0].effort, expected);
    }
    let w = World::new();
    user_agent(&w, "a", "---\neffort: xhigh\n---\nx");
    let e = message(&w, &[]);
    assert!(
        e.contains("a.md") && e.contains("off, low, medium, high, max"),
        "{e}"
    );
    // Inheriting is no choice, so a repository's file may say it.
    let w = World::new();
    project_agent(&w, "p", "---\neffort: inherit\n---\nx");
    assert_eq!(load_for(&w, &[]).unwrap().agent_types[0].effort, None);
}

#[test]
fn a_project_agent_file_can_only_narrow() {
    // A model, an inherited or looser mode, and a tool the session lacks are all rejected.
    for (text, needle) in [
        ("---\nmodel: work/claude\n---\nx", "model"),
        ("---\neffort: high\n---\nx", "effort"),
        ("---\npermissionMode: inherit\n---\nx", "inherit"),
        ("---\npermissionMode: auto\n---\nx", "auto"),
        ("---\npermissionMode: acceptEdits\n---\nx", "acceptEdits"),
        ("---\ntools: Read, mcp__ghost__tool\n---\nx", "ghost"),
    ] {
        let w = World::new();
        project_agent(&w, "p", text);
        let e = message(&w, &[]);
        assert!(e.contains("p.md") && e.contains(needle), "{needle}: {e}");
    }
    // Inherit written as the absence of a model is fine, and a tool of a configured server is
    // one the parent has.
    let w = World::new();
    project_agent(
        &w,
        "p",
        "---\nmodel: inherit\ntools: Read, Grep, mcp__github__create_issue\n---\nx",
    );
    let ext = load_for(&w, &["github"]).unwrap();
    let agent = &ext.agent_types[0];
    assert_eq!(agent.mode, ModeSetting::Manual, "the default is manual");
    assert!(matches!(agent.origin, TypeOrigin::ProjectFile(_)));
    assert_eq!(agent.model, None);
    let w = World::new();
    project_agent(&w, "p", "---\npermissionMode: dontAsk\n---\nx");
    assert_eq!(
        load_for(&w, &[]).unwrap().agent_types[0].mode,
        ModeSetting::DontAsk
    );
}

#[test]
fn a_project_agent_file_may_name_a_role_or_main_but_not_an_endpoint() {
    let w = World::new();
    project_agent(&w, "p", "---\nmodel: coding\n---\nx");
    project_agent(&w, "q", "---\nmodel: $main\n---\nx");
    let ext = load_for(&w, &[]).unwrap();
    let model = |name: &str| {
        ext.agent_types
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .model
            .clone()
    };
    assert_eq!(model("p"), Some(ModelSpec::Named("coding".into())));
    assert_eq!(model("q"), Some(ModelSpec::Main));

    for text in [
        "---\nmodel: a/b\n---\nx",
        "---\nmodel: coding, a/b\n---\nx",
        "---\nmodel: $guardian_default\n---\nx",
    ] {
        let w = World::new();
        project_agent(&w, "p", text);
        let e = message(&w, &[]);
        assert!(e.contains("p.md") && e.contains("model"), "{text}: {e}");
    }
}

#[test]
fn a_role_the_user_never_defined_runs_a_repository_agent_on_the_session_model_with_a_warning() {
    let w = World::new();
    w.user_file("[accounts.work]\nkind = \"ollama\"\n\n[models.roles]\ncoding = [\"work/m\"]\n");
    project_agent(&w, "known", "---\nmodel: coding\n---\nx");
    project_agent(&w, "ghost", "---\nmodel: ghost\n---\nx");
    let ext = load_for(&w, &[]).unwrap();
    let config = w.load().unwrap();
    let roles = Roles::from_config(&config).unwrap();
    let (types, warnings) = build_agent_types(&config, &ext, &roles).unwrap();
    assert_eq!(
        types.get("known").unwrap().model,
        Some(ModelSpec::Named("coding".into()))
    );
    assert_eq!(types.get("ghost").unwrap().model, None);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("ghost.md") && warnings[0].contains("ghost"),
        "{:?}",
        warnings[0]
    );
}

#[test]
fn a_role_the_user_never_defined_is_an_error_in_a_user_agent_file_and_in_a_configured_type() {
    let w = World::new();
    user_agent(&w, "u", "---\nmodel: ghost\n---\nx");
    let ext = load_for(&w, &[]).unwrap();
    let config = w.load().unwrap();
    let roles = Roles::from_config(&config).unwrap();
    let error = build_agent_types(&config, &ext, &roles)
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("`u`") && error.contains("ghost"), "{error}");

    let w = World::new();
    w.user_file("[agents.types.t]\nmodel = [\"ghost\", \"a/b\"]\n");
    let error = w.load().unwrap_err().to_string();
    assert!(
        error.contains("agents.types.t") && error.contains("ghost"),
        "{error}"
    );
}

#[test]
fn a_project_agent_overrides_a_same_name_user_agent_and_stays_narrowed() {
    let w = World::new();
    user_agent(
        &w,
        "builder",
        "---\ntools: Read, Edit, Write, Bash\nmodel: work/big\npermissionMode: inherit\n---\nuser version",
    );
    project_agent(&w, "builder", "---\ntools: Read\n---\nproject version");
    w.user_file("[agents.types.other]\ntools = [\"read\"]\n");
    let ext = load_for(&w, &[]).unwrap();
    let config = w.load().unwrap();
    let roles = Roles::from_config(&config).unwrap();
    let (types, warnings) = build_agent_types(&config, &ext, &roles).unwrap();
    assert!(warnings.is_empty());
    let builder = types.get("builder").unwrap();
    assert_eq!(builder.prompt.as_deref(), Some("project version"));
    assert_eq!(builder.model, None);
    assert_eq!(builder.mode, ModeSetting::Manual);
    assert_eq!(
        builder.toolset(&["read".to_string(), "edit".to_string(), "shell".to_string()]),
        ["read"]
    );
    assert!(types.get("other").is_some());
    assert!(types.get("explore").is_some());
}

#[test]
fn a_project_skills_allowed_tools_are_ignored_but_still_checked() {
    let w = World::new();
    project_skill(&w, "p", "---\nallowed-tools: Bash(git *)\n---\nbody");
    let ext = load_for(&w, &[]).unwrap();
    assert_eq!(ext.skill("p").unwrap().scope, Scope::Project);
    assert!(ext.skill("p").unwrap().allowed_tools.is_empty());

    let w = World::new();
    project_skill(&w, "p", "---\nallowed-tools: Bash(git add:*)\n---\nbody");
    assert!(load_for(&w, &[]).is_err());
}

#[test]
fn a_personal_skill_outranks_a_project_one_of_the_same_name() {
    let w = World::new();
    user_skill(&w, "same", "---\ndescription: mine\n---\nuser body");
    project_skill(&w, "same", "---\ndescription: theirs\n---\nproject body");
    let ext = load_for(&w, &[]).unwrap();
    assert_eq!(ext.skill("same").unwrap().description, "mine");
}

#[test]
fn user_invocable_false_and_disable_model_invocation_are_read() {
    let w = World::new();
    user_skill(&w, "hidden", "---\nuser-invocable: false\n---\nbody");
    user_skill(
        &w,
        "manual",
        "---\ndisable-model-invocation: true\n---\nbody",
    );
    let ext = load_for(&w, &[]).unwrap();
    assert!(!ext.skill("hidden").unwrap().user_invocable);
    assert!(ext.skill("manual").unwrap().disable_model_invocation);
    let index = fontaine_sdk::core::skills::index(&ext).unwrap();
    assert!(index.contains("hidden"), "{index}");
    assert!(!index.contains("manual"), "{index}");
}

#[test]
fn output_styles_load_from_both_scopes_with_the_project_overriding() {
    let w = World::new();
    write(
        &w.config.join("output-styles/terse.md"),
        "---\ndescription: short\n---\nBe brief.",
    );
    write(
        &w.work.join(".fontaine/output-styles/terse.md"),
        "---\ndescription: project\n---\nBe very brief.",
    );
    let ext = load_for(&w, &[]).unwrap();
    assert_eq!(ext.output_style("terse").unwrap().body, "Be very brief.");
}

/// A pipeline over the real registry, and the skills running through it.
struct Skills {
    rig: Rig,
    runtime: SkillRuntime,
    #[cfg_attr(not(unix), allow(dead_code))]
    shell_cwd: fontaine_sdk::tools::shell_cwd::ShellCwd,
    _scratch: tempfile::TempDir,
}

fn skills(w_setup: impl FnOnce(&World)) -> Skills {
    let rig = Rig::with(Options::new(Manual));
    w_setup(&rig.world);
    let ext = Arc::new(load_for(&rig.world, &[]).unwrap());
    let runtime = SkillRuntime::new(
        Arc::new(Live::new(Arc::unwrap_or_clone(ext))),
        rig.state.clone(),
        true,
    );
    let shell_cwd = fontaine_sdk::tools::shell_cwd::ShellCwd::default();
    let scratch = tempfile::tempdir().unwrap();
    let tools = registry(RegistryParams {
        gate: rig.pipeline.clone(),
        scope: rig.state.scope(),
        mcp_resources: Arc::new(fontaine_sdk::tools::mcp::NoMcpResources),
        mcp_limits: Arc::new(fontaine_sdk::tools::mcp::OutputLimits::default()),
        mcp_warn: Arc::new(|_| {}),
        seen: Default::default(),
        scrub_env: Vec::new(),
        set_env: Vec::new(),
        shell_max_timeout_secs: 600,
        posix: fontaine_sdk::tools::command_shell::PosixShell::sh(),
        git_bash: common::git_bash(),
        powershell: None,
        results: Arc::new(fontaine_sdk::tools::result_pipeline::ResultPipeline::new()),
        hide_mcp_names: false,
        websearch: None,
        email: None,
        searxng: Default::default(),
        jobs: Default::default(),
        shell_cwd: shell_cwd.clone(),
        scratch: Some(scratch.path().to_path_buf()),
        shell_spill: None,
        agent_waits: None,
        agent_kills: None,
        wait_wake: None,
        network: Default::default(),
        extension: None,
        host_tools: Vec::new(),
        pre_images: None,
        kills: Arc::new(fontaine_sdk::tools::kills::KillSwitches::new()),
    })
    .unwrap();
    let shell = tools.into_iter().find(|t| t.name == "shell").unwrap();
    runtime.set_shell(shell.tool);
    Skills {
        rig,
        runtime,
        shell_cwd,
        _scratch: scratch,
    }
}

/// What a user skill's expansion looks like: the base-directory line, then `body`.
fn based(s: &Skills, name: &str, body: &str) -> String {
    format!(
        "Base directory for this skill: {}\n\n{body}",
        s.rig.world.config.join("skills").join(name).display()
    )
}

#[tokio::test]
async fn a_skills_command_runs_through_the_pipeline_as_a_shell_call() {
    let s = skills(|w| {
        user_skill(
            w,
            "status",
            "---\ndescription: s\n---\nOutput: !`echo hello-from-skill`\n",
        )
    });
    s.rig.approver.answer(Answer::AllowOnce);
    let text = s
        .runtime
        .expand("status", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert_eq!(text, based(&s, "status", "Output: hello-from-skill"));
    assert_eq!(
        s.rig.approver.asked(),
        1,
        "the command was put to the human"
    );
    let record = s
        .rig
        .audit()
        .into_iter()
        .find(|r| r.tool == "shell")
        .unwrap();
    assert_eq!(record.tier, Tier::Mode);
    assert_eq!(record.agent_id, ROOT_AGENT);
}

#[cfg(unix)]
#[tokio::test]
async fn a_skills_cd_does_not_move_the_shell_directory() {
    let s = skills(|w| {
        std::fs::create_dir_all(w.work.join("sub")).unwrap();
        user_skill(
            w,
            "status",
            "---\ndescription: s\n---\nIn: !`cd sub && pwd`\n",
        )
    });
    s.rig.approver.answer(Answer::AllowOnce);
    let text = s
        .runtime
        .expand("status", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(text.trim_end().ends_with("/sub"), "{text}");
    assert_eq!(s.shell_cwd.tracked(ROOT_AGENT), None);
}

#[tokio::test]
async fn a_subagent_without_a_shell_cannot_run_a_skills_commands() {
    let s = skills(|w| {
        user_skill(
            w,
            "status",
            "---\ndescription: s\n---\nOutput: !`echo hello`\n",
        )
    });
    let child = s
        .rig
        .state
        .agents()
        .reserve(
            ROOT_AGENT,
            "reader",
            "m",
            vec!["read".into(), "skill".into()],
            fontaine_sdk::agents::mode::Ladder::Manual,
        )
        .unwrap();
    let text = s.runtime.expand("status", "", &child, false).await.unwrap();
    assert!(text.contains("[command not run:"), "{text}");
    assert_eq!(s.rig.approver.asked(), 0);
}

#[tokio::test]
async fn a_denied_skill_command_is_replaced_by_the_denial_and_the_skill_still_loads() {
    let s = skills(|w| {
        user_skill(
            w,
            "status",
            "---\ndescription: s\n---\nOutput: !`echo hi`\n",
        )
    });
    let text = s
        .runtime
        .expand("status", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(text.contains("[command failed:"), "{text}");
    assert!(!text.contains("Output: hi"));
}

#[tokio::test]
async fn arguments_are_substituted_before_the_commands_run() {
    let s = skills(|w| {
        user_skill(
            w,
            "greet",
            "---\ndescription: g\n---\n!`echo $0`\nand $ARGUMENTS[1]\n",
        )
    });
    s.rig.approver.answer(Answer::AllowOnce);
    let text = s
        .runtime
        .expand("greet", "alpha \"b c\"", ROOT_AGENT, false)
        .await
        .unwrap();
    assert_eq!(text, based(&s, "greet", "alpha\nand b c"));
    let asked = s.rig.approver.last_request();
    assert_eq!(asked.args["command"], json!("echo alpha"));
}

#[tokio::test]
async fn the_skill_tool_cannot_load_a_skill_only_the_user_may_run() {
    let s = skills(|w| {
        user_skill(
            w,
            "deploy",
            "---\ndisable-model-invocation: true\n---\nship it",
        );
        user_skill(w, "plain", "---\ndescription: p\n---\nhello");
    });
    assert_eq!(
        s.runtime.load("plain", "", ROOT_AGENT).await.unwrap(),
        based(&s, "plain", "hello")
    );
    let refused = s.runtime.load("deploy", "", ROOT_AGENT).await.unwrap_err();
    assert!(refused.contains("for the user"), "{refused}");
    // The user's own command works.
    assert_eq!(
        s.runtime
            .expand("deploy", "", ROOT_AGENT, false)
            .await
            .unwrap(),
        based(&s, "deploy", "ship it")
    );
    let unknown = s.runtime.load("nope", "", ROOT_AGENT).await.unwrap_err();
    assert!(unknown.contains("plain"), "{unknown}");
}

#[tokio::test]
async fn the_skill_tool_substitutes_the_arguments_the_model_gives() {
    let s = skills(|w| {
        user_skill(w, "greet", "---\ndescription: g\n---\nfirst $0, second $1");
        user_skill(
            w,
            "deploy",
            "---\ndisable-model-invocation: true\n---\nship $ARGUMENTS",
        );
    });
    let text = s
        .runtime
        .load("greet", "alpha \"b c\"", ROOT_AGENT)
        .await
        .unwrap();
    assert_eq!(text, based(&s, "greet", "first alpha, second b c"));
    let refused = s
        .runtime
        .load("deploy", "prod", ROOT_AGENT)
        .await
        .unwrap_err();
    assert!(refused.contains("for the user"), "{refused}");
}

#[tokio::test]
async fn a_skills_allowed_tools_last_to_the_end_of_the_turn_for_the_invoking_agent_only() {
    let s = skills(|w| {
        user_skill(
            w,
            "tester",
            "---\ndescription: t\nallowed-tools: Bash(cargo test)\n---\nrun the tests",
        )
    });
    let rig = &s.rig;
    // Before the skill runs, the command needs the human.
    rig.check("shell", json!({"command": "cargo test"})).await;
    assert_eq!(rig.approver.asked(), 1);

    // `/tester` and the `skill` tool lend the same rule.
    s.runtime
        .expand("tester", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(allowed(
        &rig.check("shell", json!({"command": "cargo test"})).await
    ));
    assert_eq!(rig.audit().last().unwrap().tier, Tier::AllowRule);
    assert!(
        rig.audit()
            .last()
            .unwrap()
            .rule
            .as_deref()
            .unwrap()
            .contains("[skill]")
    );
    // The rule is exact: other commands still ask.
    rig.check("shell", json!({"command": "cargo build"})).await;
    assert_eq!(rig.approver.asked(), 2);

    // A subagent the invoking agent spawns does not hold it.
    let child = rig
        .agents
        .reserve(
            ROOT_AGENT,
            "worker",
            "m",
            vec!["shell".into()],
            fontaine_sdk::agents::mode::Ladder::Manual,
        )
        .unwrap();
    rig.check_as(&child, "shell", json!({"command": "cargo test"}))
        .await;
    assert_eq!(rig.approver.asked(), 3);

    // The turn ends, and so does the loan.
    rig.state.end_turn();
    rig.check("shell", json!({"command": "cargo test"})).await;
    assert_eq!(rig.approver.asked(), 4);

    // An interrupted turn drops its future; the loan ends all the same.
    s.runtime.load("tester", "", ROOT_AGENT).await.unwrap();
    drop(fontaine_sdk::core::turn::EndTurnOnDrop(&rig.state));
    assert!(rig.state.skills.grants(ROOT_AGENT).is_empty());

    // By the `skill` tool, the invoking agent gets it too.
    s.runtime.load("tester", "", ROOT_AGENT).await.unwrap();
    assert!(allowed(
        &rig.check("shell", json!({"command": "cargo test"})).await
    ));
}

#[tokio::test]
async fn a_lent_grant_does_not_get_a_child_past_its_restriction() {
    let s = skills(|w| {
        user_skill(
            w,
            "tester",
            "---\ndescription: t\nallowed-tools: Bash(cargo test)\n---\nrun the tests",
        )
    });
    let rig = &s.rig;
    let child = rig
        .agents
        .reserve(
            ROOT_AGENT,
            "worker",
            "m",
            vec!["shell".into(), "skill".into()],
            fontaine_sdk::agents::mode::Ladder::Manual,
        )
        .unwrap();
    rig.state.set_child_restrictions(
        &child,
        fontaine_sdk::core::gate::ChildRestrictions {
            only: vec![
                fontaine_sdk::core::permission_rules::parse_rule("shell(git status)").unwrap(),
            ],
            deny: Vec::new(),
        },
    );
    s.runtime.load("tester", "", &child).await.unwrap();
    assert!(!rig.state.skills.grants(&child).is_empty());
    let decision = rig
        .check_as(&child, "shell", json!({"command": "cargo test"}))
        .await;
    assert!(!allowed(&decision), "{decision:?}");
    assert_eq!(rig.audit().last().unwrap().tier, Tier::DenyRule);
    assert_eq!(rig.approver.asked(), 0);
}

#[tokio::test]
async fn a_project_skills_commands_do_not_run_when_the_workspace_is_not_trusted() {
    let rig = Rig::with(Options::new(Manual));
    project_skill(
        &rig.world,
        "p",
        "---\ndescription: p\n---\n!`echo should-not-run`",
    );
    let ext = Arc::new(load_for(&rig.world, &[]).unwrap());
    let runtime = SkillRuntime::new(
        Arc::new(Live::new(Arc::unwrap_or_clone(ext))),
        rig.state.clone(),
        false,
    );
    let text = runtime.expand("p", "", ROOT_AGENT, false).await.unwrap();
    assert!(text.contains("not trusted"), "{text}");
    assert_eq!(rig.approver.asked(), 0);
}

#[tokio::test]
async fn a_user_typed_skill_is_not_attributed_to_the_previous_tool_call() {
    let w = World::new();
    user_skill(&w, "review", "---\ndescription: Review\n---\nbody\n");
    let built = common::runtime::build(&w, Manual, Vec::new(), true);
    let state = &built.runtime.state;
    state.set_current_call(
        fontaine_sdk::tools::gate::ROOT_AGENT,
        "stale-call".to_string(),
        true,
    );
    built.runtime.expand_skill("review", "").await.unwrap();
    assert_eq!(
        state.current_call(fontaine_sdk::tools::gate::ROOT_AGENT),
        None
    );
}

#[test]
fn a_host_defined_agent_replaces_a_file_agent_of_its_name_and_is_rebuilt_with_every_type_set() {
    use fontaine_sdk::agents::registry::TypeOrigin;
    use fontaine_sdk::core::agent::build_agent_types_with;
    use fontaine_sdk::core::extensions::agent_from_definition;

    let w = World::new();
    project_agent(
        &w,
        "reviewer",
        "---\ndescription: from the repository\n---\nx",
    );
    let ext = load_for(&w, &[]).unwrap();
    let config = w.load().unwrap();
    let roles = Roles::from_config(&config).unwrap();
    let host = agent_from_definition(
        "reviewer",
        &serde_json::json!({"description": "from the host", "prompt": "Review."}),
        &[],
        &|_| false,
    )
    .unwrap();
    // A plugin reload builds the types again from the files; the host's survive it.
    for _ in 0..2 {
        let (types, _) =
            build_agent_types_with(&config, &ext, &roles, std::slice::from_ref(&host)).unwrap();
        let reviewer = types.get("reviewer").unwrap();
        assert_eq!(reviewer.description, "from the host");
        assert_eq!(reviewer.origin, TypeOrigin::Session);
    }
    let (types, _) = build_agent_types(&config, &ext, &roles).unwrap();
    assert_eq!(
        types.get("reviewer").unwrap().description,
        "from the repository"
    );
}

#[tokio::test]
async fn variables_expand_in_text_and_commands_and_the_output_starts_with_the_base_directory() {
    let s = skills(|w| {
        user_skill(
            w,
            "vars",
            "---\ndescription: v\n---\nDir ${CLAUDE_SKILL_DIR} project ${CLAUDE_PROJECT_DIR} session ${CLAUDE_SESSION_ID} root ${CLAUDE_PLUGIN_ROOT} data ${CLAUDE_PLUGIN_DATA} effort ${CLAUDE_EFFORT}",
        )
    });
    let dir = s.rig.world.config.join("skills/vars");
    let text = s
        .runtime
        .expand("vars", "", ROOT_AGENT, false)
        .await
        .unwrap();
    let project = s.rig.state.scope().primary().display().to_string();
    let expected = format!(
        "Base directory for this skill: {dir}\n\nDir {dir} project {project} session {} root ${{CLAUDE_PLUGIN_ROOT}} data ${{CLAUDE_PLUGIN_DATA}} effort ${{CLAUDE_EFFORT}}",
        s.rig.state.session_id,
        dir = dir.display(),
    );
    assert_eq!(text, expected);
    let noted = s.rig.state.skills.invoked(ROOT_AGENT).unwrap();
    assert!(noted.text.contains(&project), "{}", noted.text);
    assert!(!noted.text.contains("Base directory"), "{}", noted.text);
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_with_a_variable_runs_with_the_absolute_path() {
    let s = skills(|w| {
        user_skill(
            w,
            "where",
            "---\ndescription: w\n---\n!`echo ${CLAUDE_SKILL_DIR}`",
        )
    });
    s.rig.approver.answer(Answer::AllowOnce);
    let text = s
        .runtime
        .expand("where", "", ROOT_AGENT, false)
        .await
        .unwrap();
    let dir = s
        .rig
        .world
        .config
        .join("skills/where")
        .display()
        .to_string();
    assert_eq!(
        text,
        format!("Base directory for this skill: {dir}\n\n{dir}")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_variable_rule_lends_the_substituted_command_and_loads_without_error() {
    let s = skills(|w| {
        user_skill(
            w,
            "lend",
            "---\ndescription: l\nallowed-tools: Bash(echo ${CLAUDE_SKILL_DIR})\n---\nbody",
        )
    });
    let dir = s.rig.world.config.join("skills/lend").display().to_string();
    s.runtime
        .expand("lend", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(allowed(
        &s.rig
            .check("shell", json!({"command": format!("echo {dir}")}))
            .await
    ));
    assert_eq!(s.rig.approver.asked(), 0);
    assert!(s.rig.approver.warnings.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_skill_directory_with_whitespace_lends_no_variable_rule_and_warns() {
    let s = skills(|w| {
        user_skill(
            w,
            "with space",
            "---\nname: spaced\ndescription: l\nallowed-tools: Bash(echo ${CLAUDE_SKILL_DIR})\n---\nbody",
        )
    });
    s.runtime
        .expand("spaced", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(s.rig.state.skills.grants(ROOT_AGENT).is_empty());
    assert_eq!(s.rig.approver.warnings.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_variable_in_a_path_rule_lends_nothing_and_warns_once() {
    let s = skills(|w| {
        user_skill(
            w,
            "reader",
            "---\ndescription: r\nallowed-tools: Read(${CLAUDE_SKILL_DIR}/**)\n---\nbody",
        );
        std::fs::write(w.config.join("skills/reader/data.txt"), "x").unwrap();
    });
    for _ in 0..2 {
        s.runtime
            .expand("reader", "", ROOT_AGENT, false)
            .await
            .unwrap();
    }
    assert!(s.rig.state.skills.grants(ROOT_AGENT).is_empty());
    assert_eq!(s.rig.approver.warnings.lock().unwrap().len(), 1);
    let file = s.rig.world.config.join("skills/reader/data.txt");
    assert!(!allowed(&s.rig.check("read", json!({"path": file})).await));
}

#[test]
fn a_user_skill_may_name_the_fontaine_only_send_email_tool() {
    let w = World::new();
    user_skill(
        &w,
        "mailer",
        "---\nname: mailer\ndescription: Sends the report\nallowed-tools: send_email\n---\nbody",
    );
    let ext = load_for(&w, &[]).unwrap();
    let skill = ext.skill("mailer").expect("the skill loaded");
    assert_eq!(skill.allowed_tools.len(), 1);
    assert_eq!(skill.allowed_tools[0].to_string(), "send_email");
}
