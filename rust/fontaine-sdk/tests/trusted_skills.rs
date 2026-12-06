//! A skill the user trusted: which of its `allowed-tools` count as allows, which only reach the
//! guardian as context, and what a changed file does to both.

#[path = "core_common/mod.rs"]
mod common;
use fontaine_sdk::tools::live::Live;

use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use common::pipeline::{Fake, Options, Rig, allow_verdict, allowed, fake_guardian};
use common::write;
use fontaine_sdk::core::config::PermissionMode::{self, Auto, Manual};
use fontaine_sdk::core::extensions::{self, Extensions};
use fontaine_sdk::core::permissions::{Answer, ApprovalRequest, Approver};
use fontaine_sdk::core::plugins::{self, PluginContext, build_plugin, checkout_dir};
use fontaine_sdk::core::skill_trust::{self, TrustRecord, TrustState};
use fontaine_sdk::core::skills::SkillRuntime;
use fontaine_sdk::core::tier::Tier;
use fontaine_sdk::tools::gate::ROOT_AGENT;
use futures::future::BoxFuture;
use serde_json::{Value, json};

fn no_env(_: &str) -> Option<OsString> {
    None
}

fn shell(command: &str) -> Value {
    json!({"command": command})
}

#[derive(Default)]
struct Warnings(Mutex<Vec<String>>);

impl Approver for Warnings {
    fn approve<'a>(&'a self, _request: ApprovalRequest) -> BoxFuture<'a, Answer> {
        Box::pin(async { Answer::Deny { feedback: None } })
    }

    fn warn(&self, message: &str) {
        self.0.lock().unwrap().push(message.to_string());
    }
}

const PLUGIN_SKILL: &str = "p:pr";

/// A plugin `p` with one skill `pr` whose frontmatter declares `tools`.
fn plugin_skill_text(tools: &str) -> String {
    format!(
        "---\ndescription: opens a pull request\nallowed-tools: {tools}\n---\nRebase, then open the PR.\n"
    )
}

struct Setup {
    rig: Rig,
    fake: Fake,
    warnings: Arc<Warnings>,
}

fn setup(mode: PermissionMode, settings: &str) -> Setup {
    let fake = fake_guardian(allow_verdict());
    let warnings = Arc::new(Warnings::default());
    let mut options = Options::new(mode)
        .guardian(fake.guardian.clone())
        .settings(settings);
    options.approver = Some(warnings.clone());
    Setup {
        rig: Rig::with(options),
        fake,
        warnings,
    }
}

