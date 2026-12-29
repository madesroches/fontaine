use super::*;
use fontaine_sdk::core::account_fields::{self, Raw};
use fontaine_sdk::core::accounts::{
    self, AccountDetail, AccountRow, DefinedIn, NewAccount, Probe, SignInState, SignInStep,
};
use fontaine_sdk::core::config::AccountKind;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;
use ratatui::text::Line;
use toml_edit::Value;

use crate::picker::ListCursor;
use crate::theme::Theme;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn row(name: &str, kind: &str, state: SignInState) -> AccountRow {
    AccountRow {
        name: name.to_string(),
        kind: AccountKind::named(kind),
        endpoint: "default".to_string(),
        state,
    }
}

fn rows() -> Vec<AccountRow> {
    vec![
        row("go", "opencode-go", SignInState::NotSignedIn),
        row("local", "ollama", SignInState::NoKeyNeeded),
        row("work", "anthropic", SignInState::KeyStored),
    ]
}

fn dialog() -> AccountsScreen {
    AccountsScreen::new(rows(), None).0
}

fn press(d: &mut AccountsScreen, code: KeyCode) -> AccountsKey {
    d.handle_key(key(code))
}

fn type_text(d: &mut AccountsScreen, text: &str) {
    for c in text.chars() {
        press(d, KeyCode::Char(c));
    }
}

fn select(d: &mut AccountsScreen, name: &str) {
    while d.selected_account().as_deref() != Some(name) {
        press(d, KeyCode::Down);
    }
}

fn text(d: &AccountsScreen) -> String {
    d.body(99, 20, &Theme::default())
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn with_new(rows_after: &str) -> Vec<AccountRow> {
    let mut all = rows();
    all.push(row(rows_after, "anthropic", SignInState::NotSignedIn));
    all
}

#[test]
fn the_list_shows_each_account_and_the_add_row() {
    let d = dialog();
    let shown = text(&d);
    assert!(
        shown.contains("go") && shown.contains("opencode-go"),
        "{shown}"
    );
    assert!(shown.contains("not signed in"), "{shown}");
    assert!(shown.contains("key stored"), "{shown}");
    assert!(shown.contains("no key needed"), "{shown}");
    assert!(shown.contains("+ add account"), "{shown}");
}

#[test]
fn enter_on_a_key_account_asks_for_the_key_and_stores_it() {
    let mut d = dialog();
    select(&mut d, "work");
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    type_text(&mut d, "sk-abc");
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::StoreKey {
            account: "work".into(),
            key: Secret::new("sk-abc"),
        }
    );
}

#[test]
fn the_key_is_drawn_as_bullets_and_never_as_text() {
    let mut d = dialog();
    select(&mut d, "work");
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "sk-secret");
    d.handle_paste("-pasted\n");
    let shown = text(&d);
    assert!(
        shown.contains(&"•".repeat("sk-secret-pasted".len())),
        "{shown}"
    );
    assert!(
        !shown.contains("secret") && !shown.contains("pasted"),
        "{shown}"
    );
}

#[test]
fn a_secret_never_formats() {
    let key = AccountsKey::StoreKey {
        account: "work".into(),
        key: Secret::new("sk-abc123"),
    };
    let shown = format!("{key:?} {:?}", Secret::new("sk-abc123"));
    assert!(!shown.contains("sk-abc123"), "{shown}");
}

#[test]
fn the_key_prompt_empties_once_the_key_is_sent() {
    let mut d = dialog();
    select(&mut d, "work");
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "k");
    press(&mut d, KeyCode::Enter);
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    d.finish(Outcome::Failed("nope".into()));
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(text(&d).contains("a key is required"));
}

#[test]
fn an_empty_key_is_refused_for_a_kind_that_needs_one() {
    let mut d = dialog();
    select(&mut d, "work");
    press(&mut d, KeyCode::Enter);
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(text(&d).contains("a key is required"));
    assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::None);
    assert!(text(&d).contains("+ add account"));
}

#[test]
fn enter_on_a_sign_in_account_starts_the_sign_in() {
    let mut d = dialog();
    select(&mut d, "go");
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SignIn("go".into())
    );
    assert!(text(&d).contains("signing in to `go`"));
    d.finish(Outcome::Step(SignInStep::Code {
        verification_url: "https://x.test/device".into(),
        user_code: "ABCD-1234".into(),
    }));
    let shown = text(&d);
    assert!(
        shown.contains("https://x.test/device") && shown.contains("ABCD-1234"),
        "{shown}"
    );
    assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::CancelSignIn);
    assert!(text(&d).contains("sign-in cancelled"));
}

#[test]
fn a_signed_out_external_account_offers_its_login_and_a_decline_is_the_failure() {
    let mut all = rows();
    all.push(row(
        "claude",
        "claude-subscription",
        SignInState::ExternalCli,
    ));
    let offer = || Outcome::OfferLogin {
        account: "claude".into(),
        login: "claude auth login --claudeai".into(),
        reason: "the Claude CLI is not signed in".into(),
    };
    let (mut d, _) = AccountsScreen::new(all, Some("claude"));
    d.finish(offer());
    let shown = text(&d);
    assert!(shown.contains("claude auth login --claudeai"), "{shown}");
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::ExternalLogin("claude".into())
    );
    d.finish(offer());
    assert_eq!(press(&mut d, KeyCode::Char('n')), AccountsKey::None);
    assert!(text(&d).contains("the Claude CLI is not signed in"));
}

#[test]
fn an_external_cli_account_checks_the_login_instead_of_asking_for_a_key() {
    let mut all = rows();
    all.push(row(
        "claude",
        "claude-subscription",
        SignInState::ExternalCli,
    ));
    let (mut d, _) = AccountsScreen::new(all.clone(), None);
    select(&mut d, "claude");
    let shown = text(&d);
    assert!(shown.contains("external CLI"), "{shown}");
    // The list is narrow here, where Enter opens the detail and `l` logs in.
    let key = press(&mut d, KeyCode::Char('l'));
    assert_eq!(key, AccountsKey::ExternalCheck("claude".into()));
    let shown = text(&d);
    assert!(!shown.contains("API key for"), "{shown}");
    // A failure is shown as given.
    d.finish(Outcome::Failed(
        "the Claude CLI's plan is not Max or Ultra".into(),
    ));
    assert!(text(&d).contains("not Max or Ultra"));
    // A named account opens straight on the check.
    let (_, key) = AccountsScreen::new(all, Some("claude"));
    assert_eq!(key, AccountsKey::ExternalCheck("claude".into()));
}

#[test]
fn a_sign_in_warning_is_shown_while_waiting() {
    let (mut d, key) = AccountsScreen::new(rows(), Some("go"));
    assert_eq!(key, AccountsKey::SignIn("go".into()));
    d.finish(Outcome::Step(SignInStep::Warning("no email".into())));
    assert!(text(&d).contains("no email"));
}

#[test]
fn opening_on_an_account_goes_straight_to_its_login() {
    let (d, key) = AccountsScreen::new(rows(), Some("work"));
    assert_eq!(key, AccountsKey::None);
    assert!(text(&d).contains("API key for `work`"));
    let (d, key) = AccountsScreen::new(rows(), Some("go"));
    assert_eq!(key, AccountsKey::SignIn("go".into()));
    assert!(text(&d).contains("signing in"));
}

