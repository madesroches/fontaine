//! The accounts screen: the configured accounts and what each authenticates with, the keys each
//! one's kind accepts, and the actions on them (add, log in, log out, rename, edit, test,
//! remove). It is a pure state machine: keys and results go in, requests for the host to carry
//! out come out, and nothing here touches a file, the network or the session. The `/accounts`
//! overlay and the pre-session setup screen both host it.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

use fontaine_sdk::core::account_fields::{self, FieldEdit, Group, Raw};
use fontaine_sdk::core::accounts::{
    self, AccountDetail, AccountRow, BaseUrlPolicy, DefinedIn, NewAccount, Probe, SignInState,
    SignInStep,
};
use fontaine_sdk::core::config::AccountKind;
use fontaine_sdk::core::providers::{self as accounts_providers, CredentialPolicy};
use fontaine_sdk::tools::error_chain::chain;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use toml_edit::{Table, Value};

use crate::input::typed_char;
use crate::picker::{self, ListCursor};
use crate::text::clip;
use crate::theme::Theme;

/// A secret typed or pasted into the dialog. It has no `Display` and its `Debug` is redacted, so
/// it cannot be formatted into a log line or a transcript by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Secret {
        Secret(text.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The width from which the list and the detail share the screen.
const WIDE_MIN: usize = 100;
/// The columns of the list pane in the wide layout, divider included.
const LIST_COLUMNS: usize = 39;

/// What the screen asks its host to do.
#[derive(Clone, Debug)]
pub enum AccountsKey {
    None,
    Close,
    Add(NewAccount),
    StoreKey {
        account: String,
        key: Secret,
    },
    SignIn(String),
    /// Run the external login's preflight (the Claude CLI's checks) for this account.
    ExternalCheck(String),
    /// The user accepted running the external program's own login for this account.
    ExternalLogin(String),
    CancelSignIn,
    LogOut(String),
    Remove(String),
    /// Choose a model of this account.
    PickModel(String),
    /// Read the account's detail again; answered with [`Outcome::Detail`].
    LoadDetail(String),
    /// Sets (`Some`) or removes one key of `[accounts.<account>]`.
    SetField {
        account: String,
        key: &'static str,
        value: Option<Value>,
    },
    /// Sets (`Some((cert, key))`) or removes `client_cert` and `client_key` together, since
    /// one without the other does not load.
    SetClientIdentity {
        account: String,
        identity: Option<(String, String)>,
    },
    /// Replaces one table-valued key (`context_editing`, `model_facts`, `wires`).
    SetTable {
        account: String,
        key: &'static str,
        table: Table,
    },
    /// Sets the `models` list; `None` removes it, so the provider's own listing applies.
    SetModels {
        account: String,
        models: Option<Vec<String>>,
    },
    Rename {
        from: String,
        to: String,
    },
    /// Asks the account for its models; answered with [`Outcome::Listed`].
    Probe(String),
    /// Asks like [`AccountsKey::Probe`], for the models editor.
    OpenModels(String),
}

// `toml_edit`'s values have no equality of their own; the text they render to is what is written.
impl PartialEq for AccountsKey {
    fn eq(&self, other: &Self) -> bool {
        use AccountsKey::*;
        match (self, other) {
            (None, None) | (Close, Close) | (CancelSignIn, CancelSignIn) => true,
            (Add(a), Add(b)) => a == b,
            (
                StoreKey {
                    account: a,
                    key: ka,
                },
                StoreKey {
                    account: b,
                    key: kb,
                },
            ) => a == b && ka == kb,
            (SignIn(a), SignIn(b))
            | (ExternalCheck(a), ExternalCheck(b))
            | (ExternalLogin(a), ExternalLogin(b))
            | (LogOut(a), LogOut(b))
            | (Remove(a), Remove(b))
            | (PickModel(a), PickModel(b))
            | (LoadDetail(a), LoadDetail(b))
            | (Probe(a), Probe(b))
            | (OpenModels(a), OpenModels(b)) => a == b,
            (
                SetField {
                    account: a,
                    key: ka,
                    value: va,
                },
                SetField {
                    account: b,
                    key: kb,
                    value: vb,
                },
            ) => {
                a == b
                    && ka == kb
                    && va.as_ref().map(ToString::to_string) == vb.as_ref().map(ToString::to_string)
            }
            (
                SetTable {
                    account: a,
                    key: ka,
                    table: ta,
                },
                SetTable {
                    account: b,
                    key: kb,
                    table: tb,
                },
            ) => a == b && ka == kb && ta.to_string() == tb.to_string(),
            (
                SetModels {
                    account: a,
                    models: ma,
                },
                SetModels {
                    account: b,
                    models: mb,
                },
            ) => a == b && ma == mb,
            (Rename { from: fa, to: ta }, Rename { from: fb, to: tb }) => fa == fb && ta == tb,
            (
                SetClientIdentity {
                    account: a,
                    identity: ia,
                },
                SetClientIdentity {
                    account: b,
                    identity: ib,
                },
            ) => a == b && ia == ib,
            _ => false,
        }
    }
}

impl Eq for AccountsKey {}

/// What the host tells the screen back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The accounts, freshly listed.
    Rows(Vec<AccountRow>),
    /// The account is in the settings now (its row is already in the last `Rows`); log in to it.
    Added {
        account: String,
    },
    /// A step of the running sign-in.
    Step(SignInStep),
    /// A key was stored or a sign-in finished.
    LoggedIn {
        account: String,
        summary: String,
    },
    /// A log-out or removal went through.
    Done(String),
    Failed(String),
    /// Nobody is signed in to the account's external program; offer to run `login` (the command
    /// as typed). A decline ends as the failure `reason`.
    OfferLogin {
        account: String,
        login: String,
        reason: String,
    },
    /// What the detail pane shows of one account, freshly read. After a save it also ends the
    /// editor that sent it.
    Detail(Box<AccountDetail>),
    /// The account's answer to a test or to the models editor's listing.
    Listed {
        account: String,
        probe: Probe,
    },
    /// The account has its new name now (its row is already in the last `Rows`).
    Renamed {
        from: String,
        to: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Confirm {
    LogOut,
    Remove,
    /// Take a key back to its default.
    Reset {
        key: &'static str,
    },
    /// Take `client_cert` and `client_key` back to their defaults together.
    ResetIdentity,
    /// A new `base_url` drops the stored credential.
    BaseUrl {
        value: Option<String>,
    },
    Rename {
        to: String,
    },
}

#[derive(Clone, Copy)]
enum TextKind {
    Text(fn(&str) -> Result<(), String>),
    Path,
    Int { min: u32 },
}

struct TextEdit {
    account: String,
    key: &'static str,
    kind: TextKind,
    input: String,
    error: Option<String>,
    /// Set while asking for the second half of the client certificate pair: the key already
    /// typed and its path. Nothing is written until both are in.
    first: Option<(&'static str, String)>,
}

struct MapTyping {
    /// The pair being changed; `None` for a new one.
    index: Option<usize>,
    name: String,
    value: String,
    on_value: bool,
}

struct MapEdit {
    account: String,
    key: &'static str,
    pairs: Vec<(String, String)>,
    selected: ListCursor,
    typing: Option<MapTyping>,
    error: Option<String>,
}

struct ModelItem {
    id: String,
    on: bool,
    /// The current list names it, but the provider's listing does not.
    unlisted: bool,
}

struct ModelsEdit {
    account: String,
    /// The provider's own listing is narrowed to the checked entries; unchecked, it applies whole.
    only: bool,
    items: Vec<ModelItem>,
    /// 0 and 1 are the two options, then the items, then "add a name".
    selected: ListCursor,
    adding: Option<String>,
    /// Whether the provider's listing was read; without it only the current names are offered.
    has_listing: bool,
    /// Why the listing is missing, when it is.
    note: Option<String>,
    error: Option<String>,
    /// The kind's list only narrows what the CLI offers.
    narrows: bool,
    query: String,
    /// The ids shown while reviewing the checked models: a snapshot taken when Tab turns the
    /// view on, so a model unchecked there stays in view and a second Space re-checks it.
    checked_only: Option<HashSet<String>>,
}

impl ModelsEdit {
    /// Indices into `items` that the filter and `checked_only` keep, in order.
    fn matches(&self) -> Vec<usize> {
        let query = self.query.to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                self.checked_only
                    .as_ref()
                    .is_none_or(|snapshot| snapshot.contains(&item.id))
                    && item.id.to_lowercase().contains(&query)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// The query, when the add row offers it as a new name.
    fn add_offer(&self) -> Option<&str> {
        (!self.query.is_empty() && !self.items.iter().any(|item| item.id == self.query))
            .then_some(self.query.as_str())
    }

    /// The name field's starting text: the offered query, else empty.
    fn start_adding(&mut self) {
        self.adding = Some(self.add_offer().unwrap_or_default().to_string());
    }
}

enum Screen {
    List,
    Kind {
        selected: ListCursor,
    },
    Name {
        kind: AccountKind,
        input: String,
        error: Option<String>,
    },
    BaseUrl {
        kind: AccountKind,
        name: String,
        input: String,
        error: Option<String>,
    },
    Key {
        account: String,
        input: String,
        error: Option<String>,
    },
    Waiting {
        account: String,
        url: Option<String>,
        code: Option<String>,
        notes: Vec<String>,
    },
    Confirm {
        what: Confirm,
        account: String,
    },
    Edit(TextEdit),
    Map(MapEdit),
    Models(ModelsEdit),
    Rename {
        from: String,
        input: String,
        error: Option<String>,
    },
    /// A test or the models editor's listing is out.
    Probing {
        account: String,
        for_models: bool,
    },
    OfferLogin {
        account: String,
        login: String,
        reason: String,
    },
    Message {
        text: String,
        failed: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    List,
    Fields,
}

pub struct AccountsScreen {
    rows: Vec<AccountRow>,
    /// Index into the rows, with one more for "add account".
    selected: ListCursor,
    /// The detail of each account the host has read, by name.
    details: BTreeMap<String, AccountDetail>,
    focus: Focus,
    /// Index into the selected account's fields.
    field: ListCursor,
    /// What the last test of each account said, and when.
    status: BTreeMap<String, (Instant, String)>,
    /// Whether the last draw had room for the list and the detail side by side. Until something
    /// is drawn it is assumed, so Enter on the list logs in as it always has.
    wide: Cell<bool>,
    /// The rows PgUp/PgDn move by: the item room of the last draw.
    page: Cell<usize>,
    screen: Screen,
    /// The account the add flow created: once it is logged in, or the log-in is skipped, the
    /// host opens the model picker on it.
    adding: Option<String>,
    /// A line on the list, such as an unknown account name or a cancelled sign-in.
    notice: Option<String>,
    /// A request is out and the host has not answered: further keys must not queue it again.
    busy: bool,
}

/// The summary of a stored key; `effects` is what the host appends about the live session.
pub fn stored_key_summary(account: &str, effects: &str, api_key_env: Option<&str>) -> String {
    let mut summary = format!("stored the key for `{account}`{effects}");
    if let Some(var) = api_key_env {
        summary.push_str(&format!(
            "; warning: it sets api_key_env = \"{var}\", so the stored key is ignored while the variable is set"
        ));
    }
    summary
}

pub fn log_out_summary(account: &str, removed: bool) -> String {
    if removed {
        format!("logged out of `{account}`")
    } else {
        format!("`{account}` had no stored credential")
    }
}

/// The text a failed sign-in shows; a broken credentials file reads as the configuration problem.
pub fn sign_in_failure(error: accounts_providers::SignInError) -> String {
    match error.into_config() {
        Ok(config) => chain(&config),
        Err(e) => chain(&e),
    }
}

/// The other half of the client certificate pair, for the two keys that only load together.
fn identity_other(key: &str) -> Option<&'static str> {
    match key {
        "client_cert" => Some("client_key"),
        "client_key" => Some("client_cert"),
        _ => None,
    }
}

fn is_text(key: &KeyEvent) -> Option<char> {
    typed_char(key)
}

fn age(secs: u64) -> String {
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", secs / 60),
        _ => format!("{}h ago", secs / 3600),
    }
}

/// `room` rows of `lines` around `selected`, with "↑ N more" / "↓ N more" dim markers taking
/// a row each when rows are hidden on that side.
fn window(
    mut lines: Vec<Line<'static>>,
    selected: usize,
    room: usize,
    dim: Style,
) -> Vec<Line<'static>> {
    let n = lines.len();
    let room = room.max(1);
    if n <= room {
        return lines;
    }
    let selected = selected.min(n - 1);
    let marker =
        |arrow: char, hidden: usize| Line::styled(format!("      {arrow} {hidden} more"), dim);
    if room == 1 {
        return vec![lines.swap_remove(selected)];
    }
    if room == 2 {
        return if selected == n - 1 {
            vec![marker('↑', n - 1), lines.swap_remove(selected)]
        } else {
            let below = n - selected - 1;
            vec![lines.swap_remove(selected), marker('↓', below)]
        };
    }
    if selected < room - 1 {
        lines.truncate(room - 1);
        lines.push(marker('↓', n - (room - 1)));
        return lines;
    }
    if selected >= n - (room - 1) {
        let mut out = vec![marker('↑', n - (room - 1))];
        out.extend(lines.split_off(n - (room - 1)));
        return out;
    }
    let w = room - 2;
    let start = selected.saturating_sub(w / 2).clamp(1, n - w - 1);
    let mut out = vec![marker('↑', start)];
    out.extend(lines.drain(start..start + w));
    out.push(marker('↓', n - start - w));
    out
}

/// The map editor's lines and the number of pair rows it had room for.
fn map_body(
    edit: &MapEdit,
    width: usize,
    max_rows: usize,
    dim: Style,
    bold: Style,
    warn: Style,
) -> (Vec<Line<'static>>, usize) {
    let what = match edit.key {
        "model_facts" => "served name = catalog model",
        "wires" => "model = wire (chat, responses, messages, gemini)",
        _ => "setting = value",
    };
    let mut out = vec![
        Line::styled(
            clip(&format!("{} · {}", edit.account, edit.key), width),
            bold,
        ),
        Line::styled(clip(what, width), dim),
    ];
    let fixed = 2 + if edit.typing.is_some() { 2 } else { 0 } + usize::from(edit.error.is_some());
    let room = max_rows.saturating_sub(fixed).max(1);
    let mut pairs: Vec<Line<'static>> = Vec::new();
    for (i, (name, value)) in edit.pairs.iter().enumerate() {
        let on = i == edit.selected.get() && edit.typing.is_none();
        let text = clip(
            &format!("{} {name} = {value}", if on { ">" } else { " " }),
            width,
        );
        pairs.push(if on {
            Line::styled(text, bold.add_modifier(Modifier::REVERSED))
        } else {
            Line::raw(text)
        });
    }
    if edit.pairs.is_empty() {
        pairs.push(Line::styled("  nothing yet · a adds one", dim));
    }
    out.extend(window(pairs, edit.selected.get(), room, dim));
    if let Some(typing) = &edit.typing {
        out.push(Line::raw(clip(
            &format!(
                "{}name: {}{}",
                if typing.on_value { "" } else { "> " },
                typing.name,
                if typing.on_value { "" } else { "▏" }
            ),
            width,
        )));
        out.push(Line::raw(clip(
            &format!(
                "{}value: {}{}",
                if typing.on_value { "> " } else { "" },
                typing.value,
                if typing.on_value { "▏" } else { "" }
            ),
            width,
        )));
    }
    if let Some(error) = &edit.error {
        out.push(Line::styled(clip(error, width), warn));
    }
    (out, room)
}

/// The models editor's lines and the number of item rows it had room for.
fn models_body(
    edit: &ModelsEdit,
    width: usize,
    max_rows: usize,
    dim: Style,
    bold: Style,
    warn: Style,
) -> (Vec<Line<'static>>, usize) {
    let shown = edit.matches();
    let left = format!(
        "models · {}{}",
        edit.account,
        if edit.checked_only.is_some() {
            " · checked only"
        } else {
            ""
        }
    );
    let right = format!("{} of {}", shown.len(), edit.items.len());
    let gap = width.saturating_sub(left.chars().count() + right.chars().count());
    let mut out = vec![Line::styled(
        clip(&format!("{left}{}{right}", " ".repeat(gap.max(2))), width),
        bold,
    )];
    if let Some(note) = &edit.note {
        out.push(Line::styled(
            clip(
                &format!("the listing failed: {note}; showing the current list"),
                width,
            ),
            warn,
        ));
    }
    let all = if edit.narrows {
        "every model the CLI offers"
    } else {
        "every model the provider lists"
    };
    let some = if edit.narrows {
        "narrow to these"
    } else {
        "only these"
    };
    let selected = edit.selected.get();
    let browsing = edit.adding.is_none();
    let hint = |on: bool, at: usize, text: String| {
        let here = browsing && selected == at;
        let text = clip(
            &format!(
                "{} ({}) {text}",
                if here { ">" } else { " " },
                if on { '•' } else { ' ' }
            ),
            width,
        );
        if here {
            Line::styled(text, bold.add_modifier(Modifier::REVERSED))
        } else {
            Line::raw(text)
        }
    };
    out.push(hint(!edit.only, 0, format!("{all}   removes `models`")));
    out.push(hint(edit.only, 1, some.to_string()));

    let fixed = out.len() + 1 + usize::from(edit.error.is_some());
    let room = max_rows.saturating_sub(fixed).max(1);
    let mut items: Vec<Line<'static>> = shown
        .iter()
        .enumerate()
        .map(|(k, &i)| {
            let item = &edit.items[i];
            let here = browsing && selected == k + 2;
            let note = if item.unlisted {
                "   not in the listing"
            } else {
                ""
            };
            let text = clip(
                &format!(
                    "{}     [{}] {}{note}",
                    if here { ">" } else { " " },
                    if item.on { 'x' } else { ' ' },
                    item.id
                ),
                width,
            );
            if here {
                Line::styled(text, bold.add_modifier(Modifier::REVERSED))
            } else {
                Line::raw(text)
            }
        })
        .collect();
    if items.is_empty() {
        items.push(Line::styled(
            clip(
                &if edit.query.is_empty() {
                    "      no models to show".to_string()
                } else {
                    format!("      no model matches \"{}\"", edit.query)
                },
                width,
            ),
            dim,
        ));
    }
    out.extend(window(items, selected.saturating_sub(2), room, dim));

    match &edit.adding {
        Some(name) => out.push(Line::raw(clip(&format!("      name: {name}▏"), width))),
        None => {
            let here = selected == shown.len() + 2;
            let label = match edit.add_offer() {
                Some(query) => format!("+ add \"{query}\"…"),
                None => "+ add a name…".to_string(),
            };
            let text = clip(
                &format!("{}     {label}", if here { ">" } else { " " }),
                width,
            );
            out.push(if here {
                Line::styled(text, bold.add_modifier(Modifier::REVERSED))
            } else {
                Line::styled(text, dim)
            });
        }
    }
    if let Some(error) = &edit.error {
        out.push(Line::styled(clip(error, width), warn));
    }
    (out, room)
}

impl AccountsScreen {
    /// A dialog on the list. With `target`, it opens on that account's log-in instead, and the
    /// request that starts it comes back (a sign-in); an unknown name opens the list with an
    /// error line.
    pub fn new(rows: Vec<AccountRow>, target: Option<&str>) -> (AccountsScreen, AccountsKey) {
        let mut dialog = AccountsScreen {
            rows,
            selected: ListCursor::default(),
            details: BTreeMap::new(),
            focus: Focus::List,
            field: ListCursor::default(),
            status: BTreeMap::new(),
            wide: Cell::new(true),
            page: Cell::new(picker::MAX_ROWS),
            screen: Screen::List,
            adding: None,
            notice: None,
            busy: false,
        };
        let key = match target.filter(|name| !name.is_empty()) {
            None => AccountsKey::None,
            Some(name) if dialog.row(name).is_some() => dialog.login(name),
            Some(name) => {
                let known: Vec<&str> = dialog.rows.iter().map(|r| r.name.as_str()).collect();
                dialog.notice = Some(format!(
                    "unknown account `{name}`; configured accounts: {}",
                    if known.is_empty() {
                        "none".to_string()
                    } else {
                        known.join(", ")
                    }
                ));
                AccountsKey::None
            }
        };
        (dialog, key)
    }

    fn row(&self, name: &str) -> Option<&AccountRow> {
        self.rows.iter().find(|r| r.name == name)
    }

    /// Moves to the log-in action of `account`: a sign-in for a kind that has one, a key prompt
    /// otherwise.
    fn login(&mut self, account: &str) -> AccountsKey {
        let Some(row) = self.row(account) else {
            self.screen = Screen::Message {
                text: format!("unknown account `{account}`"),
                failed: true,
            };
            return AccountsKey::None;
        };
        if row.kind.provider().credential() == CredentialPolicy::ExternalCli {
            // Fontaine neither prompts for a key nor runs a login unasked: it checks the external one
            // and offers its login when nobody is signed in.
            self.screen = Screen::Waiting {
                account: account.to_string(),
                url: None,
                code: None,
                notes: vec!["checking the external login…".to_string()],
            };
            return AccountsKey::ExternalCheck(account.to_string());
        }
        if row.kind.provider().credential() == CredentialPolicy::SignIn {
            self.screen = Screen::Waiting {
                account: account.to_string(),
                url: None,
                code: None,
                notes: Vec::new(),
            };
            return AccountsKey::SignIn(account.to_string());
        }
        self.screen = Screen::Key {
            account: account.to_string(),
            input: String::new(),
            error: None,
        };
        AccountsKey::None
    }

    fn selected_account(&self) -> Option<String> {
        self.rows.get(self.selected.get()).map(|r| r.name.clone())
    }

    fn selected_detail(&self) -> Option<&AccountDetail> {
        self.rows
            .get(self.selected.get())
            .and_then(|row| self.details.get(&row.name))
    }

    /// Opens on `name`'s detail, for `/accounts <name>`. An unknown name says so on the list.
    pub fn show_account(&mut self, name: &str) -> AccountsKey {
        let Some(at) = self.rows.iter().position(|r| r.name == name) else {
            self.notice = Some(self.unknown(name));
            return AccountsKey::None;
        };
        self.selected.set(at);
        self.enter_fields()
    }

    /// Opens on the log-out question of `name`, for `/logout <name>`.
    pub fn start_log_out(&mut self, name: &str) {
        match self.rows.iter().position(|r| r.name == name) {
            Some(at) => {
                self.selected.set(at);
                self.screen = Screen::Confirm {
                    what: Confirm::LogOut,
                    account: name.to_string(),
                };
            }
            None => self.notice = Some(self.unknown(name)),
        }
    }

    fn unknown(&self, name: &str) -> String {
        let known: Vec<&str> = self.rows.iter().map(|r| r.name.as_str()).collect();
        format!(
            "unknown account `{name}`; configured accounts: {}",
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        )
    }

    fn read_only(&mut self) -> bool {
        let read_only = self
            .selected_detail()
            .is_some_and(|d| d.defined_in == DefinedIn::Settings);
        if read_only {
            self.notice = Some("defined in --settings; edit it there".to_string());
        }
        read_only
    }

    fn enter_fields(&mut self) -> AccountsKey {
        let Some(account) = self.selected_account() else {
            return AccountsKey::None;
        };
        self.focus = Focus::Fields;
        self.field.set(0);
        if self.details.contains_key(&account) {
            AccountsKey::None
        } else {
            AccountsKey::LoadDetail(account)
        }
    }

    fn account_action(&mut self, c: char) -> AccountsKey {
        let Some(account) = self.selected_account() else {
            if c == 'a' {
                return self.start_add();
            }
            return AccountsKey::None;
        };
        match c {
            'a' => return self.start_add(),
            'l' => return self.login(&account),
            'm' => return AccountsKey::PickModel(account),
            'o' => {
                self.screen = Screen::Confirm {
                    what: Confirm::LogOut,
                    account,
                }
            }
            'd' => {
                self.screen = Screen::Confirm {
                    what: Confirm::Remove,
                    account,
                }
            }
            'r' if !self.read_only() => {
                self.screen = Screen::Rename {
                    input: account.clone(),
                    from: account,
                    error: None,
                }
            }
            'e' if !self.read_only() => return self.open_models(&account),
            't' => {
                self.screen = Screen::Probing {
                    account: account.clone(),
                    for_models: false,
                };
                return self.request(AccountsKey::Probe(account));
            }
            _ => {}
        }
        AccountsKey::None
    }

    fn open_models(&mut self, account: &str) -> AccountsKey {
        self.screen = Screen::Probing {
            account: account.to_string(),
            for_models: true,
        };
        self.request(AccountsKey::OpenModels(account.to_string()))
    }

    fn back_to_list(&mut self) {
        self.screen = Screen::List;
        self.adding = None;
        self.selected.set(self.selected.get().min(self.rows.len()));
    }

    fn key_is_optional(&self, account: &str) -> bool {
        self.row(account)
            .is_some_and(|r| r.kind.provider().credential() == CredentialPolicy::Optional)
    }

    /// Drops a sign-in that was cancelled from outside the dialog (Ctrl-C), back to the list.
    pub fn cancel_sign_in(&mut self) {
        if matches!(self.screen, Screen::Waiting { .. }) {
            self.back_to_list();
            self.notice = Some("sign-in cancelled".to_string());
        }
    }

    /// Emits a request the host answers through `finish`; keys are ignored until it does.
    fn request(&mut self, key: AccountsKey) -> AccountsKey {
        self.busy = true;
        key
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> AccountsKey {
        if key.kind == KeyEventKind::Release {
            return AccountsKey::None;
        }
        if self.busy {
            return if key.code == KeyCode::Esc {
                AccountsKey::Close
            } else {
                AccountsKey::None
            };
        }
        match &self.screen {
            Screen::List => self.list_key(key),
            Screen::Kind { .. } => self.kind_key(key),
            Screen::Name { .. } => self.name_key(key),
            Screen::BaseUrl { .. } => self.base_url_key(key),
            Screen::Key { .. } => self.secret_key(key),
            Screen::Waiting { .. } => {
                if key.code == KeyCode::Esc {
                    self.cancel_sign_in();
                    return AccountsKey::CancelSignIn;
                }
                AccountsKey::None
            }
            Screen::Confirm { .. } => self.confirm_key(key),
            Screen::Edit(_) => self.edit_key(key),
            Screen::Map(_) => self.map_key(key),
            Screen::Models(_) => self.models_key(key),
            Screen::Rename { .. } => self.rename_key(key),
            // Every way in goes through `request`, so the busy check above has already answered.
            Screen::Probing { .. } => AccountsKey::None,
            Screen::OfferLogin { .. } => self.offer_login_key(key),
            Screen::Message { .. } => {
                self.back_to_list();
                // A Rows refresh dropped the cached details; the wide pane needs this one again.
                self.wanted_detail().unwrap_or(AccountsKey::None)
            }
        }
    }

    fn list_key(&mut self, key: KeyEvent) -> AccountsKey {
        self.notice = None;
        if self.focus == Focus::Fields {
            return self.fields_key(key);
        }
        let count = self.rows.len() + 1;
        if self.selected.jump_key(&key, count, self.page.get()) {
            return self.wanted_detail().unwrap_or(AccountsKey::None);
        }
        match key.code {
            KeyCode::Esc => return AccountsKey::Close,
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected.step(count, true);
                return self.wanted_detail().unwrap_or(AccountsKey::None);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected.step(count, false);
                return self.wanted_detail().unwrap_or(AccountsKey::None);
            }
            KeyCode::Tab | KeyCode::Right => return self.enter_fields(),
            KeyCode::Enter => {
                return match self.selected_account() {
                    None => self.start_add(),
                    // Wide, Enter logs in as `/login` always has; narrow, it opens the detail.
                    Some(account) if self.wide.get() => self.login(&account),
                    Some(_) => self.enter_fields(),
                };
            }
            KeyCode::Char(c) => return self.account_action(c),
            _ => {}
        }
        AccountsKey::None
    }

    fn fields_key(&mut self, key: KeyEvent) -> AccountsKey {
        let count = self
            .selected_detail()
            .map_or(0, |detail| detail.fields.len());
        if self.field.jump_key(&key, count, self.page.get()) {
            return AccountsKey::None;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Tab | KeyCode::BackTab | KeyCode::Left => {
                self.focus = Focus::List;
            }
            KeyCode::Up | KeyCode::Char('k') => self.field.step(count, true),
            KeyCode::Down | KeyCode::Char('j') => self.field.step(count, false),
            KeyCode::Enter => return self.edit_field(),
            KeyCode::Delete => return self.reset_field(),
            KeyCode::Char(c) if !matches!(c, 'j' | 'k') => return self.account_action(c),
            _ => {}
        }
        AccountsKey::None
    }

    fn focused_field(&self) -> Option<(String, accounts::FieldView)> {
        let detail = self.selected_detail()?;
        let view = detail.fields.get(self.field.get())?;
        Some((detail.name.clone(), view.clone()))
    }

    fn reset_field(&mut self) -> AccountsKey {
        let Some((_, view)) = self.focused_field() else {
            return AccountsKey::None;
        };
        if self.read_only() {
            return AccountsKey::None;
        }
        if !view.set {
            self.notice = Some(format!("`{}` is already at its default", view.key));
            return AccountsKey::None;
        }
        let Some(account) = self.selected_account() else {
            return AccountsKey::None;
        };
        let holds_credential = self.details.get(&account).is_some_and(|detail| {
            matches!(
                detail.state,
                SignInState::KeyStored | SignInState::SignedIn { .. }
            )
        });
        let what = if view.key == "base_url" && holds_credential {
            Confirm::BaseUrl { value: None }
        } else if let Some(other) = identity_other(view.key)
            && self.scalar_of(&account, other).is_some()
        {
            Confirm::ResetIdentity
        } else {
            Confirm::Reset { key: view.key }
        };
        self.screen = Screen::Confirm { what, account };
        AccountsKey::None
    }

    fn edit_field(&mut self) -> AccountsKey {
        let Some((account, view)) = self.focused_field() else {
            return AccountsKey::None;
        };
        if self.read_only() {
            return AccountsKey::None;
        }
        let Some(row) = account_fields::find(view.key) else {
            return AccountsKey::None;
        };
        let current = match &view.raw {
            Raw::Scalar(text) => text.clone(),
            _ => String::new(),
        };
        let text_edit = |kind| {
            Screen::Edit(TextEdit {
                account: account.clone(),
                key: view.key,
                kind,
                input: current.clone(),
                error: None,
                first: None,
            })
        };
        match &row.edit {
            FieldEdit::Choice(choices) => {
                let choices = choices();
                let shown = match &view.raw {
                    Raw::Scalar(text) => Some(text.as_str()),
                    _ => None,
                };
                let at = choices.iter().position(|(_, value)| match (value, shown) {
                    (Some(value), Some(text)) => account_fields::value_text(value) == text,
                    (None, None) => true,
                    _ => false,
                });
                let next = at.map_or(0, |at| (at + 1) % choices.len());
                let value = choices[next].1.clone();
                return self.request(AccountsKey::SetField {
                    account,
                    key: view.key,
                    value,
                });
            }
            FieldEdit::Text { validate } => self.screen = text_edit(TextKind::Text(*validate)),
            FieldEdit::Path => self.screen = text_edit(TextKind::Path),
            FieldEdit::PositiveInt { min } => self.screen = text_edit(TextKind::Int { min: *min }),
            FieldEdit::Models => return self.open_models(&account),
            FieldEdit::Map { .. } | FieldEdit::Table => {
                let pairs = match &view.raw {
                    Raw::Pairs(pairs) => pairs.clone(),
                    _ if view.key == "context_editing" => {
                        vec![("enabled".to_string(), "true".to_string())]
                    }
                    _ => Vec::new(),
                };
                self.screen = Screen::Map(MapEdit {
                    account,
                    key: view.key,
                    pairs,
                    selected: ListCursor::default(),
                    typing: None,
                    error: None,
                });
            }
        }
        AccountsKey::None
    }

    fn edit_key(&mut self, key: KeyEvent) -> AccountsKey {
        if key.code == KeyCode::Esc {
            self.back_to_list();
            return AccountsKey::None;
        }
        let Screen::Edit(edit) = &mut self.screen else {
            return AccountsKey::None;
        };
        match key.code {
            KeyCode::Backspace => {
                edit.input.pop();
                edit.error = None;
            }
            KeyCode::Enter => return self.submit_edit(),
            _ => {
                if let Some(c) = is_text(&key)
                    && (!matches!(edit.kind, TextKind::Int { .. }) || c.is_ascii_digit())
                {
                    edit.input.push(c);
                    edit.error = None;
                }
            }
        }
        AccountsKey::None
    }

    /// The text of a scalar key as the detail shows it; `None` when unset.
    fn scalar_of(&self, account: &str, key: &str) -> Option<String> {
        self.details.get(account).and_then(|detail| {
            detail
                .fields
                .iter()
                .find(|f| f.key == key)
                .and_then(|f| match &f.raw {
                    Raw::Scalar(text) => Some(text.clone()),
                    _ => None,
                })
        })
    }

    fn edit_error(&mut self, message: &str) -> AccountsKey {
        if let Screen::Edit(edit) = &mut self.screen {
            edit.error = Some(message.to_string());
        }
        AccountsKey::None
    }

    fn submit_edit(&mut self) -> AccountsKey {
        let Screen::Edit(edit) = &self.screen else {
            return AccountsKey::None;
        };
        let (account, key) = (edit.account.clone(), edit.key);
        let current = self.scalar_of(&account, key);
        let Screen::Edit(edit) = &mut self.screen else {
            return AccountsKey::None;
        };
        let text = edit.input.trim().to_string();
        let pending = edit.first.clone();
        let unchanged = current.as_deref().unwrap_or("") == text;
        let value: Option<Value> = if text.is_empty() {
            None
        } else {
            match edit.kind {
                TextKind::Text(validate) => match validate(&text) {
                    Ok(()) => Some(Value::from(text.as_str())),
                    Err(problem) => {
                        edit.error = Some(problem);
                        return AccountsKey::None;
                    }
                },
                TextKind::Path => {
                    if !std::path::Path::new(&text).is_absolute() {
                        edit.error = Some("must be an absolute path".to_string());
                        return AccountsKey::None;
                    }
                    Some(Value::from(text.as_str()))
                }
                TextKind::Int { min } => match text.parse::<u32>() {
                    Ok(n) if n >= min => Some(Value::from(i64::from(n))),
                    Ok(_) => {
                        edit.error = Some(format!("must be at least {min}"));
                        return AccountsKey::None;
                    }
                    Err(_) => {
                        edit.error = Some("a whole number".to_string());
                        return AccountsKey::None;
                    }
                },
            }
        };
        if let Some(other_key) = identity_other(key) {
            // `ordered` puts the pair in (cert, key) order whichever half was typed last.
            let ordered = |mine: String, other: String| {
                if key == "client_cert" {
                    (mine, other)
                } else {
                    (other, mine)
                }
            };
            if let Some((_, first)) = pending {
                let Some(value) = &value else {
                    return self.edit_error("a path is needed; Esc cancels");
                };
                let mine = account_fields::value_text(value);
                return self.request(AccountsKey::SetClientIdentity {
                    account,
                    identity: Some(ordered(mine, first)),
                });
            }
            let other = self.scalar_of(&account, other_key);
            match (&value, other) {
                (None, Some(_)) if !unchanged => {
                    return self.edit_error("press Del on the field to remove both keys");
                }
                (Some(value), Some(other)) if !unchanged => {
                    let mine = account_fields::value_text(value);
                    return self.request(AccountsKey::SetClientIdentity {
                        account,
                        identity: Some(ordered(mine, other)),
                    });
                }
                (Some(value), None) if !unchanged => {
                    self.screen = Screen::Edit(TextEdit {
                        account,
                        key: other_key,
                        kind: TextKind::Path,
                        input: String::new(),
                        error: None,
                        first: Some((key, account_fields::value_text(value))),
                    });
                    return AccountsKey::None;
                }
                _ => {}
            }
        }
        if unchanged {
            self.back_to_list();
            return AccountsKey::None;
        }
        let holds_credential = self.details.get(&account).is_some_and(|detail| {
            matches!(
                detail.state,
                SignInState::KeyStored | SignInState::SignedIn { .. }
            )
        });
        if key == "base_url" && holds_credential {
            self.screen = Screen::Confirm {
                what: Confirm::BaseUrl {
                    value: value.as_ref().map(account_fields::value_text),
                },
                account,
            };
            return AccountsKey::None;
        }
        self.request(AccountsKey::SetField {
            account,
            key,
            value,
        })
    }

    fn map_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Map(edit) = &mut self.screen else {
            return AccountsKey::None;
        };
        if let Some(typing) = &mut edit.typing {
            match key.code {
                KeyCode::Esc => edit.typing = None,
                KeyCode::Tab | KeyCode::BackTab => typing.on_value = !typing.on_value,
                KeyCode::Backspace => {
                    if typing.on_value {
                        typing.value.pop();
                    } else {
                        typing.name.pop();
                    }
                    edit.error = None;
                }
                KeyCode::Enter => {
                    if !typing.on_value {
                        if typing.name.trim().is_empty() {
                            edit.error = Some("a name is required".to_string());
                        } else {
                            typing.on_value = true;
                        }
                        return AccountsKey::None;
                    }
                    let pair = (
                        typing.name.trim().to_string(),
                        typing.value.trim().to_string(),
                    );
                    match typing.index {
                        Some(at) if at < edit.pairs.len() => edit.pairs[at] = pair,
                        _ => {
                            edit.pairs.push(pair);
                            edit.selected.set(edit.pairs.len() - 1);
                        }
                    }
                    edit.typing = None;
                }
                _ => {
                    if let Some(c) = is_text(&key) {
                        if typing.on_value {
                            typing.value.push(c);
                        } else {
                            typing.name.push(c);
                        }
                        edit.error = None;
                    }
                }
            }
            return AccountsKey::None;
        }
        let count = edit.pairs.len();
        if edit.selected.jump_key(&key, count, self.page.get()) {
            return AccountsKey::None;
        }
        match key.code {
            KeyCode::Esc => self.back_to_list(),
            KeyCode::Up | KeyCode::Char('k') => edit.selected.step(count, true),
            KeyCode::Down | KeyCode::Char('j') => edit.selected.step(count, false),
            KeyCode::Char('a') => {
                edit.typing = Some(MapTyping {
                    index: None,
                    name: String::new(),
                    value: String::new(),
                    on_value: false,
                });
            }
            KeyCode::Char('e') | KeyCode::Char(' ') if count > 0 => {
                let (name, value) = edit.pairs[edit.selected.get()].clone();
                edit.typing = Some(MapTyping {
                    index: Some(edit.selected.get()),
                    name,
                    value,
                    on_value: true,
                });
            }
            KeyCode::Char('x') | KeyCode::Delete if count > 0 => {
                edit.pairs.remove(edit.selected.get());
                edit.selected
                    .set(edit.selected.get().min(edit.pairs.len().saturating_sub(1)));
            }
            KeyCode::Enter => match account_fields::pairs_to_table(edit.key, &edit.pairs) {
                Ok(table) => {
                    let (account, key) = (edit.account.clone(), edit.key);
                    return self.request(AccountsKey::SetTable {
                        account,
                        key,
                        table,
                    });
                }
                Err(problem) => edit.error = Some(problem),
            },
            _ => {}
        }
        AccountsKey::None
    }

    fn models_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Models(edit) = &mut self.screen else {
            return AccountsKey::None;
        };
        if let Some(name) = &mut edit.adding {
            match key.code {
                KeyCode::Esc => edit.adding = None,
                KeyCode::Backspace => {
                    name.pop();
                    edit.error = None;
                }
                KeyCode::Enter => {
                    let id = name.trim().to_string();
                    if id.is_empty() {
                        edit.error = Some("a model name is required".to_string());
                    } else if edit.items.iter().any(|item| item.id == id) {
                        edit.error = Some(format!("`{id}` is already listed"));
                    } else {
                        let unlisted = edit.has_listing;
                        if let Some(snapshot) = &mut edit.checked_only {
                            snapshot.insert(id.clone());
                        }
                        edit.items.push(ModelItem {
                            id: id.clone(),
                            on: true,
                            unlisted,
                        });
                        edit.items.sort_by(|a, b| a.id.cmp(&b.id));
                        edit.only = true;
                        edit.adding = None;
                        edit.query.clear();
                        let at = edit
                            .matches()
                            .iter()
                            .position(|&i| edit.items[i].id == id)
                            .unwrap_or(0);
                        edit.selected.set(at + 2);
                    }
                }
                _ => {
                    if let Some(c) = is_text(&key)
                        && !c.is_whitespace()
                    {
                        name.push(c);
                        edit.error = None;
                    }
                }
            }
            return AccountsKey::None;
        }
        let shown = edit.matches();
        let count = shown.len() + 3;
        let page = self.page.get();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if edit.selected.jump_key(&key, count, page) {
            return AccountsKey::None;
        }
        match key.code {
            KeyCode::Esc if edit.query.is_empty() => self.back_to_list(),
            KeyCode::Esc => {
                edit.query.clear();
                edit.selected.set(2);
            }
            KeyCode::Up => edit.selected.step(count, true),
            KeyCode::Down => edit.selected.step(count, false),
            KeyCode::Char('a') if ctrl => edit.start_adding(),
            KeyCode::Tab => {
                edit.checked_only = match edit.checked_only {
                    Some(_) => None,
                    None => Some(
                        edit.items
                            .iter()
                            .filter(|item| item.on)
                            .map(|item| item.id.clone())
                            .collect(),
                    ),
                };
                edit.selected.set(2);
            }
            KeyCode::Char(' ') => match edit.selected.get() {
                0 => edit.only = false,
                1 => edit.only = true,
                at if at == count - 1 => edit.start_adding(),
                at => {
                    let item = &mut edit.items[shown[at - 2]];
                    item.on = !item.on;
                    if item.on {
                        edit.only = true;
                    }
                }
            },
            KeyCode::Enter if edit.selected.get() == count - 1 => edit.start_adding(),
            KeyCode::Enter => {
                let models = edit.only.then(|| {
                    edit.items
                        .iter()
                        .filter(|item| item.on)
                        .map(|item| item.id.clone())
                        .collect::<Vec<_>>()
                });
                if models.as_ref().is_some_and(Vec::is_empty) {
                    edit.error = Some(
                        "an empty list offers no model; check one, or choose every model"
                            .to_string(),
                    );
                    return AccountsKey::None;
                }
                let account = edit.account.clone();
                return self.request(AccountsKey::SetModels { account, models });
            }
            _ => {
                let before = edit.query.clone();
                picker::edit_query(&mut edit.query, &mut edit.selected, &key);
                if edit.query == before {
                    return AccountsKey::None;
                }
                // 2 is the first match, or the add row when nothing matches.
                edit.selected.set(2);
                edit.error = None;
            }
        }
        AccountsKey::None
    }

    fn rename_key(&mut self, key: KeyEvent) -> AccountsKey {
        if key.code == KeyCode::Esc {
            self.back_to_list();
            return AccountsKey::None;
        }
        let Screen::Rename { from, input, error } = &mut self.screen else {
            return AccountsKey::None;
        };
        match key.code {
            KeyCode::Backspace => {
                input.pop();
                *error = None;
            }
            KeyCode::Enter => {
                let (from, to) = (from.clone(), input.clone());
                if to == from {
                    self.back_to_list();
                    return AccountsKey::None;
                }
                if let Some(problem) = self.name_problem(&to) {
                    if let Screen::Rename { error, .. } = &mut self.screen {
                        *error = Some(problem);
                    }
                    return AccountsKey::None;
                }
                self.screen = Screen::Confirm {
                    what: Confirm::Rename { to },
                    account: from,
                };
            }
            _ => {
                if let Some(c) = is_text(&key) {
                    input.push(c);
                    *error = None;
                }
            }
        }
        AccountsKey::None
    }

    fn start_add(&mut self) -> AccountsKey {
        self.screen = Screen::Kind {
            selected: ListCursor::default(),
        };
        AccountsKey::None
    }

    fn kind_key(&mut self, key: KeyEvent) -> AccountsKey {
        let kinds = accounts::kinds();
        let Screen::Kind { selected } = &mut self.screen else {
            return AccountsKey::None;
        };
        let count = kinds.len();
        if selected.jump_key(&key, count, self.page.get()) {
            return AccountsKey::None;
        }
        match key.code {
            KeyCode::Esc => self.back_to_list(),
            KeyCode::Up | KeyCode::Char('k') => selected.step(count, true),
            KeyCode::Down | KeyCode::Char('j') => selected.step(count, false),
            KeyCode::Enter => {
                self.screen = Screen::Name {
                    kind: kinds[selected.get()],
                    input: String::new(),
                    error: None,
                };
            }
            _ => {}
        }
        AccountsKey::None
    }

    fn name_problem(&self, name: &str) -> Option<String> {
        accounts::check_name_in(name, &|taken| self.rows.iter().any(|r| r.name == taken))
            .err()
            .map(|e| chain(&e))
    }

    fn name_key(&mut self, key: KeyEvent) -> AccountsKey {
        if key.code == KeyCode::Esc {
            self.back_to_list();
            return AccountsKey::None;
        }
        let Screen::Name { kind, input, error } = &mut self.screen else {
            return AccountsKey::None;
        };
        let kind = *kind;
        match key.code {
            KeyCode::Backspace => {
                input.pop();
                *error = None;
            }
            KeyCode::Enter => {
                let name = input.clone();
                if let Some(problem) = self.name_problem(&name) {
                    if let Screen::Name { error, .. } = &mut self.screen {
                        *error = Some(problem);
                    }
                    return AccountsKey::None;
                }
                if kind.provider().base_url_policy() == BaseUrlPolicy::Fixed {
                    return self.request(AccountsKey::Add(NewAccount {
                        name,
                        kind,
                        base_url: None,
                    }));
                }
                self.screen = Screen::BaseUrl {
                    kind,
                    name,
                    input: String::new(),
                    error: None,
                };
            }
            _ => {
                if let Some(c) = is_text(&key) {
                    input.push(c);
                    *error = None;
                }
            }
        }
        AccountsKey::None
    }

    fn base_url_key(&mut self, key: KeyEvent) -> AccountsKey {
        if key.code == KeyCode::Esc {
            self.back_to_list();
            return AccountsKey::None;
        }
        let Screen::BaseUrl {
            kind,
            name,
            input,
            error,
        } = &mut self.screen
        else {
            return AccountsKey::None;
        };
        match key.code {
            KeyCode::Backspace => {
                input.pop();
                *error = None;
            }
            KeyCode::Enter => {
                let url = input.trim();
                if url.is_empty() {
                    if kind.provider().base_url_policy() == BaseUrlPolicy::Required {
                        *error = Some("a base URL is required for this kind".to_string());
                        return AccountsKey::None;
                    }
                    let new = NewAccount {
                        name: name.clone(),
                        kind: *kind,
                        base_url: None,
                    };
                    return self.request(AccountsKey::Add(new));
                }
                let new = NewAccount {
                    name: name.clone(),
                    kind: *kind,
                    base_url: Some(url.to_string()),
                };
                return self.request(AccountsKey::Add(new));
            }
            _ => {
                if let Some(c) = is_text(&key) {
                    input.push(c);
                    *error = None;
                }
            }
        }
        AccountsKey::None
    }

    fn secret_key(&mut self, key: KeyEvent) -> AccountsKey {
        if key.code == KeyCode::Esc {
            self.back_to_list();
            return AccountsKey::None;
        }
        let optional = match &self.screen {
            Screen::Key { account, .. } => self.key_is_optional(account),
            _ => false,
        };
        let Screen::Key {
            account,
            input,
            error,
        } = &mut self.screen
        else {
            return AccountsKey::None;
        };
        match key.code {
            KeyCode::Backspace => {
                input.pop();
                *error = None;
            }
            KeyCode::Enter => {
                let account = account.clone();
                if input.is_empty() {
                    if !optional {
                        *error = Some("a key is required".to_string());
                        return AccountsKey::None;
                    }
                    // Skipping the key of a keyless kind goes on as a finished log-in.
                    let adding = self.adding.take().is_some_and(|name| name == account);
                    self.back_to_list();
                    if adding {
                        return AccountsKey::PickModel(account);
                    }
                    return AccountsKey::None;
                }
                let key = Secret::new(std::mem::take(input));
                return self.request(AccountsKey::StoreKey { account, key });
            }
            _ => {
                if let Some(c) = is_text(&key) {
                    input.push(c);
                    *error = None;
                }
            }
        }
        AccountsKey::None
    }

    fn confirm_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Confirm { what, account } = &self.screen else {
            return AccountsKey::None;
        };
        let (what, account) = (what.clone(), account.clone());
        match key.code {
            KeyCode::Char('y') => {
                // The result decides what is shown; until then the question stays.
                self.request(match what {
                    Confirm::LogOut => AccountsKey::LogOut(account),
                    Confirm::Remove => AccountsKey::Remove(account),
                    Confirm::Reset { key: "models" } => AccountsKey::SetModels {
                        account,
                        models: None,
                    },
                    Confirm::Reset { key } => AccountsKey::SetField {
                        account,
                        key,
                        value: None,
                    },
                    Confirm::ResetIdentity => AccountsKey::SetClientIdentity {
                        account,
                        identity: None,
                    },
                    Confirm::BaseUrl { value } => AccountsKey::SetField {
                        account,
                        key: "base_url",
                        value: value.as_deref().map(Value::from),
                    },
                    Confirm::Rename { to } => AccountsKey::Rename { from: account, to },
                })
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.back_to_list();
                AccountsKey::None
            }
            _ => AccountsKey::None,
        }
    }

    fn offer_login_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::OfferLogin {
            account, reason, ..
        } = &self.screen
        else {
            return AccountsKey::None;
        };
        let (account, reason) = (account.clone(), reason.clone());
        match key.code {
            KeyCode::Char('y') => self.request(AccountsKey::ExternalLogin(account)),
            KeyCode::Char('n') | KeyCode::Esc => {
                self.fail(reason);
                AccountsKey::None
            }
            _ => AccountsKey::None,
        }
    }

    /// A paste goes into the text field the dialog has open and nowhere else. Line breaks are
    /// dropped, and a key is trimmed.
    pub fn handle_paste(&mut self, text: &str) {
        if self.busy {
            return;
        }
        let single: String = text.replace(['\r', '\n'], "");
        match &mut self.screen {
            Screen::Key { input, error, .. } => {
                input.push_str(single.trim());
                *error = None;
            }
            Screen::Name { input, error, .. }
            | Screen::BaseUrl { input, error, .. }
            | Screen::Rename { input, error, .. } => {
                input.push_str(single.trim());
                *error = None;
            }
            Screen::Edit(edit) => {
                let text = single.trim();
                if !matches!(edit.kind, TextKind::Int { .. })
                    || text.chars().all(|c| c.is_ascii_digit())
                {
                    edit.input.push_str(text);
                    edit.error = None;
                }
            }
            Screen::Map(edit) => {
                if let Some(typing) = &mut edit.typing {
                    if typing.on_value {
                        typing.value.push_str(single.trim());
                    } else {
                        typing.name.push_str(single.trim());
                    }
                }
            }
            Screen::Models(edit) => {
                if let Some(name) = &mut edit.adding {
                    name.push_str(single.trim());
                }
            }
            _ => {}
        }
    }

    /// Takes in what the host did. A finished log-in in the add flow, or a new account that
    /// needs a log-in, comes back as the next request.
    pub fn finish(&mut self, outcome: Outcome) -> AccountsKey {
        if !matches!(outcome, Outcome::Rows(_) | Outcome::Step(_)) {
            self.busy = false;
        }
        match outcome {
            Outcome::Rows(rows) => {
                self.rows = rows;
                self.selected.set(self.selected.get().min(self.rows.len()));
                // What the rows say about sign-in state may have moved the detail with it.
                self.details.clear();
            }
            Outcome::Added { account } => {
                self.adding = Some(account.clone());
                return self.login(&account);
            }
            Outcome::Step(step) => {
                if let Screen::Waiting {
                    url, code, notes, ..
                } = &mut self.screen
                {
                    match step {
                        SignInStep::Code {
                            verification_url,
                            user_code,
                        } => {
                            *url = Some(verification_url);
                            *code = Some(user_code);
                        }
                        SignInStep::Waiting => {}
                        SignInStep::Warning(text) => notes.push(text),
                    }
                }
            }
            Outcome::LoggedIn { account, summary } => {
                if self.adding.take().is_some_and(|name| name == account) {
                    self.back_to_list();
                    self.notice = Some(summary);
                    return AccountsKey::PickModel(account);
                }
                self.screen = Screen::Message {
                    text: summary,
                    failed: false,
                };
            }
            Outcome::Done(text) => {
                self.adding = None;
                self.selected.set(self.selected.get().min(self.rows.len()));
                self.screen = Screen::Message {
                    text,
                    failed: false,
                };
            }
            Outcome::Failed(text) => self.fail(text),
            Outcome::Detail(detail) => {
                let name = detail.name.clone();
                self.details.insert(name, *detail);
                // A saved edit ends the editor or the question that sent it.
                let saved = match &self.screen {
                    Screen::Edit(_) | Screen::Map(_) | Screen::Models(_) => true,
                    Screen::Confirm { what, .. } => {
                        matches!(
                            what,
                            Confirm::Reset { .. }
                                | Confirm::ResetIdentity
                                | Confirm::BaseUrl { .. }
                        )
                    }
                    _ => false,
                };
                if saved {
                    self.back_to_list();
                }
                let count = self.selected_detail().map_or(0, |d| d.fields.len());
                self.field
                    .set(self.field.get().min(count.saturating_sub(1)));
            }
            Outcome::Listed { account, probe } => return self.listed(account, probe),
            Outcome::Renamed { from, to } => {
                self.details.remove(&from);
                self.status.remove(&from);
                if let Some(at) = self.rows.iter().position(|r| r.name == to) {
                    self.selected.set(at);
                }
                self.back_to_list();
                self.notice = Some(format!("renamed `{from}` to `{to}`"));
                return self.wanted_detail().unwrap_or(AccountsKey::None);
            }
            Outcome::OfferLogin {
                account,
                login,
                reason,
            } => {
                self.screen = Screen::OfferLogin {
                    account,
                    login,
                    reason,
                };
            }
        }
        AccountsKey::None
    }

    /// The detail of the selected account when the host has not given it yet; the host answers
    /// with [`Outcome::Detail`].
    pub fn wanted_detail(&self) -> Option<AccountsKey> {
        let name = self.selected_account()?;
        (!self.details.contains_key(&name)).then_some(AccountsKey::LoadDetail(name))
    }

    fn listed(&mut self, account: String, probe: Probe) -> AccountsKey {
        let summary = match &probe {
            Probe::Listed(listing) => {
                let n = listing.models.len();
                format!("✓ {n} model{}", if n == 1 { "" } else { "s" })
            }
            Probe::Unauthorized => "✗ the provider refused the credential".to_string(),
            Probe::Failed(why) => format!("✗ {why}"),
            Probe::TimedOut => "✗ no answer in time".to_string(),
        };
        self.status
            .insert(account.clone(), (Instant::now(), summary));
        let for_models = match &self.screen {
            Screen::Probing {
                account: waiting,
                for_models,
            } if *waiting == account => *for_models,
            // The screen moved on while the answer was out.
            _ => return AccountsKey::None,
        };
        if !for_models {
            self.back_to_list();
            return AccountsKey::None;
        }
        let current: Option<Vec<String>> = self
            .details
            .get(&account)
            .and_then(|d| d.fields.iter().find(|f| f.key == "models"))
            .and_then(|f| match &f.raw {
                Raw::List(list) => Some(list.clone()),
                _ => None,
            });
        let (listed, note) = match probe {
            Probe::Listed(listing) => (Some(listing.models), None),
            Probe::Unauthorized => (
                None,
                Some("the provider refused the credential".to_string()),
            ),
            Probe::Failed(why) => (None, Some(why)),
            Probe::TimedOut => (None, Some("no answer in time".to_string())),
        };
        let mut ids: Vec<String> = listed.clone().unwrap_or_default();
        for id in current.iter().flatten() {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids.sort();
        let has_listing = listed.is_some();
        let items = ids
            .into_iter()
            .map(|id| ModelItem {
                on: current.as_ref().is_some_and(|list| list.contains(&id)),
                unlisted: has_listing && listed.as_ref().is_some_and(|l| !l.contains(&id)),
                id,
            })
            .collect();
        let narrows = self
            .row(&account)
            .is_some_and(|r| r.kind.provider().requires_discovery());
        self.screen = Screen::Models(ModelsEdit {
            account,
            only: current.is_some(),
            items,
            selected: ListCursor::default(),
            adding: None,
            has_listing,
            note,
            error: None,
            narrows,
            query: String::new(),
            checked_only: None,
        });
        AccountsKey::None
    }

    fn fail(&mut self, text: String) {
        match &mut self.screen {
            Screen::Name { error, .. }
            | Screen::BaseUrl { error, .. }
            | Screen::Key { error, .. }
            | Screen::Rename { error, .. } => *error = Some(text),
            Screen::Edit(edit) => edit.error = Some(text),
            Screen::Map(edit) => edit.error = Some(text),
            Screen::Models(edit) => edit.error = Some(text),
            _ => {
                self.adding = None;
                self.screen = Screen::Message { text, failed: true };
            }
        }
    }

    /// The rows under the title, at most `max_rows` of them.
    pub fn body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        self.body_as(width, max_rows, theme, false)
    }

    /// [`AccountsScreen::body`]; `linear` is the screen-reader mode, which never splits the
    /// width into panes.
    pub fn body_as(
        &self,
        width: usize,
        max_rows: usize,
        theme: &Theme,
        linear: bool,
    ) -> Vec<Line<'static>> {
        self.wide.set(width >= WIDE_MIN && !linear);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let warn = Style::default().fg(theme.warning);
        let line = |text: String| Line::raw(clip(&text, width));
        match &self.screen {
            Screen::List => {
                let notice = usize::from(self.notice.is_some());
                let fields = self.focus == Focus::Fields;
                self.page.set(
                    max_rows
                        .saturating_sub(notice)
                        .saturating_sub(usize::from(fields))
                        .max(1),
                );
                if self.wide.get() {
                    self.wide_body(width, max_rows, theme)
                } else if self.focus == Focus::Fields {
                    self.detail_body(width, max_rows, theme, true)
                } else {
                    self.list_body(width, max_rows, theme)
                }
            }
            Screen::Edit(edit) => {
                let mut out = vec![line(format!("{} · {}", edit.account, edit.key))];
                out.push(line(format!("{}: {}▏", edit.key, edit.input)));
                out.push(Line::styled(
                    clip(
                        match edit.kind {
                            TextKind::Text(_) => "empty removes the key",
                            TextKind::Path => "an absolute path; empty removes the key",
                            TextKind::Int { .. } => "digits only; empty removes the key",
                        },
                        width,
                    ),
                    dim,
                ));
                if edit.key == "base_url" {
                    out.push(Line::styled(
                        clip("a different URL removes the stored credential", width),
                        warn,
                    ));
                }
                if let Some((first_key, first)) = &edit.first {
                    out.push(Line::styled(
                        clip(
                            &format!("{first_key} will be {first}; both keys are saved together"),
                            width,
                        ),
                        dim,
                    ));
                }
                if let Some(error) = &edit.error {
                    out.push(Line::styled(clip(error, width), warn));
                }
                out
            }
            Screen::Map(edit) => {
                let (out, room) = map_body(edit, width, max_rows, dim, bold, warn);
                self.page.set(room);
                out
            }
            Screen::Models(edit) => {
                let (out, room) = models_body(edit, width, max_rows, dim, bold, warn);
                self.page.set(room);
                out
            }
            Screen::Rename { from, input, error } => {
                let mut out = vec![
                    line(format!("rename `{from}`")),
                    line(format!("new name: {input}▏")),
                ];
                let problem = error.clone().or_else(|| {
                    (!input.is_empty() && input != from)
                        .then(|| self.name_problem(input))
                        .flatten()
                });
                if let Some(problem) = problem {
                    out.push(Line::styled(clip(&problem, width), warn));
                }
                out
            }
            Screen::Probing {
                account,
                for_models,
            } => vec![
                line(format!("asking `{account}` for its models…")),
                Line::styled(
                    if *for_models {
                        "the list opens when it answers"
                    } else {
                        "asking the provider · up to 10 s"
                    },
                    dim,
                ),
            ],
            Screen::Kind { selected } => {
                let mut out = vec![Line::styled("kind of account", bold)];
                let room = max_rows.saturating_sub(1).max(1);
                self.page.set(room);
                let kinds: Vec<Line<'static>> = accounts::kinds()
                    .into_iter()
                    .enumerate()
                    .map(|(i, kind)| {
                        let text = clip(&format!("  {}", kind.as_str()), width);
                        if i == selected.get() {
                            Line::styled(text, bold.add_modifier(Modifier::REVERSED))
                        } else {
                            Line::raw(text)
                        }
                    })
                    .collect();
                out.extend(window(kinds, selected.get(), room, dim));
                out
            }
            Screen::Name { kind, input, error } => {
                let mut out = vec![
                    line(format!("new {} account", kind.as_str())),
                    line(format!("name: {input}▏")),
                ];
                let problem = error.clone().or_else(|| {
                    (!input.is_empty())
                        .then(|| self.name_problem(input))
                        .flatten()
                });
                if let Some(problem) = problem {
                    out.push(Line::styled(clip(&problem, width), warn));
                }
                out
            }
            Screen::BaseUrl {
                kind,
                name,
                input,
                error,
            } => {
                let required = kind.provider().base_url_policy() == BaseUrlPolicy::Required;
                let mut out = vec![
                    line(format!("account `{name}` ({})", kind.as_str())),
                    line(format!("base URL: {input}▏")),
                ];
                if let Some(default) = kind.provider().default_endpoint() {
                    out.push(Line::styled(
                        clip(&format!("empty for the default, {default}"), width),
                        dim,
                    ));
                } else if !required {
                    out.push(Line::styled("empty for the default", dim));
                }
                if let Some(error) = error {
                    out.push(Line::styled(clip(error, width), warn));
                }
                out
            }
            Screen::Key {
                account,
                input,
                error,
            } => {
                let masked: String = "•".repeat(input.chars().count().min(width.saturating_sub(2)));
                let mut out = vec![
                    line(format!("API key for `{account}`")),
                    line(format!("{masked}▏")),
                ];
                if let Some(SignInState::KeyFromEnv { var } | SignInState::EnvUnset { var }) =
                    self.row(account).map(|r| &r.state)
                {
                    out.push(Line::styled(
                        clip(
                            &format!(
                                "this account sets api_key_env = \"{var}\", so a stored key is ignored while it is set"
                            ),
                            width,
                        ),
                        warn,
                    ));
                }
                if let Some(error) = error {
                    out.push(Line::styled(clip(error, width), warn));
                }
                out
            }
            Screen::Waiting {
                account,
                url,
                code,
                notes,
            } => {
                let mut out = vec![line(format!("signing in to `{account}`"))];
                match (url, code) {
                    (Some(url), Some(code)) => {
                        out.push(line(format!("open {url}")));
                        out.push(line(format!("and confirm the code {code}")));
                        out.push(Line::styled("waiting for approval…", dim));
                    }
                    _ => out.push(Line::styled("contacting the console…", dim)),
                }
                for note in notes {
                    out.push(Line::styled(clip(note, width), warn));
                }
                out
            }
            Screen::Confirm { what, account } => match what {
                Confirm::LogOut => vec![
                    line(format!("Log out of `{account}`?")),
                    Line::styled(
                        if self.row(account).is_some_and(|r| {
                            r.kind.provider().credential() == CredentialPolicy::ExternalCli
                        }) {
                            "Fontaine holds no credential for it; the external CLI's own login is not touched."
                        } else {
                            "This removes its stored credential from this machine; nothing is revoked at the provider."
                        },
                        dim,
                    ),
                ],
                Confirm::Remove => vec![
                    line(format!("Remove account `{account}`?")),
                    Line::styled(
                        "This deletes it from your settings file and removes its stored credential.",
                        dim,
                    ),
                ],
                Confirm::Reset { key } => vec![
                    line(format!("Remove `{key}` from `{account}`?")),
                    Line::styled("The account goes back to the default for this key.", dim),
                ],
                Confirm::ResetIdentity => vec![
                    line(format!(
                        "Remove `client_cert` and `client_key` from `{account}`?"
                    )),
                    Line::styled(
                        "The two keys only work together, so both go back to the default.",
                        dim,
                    ),
                ],
                Confirm::BaseUrl { value } => vec![
                    line(format!(
                        "Set base_url of `{account}` to {}?",
                        value.as_deref().unwrap_or("its default")
                    )),
                    Line::styled(
                        "The stored credential is removed first, so it is never sent to a host it was not stored for; log in again afterwards.",
                        warn,
                    ),
                ],
                Confirm::Rename { to } => {
                    let rewritten = self
                        .selected_detail()
                        .map(|d| d.used_by.clone())
                        .unwrap_or_default();
                    let mut out = vec![line(format!("Rename `{account}` to `{to}`?"))];
                    out.push(Line::styled(
                        clip(
                            "The account's settings, the model settings that name it and its stored credential move with it.",
                            width,
                        ),
                        dim,
                    ));
                    for used in rewritten {
                        out.push(Line::styled(
                            clip(&format!("  rewrites {used}"), width),
                            dim,
                        ));
                    }
                    out.push(Line::styled(
                        "A subagent already running on the old name is not moved.",
                        dim,
                    ));
                    out
                }
            },
            Screen::OfferLogin { account, login, .. } => vec![
                line(format!("`{account}` is not signed in. Run `{login}` now?")),
                Line::styled(
                    "It opens a browser and may ask you to paste a code; the terminal is the login's until it ends.",
                    dim,
                ),
            ],
            Screen::Message { text, failed } => text
                .lines()
                .map(|l| {
                    if *failed {
                        Line::styled(clip(l, width), warn)
                    } else {
                        line(l.to_string())
                    }
                })
                .collect(),
        }
    }

    /// The list on the left and the selected account's detail on the right.
    fn wide_body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let left_w = LIST_COLUMNS.min(width / 2);
        let right_w = width.saturating_sub(left_w + 1);
        let mut head = Vec::new();
        if let Some(notice) = &self.notice {
            head.push(Line::styled(
                clip(notice, width),
                Style::default().fg(theme.warning),
            ));
        }
        let room = max_rows.saturating_sub(head.len()).max(1);
        let left = self.short_list(left_w, room);
        let right = self.detail_body(right_w, room, theme, false);
        let rows = left.len().max(right.len()).min(room);
        let pad = |line: Option<&Line<'static>>, w: usize| -> Vec<Span<'static>> {
            let mut spans: Vec<Span<'static>> =
                line.map_or_else(Vec::new, |line| line.spans.clone());
            let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
            if used < w {
                spans.push(Span::raw(" ".repeat(w - used)));
            }
            spans
        };
        head.extend((0..rows).map(|i| {
            let mut spans = pad(left.get(i), left_w);
            spans.push(Span::styled(
                "│",
                Style::default().add_modifier(Modifier::DIM),
            ));
            spans.extend(pad(right.get(i), 0));
            Line::from(spans)
        }));
        head
    }

    /// The list with the name and the state only, for the left pane.
    fn short_list(&self, width: usize, max_rows: usize) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let name_w = self
            .rows
            .iter()
            .map(|r| r.name.chars().count())
            .max()
            .unwrap_or(0);
        let mut lines: Vec<Line<'static>> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let marker = if i == self.selected.get() { ">" } else { " " };
                let text = clip(
                    &format!("{marker} {:<name_w$}  {}", row.name, row.state),
                    width,
                );
                if i == self.selected.get() && self.focus == Focus::List {
                    Line::styled(text, bold.add_modifier(Modifier::REVERSED))
                } else if i == self.selected.get() {
                    Line::styled(text, bold)
                } else {
                    Line::raw(text)
                }
            })
            .collect();
        let add = self.selected.get() == self.rows.len();
        lines.push(if add {
            Line::styled(
                clip("> + add account", width),
                bold.add_modifier(Modifier::REVERSED),
            )
        } else {
            Line::raw("  + add account")
        });
        let room = max_rows.max(1);
        let start = if lines.len() > room {
            (self.selected.get() + 1)
                .saturating_sub(room)
                .min(lines.len() - room)
        } else {
            0
        };
        lines.into_iter().skip(start).take(room).collect()
    }

    /// The selected account in full. `with_notice` puts the one-line notice on top, for the
    /// layout where the list is not on screen to show it.
    fn detail_body(
        &self,
        width: usize,
        max_rows: usize,
        theme: &Theme,
        with_notice: bool,
    ) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let warn = Style::default().fg(theme.warning);
        let Some(row) = self.rows.get(self.selected.get()) else {
            return vec![Line::styled("choose an account, or add one", dim)];
        };
        let mut out: Vec<Line<'static>> = Vec::new();
        if with_notice && let Some(notice) = &self.notice {
            out.push(Line::styled(clip(notice, width), warn));
        }
        let origin = match self.selected_detail().map(|d| d.defined_in) {
            Some(DefinedIn::Settings) => "--settings",
            Some(DefinedIn::UserFile) => "user file",
            None => "",
        };
        let head = format!("{} · {}", row.name, row.kind.as_str());
        let gap = width.saturating_sub(head.chars().count() + origin.chars().count());
        out.push(Line::styled(
            clip(&format!("{head}{}{origin}", " ".repeat(gap.max(1))), width),
            bold,
        ));
        let Some(detail) = self.selected_detail() else {
            out.push(Line::styled("reading the account…", dim));
            return out;
        };
        let focused = self.focus == Focus::Fields;
        let mut group = None;
        for (i, field) in detail.fields.iter().enumerate() {
            if group != Some(field.group) {
                group = Some(field.group);
                out.push(Line::styled(field.group.label(), bold));
                if field.group == Group::Credential {
                    out.push(Line::raw(clip(
                        &format!("  state        {}", detail.state),
                        width,
                    )));
                }
            }
            let marker = if focused && i == self.field.get() {
                ">"
            } else {
                " "
            };
            let text = clip(
                &format!("{marker} {:<16} {}", field.key, field.effective),
                width,
            );
            out.push(if focused && i == self.field.get() {
                Line::styled(text, bold.add_modifier(Modifier::REVERSED))
            } else if detail.defined_in == DefinedIn::Settings {
                Line::styled(text, dim)
            } else {
                Line::raw(text)
            });
        }
        if !detail.fields.iter().any(|f| f.group == Group::Credential) {
            out.push(Line::styled("Credential", bold));
            out.push(Line::raw(clip(
                &format!("  state        {}", detail.state),
                width,
            )));
        }
        let used = if detail.used_by.is_empty() {
            "nothing".to_string()
        } else {
            detail.used_by.join(", ")
        };
        out.push(Line::raw(clip(&format!("Used by       {used}"), width)));
        let status = self.status.get(&detail.name).map_or_else(
            || "not tested (t)".to_string(),
            |(at, text)| format!("{text} · {}", age(at.elapsed().as_secs())),
        );
        out.push(Line::raw(clip(&format!("Status        {status}"), width)));
        if detail.defined_in == DefinedIn::Settings {
            out.push(Line::styled("defined in --settings; edit it there", warn));
        }
        let room = max_rows.max(1);
        if out.len() > room {
            // Keep the header and the focused row in view.
            let head = out.remove(0);
            let cut = if focused {
                out.iter()
                    .position(|l| l.style.add_modifier.contains(Modifier::REVERSED))
                    .unwrap_or(0)
            } else {
                0
            };
            let start = (cut + 1)
                .saturating_sub(room - 1)
                .min(out.len() - (room - 1));
            let mut kept = vec![head];
            kept.extend(out.into_iter().skip(start).take(room - 1));
            return kept;
        }
        out
    }

    fn list_body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let warn = Style::default().fg(theme.warning);
        let name_w = self
            .rows
            .iter()
            .map(|r| r.name.chars().count())
            .max()
            .unwrap_or(0);
        let kind_w = self
            .rows
            .iter()
            .map(|r| r.kind.as_str().chars().count())
            .max()
            .unwrap_or(0);
        let endpoint_w = self
            .rows
            .iter()
            .map(|r| r.endpoint.chars().count())
            .max()
            .unwrap_or(0)
            .min(32);
        let mut lines: Vec<Line<'static>> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let marker = if i == self.selected.get() { ">" } else { " " };
                let text = format!(
                    "{marker} {:<name_w$}  {:<kind_w$}  {:<endpoint_w$}  {}",
                    row.name,
                    row.kind.as_str(),
                    clip(&row.endpoint, endpoint_w),
                    row.state,
                );
                let text = clip(&text, width);
                if i == self.selected.get() {
                    Line::styled(text, bold.add_modifier(Modifier::REVERSED))
                } else {
                    Line::raw(text)
                }
            })
            .collect();
        let add = self.selected.get() == self.rows.len();
        lines.push(if add {
            Line::styled(
                clip("> + add account", width),
                bold.add_modifier(Modifier::REVERSED),
            )
        } else {
            Line::raw("  + add account")
        });
        let window = max_rows.max(1);
        let mut out = Vec::new();
        if let Some(notice) = &self.notice {
            out.push(Line::styled(clip(notice, width), warn));
        }
        let room = window.saturating_sub(out.len()).max(1);
        let start = if lines.len() > room {
            (self.selected.get() + 1)
                .saturating_sub(room)
                .min(lines.len() - room)
        } else {
            0
        };
        out.extend(lines.into_iter().skip(start).take(room));
        out
    }

    /// The text field the dialog has open, as a prompt and what is typed (a key stays masked),
    /// for a renderer that echoes typing instead of redrawing the dialog.
    pub fn field(&self) -> Option<(&'static str, String)> {
        match &self.screen {
            Screen::Name { input, .. } => Some(("name: ", input.clone())),
            Screen::BaseUrl { input, .. } => Some(("base URL: ", input.clone())),
            Screen::Key { input, .. } => Some(("API key: ", "•".repeat(input.chars().count()))),
            Screen::Rename { input, .. } => Some(("new name: ", input.clone())),
            Screen::Edit(edit) => Some(("value: ", edit.input.clone())),
            Screen::Map(MapEdit {
                typing: Some(typing),
                ..
            }) => Some(if typing.on_value {
                ("value: ", typing.value.clone())
            } else {
                ("name: ", typing.name.clone())
            }),
            Screen::Models(ModelsEdit {
                adding: Some(name), ..
            }) => Some(("name: ", name.clone())),
            Screen::Models(edit) => Some(("filter: ", edit.query.clone())),
            _ => None,
        }
    }

    pub fn footer(&self) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        let text = match &self.screen {
            Screen::List if self.focus == Focus::Fields => {
                if self
                    .selected_detail()
                    .is_some_and(|d| d.defined_in == DefinedIn::Settings)
                {
                    "↑↓ PgUp/PgDn field · l log in · o log out · t test · Tab list · Esc back"
                } else {
                    "↑↓ PgUp/PgDn field · Enter edit · Del reset · r rename · e models · t test · Tab list · Esc back"
                }
            }
            Screen::List if self.wide.get() => {
                "↑↓ PgUp/PgDn account · Tab fields · Enter log in · l log in · o log out · r rename · e models · t test · m pick model · a add · d remove · Esc close"
            }
            Screen::List => {
                "↑↓ PgUp/PgDn account · Enter details · l log in · o log out · a add · d remove · Esc close"
            }
            Screen::Edit(_) => "type the value · Enter save · Esc cancel",
            Screen::Map(MapEdit {
                typing: Some(_), ..
            }) => "type · Tab name/value · Enter next · Esc cancel",
            Screen::Map(_) => {
                "↑↓ PgUp/PgDn select · a add · e edit · x remove · Enter save · Esc cancel"
            }
            Screen::Models(ModelsEdit {
                adding: Some(_), ..
            }) => "type a name · Enter add · Esc cancel",
            Screen::Models(edit) => {
                return vec![
                    Line::raw(format!("filter: {}▏", edit.query)),
                    Line::styled(
                        "type to filter · ↑↓ PgUp/PgDn select · Space toggle · Tab checked only · Ctrl-A add · Enter save · Esc clear/cancel",
                        dim,
                    ),
                ];
            }
            Screen::Rename { .. } => "type the new name · Enter next · Esc cancel",
            Screen::Probing { .. } => "asking the provider · up to 10 s",
            Screen::Kind { .. } => "↑/↓ PgUp/PgDn select · Enter next · Esc cancel",
            Screen::Name { .. } => "type a name · Enter next · Esc cancel",
            Screen::BaseUrl { kind, .. } => {
                if kind.provider().base_url_policy() == BaseUrlPolicy::Required {
                    "type the URL · Enter add the account · Esc cancel"
                } else {
                    "type the URL, or Enter on empty for the default · Esc cancel"
                }
            }
            Screen::Key { account, input, .. } => {
                if input.is_empty() && self.key_is_optional(account) {
                    "paste or type the key (hidden) · Enter to skip · Esc cancel"
                } else {
                    "paste or type the key (hidden) · Enter store · Esc cancel"
                }
            }
            Screen::Waiting { .. } => "Esc cancel the sign-in",
            Screen::Confirm { .. } => "y confirm · n/Esc cancel",
            Screen::OfferLogin { .. } => "y run the login · n/Esc not now",
            Screen::Message { .. } => "press any key",
        };
        vec![Line::styled(text, dim)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_sdk::core::accounts::SignInState;
    use ratatui::crossterm::event::KeyModifiers;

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
        press(&mut d, KeyCode::Esc);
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
        let pairs: Vec<(String, String)> =
            (0..50).map(|i| (format!("k{i:02}"), "v".into())).collect();
        d.screen = Screen::Map(MapEdit {
            account: "work".into(),
            key: "wires",
            pairs,
            selected: ListCursor::default(),
            typing: None,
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
}
