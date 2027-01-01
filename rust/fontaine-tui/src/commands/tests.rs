use super::*;

#[test]
fn commands_parse() {
    assert_eq!(parse_command("hello"), None);
    assert_eq!(parse_command("/exit"), Some(Command::Exit));
    assert_eq!(parse_command("/quit"), Some(Command::Exit));
    assert_eq!(
        parse_command("/add-dir  /tmp/x "),
        Some(Command::AddDir("/tmp/x".into()))
    );
    assert_eq!(
        parse_command("/nope  with args "),
        Some(Command::Other {
            name: "nope".into(),
            argument: "with args".into()
        })
    );
    assert_eq!(parse_command("/agents"), Some(Command::Agents));
    assert_eq!(parse_command("/tasks"), Some(Command::Agents));
    assert_eq!(parse_command("/todos"), Some(Command::Todos));
    assert_eq!(parse_command("/transcript"), Some(Command::Transcript));
    assert_eq!(
        parse_command("/output-style terse"),
        Some(Command::OutputStyle("terse".into()))
    );
    assert_eq!(parse_command("/denied"), Some(Command::Denied));
    assert_eq!(parse_command("/denied foo"), Some(Command::Denied));
    assert_eq!(
        parse_command("/model  work/claude-sonnet-4-6 "),
        Some(Command::Model("work/claude-sonnet-4-6".into()))
    );
    assert_eq!(parse_command("/model"), Some(Command::Model(String::new())));
    assert_eq!(
        parse_command("/effort  high "),
        Some(Command::Effort("high".into()))
    );
    assert_eq!(
        parse_command("/effort"),
        Some(Command::Effort(String::new()))
    );
    assert_eq!(
        parse_command("/guardian-model a/b"),
        Some(Command::GuardianModel("a/b".into()))
    );
    assert_eq!(
        parse_command("/guardian-disable"),
        Some(Command::GuardianDisable)
    );
    assert_eq!(
        parse_command("/guardian-enable"),
        Some(Command::GuardianEnable)
    );
    assert_eq!(
        parse_command("/auto-mode-setup"),
        Some(Command::AutoModeSetup)
    );
    assert_eq!(
        parse_command("/login go"),
        Some(Command::Login("go".into()))
    );
    assert_eq!(parse_command("/login"), Some(Command::Login(String::new())));
    assert_eq!(
        parse_command("/accounts work"),
        Some(Command::Accounts("work".into()))
    );
    assert_eq!(
        parse_command("/accounts"),
        Some(Command::Accounts(String::new()))
    );
    assert_eq!(
        parse_command("/roles coding"),
        Some(Command::Roles("coding".into()))
    );
    assert_eq!(parse_command("/roles"), Some(Command::Roles(String::new())));
    assert_eq!(
        parse_command("/logout work"),
        Some(Command::Logout("work".into()))
    );
    assert_eq!(
        parse_command("/logout"),
        Some(Command::Logout(String::new()))
    );
    assert_eq!(parse_command("/help"), Some(Command::Help));
    assert_eq!(parse_command("/status"), Some(Command::Status));
    assert_eq!(parse_command("/permissions"), Some(Command::Permissions));
    assert_eq!(parse_command("/hooks"), Some(Command::Hooks));
    assert_eq!(
        parse_command("/skills"),
        Some(Command::Skills(String::new()))
    );
    assert_eq!(
        parse_command("/skills trust p:pr"),
        Some(Command::Skills("trust p:pr".into()))
    );
    assert_eq!(parse_command("/mcp x"), Some(Command::Mcp("x".into())));
    assert_eq!(parse_command("/mcp"), Some(Command::Mcp(String::new())));
    assert_eq!(parse_command("/copy 2"), Some(Command::Copy("2".into())));
    assert!(matches!(
        parse_command("/expand 3"),
        Some(Command::Other { name, .. }) if name == "expand"
    ));
    assert_eq!(
        parse_command("/loop 5m check the build"),
        Some(Command::Loop("5m check the build".into()))
    );
    assert_eq!(parse_command("/loop"), Some(Command::Loop(String::new())));
    assert_eq!(
        parse_command("/goal  all tests pass "),
        Some(Command::Goal("all tests pass".into()))
    );
    assert_eq!(parse_command("/goal"), Some(Command::Goal(String::new())));
    assert_eq!(parse_command("/theme"), Some(Command::Theme(String::new())));
    assert_eq!(
        parse_command("/theme  dark-ansi "),
        Some(Command::Theme("dark-ansi".into()))
    );
    for name in ["clear", "reset", "new"] {
        assert_eq!(
            parse_command(&format!("/{name}")),
            Some(Command::Clear(String::new()))
        );
    }
    for name in ["config", "settings"] {
        assert_eq!(parse_command(&format!("/{name}")), Some(Command::Config));
    }
    assert!(builtin_menu().iter().any(|e| e.name == "config"));
    assert_eq!(
        parse_command("/clear old work"),
        Some(Command::Clear("old work".into()))
    );
    assert_eq!(
        parse_command("/compact keep the API notes"),
        Some(Command::Compact("keep the API notes".into()))
    );
    assert_eq!(
        parse_command("/compact"),
        Some(Command::Compact(String::new()))
    );
    assert_eq!(
        parse_command("/context all"),
        Some(Command::Context("all".into()))
    );
    assert_eq!(parse_command("/vim"), Some(Command::Vim));
    assert_eq!(parse_command("/keybindings"), Some(Command::Keybindings));
}