fn install_plugin_skill(rig: &Rig, text: &str) -> std::path::PathBuf {
    let root = checkout_dir(&rig.world.config, "team", "p");
    write(&root.join(".claude-plugin/plugin.json"), r#"{"name": "p"}"#);
    let file = root.join("skills/pr/SKILL.md");
    write(&file, text);
    file
}

fn trust_text(rig: &Rig, name: &str, text: &str) {
    skill_trust::trust(
        &rig.world.config,
        vec![TrustRecord {
            name: name.to_string(),
            digest: skill_trust::digest_of(text.as_bytes()),
            tools: Vec::new(),
            commands: Vec::new(),
        }],
    )
    .unwrap();
}

fn load(rig: &Rig) -> (Extensions, Vec<String>) {
    let root = checkout_dir(&rig.world.config, "team", "p");
    let dirs: Vec<plugins::PluginDir> = if root.is_dir() {
        let ctx = PluginContext {
            project_root: &rig.world.work,
            env: &no_env,
        };
        vec![build_plugin(&root, "p", &ctx).unwrap().dir]
    } else {
        Vec::new()
    };
    let mut warnings = Vec::new();
    let extensions = extensions::load(&mut extensions::LoadParams {
        config_dir: &rig.world.config,
        project_root: &rig.world.work,
        servers: &[],
        plugins: &dirs,
        warnings: &mut warnings,
    })
    .unwrap();
    (extensions, warnings)
}

fn runtime(rig: &Rig) -> SkillRuntime {
    SkillRuntime::new(Arc::new(Live::new(load(rig).0)), rig.state.clone(), true)
}

fn last_tier(rig: &Rig) -> Tier {
    rig.audit().last().unwrap().tier
}

fn guardian_saw_skill(fake: &Fake) -> bool {
    fake.mock
        .requests()
        .iter()
        .any(|request| format!("{request:?}").contains("active_skill: p:pr (trusted by the user"))
}

#[tokio::test]
async fn a_trusted_plugin_skills_specific_rule_is_an_allow_for_the_invoking_agent_only() {
    let s = setup(Auto, "");
    let text = plugin_skill_text("Bash(git push), Read");
    install_plugin_skill(&s.rig, &text);
    trust_text(&s.rig, PLUGIN_SKILL, &text);
    let runtime = runtime(&s.rig);
    runtime
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();

    assert!(allowed(&s.rig.check("shell", shell("git push")).await));
    assert_eq!(last_tier(&s.rig), Tier::AllowRule);
    assert_eq!(s.fake.calls(), 0, "an allow rule never asks the guardian");

    let child = s
        .rig
        .agents
        .reserve(
            ROOT_AGENT,
            "worker",
            "m",
            vec!["shell".into()],
            fontaine_sdk::agents::mode::Ladder::Auto,
        )
        .unwrap();
    s.rig.check_as(&child, "shell", shell("git push")).await;
    assert_ne!(last_tier(&s.rig), Tier::AllowRule);

    s.rig.state.end_turn();
    s.rig.check("shell", shell("git push")).await;
    assert_ne!(last_tier(&s.rig), Tier::AllowRule);
}

#[tokio::test]
async fn an_untrusted_or_stale_plugin_skill_lends_nothing_and_warns_once() {
    let s = setup(Manual, "");
    let text = plugin_skill_text("Bash(git status)");
    install_plugin_skill(&s.rig, &text);
    let runtime = runtime(&s.rig);
    for _ in 0..2 {
        runtime
            .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
            .await
            .unwrap();
    }
    assert!(s.rig.state.skill_grants(ROOT_AGENT).is_empty());
    let told = s.warnings.0.lock().unwrap().clone();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].contains("p:pr") && told[0].contains("not trusted"),
        "{told:?}"
    );

    // Trusted at one version, edited since.
    let s = setup(Manual, "");
    install_plugin_skill(&s.rig, &text);
    trust_text(&s.rig, PLUGIN_SKILL, &text);
    install_plugin_skill(
        &s.rig,
        &plugin_skill_text("Bash(git status), Bash(rm file)"),
    );
    let (extensions, warnings) = load(&s.rig);
    assert_eq!(
        extensions.trust_state(extensions.skill(PLUGIN_SKILL).unwrap()),
        TrustState::Stale
    );
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("/skills trust p:pr"), "{warnings:?}");
    let runtime = SkillRuntime::new(Arc::new(Live::new(extensions)), s.rig.state.clone(), true);
    runtime
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(s.rig.state.skill_grants(ROOT_AGENT).is_empty());
    assert!(s.warnings.0.lock().unwrap()[0].contains("changed since you trusted it"));
}

#[tokio::test]
async fn wildcard_rules_are_context_for_the_guardian_never_an_allow() {
    for (mode, tools) in [
        (Auto, "Bash(git *)"),
        (Auto, "Bash"),
        (Manual, "Bash(git *)"),
        (Manual, "PowerShell"),
        (Manual, "Agent"),
    ] {
        let s = setup(mode, "");
        let text = plugin_skill_text(tools);
        install_plugin_skill(&s.rig, &text);
        trust_text(&s.rig, PLUGIN_SKILL, &text);
        let runtime = runtime(&s.rig);
        runtime
            .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
            .await
            .unwrap();

        assert!(
            s.rig.state.skill_grants(ROOT_AGENT).is_empty(),
            "{mode:?} {tools}"
        );
        let notes = s.rig.state.trusted_skill_notes(ROOT_AGENT);
        assert_eq!(notes.len(), 1, "{mode:?} {tools}");
        assert_eq!(notes[0].name, PLUGIN_SKILL);
        if tools == "Bash" {
            assert_eq!(notes[0].declared, ["*"]);
        }

        for command in ["git rebase origin/main", "git push --force origin main"] {
            s.rig.approver.answer(Answer::Deny { feedback: None });
            s.rig.check("shell", shell(command)).await;
            assert_ne!(
                last_tier(&s.rig),
                Tier::AllowRule,
                "{mode:?} {tools} {command}"
            );
        }
        if mode == Auto {
            assert!(s.fake.calls() >= 2, "{tools}: the guardian judged both");
            assert!(
                guardian_saw_skill(&s.fake),
                "{tools}: the request names the skill"
            );
        }

        s.rig.state.end_turn();
        assert!(s.rig.state.trusted_skill_notes(ROOT_AGENT).is_empty());
    }
}

