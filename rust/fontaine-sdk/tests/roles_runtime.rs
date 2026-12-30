//! What a saved role change does to a running session: the `advisor` tool and the role listings
//! follow the roles, the main chain follows an edited role it is on, and an inline list is left
//! alone.

#[path = "core_common/mod.rs"]
mod common;

use std::ffi::OsString;
use std::sync::Arc;

use common::World;
use common::runtime::build_with_models;
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::models::{self, GuardianChoice, ResolveParams, Switcher};
use fontaine_sdk::core::roles::RoleChange;
use fontaine_sdk::core::user_config::{self, MainShape, UserMain};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn gateway() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": [
                {"id": "m1", "object": "model", "created": 0, "owned_by": "x"},
                {"id": "m2", "object": "model", "created": 0, "owned_by": "x"},
                {"id": "m3", "object": "model", "created": 0, "owned_by": "x"},
            ],
        })))
        .mount(&server)
        .await;
    server
}

fn accounts(server: &MockServer) -> String {
    format!(
        "[accounts.mock]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\", \"m2\", \"m3\"]\n\n",
        server.uri()
    )
}

async fn session(w: &World, model_override: Option<&str>) -> AgentRuntime {
    session_with_env(w, model_override, &[]).await
}

async fn session_with_env(
    w: &World,
    model_override: Option<&str>,
    variables: &[(&str, &str)],
) -> AgentRuntime {
    let config = w.load().unwrap();
    let values: std::collections::HashMap<String, OsString> = variables
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).into()))
        .collect();
    let lookup: fontaine_sdk::core::agent::EnvLookup =
        Arc::new(move |name: &str| values.get(name).cloned());
    let resolved = models::resolve(&ResolveParams {
        config: &config,
        data_dir: &w.data,
        env: lookup.clone(),
        model_override,
        session_id: None,
    })
    .await
    .unwrap();
    let switcher = Switcher::new(config, w.data.clone(), lookup, None);
    build_with_models(
        w,
        PermissionMode::Manual,
        resolved,
        Some(switcher),
        false,
        Default::default(),
        Some(w.config.join("config.toml")),
    )
}

fn set(name: &str, entries: &[&str]) -> RoleChange {
    RoleChange::Set {
        name: name.to_string(),
        entries: entries.iter().map(|e| e.to_string()).collect(),
    }
}

/// Saves `change` the way the roles screen does: check, write the file, then the session.
async fn save(
    runtime: &mut AgentRuntime,
    w: &World,
    change: &RoleChange,
) -> fontaine_sdk::core::agent::RolesEffect {
    let file = w.config.join("config.toml");
    let user_main = user_config::user_main(&file).unwrap();
    let roles = runtime
        .check_role_change(&user_main, change)
        .unwrap_or_else(|e| panic!("{}", fontaine_sdk::error_chain::chain(&e)));
    match change {
        RoleChange::Set { name, entries } => {
            user_config::set_role(&file, name, Some(entries)).unwrap()
        }
        RoleChange::Remove { name } => user_config::set_role(&file, name, None).unwrap(),
        RoleChange::Rename { from, to } => {
            user_config::rename_role(&file, from, to).unwrap();
        }
    }
    runtime.roles_changed(change, roles).await
}

fn descriptions(runtime: &AgentRuntime) -> Vec<(String, String)> {
    runtime
        .tool_server()
        .toolset()
        .tool_definitions()
        .iter()
        .map(|d| {
            (
                d.name.to_string(),
                format!("{} {}", d.description, d.parameters),
            )
        })
        .collect()
}

fn description_of(runtime: &AgentRuntime, tool: &str) -> String {
    descriptions(runtime)
        .into_iter()
        .find(|(name, _)| name == tool)
        .map(|(_, description)| description)
        .unwrap_or_default()
}

#[tokio::test]
async fn defining_advisor_adds_the_tool_and_removing_it_drops_it() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}[model]\nmodel = \"mock/m1\"\n",
        accounts(&server)
    ));
    let mut runtime = session(&w, None).await;
    assert!(!runtime.tool_names().contains(&"advisor".to_string()));

    let effect = save(&mut runtime, &w, &set("advisor", &["mock/m2"])).await;
    assert_eq!(effect.advisor, Some(true));
    assert!(runtime.tool_names().contains(&"advisor".to_string()));
    assert!(description_of(&runtime, "agent").contains("- `advisor`: mock/m2"));
    assert!(runtime.role_chain("advisor").is_some());
    let text = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    assert!(
        text.contains("[models.roles]") && text.contains("advisor"),
        "{text}"
    );

    let effect = save(
        &mut runtime,
        &w,
        &RoleChange::Remove {
            name: "advisor".into(),
        },
    )
    .await;
    assert_eq!(effect.advisor, Some(false));
    assert!(!runtime.tool_names().contains(&"advisor".to_string()));
    assert!(!description_of(&runtime, "agent").contains("advisor"));
}