#[test]
fn bug_parses_is_main_only_and_queues_mid_turn() {
    assert_eq!(
        parse_command("/bug it broke"),
        Some(Command::Bug("it broke".into()))
    );
    assert_eq!(parse_command("/bug"), Some(Command::Bug(String::new())));
    let command = parse_command("/bug").unwrap();
    assert!(command.main_only());
    assert!(!command.runs_mid_turn());
}

#[test]
fn btw_and_recap_parse_with_their_argument() {
    assert_eq!(
        parse_command("/btw  why is it slow? "),
        Some(Command::Btw("why is it slow?".into()))
    );
    assert_eq!(parse_command("/btw"), Some(Command::Btw(String::new())));
    assert_eq!(parse_command("/recap"), Some(Command::Recap));
    assert_eq!(parse_command("/recap foo"), Some(Command::Recap));
    assert!(Command::Btw("x".into()).main_only());
    assert!(!Command::Recap.main_only());
    assert_eq!(parse_command("/cost"), Some(Command::Cost));
    assert_eq!(parse_command("/usage"), Some(Command::Cost));
    assert_eq!(parse_command("/usage now"), Some(Command::Cost));
    assert!(!Command::Cost.main_only());
    let menu = builtin_menu();
    let btw = menu.iter().find(|e| e.name == "btw").expect("a btw row");
    assert!(btw.requires_argument());
}

#[test]
fn afk_parses_its_two_forms_and_points_the_old_ones_at_shift_tab() {
    assert_eq!(parse_command("/afk"), Some(Command::Afk(String::new())));
    assert_eq!(parse_afk("review"), Ok(AfkRequest::Review));
    assert_eq!(parse_afk("report"), Ok(AfkRequest::Report { all: false }));
    assert_eq!(
        parse_afk("report all"),
        Ok(AfkRequest::Report { all: true })
    );
    for bad in ["", "off", "on", "report some", "off now", "review all"] {
        let usage = parse_afk(bad).expect_err(bad);
        assert!(usage.contains("Shift+Tab"), "{bad}");
    }
    for text in ["/afk", "/afk off", "/afk report", "/afk review"] {
        let command = parse_command(text).expect("a command");
        assert!(command.main_only(), "{text}");
        assert!(!command.runs_mid_turn(), "{text}");
    }
}

