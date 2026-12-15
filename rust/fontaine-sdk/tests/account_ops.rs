//! The account operations behind the accounts screen, against a scratch config and data dir.

#[path = "core_common/mod.rs"]
mod common;

use std::collections::HashMap;
use std::ffi::OsString;

use common::World;
use fontaine_sdk::core::accounts::{self, AccountsError, NewAccount, SignInState};
use fontaine_sdk::core::config::{AccountKind, ConfigError};
use fontaine_sdk::core::credentials::{self, Credentials, OAuthTokens, StoredCredential};

fn new_account(name: &str, kind: &str, base_url: Option<&str>) -> NewAccount {
    NewAccount {
        name: name.to_string(),
        kind: AccountKind::named(kind),
        base_url: base_url.map(str::to_string),
    }
}

fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + use<> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |name| map.get(name).map(OsString::from)
}

fn tokens(email: Option<&str>) -> OAuthTokens {
    OAuthTokens {
        access: "at".into(),
        refresh: "rt".into(),
        expires_at: 4_000_000_000,
        extra: email
            .map(|e| [("email".to_string(), e.to_string())].into())
            .unwrap_or_default(),
    }
}

#[test]
fn names_are_checked_against_the_dialog_rule_and_the_existing_accounts() {
    let w = World::new();
    w.user_file("[accounts.work]\nkind = \"anthropic\"\n");
    let config = w.load().unwrap();
    assert!(accounts::check_name("", &config).is_err());
    assert!(accounts::check_name("a/b", &config).is_err());
    assert!(accounts::check_name("a b", &config).is_err());
    assert!(accounts::check_name("é", &config).is_err());
    assert!(
        accounts::check_name("work", &config)
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );
    for ok in ["home", "my-gateway_2", "X"] {
        accounts::check_name(ok, &config).unwrap();
    }
}

#[test]
fn build_runs_the_checks_the_loader_runs() {
    let w = World::new();
    let config = w.load().unwrap();
    let loader_error = {
        w.user_file("[accounts.gw]\nkind = \"openai-compatible\"\n");
        w.load().unwrap_err().to_string()
    };
    let built = accounts::build(&new_account("gw", "openai-compatible", None), &config);
    let message = built.unwrap_err().to_string();
    assert!(message.contains("accounts.gw.base_url"), "{message}");
    assert!(
        loader_error.contains("accounts.gw.base_url"),
        "{loader_error}"
    );
    assert!(message.contains("required"), "{message}");

    let account = accounts::build(
        &new_account(
            "gw",
            "openai-compatible",
            Some(" http://localhost:8080/v1 "),
        ),
        &config,
    )
    .unwrap();
    assert_eq!(
        account.base_url.as_deref(),
        Some("http://localhost:8080/v1")
    );
    assert_eq!(account.kind, AccountKind::named("openai-compatible"));
    assert!(account.api_key_env.is_none() && account.models.is_none());
}

#[test]
fn a_base_url_must_be_http_with_a_host() {
    let w = World::new();
    let config = w.load().unwrap();
    for bad in ["not a url", "ftp://host/x", "http://", "localhost:11434/x"] {
        assert!(
            accounts::build(&new_account("box", "ollama", Some(bad)), &config).is_err(),
            "{bad}"
        );
    }
    // Blank is the same as none for an optional URL.
    let account = accounts::build(&new_account("box", "ollama", Some("  ")), &config).unwrap();
    assert_eq!(account.base_url, None);
}

#[test]
fn add_writes_the_user_file_and_clears_a_credential_left_under_the_name() {
    let w = World::new();
    w.user_file("# mine\n[model]\nmodel = \"x/y\"\n");
    credentials::store(&w.data, "box", "sk-orphan").unwrap();
    credentials::store(&w.data, "other", "sk-other").unwrap();
    let config = w.load().unwrap();
    let user_file = w.config.join("config.toml");

    let account = accounts::add(
        &user_file,
        &w.data,
        &new_account("box", "ollama", Some("http://h:1")),
        &config,
    )
    .unwrap();
    assert_eq!(account.base_url.as_deref(), Some("http://h:1"));
    let text = std::fs::read_to_string(&user_file).unwrap();
    assert!(text.starts_with("# mine\n"), "{text}");
    assert!(text.contains("[accounts.box]\nkind = \"ollama\"\nbase_url = \"http://h:1\""));
    let stored = Credentials::load(&w.data).unwrap();
    assert!(stored.account("box").is_none(), "the orphan is gone");
    assert!(stored.account("other").is_some());
    assert!(w.load().unwrap().accounts.contains_key("box"));
}