#[tokio::test]
async fn editing_main_keeps_the_serving_entry_when_it_survives_and_moves_when_it_does_not() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\nmain = [\"mock/m1\", \"mock/m2\"]\n",
        accounts(&server)
    ));
    let mut runtime = session(&w, None).await;
    runtime
        .fall_through(
            "rate_limit",
            fontaine_sdk::core::turn::Unusable::Quota,
            &mut Default::default(),
        )
        .await
        .expect("a next entry");
    assert_eq!(runtime.models.main.reference.to_string(), "mock/m2");

    let effect = save(&mut runtime, &w, &set("main", &["mock/m3", "mock/m2"])).await;
    assert_eq!(effect.main_switched, None, "{effect:?}");
    assert_eq!(effect.main_error, None);
    assert_eq!(runtime.models.main.reference.to_string(), "mock/m2");
    assert_eq!(runtime.models.main_chain.active(), 1);
    assert_eq!(runtime.models.main_chain.role.as_deref(), Some("main"));
    let roles_text = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    assert!(roles_text.contains("\"mock/m3\""), "{roles_text}");
    assert!(!roles_text.contains("[model]"), "{roles_text}");

    let effect = save(&mut runtime, &w, &set("main", &["mock/m3", "mock/m1"])).await;
    assert_eq!(
        effect
            .main_switched
            .as_ref()
            .map(|r| r.to_string())
            .as_deref(),
        Some("mock/m3"),
        "{effect:?}"
    );
    assert_eq!(runtime.models.main.reference.to_string(), "mock/m3");
    assert_eq!(runtime.models.main_chain.entries.len(), 2);
}

#[tokio::test]
async fn main_set_through_the_model_key_stays_there() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}[model]\nmodel = \"mock/m1\"\n",
        accounts(&server)
    ));
    let mut runtime = session(&w, None).await;
    save(&mut runtime, &w, &set("main", &["mock/m1", "mock/m2"])).await;
    let text = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    assert!(
        text.contains("model = [\"mock/m1\", \"mock/m2\"]"),
        "{text}"
    );
    assert!(!text.contains("[models"), "{text}");
    assert_eq!(runtime.models.main_chain.entries.len(), 2);
    assert!(w.load().is_ok());
}

#[tokio::test]
async fn a_role_the_main_chain_is_on_is_not_removed_and_a_rename_follows_it() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\ncoding = [\"mock/m1\", \"mock/m2\"]\n",
        accounts(&server)
    ));
    let mut runtime = session(&w, Some("coding")).await;
    assert_eq!(runtime.models.main_chain.role.as_deref(), Some("coding"));
    let user_main = UserMain {
        model: None,
        shape: MainShape::Other,
    };
    let refused = runtime
        .check_role_change(
            &user_main,
            &RoleChange::Remove {
                name: "coding".into(),
            },
        )
        .unwrap_err();
    assert!(
        fontaine_sdk::error_chain::chain(&refused).contains("the session runs on `coding`"),
        "{refused}"
    );

    let effect = save(
        &mut runtime,
        &w,
        &RoleChange::Rename {
            from: "coding".into(),
            to: "code".into(),
        },
    )
    .await;
    assert_eq!(effect.main_switched, None, "{effect:?}");
    assert_eq!(runtime.models.main_chain.role.as_deref(), Some("code"));
    assert_eq!(runtime.models.main.reference.to_string(), "mock/m1");
    assert!(runtime.role_chain("code").is_some());
    assert!(runtime.role_chain("coding").is_none());
    let text = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    assert!(text.contains("code = ["), "{text}");
}

#[tokio::test]
async fn an_inline_model_list_is_left_alone() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\nmain = [\"mock/m1\"]\n",
        accounts(&server)
    ));
    let mut runtime = session(&w, Some("mock/m2,mock/m3")).await;
    assert_eq!(runtime.models.main_chain.role, None);
    let effect = save(&mut runtime, &w, &set("main", &["mock/m3"])).await;
    assert_eq!(effect.main_switched, None);
    assert_eq!(runtime.models.main.reference.to_string(), "mock/m2");
    assert_eq!(runtime.models.main_chain.entries.len(), 2);
}

