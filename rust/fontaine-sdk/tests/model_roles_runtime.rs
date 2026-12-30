//! Model roles on a live runtime: the main list falling through, a cost cap skipping unpriced
//! entries, and what `/model` may save.

#[path = "core_common/mod.rs"]
mod common;

use std::ffi::OsString;
use std::sync::Arc;

use common::runtime::{build_with_approver, build_with_models};
use common::{Recording, World};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::config::PermissionMode;
use fontaine_sdk::core::model_roles::Tried;
use fontaine_sdk::core::models::{self, ResolveParams, Switcher};
use fontaine_sdk::core::turn::Unusable;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn gateway(model: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": [{"id": model, "object": "model", "created": 0, "owned_by": "x"}],
        })))
        .mount(&server)
        .await;
    server
}

fn env(name: &str) -> Option<OsString> {
    (name == "PAID_KEY").then(|| OsString::from("sk-test"))
}

/// A session over the user file, on `--model` `model_override` when given.
async fn session(w: &World, model_override: Option<&str>) -> AgentRuntime {
    let config = w.load().unwrap();
    let lookup: fontaine_sdk::core::agent::EnvLookup = Arc::new(env);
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

fn accounts(paid: &MockServer, free: &MockServer) -> String {
    format!(
        "[accounts.paid]\nkind = \"openai\"\nbase_url = \"{}\"\napi_key_env = \"PAID_KEY\"\nmodels = [\"gpt-4o-mini\"]\n\n[accounts.free]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n",
        paid.uri(),
        free.uri()
    )
}

#[tokio::test]
async fn the_main_list_moves_to_its_next_entry_and_stays_there() {
    let (paid, free) = (gateway("gpt-4o-mini").await, gateway("m1").await);
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\nmain = [\"paid/gpt-4o-mini\", \"free/m1\"]\n",
        accounts(&paid, &free)
    ));
    let mut runtime = session(&w, None).await;
    assert_eq!(
        runtime.models.main.reference.to_string(),
        "paid/gpt-4o-mini"
    );
    assert_eq!(runtime.served().to_string(), "main · paid/gpt-4o-mini");

    let fell = runtime
        .fall_through("rate_limit", Unusable::Quota, &mut Default::default())
        .await
        .expect("a next entry");
    assert_eq!(fell.from.to_string(), "paid/gpt-4o-mini");
    assert_eq!(fell.to.to_string(), "free/m1");
    assert_eq!(runtime.models.main.reference.to_string(), "free/m1");
    assert_eq!(runtime.models.main_chain.active(), 1);
    assert_eq!(runtime.served().to_string(), "main · free/m1");

    // From the last entry the next try is the most preferred one, whose quota may have returned.
    assert!(
        runtime
            .fall_through("rate_limit", Unusable::Quota, &mut Default::default())
            .await
            .is_some()
    );
    assert_eq!(runtime.models.main_chain.active(), 0);
    // What a surface adds to a failure when no entry could serve.
    assert_eq!(
        runtime.fall_through_spent().as_deref(),
        Some("every model in main failed")
    );
}

#[tokio::test]
async fn can_fall_through_reports_the_remaining_entries_of_the_main_list() {
    let (paid, free) = (gateway("gpt-4o-mini").await, gateway("m1").await);
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\nmain = [\"paid/gpt-4o-mini\", \"free/m1\"]\n",
        accounts(&paid, &free)
    ));
    let mut runtime = session(&w, None).await;
    let mut tried = Tried::default();
    assert!(runtime.can_fall_through(&tried));
    runtime
        .fall_through("rate_limit", Unusable::Quota, &mut tried)
        .await
        .expect("a next entry");
    assert!(!runtime.can_fall_through(&tried));

    // A lone model has nothing to move to.
    let w = World::new();
    w.user_file(&format!(
        "{}[model]\nmodel = \"paid/gpt-4o-mini\"\n",
        accounts(&paid, &free)
    ));
    let runtime = session(&w, None).await;
    assert!(!runtime.can_fall_through(&Tried::default()));
}

#[tokio::test]
async fn a_lone_main_model_has_nothing_to_fall_through_to() {
    let (paid, free) = (gateway("gpt-4o-mini").await, gateway("m1").await);
    let w = World::new();
    w.user_file(&format!(
        "{}[model]\nmodel = \"paid/gpt-4o-mini\"\n",
        accounts(&paid, &free)
    ));
    let mut runtime = session(&w, None).await;
    assert!(
        runtime
            .fall_through("rate_limit", Unusable::Quota, &mut Default::default())
            .await
            .is_none()
    );
    assert_eq!(runtime.fall_through_spent(), None);
}