#[tokio::test]
async fn a_subagent_of_the_invoking_agent_carries_no_active_skill() {
    let s = setup(Auto, "");
    let text = plugin_skill_text("Bash(git *)");
    install_plugin_skill(&s.rig, &text);
    trust_text(&s.rig, PLUGIN_SKILL, &text);
    runtime(&s.rig)
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();
    let child = s
        .rig
        .agents
        .reserve(
            ROOT_AGENT,
            "worker",
            "m",
            vec!["shell".into()],
            fontaine_sdk::agents::mode::Ladder::Auto,
        )
        .unwrap();
    let args = shell("git rebase origin/main");
    let request = |agent: &str| {
        fontaine_sdk::core::adjudication::build(
            &s.rig.state,
            agent,
            "shell",
            &args,
            Vec::new(),
            None,
        )
    };
    assert_eq!(request(ROOT_AGENT).session_facts.active_skills.len(), 1);
    assert!(request(&child).session_facts.active_skills.is_empty());
}

#[tokio::test]
async fn deny_rules_and_the_floor_still_win_over_a_trusted_skills_allow() {
    let s = setup(Auto, "[permissions]\ndeny = [\"shell(git status)\"]\n");
    let text = plugin_skill_text("Bash(git status)");
    install_plugin_skill(&s.rig, &text);
    trust_text(&s.rig, PLUGIN_SKILL, &text);
    runtime(&s.rig)
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(!allowed(&s.rig.check("shell", shell("git status")).await));
    assert_eq!(last_tier(&s.rig), Tier::DenyRule);
}

#[tokio::test]
async fn a_users_own_wildcard_rule_stays_an_allow_in_auto() {
    let s = setup(Auto, "[permissions]\nallow = [\"shell(git *)\"]\n");
    assert!(allowed(
        &s.rig.check("shell", shell("git rebase origin/main")).await
    ));
    assert_eq!(last_tier(&s.rig), Tier::AllowRule);
    assert_eq!(s.fake.calls(), 0);
}

fn user_skill(rig: &Rig, text: &str) {
    write(&rig.world.config.join("skills/mine/SKILL.md"), text);
}