#[test]
fn an_unknown_account_opens_the_list_with_an_error_line() {
    let (d, key) = AccountsScreen::new(rows(), Some("nope"));
    assert_eq!(key, AccountsKey::None);
    let shown = text(&d);
    assert!(
        shown.contains("unknown account `nope`") && shown.contains("go, local, work"),
        "{shown}"
    );
    assert!(shown.contains("+ add account"));
}

#[test]
fn the_add_flow_for_a_key_kind_asks_kind_name_then_adds() {
    let mut d = dialog();
    press(&mut d, KeyCode::Char('a'));
    // Registry order: anthropic first.
    assert!(text(&d).contains("kind of account"));
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "ab");
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::Add(NewAccount {
            name: "ab".into(),
            kind: AccountKind::named("anthropic"),
            base_url: None,
        })
    );
    // The host adds it, lists again, and the dialog goes on to its key.
    d.finish(Outcome::Rows(with_new("ab")));
    assert_eq!(
        d.finish(Outcome::Added {
            account: "ab".into()
        }),
        AccountsKey::None
    );
    assert!(text(&d).contains("API key for `ab`"));
    type_text(&mut d, "sk-1");
    assert!(matches!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::StoreKey { .. }
    ));
    assert_eq!(
        d.finish(Outcome::LoggedIn {
            account: "ab".into(),
            summary: "stored".into()
        }),
        AccountsKey::PickModel("ab".into())
    );
}

fn pick_kind(d: &mut AccountsScreen, kind: &str) {
    press(d, KeyCode::Char('a'));
    while accounts::kinds()[match &d.screen {
        Screen::Kind { selected } => selected.get(),
        _ => unreachable!(),
    }]
    .as_str()
        != kind
    {
        press(d, KeyCode::Down);
    }
    press(d, KeyCode::Enter);
}

#[test]
fn a_kind_that_needs_a_base_url_asks_for_it() {
    let mut d = dialog();
    pick_kind(&mut d, "openai-compatible");
    type_text(&mut d, "gw");
    press(&mut d, KeyCode::Enter);
    assert!(text(&d).contains("base URL"));
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(text(&d).contains("a base URL is required"));
    type_text(&mut d, "http://gw.test/v1");
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::Add(NewAccount {
            name: "gw".into(),
            kind: AccountKind::named("openai-compatible"),
            base_url: Some("http://gw.test/v1".into()),
        })
    );
    d.finish(Outcome::Failed("accounts.gw.base_url: not a URL".into()));
    assert!(text(&d).contains("not a URL"));
}

#[test]
fn an_optional_base_url_is_skipped_with_enter() {
    let mut d = dialog();
    pick_kind(&mut d, "ollama");
    type_text(&mut d, "box");
    press(&mut d, KeyCode::Enter);
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::Add(NewAccount {
            name: "box".into(),
            kind: AccountKind::named("ollama"),
            base_url: None,
        })
    );
}

#[test]
fn a_keyless_kind_skips_its_key_and_goes_on_to_the_models() {
    let mut d = dialog();
    d.finish(Outcome::Rows(vec![row(
        "box",
        "ollama",
        SignInState::NoKeyNeeded,
    )]));
    assert_eq!(
        d.finish(Outcome::Added {
            account: "box".into()
        }),
        AccountsKey::None
    );
    assert!(text(&d).contains("API key for `box`"));
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::PickModel("box".into())
    );
}

#[test]
fn a_new_sign_in_account_starts_its_sign_in_and_then_picks_a_model() {
    let mut d = dialog();
    d.finish(Outcome::Rows(with_new("x")));
    d.rows[3].kind = AccountKind::named("opencode-go");
    assert_eq!(
        d.finish(Outcome::Added {
            account: "x".into()
        }),
        AccountsKey::SignIn("x".into())
    );
    assert_eq!(
        d.finish(Outcome::LoggedIn {
            account: "x".into(),
            summary: "signed in".into()
        }),
        AccountsKey::PickModel("x".into())
    );
}

#[test]
fn a_login_outside_the_add_flow_ends_on_its_result() {
    let mut d = dialog();
    select(&mut d, "work");
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "k");
    press(&mut d, KeyCode::Enter);
    assert_eq!(
        d.finish(Outcome::LoggedIn {
            account: "work".into(),
            summary: "stored the key for `work`".into()
        }),
        AccountsKey::None
    );
    assert!(text(&d).contains("stored the key for `work`"));
    press(&mut d, KeyCode::Char('x'));
    assert!(text(&d).contains("+ add account"));
}

#[test]
fn names_are_checked_as_they_are_typed() {
    let mut d = dialog();
    pick_kind(&mut d, "anthropic");
    type_text(&mut d, "a b");
    assert!(text(&d).contains("letters, digits"), "{}", text(&d));
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    for _ in 0..3 {
        press(&mut d, KeyCode::Backspace);
    }
    type_text(&mut d, "work");
    assert!(text(&d).contains("already exists"));
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    press(&mut d, KeyCode::Esc);
    assert!(text(&d).contains("+ add account"));
}

#[test]
fn escape_leaves_every_add_screen_for_the_list() {
    for steps in [0, 1, 2] {
        let mut d = dialog();
        pick_kind(&mut d, "openai-compatible");
        if steps >= 1 {
            type_text(&mut d, "gw");
            press(&mut d, KeyCode::Enter);
        }
        if steps >= 2 {
            type_text(&mut d, "http");
        }
        assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::None);
        assert!(matches!(d.screen, Screen::List), "step {steps}");
    }
    let mut d = dialog();
    assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::Close);
}

#[test]
fn log_out_and_remove_ask_first() {
    let mut d = dialog();
    select(&mut d, "work");
    press(&mut d, KeyCode::Char('o'));
    assert!(text(&d).contains("Log out of `work`"));
    assert_eq!(press(&mut d, KeyCode::Char('n')), AccountsKey::None);
    assert!(text(&d).contains("+ add account"));
    press(&mut d, KeyCode::Char('o'));
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::LogOut("work".into())
    );
    d.finish(Outcome::Done("logged out of `work`".into()));
    assert!(text(&d).contains("logged out of `work`"));

    let mut d = dialog();
    select(&mut d, "go");
    press(&mut d, KeyCode::Char('d'));
    assert!(text(&d).contains("Remove account `go`"));
    assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::None);
    press(&mut d, KeyCode::Char('d'));
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::Remove("go".into())
    );
    d.finish(Outcome::Failed(
        "the account is in use by the main model".into(),
    ));
    assert!(text(&d).contains("in use by the main model"));
}

#[test]
fn m_picks_a_model_of_the_selected_account() {
    let mut d = dialog();
    select(&mut d, "local");
    assert_eq!(
        press(&mut d, KeyCode::Char('m')),
        AccountsKey::PickModel("local".into())
    );
    // On the add row there is no account to pick from.
    select(&mut d, "work");
    press(&mut d, KeyCode::Down);
    assert_eq!(press(&mut d, KeyCode::Char('m')), AccountsKey::None);
}

#[test]
fn a_login_on_an_env_account_warns_the_stored_key_is_ignored() {
    let mut d = AccountsScreen::new(
        vec![row(
            "w",
            "anthropic",
            SignInState::KeyFromEnv {
                var: "KEY_VAR".into(),
            },
        )],
        Some("w"),
    )
    .0;
    assert!(text(&d).contains("KEY_VAR"));
    press(&mut d, KeyCode::Esc);
}

#[test]
fn a_paste_lands_in_the_open_text_field_only() {
    let mut d = dialog();
    d.handle_paste("ignored");
    pick_kind(&mut d, "anthropic");
    d.handle_paste("pasted-name\n");
    assert!(text(&d).contains("pasted-name"));
}

