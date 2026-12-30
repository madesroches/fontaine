//! The roles screen: the guardian's model, the six built-in model roles and the user's own,
//! with the entries of the selected one. Entries are edited as a draft that Enter saves. It is
//! a pure state machine: keys and results go in, requests for the host to carry out come out,
//! and nothing here touches a file or the session. The `/roles` overlay hosts it.

use fontaine_sdk::agents::registry::valid_role_name;
use fontaine_sdk::core::model_roles::MAIN_ROLE;
use fontaine_sdk::core::roles::{DefinedIn, RoleChange, RoleRow, RowKind};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::input::typed_char;
use crate::picker::{ListCursor, MAX_ROWS};
use crate::text::clip;
use crate::text_field::{FieldEvent, TextField, caret};
use crate::theme::Theme;

/// The width from which the list and the detail share the screen.
const WIDE_MIN: usize = 100;
/// The columns of the list pane in the wide layout, divider included.
const LIST_COLUMNS: usize = 33;

/// Where the session's guardian runs, and where that came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardianState {
    /// `<account>/<model>` the live guardian runs on.
    pub running: String,
    pub origin: GuardianOrigin,
    /// Why it cannot be asked, when it cannot.
    pub unavailable: Option<String>,
}

/// Why the guardian runs where it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardianOrigin {
    /// `[guardian] model` names it.
    Pinned,
    /// The highest-ranked benchmark-validated model an account offers.
    ValidatedDefault,
    /// Nothing validated is available, so the main model judges.
    MainFallback,
}

impl GuardianOrigin {
    /// How the detail pane says where the guardian's model came from.
    pub fn label(self) -> &'static str {
        match self {
            GuardianOrigin::Pinned => "pinned by `[guardian] model`",
            GuardianOrigin::ValidatedDefault => "$guardian_default",
            GuardianOrigin::MainFallback => "follows the main model",
        }
    }
}

/// What the screen asks its host to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RolesKey {
    None,
    Close,
    /// Choose an entry for this role from the model picker; answered with
    /// [`RolesOutcome::Picked`].
    PickEntry {
        role: String,
    },
    /// Choose the guardian's one model from the model picker; answered with
    /// [`RolesOutcome::Picked`].
    PickGuardian,
    /// Validate, write and apply the change; answered with [`RolesOutcome::Saved`],
    /// [`RolesOutcome::Failed`] or [`RolesOutcome::Referenced`].
    Save(RoleChange),
    /// Pin the guardian to this model, or with `None` unset `[guardian] model` so it goes back
    /// to the validated default, else the main model; answered with [`RolesOutcome::Saved`] or
    /// [`RolesOutcome::Failed`].
    SaveGuardian(Option<String>),
}

/// What the host tells the screen back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RolesOutcome {
    /// The rows, freshly read, the model the session's main chain is serving now and where the
    /// guardian runs.
    Rows {
        rows: Vec<RoleRow>,
        serving: Option<String>,
        guardian: GuardianState,
    },
    /// The picker chose this entry for the role being edited.
    Picked(String),
    /// The change is saved and applied (its rows are already in the last `Rows`); `name` is the
    /// role it left, under its new name after a rename.
    Saved {
        name: String,
    },
    Failed(String),
    /// Settings or agent files still name the role.
    Referenced {
        keys: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    List,
    Entries,
}

enum NameFor {
    Add,
    Rename { from: String },
}

#[derive(Clone, PartialEq, Eq)]
enum Confirm {
    Delete { name: String },
    Rename { from: String, to: String },
    Discard,
}

enum Screen {
    Browse,
    Name { purpose: NameFor, field: TextField },
    Confirm(Confirm),
    Message { text: String, failed: bool },
    Referenced { name: String, keys: Vec<String> },
}

/// The entries of one role while they are being changed.
struct Draft {
    name: String,
    kind: RowKind,
    original: Vec<String>,
    entries: Vec<String>,
    /// Index into the entries, with one more for "add entry".
    selected: ListCursor,
    /// A refusal or a failed save, shown under the entries.
    status: Option<String>,
}

impl Draft {
    fn dirty(&self) -> bool {
        self.entries != self.original
    }
}

pub struct RolesScreen {
    rows: Vec<RoleRow>,
    /// Index into the rows, with one more for "add role".
    selected: ListCursor,
    focus: Focus,
    draft: Option<Draft>,
    screen: Screen,
    /// The role the add flow created before it has an entry; it is not in the settings yet.
    local_new: Option<String>,
    /// The model the session's main chain is serving, to mark among the entries of its role.
    serving: Option<String>,
    /// Where the session's guardian runs.
    guardian: GuardianState,
    /// A line on the list, such as an unknown role name or a refusal.
    notice: Option<String>,
    /// Whether the last draw had room for the list and the detail side by side.
    wide: std::cell::Cell<bool>,
    /// The rows PgUp/PgDn move by: the item room of the last draw.
    page: std::cell::Cell<usize>,
    /// A request is out and the host has not answered.
    busy: bool,
}

fn count(n: usize) -> String {
    match n {
        1 => "1 entry".to_string(),
        n => format!("{n} entries"),
    }
}

fn read_only_text(row: &RoleRow) -> String {
    match row.defined_in {
        DefinedIn::Settings => "defined in --settings; edit it there".to_string(),
        other => format!("set by {} settings; edit it there", other.label()),
    }
}

impl RolesScreen {
    /// A screen on the list, or on `target`'s entries. An unknown name opens the list with a
    /// line saying so. `serving` is the model the session's main chain is on and `guardian`
    /// where the session's guardian runs.
    pub fn new(
        rows: Vec<RoleRow>,
        target: Option<&str>,
        serving: Option<String>,
        guardian: GuardianState,
    ) -> RolesScreen {
        let mut screen = RolesScreen {
            rows,
            selected: ListCursor::default(),
            focus: Focus::List,
            draft: None,
            screen: Screen::Browse,
            local_new: None,
            serving,
            guardian,
            notice: None,
            wide: std::cell::Cell::new(true),
            page: std::cell::Cell::new(MAX_ROWS),
            busy: false,
        };
        if let Some(name) = target.filter(|t| !t.is_empty()) {
            match screen.rows.iter().position(|r| r.name == name) {
                Some(at) => {
                    screen.selected.set(at);
                    screen.enter_entries();
                }
                None => {
                    let known: Vec<&str> = screen.rows.iter().map(|r| r.name.as_str()).collect();
                    screen.notice = Some(format!(
                        "unknown role `{name}`; roles: {}",
                        known.join(", ")
                    ));
                }
            }
        }
        screen
    }

    fn row(&self) -> Option<&RoleRow> {
        self.rows.get(self.selected.get())
    }

    fn read_only(&self) -> bool {
        self.row().is_some_and(|r| r.defined_in.read_only())
    }

    fn defined(&self, name: &str) -> bool {
        self.local_new.as_deref() == Some(name)
            || self
                .rows
                .iter()
                .any(|r| r.name == name && r.defined_in != DefinedIn::NotDefined)
    }