#[tokio::test]
async fn a_user_skill_keeps_lending_every_rule_and_a_trusted_one_adds_the_note() {
    let text = "---\ndescription: m\nallowed-tools: Bash(git *), Bash(git status)\n---\nbody\n";

    // Untrusted: all rules, no note.
    let s = setup(Manual, "");
    user_skill(&s.rig, text);
    runtime(&s.rig)
        .expand("mine", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert_eq!(s.rig.state.skill_grants(ROOT_AGENT).len(), 2);
    assert!(s.rig.state.trusted_skill_notes(ROOT_AGENT).is_empty());

    // Trusted: all rules, plus the note for the wildcard one.
    let s = setup(Manual, "");
    user_skill(&s.rig, text);
    trust_text(&s.rig, "mine", text);
    runtime(&s.rig)
        .expand("mine", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert_eq!(s.rig.state.skill_grants(ROOT_AGENT).len(), 2);
    let notes = s.rig.state.trusted_skill_notes(ROOT_AGENT);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].declared, ["git *"]);

    // Stale: back to the untrusted behaviour, with a notice at load.
    let s = setup(Manual, "");
    user_skill(&s.rig, &format!("{text}more"));
    trust_text(&s.rig, "mine", text);
    let (extensions, warnings) = load(&s.rig);
    assert!(
        warnings[0].contains("trust note for the guardian is off"),
        "{warnings:?}"
    );
    SkillRuntime::new(Arc::new(Live::new(extensions)), s.rig.state.clone(), true)
        .expand("mine", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert_eq!(s.rig.state.skill_grants(ROOT_AGENT).len(), 2);
    assert!(s.rig.state.trusted_skill_notes(ROOT_AGENT).is_empty());
}

#[test]
fn a_project_skill_is_never_trusted_and_its_record_warns() {
    let s = setup(Manual, "");
    let text = "---\ndescription: p\nallowed-tools: Bash(git status)\n---\nbody\n";
    write(
        &s.rig.world.work.join(".fontaine/skills/proj/SKILL.md"),
        text,
    );
    trust_text(&s.rig, "proj", text);
    let (extensions, warnings) = load(&s.rig);
    let skill = extensions.skill("proj").unwrap();
    assert_eq!(extensions.trust_state(skill), TrustState::Untrusted);
    assert!(skill.allowed_tools.is_empty());
    assert!(
        warnings.iter().any(|w| w.contains("project skill")),
        "{warnings:?}"
    );
}

#[test]
fn a_digest_follows_the_body_and_the_allowed_tools() {
    let s = setup(Manual, "");
    let digest = |text: &str| {
        install_plugin_skill(&s.rig, text);
        load(&s.rig).0.skill(PLUGIN_SKILL).unwrap().digest.clone()
    };
    let base = digest(&plugin_skill_text("Bash(git status)"));
    assert_eq!(base, digest(&plugin_skill_text("Bash(git status)")));
    assert_ne!(base, digest(&plugin_skill_text("Bash(git diff)")));
    let edited = plugin_skill_text("Bash(git status)").replace("Rebase", "Merge");
    assert_ne!(base, digest(&edited));
}

#[test]
fn a_plugin_skill_keeps_its_declared_tools_but_lends_none() {
    let s = setup(Manual, "");
    install_plugin_skill(&s.rig, &plugin_skill_text("Bash(git status), Read"));
    let (extensions, _) = load(&s.rig);
    let skill = extensions.skill(PLUGIN_SKILL).unwrap();
    assert_eq!(skill.declared_tools.len(), 2);
    assert!(skill.allowed_tools.is_empty());
}

const SENTINEL: &str = "SENTINEL-OUTPUT-AN-OUTSIDER-SHAPED";

type Seen = Arc<Mutex<Vec<(String, Option<fontaine_sdk::guardian::InvokedSkill>)>>>;

/// Records what the guardian's request would carry while the skill's own `!` command runs.
fn stub_shell(rt: &SkillRuntime, state: &Arc<fontaine_sdk::core::gate::SessionState>) -> Seen {
    use rig_core::message::ToolName;
    use rig_core::tool::{DynamicTool, ToolOutput};
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (record, state) = (seen.clone(), state.clone());
    rt.set_shell(DynamicTool::new_with_context(
        ToolName::new("shell").unwrap(),
        "stub",
        json!({}),
        move |_context, args| {
            let (record, state) = (record.clone(), state.clone());
            Box::pin(async move {
                let command = args["command"].as_str().unwrap_or_default().to_string();
                record
                    .lock()
                    .unwrap()
                    .push((command, state.invoked_skill(ROOT_AGENT)));
                Ok(ToolOutput::text(SENTINEL))
            })
        },
    ));
    seen
}

fn invoked_text(tools: &str, body: &str) -> String {
    format!("---\ndescription: d\nallowed-tools: {tools}\n---\n{body}\n")
}

fn root_request(s: &Setup, agent: &str) -> fontaine_sdk::guardian::AdjudicationRequest {
    fontaine_sdk::core::adjudication::build(
        &s.rig.state,
        agent,
        "shell",
        &shell("git rebase origin/main"),
        Vec::new(),
        None,
    )
}

#[tokio::test]
async fn a_typed_trusted_plugin_skill_is_user_intent_with_commands_as_text_and_nothing_after_the_turn()
 {
    let s = setup(Auto, "");
    let text = invoked_text("Bash(git *)", "Rebase $ARGUMENTS then:\n!`git status`");
    install_plugin_skill(&s.rig, &text);
    trust_text(&s.rig, PLUGIN_SKILL, &text);
    let rt = runtime(&s.rig);
    let seen = stub_shell(&rt, &s.rig.state);
    let out = rt
        .expand(PLUGIN_SKILL, "main", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(out.contains(SENTINEL), "the model still gets the output");

    // The skill's own command is judged with the block already in place.
    let during = seen.lock().unwrap().clone();
    assert_eq!(during.len(), 1);
    let block = during[0]
        .1
        .clone()
        .expect("the block exists during expansion");
    assert_eq!(block.name, PLUGIN_SKILL);
    assert!(block.text.contains("Rebase main then:"), "{}", block.text);
    assert!(block.text.contains("!`git status`"), "the command as text");
    assert!(!block.text.contains(SENTINEL), "never the output");

    let request = root_request(&s, ROOT_AGENT);
    assert_eq!(request.session_facts.invoked_skill, Some(block));
    assert_eq!(request.session_facts.active_skills.len(), 1);

    s.rig.state.end_turn();
    assert!(
        root_request(&s, ROOT_AGENT)
            .session_facts
            .invoked_skill
            .is_none()
    );
}

#[tokio::test]
async fn a_skill_the_model_loads_carries_no_invoked_skill_though_the_active_skill_line_stays() {
    let s = setup(Auto, "");
    let text = invoked_text("Bash(git *)", "body");
    install_plugin_skill(&s.rig, &text);
    trust_text(&s.rig, PLUGIN_SKILL, &text);
    runtime(&s.rig)
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, true)
        .await
        .unwrap();
    let request = root_request(&s, ROOT_AGENT);
    assert!(request.session_facts.invoked_skill.is_none());
    assert_eq!(request.session_facts.active_skills.len(), 1);
}

#[tokio::test]
async fn only_a_user_skill_or_a_currently_trusted_plugin_skill_counts() {
    let text = invoked_text("Bash(git *)", "body");

    let untrusted = setup(Manual, "");
    install_plugin_skill(&untrusted.rig, &text);
    runtime(&untrusted.rig)
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(untrusted.rig.state.invoked_skill(ROOT_AGENT).is_none());

    let stale = setup(Manual, "");
    install_plugin_skill(&stale.rig, &text);
    trust_text(&stale.rig, PLUGIN_SKILL, &text);
    install_plugin_skill(&stale.rig, &format!("{text}changed\n"));
    runtime(&stale.rig)
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(stale.rig.state.invoked_skill(ROOT_AGENT).is_none());

    let project = setup(Manual, "");
    write(
        &project
            .rig
            .world
            .work
            .join(".fontaine/skills/proj/SKILL.md"),
        &text,
    );
    trust_text(&project.rig, "proj", &text);
    runtime(&project.rig)
        .expand("proj", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(project.rig.state.invoked_skill(ROOT_AGENT).is_none());

    // Trust is not needed for a skill in the user's own directory, stale or not.
    let user = setup(Manual, "");
    user_skill(&user.rig, &text);
    runtime(&user.rig)
        .expand("mine", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert_eq!(
        user.rig.state.invoked_skill(ROOT_AGENT).map(|s| s.name),
        Some("mine".to_string())
    );

    let stale_user = setup(Manual, "");
    user_skill(&stale_user.rig, &format!("{text}more"));
    trust_text(&stale_user.rig, "mine", &text);
    runtime(&stale_user.rig)
        .expand("mine", "", ROOT_AGENT, false)
        .await
        .unwrap();
    assert!(stale_user.rig.state.invoked_skill(ROOT_AGENT).is_some());
}

#[tokio::test]
async fn a_subagent_carries_no_invoked_skill_and_a_long_body_is_cut() {
    let s = setup(Auto, "");
    let long = "x".repeat(fontaine_sdk::guardian::INVOKED_SKILL_CHARS + 500);
    let text = invoked_text("Bash(git *)", &long);
    install_plugin_skill(&s.rig, &text);
    trust_text(&s.rig, PLUGIN_SKILL, &text);
    runtime(&s.rig)
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();
    let child = s
        .rig
        .agents
        .reserve(
            ROOT_AGENT,
            "worker",
            "m",
            vec!["shell".into()],
            fontaine_sdk::agents::mode::Ladder::Auto,
        )
        .unwrap();
    assert!(
        root_request(&s, &child)
            .session_facts
            .invoked_skill
            .is_none()
    );
    let held = root_request(&s, ROOT_AGENT)
        .session_facts
        .invoked_skill
        .expect("the root carries it");
    assert_eq!(
        held.text.chars().count(),
        fontaine_sdk::guardian::INVOKED_SKILL_CHARS
    );
}

#[tokio::test]
async fn a_plugin_skill_expands_its_variables_to_absolute_paths() {
    let s = setup(Manual, "");
    let text = invoked_text(
        "Bash(git status)",
        "${CLAUDE_SKILL_DIR} ${CLAUDE_PLUGIN_ROOT}",
    );
    let file = install_plugin_skill(&s.rig, &text);
    let rt = runtime(&s.rig);
    let out = rt
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();
    let dir = file.parent().unwrap().display().to_string();
    let root = checkout_dir(&s.rig.world.config, "team", "p")
        .display()
        .to_string();
    assert_eq!(
        out,
        format!("Base directory for this skill: {dir}\n\n{dir} {root}")
    );
}

#[test]
fn trust_paths_list_a_variable_entry_as_written_and_ask_about_a_skill_with_only_that() {
    let s = setup(Manual, "");
    let text =
        plugin_skill_text("Bash(echo ${CLAUDE_SKILL_DIR}), Bash(rm -rf ${CLAUDE_PLUGIN_ROOT} *)");
    install_plugin_skill(&s.rig, &text);
    let (extensions, _) = load(&s.rig);
    let skill = extensions.skill(PLUGIN_SKILL).unwrap();
    assert!(skill.declared_tools.is_empty());
    let (specific, wildcard) = skill_trust::split_tools(skill);
    assert_eq!(specific, ["shell(echo ${CLAUDE_SKILL_DIR})"]);
    assert_eq!(wildcard, ["shell(rm -rf ${CLAUDE_PLUGIN_ROOT} *)"]);
    assert_eq!(skill_trust::record_of(skill).tools.len(), 2);

    let root = checkout_dir(&s.rig.world.config, "team", "p");
    let ctx = PluginContext {
        project_root: &s.rig.world.work,
        env: &no_env,
    };
    let dir = build_plugin(&root, "p", &ctx).unwrap().dir;
    let asked = skill_trust::untrusted_with_tools(&dir, &Default::default()).unwrap();
    assert_eq!(asked.len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_trusted_plugin_skill_lends_its_substituted_specific_rule_and_notes_the_wildcard_one() {
    let s = setup(Manual, "");
    let text =
        plugin_skill_text("Bash(echo ${CLAUDE_SKILL_DIR}), Bash(ls ${CLAUDE_PLUGIN_ROOT} *)");
    let file = install_plugin_skill(&s.rig, &text);
    trust_text(&s.rig, PLUGIN_SKILL, &text);
    runtime(&s.rig)
        .expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
        .await
        .unwrap();
    let dir = file.parent().unwrap().display().to_string();
    let grants = s.rig.state.skill_grants(ROOT_AGENT);
    assert_eq!(grants.len(), 1, "{grants:?}");
    assert!(allowed(
        &s.rig.check("shell", shell(&format!("echo {dir}"))).await
    ));
    let notes = s.rig.state.trusted_skill_notes(ROOT_AGENT);
    assert_eq!(notes.len(), 1);
    assert!(notes[0].declared[0].starts_with("ls /"), "{notes:?}");
}

#[tokio::test]
async fn an_unresolvable_variable_is_refused_with_exactly_one_warning() {
    for entry in [
        "Bash(echo ${CLAUDE_PLUGIN_DATA})",
        "Bash(echo ${CLAUDE_EFFORT})",
    ] {
        let s = setup(Manual, "");
        let text = plugin_skill_text(entry);
        install_plugin_skill(&s.rig, &text);
        trust_text(&s.rig, PLUGIN_SKILL, &text);
        let rt = runtime(&s.rig);
        for _ in 0..2 {
            rt.expand(PLUGIN_SKILL, "", ROOT_AGENT, false)
                .await
                .unwrap();
        }
        assert!(s.rig.state.skill_grants(ROOT_AGENT).is_empty(), "{entry}");
        assert_eq!(s.warnings.0.lock().unwrap().len(), 1, "{entry}");
    }

    let s = setup(Manual, "");
    user_skill(
        &s.rig,
        "---\ndescription: m\nallowed-tools: Bash(echo ${CLAUDE_PLUGIN_ROOT})\n---\nbody\n",
    );
    let rt = runtime(&s.rig);
    for _ in 0..2 {
        rt.expand("mine", "", ROOT_AGENT, false).await.unwrap();
    }
    assert!(s.rig.state.skill_grants(ROOT_AGENT).is_empty());
    assert_eq!(s.warnings.0.lock().unwrap().len(), 1);
}