#[test]
fn a_long_list_keeps_the_selection_in_view() {
    let many: Vec<AccountRow> = (0..30)
        .map(|i| row(&format!("a{i:02}"), "anthropic", SignInState::KeyStored))
        .collect();
    let mut d = AccountsScreen::new(many, None).0;
    for _ in 0..25 {
        press(&mut d, KeyCode::Down);
    }
    let shown: Vec<String> = d
        .body(100, 6, &Theme::default())
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert_eq!(shown.len(), 6);
    assert!(shown.iter().any(|l| l.starts_with("> a25")), "{shown:?}");
}

fn field_view(key: &'static str, effective: &str, raw: Raw) -> accounts::FieldView {
    accounts::FieldView {
        key,
        group: account_fields::find(key).unwrap().group,
        effective: effective.to_string(),
        set: raw != Raw::Unset,
        raw,
    }
}

fn detail_of(name: &str, kind: &str, defined_in: DefinedIn) -> AccountDetail {
    AccountDetail {
        name: name.to_string(),
        kind: AccountKind::named(kind),
        defined_in,
        state: SignInState::KeyStored,
        endpoint: "default".to_string(),
        fields: vec![
            field_view(
                "base_url",
                "https://example.test",
                Raw::Scalar("https://example.test".into()),
            ),
            field_view("auth", "x-api-key (default)", Raw::Unset),
            field_view("models", "every model (default)", Raw::Unset),
            field_view("prompt_caching", "on (default)", Raw::Unset),
            field_view("context_tokens", "16384 (default)", Raw::Unset),
        ],
        used_by: vec!["[model] model".to_string()],
    }
}

fn wide_text(d: &AccountsScreen, width: usize) -> String {
    d.body(width, 30, &Theme::default())
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn on_work_detail() -> AccountsScreen {
    let mut d = dialog();
    select(&mut d, "work");
    d.finish(Outcome::Detail(Box::new(detail_of(
        "work",
        "anthropic",
        DefinedIn::UserFile,
    ))));
    d
}

fn on_identity_detail(cert: Option<&str>, key: Option<&str>) -> AccountsScreen {
    let raw = |v: Option<&str>| v.map_or(Raw::Unset, |v| Raw::Scalar(v.to_string()));
    let mut detail = detail_of("work", "anthropic", DefinedIn::UserFile);
    detail.fields = vec![
        field_view("client_cert", "x", raw(cert)),
        field_view("client_key", "x", raw(key)),
    ];
    let mut d = dialog();
    select(&mut d, "work");
    d.finish(Outcome::Detail(Box::new(detail)));
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    d
}

#[test]
fn a_client_certificate_is_saved_with_its_key_in_one_request() {
    let dir = std::env::temp_dir();
    let cert = dir.join("c.pem").display().to_string();
    let key = dir.join("k.pem").display().to_string();
    let mut d = on_identity_detail(None, None);
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, &cert);
    // Nothing is sent after the first path; the other one is asked for.
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(text(&d).contains("client_key"), "{}", text(&d));
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(text(&d).contains("a path is needed"), "{}", text(&d));
    type_text(&mut d, &key);
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetClientIdentity {
            account: "work".into(),
            identity: Some((cert.clone(), key.clone())),
        }
    );

    // With the key already set, a new certificate goes with it at once.
    let mut d = on_identity_detail(None, Some(&key));
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, &cert);
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetClientIdentity {
            account: "work".into(),
            identity: Some((cert.clone(), key.clone())),
        }
    );
}

#[test]
fn deleting_one_half_of_the_pair_asks_and_removes_both() {
    let mut d = on_identity_detail(Some("/a/c.pem"), Some("/a/k.pem"));
    assert_eq!(press(&mut d, KeyCode::Delete), AccountsKey::None);
    assert!(
        text(&d).contains("client_cert` and `client_key"),
        "{}",
        text(&d)
    );
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::SetClientIdentity {
            account: "work".into(),
            identity: None,
        }
    );
}

#[test]
fn the_wide_layout_shows_the_list_and_the_selected_account_side_by_side() {
    let d = on_work_detail();
    let shown = wide_text(&d, 120);
    assert!(shown.contains('│'), "{shown}");
    let first = shown
        .lines()
        .find(|l| l.contains("work") && l.contains("key stored"))
        .unwrap();
    assert!(first.contains("│"), "{first}");
    assert!(shown.contains("work · anthropic"), "{shown}");
    assert!(shown.contains("user file"), "{shown}");
    assert!(shown.contains("base_url"), "{shown}");
    assert!(shown.contains("x-api-key (default)"), "{shown}");
    assert!(shown.contains("Used by       [model] model"), "{shown}");
    assert!(shown.contains("not tested"), "{shown}");
}

#[test]
fn the_narrow_layout_is_the_list_and_enter_opens_the_detail() {
    let mut d = dialog();
    select(&mut d, "work");
    let narrow = wide_text(&d, 80);
    assert!(!narrow.contains('│'), "{narrow}");
    assert!(
        narrow.contains("anthropic"),
        "the kind column is there: {narrow}"
    );
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::LoadDetail("work".into())
    );
    d.finish(Outcome::Detail(Box::new(detail_of(
        "work",
        "anthropic",
        DefinedIn::UserFile,
    ))));
    let shown = wide_text(&d, 80);
    assert!(
        shown.contains("base_url") && !shown.contains("+ add account"),
        "{shown}"
    );
    assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::None);
    assert!(wide_text(&d, 80).contains("+ add account"));
    // `l` logs in from the list.
    assert_eq!(press(&mut d, KeyCode::Char('l')), AccountsKey::None);
    assert!(text(&d).contains("API key for `work`"));
}

#[test]
fn tab_moves_to_the_fields_and_enter_cycles_a_choice() {
    let mut d = on_work_detail();
    wide_text(&d, 120);
    assert_eq!(press(&mut d, KeyCode::Tab), AccountsKey::None);
    // base_url, then auth.
    press(&mut d, KeyCode::Down);
    let request = press(&mut d, KeyCode::Enter);
    assert_eq!(
        request,
        AccountsKey::SetField {
            account: "work".into(),
            key: "auth",
            value: Some(Value::from("x-api-key")),
        }
    );
    // The unset value cycles to the first choice; one that is set moves to the next.
    d.finish(Outcome::Detail(Box::new({
        let mut detail = detail_of("work", "anthropic", DefinedIn::UserFile);
        detail.fields[1] = field_view("auth", "bearer", Raw::Scalar("bearer".into()));
        detail
    })));
    let request = press(&mut d, KeyCode::Enter);
    assert_eq!(
        request,
        AccountsKey::SetField {
            account: "work".into(),
            key: "auth",
            value: None,
        }
    );
}

#[test]
fn a_text_field_validates_and_a_new_base_url_asks_before_dropping_the_key() {
    let mut d = on_work_detail();
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    press(&mut d, KeyCode::Enter);
    for _ in 0..30 {
        press(&mut d, KeyCode::Backspace);
    }
    type_text(&mut d, "not a url");
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(text(&d).contains("not a URL"), "{}", text(&d));
    for _ in 0..30 {
        press(&mut d, KeyCode::Backspace);
    }
    type_text(&mut d, "https://other.test");
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    let shown = text(&d);
    assert!(shown.contains("stored credential is removed"), "{shown}");
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::SetField {
            account: "work".into(),
            key: "base_url",
            value: Some(Value::from("https://other.test")),
        }
    );
}