#[test]
fn plugin_commands_parse_are_main_only_and_only_the_bare_list_runs_mid_turn() {
    assert_eq!(
        parse_command("/plugin"),
        Some(Command::Plugin(String::new()))
    );
    assert_eq!(
        parse_command("/plugin install demo@local"),
        Some(Command::Plugin("install demo@local".into()))
    );
    assert_eq!(
        parse_command("/reload-plugins"),
        Some(Command::ReloadPlugins)
    );
    for text in ["/plugin", "/plugin update all", "/reload-plugins"] {
        assert!(parse_command(text).expect(text).main_only(), "{text}");
    }
    assert!(parse_command("/plugin").unwrap().runs_mid_turn());
    assert_eq!(parse_command("/plugins"), Some(Command::Plugins));
    assert!(!parse_command("/plugins").unwrap().runs_mid_turn());
    assert!(matches!(
        Command::Plugins.device_refused(),
        Some(DeviceRefusal::NotMirrored { issue: 907, .. })
    ));
    for text in [
        "/plugin install demo@local",
        "/plugin uninstall demo",
        "/plugin enable demo",
        "/plugin marketplace add madesroches/dev-skills",
        "/plugin marketplace list",
        "/plugin marketplace update",
        "/plugin marketplace remove dev-skills",
        "/reload-plugins",
    ] {
        assert!(!parse_command(text).expect(text).runs_mid_turn(), "{text}");
    }
    let menu = builtin_menu();
    for name in ["plugin", "reload-plugins"] {
        assert!(menu.iter().any(|e| e.name == name), "{name}");
    }
}

#[test]
fn runs_mid_turn_marks_the_immediate_ui_set_and_nothing_else() {
    for immediate in [
        "/help",
        "/status",
        "/theme dark",
        "/todos",
        "/transcript",
        "/agents",
        "/denied",
        "/permissions",
        "/hooks",
        "/skills",
        "/mcp",
        "/config",
        "/recap",
        "/cost",
        "/usage",
        "/vim",
        "/keybindings",
        "/remote status",
        "/remote ticket --ttl 5m",
        "/remote-control-session",
        "/remote-control-session --ttl 5m",
        "/remote-control-project",
        "/remote-control-project off",
        "/update",
        "/update --rollback",
    ] {
        let command = parse_command(immediate).expect("a command");
        assert!(command.runs_mid_turn(), "{immediate}");
    }
    for queued in [
        "/compact",
        "/btw why",
        "/model",
        "/model a/b",
        "/copy",
        "/loop 5m check",
        "/clear",
        "/resume",
        "/branch",
        "/rename x",
        "/goal win",
        "/init",
        "/mcp reconnect all",
        "/mcp reconnect github",
        "/mcp nonsense",
        "/add-dir /tmp",
        "/export notes.md",
        "/context",
        "/memory",
        "/login",
        "/rewind",
        "/guardian-disable",
        "/auto-mode-setup",
        "/output-style terse",
        "/plugins",
        "/nope with args",
    ] {
        let command = parse_command(queued).expect("a command");
        assert!(!command.runs_mid_turn(), "{queued}");
    }
    assert!(
        !Command::Other {
            name: "review".into(),
            argument: String::new(),
        }
        .runs_mid_turn()
    );
}

#[test]
fn update_parses_both_forms_and_runs_mid_turn() {
    assert_eq!(
        parse_command("/update"),
        Some(Command::Update(Ok(UpdateCommand { rollback: false })))
    );
    assert_eq!(
        parse_command("/update --rollback"),
        Some(Command::Update(Ok(UpdateCommand { rollback: true })))
    );
    let bad = parse_update_command("x").unwrap_err();
    assert!(bad.contains("usage: /update [--rollback]"), "{bad}");
    assert!(matches!(
        parse_command("/update x"),
        Some(Command::Update(Err(_)))
    ));
    let row = BUILTINS
        .iter()
        .find(|builtin| builtin.name == "update")
        .expect("the update row");
    assert_eq!(row.hint, Some("[--rollback]"));
    assert_eq!(row.mid_turn, MidTurn::Yes);
    assert!(parse_command("/update").expect("a command").runs_mid_turn());
    assert!(!Command::Update(Ok(UpdateCommand { rollback: false })).main_only());
}