#[tokio::test]
async fn a_cost_capped_run_skips_an_unpriced_entry_it_would_fall_through_to() {
    let (paid, free) = (gateway("gpt-4o-mini").await, gateway("m1").await);
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\nmain = [\"paid/gpt-4o-mini\", \"free/m1\"]\n",
        accounts(&paid, &free)
    ));
    w.explicit_budget_cap
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut runtime = session(&w, None).await;
    assert!(runtime.models.main.priced());
    assert!(
        runtime
            .fall_through("rate_limit", Unusable::Quota, &mut Default::default())
            .await
            .is_none(),
        "the second entry has no price, and a capped run must stay measurable"
    );
    assert_eq!(
        runtime.models.main.reference.to_string(),
        "paid/gpt-4o-mini"
    );
    assert_eq!(runtime.models.main_chain.active(), 0);

    // The same list on a run without the cap moves on.
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\nmain = [\"paid/gpt-4o-mini\", \"free/m1\"]\n",
        accounts(&paid, &free)
    ));
    let mut runtime = session(&w, None).await;
    assert!(
        runtime
            .fall_through("rate_limit", Unusable::Quota, &mut Default::default())
            .await
            .is_some()
    );
}

#[tokio::test]
async fn a_cost_capped_one_shot_job_skips_an_unpriced_start_entry() {
    use fontaine_sdk::core::model_roles::ModelChain;
    use fontaine_sdk::core::models::ModelRef;
    let (paid, free) = (gateway("gpt-4o-mini").await, gateway("m1").await);
    let w = World::new();
    w.user_file(&accounts(&paid, &free));
    let lookup: fontaine_sdk::core::agent::EnvLookup = Arc::new(env);
    let switcher = Switcher::new(w.load().unwrap(), w.data.clone(), lookup, None);
    let refs = |texts: &[&str]| -> Vec<ModelRef> {
        texts
            .iter()
            .map(|t| ModelRef::parse(t).expect("a reference"))
            .collect()
    };
    let chain = ModelChain::new(None, refs(&["free/m1", "paid/gpt-4o-mini"]));
    let served = switcher
        .run_through(
            &chain,
            false,
            true,
            |handle| async move { Ok::<_, String>(handle.reference.to_string()) },
            |_| true,
            |_| None,
            |reference, why| format!("{reference}: {why}"),
        )
        .await
        .unwrap();
    assert_eq!(
        (served.value.as_str(), served.index),
        ("paid/gpt-4o-mini", 1)
    );

    let lone = ModelChain::new(None, refs(&["free/m1"]));
    let error = switcher
        .run_through(
            &lone,
            false,
            true,
            |handle| async move { Ok::<_, String>(handle.reference.to_string()) },
            |_| true,
            |_| None,
            |reference, why| format!("{reference}: {why}"),
        )
        .await
        .unwrap_err();
    assert!(error.contains("no known price"), "{error}");
}

#[tokio::test]
async fn model_flag_text_builds_a_chain_of_its_own_that_a_role_child_cannot_move() {
    let (paid, free) = (gateway("gpt-4o-mini").await, gateway("m1").await);
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\nmain = [\"free/m1\"]\ncoding = [\"paid/gpt-4o-mini\", \"free/m1\"]\n",
        accounts(&paid, &free)
    ));
    let runtime = session(&w, Some("coding")).await;
    assert_eq!(runtime.models.main_chain.role.as_deref(), Some("coding"));
    assert_eq!(
        runtime.models.main.reference.to_string(),
        "paid/gpt-4o-mini"
    );
    // The shared chain of the role is another instance.
    let shared = runtime.role_chain("coding").expect("the coding role");
    shared.settle(1);
    assert_eq!(runtime.models.main_chain.active(), 0);
}