#[test]
fn an_unchanged_value_sends_nothing_and_a_number_field_takes_digits_only() {
    let mut d = on_work_detail();
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    press(&mut d, KeyCode::Enter);
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(matches!(d.screen, Screen::List), "back on the screen");
    for _ in 0..4 {
        press(&mut d, KeyCode::Down);
    }
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "12ab");
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(text(&d).contains("at least 2048"), "{}", text(&d));
    for _ in 0..4 {
        press(&mut d, KeyCode::Backspace);
    }
    type_text(&mut d, "4096");
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetField {
            account: "work".into(),
            key: "context_tokens",
            value: Some(Value::from(4096)),
        }
    );
}

#[test]
fn del_resets_a_set_key_after_a_confirmation_and_says_so_for_a_default() {
    let mut d = on_work_detail();
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    press(&mut d, KeyCode::Down);
    assert_eq!(press(&mut d, KeyCode::Delete), AccountsKey::None);
    assert!(text(&d).contains("already at its default"), "{}", text(&d));
    press(&mut d, KeyCode::Up);
    assert_eq!(press(&mut d, KeyCode::Delete), AccountsKey::None);
    assert!(
        text(&d).contains("stored credential is removed first"),
        "{}",
        text(&d)
    );
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::SetField {
            account: "work".into(),
            key: "base_url",
            value: None,
        }
    );
}

#[test]
fn del_on_base_url_without_a_credential_asks_the_plain_reset_question() {
    let mut d = on_work_detail();
    wide_text(&d, 120);
    d.details.get_mut("work").unwrap().state = SignInState::NotSignedIn;
    press(&mut d, KeyCode::Tab);
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Up);
    assert_eq!(press(&mut d, KeyCode::Delete), AccountsKey::None);
    assert!(text(&d).contains("Remove `base_url`"), "{}", text(&d));
    assert!(!text(&d).contains("stored credential"), "{}", text(&d));
}

#[test]
fn a_read_only_account_emits_no_edit_request() {
    let mut d = dialog();
    select(&mut d, "work");
    d.finish(Outcome::Detail(Box::new(detail_of(
        "work",
        "anthropic",
        DefinedIn::Settings,
    ))));
    let shown = wide_text(&d, 120);
    assert!(shown.contains("--settings"), "{shown}");
    assert!(
        shown.contains("defined in --settings; edit it there"),
        "{shown}"
    );
    press(&mut d, KeyCode::Tab);
    for key in [
        KeyCode::Enter,
        KeyCode::Delete,
        KeyCode::Char('r'),
        KeyCode::Char('e'),
    ] {
        assert_eq!(press(&mut d, key), AccountsKey::None, "{key:?}");
        assert!(matches!(d.screen, Screen::List), "{key:?}");
    }
    // Log out and test still work.
    press(&mut d, KeyCode::Char('o'));
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::LogOut("work".into())
    );
}

#[test]
fn rename_checks_the_name_live_then_confirms_and_sends() {
    let mut d = on_work_detail();
    assert_eq!(press(&mut d, KeyCode::Char('r')), AccountsKey::None);
    assert!(text(&d).contains("rename `work`"), "{}", text(&d));
    for _ in 0..4 {
        press(&mut d, KeyCode::Backspace);
    }
    type_text(&mut d, "go");
    assert!(text(&d).contains("already exists"), "{}", text(&d));
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    press(&mut d, KeyCode::Backspace);
    press(&mut d, KeyCode::Backspace);
    type_text(&mut d, "a b");
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    for _ in 0..3 {
        press(&mut d, KeyCode::Backspace);
    }
    type_text(&mut d, "home");
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    let shown = text(&d);
    assert!(shown.contains("Rename `work` to `home`"), "{shown}");
    assert!(shown.contains("rewrites [model] model"), "{shown}");
    assert!(shown.contains("stored credential"), "{shown}");
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::Rename {
            from: "work".into(),
            to: "home".into()
        }
    );
    d.finish(Outcome::Failed(
        "still named by [models.roles] coding; edit it by hand first".into(),
    ));
    assert!(text(&d).contains("still named by"), "{}", text(&d));
}

fn listing(models: &[&str]) -> Probe {
    Probe::Listed(fontaine_sdk::core::models::Listing {
        models: models.iter().map(ToString::to_string).collect(),
        refused: Vec::new(),
    })
}

fn open_models(models: Raw, probe: Probe) -> AccountsScreen {
    let mut d = dialog();
    select(&mut d, "work");
    let mut detail = detail_of("work", "anthropic", DefinedIn::UserFile);
    detail.fields[2] = field_view("models", "listed", models);
    d.finish(Outcome::Detail(Box::new(detail)));
    assert_eq!(
        press(&mut d, KeyCode::Char('e')),
        AccountsKey::OpenModels("work".into())
    );
    d.finish(Outcome::Listed {
        account: "work".into(),
        probe,
    });
    d
}

#[test]
fn the_models_editor_unions_the_listing_with_the_current_list_and_saves() {
    let mut d = open_models(
        Raw::List(vec!["b".into(), "prod-opus".into()]),
        listing(&["a", "b", "c"]),
    );
    let shown = text(&d);
    assert!(shown.contains("every model the provider lists"), "{shown}");
    assert!(
        shown.contains("[x] b") && shown.contains("[ ] a"),
        "{shown}"
    );
    assert!(shown.contains("prod-opus   not in the listing"), "{shown}");
    // Toggle `a` on (selection starts on the first option).
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Char(' '));
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetModels {
            account: "work".into(),
            models: Some(vec!["a".into(), "b".into(), "prod-opus".into()]),
        }
    );
}

#[test]
fn choosing_every_model_removes_the_list_and_an_empty_selection_is_refused() {
    let mut d = open_models(Raw::List(vec!["b".into()]), listing(&["a", "b"]));
    press(&mut d, KeyCode::Char(' '));
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetModels {
            account: "work".into(),
            models: None,
        }
    );
    d.finish(Outcome::Failed("nope".into()));
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Char(' '));
    // Switch `b` off; the list is empty.
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Char(' '));
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert!(
        text(&d).contains("empty list offers no model"),
        "{}",
        text(&d)
    );
}