#[test]
fn mcp_takes_nothing_or_reconnect_with_a_name_or_all() {
    use fontaine_sdk::core::agent::ReconnectTarget::{AllFailed, One};
    assert_eq!(parse_mcp(""), Ok(McpRequest::List));
    assert_eq!(
        parse_mcp("reconnect all"),
        Ok(McpRequest::Reconnect(AllFailed))
    );
    assert_eq!(
        parse_mcp("reconnect  github "),
        Ok(McpRequest::Reconnect(One("github".into())))
    );
    for bad in [
        "reconnect",
        "reconnect a b",
        "enable x",
        "disable x",
        "all",
        "RECONNECT all",
    ] {
        let usage = parse_mcp(bad).expect_err(bad);
        assert!(usage.contains("reconnect <name|all>"), "{bad}");
    }
}

#[test]
fn context_takes_nothing_or_all() {
    assert_eq!(context_all(""), Ok(false));
    assert_eq!(context_all("all"), Ok(true));
    let err = context_all("bogus").unwrap_err();
    assert!(err.contains("all") && err.contains("bogus"), "{err}");
}

#[test]
fn copy_takes_a_positive_number_or_none() {
    assert_eq!(reply_number(""), Ok(1));
    assert_eq!(reply_number("3"), Ok(3));
    for bad in ["0", "-1", "x", "1.5"] {
        assert!(reply_number(bad).is_err(), "{bad}");
    }
}

#[test]
fn memory_takes_a_list_number_and_init_is_a_command() {
    assert_eq!(memory_number(""), Ok(None));
    assert_eq!(memory_number("2"), Ok(Some(2)));
    for bad in ["0", "-1", "x"] {
        assert!(memory_number(bad).is_err(), "{bad}");
    }
    assert_eq!(
        parse_command("/memory 3"),
        Some(Command::Memory("3".into()))
    );
    assert_eq!(parse_command("/init"), Some(Command::Init(String::new())));
    let names: Vec<String> = builtin_menu().into_iter().map(|e| e.name).collect();
    assert!(names.contains(&"memory".to_string()) && names.contains(&"init".to_string()));
}

#[test]
fn no_name_or_alias_is_used_twice() {
    let mut seen = std::collections::HashSet::new();
    for builtin in BUILTINS {
        for name in std::iter::once(&builtin.name).chain(builtin.aliases) {
            assert!(seen.insert(*name), "`{name}` is used twice");
        }
    }
}

#[test]
fn the_table_is_sorted_by_name() {
    let names: Vec<&str> = BUILTINS.iter().map(|b| b.name).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
}

#[test]
fn every_row_builds_a_command_that_finds_its_row_back() {
    for builtin in BUILTINS {
        let command = (builtin.command)(String::new());
        let name = command
            .name()
            .unwrap_or_else(|| panic!("`{}` builds a command with no name", builtin.name));
        let found = BUILTINS
            .iter()
            .find(|b| b.name == name)
            .unwrap_or_else(|| panic!("`{name}` has no row"));
        assert_eq!(found.mid_turn, builtin.mid_turn, "{}", builtin.name);
    }
}

#[test]
fn the_remote_rows_carry_the_same_facts() {
    let rows: Vec<&Builtin> = BUILTINS
        .iter()
        .filter(|b| b.name == "remote" || b.name.starts_with("remote-control-"))
        .collect();
    assert_eq!(rows.len(), 3);
    for row in &rows {
        assert_eq!(row.mid_turn, rows[0].mid_turn, "{}", row.name);
        assert_eq!(
            (row.command)(String::new()).device_refused(),
            (rows[0].command)(String::new()).device_refused(),
            "{}",
            row.name
        );
    }
}

#[test]
fn a_name_that_is_no_builtin_may_run_from_a_device_and_queues() {
    let other = Command::Other {
        name: "deploy".into(),
        argument: String::new(),
    };
    assert_eq!(other.device_refused(), None);
    assert!(!other.runs_mid_turn());
}