    fn name_problem(&self, name: &str, renaming: Option<&str>) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        if let Err(why) = valid_role_name(name) {
            return Some(why);
        }
        if renaming == Some(name) {
            return Some("that is already its name".to_string());
        }
        if renaming.is_some() && name == MAIN_ROLE {
            return Some("a role cannot be renamed to `main`".to_string());
        }
        self.defined(name)
            .then(|| format!("`{name}` is already defined"))
    }

    fn enter_entries(&mut self) {
        let Some(row) = self.row() else { return };
        let draft = Draft {
            name: row.name.clone(),
            kind: row.kind,
            original: row.entries.clone(),
            entries: row.entries.clone(),
            selected: ListCursor::default(),
            status: None,
        };
        self.focus = Focus::Entries;
        self.draft = Some(draft);
    }

    fn leave_entries(&mut self) {
        self.focus = Focus::List;
        self.draft = None;
        if let Some(name) = self.local_new.take() {
            self.rows.retain(|r| r.name != name);
            self.selected.set(self.selected.get().min(self.rows.len()));
        }
    }

    /// Esc on the entries: back to the list, after asking when the draft holds changes.
    fn back_from_entries(&mut self) {
        if self.draft.as_ref().is_some_and(Draft::dirty) {
            self.screen = Screen::Confirm(Confirm::Discard);
        } else {
            self.leave_entries();
        }
    }

    fn request(&mut self, key: RolesKey) -> RolesKey {
        self.busy = true;
        key
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> RolesKey {
        if key.kind == KeyEventKind::Release {
            return RolesKey::None;
        }
        if self.busy {
            return if key.code == KeyCode::Esc {
                RolesKey::Close
            } else {
                RolesKey::None
            };
        }
        match &self.screen {
            Screen::Browse if self.focus == Focus::Entries => self.entries_key(key),
            Screen::Browse => self.list_key(key),
            Screen::Name { .. } => self.name_key(key),
            Screen::Confirm(_) => self.confirm_key(key),
            Screen::Message { .. } | Screen::Referenced { .. } => {
                self.screen = Screen::Browse;
                RolesKey::None
            }
        }
    }

    fn list_key(&mut self, key: KeyEvent) -> RolesKey {
        self.notice = None;
        let total = self.rows.len() + 1;
        if self.selected.jump_key(&key, total, self.page.get()) {
            return RolesKey::None;
        }
        match key.code {
            KeyCode::Esc => return RolesKey::Close,
            KeyCode::Up | KeyCode::Char('k') => self.selected.step(total, true),
            KeyCode::Down | KeyCode::Char('j') => self.selected.step(total, false),
            KeyCode::Tab | KeyCode::Right => {
                if self.selected.get() < self.rows.len() {
                    self.enter_entries();
                }
            }
            KeyCode::Enter => {
                if self.selected.get() < self.rows.len() {
                    self.enter_entries();
                } else {
                    self.start_add();
                }
            }
            KeyCode::Char('a') if typed_char(&key) == Some('a') => self.start_add(),
            KeyCode::Char('r') if typed_char(&key) == Some('r') => self.start_rename(),
            KeyCode::Char('d') if typed_char(&key) == Some('d') => self.start_delete(),
            _ => {}
        }
        RolesKey::None
    }

    fn start_add(&mut self) {
        self.screen = Screen::Name {
            purpose: NameFor::Add,
            field: TextField::default(),
        };
    }

    fn start_rename(&mut self) {
        let Some(row) = self.row() else { return };
        let reason = if row.kind == RowKind::Guardian {
            Some(format!(
                "`{}` is not a role: it cannot be renamed",
                row.name
            ))
        } else if row.defined_in.read_only() {
            Some(read_only_text(row))
        } else if row.builtin || row.defined_in == DefinedIn::NotDefined {
            Some(format!(
                "`{}` is a built-in role and cannot be renamed",
                row.name
            ))
        } else {
            None
        };
        match reason {
            Some(reason) => self.notice = Some(reason),
            None => {
                self.screen = Screen::Name {
                    purpose: NameFor::Rename {
                        from: row.name.clone(),
                    },
                    field: TextField::default(),
                }
            }
        }
    }

    fn start_delete(&mut self) {
        let Some(row) = self.row() else { return };
        let reason = if row.kind == RowKind::Guardian {
            Some(format!(
                "`{}` is not a role: it cannot be deleted; clear its model on the row to go back to the default",
                row.name
            ))
        } else if row.defined_in == DefinedIn::NotDefined {
            Some(format!("`{}` is not defined", row.name))
        } else if row.defined_in.read_only() {
            Some(read_only_text(row))
        } else if row.name == MAIN_ROLE {
            Some("`main` cannot be deleted: it is the session's model".to_string())
        } else if row.session_on {
            Some(format!(
                "the session runs on `{}`; switch with /model first",
                row.name
            ))
        } else {
            None
        };
        match reason {
            Some(reason) => self.notice = Some(reason),
            None => {
                self.screen = Screen::Confirm(Confirm::Delete {
                    name: row.name.clone(),
                })
            }
        }
    }

    fn name_key(&mut self, key: KeyEvent) -> RolesKey {
        let event = match &mut self.screen {
            Screen::Name { field, .. } => field.key(&key, |_| true),
            _ => return RolesKey::None,
        };
        let renaming = match &self.screen {
            Screen::Name {
                purpose: NameFor::Rename { from },
                ..
            } => Some(from.clone()),
            _ => None,
        };
        match event {
            FieldEvent::Cancel => {
                self.screen = Screen::Browse;
                RolesKey::None
            }
            FieldEvent::Submit => {
                let name = match &self.screen {
                    Screen::Name { field, .. } => field.input.trim().to_string(),
                    _ => return RolesKey::None,
                };
                let problem = if name.is_empty() {
                    Some("type a name".to_string())
                } else {
                    self.name_problem(&name, renaming.as_deref())
                };
                if let Some(problem) = problem {
                    if let Screen::Name { field, .. } = &mut self.screen {
                        field.error = Some(problem);
                    }
                    return RolesKey::None;
                }
                match renaming {
                    Some(from) => {
                        self.screen = Screen::Confirm(Confirm::Rename { from, to: name });
                    }
                    None => self.add_role(name),
                }
                RolesKey::None
            }
            FieldEvent::Edited | FieldEvent::Ignored => RolesKey::None,
        }
    }

    /// Opens the entries of a role that has none yet: an undefined built-in is selected where
    /// it is, any other name gets a row of its own until it is saved.
    fn add_role(&mut self, name: String) {
        self.screen = Screen::Browse;
        match self.rows.iter().position(|r| r.name == name) {
            Some(at) => self.selected.set(at),
            None => {
                let row = RoleRow {
                    name: name.clone(),
                    kind: RowKind::Role,
                    builtin: false,
                    used_for: None,
                    when_undefined: None,
                    entries: Vec::new(),
                    resolved: Vec::new(),
                    defined_in: DefinedIn::NotDefined,
                    used_by: Vec::new(),
                    fallback_files: Vec::new(),
                    session_on: false,
                };
                let at = self
                    .rows
                    .iter()
                    .position(|r| r.kind == RowKind::Role && !r.builtin && r.name > name)
                    .unwrap_or(self.rows.len());
                self.rows.insert(at, row);
                self.selected.set(at);
                self.local_new = Some(name);
            }
        }
        self.enter_entries();
    }

    fn confirm_key(&mut self, key: KeyEvent) -> RolesKey {
        let Screen::Confirm(what) = &self.screen else {
            return RolesKey::None;
        };
        let what = what.clone();
        match key.code {
            KeyCode::Char('y') if typed_char(&key) == Some('y') => match what {
                Confirm::Delete { name } => {
                    self.request(RolesKey::Save(RoleChange::Remove { name }))
                }
                Confirm::Rename { from, to } => {
                    self.request(RolesKey::Save(RoleChange::Rename { from, to }))
                }
                Confirm::Discard => {
                    self.screen = Screen::Browse;
                    self.leave_entries();
                    RolesKey::None
                }
            },
            KeyCode::Esc => {
                self.screen = Screen::Browse;
                RolesKey::None
            }
            KeyCode::Char('n') if typed_char(&key) == Some('n') => {
                self.screen = Screen::Browse;
                RolesKey::None
            }
            _ => RolesKey::None,
        }
    }

    fn entries_key(&mut self, key: KeyEvent) -> RolesKey {
        let read_only = self.read_only();
        let Some(draft) = self.draft.as_mut() else {
            self.focus = Focus::List;
            return RolesKey::None;
        };
        draft.status = None;
        let guardian = draft.kind == RowKind::Guardian;
        let total = draft.entries.len() + 1;
        if draft.selected.jump_key(&key, total, self.page.get()) {
            return RolesKey::None;
        }
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let removing = key.code == KeyCode::Delete
            || (key.code == KeyCode::Char('x') && typed_char(&key) == Some('x'));
        match key.code {
            KeyCode::Esc | KeyCode::Tab | KeyCode::Left => self.back_from_entries(),
            KeyCode::Up if shift => move_entry(draft, true, read_only),
            KeyCode::Down if shift => move_entry(draft, false, read_only),
            KeyCode::Char('K') if typed_char(&key) == Some('K') => {
                move_entry(draft, true, read_only)
            }
            KeyCode::Char('J') if typed_char(&key) == Some('J') => {
                move_entry(draft, false, read_only)
            }
            KeyCode::Up | KeyCode::Char('k') => draft.selected.step(total, true),
            KeyCode::Down | KeyCode::Char('j') => draft.selected.step(total, false),
            KeyCode::Char('a') if typed_char(&key) == Some('a') => return self.pick_entry(),
            KeyCode::Char('u') if guardian && typed_char(&key) == Some('u') => {
                return self.unset_guardian();
            }
            KeyCode::Enter if draft.selected.get() == draft.entries.len() => {
                return self.pick_entry();
            }
            KeyCode::Enter if guardian => return self.save_guardian(),
            KeyCode::Enter => return self.save(),
            _ if removing => {
                if read_only {
                    draft.status = Some("read-only".to_string());
                } else if draft.selected.get() < draft.entries.len() {
                    draft.entries.remove(draft.selected.get());
                    draft
                        .selected
                        .set(draft.selected.get().min(draft.entries.len()));
                }
            }
            _ => {}
        }
        RolesKey::None
    }

    fn pick_entry(&mut self) -> RolesKey {
        if self.read_only() {
            let text = self.row().map(read_only_text).unwrap_or_default();
            if let Some(draft) = &mut self.draft {
                draft.status = Some(text);
            }
            return RolesKey::None;
        }
        match &self.draft {
            Some(draft) if draft.kind == RowKind::Guardian => RolesKey::PickGuardian,
            Some(draft) => RolesKey::PickEntry {
                role: draft.name.clone(),
            },
            None => RolesKey::None,
        }
    }

    /// Enter on the guardian's one entry: pins it when the draft changed it.
    fn save_guardian(&mut self) -> RolesKey {
        if self.read_only() {
            let text = self.row().map(read_only_text).unwrap_or_default();
            if let Some(draft) = &mut self.draft {
                draft.status = Some(text);
            }
            return RolesKey::None;
        }
        let Some(draft) = self.draft.as_mut() else {
            return RolesKey::None;
        };
        if !draft.dirty() {
            draft.status = Some("nothing changed".to_string());
            return RolesKey::None;
        }
        let model = draft.entries.first().cloned();
        self.request(RolesKey::SaveGuardian(model))
    }

    /// `u` on the guardian's entries: unsets `[guardian] model` whatever the draft holds.
    fn unset_guardian(&mut self) -> RolesKey {
        if self.read_only() {
            let text = self.row().map(read_only_text).unwrap_or_default();
            if let Some(draft) = &mut self.draft {
                draft.status = Some(text);
            }
            return RolesKey::None;
        }
        if self
            .row()
            .is_none_or(|r| r.defined_in == DefinedIn::NotDefined)
        {
            if let Some(draft) = &mut self.draft {
                draft.status = Some("nothing changed".to_string());
            }
            return RolesKey::None;
        }
        self.request(RolesKey::SaveGuardian(None))
    }

    fn save(&mut self) -> RolesKey {
        if self.read_only() {
            let text = self.row().map(read_only_text).unwrap_or_default();
            if let Some(draft) = &mut self.draft {
                draft.status = Some(text);
            }
            return RolesKey::None;
        }
        let Some(draft) = self.draft.as_mut() else {
            return RolesKey::None;
        };
        if draft.entries.is_empty() {
            draft.status = Some(
                "a role names at least one model; delete the role from the list with d instead"
                    .to_string(),
            );
            return RolesKey::None;
        }
        if !draft.dirty() {
            draft.status = Some("nothing changed".to_string());
            return RolesKey::None;
        }
        let change = RoleChange::Set {
            name: draft.name.clone(),
            entries: draft.entries.clone(),
        };
        self.request(RolesKey::Save(change))
    }

    pub fn handle_paste(&mut self, text: &str) {
        if self.busy {
            return;
        }
        if let Screen::Name { field, .. } = &mut self.screen {
            field.paste(text.replace(['\r', '\n'], "").trim());
        }
    }

    /// Takes in what the host did.
    pub fn finish(&mut self, outcome: RolesOutcome) -> RolesKey {
        match outcome {
            RolesOutcome::Rows {
                rows,
                serving,
                guardian,
            } => {
                let name = self.row().map(|r| r.name.clone());
                self.rows = rows;
                self.serving = serving;
                self.guardian = guardian;
                self.local_new = None;
                self.selected.set(
                    name.and_then(|name| self.rows.iter().position(|r| r.name == name))
                        .unwrap_or(0)
                        .min(self.rows.len()),
                );
                if let Some(draft) = &self.draft
                    && !self.rows.iter().any(|r| r.name == draft.name)
                {
                    self.draft = None;
                    self.focus = Focus::List;
                }
            }
            RolesOutcome::Picked(entry) => {
                if let Some(draft) = &mut self.draft {
                    if draft.kind == RowKind::Guardian {
                        if draft.entries.first() == Some(&entry) {
                            draft.status =
                                Some(format!("`{entry}` is already the guardian's model"));
                        } else {
                            draft.entries = vec![entry];
                            draft.selected.set(0);
                        }
                    } else if draft.entries.contains(&entry) {
                        draft.status = Some(format!("`{entry}` is already in the role"));
                    } else {
                        draft.entries.push(entry);
                        draft.selected.set(draft.entries.len() - 1);
                    }
                }
            }
            RolesOutcome::Saved { name } => {
                self.busy = false;
                self.screen = Screen::Browse;
                self.draft = None;
                self.local_new = None;
                self.focus = Focus::List;
                if let Some(at) = self.rows.iter().position(|r| r.name == name) {
                    self.selected.set(at);
                }
            }
            RolesOutcome::Failed(text) => {
                self.busy = false;
                if matches!(self.screen, Screen::Confirm(_)) {
                    self.screen = Screen::Message { text, failed: true };
                } else if let Some(draft) = &mut self.draft {
                    draft.status = Some(text);
                } else {
                    self.notice = Some(text);
                }
            }
            RolesOutcome::Referenced { keys } => {
                self.busy = false;
                let name = match &self.screen {
                    Screen::Confirm(Confirm::Delete { name }) => name.clone(),
                    Screen::Confirm(Confirm::Rename { from, .. }) => from.clone(),
                    _ => self.row().map(|r| r.name.clone()).unwrap_or_default(),
                };
                self.screen = Screen::Referenced { name, keys };
            }
        }
        RolesKey::None
    }

    /// The entries the detail shows: the draft's while one is open on the selected role.
    fn shown_entries(&self) -> &[String] {
        match (&self.draft, self.row()) {
            (Some(draft), Some(row)) if draft.name == row.name => &draft.entries,
            (_, Some(row)) => &row.entries,
            _ => &[],
        }
    }

    /// The models a list of entries stands for, each once at its first position.
    fn resolve(&self, entries: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for entry in entries {
            let name = if entry == "$main" { MAIN_ROLE } else { entry };
            let spliced: Vec<String> = if entry.contains('/') {
                vec![entry.clone()]
            } else {
                self.rows
                    .iter()
                    .find(|r| r.name == name)
                    .map(|r| r.resolved.clone())
                    .unwrap_or_default()
            };
            for model in spliced {
                if !out.contains(&model) {
                    out.push(model);
                }
            }
        }
        out
    }

    fn state_text(row: &RoleRow) -> String {
        match (row.kind, row.defined_in) {
            (RowKind::Guardian, DefinedIn::GuardianKey) => "pinned".to_string(),
            (RowKind::Guardian, DefinedIn::NotDefined) => "unset".to_string(),
            (_, DefinedIn::NotDefined) => "not defined".to_string(),
            (_, DefinedIn::Settings) => "--settings".to_string(),
            (_, DefinedIn::Layer(slot)) => slot.label().to_string(),
            (_, DefinedIn::UserFile | DefinedIn::ModelKey | DefinedIn::GuardianKey) => {
                count(row.entries.len())
            }
        }
    }

    pub fn body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        self.body_as(width, max_rows, theme, false)
    }

    /// [`RolesScreen::body`]; `linear` is the screen-reader mode, which never splits the width
    /// into panes.
    pub fn body_as(
        &self,
        width: usize,
        max_rows: usize,
        theme: &Theme,
        linear: bool,
    ) -> Vec<Line<'static>> {
        self.wide.set(width >= WIDE_MIN && !linear);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let warn = Style::default().fg(theme.warning);
        let line = |text: String| Line::raw(clip(&text, width));
        match &self.screen {
            Screen::Browse => {
                let mut out = Vec::new();
                if let Some(notice) = &self.notice {
                    out.push(Line::styled(clip(notice, width), warn));
                }
                let room = max_rows.saturating_sub(out.len()).max(1);
                self.page.set(room);
                if self.wide.get() {
                    out.extend(self.wide_body(width, room, theme));
                } else if self.focus == Focus::Entries {
                    out.extend(self.detail(width, room, theme));
                } else {
                    out.extend(self.list(width, room, true));
                }
                out
            }
            Screen::Name { purpose, field } => {
                let (title, renaming) = match purpose {
                    NameFor::Add => ("add a role".to_string(), None),
                    NameFor::Rename { from } => (format!("rename `{from}`"), Some(from.as_str())),
                };
                let input = &field.input;
                let mut out = vec![
                    line(title),
                    line(format!("name: {}", caret(input, field.cursor))),
                ];
                let problem = field
                    .error
                    .clone()
                    .or_else(|| self.name_problem(input.trim(), renaming));
                match problem {
                    Some(problem) => out.push(Line::styled(clip(&problem, width), warn)),
                    None => out.push(Line::styled("letters, digits, `_` and `-`", dim)),
                }
                out
            }
            Screen::Confirm(what) => self.confirm_body(what, width, theme),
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
            Screen::Referenced { name, keys } => {
                let mut out = vec![line(format!("`{name}` is still named by:"))];
                for key in keys {
                    out.push(line(format!("  {key}")));
                }
                out.push(Line::styled(
                    "Edit those by hand first, then try again.",
                    dim,
                ));
                out
            }
        }
    }

    fn confirm_body(&self, what: &Confirm, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        let warn = Style::default().fg(theme.warning);
        let line = |text: String| Line::raw(clip(&text, width));
        match what {
            Confirm::Delete { name } => {
                let row = self.rows.iter().find(|r| r.name == *name);
                let mut out = vec![line(format!("Delete role `{name}`?"))];
                match row.and_then(|r| r.when_undefined) {
                    Some(otherwise) => out.push(Line::styled(
                        clip(&format!("Without it: {otherwise}."), width),
                        dim,
                    )),
                    None => out.push(Line::styled("It is removed from your settings file.", dim)),
                }
                if let Some(row) = row {
                    for file in &row.fallback_files {
                        out.push(Line::styled(
                            clip(&format!("  {file} will run on the session model"), width),
                            warn,
                        ));
                    }
                }
                out
            }
            Confirm::Rename { from, to } => {
                let row = self.rows.iter().find(|r| r.name == *from);
                let mut out = vec![line(format!("Rename `{from}` to `{to}`?"))];
                out.push(Line::styled(
                    "The role and the settings in your file that name it move with it.",
                    dim,
                ));
                if let Some(row) = row {
                    for used in row.used_by.iter().filter(|k| !k.starts_with("agent file")) {
                        out.push(Line::styled(
                            clip(&format!("  rewrites {used}"), width),
                            dim,
                        ));
                    }
                    for file in &row.fallback_files {
                        out.push(Line::styled(
                            clip(&format!("  {file} will run on the session model"), width),
                            warn,
                        ));
                    }
                }
                if let Some((_, used, _)) = fontaine_sdk::core::model_roles::BUILTIN_ROLES
                    .iter()
                    .find(|(name, _, _)| name == to)
                {
                    out.push(Line::styled(
                        clip(
                            &format!("`{to}` is a built-in role: it will be used for {used}."),
                            width,
                        ),
                        warn,
                    ));
                }
                out.push(Line::styled(
                    "A subagent already running keeps the list it started with.",
                    dim,
                ));
                out
            }
            Confirm::Discard => {
                let name = self.draft.as_ref().map(|d| d.name.as_str()).unwrap_or("");
                vec![
                    line(format!("Discard changes to `{name}`?")),
                    Line::styled("The role stays as it was saved.", dim),
                ]
            }
        }
    }

    fn wide_body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let left_w = LIST_COLUMNS.min(width / 2);
        let right_w = width.saturating_sub(left_w + 1);
        let left = self.list(left_w, max_rows, false);
        let right = self.detail(right_w, max_rows, theme);
        let rows = left.len().max(right.len()).min(max_rows);
        let pad = |line: Option<&Line<'static>>, w: usize| -> Vec<Span<'static>> {
            let mut spans: Vec<Span<'static>> =
                line.map_or_else(Vec::new, |line| line.spans.clone());
            let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
            if used < w {
                spans.push(Span::raw(" ".repeat(w - used)));
            }
            spans
        };
        (0..rows)
            .map(|i| {
                let mut spans = pad(left.get(i), left_w);
                spans.push(Span::styled(
                    "│",
                    Style::default().add_modifier(Modifier::DIM),
                ));
                spans.extend(pad(right.get(i), 0));
                Line::from(spans)
            })
            .collect()
    }

    /// The roles under their headings (`session` for the guardian's row, then `built-in` and
    /// `yours`) and the "add role" row. `preview` adds the models a row resolves to, for the list
    /// that has the width to itself.
    fn list(&self, width: usize, max_rows: usize, preview: bool) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let name_w = self
            .rows
            .iter()
            .map(|r| r.name.chars().count())
            .max()
            .unwrap_or(0);
        let state_w = if preview { 11 } else { 0 };
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut selected_line = 0;
        let dirty = self.draft.as_ref().filter(|d| d.dirty()).map(|d| &d.name);
        let mut heading = None;
        for (i, row) in self.rows.iter().enumerate() {
            let group = match row.kind {
                RowKind::Guardian => "session",
                RowKind::Role if row.builtin => "built-in",
                RowKind::Role => "yours",
            };
            if heading != Some(group) {
                lines.push(Line::styled(group, dim));
                heading = Some(group);
            }
            let chosen = i == self.selected.get();
            let marker = if chosen { ">" } else { " " };
            let star = if dirty == Some(&row.name) { " *" } else { "" };
            let mut text = format!(
                "{marker} {:<name_w$}  {:<state_w$}{star}",
                row.name,
                Self::state_text(row)
            );
            if preview && !row.resolved.is_empty() {
                text.push_str(&format!(" {}", row.resolved.join(", ")));
            }
            let text = clip(text.trim_end(), width);
            if chosen {
                selected_line = lines.len();
                let style = if self.focus == Focus::List {
                    bold.add_modifier(Modifier::REVERSED)
                } else {
                    bold
                };
                lines.push(Line::styled(text, style));
            } else if row.defined_in.read_only() {
                lines.push(Line::styled(text, dim));
            } else {
                lines.push(Line::raw(text));
            }
        }
        if heading != Some("yours") {
            lines.push(Line::styled("yours", dim));
        }
        let chosen = self.selected.get() == self.rows.len();
        if chosen {
            selected_line = lines.len();
        }
        lines.push(if chosen {
            Line::styled(
                clip("> + add role", width),
                bold.add_modifier(Modifier::REVERSED),
            )
        } else {
            Line::raw(clip("  + add role", width))
        });
        let start = crate::picker::window_start(selected_line, lines.len(), max_rows.max(1));
        lines
            .into_iter()
            .skip(start)
            .take(max_rows.max(1))
            .collect()
    }

    /// The selected role: where it is defined, its entries and what they resolve to.
    fn detail(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let warn = Style::default().fg(theme.warning);
        let Some(row) = self.row() else {
            return vec![Line::styled(
                clip(
                    "add a role with its own name; entries come from the model picker",
                    width,
                ),
                dim,
            )];
        };
        let entries = self.shown_entries();
        let editing = self.focus == Focus::Entries;
        let guardian = row.kind == RowKind::Guardian;
        let modified = self.draft.as_ref().is_some_and(Draft::dirty);
        let mut out: Vec<Line<'static>> = Vec::new();
        let mut title = row.name.clone();
        if let Some(used) = row.used_for {
            title.push_str(&format!(" · {used}"));
        }
        out.push(Line::styled(clip(&title, width), bold));
        let place = match row.defined_in {
            DefinedIn::NotDefined => "not defined".to_string(),
            other => format!("defined in {}", other.label()),
        };
        out.push(Line::styled(
            clip(
                &if modified {
                    format!("modified · {place}")
                } else {
                    place
                },
                width,
            ),
            dim,
        ));
        if row.defined_in == DefinedIn::NotDefined
            && entries.is_empty()
            && let Some(otherwise) = row.when_undefined
        {
            out.push(Line::raw(clip(
                &format!("Not defined: {otherwise}."),
                width,
            )));
        }
        out.push(Line::styled(
            if guardian { "Model" } else { "Entries" },
            bold,
        ));
        let serving_at = self.serving_index(row, entries);
        for (i, entry) in entries.iter().enumerate() {
            let chosen = editing && self.draft.as_ref().is_some_and(|d| d.selected.get() == i);
            let mut text = format!(
                "{}  {i1:<2} {entry}",
                if chosen { ">" } else { " " },
                i1 = i + 1
            );
            let mut notes: Vec<String> = Vec::new();
            if !guardian && !entry.contains('/') {
                let splices = self.resolve(std::slice::from_ref(entry));
                notes.push(if splices.is_empty() {
                    "role (not defined)".to_string()
                } else {
                    format!("role → {}", splices.join(", "))
                });
            }
            if self
                .draft
                .as_ref()
                .is_some_and(|d| !d.original.contains(entry))
            {
                notes.push("new".to_string());
            }
            if serving_at == Some(i) {
                notes.push("● serving".to_string());
            }
            if guardian && entry == &self.guardian.running {
                notes.push("● running".to_string());
            }
            if !notes.is_empty() {
                text.push_str(&format!("    {}", notes.join(" · ")));
            }
            let text = clip(&text, width);
            out.push(if chosen {
                Line::styled(text, bold.add_modifier(Modifier::REVERSED))
            } else {
                Line::raw(text)
            });
        }
        if !row.defined_in.read_only() {
            let chosen = editing
                && self
                    .draft
                    .as_ref()
                    .is_some_and(|d| d.selected.get() == entries.len());
            let text = format!(
                "{}  {}{}",
                if chosen { ">" } else { " " },
                if guardian {
                    "+ choose a model"
                } else {
                    "+ add entry"
                },
                if entries.is_empty() && row.defined_in == DefinedIn::NotDefined {
                    if guardian {
                        "   unset: the validated default, else the main model"
                    } else {
                        "   defines the role"
                    }
                } else {
                    ""
                }
            );
            out.push(if chosen {
                Line::styled(clip(&text, width), bold.add_modifier(Modifier::REVERSED))
            } else {
                Line::raw(clip(&text, width))
            });
        }
        if guardian {
            out.extend(wrapped(
                "Running      ",
                &format!(
                    "{} · {}",
                    self.guardian.running,
                    self.guardian.origin.label()
                ),
                width,
            ));
            if let Some(reason) = &self.guardian.unavailable {
                out.push(Line::styled(
                    clip(&format!("⚠ unavailable: {reason}"), width),
                    warn,
                ));
            }
        } else {
            let resolved = self.resolve(entries);
            if !resolved.is_empty() {
                out.extend(wrapped("Resolves to  ", &resolved.join(", "), width));
            }
            if !row.used_by.is_empty() {
                out.extend(wrapped("Used by      ", &row.used_by.join(", "), width));
            }
            if row.session_on {
                out.push(Line::styled(
                    clip(
                        "Session      on this role: a save keeps the serving entry while it stays",
                        width,
                    ),
                    dim,
                ));
            }
        }
        if row.defined_in.read_only() {
            out.push(Line::styled(
                clip(&format!("⚠ {}", read_only_text(row)), width),
                warn,
            ));
        }
        if let Some(status) = self.draft.as_ref().and_then(|d| d.status.as_ref()) {
            out.push(Line::styled(clip(&format!("✗ {status}"), width), warn));
        }
        let take = max_rows.max(1);
        // Keep the selected entry in view when the pane is short.
        let selected_line = self
            .draft
            .as_ref()
            .filter(|_| editing)
            .map_or(0, |d| 3 + d.selected.get());
        let start = crate::picker::window_start(
            selected_line.min(out.len().saturating_sub(1)),
            out.len(),
            take,
        );
        out.into_iter().skip(start).take(take).collect()
    }

    /// The entry of `entries` the session's main chain is serving, when it is on this role.
    fn serving_index(&self, row: &RoleRow, entries: &[String]) -> Option<usize> {
        let serving = self.serving.as_ref().filter(|_| row.session_on)?;
        entries.iter().position(|entry| {
            entry == serving
                || (!entry.contains('/')
                    && self.resolve(std::slice::from_ref(entry)).contains(serving))
        })
    }

    /// The text field while a name is being typed: its prompt and the text.
    pub fn field(&self) -> Option<(&'static str, String)> {
        match &self.screen {
            Screen::Name { field, .. } => Some(("name: ", field.input.clone())),
            _ => None,
        }
    }

    pub fn footer(&self) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        let read_only = self.read_only();
        let text = match &self.screen {
            Screen::Browse if self.focus == Focus::Entries => {
                if read_only {
                    "↑↓ PgUp/PgDn entry · Esc back"
                } else if self.row().is_some_and(|r| r.kind == RowKind::Guardian) {
                    "↑↓ PgUp/PgDn entry · Shift-↑↓ move · a add entry · Del/x remove · u unset · Enter save · Esc back (asks to discard)"
                } else {
                    "↑↓ PgUp/PgDn entry · Shift-↑↓ move · a add entry · Del/x remove · Enter save · Esc back (asks to discard)"
                }
            }
            Screen::Browse if self.wide.get() => {
                "↑↓ PgUp/PgDn role · Tab entries · a add role · r rename · d delete · Esc close"
            }
            Screen::Browse => {
                "↑↓ PgUp/PgDn role · Enter open · a add role · r rename · d delete · Esc close"
            }
            Screen::Name { .. } => "type a name · Enter next · Esc cancel",
            Screen::Confirm(_) => "y confirm · n/Esc cancel",
            Screen::Message { .. } | Screen::Referenced { .. } => "press any key",
        };
        vec![Line::styled(text, dim)]
    }
}