#[test]
fn a_failed_listing_still_opens_the_editor_with_the_current_list_and_a_name_can_be_added() {
    let mut d = open_models(
        Raw::List(vec!["b".into()]),
        Probe::Failed("connection refused".into()),
    );
    let shown = text(&d);
    assert!(
        shown.contains("the listing failed: connection refused"),
        "{shown}"
    );
    assert!(
        shown.contains("[x] b") && !shown.contains("not in the listing"),
        "{shown}"
    );
    d.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    type_text(&mut d, "prod");
    press(&mut d, KeyCode::Enter);
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetModels {
            account: "work".into(),
            models: Some(vec!["b".into(), "prod".into()]),
        }
    );
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn lines_of(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

fn rendered(d: &AccountsScreen, max_rows: usize) -> Vec<String> {
    lines_of(&d.body(99, max_rows, &Theme::default()))
}

fn big_models(count: usize) -> AccountsScreen {
    let ids: Vec<String> = (0..count).map(|i| format!("m{i:03}")).collect();
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    open_models(Raw::Unset, listing(&refs))
}

fn selected_row(shown: &[String]) -> Option<&String> {
    shown.iter().find(|l| l.contains("> ") && l.contains("m"))
}

#[test]
fn a_long_models_list_keeps_the_selection_in_view() {
    let mut d = big_models(200);
    let shown = rendered(&d, 10);
    assert!(shown.len() <= 10, "{shown:?}");
    for _ in 0..30 {
        press(&mut d, KeyCode::Down);
    }
    let shown = rendered(&d, 10);
    assert!(shown.len() <= 10, "{shown:?}");
    assert!(
        shown
            .iter()
            .any(|l| l.contains("> ") && l.contains("[ ] m028")),
        "{shown:?}"
    );
    assert!(
        shown
            .iter()
            .any(|l| l.contains("↑ ") && l.contains(" more")),
        "{shown:?}"
    );
    assert!(
        shown
            .iter()
            .any(|l| l.contains("↓ ") && l.contains(" more")),
        "{shown:?}"
    );
    press(&mut d, KeyCode::PageDown);
    let shown = rendered(&d, 10);
    assert!(shown.len() <= 10, "{shown:?}");
    assert!(selected_row(&shown).is_some(), "{shown:?}");
    press(&mut d, KeyCode::End);
    let shown = rendered(&d, 10);
    assert!(shown.len() <= 10, "{shown:?}");
    assert!(
        shown
            .iter()
            .any(|l| l.contains("+ add a name") && l.starts_with('>')),
        "{shown:?}"
    );
    press(&mut d, KeyCode::Up);
    let shown = rendered(&d, 10);
    assert!(
        shown
            .iter()
            .any(|l| l.starts_with('>') && l.contains("[ ] m199")),
        "{shown:?}"
    );
    press(&mut d, KeyCode::Home);
    let shown = rendered(&d, 10);
    assert!(shown.iter().any(|l| l.contains("[ ] m000")), "{shown:?}");
    assert!(
        shown
            .iter()
            .any(|l| l.contains("↓ ") && l.contains(" more")),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|l| l.contains('↑')), "{shown:?}");
}

#[test]
fn typing_filters_the_models_and_esc_clears_before_it_leaves() {
    let mut d = open_models(
        Raw::Unset,
        listing(&[
            "anthropic/Opus",
            "anthropic/sonnet",
            "openai/gpt",
            "openai/OPUS-mini",
        ]),
    );
    assert!(text(&d).contains("4 of 4"), "{}", text(&d));
    type_text(&mut d, "opus");
    let shown = text(&d);
    assert!(shown.contains("2 of 4"), "{shown}");
    assert!(
        shown.contains("> ") && shown.contains("[ ] anthropic/Opus"),
        "{shown}"
    );
    assert!(!shown.contains("sonnet"), "{shown}");
    press(&mut d, KeyCode::Char(' '));
    press(&mut d, KeyCode::Backspace);
    assert!(text(&d).contains("2 of 4"), "{}", text(&d));
    press(&mut d, KeyCode::Backspace);
    press(&mut d, KeyCode::Backspace);
    press(&mut d, KeyCode::Backspace);
    assert!(text(&d).contains("4 of 4"), "{}", text(&d));
    type_text(&mut d, "gpt");
    assert_eq!(d.field(), Some(("filter: ", "gpt".to_string())));
    assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::None);
    assert!(text(&d).contains("4 of 4"), "{}", text(&d));
    assert!(matches!(d.screen, Screen::Models(_)));
    // The draft changed, so the second Esc asks before discarding it.
    press(&mut d, KeyCode::Esc);
    assert!(
        text(&d).contains("discard unsaved changes?"),
        "{}",
        text(&d)
    );
    press(&mut d, KeyCode::Char('y'));
    assert!(matches!(d.screen, Screen::List));
}

#[test]
fn checked_models_the_filter_hides_are_still_saved() {
    let mut d = open_models(Raw::Unset, listing(&["a", "b", "c"]));
    type_text(&mut d, "a");
    press(&mut d, KeyCode::Char(' '));
    press(&mut d, KeyCode::Backspace);
    type_text(&mut d, "b");
    press(&mut d, KeyCode::Char(' '));
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetModels {
            account: "work".into(),
            models: Some(vec!["a".into(), "b".into()]),
        }
    );
}

#[test]
fn no_match_offers_the_query_as_a_name() {
    let mut d = open_models(Raw::Unset, listing(&["a", "b"]));
    type_text(&mut d, "zed");
    let shown = text(&d);
    assert!(shown.contains("no model matches \"zed\""), "{shown}");
    assert!(
        shown.contains("> ") && shown.contains("+ add \"zed\"…"),
        "{shown}"
    );
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    assert_eq!(d.field(), Some(("name: ", "zed".to_string())));
    press(&mut d, KeyCode::Esc);
    press(&mut d, KeyCode::Char(' '));
    assert_eq!(d.field(), Some(("name: ", "zed".to_string())));
    assert_eq!(press(&mut d, KeyCode::Enter), AccountsKey::None);
    let shown = text(&d);
    assert!(shown.contains("[x] zed"), "{shown}");
    assert!(shown.contains("3 of 3"), "{shown}");
    assert_eq!(d.field(), Some(("filter: ", String::new())));
    assert!(
        shown
            .lines()
            .any(|l| l.starts_with('>') && l.contains("zed")),
        "{shown}"
    );
}

#[test]
fn a_query_equal_to_an_id_offers_no_prefilled_name_and_ctrl_a_adds() {
    let mut d = open_models(Raw::Unset, listing(&["a", "ab"]));
    type_text(&mut d, "ajk");
    assert!(
        text(&d).contains("no model matches \"ajk\""),
        "{}",
        text(&d)
    );
    press(&mut d, KeyCode::Backspace);
    press(&mut d, KeyCode::Backspace);
    press(&mut d, KeyCode::Backspace);
    type_text(&mut d, "a");
    assert!(text(&d).contains("+ add a name…"), "{}", text(&d));
    d.handle_key(ctrl('a'));
    assert_eq!(d.field(), Some(("name: ", String::new())));
    press(&mut d, KeyCode::Esc);
    press(&mut d, KeyCode::Char('b'));
    d.handle_key(ctrl('a'));
    assert_eq!(d.field(), Some(("name: ", String::new())));
    press(&mut d, KeyCode::Esc);
    press(&mut d, KeyCode::Backspace);
    type_text(&mut d, "x");
    d.handle_key(ctrl('a'));
    assert_eq!(d.field(), Some(("name: ", "ax".to_string())));
}

#[test]
fn tab_reviews_the_checked_models_from_a_snapshot() {
    let mut d = open_models(
        Raw::List(vec!["b".into(), "c".into()]),
        listing(&["a", "b", "c", "d"]),
    );
    press(&mut d, KeyCode::Tab);
    let shown = text(&d);
    assert!(
        shown.contains("checked only") && shown.contains("2 of 4"),
        "{shown}"
    );
    assert!(!shown.contains("[ ] a"), "{shown}");
    press(&mut d, KeyCode::Char(' '));
    let shown = text(&d);
    assert!(
        shown
            .lines()
            .any(|l| l.starts_with('>') && l.contains("[ ] b")),
        "{shown}"
    );
    press(&mut d, KeyCode::Char(' '));
    assert!(
        text(&d)
            .lines()
            .any(|l| l.starts_with('>') && l.contains("[x] b"))
    );
    press(&mut d, KeyCode::Char(' '));
    type_text(&mut d, "c");
    assert!(text(&d).contains("1 of 4"), "{}", text(&d));
    press(&mut d, KeyCode::Esc);
    press(&mut d, KeyCode::Tab);
    assert!(text(&d).contains("[ ] a"), "{}", text(&d));
    press(&mut d, KeyCode::Tab);
    let shown = text(&d);
    assert!(
        shown.contains("1 of 4") && !shown.contains("[ ] b"),
        "{shown}"
    );
}