#[test]
fn the_menu_has_a_row_per_entry_and_none_for_aliases() {
    let menu = builtin_menu();
    assert_eq!(menu.len(), BUILTINS.len());
    assert!(menu.iter().all(|m| m.name != "quit" && m.name != "tasks"));
}

#[test]
fn the_session_commands_parse_with_their_arguments_and_are_listed() {
    assert_eq!(
        parse_command("/resume  demo "),
        Some(Command::Resume("demo".into()))
    );
    assert_eq!(
        parse_command("/resume"),
        Some(Command::Resume(String::new()))
    );
    assert_eq!(
        parse_command("/branch try it"),
        Some(Command::Branch("try it".into()))
    );
    assert_eq!(parse_command("/fork"), Some(Command::Branch(String::new())));
    assert_eq!(
        parse_command("/rename new name"),
        Some(Command::Rename("new name".into()))
    );
    assert_eq!(
        parse_command("/export notes.md"),
        Some(Command::Export("notes.md".into()))
    );
    for name in ["rewind", "checkpoint"] {
        assert_eq!(
            parse_command(&format!("/{name}")),
            Some(Command::Rewind(String::new()))
        );
    }
    assert!(builtin_menu().iter().any(|e| e.name == "rewind"));
    let menu = builtin_menu();
    for name in ["resume", "branch", "rename", "export"] {
        let row = menu.iter().find(|m| m.name == name).expect(name);
        assert!(!row.requires_argument(), "{name} runs bare");
    }
    assert_eq!(names(&match_menu(&menu, "fork")), ["branch"]);
}

#[test]
fn a_skill_named_like_a_builtin_or_its_alias_is_left_out_of_the_menu() {
    let skill = |name: &str| (name.to_string(), None, "d".to_string());
    let (rows, hidden) = skill_menu(vec![skill("status"), skill("quit"), skill("review")]);
    assert_eq!(hidden, vec!["status".to_string(), "quit".to_string()]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "review");
    assert_eq!(parse_command("/status"), Some(Command::Status));
}

#[test]
fn skill_summaries_carry_the_hint_or_an_empty_one() {
    let skill = |name: &str, hint: Option<&str>| {
        (name.to_string(), hint.map(str::to_string), "d".to_string())
    };
    let (rows, _) = skill_menu(vec![skill("review", Some("[pr]")), skill("ship", None)]);
    let summaries = skill_summaries(&rows);
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0].name, "review");
    assert_eq!(summaries[0].hint, "[pr]");
    assert_eq!(summaries[1].hint, "");
}

#[test]
fn a_prompt_named_like_a_skill_is_left_out_of_the_menu() {
    let prompt = |name: &str| (name.to_string(), Some("a=<v>".to_string()), "d".to_string());
    let (rows, hidden) = prompt_menu(
        vec![prompt("mcp__web__review"), prompt("mcp__web__greet")],
        &[("mcp__web__review".to_string(), None, "s".to_string())],
    );
    assert_eq!(hidden, vec!["mcp__web__review".to_string()]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "mcp__web__greet");
    assert_eq!(rows[0].hint.as_deref(), Some("a=<v>"));
    // The defensive built-in check stays: a command name that answers to a built-in is
    // hidden too, though no built-in today is named `mcp__*`.
    let (rows, hidden) = prompt_menu(vec![prompt("status")], &[]);
    assert_eq!(hidden, vec!["status".to_string()]);
    assert!(rows.is_empty());
}

fn entry(name: &str, aliases: &[&str], hint: Option<&str>) -> MenuEntry {
    MenuEntry {
        name: name.into(),
        hint: hint.map(str::to_string),
        description: "d".into(),
        aliases: aliases.iter().map(|a| a.to_string()).collect(),
    }
}

#[test]
fn common_prefix_is_the_longest_shared_one() {
    assert_eq!(common_prefix(&[]), "");
    assert_eq!(common_prefix(&["model"]), "model");
    assert_eq!(
        common_prefix(&["zork-alpha", "zork-alphabet", "zork-beta"]),
        "zork-"
    );
    assert_eq!(
        common_prefix(&["zork-alpha", "zork-alphabet"]),
        "zork-alpha"
    );
    assert_eq!(common_prefix(&["model", "guardian-model"]), "");
    assert_eq!(common_prefix(&["Zork-A", "zork-b"]), "Zork-");
    assert_eq!(common_prefix(&["héllo", "hélp"]), "hél");
}

