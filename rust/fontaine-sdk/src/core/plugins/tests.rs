use super::components::{map_hook_matcher, parse_permissions};
use super::*;
use crate::core::mcp_json::expand_vars;
use crate::tools::error_chain::chain;

#[test]
fn a_plugin_error_keeps_its_cause_out_of_its_message() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(registry_path(dir.path())).unwrap();
    let error = read_registry(dir.path()).unwrap_err();
    let cause = std::error::Error::source(&error)
        .expect("the io error is the source")
        .to_string();
    assert!(!error.to_string().contains(&cause), "{error}");
    assert!(chain(&error).ends_with(&cause));

    let error = parse_catalog("nope", Path::new("catalog.json")).unwrap_err();
    let cause = std::error::Error::source(&error)
        .expect("the serde error is the source")
        .to_string();
    assert!(!error.to_string().contains(&cause), "{error}");
    let op = crate::core::plugin_ops::OpError::from(error);
    assert!(chain(&op).ends_with(&cause), "{}", chain(&op));
}

#[test]
fn short_pins_never_split_a_character() {
    assert_eq!(short_pin("a1b2c3d4"), "a1b2c3d");
    assert_eq!(short_pin("abc"), "abc");
    assert_eq!(short_pin(""), "");
    // Seven bytes is mid-character for a multibyte pin.
    assert_eq!(short_pin("éééé"), "ééé");
}

#[test]
fn plugin_and_marketplace_names_follow_the_alphabet() {
    for name in ["review", "team-tools", "A1", "1a", "a_b"] {
        assert!(valid_plugin_name(name), "{name}");
    }
    for name in ["", ".x", "-x", "a.b", "a__b", "a b", "a/b", "a:b"] {
        assert!(!valid_plugin_name(name), "{name}");
    }
}

#[test]
fn variable_expansion_and_unexpanded_warnings() {
    let project = Path::new("/work");
    let env = |name: &str| (name == "TOKEN").then(|| OsString::from("t0ken"));
    let ctx = PluginContext {
        project_root: project,
        env: &env,
    };
    let mut warnings = Vec::new();
    let mut env_vars = BTreeSet::new();
    let text = "${CLAUDE_PLUGIN_ROOT}/bin ${CLAUDE_PROJECT_DIR} ${TOKEN} ${MISSING}";
    let out = expand_vars(
        text,
        "p",
        Path::new("/cfg/p"),
        &ctx,
        &mut warnings,
        &mut env_vars,
    );
    assert_eq!(out, "/cfg/p/bin /work t0ken ${MISSING}");
    assert_eq!(warnings, vec!["plugin `p` leaves `${MISSING}` unexpanded"]);
    assert_eq!(
        env_vars,
        BTreeSet::from(["TOKEN".to_string(), "MISSING".to_string()])
    );
}

#[test]
fn hook_matchers_map_the_supported_subset() {
    let mut names = BTreeMap::new();
    names.insert("local".to_string(), "plugin_p_local".to_string());
    assert_eq!(
        map_hook_matcher("Bash", &names).unwrap(),
        Some(vec!["shell".to_string()])
    );
    assert_eq!(
        map_hook_matcher("Write|Edit", &names).unwrap(),
        Some(vec!["write".to_string(), "edit".to_string()])
    );
    assert_eq!(
        map_hook_matcher("mcp__gh__.*", &names).unwrap(),
        Some(vec!["mcp__gh__*".to_string()])
    );
    assert_eq!(
        map_hook_matcher("mcp__local__.*", &names).unwrap(),
        Some(vec!["mcp__plugin_p_local__*".to_string()])
    );
    assert!(map_hook_matcher("Bash.*", &names).unwrap().is_none());
    assert!(map_hook_matcher("MadeUp|Bash", &names).unwrap().is_none());
    assert!(map_hook_matcher("Bash(", &names).is_err());
}

#[test]
fn manifest_permission_keys_are_deny_side_only() {
    let path = Path::new("plugin.json");
    let allow = serde_json::json!({"permissions": {"allow": ["read"]}});
    assert!(parse_permissions(&allow, "p", path).is_err());
    let env = serde_json::json!({"guardian": {"environment": ["x"]}});
    assert!(parse_permissions(&env, "p", path).is_err());
    let ok = serde_json::json!({
        "permissions": {"deny": ["shell(git push *)"], "ask": ["read(.env)"]},
        "guardian": {"hard_deny": ["never push on Fridays"], "soft_deny": []}
    });
    let rules = parse_permissions(&ok, "p", path).unwrap();
    assert_eq!(rules.deny.len(), 1);
    assert_eq!(rules.ask.len(), 1);
    assert_eq!(rules.hard_deny, vec!["never push on Fridays"]);
    assert!(rules.soft_deny.is_empty());
    assert!(
        parse_permissions(
            &serde_json::json!({"permissions": {"deny": ["nope"]}}),
            "p",
            path
        )
        .is_err()
    );
}