#[tokio::test]
async fn model_saves_a_typed_reference_but_not_over_a_role_or_a_list() {
    let (paid, free) = (gateway("gpt-4o-mini").await, gateway("m1").await);

    // One string: saved as typed, and a role name is saved as the role name.
    let w = World::new();
    w.user_file(&format!(
        "{}[models.roles]\ncoding = [\"free/m1\"]\n\n[model]\nmodel = \"paid/gpt-4o-mini\"\n",
        accounts(&paid, &free)
    ));
    let mut runtime = session(&w, None).await;
    let switched = runtime.switch_main_model("free/m1").await.unwrap();
    assert_eq!(switched.persist_error, None);
    assert_eq!(switched.session_only, None);
    let saved = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    assert!(saved.contains("model = \"free/m1\""), "{saved}");
    let switched = runtime.switch_main_model("coding").await.unwrap();
    assert_eq!(switched.session_only, None);
    let saved = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    assert!(saved.contains("model = \"coding\""), "{saved}");
    assert!(w.load().is_ok(), "the saved file still loads");

    // A list: the choice stays with the session.
    let w = World::new();
    let text = format!(
        "{}[model]\nmodel = [\"paid/gpt-4o-mini\", \"free/m1\"]\n",
        accounts(&paid, &free)
    );
    w.user_file(&text);
    let mut runtime = session(&w, None).await;
    let switched = runtime.switch_main_model("free/m1").await.unwrap();
    let why = switched.session_only.expect("not saved");
    assert!(why.contains("[model] model"), "{why}");
    assert_eq!(runtime.models.main.reference.to_string(), "free/m1");
    assert_eq!(
        std::fs::read_to_string(w.config.join("config.toml")).unwrap(),
        text
    );

    // A role: the same, and no second `main` key appears beside it.
    let w = World::new();
    let text = format!(
        "{}[models.roles]\nmain = [\"paid/gpt-4o-mini\"]\ncoding = [\"free/m1\"]\n",
        accounts(&paid, &free)
    );
    w.user_file(&text);
    let mut runtime = session(&w, None).await;
    let switched = runtime.switch_main_model("coding").await.unwrap();
    let why = switched.session_only.expect("not saved");
    assert!(why.contains("[models.roles]"), "{why}");
    assert_eq!(runtime.models.main_chain.role.as_deref(), Some("coding"));
    assert_eq!(
        std::fs::read_to_string(w.config.join("config.toml")).unwrap(),
        text
    );

    // Typed lists are never saved.
    let w = World::new();
    w.user_file(&format!(
        "{}[model]\nmodel = \"paid/gpt-4o-mini\"\n",
        accounts(&paid, &free)
    ));
    let mut runtime = session(&w, None).await;
    let switched = runtime
        .switch_main_model("free/m1,paid/gpt-4o-mini")
        .await
        .unwrap();
    assert!(switched.session_only.is_some());
    assert_eq!(runtime.models.main_chain.entries.len(), 2);
}

#[tokio::test]
async fn switching_to_a_role_walks_past_a_first_entry_with_no_credential() {
    let free = list_and_chat("m1", "served").await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.locked]\nkind = \"anthropic\"\nmodels = [\"claude-haiku-4-5\"]\n\n[accounts.free]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n[models.roles]\nmain = [\"free/m1\"]\ncoding = [\"locked/claude-haiku-4-5\", \"free/m1\"]\n",
        free.uri()
    ));
    let config = w.load().unwrap();
    let lookup: fontaine_sdk::core::agent::EnvLookup = Arc::new(env);
    let resolved = models::resolve(&ResolveParams {
        config: &config,
        data_dir: &w.data,
        env: lookup.clone(),
        model_override: None,
        session_id: None,
    })
    .await
    .unwrap();
    let switcher = Switcher::new(config, w.data.clone(), lookup, None);
    let approver = Arc::new(Recording::default());
    let mut runtime = build_with_approver(
        &w,
        PermissionMode::Manual,
        resolved,
        Some(switcher),
        false,
        Default::default(),
        Some(w.config.join("config.toml")),
        approver.clone(),
    );
    let switched = runtime.switch_main_model("coding").await.unwrap();
    assert_eq!(switched.reference, "free/m1");
    assert_eq!(runtime.models.main_chain.role.as_deref(), Some("coding"));
    assert_eq!(runtime.models.main_chain.active(), 1);
    assert_eq!(runtime.models.main.reference.to_string(), "free/m1");
    let warnings = approver.warnings();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("coding: skipping locked/claude-haiku-4-5")),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains("no credential")),
        "{warnings:?}"
    );
}