#[test]
fn add_refuses_a_bad_account_without_writing() {
    let w = World::new();
    w.user_file("[accounts.work]\nkind = \"anthropic\"\n");
    let before = std::fs::read_to_string(w.config.join("config.toml")).unwrap();
    let config = w.load().unwrap();
    credentials::store(&w.data, "gw", "kept").unwrap();
    let err = accounts::add(
        &w.config.join("config.toml"),
        &w.data,
        &new_account("gw", "openai-compatible", None),
        &config,
    )
    .unwrap_err();
    assert!(matches!(err, AccountsError::Invalid(_)), "{err:?}");
    assert_eq!(
        std::fs::read_to_string(w.config.join("config.toml")).unwrap(),
        before
    );
    assert!(Credentials::load(&w.data).unwrap().account("gw").is_some());
}

#[test]
fn rows_say_what_each_account_authenticates_with() {
    let w = World::new();
    w.user_file(
        r#"
[accounts.stored]
kind = "anthropic"
[accounts.signed]
kind = "opencode-go"
[accounts.unsigned]
kind = "opencode-go"
base_url = "https://go.test"
[accounts.fromenv]
kind = "openai"
api_key_env = "SET_VAR"
[accounts.envunset]
kind = "openai"
api_key_env = "UNSET_VAR"
[accounts.keyless]
kind = "ollama"
[accounts.nokey]
kind = "gemini"
[accounts.switched]
kind = "anthropic"
"#,
    );
    credentials::store(&w.data, "stored", "sk").unwrap();
    credentials::store_oauth(&w.data, "signed", &tokens(Some("me@example.com"))).unwrap();
    // A sign-in left behind by a kind that has changed counts as nothing.
    credentials::store_oauth(&w.data, "switched", &tokens(None)).unwrap();
    let config = w.load().unwrap();
    let env = env_of(&[("SET_VAR", "v")]);
    let rows = accounts::rows(&config, &w.data, &env).unwrap();
    let state = |name: &str| rows.iter().find(|r| r.name == name).unwrap().state.clone();

    assert_eq!(state("stored"), SignInState::KeyStored);
    assert_eq!(
        state("signed"),
        SignInState::SignedIn {
            detail: Some("me@example.com".into())
        }
    );
    assert_eq!(state("unsigned"), SignInState::NotSignedIn);
    assert_eq!(
        state("fromenv"),
        SignInState::KeyFromEnv {
            var: "SET_VAR".into()
        }
    );
    assert_eq!(
        state("envunset"),
        SignInState::EnvUnset {
            var: "UNSET_VAR".into()
        }
    );
    assert_eq!(state("keyless"), SignInState::NoKeyNeeded);
    assert_eq!(state("nokey"), SignInState::NotSignedIn);
    assert_eq!(state("switched"), SignInState::NotSignedIn);

    let endpoint = |name: &str| {
        rows.iter()
            .find(|r| r.name == name)
            .unwrap()
            .endpoint
            .clone()
    };
    assert_eq!(endpoint("unsigned"), "https://go.test");
    assert_eq!(endpoint("signed"), "https://opencode.ai/inference/go");
    assert_eq!(endpoint("keyless"), "http://localhost:11434");
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
}

#[test]
fn rows_refuse_a_malformed_credentials_file() {
    let w = World::new();
    w.user_file("[accounts.a]\nkind = \"anthropic\"\n");
    std::fs::write(w.data.join("credentials.toml"), "[accounts.a\n").unwrap();
    let config = w.load().unwrap();
    let err = accounts::rows(&config, &w.data, &env_of(&[])).unwrap_err();
    assert!(matches!(err, ConfigError::Credentials { .. }), "{err:?}");
}