#[tokio::test]
async fn a_pinned_guardian_stays_and_a_rebuild_follows_new_agent_types() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}[model]\nmodel = \"mock/m1\"\n\n[guardian]\nmodel = \"mock/m3\"\n\n[agents.types.scout]\ntools = [\"read\"]\nmodel = \"fast\"\n\n[models.roles]\nfast = [\"mock/m2\"]\n",
        accounts(&server)
    ));
    let mut runtime = session(&w, None).await;
    let guardian = runtime.state.guardian().label().to_string();
    let effect = save(&mut runtime, &w, &set("fast", &["mock/m3", "mock/m2"])).await;
    assert!(!effect.guardian_followed);
    assert_eq!(runtime.state.guardian().label(), guardian);
    let scout = runtime.agent_types().get("scout").unwrap().model.clone();
    assert_eq!(
        scout,
        Some(fontaine_sdk::agents::registry::ModelSpec::Named(
            "fast".to_string()
        ))
    );
    assert_eq!(runtime.config.roles["fast"], ["mock/m3", "mock/m2"]);
    assert!(description_of(&runtime, "agent").contains("- `fast`: mock/m3, mock/m2"));
}

#[tokio::test]
async fn unsetting_the_pinned_guardian_falls_back_to_the_main_model() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "{}[model]\nmodel = \"mock/m1\"\n\n[guardian]\nmodel = \"mock/m3\"\n",
        accounts(&server)
    ));
    let mut runtime = session(&w, None).await;
    assert_eq!(runtime.state.guardian().label(), "mock/m3");
    assert_eq!(runtime.models.guardian_choice, GuardianChoice::Pinned);

    let switched = runtime.set_guardian_choice(None).await.unwrap();
    assert_eq!(switched.reference, "mock/m1");
    assert_eq!(switched.persist_error, None);
    assert_eq!(runtime.state.guardian().label(), "mock/m1");
    assert_eq!(runtime.models.guardian_choice, GuardianChoice::MainFallback);
    let text = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    assert!(!text.contains("guardian"), "{text}");
    assert!(w.load().is_ok());
}

#[tokio::test]
async fn unsetting_the_pinned_guardian_installs_the_validated_default() {
    let server = gateway().await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.or]\nkind = \"openrouter\"\napi_key_env = \"OR_KEY\"\nmodels = [\"anthropic/claude-haiku-5.5\"]\n\n{}[model]\nmodel = \"mock/m1\"\n\n[guardian]\nmodel = \"mock/m3\"\n",
        accounts(&server)
    ));
    let mut runtime = session_with_env(&w, None, &[("OR_KEY", "sk-test-not-a-real-key")]).await;
    let switched = runtime.set_guardian_choice(None).await.unwrap();
    assert_eq!(switched.reference, "or/anthropic/claude-haiku-5.5");
    assert_eq!(
        runtime.state.guardian().label(),
        "or/anthropic/claude-haiku-5.5"
    );
    assert_eq!(runtime.models.guardian_choice, GuardianChoice::Default);
    let text = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    assert!(!text.contains("[guardian]"), "{text}");
}

#[tokio::test]
async fn a_bad_guardian_pick_leaves_the_file_and_the_session_untouched() {
    let server = gateway().await;
    let w = World::new();
    let file = format!(
        "{}[model]\nmodel = \"mock/m1\"\n\n[guardian]\nmodel = \"mock/m3\"\n",
        accounts(&server)
    );
    w.user_file(&file);
    let mut runtime = session(&w, None).await;
    for reference in ["not-a-reference", "ghost/m1", "mock/m9"] {
        let err = runtime
            .set_guardian_choice(Some(reference))
            .await
            .unwrap_err();
        assert!(!fontaine_sdk::error_chain::chain(&err).is_empty());
        assert_eq!(runtime.state.guardian().label(), "mock/m3", "{reference}");
        assert_eq!(
            runtime.models.guardian_choice,
            GuardianChoice::Pinned,
            "{reference}"
        );
        assert_eq!(
            std::fs::read_to_string(w.config.join("config.toml")).unwrap(),
            file,
            "{reference}"
        );
    }
}