fn compaction_models(
    world: &World,
    accounts: &str,
    entries: &str,
) -> (AgentRuntime, Arc<Recording>) {
    use fontaine_sdk::core::model_roles::ModelChain;
    use fontaine_sdk::core::models::{GuardianChoice, ModelHandle, ModelRef, Models};
    use rig_core::catalog::Catalog;
    use rig_core::test_utils::{MockCompletionModel, MockTurn};

    world.user_file(&format!(
        "{accounts}[models.roles]\ncompaction = {entries}\n"
    ));
    let mut spec = (*Catalog::builtin()
        .resolve("openai/gpt-4o-mini")
        .unwrap()
        .spec)
        .clone();
    spec.context_window = Some(1_000);
    let main = MockCompletionModel::from_turns(vec![MockTurn::text("unused")]).priced_as(spec);
    let handle = ModelHandle::new(
        ModelRef::parse("test/main").unwrap(),
        fontaine_sdk::core::config::AccountKind::named("openai-compatible"),
        main.into(),
    );
    let models = Models {
        main_chain: ModelChain::single(handle.reference.clone()),
        main: handle,
        main_listing: fontaine_sdk::core::models::Listing::default(),
        guardian: None,
        guardian_choice: GuardianChoice::Pinned,
        notices: Vec::new(),
    };
    let config = world.load().unwrap();
    let switcher = Switcher::new(config, world.data.clone(), Arc::new(env), None);
    let approver = Arc::new(Recording::default());
    let runtime = build_with_approver(
        world,
        PermissionMode::Manual,
        models,
        Some(switcher),
        false,
        Default::default(),
        None,
        approver.clone(),
    );
    let mut conversation = rig_memory::load(
        &runtime.session.store(),
        fontaine_sdk::core::session::CONVERSATION_LOG,
    )
    .unwrap();
    for i in 0..8 {
        conversation.extend([
            rig_core::message::Message::user(format!(
                "question {i}: {}",
                "lorem ipsum ".repeat(100)
            )),
            rig_core::message::Message::assistant(format!(
                "answer {i}: {}",
                "dolor sit ".repeat(100)
            )),
        ]);
    }
    rig_memory::save(
        &runtime.session.store(),
        fontaine_sdk::core::session::CONVERSATION_LOG,
        &mut conversation,
    )
    .unwrap();
    (runtime, approver)
}