fn plain_lines(n: usize) -> Vec<Line<'static>> {
    (0..n).map(|i| Line::raw(format!("row{i}"))).collect()
}

#[test]
fn the_window_keeps_the_selection_and_marks_what_is_hidden() {
    let dim = Style::default();
    let n = 200;
    for room in [1usize, 2, 4, 10] {
        for selected in [0, room.saturating_sub(2), room - 1, 100, n - room, n - 1] {
            let out = lines_of(&window(plain_lines(n), selected, room, dim));
            assert!(out.len() <= room, "room {room} sel {selected}: {out:?}");
            assert!(
                out.contains(&format!("row{selected}")),
                "room {room} sel {selected}: {out:?}"
            );
            if room >= 3 {
                let first = out.iter().find(|l| l.starts_with("row")).expect("rows");
                let last = out.iter().rfind(|l| l.starts_with("row")).expect("rows");
                let first: usize = first[3..].parse().expect("index");
                let last: usize = last[3..].parse().expect("index");
                let up = out.iter().find(|l| l.contains('↑'));
                let down = out.iter().find(|l| l.contains('↓'));
                assert_eq!(up.is_some(), first > 0, "{out:?}");
                assert_eq!(down.is_some(), last < n - 1, "{out:?}");
                if let Some(up) = up {
                    assert!(up.contains(&format!("↑ {first} more")), "{out:?}");
                }
                if let Some(down) = down {
                    assert!(
                        down.contains(&format!("↓ {} more", n - 1 - last)),
                        "{out:?}"
                    );
                }
            }
        }
    }
    let out = lines_of(&window(plain_lines(n), 5, 10, dim));
    assert_eq!(out[8], "row8");
    assert!(out[9].contains("↓ 191 more"), "{out:?}");
    assert!(!out.iter().any(|l| l.contains('↑')));
    assert_eq!(window(plain_lines(3), 9, 5, dim).len(), 3);
}

#[test]
fn the_map_editor_keeps_the_selected_pair_in_view() {
    let mut d = on_work_detail();
    let pairs: Vec<(String, String)> = (0..50).map(|i| (format!("k{i:02}"), "v".into())).collect();
    d.screen = Screen::Map(MapEdit {
        account: "work".into(),
        key: "wires",
        original: pairs.clone(),
        pairs,
        selected: ListCursor::default(),
        typing: None,
        discard_ask: false,
        error: None,
    });
    let shown = rendered(&d, 8);
    assert!(shown.len() <= 8, "{shown:?}");
    press(&mut d, KeyCode::End);
    let shown = rendered(&d, 8);
    assert!(shown.len() <= 8, "{shown:?}");
    assert!(shown.iter().any(|l| l.starts_with("> k49")), "{shown:?}");
    press(&mut d, KeyCode::PageUp);
    let shown = rendered(&d, 8);
    assert!(shown.len() <= 8, "{shown:?}");
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    let at = edit.selected.get();
    assert!((40..49).contains(&at), "{at}");
    assert!(
        shown.iter().any(|l| l.starts_with(&format!("> k{at:02}"))),
        "{shown:?}"
    );
}

#[test]
fn the_kind_list_keeps_the_selected_kind_in_view() {
    let mut d = dialog();
    press(&mut d, KeyCode::Char('a'));
    assert!(matches!(d.screen, Screen::Kind { .. }));
    let max = 5;
    let shown = rendered(&d, max);
    assert!(shown.len() <= max, "{shown:?}");
    press(&mut d, KeyCode::End);
    let shown = rendered(&d, max);
    assert!(shown.len() <= max, "{shown:?}");
    let last = accounts::kinds()
        .last()
        .expect("kinds")
        .as_str()
        .to_string();
    assert!(shown.iter().any(|l| l.contains(&last)), "{shown:?}");
}

#[test]
fn paging_keys_move_the_account_list_and_the_fields() {
    let many: Vec<AccountRow> = (0..30)
        .map(|i| row(&format!("a{i:02}"), "anthropic", SignInState::KeyStored))
        .collect();
    let mut d = AccountsScreen::new(many, None).0;
    assert_eq!(
        press(&mut d, KeyCode::PageDown),
        AccountsKey::LoadDetail("a14".into())
    );
    press(&mut d, KeyCode::End);
    assert_eq!(d.selected.get(), 30);
    press(&mut d, KeyCode::Home);
    assert_eq!(d.selected.get(), 0);
    let mut d = on_work_detail();
    press(&mut d, KeyCode::Tab);
    press(&mut d, KeyCode::End);
    let last = d.selected_detail().expect("detail").fields.len() - 1;
    assert_eq!(d.field.get(), last);
    press(&mut d, KeyCode::PageUp);
    assert_eq!(d.field.get(), 0);
}

#[test]
fn a_cli_account_labels_the_models_options_as_narrowing() {
    let mut all = rows();
    all.push(row(
        "claude",
        "claude-subscription",
        SignInState::ExternalCli,
    ));
    let mut d = AccountsScreen::new(all, None).0;
    select(&mut d, "claude");
    let mut detail = detail_of("claude", "claude-subscription", DefinedIn::UserFile);
    detail.fields = vec![field_view("models", "every", Raw::Unset)];
    d.finish(Outcome::Detail(Box::new(detail)));
    press(&mut d, KeyCode::Char('e'));
    d.finish(Outcome::Listed {
        account: "claude".into(),
        probe: listing(&["sonnet"]),
    });
    let shown = text(&d);
    assert!(shown.contains("every model the CLI offers"), "{shown}");
    assert!(shown.contains("narrow to these"), "{shown}");
}

#[test]
fn t_tests_the_connection_and_the_answer_is_shown_in_the_detail() {
    let mut d = on_work_detail();
    assert_eq!(
        press(&mut d, KeyCode::Char('t')),
        AccountsKey::Probe("work".into())
    );
    assert!(text(&d).contains("asking `work`"));
    d.finish(Outcome::Listed {
        account: "work".into(),
        probe: listing(&["a", "b"]),
    });
    assert!(
        wide_text(&d, 120).contains("✓ 2 models"),
        "{}",
        wide_text(&d, 120)
    );
    press(&mut d, KeyCode::Char('t'));
    d.finish(Outcome::Listed {
        account: "work".into(),
        probe: Probe::Unauthorized,
    });
    assert!(wide_text(&d, 120).contains("✗ the provider refused the credential"));
}

#[test]
fn a_map_editor_collects_pairs_and_sends_a_table() {
    let mut d = dialog();
    select(&mut d, "work");
    let mut detail = detail_of("work", "anthropic", DefinedIn::UserFile);
    detail.fields = vec![field_view("model_facts", "none", Raw::Unset)];
    d.finish(Outcome::Detail(Box::new(detail)));
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    press(&mut d, KeyCode::Enter);
    press(&mut d, KeyCode::Char('a'));
    type_text(&mut d, "prod-opus");
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "claude-opus-5-5");
    press(&mut d, KeyCode::Enter);
    let AccountsKey::SetTable {
        account,
        key,
        table,
    } = press(&mut d, KeyCode::Enter)
    else {
        panic!("a table is sent");
    };
    assert_eq!((account.as_str(), key), ("work", "model_facts"));
    assert_eq!(table["prod-opus"].as_str(), Some("claude-opus-5-5"));
}