fn move_entry(draft: &mut Draft, up: bool, read_only: bool) {
    if read_only {
        draft.status = Some("read-only".to_string());
        return;
    }
    if draft.kind == RowKind::Guardian {
        draft.status = Some("the guardian takes one model".to_string());
        return;
    }
    let at = draft.selected.get();
    if at >= draft.entries.len() {
        return;
    }
    let to = if up { at.checked_sub(1) } else { Some(at + 1) };
    if let Some(to) = to.filter(|to| *to < draft.entries.len()) {
        draft.entries.swap(at, to);
        draft.selected.set(to);
    }
}

/// `label` and `text` as lines no wider than `width`, continuation lines indented under the text.
fn wrapped(label: &str, text: &str, width: usize) -> Vec<Line<'static>> {
    let indent = label.chars().count();
    let room = width.saturating_sub(indent).max(8);
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split(' ') {
        if !current.is_empty() && current.chars().count() + 1 + word.chars().count() > room {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    lines.push(current);
    lines
        .into_iter()
        .enumerate()
        .map(|(i, text)| {
            let lead = if i == 0 {
                label.to_string()
            } else {
                " ".repeat(indent)
            };
            Line::raw(clip(&format!("{lead}{text}"), width))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_sdk::core::config::Slot;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn typed(screen: &mut RolesScreen, text: &str) {
        for c in text.chars() {
            screen.handle_key(key(KeyCode::Char(c)));
        }
    }

    fn row(name: &str, entries: &[&str], defined_in: DefinedIn) -> RoleRow {
        let builtin = fontaine_sdk::core::model_roles::BUILTIN_ROLES
            .iter()
            .find(|(builtin, _, _)| *builtin == name);
        RoleRow {
            name: name.to_string(),
            kind: RowKind::Role,
            builtin: builtin.is_some(),
            used_for: builtin.map(|b| b.1),
            when_undefined: builtin.map(|b| b.2),
            entries: entries.iter().map(|e| e.to_string()).collect(),
            resolved: entries
                .iter()
                .filter(|e| e.contains('/'))
                .map(|e| e.to_string())
                .collect(),
            defined_in,
            used_by: Vec::new(),
            fallback_files: Vec::new(),
            session_on: false,
        }
    }

    fn rows() -> Vec<RoleRow> {
        let mut main = row("main", &["a/opus", "b/kimi"], DefinedIn::ModelKey);
        main.session_on = true;
        let mut coding = row("coding", &["b/kimi", "a/sonnet"], DefinedIn::UserFile);
        coding.used_by = vec!["[agents.types.coder] model".to_string()];
        vec![
            main,
            row("critique", &[], DefinedIn::NotDefined),
            row("setup", &["a/haiku"], DefinedIn::UserFile),
            row("compaction", &[], DefinedIn::NotDefined),
            row("advisor", &["a/opus"], DefinedIn::UserFile),
            row("fallback", &[], DefinedIn::NotDefined),
            coding,
            row("ci", &["c/x"], DefinedIn::Settings),
        ]
    }

    fn screen() -> RolesScreen {
        RolesScreen::new(
            rows(),
            None,
            Some("a/opus".to_string()),
            guardian_state(GuardianOrigin::ValidatedDefault),
        )
    }

    fn guardian_state(origin: GuardianOrigin) -> GuardianState {
        GuardianState {
            running: "judge/mock".to_string(),
            origin,
            unavailable: None,
        }
    }

    fn guardian_row(entries: &[&str], defined_in: DefinedIn) -> RoleRow {
        RoleRow {
            name: fontaine_sdk::core::roles::GUARDIAN_ROW.to_string(),
            kind: RowKind::Guardian,
            builtin: false,
            used_for: None,
            when_undefined: Some(fontaine_sdk::core::roles::GUARDIAN_WHEN_UNDEFINED),
            entries: entries.iter().map(|e| e.to_string()).collect(),
            resolved: vec!["judge/mock".to_string()],
            defined_in,
            used_by: Vec::new(),
            fallback_files: Vec::new(),
            session_on: false,
        }
    }

    /// A screen whose first row is the guardian's, as the host builds it.
    fn screen_with_guardian(guardian: &RoleRow, state: GuardianState) -> RolesScreen {
        let mut all = vec![guardian.clone()];
        all.extend(rows());
        RolesScreen::new(all, None, Some("a/opus".to_string()), state)
    }

    fn select(screen: &mut RolesScreen, name: &str) {
        screen
            .selected
            .set(screen.rows.iter().position(|r| r.name == name).unwrap());
    }

    fn text(screen: &RolesScreen, width: usize) -> Vec<String> {
        screen
            .body(width, 30, &Theme::default())
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    fn set(name: &str, entries: &[&str]) -> RolesKey {
        RolesKey::Save(RoleChange::Set {
            name: name.to_string(),
            entries: entries.iter().map(|e| e.to_string()).collect(),
        })
    }

    #[test]
    fn a_name_is_checked_as_it_is_typed_and_a_new_role_opens_its_entries() {
        let mut s = screen();
        typed(&mut s, "a");
        typed(&mut s, "coding");
        assert!(
            text(&s, 80)
                .iter()
                .any(|l| l.contains("`coding` is already defined"))
        );
        s.handle_key(key(KeyCode::Enter));
        assert!(matches!(&s.screen, Screen::Name { field, .. } if field.error.is_some()));
        for _ in 0..6 {
            s.handle_key(key(KeyCode::Backspace));
        }
        typed(&mut s, "bad name");
        assert!(text(&s, 80).iter().any(|l| l.contains("not a role name")));
        for _ in 0..8 {
            s.handle_key(key(KeyCode::Backspace));
        }
        typed(&mut s, "fast");
        assert_eq!(s.handle_key(key(KeyCode::Enter)), RolesKey::None);
        assert_eq!(s.focus, Focus::Entries);
        assert_eq!(s.row().unwrap().name, "fast");
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            RolesKey::PickEntry {
                role: "fast".into()
            }
        );
        s.finish(RolesOutcome::Picked("a/haiku".into()));
        assert_eq!(s.handle_key(key(KeyCode::Enter)), set("fast", &["a/haiku"]));
    }

    #[test]
    fn leaving_an_empty_new_role_drops_it_and_an_undefined_built_in_is_defined_in_place() {
        let mut s = screen();
        typed(&mut s, "a");
        typed(&mut s, "fast");
        s.handle_key(key(KeyCode::Enter));
        s.handle_key(key(KeyCode::Esc));
        assert!(s.rows.iter().all(|r| r.name != "fast"));
        assert_eq!(s.focus, Focus::List);

        typed(&mut s, "a");
        typed(&mut s, "critique");
        s.handle_key(key(KeyCode::Enter));
        assert_eq!(s.row().unwrap().name, "critique");
        assert_eq!(s.focus, Focus::Entries);
    }

    #[test]
    fn entries_are_reordered_removed_and_saved_as_one_draft() {
        let mut s = screen();
        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Tab));
        s.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
        assert_eq!(s.draft.as_ref().unwrap().entries, ["a/sonnet", "b/kimi"]);
        s.handle_key(key(KeyCode::Char('K')));
        assert_eq!(s.draft.as_ref().unwrap().entries, ["b/kimi", "a/sonnet"]);
        s.handle_key(key(KeyCode::Char('J')));
        s.finish(RolesOutcome::Picked("c/new".into()));
        assert_eq!(
            s.draft.as_ref().unwrap().entries,
            ["a/sonnet", "b/kimi", "c/new"]
        );
        s.draft.as_mut().unwrap().selected.set(0);
        s.handle_key(key(KeyCode::Delete));
        assert_eq!(s.draft.as_ref().unwrap().entries, ["b/kimi", "c/new"]);
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            set("coding", &["b/kimi", "c/new"])
        );
        // The host answers, and the screen returns to the list on the saved role.
        s.finish(RolesOutcome::Saved {
            name: "coding".into(),
        });
        assert!(s.draft.is_none() && s.focus == Focus::List && !s.busy);
    }

    #[test]
    fn a_duplicate_pick_is_refused_and_an_empty_or_unchanged_draft_does_not_save() {
        let mut s = screen();
        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Tab));
        s.finish(RolesOutcome::Picked("a/sonnet".into()));
        assert!(
            s.draft
                .as_ref()
                .unwrap()
                .status
                .as_ref()
                .unwrap()
                .contains("already")
        );
        assert_eq!(s.handle_key(key(KeyCode::Enter)), RolesKey::None);
        assert!(
            s.draft
                .as_ref()
                .unwrap()
                .status
                .as_ref()
                .unwrap()
                .contains("nothing changed")
        );
    }

    #[test]
    fn leaving_a_changed_draft_asks_and_a_clean_one_just_goes_back() {
        let mut s = screen();
        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Tab));
        s.handle_key(key(KeyCode::Esc));
        assert_eq!(s.focus, Focus::List);
        s.handle_key(key(KeyCode::Tab));
        s.handle_key(key(KeyCode::Delete));
        s.handle_key(key(KeyCode::Esc));
        assert!(matches!(s.screen, Screen::Confirm(Confirm::Discard)));
        assert!(text(&s, 80)[0].contains("Discard changes to `coding`?"));
        s.handle_key(key(KeyCode::Char('n')));
        assert_eq!(s.focus, Focus::Entries);
        s.handle_key(key(KeyCode::Esc));
        s.handle_key(key(KeyCode::Char('y')));
        assert_eq!(s.focus, Focus::List);
        assert_eq!(s.rows[s.selected.get()].entries, ["b/kimi", "a/sonnet"]);
    }

    #[test]
    fn a_rename_is_typed_confirmed_and_sent_and_built_in_roles_are_not_renamable() {
        let mut s = screen();
        select(&mut s, "advisor");
        s.handle_key(key(KeyCode::Char('r')));
        assert!(s.notice.as_ref().unwrap().contains("built-in"));
        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Char('r')));
        typed(&mut s, "main");
        assert!(
            text(&s, 80)
                .iter()
                .any(|l| l.contains("cannot be renamed to `main`"))
        );
        for _ in 0..4 {
            s.handle_key(key(KeyCode::Backspace));
        }
        typed(&mut s, "advisor");
        s.handle_key(key(KeyCode::Enter));
        assert!(matches!(&s.screen, Screen::Name { field, .. } if field.error.is_some()));
        for _ in 0..7 {
            s.handle_key(key(KeyCode::Backspace));
        }
        typed(&mut s, "critique");
        s.handle_key(key(KeyCode::Enter));
        let shown = text(&s, 80);
        assert!(
            shown[0].contains("Rename `coding` to `critique`?"),
            "{shown:?}"
        );
        assert!(
            shown
                .iter()
                .any(|l| l.contains("rewrites [agents.types.coder] model"))
        );
        assert!(
            shown.iter().any(|l| l.contains("built-in role")),
            "{shown:?}"
        );
        assert_eq!(
            s.handle_key(key(KeyCode::Char('y'))),
            RolesKey::Save(RoleChange::Rename {
                from: "coding".into(),
                to: "critique".into()
            })
        );
    }

    #[test]
    fn a_delete_is_confirmed_and_main_and_the_session_role_are_refused() {
        let mut s = screen();
        select(&mut s, "main");
        s.handle_key(key(KeyCode::Char('d')));
        assert!(s.notice.as_ref().unwrap().contains("cannot be deleted"));
        select(&mut s, "critique");
        s.handle_key(key(KeyCode::Char('d')));
        assert!(s.notice.as_ref().unwrap().contains("not defined"));
        select(&mut s, "advisor");
        s.handle_key(key(KeyCode::Char('d')));
        let shown = text(&s, 80);
        assert!(shown[0].contains("Delete role `advisor`?"));
        assert!(
            shown[1].contains("advisor tool does not exist"),
            "{shown:?}"
        );
        assert_eq!(
            s.handle_key(key(KeyCode::Char('y'))),
            RolesKey::Save(RoleChange::Remove {
                name: "advisor".into()
            })
        );
        let mut on = screen();
        on.rows[6].session_on = true;
        select(&mut on, "coding");
        on.handle_key(key(KeyCode::Char('d')));
        assert!(
            on.notice
                .as_ref()
                .unwrap()
                .contains("switch with /model first")
        );
    }

    #[test]
    fn a_referenced_role_draws_the_list_and_a_failed_save_stays_on_the_draft() {
        let mut s = screen();
        select(&mut s, "advisor");
        s.handle_key(key(KeyCode::Char('d')));
        s.handle_key(key(KeyCode::Char('y')));
        s.finish(RolesOutcome::Referenced {
            keys: vec!["[models.roles] coding".into(), "agent file fixer.md".into()],
        });
        let shown = text(&s, 80);
        assert!(
            shown[0].contains("`advisor` is still named by"),
            "{shown:?}"
        );
        assert!(shown.iter().any(|l| l.contains("[models.roles] coding")));
        s.handle_key(key(KeyCode::Enter));
        assert!(matches!(s.screen, Screen::Browse));

        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Tab));
        s.handle_key(key(KeyCode::Delete));
        s.handle_key(key(KeyCode::Enter));
        s.finish(RolesOutcome::Failed("reaches itself".into()));
        assert!(!s.busy);
        assert!(text(&s, 80).iter().any(|l| l.contains("✗ reaches itself")));
        assert!(s.draft.is_some());
    }

    #[test]
    fn a_role_another_layer_defines_is_read_only_and_never_saves() {
        let mut s = screen();
        select(&mut s, "ci");
        s.handle_key(key(KeyCode::Tab));
        for code in [KeyCode::Char('a'), KeyCode::Enter, KeyCode::Delete] {
            assert_eq!(s.handle_key(key(code)), RolesKey::None);
        }
        assert!(
            text(&s, 80)
                .iter()
                .any(|l| l.contains("defined in --settings; edit it there"))
        );
        s.handle_key(key(KeyCode::Esc));
        s.handle_key(key(KeyCode::Char('d')));
        assert!(matches!(s.screen, Screen::Browse));
        assert!(s.notice.as_ref().unwrap().contains("--settings"));
        let mut layer = row("ci", &["c/x"], DefinedIn::Layer(Slot::ProjectLocal));
        layer.name = "other".into();
        assert!(layer.defined_in.read_only());
    }

    #[test]
    fn the_wide_layout_shares_the_width_and_the_narrow_one_shows_the_list_alone() {
        let mut s = screen();
        select(&mut s, "coding");
        let wide = text(&s, 120);
        assert!(wide.iter().any(|l| l.contains('│')), "{wide:?}");
        assert!(wide[0].contains("built-in"), "{wide:?}");
        assert!(
            wide.iter()
                .any(|l| l.contains("coding") && l.contains("2 entries"))
        );
        assert!(wide.iter().any(|l| l.contains("Entries")), "{wide:?}");
        assert!(
            wide.iter()
                .any(|l| l.contains("Used by      [agents.types.coder] model"))
        );
        assert!(wide.iter().any(|l| l.contains("+ add role")));

        let narrow = text(&s, 80);
        assert!(!narrow.iter().any(|l| l.contains('│')), "{narrow:?}");
        assert!(
            narrow
                .iter()
                .any(|l| l.contains("> coding") && l.contains("b/kimi")),
            "{narrow:?}"
        );
        assert!(!narrow.iter().any(|l| l.contains("Entries")));
        s.handle_key(key(KeyCode::Enter));
        let detail = text(&s, 80);
        assert!(detail.iter().any(|l| l.contains("Entries")), "{detail:?}");
        assert!(!detail.iter().any(|l| l.contains("+ add role")));

        let linear = s.body_as(120, 30, &Theme::default(), true);
        assert!(
            !linear
                .iter()
                .any(|l| l.spans.iter().any(|s| s.content.contains('│')))
        );
    }

    #[test]
    fn an_undefined_built_in_says_what_happens_without_it() {
        let mut s = screen();
        select(&mut s, "critique");
        let shown = text(&s, 120);
        assert!(
            shown
                .iter()
                .any(|l| l.contains("Not defined: the guardian's model.")),
            "{shown:?}"
        );
        assert!(
            shown
                .iter()
                .any(|l| l.contains("+ add entry   defines the role"))
        );
        assert!(
            shown
                .iter()
                .any(|l| l.contains("critique") && l.contains("not defined"))
        );
    }

    #[test]
    fn refreshed_rows_move_the_serving_marker() {
        let mut s = screen();
        select(&mut s, "main");
        let rows = s.rows.clone();
        s.finish(RolesOutcome::Rows {
            rows,
            serving: Some("b/kimi".to_string()),
            guardian: guardian_state(GuardianOrigin::ValidatedDefault),
        });
        let shown = text(&s, 120);
        assert!(
            shown
                .iter()
                .any(|l| l.contains("b/kimi") && l.contains("● serving")),
            "{shown:?}"
        );
        assert!(
            !shown
                .iter()
                .any(|l| l.contains("a/opus") && l.contains("● serving")),
            "{shown:?}"
        );
    }

    #[test]
    fn the_serving_entry_a_role_entry_and_a_new_entry_are_marked() {
        let mut s = screen();
        s.rows[6].entries = vec!["main".into(), "c/new".into()];
        select(&mut s, "main");
        let shown = text(&s, 120);
        assert!(
            shown
                .iter()
                .any(|l| l.contains("a/opus") && l.contains("● serving")),
            "{shown:?}"
        );
        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Tab));
        s.finish(RolesOutcome::Picked("c/other".into()));
        let shown = text(&s, 120);
        assert!(
            shown
                .iter()
                .any(|l| l.contains("c/other") && l.contains("new"))
        );
        assert!(
            shown.iter().any(|l| l.contains("role → a/opus, b/kimi")),
            "{shown:?}"
        );
        assert!(
            shown
                .iter()
                .any(|l| l.contains("coding") && l.contains('*')),
            "{shown:?}"
        );
        assert!(
            shown
                .iter()
                .any(|l| l.contains("modified · defined in user file"))
        );
    }

    #[test]
    fn unknown_targets_say_so_and_a_known_one_opens_its_entries() {
        let s = RolesScreen::new(
            rows(),
            Some("ghost"),
            None,
            guardian_state(GuardianOrigin::ValidatedDefault),
        );
        assert!(
            text(&s, 80)
                .iter()
                .any(|l| l.contains("unknown role `ghost`"))
        );
        let s = RolesScreen::new(
            rows(),
            Some("coding"),
            None,
            guardian_state(GuardianOrigin::ValidatedDefault),
        );
        assert_eq!(s.focus, Focus::Entries);
        assert_eq!(s.row().unwrap().name, "coding");
    }

    #[test]
    fn a_paste_lands_in_the_name_field_and_busy_keys_only_close() {
        let mut s = screen();
        s.handle_key(key(KeyCode::Char('a')));
        s.handle_paste("fa\nst ");
        assert_eq!(s.field(), Some(("name: ", "fast".to_string())));
        s.handle_key(key(KeyCode::Esc));
        assert_eq!(s.field(), None);
        s.busy = true;
        assert_eq!(s.handle_key(key(KeyCode::Char('d'))), RolesKey::None);
        assert_eq!(s.handle_key(key(KeyCode::Esc)), RolesKey::Close);
    }

    #[test]
    fn enter_saves_an_entry_row_and_opens_the_picker_on_the_add_row_while_s_no_longer_saves() {
        let mut s = screen();
        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Tab));
        s.handle_key(key(KeyCode::Delete));
        assert_eq!(s.handle_key(key(KeyCode::Char('s'))), RolesKey::None);
        assert_eq!(s.draft.as_ref().unwrap().entries, ["a/sonnet"]);
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            set("coding", &["a/sonnet"])
        );

        let mut s = screen();
        select(&mut s, "critique");
        s.handle_key(key(KeyCode::Tab));
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            RolesKey::PickEntry {
                role: "critique".into()
            }
        );
    }

    #[test]
    fn del_and_x_remove_an_entry_and_a_modified_letter_does_nothing() {
        let mut s = screen();
        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Tab));
        s.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert_eq!(s.draft.as_ref().unwrap().entries, ["b/kimi", "a/sonnet"]);
        s.handle_key(key(KeyCode::Char('x')));
        assert_eq!(s.draft.as_ref().unwrap().entries, ["a/sonnet"]);
        s.handle_key(key(KeyCode::Delete));
        assert!(s.draft.as_ref().unwrap().entries.is_empty());

        let mut s = screen();
        select(&mut s, "advisor");
        s.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert!(matches!(s.screen, Screen::Browse));
        s.handle_key(key(KeyCode::Char('d')));
        assert!(matches!(s.screen, Screen::Confirm(Confirm::Delete { .. })));
    }

    #[test]
    fn paging_keys_move_the_role_list_and_the_entries() {
        let mut s = screen();
        s.body(80, 4, &Theme::default());
        assert_eq!(s.page.get(), 4);
        s.handle_key(key(KeyCode::PageDown));
        assert_eq!(s.selected.get(), 4);
        s.handle_key(key(KeyCode::End));
        assert_eq!(s.selected.get(), s.rows.len());
        s.handle_key(key(KeyCode::Home));
        assert_eq!(s.selected.get(), 0);
        s.handle_key(key(KeyCode::PageDown));
        s.handle_key(key(KeyCode::PageUp));
        assert_eq!(s.selected.get(), 0);

        let mut s = screen();
        select(&mut s, "coding");
        s.handle_key(key(KeyCode::Tab));
        s.body(80, 4, &Theme::default());
        assert_eq!(s.page.get(), 4);
        s.draft.as_mut().unwrap().entries = (0..20).map(|i| format!("m{i:02}/x")).collect();
        s.draft.as_mut().unwrap().selected.set(0);
        s.handle_key(key(KeyCode::PageDown));
        assert_eq!(s.draft.as_ref().unwrap().selected.get(), 4);
        s.handle_key(key(KeyCode::End));
        assert_eq!(s.draft.as_ref().unwrap().selected.get(), 20);
        s.handle_key(key(KeyCode::Home));
        assert_eq!(s.draft.as_ref().unwrap().selected.get(), 0);
        s.handle_key(key(KeyCode::PageDown));
        s.handle_key(key(KeyCode::PageUp));
        assert_eq!(s.draft.as_ref().unwrap().selected.get(), 0);
    }

    #[test]
    fn the_name_field_takes_delete_and_the_caret_keys() {
        let mut s = screen();
        s.handle_key(key(KeyCode::Char('a')));
        typed(&mut s, "abcd");
        s.handle_key(key(KeyCode::Left));
        s.handle_key(key(KeyCode::Left));
        assert!(
            text(&s, 80).iter().any(|l| l.contains("name: ab▏cd")),
            "{:?}",
            text(&s, 80)
        );
        s.handle_key(key(KeyCode::Delete));
        assert_eq!(s.field(), Some(("name: ", "abd".to_string())));
        assert!(text(&s, 80).iter().any(|l| l.contains("name: ab▏d")));
        s.handle_key(key(KeyCode::Home));
        s.handle_key(key(KeyCode::Delete));
        assert_eq!(s.field(), Some(("name: ", "bd".to_string())));
        typed(&mut s, "x");
        assert_eq!(s.field(), Some(("name: ", "xbd".to_string())));
        assert!(text(&s, 80).iter().any(|l| l.contains("name: x▏bd")));
        s.handle_key(key(KeyCode::End));
        s.handle_key(key(KeyCode::Backspace));
        assert_eq!(s.field(), Some(("name: ", "xb".to_string())));
    }

    fn pinned() -> RoleRow {
        guardian_row(&["cloud/judge-b"], DefinedIn::GuardianKey)
    }

    #[test]
    fn the_guardian_row_leads_the_list_under_the_session_heading() {
        let mut s = screen_with_guardian(&pinned(), guardian_state(GuardianOrigin::Pinned));
        let wide = text(&s, 120);
        assert!(wide[0].starts_with("session"), "{wide:?}");
        assert!(
            wide[1].contains("> guardian model") && wide[1].contains("pinned"),
            "{wide:?}"
        );
        assert!(wide[2].starts_with("built-in"), "{wide:?}");
        assert!(wide[2].contains("Model"), "{wide:?}");
        assert!(!wide.iter().any(|l| l.contains("Entries")), "{wide:?}");
        assert!(wide.iter().any(|l| l.starts_with("yours")), "{wide:?}");

        let narrow = text(&s, 80);
        assert!(narrow[0].starts_with("session"), "{narrow:?}");
        assert!(
            narrow[1].contains("> guardian model")
                && narrow[1].contains("pinned")
                && narrow[1].contains("judge/mock"),
            "{narrow:?}"
        );
        s.handle_key(key(KeyCode::Down));
        let shown = text(&s, 80);
        assert!(shown.iter().any(|l| l.contains("> main")), "{shown:?}");
    }

    #[test]
    fn the_yours_heading_stays_above_add_role_when_the_user_has_no_roles() {
        let mut all = vec![guardian_row(&[], DefinedIn::NotDefined)];
        all.extend(rows().into_iter().filter(|r| r.builtin));
        let s = RolesScreen::new(
            all,
            None,
            None,
            guardian_state(GuardianOrigin::ValidatedDefault),
        );
        let shown = text(&s, 80);
        let at = shown
            .iter()
            .position(|l| l.trim() == "yours")
            .unwrap_or_else(|| panic!("{shown:?}"));
        assert!(shown[at + 1].contains("+ add role"), "{shown:?}");
    }

    #[test]
    fn an_unset_guardian_row_says_unset_and_still_shows_where_it_runs() {
        let s = screen_with_guardian(
            &guardian_row(&[], DefinedIn::NotDefined),
            guardian_state(GuardianOrigin::MainFallback),
        );
        let shown = text(&s, 80);
        assert!(
            shown[1].contains("unset") && shown[1].contains("judge/mock"),
            "{shown:?}"
        );
        let wide = text(&s, 120);
        assert!(
            wide.iter().any(|l| l.contains(
                "Not defined: the highest-ranked validated guardian model your accounts offer, else"
            )),
            "{wide:?}"
        );
        assert!(
            wide.iter()
                .any(|l| l.contains("+ choose a model")
                    && l.contains("unset: the validated default")),
            "{wide:?}"
        );
        assert!(
            wide.iter()
                .any(|l| l.contains("Running      judge/mock · follows the main model")),
            "{wide:?}"
        );
    }

    #[test]
    fn the_guardians_detail_names_where_it_runs_and_why() {
        for (origin, label) in [
            (GuardianOrigin::Pinned, "pinned by `[guardian] model`"),
            (GuardianOrigin::ValidatedDefault, "$guardian_default"),
            (GuardianOrigin::MainFallback, "follows the main model"),
        ] {
            let s = screen_with_guardian(&pinned(), guardian_state(origin));
            let shown = text(&s, 120);
            assert!(
                shown
                    .iter()
                    .any(|l| l.contains("Running      judge/mock · ") && l.contains(label)),
                "{shown:?}"
            );
            assert!(shown.iter().any(|l| l.contains("Model")), "{shown:?}");
            assert!(
                shown.iter().any(|l| l.contains("1  cloud/judge-b")),
                "{shown:?}"
            );
            assert!(
                !shown.iter().any(|l| l.contains("Resolves to")),
                "{shown:?}"
            );
            assert!(!shown.iter().any(|l| l.contains("Used by")), "{shown:?}");
        }
        // The entry the guardian runs on is marked.
        let s = screen_with_guardian(
            &guardian_row(&["judge/mock"], DefinedIn::GuardianKey),
            guardian_state(GuardianOrigin::Pinned),
        );
        let shown = text(&s, 120);
        assert!(
            shown
                .iter()
                .any(|l| l.contains("1  judge/mock") && l.contains("● running")),
            "{shown:?}"
        );
        let mut state = guardian_state(GuardianOrigin::Pinned);
        state.unavailable = Some("the guardian's account `work` is not signed in".into());
        let s = screen_with_guardian(&pinned(), state);
        let shown = text(&s, 120);
        assert!(
            shown.iter().any(
                |l| l.contains("⚠ unavailable: the guardian's account `work` is not signed in")
            ),
            "{shown:?}"
        );
    }

    #[test]
    fn the_guardian_row_is_not_renamed_or_deleted() {
        let mut s = screen_with_guardian(&pinned(), guardian_state(GuardianOrigin::Pinned));
        s.handle_key(key(KeyCode::Char('r')));
        assert!(
            s.notice
                .as_ref()
                .is_some_and(|n| n == "`guardian model` is not a role: it cannot be renamed"),
            "{:?}",
            s.notice
        );
        s.handle_key(key(KeyCode::Char('d')));
        assert!(
            s.notice.as_ref().is_some_and(|n| n
                == "`guardian model` is not a role: it cannot be deleted; clear its model on the row to go back to the default"),
            "{:?}",
            s.notice
        );
        assert!(matches!(s.screen, Screen::Browse));
    }

    #[test]
    fn the_guardian_draft_picks_one_model_saves_it_and_refuses_to_reorder() {
        let mut s = screen_with_guardian(&pinned(), guardian_state(GuardianOrigin::Pinned));
        s.handle_key(key(KeyCode::Tab));
        assert_eq!(s.focus, Focus::Entries);
        assert_eq!(s.draft.as_ref().unwrap().entries, ["cloud/judge-b"]);
        s.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
        assert_eq!(
            s.draft.as_ref().unwrap().status.as_deref(),
            Some("the guardian takes one model")
        );
        s.handle_key(key(KeyCode::Char('K')));
        assert_eq!(
            s.draft.as_ref().unwrap().status.as_deref(),
            Some("the guardian takes one model")
        );
        // An unchanged draft does not save.
        assert_eq!(s.handle_key(key(KeyCode::Enter)), RolesKey::None);
        assert_eq!(
            s.draft.as_ref().unwrap().status.as_deref(),
            Some("nothing changed")
        );
        assert_eq!(
            s.handle_key(key(KeyCode::Char('a'))),
            RolesKey::PickGuardian
        );
        assert_eq!(
            s.handle_key(key(KeyCode::Char('u'))),
            RolesKey::SaveGuardian(None)
        );
    }

    #[test]
    fn a_guardian_pick_replaces_the_one_entry_and_a_repeat_is_refused() {
        let mut s = screen_with_guardian(&pinned(), guardian_state(GuardianOrigin::Pinned));
        s.handle_key(key(KeyCode::Tab));
        s.finish(RolesOutcome::Picked("cloud/judge-b".into()));
        assert_eq!(
            s.draft.as_ref().unwrap().status.as_deref(),
            Some("`cloud/judge-b` is already the guardian's model")
        );
        s.finish(RolesOutcome::Picked("cloud/judge-a".into()));
        assert_eq!(s.draft.as_ref().unwrap().entries, ["cloud/judge-a"]);
        assert_eq!(s.draft.as_ref().unwrap().selected.get(), 0);
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            RolesKey::SaveGuardian(Some("cloud/judge-a".into()))
        );
    }

    #[test]
    fn removing_the_guardians_entry_leaves_the_pseudo_row_and_u_unsets_it() {
        let mut s = screen_with_guardian(&pinned(), guardian_state(GuardianOrigin::Pinned));
        s.handle_key(key(KeyCode::Tab));
        s.handle_key(key(KeyCode::Delete));
        assert!(s.draft.as_ref().unwrap().entries.is_empty());
        assert_eq!(s.handle_key(key(KeyCode::Enter)), RolesKey::PickGuardian);
        let mut s = screen_with_guardian(&pinned(), guardian_state(GuardianOrigin::Pinned));
        s.handle_key(key(KeyCode::Tab));
        assert_eq!(
            s.handle_key(key(KeyCode::Char('u'))),
            RolesKey::SaveGuardian(None)
        );

        let mut s = screen_with_guardian(
            &guardian_row(&[], DefinedIn::NotDefined),
            guardian_state(GuardianOrigin::MainFallback),
        );
        s.handle_key(key(KeyCode::Tab));
        assert_eq!(s.handle_key(key(KeyCode::Char('u'))), RolesKey::None);
        assert_eq!(
            s.draft.as_ref().unwrap().status.as_deref(),
            Some("nothing changed")
        );
    }

    #[test]
    fn a_read_only_guardian_row_refuses_a_save_and_u() {
        let mut s = screen_with_guardian(
            &guardian_row(&["cloud/judge-b"], DefinedIn::Settings),
            guardian_state(GuardianOrigin::Pinned),
        );
        s.handle_key(key(KeyCode::Tab));
        for code in [
            KeyCode::Char('a'),
            KeyCode::Enter,
            KeyCode::Char('u'),
            KeyCode::Delete,
        ] {
            assert_eq!(s.handle_key(key(code)), RolesKey::None, "{code:?}");
        }
        assert!(
            text(&s, 120)
                .iter()
                .any(|l| l.contains("defined in --settings; edit it there")),
            "{:?}",
            text(&s, 120)
        );
    }

    #[test]
    fn a_new_role_sorted_before_the_guardian_still_lands_after_it() {
        let mut s = screen_with_guardian(&pinned(), guardian_state(GuardianOrigin::Pinned));
        typed(&mut s, "a");
        typed(&mut s, "aaa");
        s.handle_key(key(KeyCode::Enter));
        assert_eq!(s.rows[0].name, "guardian model");
        assert_eq!(s.row().unwrap().name, "aaa");
        assert_eq!(s.focus, Focus::Entries);
    }

    #[test]
    fn the_guardian_opens_by_name_and_its_entries_footer_names_u() {
        let mut all = vec![pinned()];
        all.extend(rows());
        let s = RolesScreen::new(
            all,
            Some("guardian model"),
            None,
            guardian_state(GuardianOrigin::Pinned),
        );
        assert_eq!(s.focus, Focus::Entries);
        assert_eq!(s.row().unwrap().name, "guardian model");
        let footer: String = s.footer()[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            footer.contains("Del/x remove · u unset · Enter save"),
            "{footer}"
        );
    }
}