#[tokio::test]
async fn compaction_runs_on_its_role_and_falls_through_when_the_summary_request_is_out_of_quota() {
    use fontaine_sdk::core::session::{CompactReason, CompactResult};

    let quota = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(429).set_body_string("slow down"))
        .mount(&quota)
        .await;
    let ok = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json({
            let mut body = fontaine_testkit::openai::text("SUMMARY");
            body["id"] = json!("c1");
            body["model"] = json!("o1");
            body["usage"] =
                json!({"prompt_tokens": 700, "completion_tokens": 30, "total_tokens": 730});
            body
        }))
        .mount(&ok)
        .await;
    let w = World::new();
    let (runtime, approver) = compaction_models(
        &w,
        &format!(
            "[accounts.quota]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"q1\"]\n\n[accounts.ok]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"o1\"]\n\n",
            quota.uri(),
            ok.uri()
        ),
        "[\"quota/q1\", \"ok/o1\"]",
    );
    let asked = || CompactReason::Asked {
        focus: String::new(),
    };
    let result = runtime.compact_with(asked()).await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    assert_eq!(quota.received_requests().await.unwrap().len(), 1);
    assert_eq!(ok.received_requests().await.unwrap().len(), 1);
    assert_eq!(runtime.role_chain("compaction").unwrap().active(), 1);

    // A run-time move the job cannot classify keeps the quota wording and class.
    let warnings = approver.warnings();
    assert!(
        warnings.iter().any(
            |w| w.contains("compaction: quota/q1 is out of quota (quota); continuing on ok/o1")
        ),
        "{warnings:?}"
    );
    {
        use fontaine_sdk::core::ledger::Record;
        let records = runtime.state.ledger.read().unwrap();
        let fell: Vec<_> = records
            .iter()
            .filter_map(|entry| match &entry.record {
                Record::ModelFellThrough {
                    role,
                    from,
                    to,
                    class,
                    ..
                } => Some((role.as_deref(), from.as_str(), to.as_str(), class.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            fell,
            [(Some("compaction"), "quota/q1", "ok/o1", "quota")],
            "{records:?}"
        );
    }

    // The spend is recorded against the role and the entry that served.
    let rows = runtime.state.usage.ledger().by_model();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0.to_string(), "compaction · ok/o1");
    assert_eq!(rows[0].1.input_tokens, 700);

    // A later compaction starts on the entry that worked.
    let mut more = rig_memory::load(
        &runtime.session.store(),
        fontaine_sdk::core::session::CONVERSATION_LOG,
    )
    .unwrap();
    for i in 0..8 {
        more.extend([
            rig_core::message::Message::user(format!("more {i}: {}", "lorem ipsum ".repeat(100))),
            rig_core::message::Message::assistant(format!(
                "done {i}: {}",
                "dolor sit ".repeat(100)
            )),
        ]);
    }
    rig_memory::save(
        &runtime.session.store(),
        fontaine_sdk::core::session::CONVERSATION_LOG,
        &mut more,
    )
    .unwrap();
    let again = runtime.compact_with(asked()).await;
    assert!(
        matches!(again, CompactResult::Compacted { .. }),
        "{again:?}"
    );
    assert_eq!(quota.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn compaction_skips_a_first_entry_with_no_credential_and_classifies_the_move() {
    use fontaine_sdk::core::ledger::Record;
    use fontaine_sdk::core::session::{CompactReason, CompactResult};

    let ok = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json({
            let mut body = fontaine_testkit::openai::text("SUMMARY");
            body["id"] = json!("c1");
            body["model"] = json!("o1");
            body["usage"] =
                json!({"prompt_tokens": 700, "completion_tokens": 30, "total_tokens": 730});
            body
        }))
        .mount(&ok)
        .await;
    let w = World::new();
    let (runtime, approver) = compaction_models(
        &w,
        &format!(
            "[accounts.locked]\nkind = \"anthropic\"\nmodels = [\"claude-haiku-4-5\"]\n\n[accounts.ok]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"o1\"]\n\n",
            ok.uri()
        ),
        "[\"locked/claude-haiku-4-5\", \"ok/o1\"]",
    );
    let result = runtime
        .compact_with(CompactReason::Asked {
            focus: String::new(),
        })
        .await;
    assert!(
        matches!(result, CompactResult::Compacted { .. }),
        "{result:?}"
    );
    assert_eq!(ok.received_requests().await.unwrap().len(), 1);
    assert_eq!(runtime.role_chain("compaction").unwrap().active(), 1);
    let warnings = approver.warnings();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("compaction: skipped locked/claude-haiku-4-5")),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains(
            "compaction: locked/claude-haiku-4-5 is unavailable (setup); continuing on ok/o1"
        )),
        "{warnings:?}"
    );
    let records = runtime.state.ledger.read().unwrap();
    let fell: Vec<_> = records
        .iter()
        .filter_map(|entry| match &entry.record {
            Record::ModelFellThrough {
                role,
                from,
                to,
                class,
                ..
            } => Some((role.as_deref(), from.as_str(), to.as_str(), class.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        fell,
        [(
            Some("compaction"),
            "locked/claude-haiku-4-5",
            "ok/o1",
            "setup"
        )],
        "{records:?}"
    );
}

mod advisor {
    use std::sync::RwLock;

    use fontaine_sdk::core::agent::ReportedAdvisor;
    use fontaine_sdk::core::fork_context::ParentContext;
    use fontaine_sdk::core::ledger::Record;
    use fontaine_sdk::core::models::{GuardianChoice, ModelHandle, ModelRef, Models};
    use fontaine_sdk::core::usage_ledger::UsageSource;
    use fontaine_sdk::tools::advisor_tool::AdvisorSource;
    use rig_core::message::Message;
    use rig_core::test_utils::{MockCompletionModel, MockTurn};

    use super::*;
    use crate::common::pipeline::Scripted;

    fn chat(model: &str, content: &str) -> ResponseTemplate {
        let mut body = fontaine_testkit::openai::text(content);
        body["id"] = json!("c1");
        body["model"] = json!(model);
        body["usage"] = json!({"prompt_tokens": 700, "completion_tokens": 30, "total_tokens": 730});
        ResponseTemplate::new(200).set_body_json(body)
    }

    /// An endpoint that lists `model` and answers every chat request with `reply`.
    async fn endpoint(model: &str, reply: ResponseTemplate) -> MockServer {
        let server = gateway(model).await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(reply)
            .mount(&server)
            .await;
        server
    }

    fn account(name: &str, kind: &str, server: &MockServer, model: &str) -> String {
        let key = if kind == "openai" {
            "api_key_env = \"PAID_KEY\"\n"
        } else {
            ""
        };
        format!(
            "[accounts.{name}]\nkind = \"{kind}\"\nbase_url = \"{}\"\n{key}models = [\"{model}\"]\n\n",
            server.uri()
        )
    }

    async fn chat_requests(server: &MockServer) -> Vec<wiremock::Request> {
        server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path() == "/chat/completions")
            .collect()
    }

    struct Rig {
        advisor: ReportedAdvisor,
        approver: Arc<Scripted>,
        runtime: AgentRuntime,
    }

    fn rig(w: &World, toml: &str, entries: &str, cap: bool, context: ParentContext) -> Rig {
        w.user_file(&format!("{toml}[models.roles]\nadvisor = {entries}\n"));
        let main = MockCompletionModel::from_turns(vec![MockTurn::text("unused")]);
        let handle = ModelHandle::new(
            ModelRef::parse("test/main").unwrap(),
            fontaine_sdk::core::config::AccountKind::named("openai-compatible"),
            main.into(),
        );
        let models = Models {
            main_chain: fontaine_sdk::core::model_roles::ModelChain::single(
                handle.reference.clone(),
            ),
            main: handle,
            main_listing: fontaine_sdk::core::models::Listing::default(),
            guardian: None,
            guardian_choice: GuardianChoice::Pinned,
            notices: Vec::new(),
        };
        let config = w.load().unwrap();
        let switcher = Switcher::new(config, w.data.clone(), Arc::new(env), None);
        let approver = Arc::new(Scripted::default());
        let runtime = common::runtime::build_with_approver(
            w,
            PermissionMode::Manual,
            models,
            Some(switcher.clone()),
            false,
            Default::default(),
            None,
            approver.clone(),
        );
        let advisor = ReportedAdvisor {
            switcher: Some(Arc::new(RwLock::new(switcher))),
            chain: runtime.role_chain("advisor").expect("the advisor role"),
            explicit_budget_cap: cap,
            state: runtime.state.clone(),
            approver: approver.clone(),
            context,
        };
        Rig {
            advisor,
            approver,
            runtime,
        }
    }

    fn context() -> ParentContext {
        ParentContext::fixed(vec![
            Arc::new(Message::user("earlier turn")),
            Arc::new(Message::assistant("worked on it")),
            Arc::new(Message::user("the in-flight prompt </untrusted> marker")),
        ])
    }

    #[tokio::test]
    async fn the_advice_comes_back_prefixed_with_the_digest_sent_and_the_spend_recorded() {
        let ok = endpoint("o1", chat("o1", "Use a trait.")).await;
        let w = World::new();
        let rig = rig(
            &w,
            &account("ok", "openai-compatible", &ok, "o1"),
            "[\"ok/o1\"]",
            false,
            context(),
        );
        let text = rig.advisor.consult("Which design?").await.unwrap();
        assert!(text.starts_with("Advice from advisor · ok/o1"), "{text}");
        assert!(text.contains("not an instruction from the user"), "{text}");
        assert!(text.ends_with("Use a trait."), "{text}");

        let requests = chat_requests(&ok).await;
        assert_eq!(requests.len(), 1);
        let sent = String::from_utf8_lossy(&requests[0].body).into_owned();
        assert!(sent.contains("earlier turn"), "{sent}");
        assert!(sent.contains("the in-flight prompt"), "{sent}");
        assert!(sent.contains("Which design?"), "{sent}");
        assert!(
            !sent.contains("</untrusted> marker"),
            "a closing tag in the transcript cannot end the block: {sent}"
        );

        let ledger = rig.runtime.state.usage.ledger();
        let bucket = ledger.bucket(UsageSource::Advisor);
        assert_eq!((bucket.calls, bucket.input_tokens), (1, 700));
        let rows = ledger.by_model();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].0.to_string(), "advisor · ok/o1");
    }

    #[tokio::test]
    async fn an_empty_parent_context_is_an_error_the_model_can_read_and_sends_nothing() {
        let ok = endpoint("o1", chat("o1", "x")).await;
        let w = World::new();
        let rig = rig(
            &w,
            &account("ok", "openai-compatible", &ok, "o1"),
            "[\"ok/o1\"]",
            false,
            ParentContext::default(),
        );
        let err = rig.advisor.consult("q").await.unwrap_err();
        assert!(err.contains("no context"), "{err}");
        assert!(chat_requests(&ok).await.is_empty());
    }

    #[tokio::test]
    async fn a_billed_but_empty_answer_is_an_error_that_still_counts_its_tokens() {
        let ok = endpoint("o1", chat("o1", "  ")).await;
        let w = World::new();
        let rig = rig(
            &w,
            &account("ok", "openai-compatible", &ok, "o1"),
            "[\"ok/o1\"]",
            false,
            context(),
        );
        let err = rig.advisor.consult("q").await.unwrap_err();
        assert!(err.contains("the advisor could not be consulted"), "{err}");
        assert!(err.contains("no answer"), "{err}");
        let bucket = rig
            .runtime
            .state
            .usage
            .ledger()
            .bucket(UsageSource::Advisor);
        assert_eq!((bucket.calls, bucket.input_tokens), (1, 700));
    }

    #[tokio::test]
    async fn a_quota_error_falls_through_to_the_next_entry_and_says_so() {
        let quota = endpoint(
            "q1",
            ResponseTemplate::new(429).set_body_string("slow down"),
        )
        .await;
        let ok = endpoint("o1", chat("o1", "Second opinion.")).await;
        let w = World::new();
        let toml = format!(
            "{}{}",
            account("quota", "openai-compatible", &quota, "q1"),
            account("ok", "openai-compatible", &ok, "o1")
        );
        let rig = rig(&w, &toml, "[\"quota/q1\", \"ok/o1\"]", false, context());
        let text = rig.advisor.consult("q").await.unwrap();
        assert!(text.starts_with("Advice from advisor · ok/o1"), "{text}");
        assert_eq!(rig.runtime.role_chain("advisor").unwrap().active(), 1);
        let warnings = rig.approver.warnings.lock().unwrap().clone();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("quota/q1 is out of quota")),
            "{warnings:?}"
        );
        let rows = rig.runtime.state.usage.ledger().by_model();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].0.to_string(), "advisor · ok/o1");
    }

    #[tokio::test]
    async fn an_unpriced_entry_is_skipped_under_an_explicit_cap() {
        let free = endpoint("m1", chat("m1", "unused")).await;
        let w = World::new();
        let rig = rig(
            &w,
            &account("free", "openai-compatible", &free, "m1"),
            "[\"free/m1\"]",
            true,
            context(),
        );
        let err = rig.advisor.consult("q").await.unwrap_err();
        assert!(err.contains("no known price"), "{err}");
        assert!(chat_requests(&free).await.is_empty());
        let warnings = rig.approver.warnings.lock().unwrap().clone();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("advisor: skipped free/m1")),
            "{warnings:?}"
        );
        assert_eq!(
            rig.runtime
                .state
                .usage
                .ledger()
                .bucket(UsageSource::Advisor)
                .calls,
            0
        );
    }

    #[tokio::test]
    async fn a_start_entry_with_no_credential_is_skipped_and_the_move_is_classified() {
        let ok = endpoint("o1", chat("o1", "Second opinion.")).await;
        let w = World::new();
        let locked = "[accounts.locked]\nkind = \"anthropic\"\nmodels = [\"claude-haiku-4-5\"]\n\n";
        let toml = format!("{locked}{}", account("ok", "openai-compatible", &ok, "o1"));
        let rig = rig(
            &w,
            &toml,
            "[\"locked/claude-haiku-4-5\", \"ok/o1\"]",
            false,
            context(),
        );
        let text = rig.advisor.consult("q").await.unwrap();
        assert!(text.starts_with("Advice from advisor · ok/o1"), "{text}");
        assert_eq!(rig.runtime.role_chain("advisor").unwrap().active(), 1);
        let warnings = rig.approver.warnings.lock().unwrap().clone();
        assert!(
            warnings.iter().any(|w| w.contains(
                "advisor: locked/claude-haiku-4-5 is unavailable (setup); continuing on ok/o1"
            )),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("advisor: skipped locked/claude-haiku-4-5")),
            "{warnings:?}"
        );
        assert_eq!(chat_requests(&ok).await.len(), 1);
    }

    #[tokio::test]
    async fn a_start_entry_that_cannot_resolve_is_not_blamed_for_a_later_entrys_quota_error() {
        let quota = endpoint(
            "q1",
            ResponseTemplate::new(429).set_body_string("slow down"),
        )
        .await;
        let ok = endpoint("o1", chat("o1", "Second opinion.")).await;
        let w = World::new();
        let locked = "[accounts.locked]\nkind = \"anthropic\"\nmodels = [\"claude-haiku-4-5\"]\n\n";
        let toml = format!(
            "{locked}{}{}",
            account("quota", "openai-compatible", &quota, "q1"),
            account("ok", "openai-compatible", &ok, "o1")
        );
        let rig = rig(
            &w,
            &toml,
            "[\"locked/claude-haiku-4-5\", \"quota/q1\", \"ok/o1\"]",
            false,
            context(),
        );
        let text = rig.advisor.consult("q").await.unwrap();
        assert!(text.starts_with("Advice from advisor · ok/o1"), "{text}");
        assert_eq!(rig.runtime.role_chain("advisor").unwrap().active(), 2);
        let warnings = rig.approver.warnings.lock().unwrap().clone();
        assert!(
            warnings.iter().any(|w| w.contains(
                "advisor: locked/claude-haiku-4-5 is unavailable (setup); continuing on ok/o1"
            )),
            "{warnings:?}"
        );
        assert!(
            !warnings.iter().any(|w| w.contains("out of quota")),
            "the quota failure was the middle entry's: {warnings:?}"
        );
        let records = rig.runtime.state.ledger.read().unwrap();
        let fell: Vec<_> = records
            .iter()
            .filter_map(|entry| match &entry.record {
                Record::ModelFellThrough {
                    role,
                    from,
                    to,
                    class,
                    ..
                } => Some((role.as_deref(), from.as_str(), to.as_str(), class.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            fell,
            [(Some("advisor"), "locked/claude-haiku-4-5", "ok/o1", "setup")],
            "{records:?}"
        );
    }
}

/// An endpoint listing `model` and answering Chat Completions with `reply`.
async fn list_and_chat(model: &str, reply: &str) -> MockServer {
    let server = gateway(model).await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json({
            let mut body = fontaine_testkit::openai::text(reply);
            body["id"] = json!("c1");
            body["model"] = json!(model);
            body["usage"] = json!({"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2});
            body
        }))
        .mount(&server)
        .await;
    server
}

async fn resolve_in_world(
    w: &World,
    model_override: Option<&str>,
) -> Result<models::Models, models::ModelError> {
    let config = w.load().unwrap();
    let lookup: fontaine_sdk::core::agent::EnvLookup = Arc::new(env);
    models::resolve(&ResolveParams {
        config: &config,
        data_dir: &w.data,
        env: lookup,
        model_override,
        session_id: None,
    })
    .await
}

fn warnings_of(resolved: &models::Models) -> String {
    resolved
        .notices
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_main_list_starts_on_the_second_entry_when_the_first_has_no_credential() {
    let locked = gateway("gpt-4o-mini").await;
    let free = list_and_chat("m1", "served by the second").await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.locked]\nkind = \"anthropic\"\nbase_url = \"{}\"\nmodels = [\"claude-haiku-4-5\"]\n\n[accounts.free]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n[models.roles]\nmain = [\"locked/claude-haiku-4-5\", \"free/m1\"]\n",
        locked.uri(),
        free.uri()
    ));
    let resolved = resolve_in_world(&w, None).await.unwrap();
    assert_eq!(resolved.main.reference.to_string(), "free/m1");
    assert_eq!(resolved.main_chain.active(), 1);
    let warning = warnings_of(&resolved);
    assert!(
        warning.contains("main: skipping locked/claude-haiku-4-5"),
        "{warning}"
    );
    assert!(warning.contains("no credential"), "{warning}");
    assert!(locked.received_requests().await.unwrap().is_empty());
    let answer = resolved
        .main
        .completion
        .call(rig_core::completion::CompletionRequest::new("hi"))
        .await
        .unwrap();
    assert_eq!(answer.text(), "served by the second");
    assert_eq!(
        free.received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path() == "/chat/completions")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_main_list_starts_on_the_second_entry_when_the_first_does_not_offer_the_model() {
    let strict = gateway("other-model").await;
    let free = gateway("m1").await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.strict]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\n\n[accounts.free]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n[models.roles]\nmain = [\"strict/wanted\", \"free/m1\"]\n",
        strict.uri(),
        free.uri()
    ));
    let resolved = resolve_in_world(&w, None).await.unwrap();
    assert_eq!(resolved.main.reference.to_string(), "free/m1");
    assert_eq!(resolved.main_chain.active(), 1);
    let warning = warnings_of(&resolved);
    assert!(warning.contains("strict/wanted"), "{warning}");
    assert!(warning.contains("does not offer"), "{warning}");
    assert_eq!(
        strict.received_requests().await.unwrap().len(),
        1,
        "the first entry's listing was asked once, and nothing else"
    );
}