#[test]
fn the_account_requests_compare_by_what_they_would_write() {
    let a = AccountsKey::SetField {
        account: "w".into(),
        key: "think",
        value: Some(Value::from(true)),
    };
    assert_eq!(a, a.clone());
    assert_ne!(
        a,
        AccountsKey::SetField {
            account: "w".into(),
            key: "think",
            value: Some(Value::from(false)),
        }
    );
}

#[test]
fn a_renamed_account_keeps_the_selection_on_it() {
    let mut d = dialog();
    select(&mut d, "work");
    let renamed = vec![
        row("go", "opencode-go", SignInState::NotSignedIn),
        row("home", "anthropic", SignInState::KeyStored),
        row("local", "ollama", SignInState::NoKeyNeeded),
    ];
    d.finish(Outcome::Rows(renamed));
    let next = d.finish(Outcome::Renamed {
        from: "work".into(),
        to: "home".into(),
    });
    assert_eq!(next, AccountsKey::LoadDetail("home".into()));
    assert_eq!(d.selected_account().as_deref(), Some("home"));
    assert!(
        text(&d).contains("renamed `work` to `home`"),
        "{}",
        text(&d)
    );
}

#[test]
fn dismissing_a_message_after_a_rows_refresh_reloads_the_detail() {
    let mut d = dialog();
    select(&mut d, "work");
    d.finish(Outcome::Rows(rows()));
    d.finish(Outcome::Done("done".into()));
    let next = d.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(next, AccountsKey::LoadDetail("work".into()));
}

#[test]
fn show_account_and_start_log_out_open_on_the_named_account() {
    let (mut d, _) = AccountsScreen::new(rows(), None);
    assert_eq!(
        d.show_account("work"),
        AccountsKey::LoadDetail("work".into())
    );
    assert_eq!(d.focus, Focus::Fields);
    let (mut d, _) = AccountsScreen::new(rows(), None);
    d.start_log_out("work");
    assert!(text(&d).contains("Log out of `work`"));
    assert_eq!(
        press(&mut d, KeyCode::Char('y')),
        AccountsKey::LogOut("work".into())
    );
    let (mut d, _) = AccountsScreen::new(rows(), None);
    d.start_log_out("nope");
    assert!(text(&d).contains("unknown account `nope`"));
}

#[test]
fn a_saved_confirmed_edit_leaves_the_question_and_esc_then_closes_the_screen() {
    let mut d = on_work_detail();
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    assert_eq!(press(&mut d, KeyCode::Delete), AccountsKey::None);
    press(&mut d, KeyCode::Char('y'));
    d.finish(Outcome::Detail(Box::new(detail_of(
        "work",
        "anthropic",
        DefinedIn::UserFile,
    ))));
    assert!(matches!(d.screen, Screen::List));
    assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::None);
    assert_eq!(press(&mut d, KeyCode::Esc), AccountsKey::Close);
}

#[test]
fn an_altgr_character_reaches_a_text_field() {
    crate::input::with_altgr(true, || {
        let mut d = dialog();
        select(&mut d, "work");
        press(&mut d, KeyCode::Enter);
        d.handle_key(KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert_eq!(
            press(&mut d, KeyCode::Enter),
            AccountsKey::StoreKey {
                account: "work".into(),
                key: Secret::new("@"),
            }
        );
    });
}

fn map_editor() -> AccountsScreen {
    let mut d = dialog();
    select(&mut d, "work");
    let mut detail = detail_of("work", "anthropic", DefinedIn::UserFile);
    detail.fields = vec![field_view("model_facts", "none", Raw::Unset)];
    d.finish(Outcome::Detail(Box::new(detail)));
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    press(&mut d, KeyCode::Enter);
    d
}

fn add_pair(d: &mut AccountsScreen, name: &str, value: &str) {
    press(d, KeyCode::Char('a'));
    type_text(d, name);
    press(d, KeyCode::Enter);
    type_text(d, value);
    press(d, KeyCode::Enter);
}

#[test]
fn d_does_nothing_in_the_fields_pane_or_with_ctrl_on_the_list() {
    let mut d = on_work_detail();
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    assert_eq!(d.focus, Focus::Fields);
    press(&mut d, KeyCode::Char('d'));
    assert!(matches!(d.screen, Screen::List));
    assert_eq!(d.focus, Focus::Fields);
    assert!(!text(&d).contains("Remove account"), "{}", text(&d));

    let mut d = dialog();
    select(&mut d, "go");
    d.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(matches!(d.screen, Screen::List));
    assert!(!text(&d).contains("Remove account"), "{}", text(&d));
    press(&mut d, KeyCode::Char('d'));
    assert!(text(&d).contains("Remove account `go`"), "{}", text(&d));
}

#[test]
fn the_map_editor_removes_with_x_and_del_but_not_d_or_a_modified_x() {
    let mut d = map_editor();
    press(&mut d, KeyCode::Char('d'));
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    assert!(edit.pairs.is_empty());

    add_pair(&mut d, "k", "v");
    press(&mut d, KeyCode::Char('d'));
    d.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
    d.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    assert_eq!(edit.pairs.len(), 1);
    press(&mut d, KeyCode::Char('x'));
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    assert!(edit.pairs.is_empty());

    add_pair(&mut d, "k", "v");
    press(&mut d, KeyCode::Delete);
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    assert!(edit.pairs.is_empty());
}

#[test]
fn escaping_a_dirty_map_draft_asks_before_discarding() {
    let mut d = map_editor();
    press(&mut d, KeyCode::Esc);
    assert!(matches!(d.screen, Screen::List));

    let mut d = map_editor();
    add_pair(&mut d, "k", "v");
    press(&mut d, KeyCode::Esc);
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    assert!(edit.discard_ask);
    assert!(
        text(&d).contains("discard unsaved changes?"),
        "{}",
        text(&d)
    );
    // Any other key while asking is ignored, so a stray letter cannot open the typing prompt.
    press(&mut d, KeyCode::Char('a'));
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    assert!(edit.discard_ask && edit.typing.is_none());
    // n keeps editing.
    press(&mut d, KeyCode::Char('n'));
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    assert!(!edit.discard_ask);
    // Esc while asking keeps editing too.
    press(&mut d, KeyCode::Esc);
    press(&mut d, KeyCode::Esc);
    let Screen::Map(edit) = &d.screen else {
        panic!()
    };
    assert!(!edit.discard_ask);
    // y discards and leaves.
    press(&mut d, KeyCode::Esc);
    press(&mut d, KeyCode::Char('y'));
    assert!(matches!(d.screen, Screen::List));

    // A changed draft still saves on Enter.
    let mut d = map_editor();
    add_pair(&mut d, "k", "v");
    assert!(matches!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetTable { .. }
    ));

    // The discard line is counted in the body budget.
    let mut d = map_editor();
    let pairs: Vec<(String, String)> = (0..50).map(|i| (format!("k{i:02}"), "v".into())).collect();
    d.screen = Screen::Map(MapEdit {
        account: "work".into(),
        key: "wires",
        pairs,
        original: Vec::new(),
        selected: ListCursor::default(),
        typing: None,
        discard_ask: true,
        error: None,
    });
    let shown = rendered(&d, 8);
    assert!(shown.len() <= 8, "{shown:?}");
    assert!(
        shown.iter().any(|l| l.contains("discard unsaved changes?")),
        "{shown:?}"
    );
}

