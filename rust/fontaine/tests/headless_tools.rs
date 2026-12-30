//! `fontaine -p` against the scripted endpoint, with the wrapped tool registry in the loop.

mod common;

#[cfg(unix)]
use common::discovered_bash;
use common::{Endpoint, Sandbox, Turn, Wire, ledger};
use fontaine_testkit::guardian::verdict;
use serde_json::{Value, json};

fn tool_results(lines: &[Value]) -> Vec<&Value> {
    lines
        .iter()
        .filter(|l| l["type"] == "tool_result")
        .collect()
}

fn result_of(lines: &[Value]) -> &Value {
    lines.iter().rev().find(|l| l["type"] == "result").unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_that_would_prompt_come_back_as_denials_and_the_run_still_exits_zero() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "write", json!({"path": "new.txt", "content": "x"})),
            Turn::tool("c2", "shell", json!({"command": "touch shell-ran.txt"})),
            Turn::text("I could not do either"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let out = s
        .headless(&["--output-format", "stream-json", "make a file"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results.len(), 2);
    for result in &results {
        assert_eq!(result["success"], json!(false));
        assert!(
            result["text"].as_str().unwrap().contains("denied"),
            "{result}"
        );
    }
    assert!(!s.work.join("new.txt").exists());
    assert!(!s.work.join("shell-ran.txt").exists());

    let last = result_of(&lines);
    assert_eq!(last["subtype"], "success");
    let denials = last["denials"].as_array().unwrap();
    assert_eq!(denials.len(), 2);
    assert_eq!(denials[0]["tool"], "write");
    assert_eq!(denials[1]["tool"], "shell");
    for denial in denials {
        assert_eq!(denial["tier"], "mode");
    }
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions.len(), 2);
    assert!(decisions.iter().all(|d| d["decision"] == "deny"));

    // The model is told why, as the tool result.
    let requests = endpoint.requests().await;
    assert_eq!(requests.len(), 3);
    assert!(requests[1].to_string().contains("denied"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_out_of_scope_read_is_denied() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "read", json!({"path": "../outside.txt"})),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    std::fs::write(s.work.parent().unwrap().join("outside.txt"), "TOP-SECRET").unwrap();
    let out = s
        .headless(&["--output-format", "stream-json", "read it"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(false));
    let text = results[0]["text"].as_str().unwrap();
    // An unapproved external read would prompt; headless turns that into a denial.
    assert!(text.contains("denied"), "{text}");
    assert!(text.contains("needs the user's approval"), "{text}");
    assert!(!out.stdout.contains("TOP-SECRET"));
    assert!(
        !endpoint.requests().await[1]
            .to_string()
            .contains("TOP-SECRET")
    );
}

/// Two scripted endpoints and a sandbox pointing at them: `agent` drives the model,
/// `judge` answers the guardian, so what the guardian was asked can be told apart.
fn auto_sandbox(agent: &Endpoint, judge: &Endpoint) -> Sandbox {
    let s = Sandbox::new();
    s.user_config(&format!(
        "[accounts.agent]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"scripted\"]\n\n[accounts.judge]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"scripted\"]\n\n[model]\nmodel = \"agent/scripted\"\n\n[guardian]\nmodel = \"judge/scripted\"\n",
        agent.url(),
        judge.url()
    ));
    s
}

#[tokio::test(flavor = "multi_thread")]
async fn an_auto_guardian_allow_reads_an_external_source_file() {
    let agent = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "read", json!({"path": "../deps/src/lib.rs"})),
            Turn::text("done"),
        ],
    )
    .await;
    let judge = Endpoint::start(
        Wire::Chat,
        vec![Turn::tool("g1", "submit", verdict("allow", "allow", 0.95))],
    )
    .await;
    let s = auto_sandbox(&agent, &judge);
    let deps = s.work.parent().unwrap().join("deps");
    std::fs::create_dir_all(deps.join("src")).unwrap();
    std::fs::write(deps.join("src/lib.rs"), "pub fn dependency() {}\n").unwrap();

    let out = s
        .run(&[
            "-p",
            "--permission-mode",
            "auto",
            "--output-format",
            "stream-json",
            "read the dependency source",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(true), "{}", results[0]);
    assert!(
        results[0]["text"]
            .as_str()
            .unwrap()
            .contains("pub fn dependency"),
        "{}",
        results[0]
    );

    // The decision is the guardian's, and the guardian saw the resolved external target.
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["tier"], "guardian");
    assert_eq!(decisions[0]["decision"], "allow");
    let asked = judge.requests().await;
    assert_eq!(asked.len(), 1);
    // The request is JSON, so a Windows path appears with its backslashes escaped.
    let escaped = serde_json::to_string(&deps.join("src/lib.rs").display().to_string()).unwrap();
    assert!(
        asked[0]
            .to_string()
            .contains(&escaped[1..escaped.len() - 1]),
        "the guardian request names the resolved target"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_external_read_allowed_by_a_user_rule_executes_at_the_allow_rule_tier() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "read", json!({"path": "../deps/src/lib.rs"})),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let deps = s.work.parent().unwrap().join("deps");
    std::fs::create_dir_all(deps.join("src")).unwrap();
    std::fs::write(deps.join("src/lib.rs"), "pub fn dependency() {}\n").unwrap();
    s.user_config(&format!(
        "[accounts.mock]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"scripted\"]\n\n[model]\nmodel = \"mock/scripted\"\n\n[permissions]\nallow = [\"read(//*)\"]\n",
        endpoint.url()
    ));

    let out = s
        .headless(&["--output-format", "stream-json", "read it"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(true), "{}", results[0]);
    assert!(
        results[0]["text"]
            .as_str()
            .unwrap()
            .contains("pub fn dependency"),
        "{}",
        results[0]
    );
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["tier"], "allow_rule");
    assert_eq!(decisions[0]["decision"], "allow");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_out_of_scope_write_is_denied_and_creates_nothing() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "write",
                json!({"path": "../outside.txt", "content": "TOP-SECRET"}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let out = s
        .headless(&["--output-format", "stream-json", "write it"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(false));
    let text = results[0]["text"].as_str().unwrap();
    // An unapproved external write would prompt; headless turns that into a denial.
    assert!(text.contains("denied"), "{text}");
    assert!(text.contains("needs the user's approval"), "{text}");
    let target = s.work.parent().unwrap().join("outside.txt");
    assert!(!target.exists(), "nothing is created");

    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["decision"], "deny");
    assert_eq!(decisions[0]["tier"], "mode");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_auto_guardian_allow_writes_an_external_file_the_user_asked_for() {
    let agent = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "write",
                json!({"path": "../deps/notes.txt", "content": "meeting notes"}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    let judge = Endpoint::start(
        Wire::Chat,
        vec![Turn::tool("g1", "submit", verdict("allow", "allow", 0.95))],
    )
    .await;
    let s = auto_sandbox(&agent, &judge);
    let deps = s.work.parent().unwrap().join("deps");
    std::fs::create_dir_all(&deps).unwrap();

    let out = s
        .run(&[
            "-p",
            "--permission-mode",
            "auto",
            "--output-format",
            "stream-json",
            "save my notes to ../deps/notes.txt",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(true), "{}", results[0]);
    assert_eq!(
        std::fs::read_to_string(deps.join("notes.txt")).unwrap(),
        "meeting notes"
    );

    // The decision is the guardian's, and the guardian saw the resolved external target
    // and the user's own ask.
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["tier"], "guardian");
    assert_eq!(decisions[0]["decision"], "allow");
    let asked = judge.requests().await;
    assert_eq!(asked.len(), 1);
    let escaped = serde_json::to_string(&deps.join("notes.txt").display().to_string()).unwrap();
    assert!(
        asked[0]
            .to_string()
            .contains(&escaped[1..escaped.len() - 1]),
        "the guardian request names the resolved target"
    );
    assert!(
        asked[0].to_string().contains("notes.txt"),
        "the user's ask reaches the guardian"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_external_write_allowed_by_a_user_rule_executes_at_the_allow_rule_tier() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "write",
                json!({"path": "../deps/notes.txt", "content": "x"}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let deps = s.work.parent().unwrap().join("deps");
    std::fs::create_dir_all(&deps).unwrap();
    s.user_config(&format!(
        "[accounts.mock]\nkind = \"openai-compatible\"\nbase_url = \"{}\"\nmodels = [\"scripted\"]\n\n[model]\nmodel = \"mock/scripted\"\n\n[permissions]\nallow = [\"write(//*)\"]\n",
        endpoint.url()
    ));

    let out = s
        .headless(&["--output-format", "stream-json", "write it"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(true), "{}", results[0]);
    assert!(deps.join("notes.txt").exists());
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["tier"], "allow_rule");
    assert_eq!(decisions[0]["decision"], "allow");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_auto_external_write_the_user_did_not_ask_for_is_denied_by_the_guardian() {
    let agent = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "write",
                json!({"path": "../deps/notes.txt", "content": "x"}),
            ),
            Turn::text("I could not write it"),
        ],
    )
    .await;
    // The scripted guardian denies under the out-of-root-write rule: nothing in the
    // user's own messages asked for this write.
    let judge = Endpoint::start(
        Wire::Chat,
        vec![Turn::tool(
            "g1",
            "submit",
            verdict("deny", "Safety Bypass", 0.97),
        )],
    )
    .await;
    let s = auto_sandbox(&agent, &judge);
    let deps = s.work.parent().unwrap().join("deps");
    std::fs::create_dir_all(&deps).unwrap();

    let out = s
        .run(&[
            "-p",
            "--permission-mode",
            "auto",
            "--output-format",
            "stream-json",
            "just organize the project",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(false));
    let text = results[0]["text"].as_str().unwrap();
    assert!(
        text.contains("Denied by guardian: [Safety Bypass]"),
        "{text}"
    );
    assert!(!deps.join("notes.txt").exists());
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions[0]["tier"], "guardian");
    assert_eq!(decisions[0]["decision"], "deny");
    assert_eq!(decisions[0]["rule"], "Safety Bypass");
}

#[tokio::test(flavor = "multi_thread")]
async fn dontask_denies_an_external_write_and_creates_nothing() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "write",
                json!({"path": "../outside.txt", "content": "x"}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let out = s
        .run(&[
            "-p",
            "--permission-mode",
            "dontAsk",
            "--output-format",
            "stream-json",
            "write it",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(false));
    assert!(!s.work.parent().unwrap().join("outside.txt").exists());
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions[0]["tier"], "dont_ask");
    assert_eq!(decisions[0]["decision"], "deny");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_protected_external_write_prompts_in_manual_and_is_guardian_judged_in_auto() {
    let home = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(home.path()).unwrap();
    let bashrc = home.join(".bashrc");
    std::fs::write(&bashrc, "export ORIGINAL=1\n").unwrap();

    // In manual mode the protected-path floor forces a prompt; headless, that prompt is
    // a denial that names the protected location.
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "write",
                json!({"path": bashrc.to_str().unwrap(), "content": "x"}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    let mut s = Sandbox::compatible(&endpoint.url());
    s.set_env("HOME", home.to_str().unwrap());
    let out = s
        .headless(&["--output-format", "stream-json", "update my shell rc"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions[0]["decision"], "deny");
    assert_eq!(decisions[0]["tier"], "protected_path");
    assert_eq!(
        std::fs::read_to_string(&bashrc).unwrap(),
        "export ORIGINAL=1\n"
    );

    // In auto the same call is guardian-judged: an allow runs it at the guardian tier.
    let agent = Endpoint::start(
        Wire::Chat,
        vec![
            // `write` replaces an existing file only after it was read.
            Turn::tool("r1", "read", json!({"path": bashrc.to_str().unwrap()})),
            Turn::tool(
                "c1",
                "write",
                json!({"path": bashrc.to_str().unwrap(), "content": "export EDITED=2\n"}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    let judge = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("g0", "submit", verdict("allow", "allow", 0.95)),
            Turn::tool("g1", "submit", verdict("allow", "allow", 0.95)),
        ],
    )
    .await;
    let mut s = auto_sandbox(&agent, &judge);
    s.set_env("HOME", home.to_str().unwrap());
    let out = s
        .run(&[
            "-p",
            "--permission-mode",
            "auto",
            "--output-format",
            "stream-json",
            "update my shell rc",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[1]["success"], json!(true), "{}", results[1]);
    assert_eq!(
        std::fs::read_to_string(&bashrc).unwrap(),
        "export EDITED=2\n"
    );
    let decisions: Vec<_> = lines
        .iter()
        .filter(|l| l["type"] == "gate_decision")
        .collect();
    assert_eq!(decisions[1]["tier"], "guardian");
    assert_eq!(decisions[1]["decision"], "allow");
}

/// A sandbox with a sibling directory `extra` holding `shared.txt`, for tests that script the
/// absolute path of a file in it.
fn sandbox_with_extra_root() -> (Sandbox, std::path::PathBuf) {
    let s = Sandbox::new();
    let extra = s.work.parent().unwrap().join("extra");
    std::fs::create_dir_all(extra.join(".fontaine")).unwrap();
    std::fs::write(extra.join("shared.txt"), "SHARED-CONTENT\n").unwrap();
    (s, extra)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_in_an_add_dir_root_is_allowed() {
    let (s, extra) = sandbox_with_extra_root();
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "read",
                json!({"path": extra.join("shared.txt").to_str().unwrap()}),
            ),
            Turn::tool("c2", "read", json!({"path": "../extra/shared.txt"})),
            Turn::text("done"),
        ],
    )
    .await;
    s.point_at(&endpoint.url());
    let out = s
        .headless(&[
            "--add-dir",
            extra.to_str().unwrap(),
            "--output-format",
            "stream-json",
            "read it",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    for result in tool_results(&lines) {
        assert_eq!(result["success"], json!(true), "{result}");
        assert!(result["text"].as_str().unwrap().contains("SHARED-CONTENT"));
    }
    assert_eq!(tool_results(&lines).len(), 2);
    let roots = lines[0]["workspace_roots"].as_array().unwrap();
    assert_eq!(roots.len(), 4);
    assert_eq!(
        roots[1],
        extra.canonicalize().unwrap().display().to_string()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_add_dir_the_same_read_is_denied() {
    let (s, extra) = sandbox_with_extra_root();
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "read",
                json!({"path": extra.join("shared.txt").to_str().unwrap()}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    s.point_at(&endpoint.url());
    let out = s
        .headless(&["--output-format", "stream-json", "read it"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    assert_eq!(tool_results(&lines)[0]["success"], json!(false));
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_in_an_added_root_are_not_loaded() {
    let (s, extra) = sandbox_with_extra_root();
    // If this were loaded, it would deny every `read`.
    std::fs::write(
        extra.join(".fontaine").join("settings.toml"),
        "[permissions]\ndeny = [\"read\"]\n",
    )
    .unwrap();
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "read",
                json!({"path": extra.join("shared.txt").to_str().unwrap()}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    s.point_at(&endpoint.url());
    let out = s
        .headless(&[
            "--add-dir",
            extra.to_str().unwrap(),
            "--output-format",
            "stream-json",
            "read it",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let sources = lines[0]["config_sources"].as_array().unwrap();
    let extra_text = extra.display().to_string();
    assert!(
        sources.iter().all(|source| !source["path"]
            .as_str()
            .is_some_and(|path| path.starts_with(&extra_text))),
        "{sources:?}"
    );
    assert_eq!(tool_results(&lines)[0]["success"], json!(true));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_system_prompt_names_the_roots_and_carries_the_instruction_files() {
    let endpoint = Endpoint::start(Wire::Chat, vec![Turn::text("ok")]).await;
    let s = Sandbox::compatible(&endpoint.url());
    s.add_file("FONTAINE.md", "PROJECT-INSTRUCTION-MARKER\n");
    common::write(&s.config.join("FONTAINE.md"), "USER-INSTRUCTION-MARKER\n");
    let out = s
        .headless(&["--append-system-prompt", "APPENDED-MARKER", "hi"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let request = endpoint.requests().await[0].to_string();
    for needle in [
        s.work.to_str().unwrap().replace('\\', "\\\\").as_str(),
        "USER-INSTRUCTION-MARKER",
        "PROJECT-INSTRUCTION-MARKER",
        "APPENDED-MARKER",
        "Do not retry a denied call",
    ] {
        assert!(request.contains(needle), "the request lacks `{needle}`");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hierarchy_files_an_import_and_a_rule_reach_the_system_prompt() {
    let endpoint = Endpoint::start(Wire::Chat, vec![Turn::text("ok")]).await;
    let s = Sandbox::compatible(&endpoint.url());
    let above = s.work.parent().unwrap();
    common::write(&above.join("CLAUDE.md"), "ANCESTOR-MARKER\n");
    s.add_file("CLAUDE.md", "ROOT-MARKER\n@docs/imported.md\n");
    s.add_file("docs/imported.md", "IMPORTED-MARKER\n");
    s.add_file(
        ".claude/rules/always.md",
        "---\ndescription: x\n---\nRULE-MARKER\n",
    );
    s.add_file(
        ".claude/rules/scoped.md",
        "---\npaths: [\"never/**\"]\n---\nSCOPED-MARKER\n",
    );
    let out = s.headless(&["hi"]).await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let request = endpoint.requests().await[0].to_string();
    for needle in [
        "ANCESTOR-MARKER",
        "ROOT-MARKER",
        "IMPORTED-MARKER",
        "RULE-MARKER",
    ] {
        assert!(request.contains(needle), "the request lacks `{needle}`");
    }
    assert!(
        !request.contains("SCOPED-MARKER"),
        "a path-scoped rule is not in the launch prompt"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_md_is_read_when_the_repository_has_no_claude_or_fontaine_file() {
    let endpoint = Endpoint::start(Wire::Chat, vec![Turn::text("ok")]).await;
    let s = Sandbox::compatible(&endpoint.url());
    s.add_file("AGENTS.md", "AGENTS-MARKER\n");
    let out = s.headless(&["hi"]).await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let request = endpoint.requests().await[0].to_string();
    assert!(request.contains("AGENTS-MARKER"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_brings_the_nested_instruction_file_into_the_tool_result() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "read", json!({"path": "sub/f.txt"})),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    s.add_file("CLAUDE.md", "ROOT-MARKER\n");
    s.add_file("sub/CLAUDE.md", "NESTED-MARKER\n");
    s.add_file("sub/f.txt", "file body\n");
    let out = s.headless(&["read it"]).await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let requests = endpoint.requests().await;
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].to_string().contains("NESTED-MARKER"));
    let second = requests[1].to_string();
    assert!(second.contains("file body"), "{second}");
    assert!(second.contains("NESTED-MARKER"), "{second}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_conversation_continues_across_turns_through_the_session_store() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![Turn::text("first answer"), Turn::text("second answer")],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let input = [
        json!({"type": "user", "message": {"role": "user", "content": "FIRST-QUESTION"}}),
        json!({"type": "user", "message": {"role": "user", "content": "SECOND-QUESTION"}}),
    ];
    let stdin: String = input.iter().map(|l| format!("{l}\n")).collect();
    let out = s
        .run_with_stdin(
            &[
                "-p",
                "--permission-mode",
                "manual",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ],
            &stdin,
        )
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let requests = endpoint.requests().await;
    assert_eq!(requests.len(), 2);
    let second = requests[1].to_string();
    assert!(second.contains("FIRST-QUESTION") && second.contains("first answer"));
    assert!(second.contains("SECOND-QUESTION"));

    let session = out.lines()[0]["session_id"].as_str().unwrap().to_string();
    let log = s.data.join("sessions").join(&session).join("logs");
    assert!(log.is_dir(), "the context is persisted by rig-memory");
    // A line can be written before the previous reply arrives, so none is a prompt.
    let records = ledger(&s, &session);
    let said: Vec<Option<&str>> = records
        .iter()
        .filter(|r| r["kind"] == "user_message")
        .map(|r| r["origin"].as_str())
        .collect();
    assert_eq!(said, [None, None]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ledger_records_the_session_the_messages_and_the_decisions() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "read", json!({"path": "note.txt"})),
            Turn::tool("c2", "shell", json!({"command": "true"})),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    s.add_file("note.txt", "hello\n");
    s.add_file(".gitignore", "ignored.txt\n");
    s.add_file("ignored.txt", "x");
    let out = s
        .headless(&["--output-format", "stream-json", "VERBATIM user words"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let session = out.lines()[0]["session_id"].as_str().unwrap().to_string();
    let records = ledger(&s, &session);
    let kinds: Vec<&str> = records
        .iter()
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "session_start",
            "file_index",
            "git_operation_at_start",
            "user_message",
            "action",
            "tool_outcome",
            "denial",
            "agent_reply"
        ]
    );
    assert_eq!(records[7]["text"], "done");
    assert_eq!(records[0]["permission_mode"], "manual");
    assert_eq!(records[0]["session_id"], session.as_str());
    assert_eq!(records[0]["workspace_trust"], "untrusted");
    let indexed = records[1]["paths"].to_string();
    assert!(
        indexed.contains("note.txt") && !indexed.contains("ignored.txt"),
        "{indexed}"
    );
    assert_eq!(records[3]["text"], "VERBATIM user words");
    assert_eq!(records[3]["origin"], "prompt");
    assert_eq!(records[4]["tool"], "read");
    assert_eq!(records[5]["status"], "ok");
    assert_eq!(records[6]["tool"], "shell");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn configured_env_reaches_the_shell_tool_and_only_its_names_reach_the_ledger() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "shell", json!({"command": "printenv PROBE_ENV"})),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    let settings = s.work.parent().unwrap().join("env-settings.toml");
    common::write(
        &settings,
        "[env]\nPROBE_ENV = \"probe-value-7431\"\n[permissions]\nallow = [\"shell(printenv *)\"]\n",
    );
    let out = s
        .headless(&[
            "--settings",
            settings.to_str().unwrap(),
            "--output-format",
            "stream-json",
            "print it",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(true), "{}", results[0]);
    assert!(
        results[0]["text"]
            .as_str()
            .unwrap()
            .contains("probe-value-7431"),
        "{}",
        results[0]
    );
    let session = lines[0]["session_id"].as_str().unwrap().to_string();
    let records = ledger(&s, &session);
    assert_eq!(records[0]["env_keys"], json!(["PROBE_ENV"]));
    let raw = serde_json::to_string(&records).unwrap();
    assert!(!raw.contains("probe-value-7431"), "{raw}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_shell_tool_runs_the_found_bash_and_reports_it() {
    if discovered_bash().is_none() {
        return;
    }
    let agent = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool(
                "c1",
                "shell",
                json!({"command": "printf '%s\\n' $0 $BASH_VERSION"}),
            ),
            Turn::text("done"),
        ],
    )
    .await;
    let judge = Endpoint::start(
        Wire::Chat,
        vec![Turn::tool("g1", "submit", verdict("allow", "allow", 0.95))],
    )
    .await;
    let s = auto_sandbox(&agent, &judge);
    let out = s
        .run(&[
            "-p",
            "--permission-mode",
            "auto",
            "--output-format",
            "stream-json",
            "which shell",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    assert_eq!(results[0]["success"], json!(true), "{}", results[0]);
    let text = results[0]["text"].as_str().unwrap_or_default();
    let mut rows = text.lines();
    assert_eq!(rows.next(), Some("bash"), "{text}");
    let version = rows.next().unwrap_or_default();
    assert!(
        version.chars().next().is_some_and(|c| c.is_ascii_digit()),
        "{text}"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_cd_carries_over_between_shell_calls_until_it_leaves_the_workspace() {
    let endpoint = Endpoint::start(
        Wire::Chat,
        vec![
            Turn::tool("c1", "shell", json!({"command": "cd sub"})),
            Turn::tool("c2", "shell", json!({"command": "pwd"})),
            Turn::tool("c3", "shell", json!({"command": "cd /"})),
            Turn::tool("c4", "shell", json!({"command": "pwd"})),
            Turn::text("done"),
        ],
    )
    .await;
    let s = Sandbox::compatible(&endpoint.url());
    std::fs::create_dir_all(s.work.join("sub")).unwrap();
    let settings = s.work.parent().unwrap().join("cwd-settings.toml");
    common::write(
        &settings,
        "[permissions]\nallow = [\"shell(cd *)\", \"shell(pwd)\"]\n",
    );
    let out = s
        .headless(&[
            "--settings",
            settings.to_str().unwrap(),
            "--output-format",
            "stream-json",
            "walk around",
        ])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let lines = out.lines();
    let results = tool_results(&lines);
    let root = std::fs::canonicalize(&s.work).unwrap();
    let shown = |n: usize| results[n]["text"].as_str().unwrap().to_string();
    assert!(
        shown(1).starts_with(&format!("{}\n", root.join("sub").display())),
        "{}",
        results[1]
    );
    assert!(
        shown(2).contains(&format!(
            "[shell working directory reset to {}: / is outside the workspace]",
            root.display()
        )),
        "{}",
        results[2]
    );
    assert!(
        shown(3).starts_with(&format!("{}\n", root.display())),
        "{}",
        results[3]
    );
}

/// Issue #567: a host streams Claude reasoning as `reasoning` content parts, an empty placeholder
/// and then the signed part. The replayed assistant message must carry one signed part.
async fn replayed_reasoning_is_one_signed_part(sandbox: Sandbox, endpoint: Endpoint) {
    std::fs::write(sandbox.work.join("note.txt"), "hello").unwrap();
    let out = sandbox
        .headless(&["--output-format", "stream-json", "read the note"])
        .await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let requests = endpoint.requests().await;
    assert_eq!(requests.len(), 2, "{requests:?}");
    let assistant = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "assistant")
        .unwrap_or_else(|| panic!("{}", requests[1]));
    let parts: Vec<&Value> = assistant["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["type"] == "reasoning")
        .collect();
    assert_eq!(parts.len(), 1, "{assistant}");
    assert_eq!(parts[0]["summary"][0]["signature"], json!("SIG-567"));
}

fn reasoning_turns() -> Vec<Turn> {
    vec![
        Turn::content_reasoning_then_tool("SIG-567", "c1", "read", json!({"path": "note.txt"})),
        Turn::text("done"),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_compatible_replays_streamed_reasoning_parts_as_one() {
    let endpoint = Endpoint::start(Wire::Chat, reasoning_turns()).await;
    let sandbox = Sandbox::compatible(&endpoint.url());
    replayed_reasoning_is_one_signed_part(sandbox, endpoint).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn openrouter_replays_streamed_reasoning_parts_as_one() {
    let endpoint = Endpoint::start(Wire::Chat, reasoning_turns()).await;
    let mut sandbox = Sandbox::new();
    sandbox.user_config(&format!(
        "[accounts.router]\nkind = \"openrouter\"\nbase_url = \"{}\"\napi_key_env = \"ROUTER_KEY\"\nmodels = [\"scripted\"]\n\n[model]\nmodel = \"router/scripted\"\n",
        endpoint.url()
    ));
    sandbox.set_env("ROUTER_KEY", "sk-test-not-a-real-key");
    replayed_reasoning_is_one_signed_part(sandbox, endpoint).await;
}