fn names<'a>(found: &[&'a MenuEntry]) -> Vec<&'a str> {
    found.iter().map(|e| e.name.as_str()).collect()
}

#[test]
fn prefix_matches_come_before_substring_matches() {
    let menu = vec![
        entry("add-dir", &[], None),
        entry("model", &[], None),
        entry("guardian-model", &[], None),
        entry("mcp", &[], None),
    ];
    assert_eq!(names(&match_menu(&menu, "mo")), ["model", "guardian-model"]);
}

#[test]
fn aliases_match_and_the_matched_one_is_reported() {
    let menu = builtin_menu();
    let found = match_menu(&menu, "rese");
    assert_eq!(names(&found), ["clear"]);
    assert_eq!(found[0].matched_alias("rese"), Some("reset"));
    assert_eq!(found[0].matched_alias("cle"), None);
    assert_eq!(names(&match_menu(&menu, "tas")), ["agents"]);
    let agents = match_menu(&menu, "t");
    let agents = agents
        .iter()
        .find(|e| e.name == "agents")
        .expect("agents matches t");
    assert_eq!(agents.matched_alias("t"), Some("tasks"));
}

#[test]
fn matching_ignores_case_and_an_empty_query_matches_everything() {
    let menu = builtin_menu();
    assert_eq!(names(&match_menu(&menu, "MODEL"))[0], "model");
    assert_eq!(match_menu(&menu, "").len(), menu.len());
}

#[test]
fn an_exact_name_or_alias_ranks_first_in_the_prefix_group() {
    let menu = vec![
        entry("context", &[], None),
        entry("copy", &[], None),
        entry("co", &[], None),
        entry("zed", &["cop"], None),
    ];
    assert_eq!(
        names(&match_menu(&menu, "co")),
        ["co", "context", "copy", "zed"]
    );
    assert_eq!(names(&match_menu(&menu, "cop"))[0], "zed");
}

#[test]
fn an_entry_matching_by_name_and_alias_appears_once_and_skills_match_by_name() {
    let menu = vec![entry("clear", &["clean"], None), entry("review", &[], None)];
    assert_eq!(names(&match_menu(&menu, "cle")), ["clear"]);
    assert_eq!(names(&match_menu(&menu, "view")), ["review"]);
}

#[test]
fn a_hint_opening_with_an_angle_bracket_requires_an_argument() {
    assert!(entry("add-dir", &[], Some("<path>")).requires_argument());
    assert!(!entry("loop", &[], Some("[interval] <prompt>")).requires_argument());
    assert!(!entry("help", &[], None).requires_argument());
}

fn every(request: Result<LoopRequest, String>) -> Interval {
    match request {
        Ok(LoopRequest::Every(interval)) => interval,
        other => panic!("expected an interval, got {other:?}"),
    }
}

#[test]
fn a_leading_interval_sets_the_cadence_and_leaves_the_prompt() {
    let i = every(parse_loop("5m check the build"));
    assert_eq!(i.cron, "*/5 * * * *");
    assert_eq!(i.prompt, "check the build");
    assert_eq!(i.rounded_from, None);
    for (text, cron) in [
        ("1m x", "* * * * *"),
        ("30m x", "*/30 * * * *"),
        ("1h x", "0 * * * *"),
        ("2h x", "0 */2 * * *"),
        ("12h x", "0 */12 * * *"),
        ("1d x", "0 0 * * *"),
        ("24h x", "0 0 * * *"),
        ("3d x", "0 0 */3 * *"),
        ("31d x", "0 0 */31 * *"),
    ] {
        let i = every(parse_loop(text));
        assert_eq!(i.cron, cron, "{text}");
        assert_eq!(i.rounded_from, None, "{text}");
    }
}