#[test]
fn del_removes_the_selected_model_row_but_never_an_option_or_the_add_row() {
    // Under "only these", a hand-added name is taken back out and Enter saves without it.
    let mut d = open_models(Raw::List(vec!["b".into()]), listing(&["a", "b", "c"]));
    type_text(&mut d, "aa");
    press(&mut d, KeyCode::Char(' '));
    press(&mut d, KeyCode::Enter);
    assert!(text(&d).contains("[x] aa"), "{}", text(&d));
    press(&mut d, KeyCode::Delete);
    let shown = text(&d);
    assert!(!shown.contains("aa"), "{shown}");
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetModels {
            account: "work".into(),
            models: Some(vec!["b".into()]),
        }
    );

    // Under "every model", deleting a row turns the rest into the checked list.
    let mut d = open_models(Raw::Unset, listing(&["a", "b", "c"]));
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Delete);
    assert!(text(&d).contains("only these"), "{}", text(&d));
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetModels {
            account: "work".into(),
            models: Some(vec!["b".into(), "c".into()]),
        }
    );

    // On the two option rows and the add row, Del does nothing.
    let mut d = open_models(Raw::Unset, listing(&["a", "b"]));
    press(&mut d, KeyCode::Delete);
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Delete);
    press(&mut d, KeyCode::End);
    let Screen::Models(edit) = &d.screen else {
        panic!()
    };
    assert_eq!(edit.selected.get(), 4);
    press(&mut d, KeyCode::Delete);
    let Screen::Models(edit) = &d.screen else {
        panic!()
    };
    assert_eq!(edit.items.len(), 2);
    assert!(!edit.only);
}

#[test]
fn escaping_a_dirty_models_draft_asks_before_discarding() {
    let mut d = open_models(Raw::Unset, listing(&["a", "b"]));
    press(&mut d, KeyCode::Esc);
    assert!(matches!(d.screen, Screen::List));

    let mut d = open_models(Raw::Unset, listing(&["a", "b", "c"]));
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Char(' '));
    type_text(&mut d, "a");
    // A non-empty filter clears first, without asking.
    press(&mut d, KeyCode::Esc);
    let Screen::Models(edit) = &d.screen else {
        panic!()
    };
    assert!(edit.query.is_empty() && !edit.discard_ask);
    // The next Esc asks, and the discard line stays inside the body budget.
    press(&mut d, KeyCode::Esc);
    let Screen::Models(edit) = &d.screen else {
        panic!()
    };
    assert!(edit.discard_ask);
    let shown = rendered(&d, 10);
    assert!(shown.len() <= 10, "{shown:?}");
    assert!(
        shown.iter().any(|l| l.contains("discard unsaved changes?")),
        "{shown:?}"
    );
    // Any other key while asking is ignored.
    press(&mut d, KeyCode::Char('z'));
    let Screen::Models(edit) = &d.screen else {
        panic!()
    };
    assert!(edit.discard_ask && edit.query.is_empty());
    // n keeps editing, and Esc clears the question too.
    press(&mut d, KeyCode::Char('n'));
    let Screen::Models(edit) = &d.screen else {
        panic!()
    };
    assert!(!edit.discard_ask);
    press(&mut d, KeyCode::Esc);
    press(&mut d, KeyCode::Esc);
    let Screen::Models(edit) = &d.screen else {
        panic!()
    };
    assert!(!edit.discard_ask);
    // y discards and leaves.
    press(&mut d, KeyCode::Esc);
    press(&mut d, KeyCode::Char('y'));
    assert!(matches!(d.screen, Screen::List));

    // A changed draft still saves on Enter.
    let mut d = open_models(Raw::Unset, listing(&["a", "b"]));
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Down);
    press(&mut d, KeyCode::Char(' '));
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::SetModels {
            account: "work".into(),
            models: Some(vec!["a".into()]),
        }
    );
}

#[test]
fn the_dialog_text_fields_take_delete_and_caret_keys() {
    // Add flow: the name and base URL fields.
    let mut d = dialog();
    pick_kind(&mut d, "openai-compatible");
    type_text(&mut d, "ab");
    press(&mut d, KeyCode::Left);
    press(&mut d, KeyCode::Delete);
    assert!(text(&d).contains("name: a▏"), "{}", text(&d));
    type_text(&mut d, "cd");
    assert!(text(&d).contains("name: acd▏"), "{}", text(&d));
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "htp");
    press(&mut d, KeyCode::Left);
    type_text(&mut d, "t");
    assert!(text(&d).contains("base URL: htt▏p"), "{}", text(&d));
    press(&mut d, KeyCode::End);
    assert!(text(&d).contains("base URL: http▏"), "{}", text(&d));

    // Rename.
    let mut d = on_work_detail();
    press(&mut d, KeyCode::Char('r'));
    press(&mut d, KeyCode::Home);
    press(&mut d, KeyCode::Right);
    assert!(text(&d).contains("new name: w▏ork"), "{}", text(&d));
    press(&mut d, KeyCode::Delete);
    assert!(text(&d).contains("new name: w▏rk"), "{}", text(&d));

    // The edit field.
    let mut d = on_work_detail();
    wide_text(&d, 120);
    press(&mut d, KeyCode::Tab);
    press(&mut d, KeyCode::Enter);
    press(&mut d, KeyCode::Home);
    press(&mut d, KeyCode::Right);
    assert!(
        text(&d).contains("base_url: h▏ttps://example.test"),
        "{}",
        text(&d)
    );
    press(&mut d, KeyCode::Delete);
    assert!(
        text(&d).contains("base_url: h▏tps://example.test"),
        "{}",
        text(&d)
    );
    press(&mut d, KeyCode::End);
    press(&mut d, KeyCode::Backspace);
    assert!(
        text(&d).contains("base_url: htps://example.tes▏"),
        "{}",
        text(&d)
    );

    // The map editor's name and value lines.
    let mut d = map_editor();
    press(&mut d, KeyCode::Char('a'));
    type_text(&mut d, "ab");
    press(&mut d, KeyCode::Home);
    type_text(&mut d, "x");
    press(&mut d, KeyCode::Delete);
    assert!(text(&d).contains("> name: x▏b"), "{}", text(&d));
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "cd");
    press(&mut d, KeyCode::Left);
    type_text(&mut d, "e");
    assert!(text(&d).contains("> value: ce▏d"), "{}", text(&d));
    press(&mut d, KeyCode::Enter);

    // The models editor's added name.
    let mut d = open_models(Raw::Unset, listing(&["a", "b"]));
    d.handle_key(ctrl('a'));
    type_text(&mut d, "xy");
    press(&mut d, KeyCode::Left);
    press(&mut d, KeyCode::Delete);
    assert!(text(&d).contains("name: x▏"), "{}", text(&d));

    // The sign-in key field, drawn as bullets: the caret moves among the mask, Delete edits
    // the key underneath it, and what is stored is the edited text.
    let mut d = dialog();
    select(&mut d, "work");
    press(&mut d, KeyCode::Enter);
    type_text(&mut d, "sk-ab");
    press(&mut d, KeyCode::Left);
    press(&mut d, KeyCode::Left);
    assert!(text(&d).contains("•••▏••"), "{}", text(&d));
    press(&mut d, KeyCode::Delete);
    assert!(text(&d).contains("•••▏•"), "{}", text(&d));
    assert_eq!(
        press(&mut d, KeyCode::Enter),
        AccountsKey::StoreKey {
            account: "work".into(),
            key: Secret::new("sk-b"),
        }
    );
}
