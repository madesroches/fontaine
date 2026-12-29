//! The accounts screen: the configured accounts and what each authenticates with, the keys each
//! one's kind accepts, and the actions on them (add, log in, log out, rename, edit, test,
//! remove). It is a pure state machine: keys and results go in, requests for the host to carry
//! out come out, and nothing here touches a file, the network or the session. The `/accounts`
//! overlay and the pre-session setup screen both host it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::Instant;

use fontaine_sdk::core::accounts::{
    AccountDetail, AccountRow, BaseUrlPolicy, DefinedIn, NewAccount, Probe, SignInStep,
};
use fontaine_sdk::core::config::AccountKind;
use fontaine_sdk::core::providers::{self as accounts_providers, CredentialPolicy};
use fontaine_sdk::tools::error_chain::chain;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use toml_edit::{Table, Value};

use crate::input::typed_char;
use crate::picker::{self, ListCursor};
use crate::text::clip;
use crate::text_field::TextField;
use crate::theme::Theme;

mod add;
mod edit;
mod list;
mod models;
mod sign_in;
#[cfg(test)]
mod tests;

use edit::{MapEdit, TextEdit, TextKind, map_body};
use models::{ModelsEdit, models_body};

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
/// The question the map and models editors ask before dropping unsaved changes.
pub(super) const DISCARD_QUESTION: &str = "discard unsaved changes? y discard · n keep editing";
/// The footer beside that question.
const DISCARD_HELP: &str = "y discard · n/Esc keep editing";

/// What a key answers to the discard question.
pub(super) enum DiscardAnswer {
    Leave,
    KeepEditing,
    Ignore,
}

/// Reads a key against the discard question. Each editor sets its own `discard_ask` from the
/// answer, since the question is read while a `&mut` borrow of its screen is held.
pub(super) fn discard_answer(key: &KeyEvent) -> DiscardAnswer {
    if typed_char(key) == Some('y') {
        DiscardAnswer::Leave
    } else if typed_char(key) == Some('n') || key.code == KeyCode::Esc {
        DiscardAnswer::KeepEditing
    } else {
        DiscardAnswer::Ignore
    }
}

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

enum Screen {
    List,
    Kind {
        selected: ListCursor,
    },
    Name {
        kind: AccountKind,
        field: TextField,
    },
    BaseUrl {
        kind: AccountKind,
        name: String,
        field: TextField,
    },
    Key {
        account: String,
        field: TextField,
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
        field: TextField,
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
                    field: TextField::new(account.clone()),
                    from: account,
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

    fn back_to_list(&mut self) {
        self.screen = Screen::List;
        self.adding = None;
        self.selected.set(self.selected.get().min(self.rows.len()));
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
            KeyCode::Char(c) if typed_char(&key) == Some(c) => {
                return self.account_action(c);
            }
            _ => {}
        }
        AccountsKey::None
    }

    fn confirm_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Confirm { what, account } = &self.screen else {
            return AccountsKey::None;
        };
        let (what, account) = (what.clone(), account.clone());
        match key.code {
            KeyCode::Char('y') if typed_char(&key) == Some('y') => {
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
            KeyCode::Esc => {
                self.back_to_list();
                AccountsKey::None
            }
            KeyCode::Char('n') if typed_char(&key) == Some('n') => {
                self.back_to_list();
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
            Screen::Key { field, .. }
            | Screen::Name { field, .. }
            | Screen::BaseUrl { field, .. }
            | Screen::Rename { field, .. } => field.paste(single.trim()),
            Screen::Edit(edit) => {
                let text = single.trim();
                if !matches!(edit.kind, TextKind::Int { .. })
                    || text.chars().all(|c| c.is_ascii_digit())
                {
                    edit.field.paste(text);
                }
            }
            Screen::Map(edit) => {
                if let Some(typing) = &mut edit.typing {
                    if typing.on_value {
                        typing.value.paste(single.trim());
                    } else {
                        typing.name.paste(single.trim());
                    }
                }
            }
            Screen::Models(edit) => {
                if let Some(name) = &mut edit.adding {
                    name.paste(single.trim());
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

    fn fail(&mut self, text: String) {
        match &mut self.screen {
            Screen::Name { field, .. }
            | Screen::BaseUrl { field, .. }
            | Screen::Key { field, .. }
            | Screen::Rename { field, .. } => field.error = Some(text),
            Screen::Edit(edit) => edit.field.error = Some(text),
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
            Screen::Edit(_) => self.edit_body(width, theme),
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
            Screen::Rename { .. } => self.rename_body(width, theme),
            Screen::Probing { .. } => self.probing_body(width),
            Screen::Kind { .. } | Screen::Name { .. } | Screen::BaseUrl { .. } => {
                self.add_body(width, max_rows, theme)
            }
            Screen::Key { .. } | Screen::Waiting { .. } | Screen::OfferLogin { .. } => {
                self.sign_in_body(width, theme)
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

    /// The text field the dialog has open, as a prompt and what is typed (a key stays masked),
    /// for a renderer that echoes typing instead of redrawing the dialog.
    pub fn field(&self) -> Option<(&'static str, String)> {
        match &self.screen {
            Screen::Name { field, .. } => Some(("name: ", field.input.clone())),
            Screen::BaseUrl { field, .. } => Some(("base URL: ", field.input.clone())),
            Screen::Key { field, .. } => {
                Some(("API key: ", "•".repeat(field.input.chars().count())))
            }
            Screen::Rename { field, .. } => Some(("new name: ", field.input.clone())),
            Screen::Edit(edit) => Some(("value: ", edit.field.input.clone())),
            Screen::Map(MapEdit {
                typing: Some(typing),
                ..
            }) => Some(if typing.on_value {
                ("value: ", typing.value.input.clone())
            } else {
                ("name: ", typing.name.input.clone())
            }),
            Screen::Models(ModelsEdit {
                adding: Some(name), ..
            }) => Some(("name: ", name.input.clone())),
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
            Screen::Map(MapEdit {
                discard_ask: true, ..
            }) => DISCARD_HELP,
            Screen::Map(_) => {
                "↑↓ PgUp/PgDn select · a add · e edit · Del/x remove · Enter save · Esc back (asks to discard)"
            }
            Screen::Models(ModelsEdit {
                adding: Some(_), ..
            }) => "type a name · Enter add · Esc cancel",
            Screen::Models(edit) => {
                let help = if edit.discard_ask {
                    DISCARD_HELP
                } else {
                    "type to filter · ↑↓ PgUp/PgDn select · Space toggle · Del remove · Tab checked only · Ctrl-A add · Enter save · Esc clear/back"
                };
                return vec![
                    Line::raw(format!("filter: {}▏", edit.query)),
                    Line::styled(help, dim),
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
            Screen::Key { account, field } => {
                if field.input.is_empty() && self.key_is_optional(account) {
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