#[test]
fn seconds_round_up_to_a_whole_minute() {
    for text in ["1s x", "30s x", "60s x"] {
        let i = every(parse_loop(text));
        assert_eq!(i.cron, "* * * * *", "{text}");
    }
    let i = every(parse_loop("61s x"));
    assert_eq!(i.cron, "*/2 * * * *");
    // 30 seconds is not a minute, but it becomes the minute that is scheduled.
    assert!(every(parse_loop("30s x")).rounded_from.is_some());
    assert_eq!(every(parse_loop("60s x")).rounded_from, None);
}

#[test]
fn an_interval_that_does_not_divide_evenly_goes_to_the_nearest_cadence_ties_down() {
    let rounded = |text: &str| every(parse_loop(text));
    let seven = rounded("7m x");
    assert_eq!(seven.cron, "*/5 * * * *");
    assert_eq!(seven.rounded_from.as_deref(), Some("7m"));
    let ninety = rounded("90m x");
    assert_eq!(ninety.cron, "0 * * * *");
    assert_eq!(ninety.rounded_from.as_deref(), Some("90m"));
    assert_eq!(rounded("45m x").cron, "*/30 * * * *", "a tie rounds down");
    assert_eq!(rounded("100m x").cron, "0 */2 * * *");
    assert_eq!(rounded("5h x").cron, "0 */4 * * *", "a tie rounds down");
    assert_eq!(rounded("10h x").cron, "0 */8 * * *");
    assert_eq!(rounded("36h x").cron, "0 0 * * *", "a tie rounds down");
    assert_eq!(rounded("90d x").cron, "0 0 */31 * *");
}

#[test]
fn a_spelled_out_leading_unit_is_the_interval() {
    let i = every(parse_loop("5min check"));
    assert_eq!(
        (i.prompt.as_str(), i.cron.as_str()),
        ("check", "*/5 * * * *")
    );
    assert_eq!(every(parse_loop("2hours x")).cron, "0 */2 * * *");
}

#[test]
fn a_trailing_every_clause_is_the_interval() {
    let i = every(parse_loop("check the build every 2 hours"));
    assert_eq!(i.prompt, "check the build");
    assert_eq!(i.cron, "0 */2 * * *");
    let i = every(parse_loop("poll the queue every hour"));
    assert_eq!(i.prompt, "poll the queue");
    assert_eq!(i.cron, "0 * * * *");
    let i = every(parse_loop("watch the logs   every 10 minutes"));
    assert_eq!(i.prompt, "watch the logs");
    assert_eq!(i.cron, "*/10 * * * *");
    assert_eq!(every(parse_loop("x every 1 day")).cron, "0 0 * * *");
}

#[test]
fn text_that_only_looks_like_an_interval_is_a_prompt() {
    for text in [
        "check the build",
        "5 things to check",
        "5mm check",
        "summarize every file",
        "every 2 weeks do it",
    ] {
        assert_eq!(
            parse_loop(text),
            Ok(LoopRequest::SelfPaced(text.to_string())),
            "{text}"
        );
    }
}

#[test]
fn bad_forms_are_usage_errors() {
    for bad in ["", "   ", "5m", "5m   ", "0m check", "every 2 hours"] {
        let error = parse_loop(bad).unwrap_err();
        assert!(error.contains("/loop"), "{bad}: {error}");
    }
}

#[test]
fn list_and_stop_are_subcommands() {
    assert_eq!(parse_loop("list"), Ok(LoopRequest::List));
    assert_eq!(parse_loop("stop"), Ok(LoopRequest::Stop(None)));
    assert_eq!(
        parse_loop("stop ab12cd34"),
        Ok(LoopRequest::Stop(Some("ab12cd34".into())))
    );
    // Longer text is a prompt, not a subcommand.
    assert_eq!(
        parse_loop("stop the build when it is green"),
        Ok(LoopRequest::SelfPaced(
            "stop the build when it is green".into()
        ))
    );
    assert_eq!(
        parse_loop("list the failing tests"),
        Ok(LoopRequest::SelfPaced("list the failing tests".into()))
    );
}