#[test]
fn log_out_removes_only_that_credential() {
    let w = World::new();
    accounts::store_key(&w.data, "a", "k1\n").unwrap();
    accounts::store_key(&w.data, "b", "k2").unwrap();
    assert!(accounts::log_out(&w.data, "a").unwrap());
    assert!(!accounts::log_out(&w.data, "a").unwrap());
    let stored = Credentials::load(&w.data).unwrap();
    assert!(stored.account("a").is_none());
    assert_eq!(
        stored.account("b"),
        Some(StoredCredential::ApiKey("k2".into()))
    );
}

#[test]
fn remove_deletes_the_account_and_its_credential() {
    let w = World::new();
    w.user_file("[accounts.a]\nkind = \"anthropic\"\n\n[accounts.b]\nkind = \"openai\"\n");
    accounts::store_key(&w.data, "a", "k1").unwrap();
    accounts::store_key(&w.data, "b", "k2").unwrap();
    accounts::remove(&w.config.join("config.toml"), &w.data, "a").unwrap();
    let config = w.load().unwrap();
    assert!(!config.accounts.contains_key("a") && config.accounts.contains_key("b"));
    let stored = Credentials::load(&w.data).unwrap();
    assert!(stored.account("a").is_none() && stored.account("b").is_some());
}

#[test]
fn remove_refuses_an_account_a_user_file_model_names() {
    for key in [
        "[model]\nmodel",
        "[guardian]\nmodel",
        "[guardian.composition]\nmodel",
        "[guardian.composition.reads.extra]\nmodel",
    ] {
        let w = World::new();
        w.user_file(&format!(
            "[accounts.a]\nkind = \"anthropic\"\n\n{key} = \"a/m\"\n"
        ));
        accounts::store_key(&w.data, "a", "k").unwrap();
        let file = w.config.join("config.toml");
        let err = accounts::remove(&file, &w.data, "a").unwrap_err();
        assert!(matches!(err, AccountsError::InSettings { .. }), "{err:?}");
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("[accounts.a]")
        );
        assert!(Credentials::load(&w.data).unwrap().account("a").is_some());
    }
}

#[test]
fn remove_refuses_an_account_a_role_a_list_or_an_agent_type_names() {
    for (extra, key) in [
        ("[model]\nmodel = [\"b/x\", \"a/m\"]\n", "[model] model"),
        (
            "[models.roles]\ncoding = [\"b/x\", \"a/m\"]\n",
            "[models.roles] coding",
        ),
        (
            "[agents.types.scout]\nmodel = \"a/m\"\n",
            "[agents.types.scout] model",
        ),
        (
            "[agents.types.scout]\nmodel = [\"b/x\", \"a/m\"]\n",
            "[agents.types.scout] model",
        ),
    ] {
        let w = World::new();
        w.user_file(&format!(
            "[accounts.a]\nkind = \"anthropic\"\n\n[accounts.b]\nkind = \"openai\"\n\n{extra}"
        ));
        let file = w.config.join("config.toml");
        let err = accounts::remove(&file, &w.data, "a").unwrap_err();
        assert!(
            matches!(&err, AccountsError::InSettings { key: found } if found == key),
            "{key}: {err:?}"
        );
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("[accounts.a]")
        );
    }
}

#[test]
fn removing_an_account_from_another_file_changes_nothing() {
    let w = World::new();
    w.user_file("[model]\nmodel = \"p/m\"\n");
    let overlay = w.cli_file("[accounts.p]\nkind = \"anthropic\"\n");
    let config = w.load_with_settings(&overlay).unwrap();
    assert!(config.accounts.contains_key("p"));
    accounts::store_key(&w.data, "p", "k").unwrap();
    let err = accounts::remove(&w.config.join("config.toml"), &w.data, "p").unwrap_err();
    assert!(matches!(err, AccountsError::NotInUserFile), "{err:?}");
    assert!(Credentials::load(&w.data).unwrap().account("p").is_some());
}

#[tokio::test]
async fn a_kind_without_a_sign_in_refuses_one() {
    let w = World::new();
    w.user_file("[accounts.a]\nkind = \"anthropic\"\n");
    let config = w.load().unwrap();
    let err = accounts::sign_in(
        "a",
        &config.accounts["a"],
        &w.data,
        &Default::default(),
        &|_| {},
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("no sign-in"), "{err}");
}