#[test]
fn catalog_sources_refuse_unsupported_types() {
    let path = Path::new("marketplace.json");
    let catalog = parse_catalog(
        r#"{
            "name": "team",
            "plugins": [
                {"name": "a", "source": "./plugins/a"},
                {"name": "b", "source": {"source": "github", "repo": "o/r"}},
                {"name": "c", "source": {"source": "url", "url": "https://x/y.git", "ref": "main"}}
            ]
        }"#,
        path,
    )
    .unwrap();
    assert_eq!(catalog.plugins.len(), 3);
    assert!(matches!(catalog.plugins[0].source, CatalogSource::Path(_)));
    assert!(matches!(
        catalog.plugins[1].source,
        CatalogSource::Github { .. }
    ));
    assert!(matches!(
        catalog.plugins[2].source,
        CatalogSource::Url { .. }
    ));
    let bad = parse_catalog(
        r#"{"name": "team", "plugins": [{"name": "a", "source": {"source": "npm", "package": "x"}}]}"#,
        path,
    );
    assert!(bad.unwrap_err().to_string().contains("npm"));
}

#[test]
fn catalog_sources_refuse_option_like_git_values() {
    let path = Path::new("marketplace.json");
    for field in ["ref", "sha"] {
        let json = format!(
            r#"{{"name":"t","plugins":[{{"name":"a","source":{{"source":"github","repo":"o/r","{field}":"-x"}}}}]}}"#
        );
        assert!(parse_catalog(&json, path).is_err(), "{field}");
    }
    assert!(
        parse_catalog(
            r#"{"name":"t","plugins":[{"name":"a","source":{"source":"url","url":"-x"}}]}"#,
            path
        )
        .is_err()
    );
    assert!(parse_catalog(
        r#"{"name":"t","plugins":[{"name":"a","source":{"source":"github","repo":"o/r","ref":"main","sha":"a1b2c3"}}]}"#,
        path
    )
    .is_ok());
}

#[test]
fn content_hash_of_a_missing_directory_keeps_the_io_error() {
    use std::error::Error;
    let dir = tempfile::tempdir().unwrap();
    let e = content_hash(&dir.path().join("absent")).unwrap_err();
    let cause = e
        .source()
        .and_then(|s| s.downcast_ref::<std::io::Error>())
        .expect("the io error is the source");
    assert_eq!(cause.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn invalid_plugins_toml_keeps_the_toml_error() {
    let e = validate_plugins_toml("x =").unwrap_err();
    assert!(e.downcast_ref::<toml::de::Error>().is_some());
}

#[test]
fn content_hash_ignores_git_and_metadata() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/config"), "x").unwrap();
    std::fs::write(dir.path().join("catalog.json"), "a").unwrap();
    let first = content_hash(dir.path()).unwrap();
    std::fs::write(dir.path().join("catalog.json"), "b").unwrap();
    let second = content_hash(dir.path()).unwrap();
    assert_ne!(first, second);
    // Metadata-only change: the .git tree is excluded.
    std::fs::write(dir.path().join(".git/config"), "y").unwrap();
    assert_eq!(content_hash(dir.path()).unwrap(), second);
}

#[test]
fn the_registry_round_trips_and_validates_names() {
    let registry = Registry {
        marketplace: vec![MarketplaceEntry {
            name: "team".to_string(),
            url: "./team".to_string(),
            pin: "a1b2c3".to_string(),
            ..Default::default()
        }],
        plugin: vec![InstalledPlugin {
            name: "review".to_string(),
            marketplace: "team".to_string(),
            source: "./plugins/review".to_string(),
            pin: "d4e5f6".to_string(),
            enabled: true,
            ..Default::default()
        }],
    };
    let text = toml::to_string_pretty(&registry).unwrap();
    assert!(validate_plugins_toml(&text).is_ok());
    let bad = text.replace("name = \"review\"", "name = \"a__b\"");
    assert!(validate_plugins_toml(&bad).is_err());
}