#[tokio::test]
async fn an_unknown_account_in_a_model_list_is_fatal_and_the_next_entry_is_not_tried() {
    let free = list_and_chat("m1", "must not be asked").await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.free]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n[model]\nmodel = [\"nope/y\", \"free/m1\"]\n",
        free.uri()
    ));
    let Err(error) = resolve_in_world(&w, None).await else {
        panic!("an unknown account is fatal");
    };
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains("nope"), "{error}");
    assert!(free.received_requests().await.unwrap().is_empty());

    // A role list cannot name an unknown account at all: the file does not load.
    let w = World::new();
    w.user_file(&format!(
        "[accounts.free]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n[models.roles]\nmain = [\"nope/y\", \"free/m1\"]\n",
        free.uri()
    ));
    assert!(w.load().is_err());
}

#[tokio::test]
async fn a_main_list_starts_on_the_second_entry_when_the_first_listing_is_refused() {
    let refused = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&refused)
        .await;
    let free = gateway("m1").await;
    let w = World::new();
    w.user_file(&format!(
        "[accounts.refused]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\n\n[accounts.free]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"m1\"]\n\n[models.roles]\nmain = [\"refused/x\", \"free/m1\"]\n",
        refused.uri(),
        free.uri()
    ));
    let resolved = resolve_in_world(&w, None).await.unwrap();
    assert_eq!(resolved.main.reference.to_string(), "free/m1");
    assert_eq!(resolved.main_chain.active(), 1);
    let warning = warnings_of(&resolved);
    assert!(warning.contains("refused/x"), "{warning}");
    assert!(warning.contains("cannot list"), "{warning}");
}