const WORK: &str = "# mine\n[accounts.work]\nkind = \"openai-compatible\"\nbase_url = \"http://one.example\"\n\n[model]\nmodel = \"work/m1\"\n\n[models.roles]\ncoding = [\"work/m2\"]\n";

#[test]
fn a_rename_moves_the_settings_and_the_stored_key() {
    let w = World::new();
    w.user_file(WORK);
    credentials::store(&w.data, "work", "sk-work").unwrap();
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let renamed = accounts::rename(&path, &w.data, "work", "home", &config, &[]).unwrap();
    assert_eq!(
        renamed.account.base_url.as_deref(),
        Some("http://one.example")
    );
    assert_eq!(renamed.rewritten.len(), 2, "{:?}", renamed.rewritten);
    assert!(renamed.old_entry_kept.is_none());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("[accounts.home]") && !text.contains("work"),
        "{text}"
    );
    let stored = Credentials::load(&w.data).unwrap();
    assert!(matches!(stored.account("home"), Some(StoredCredential::ApiKey(k)) if k == "sk-work"));
    assert!(stored.account("work").is_none());
    assert!(w.load().is_ok());
}

#[test]
fn a_rename_is_refused_for_a_taken_name_a_bad_name_and_a_foreign_definition() {
    let w = World::new();
    w.user_file(&format!("{WORK}\n[accounts.spare]\nkind = \"ollama\"\n"));
    credentials::store(&w.data, "spare", "sk-spare").unwrap();
    credentials::store(&w.data, "ghosted", "sk-ghost").unwrap();
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let before = std::fs::read_to_string(&path).unwrap();
    let err = |to: &str| accounts::rename(&path, &w.data, "work", to, &config, &[]).unwrap_err();
    assert!(matches!(err("ghosted"), AccountsError::NameTaken));
    assert!(matches!(err("spare"), AccountsError::Invalid(_)));
    assert!(matches!(err("a/b"), AccountsError::Invalid(_)));
    assert!(matches!(
        accounts::rename(&path, &w.data, "nope", "fresh", &config, &[]).unwrap_err(),
        AccountsError::NotInUserFile
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    // Another layer shadows `work`.
    let settings = w.root.join("overlay.toml");
    common::write(
        &settings,
        "[accounts.work]\nkind = \"openai-compatible\"\nbase_url = \"http://two.example\"\n",
    );
    let shadowed = w.load_with_settings(&settings).unwrap();
    assert!(matches!(
        accounts::rename(&path, &w.data, "work", "fresh", &shadowed, &[]).unwrap_err(),
        AccountsError::NotInUserFile
    ));
}

#[test]
fn a_rename_is_refused_while_another_layer_or_an_agent_file_names_the_account() {
    let w = World::new();
    w.user_file(
        "[accounts.work]\nkind = \"openai-compatible\"\nbase_url = \"http://one.example\"\n",
    );
    let settings = w.root.join("overlay.toml");
    common::write(
        &settings,
        "[model]\nmodel = \"work/m1\"\n\n[models.roles]\ncoding = [\"work/m2\"]\n",
    );
    let config = w.load_with_settings(&settings).unwrap();
    let path = w.config.join("config.toml");
    match accounts::rename(&path, &w.data, "work", "home", &config, &[]).unwrap_err() {
        AccountsError::Dangling { keys } => {
            assert!(keys.iter().any(|k| k == "[model] model"), "{keys:?}");
            assert!(
                keys.iter().any(|k| k == "[models.roles] coding"),
                "{keys:?}"
            );
        }
        other => panic!("{other:?}"),
    }

    let w = World::new();
    w.user_file(WORK);
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let agent = (w.config.join("agents/rev.md"), "work/m9".to_string());
    match accounts::rename(&path, &w.data, "work", "home", &config, &[agent]).unwrap_err() {
        AccountsError::Dangling { keys } => assert!(keys[0].contains("rev.md"), "{keys:?}"),
        other => panic!("{other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn a_failed_settings_write_leaves_the_key_under_the_old_name_only() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    w.user_file(WORK);
    credentials::store(&w.data, "work", "sk-work").unwrap();
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    // The lock file must exist before the directory stops taking new files.
    drop(fontaine_sdk::core::file_lock::lock(&path).unwrap());
    std::fs::set_permissions(&w.config, std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe = std::fs::write(w.config.join("probe"), "x");
    if probe.is_ok() {
        // Running as a user the mode does not bind (root): the failure cannot be produced.
        std::fs::set_permissions(&w.config, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let result = accounts::rename(&path, &w.data, "work", "home", &config, &[]);
    std::fs::set_permissions(&w.config, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), WORK);
    let stored = Credentials::load(&w.data).unwrap();
    assert!(stored.account("work").is_some());
    assert!(stored.account("home").is_none(), "the copy is cleaned up");
}

#[test]
fn changing_base_url_drops_the_key_first_and_an_unchanged_url_keeps_it() {
    let w = World::new();
    w.user_file(WORK);
    credentials::store(&w.data, "work", "sk-work").unwrap();
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let set = |url: Option<&str>| {
        accounts::set_field(
            &path,
            &w.data,
            "work",
            "base_url",
            url.map(toml_edit::Value::from),
            &config,
        )
    };
    set(Some(" http://one.example ")).unwrap();
    assert!(
        Credentials::load(&w.data)
            .unwrap()
            .account("work")
            .is_some()
    );

    // Refused: nothing is removed.
    assert!(set(Some("not a url")).is_err());
    assert!(set(None).is_err(), "openai-compatible requires a base_url");
    assert!(
        Credentials::load(&w.data)
            .unwrap()
            .account("work")
            .is_some()
    );

    let account = set(Some("http://two.example")).unwrap();
    assert_eq!(account.base_url.as_deref(), Some("http://two.example"));
    assert!(
        Credentials::load(&w.data)
            .unwrap()
            .account("work")
            .is_none()
    );
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("http://two.example")
    );
}

#[test]
fn other_keys_keep_the_credential_and_the_returned_account_is_the_files() {
    let w = World::new();
    w.user_file(WORK);
    credentials::store(&w.data, "work", "sk-work").unwrap();
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let account = accounts::set_field(
        &path,
        &w.data,
        "work",
        "api_key_env",
        Some("WORK_KEY".into()),
        &config,
    )
    .unwrap();
    assert_eq!(account.api_key_env.as_deref(), Some("WORK_KEY"));
    assert!(
        Credentials::load(&w.data)
            .unwrap()
            .account("work")
            .is_some()
    );
    let reloaded = w.load().unwrap();
    assert_eq!(reloaded.accounts["work"], account);

    // A key the kind does not accept is refused.
    assert!(matches!(
        accounts::set_field(
            &path,
            &w.data,
            "work",
            "cli_path",
            Some("/x".into()),
            &config
        ),
        Err(AccountsError::Invalid(_))
    ));
    assert!(matches!(
        accounts::set_field(
            &path,
            &w.data,
            "work",
            "nonsense",
            Some("x".into()),
            &config
        ),
        Err(AccountsError::Invalid(_))
    ));
    // Removing the key works.
    let account =
        accounts::set_field(&path, &w.data, "work", "api_key_env", None, &config).unwrap();
    assert_eq!(account.api_key_env, None);
}

fn pem_pair(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(Vec::new())
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let (cert_path, key_path) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key.serialize_pem()).unwrap();
    (cert_path, key_path)
}

#[test]
fn network_keys_that_would_not_load_next_launch_are_refused_and_write_nothing() {
    let w = World::new();
    w.user_file(WORK);
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let before = std::fs::read_to_string(&path).unwrap();
    let (cert, key) = pem_pair(&w.config);
    let set = |key: &str, value: &str| {
        accounts::set_field(
            &path,
            &w.data,
            "work",
            // The keys are `&'static` in the screen; a leaked literal is fine here.
            Box::leak(key.to_string().into_boxed_str()),
            Some(toml_edit::Value::from(value)),
            &config,
        )
    };
    let lone = set("client_cert", cert.to_str().unwrap()).unwrap_err();
    assert!(matches!(lone, AccountsError::Network { .. }), "{lone:?}");
    assert!(std::error::Error::source(&lone).is_some());
    assert!(matches!(
        set("client_key", key.to_str().unwrap()),
        Err(AccountsError::Network { .. })
    ));
    assert!(matches!(
        set("no_proxy", "localhost"),
        Err(AccountsError::Network { .. })
    ));
    assert!(matches!(
        set("ca_bundle", w.config.join("missing.pem").to_str().unwrap()),
        Err(AccountsError::Network { .. })
    ));
    let not_pem = w.config.join("not.pem");
    std::fs::write(&not_pem, "hello").unwrap();
    assert!(matches!(
        set("ca_bundle", not_pem.to_str().unwrap()),
        Err(AccountsError::Network { .. })
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    w.load().unwrap();
}

#[test]
fn a_client_certificate_and_its_key_are_saved_and_removed_in_one_request() {
    let w = World::new();
    w.user_file(WORK);
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let (cert, key) = pem_pair(&w.config);
    let pair = |c: &std::path::Path, k: &std::path::Path| {
        Some((
            c.to_str().unwrap().to_string(),
            k.to_str().unwrap().to_string(),
        ))
    };
    let before = std::fs::read_to_string(&path).unwrap();
    // A key that does not exist is refused whole: the certificate is not written either.
    let missing = w.config.join("missing.pem");
    assert!(accounts::set_client_identity(&path, "work", pair(&cert, &missing), &config).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    let account = accounts::set_client_identity(&path, "work", pair(&cert, &key), &config).unwrap();
    assert_eq!(account.client_cert, Some(cert));
    assert_eq!(account.client_key, Some(key));
    let reloaded = w.load().unwrap();
    assert_eq!(reloaded.accounts["work"], account);

    let account = accounts::set_client_identity(&path, "work", None, &reloaded).unwrap();
    assert_eq!((account.client_cert, account.client_key), (None, None));
    w.load().unwrap();
}

#[test]
fn models_and_tables_are_written_and_an_empty_list_is_refused() {
    let w = World::new();
    w.user_file(WORK);
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let account =
        accounts::set_models(&path, "work", Some(vec!["a".into(), "b".into()]), &config).unwrap();
    assert_eq!(account.models, Some(vec!["a".to_string(), "b".to_string()]));
    assert!(accounts::set_models(&path, "work", Some(vec![]), &config).is_err());
    let account = accounts::set_models(&path, "work", None, &config).unwrap();
    assert_eq!(account.models, None);

    let table = fontaine_sdk::core::account_fields::pairs_to_table(
        "wires",
        &[("m1".to_string(), "responses".to_string())],
    )
    .unwrap();
    assert!(accounts::set_table(&path, "work", "wires", table, &config).is_err());
}

#[test]
fn rename_in_config_rewrites_every_reference_shape_and_leaves_other_accounts_alone() {
    let w = World::new();
    w.user_file(
        "[accounts.work]\nkind = \"ollama\"\n\n[accounts.other]\nkind = \"ollama\"\n\n[model]\nmodel = [\"work/a\", \"other/work-x\"]\n\n[guardian]\nmodel = \"work/g\"\n\n[models.roles]\ncoding = [\"work/m\"]\n\n[agents.types.rev]\nmodel = \"work/z\"\n",
    );
    let mut config = w.load().unwrap();
    assert!(accounts::rename_in_config(&mut config, "work", "home"));
    assert!(config.accounts.contains_key("home") && !config.accounts.contains_key("work"));
    assert_eq!(
        config.model.as_ref().unwrap().entries(),
        ["home/a", "other/work-x"]
    );
    assert_eq!(config.guardian.model.as_deref(), Some("home/g"));
    assert_eq!(config.roles["coding"], ["home/m"]);
    assert_eq!(
        config.agents.types["rev"].model.as_ref().unwrap().entries(),
        ["home/z"]
    );
}

#[test]
fn the_detail_lists_the_keys_the_kind_accepts_and_where_the_account_is_used() {
    let w = World::new();
    w.user_file(WORK);
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let detail = accounts::detail(&config, &path, &w.data, &env_of(&[]), "work", &[]).unwrap();
    assert_eq!(detail.defined_in, accounts::DefinedIn::UserFile);
    assert!(detail.fields.iter().any(|f| f.key == "base_url" && f.set));
    assert!(!detail.fields.iter().any(|f| f.key == "cli_path"));
    assert!(
        detail.used_by.iter().any(|u| u == "[model] model"),
        "{:?}",
        detail.used_by
    );
}

const SCREEN_HOST: &str = "[accounts.or]\nkind = \"openrouter\"\n\n[guardian.composition]\npreset = \"screen\"\nmodel = \"or/screen\"\n";

fn or_env(name: &str) -> Option<OsString> {
    (name == "OR_KEY").then(|| OsString::from("sk-or"))
}

#[test]
fn an_edit_that_would_stop_the_next_launch_is_refused_and_writes_nothing() {
    let w = World::new();
    w.user_file(&SCREEN_HOST.replace(
        "kind = \"openrouter\"\n",
        "kind = \"openrouter\"\napi_key_env = \"OR_KEY\"\n",
    ));
    let config = w.load_from(&w.work, None, &or_env).unwrap();
    let path = w.config.join("config.toml");
    let before = std::fs::read_to_string(&path).unwrap();
    let err = accounts::set_field(
        &path,
        &w.data,
        "or",
        "base_url",
        Some(toml_edit::Value::from("http://gateway.example")),
        &config,
    )
    .unwrap_err();
    assert!(matches!(err, AccountsError::Invalid(_)), "{err:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    accounts::set_field(
        &path,
        &w.data,
        "or",
        "base_url",
        Some(toml_edit::Value::from("https://gateway.example")),
        &config,
    )
    .unwrap();
}

#[test]
fn a_base_url_change_that_drops_the_only_key_of_a_screen_account_is_refused() {
    let w = World::new();
    w.user_file(SCREEN_HOST);
    credentials::store(&w.data, "or", "sk-stored").unwrap();
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    let before = std::fs::read_to_string(&path).unwrap();
    let err = accounts::set_field(
        &path,
        &w.data,
        "or",
        "base_url",
        Some(toml_edit::Value::from("https://gateway.example")),
        &config,
    )
    .unwrap_err();
    assert!(matches!(err, AccountsError::Invalid(_)), "{err:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert!(Credentials::load(&w.data).unwrap().account("or").is_some());
}

#[test]
fn a_rename_after_the_session_saved_another_model_is_not_refused() {
    let w = World::new();
    w.user_file(
        "[accounts.work]\nkind = \"openai-compatible\"\nbase_url = \"http://one.example\"\n\n[model]\nmodel = \"work/a\"\n",
    );
    // The session's config still says work/a after `/model` saved another choice to the file.
    let config = w.load().unwrap();
    let path = w.config.join("config.toml");
    for model in ["work/b", "other/x"] {
        let text = std::fs::read_to_string(&path).unwrap();
        let current = if text.contains("work/a") {
            "work/a"
        } else {
            "work/b"
        };
        std::fs::write(&path, text.replace(current, model)).unwrap();
        let renamed = accounts::rename(&path, &w.data, "work", "home", &config, &[]);
        assert!(renamed.is_ok(), "{model}: {renamed:?}");
        std::fs::write(&path, text).unwrap();
    }
}

#[test]
fn a_rename_is_refused_when_a_higher_layer_names_the_account_by_another_reference() {
    let w = World::new();
    w.user_file(
        "[accounts.work]\nkind = \"openai-compatible\"\nbase_url = \"http://one.example\"\n\n[model]\nmodel = \"work/a\"\n",
    );
    let settings = w.root.join("overlay.toml");
    common::write(&settings, "[model]\nmodel = \"work/b\"\n");
    let config = w.load_with_settings(&settings).unwrap();
    let path = w.config.join("config.toml");
    match accounts::rename(&path, &w.data, "work", "home", &config, &[]).unwrap_err() {
        AccountsError::Dangling { keys } => {
            assert!(keys.iter().any(|k| k == "[model] model"), "{keys:?}")
        }
        other => panic!("{other:?}"),
    }
}
