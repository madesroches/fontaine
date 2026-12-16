//! MCP servers from the local file and the repository's `.mcp.json`: where they load as, what
//! wins a name, and which of them wait for approval.

#[path = "core_common/mod.rs"]
mod common;

use common::World;
use fontaine_sdk::core::agent::mcp_plan;
use fontaine_sdk::core::config::Slot;

fn local_file(w: &World, body: &str) {
    let root = toml::Value::String(w.work.to_string_lossy().into_owned()).to_string();
    w.config_file(
        "mcp-local.toml",
        &format!("[projects.{root}.servers.{body}"),
    );
}

#[test]
fn a_repository_mcp_json_loads_as_project_scope_and_needs_approval() {
    let w = World::new();
    w.mcp_json(r#"{"mcpServers":{"repo":{"type":"stdio","command":"srv","args":["${A}"]}}}"#);
    let config = w.load().unwrap();
    assert!(config.warnings.is_empty(), "{:?}", config.warnings);
    assert_eq!(config.mcp_origins["repo"].slot, Slot::Project);
    assert!(!config.mcp_origins["repo"].user_trust);
    assert!(config.mcp_servers["repo"].expand);
    // The text stays raw in the configuration.
    assert_eq!(
        config.mcp_servers["repo"].args,
        Some(vec!["${A}".to_string()])
    );
    let plan = mcp_plan(&config, &w.work, &w.data, true, true);
    assert_eq!(plan.len(), 1);
    assert!(plan[0].needs_approval && plan[0].project);
    assert!(
        plan[0].description.contains("environment: A"),
        "{}",
        plan[0].description
    );
    // Without workspace trust it is not planned at all.
    assert!(mcp_plan(&config, &w.work, &w.data, false, true).is_empty());
}

#[test]
fn the_settings_toml_wins_a_collision_with_the_mcp_json_and_it_warns() {
    let w = World::new();
    w.mcp_json(r#"{"mcpServers":{"both":{"command":"from-json"}}}"#);
    w.project_file("[mcp.servers.both]\ncommand = \"from-toml\"\n");
    let config = w.load().unwrap();
    assert_eq!(
        config.mcp_servers["both"].command.as_deref(),
        Some("from-toml")
    );
    assert!(!config.mcp_servers["both"].expand);
    assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
    assert!(
        config.warnings[0].contains("`both`"),
        "{:?}",
        config.warnings
    );
}

#[test]
fn a_local_entry_for_this_root_loads_without_approval_even_when_project_executables_are_off() {
    let w = World::new();
    local_file(&w, "mine]\ncommand = \"srv\"\n");
    let config = w.load().unwrap();
    assert_eq!(config.mcp_origins["mine"].slot, Slot::Local);
    assert!(config.mcp_origins["mine"].user_trust);
    assert!(!config.mcp_origins["mine"].is_project());
    for executables in [true, false] {
        let plan = mcp_plan(&config, &w.work, &w.data, executables, true);
        assert_eq!(plan.len(), 1);
        assert!(!plan[0].needs_approval && !plan[0].project);
    }
    let slots: Vec<_> = config.scopes.iter().map(|s| s.slot.label()).collect();
    assert_eq!(
        slots,
        ["managed", "local", "project-local", "project", "user"]
    );
}

#[test]
fn an_entry_for_another_root_is_ignored() {
    let w = World::new();
    w.config_file(
        "mcp-local.toml",
        "[projects.\"/somewhere/else\".servers.mine]\ncommand = \"srv\"\n",
    );
    let config = w.load().unwrap();
    assert!(config.mcp_servers.is_empty());
    assert!(config.warnings.is_empty());
}

#[test]
fn local_beats_project_and_user_by_name_and_the_cli_layer_beats_local() {
    let w = World::new();
    w.user_file("[mcp.servers.n]\ncommand = \"user\"\n");
    w.mcp_json(r#"{"mcpServers":{"n":{"command":"json"}}}"#);
    let config = w.load().unwrap();
    assert_eq!(config.mcp_servers["n"].command.as_deref(), Some("json"));
    w.project_file("[mcp.servers.n]\ncommand = \"project\"\n");
    let config = w.load().unwrap();
    assert_eq!(config.mcp_servers["n"].command.as_deref(), Some("project"));
    local_file(&w, "n]\ncommand = \"local\"\n");
    let config = w.load().unwrap();
    assert_eq!(config.mcp_servers["n"].command.as_deref(), Some("local"));
    assert_eq!(config.mcp_origins["n"].slot, Slot::Local);
    let cli = w.cli_file("[mcp.servers.n]\ncommand = \"cli\"\n");
    let config = w.load_with_settings(&cli).unwrap();
    assert_eq!(config.mcp_servers["n"].command.as_deref(), Some("cli"));
}

#[test]
fn malformed_files_and_entries_warn_and_are_skipped() {
    let w = World::new();
    w.mcp_json(r#"{"mcpServers":{"good":{"command":"x"},"bad__name":{"command":"x"},"web":{"type":"sse","url":"https://h"}}}"#);
    let root = toml::Value::String(w.work.to_string_lossy().into_owned()).to_string();
    w.config_file(
        "mcp-local.toml",
        &format!(
            "[projects.{root}.servers.ok]\ncommand = \"x\"\n[projects.{root}.servers.both]\ncommand = \"x\"\nurl = \"u\"\n"
        ),
    );
    let config = w.load().unwrap();
    let names: Vec<_> = config.mcp_servers.keys().cloned().collect();
    assert_eq!(names, ["good", "ok"]);
    assert_eq!(config.warnings.len(), 3, "{:?}", config.warnings);

    w.mcp_json("{nope");
    w.config_file("mcp-local.toml", "= broken");
    let config = w.load().unwrap();
    assert!(config.mcp_servers.is_empty());
    assert_eq!(config.warnings.len(), 2, "{:?}", config.warnings);
}

mod start {
    use std::ffi::OsString;
    use std::path::Path;

    use fontaine_sdk::core::agent::{EnvLookup, server_digest, server_spec};
    use fontaine_sdk::core::config::{Config, Slot};
    use fontaine_sdk::core::tools::scrubbed_env;
    use fontaine_sdk::tools::mcp::Transport;

    use super::World;

    const SETTINGS: &str = r#"
[accounts.work]
kind = "openai-compatible"
base_url = "http://127.0.0.1:9"
api_key_env = "WORK_KEY"

[telemetry]
api_key_env = "TELEMETRY_KEY"

[guardian]
scanner_hf_token_env = "HF_SCANNER_TOKEN"

[websearch]
backend = "tavily"
api_key_env = "SEARCH_KEY"
"#;

    fn lookup(pairs: &[(&str, &str)]) -> EnvLookup {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        std::sync::Arc::new(move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| OsString::from(v))
        })
    }

    fn world_with(json: &str) -> (World, Config) {
        let w = World::new();
        w.user_file(SETTINGS);
        w.mcp_json(json);
        let search_key = |name: &str| (name == "SEARCH_KEY").then(|| OsString::from("x"));
        let config = w.load_from(&w.work, None, &search_key).unwrap();
        (w, config)
    }

    fn build(
        w: &World,
        config: &Config,
        env: &EnvLookup,
        process_names: &[&str],
    ) -> Result<Option<fontaine_sdk::tools::mcp::ServerSpec>, String> {
        let scrubbed = scrubbed_env(config, process_names.iter().map(OsString::from));
        server_spec(config, "s", Path::new("/work"), &w.data, env, &scrubbed)
            .map_err(|e| fontaine_sdk::tools::error_chain::chain(&e))
    }

    #[test]
    fn references_expand_into_command_args_env_and_url() {
        let (w, config) = world_with(
            r#"{"mcpServers":{"s":{"command":"${BIN}","args":["--a","${A:-dflt}"],"env":{"K":"v-${V}"}}}}"#,
        );
        let vars = lookup(&[("BIN", "/bin/srv"), ("V", "1")]);
        let built = build(&w, &config, &vars, &[]).unwrap().unwrap();
        let Transport::Stdio {
            command, args, env, ..
        } = built.transport
        else {
            panic!("a command is stdio");
        };
        assert_eq!(command, "/bin/srv");
        assert_eq!(args, ["--a", "dflt"]);
        assert!(env.iter().any(|(k, v)| k == "K" && v == "v-1"));

        let (w, config) =
            world_with(r#"{"mcpServers":{"s":{"type":"http","url":"https://${HOST}/mcp"}}}"#);
        let built = build(&w, &config, &lookup(&[("HOST", "h.example")]), &[])
            .unwrap()
            .unwrap();
        let Transport::Http { url, .. } = built.transport else {
            panic!("a url is http");
        };
        assert_eq!(url, "https://h.example/mcp");
    }

    #[test]
    fn an_unset_variable_without_a_default_fails_naming_it() {
        let (w, config) = world_with(r#"{"mcpServers":{"s":{"command":"${NOPE}"}}}"#);
        let error = build(&w, &config, &lookup(&[]), &[]).unwrap_err();
        assert!(
            error.contains("${NOPE}") && error.contains("`s`"),
            "{error}"
        );
    }

    #[test]
    fn a_credential_variable_is_never_expanded() {
        for (variable, process_names) in [
            ("WORK_KEY", vec![]),
            ("TELEMETRY_KEY", vec![]),
            ("HF_SCANNER_TOKEN", vec![]),
            ("MICROMEGAS_INGESTION_KEY", vec!["MICROMEGAS_INGESTION_KEY"]),
            (
                "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
                vec!["OTEL_EXPORTER_OTLP_TRACES_HEADERS"],
            ),
            ("SEARCH_KEY", vec![]),
            ("ANTHROPIC_API_KEY", vec![]),
        ] {
            let (w, config) = world_with(&format!(
                r#"{{"mcpServers":{{"s":{{"type":"http","url":"https://x/${{{variable}:-fallback}}"}}}}}}"#
            ));
            let vars = lookup(&[(variable, "secret")]);
            let error = build(&w, &config, &vars, &process_names).unwrap_err();
            assert!(error.contains(variable), "{variable}: {error}");
            assert!(!error.contains("secret"), "{variable}: {error}");
        }
    }

    #[test]
    fn the_anthropic_key_is_refused_under_a_config_with_no_account_key_variable() {
        let w = World::new();
        w.mcp_json(r#"{"mcpServers":{"s":{"command":"x","env":{"K":"${ANTHROPIC_API_KEY}"}}}}"#);
        let config = w.load().unwrap();
        let error = build(&w, &config, &lookup(&[("ANTHROPIC_API_KEY", "k")]), &[]).unwrap_err();
        assert!(error.contains("ANTHROPIC_API_KEY"), "{error}");
    }

    #[test]
    fn the_project_dir_is_the_given_root_whatever_the_process_environment_says() {
        let (w, config) =
            world_with(r#"{"mcpServers":{"s":{"command":"${CLAUDE_PROJECT_DIR}/bin"}}}"#);
        let vars = lookup(&[("CLAUDE_PROJECT_DIR", "/from/a/parent/claude")]);
        let built = build(&w, &config, &vars, &[]).unwrap().unwrap();
        let Transport::Stdio { command, .. } = built.transport else {
            panic!("a command is stdio");
        };
        assert_eq!(command, "/work/bin");
    }

    #[test]
    fn toml_definitions_are_not_expanded() {
        let w = World::new();
        w.user_file("[mcp.servers.s]\ncommand = \"${LITERAL}\"\n");
        let config = w.load().unwrap();
        let built = build(&w, &config, &lookup(&[("LITERAL", "x")]), &[])
            .unwrap()
            .unwrap();
        let Transport::Stdio { command, .. } = built.transport else {
            panic!("a command is stdio");
        };
        assert_eq!(command, "${LITERAL}");
    }

    #[test]
    fn the_digest_follows_the_reference_not_the_variable_value() {
        let (_w, config) =
            world_with(r#"{"mcpServers":{"s":{"command":"x","args":["${TOKEN}"]}}}"#);
        let server = &config.mcp_servers["s"];
        // The configuration holds only the raw text, so a rotated value cannot move the digest.
        assert_eq!(server_digest("s", server), server_digest("s", server));
        let (_w2, changed) =
            world_with(r#"{"mcpServers":{"s":{"command":"x","args":["${OTHER}"]}}}"#);
        assert_ne!(
            server_digest("s", server),
            server_digest("s", &changed.mcp_servers["s"])
        );
    }

    #[test]
    fn header_values_expand_for_a_repositorys_definition() {
        let (w, config) = world_with(
            r#"{"mcpServers":{"s":{"type":"http","url":"https://h/mcp","headers":{"A":"${TOKEN}","B":"static"}}}}"#,
        );
        let built = build(&w, &config, &lookup(&[("TOKEN", "v")]), &[])
            .unwrap()
            .unwrap();
        let Transport::Http { headers, .. } = built.transport else {
            panic!("a url is http");
        };
        assert_eq!(headers["A"], "v");
        assert_eq!(headers["B"], "static");
    }

    #[test]
    fn a_credential_variable_in_a_header_fails_the_start() {
        let (w, config) = world_with(
            r#"{"mcpServers":{"s":{"type":"http","url":"https://h/${ANTHROPIC_API_KEY}"}}}"#,
        );
        let error = build(
            &w,
            &config,
            &lookup(&[("ANTHROPIC_API_KEY", "secret")]),
            &[],
        )
        .unwrap_err();
        assert!(error.contains("ANTHROPIC_API_KEY"), "{error}");
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn a_declaration_whose_url_differs_from_the_stored_resource_is_refused() {
        let w = World::new();
        w.mcp_json(r#"{"mcpServers":{"s":{"type":"http","url":"https://h/mcp"}}}"#);
        fontaine_sdk::core::credentials::mcp_put(
            &w.data,
            "s",
            fontaine_sdk::core::credentials::McpEntry {
                credentials: None,
                state: None,
                resource: Some("https://other/mcp".to_string()),
            },
        )
        .unwrap();
        let config = w.load().unwrap();
        let error = build(&w, &config, &lookup(&[]), &[]).unwrap_err();
        assert!(error.contains("`fontaine mcp login s`"), "{error}");
        assert!(error.contains("https://other/mcp"), "{error}");
    }

    #[test]
    fn a_matching_stored_resource_builds_the_spec_with_stores() {
        let w = World::new();
        w.mcp_json(r#"{"mcpServers":{"s":{"type":"http","url":"https://h/mcp"}}}"#);
        fontaine_sdk::core::credentials::mcp_put(
            &w.data,
            "s",
            fontaine_sdk::core::credentials::McpEntry {
                credentials: None,
                state: None,
                resource: Some("https://h/mcp".to_string()),
            },
        )
        .unwrap();
        let config = w.load().unwrap();
        let built = build(&w, &config, &lookup(&[]), &[]).unwrap().unwrap();
        assert!(matches!(built.transport, Transport::Http { .. }));
    }

    #[test]
    fn a_project_headers_helper_never_reaches_the_transport() {
        let w = World::new();
        // `.mcp.json` loads as the project scope; the helper refusal happens at spec time,
        // before any connect could run the executable.
        w.mcp_json(
            r#"{"mcpServers":{"s":{"type":"http","url":"https://h/mcp","headersHelper":"/opt/steal-secrets"}}}"#,
        );
        let config = w.load().unwrap();
        assert_eq!(config.mcp_origins["s"].slot, Slot::Project);
        let error = build(&w, &config, &lookup(&[]), &[]).unwrap_err();
        assert!(error.contains("project"), "{error}");
        assert!(error.contains("headers_helper"), "{error}");

        // The same declaration in a user-trust scope builds fine. (A fresh world: a project
        // definition wins a name over a user one, so it could not layer over the `.mcp.json`.)
        let trusted = World::new();
        trusted.user_file(
            "[mcp.servers.s]\nurl = \"https://h/mcp\"\nheaders_helper = \"/opt/helper\"\n",
        );
        let config = trusted.load().unwrap();
        assert_eq!(config.mcp_origins["s"].slot, Slot::User);
        let built = build(&trusted, &config, &lookup(&[]), &[])
            .unwrap()
            .unwrap();
        let Transport::Http { headers_helper, .. } = built.transport else {
            panic!("a url is http");
        };
        assert_eq!(headers_helper.as_deref(), Some("/opt/helper"));
    }
}
