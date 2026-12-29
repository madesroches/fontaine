//! The plugins screen: the installed plugins and registered marketplaces in one grouped list,
//! the selected entry in full on the right, and the actions on it. It is a pure state machine:
//! keys and results go in, requests for the host to carry out come out, and nothing here
//! touches a file, the network or the session. The `/plugins` overlay hosts it.

use std::cell::Cell;

use fontaine_sdk::core::plugin_rows::{
    AutoUpdate, MarketplaceRow, PluginData, PluginRow, PluginSkillRow,
};
use fontaine_sdk::core::plugins::short_pin;
use fontaine_sdk::core::skill_trust::TrustState;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::input::typed_char;
use crate::picker::{self, ListCursor};
use crate::text::clip;
use crate::theme::Theme;

/// The width from which the list and the detail share the screen.
const WIDE_MIN: usize = 100;
/// The columns of the list pane in the wide layout, divider included.
const LIST_COLUMNS: usize = 36;

/// Which entry a `SetAutoUpdate` request names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoTarget {
    Plugin(String),
    Marketplace(String),
}

/// What the screen asks its host to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginsKey {
    None,
    Close,
    ToggleEnabled {
        plugin: String,
        enabled: bool,
    },
    /// `None` updates every plugin.
    Update {
        only: Option<String>,
    },
    Uninstall(String),
    /// `<name>@<marketplace>`.
    Install(String),
    MarketplaceUpdate(Option<String>),
    MarketplaceRemove(String),
    MarketplaceAdd {
        source: String,
        name: Option<String>,
    },
    SetAutoUpdate {
        target: AutoTarget,
        on: bool,
    },
    Reload,
    /// `<plugin>:<skill>` or `<plugin>:*`, as `/skills trust` takes it.
    Trust(String),
    /// The skill name to revoke.
    Untrust(String),
}

/// What the host tells the screen back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The rows, freshly read; keeps the selection by name and the focus.
    Rows(PluginData),
    /// The line under the list; failures in the warn colour.
    Notice { text: String, failed: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NoticeLine {
    text: String,
    failed: bool,
}

impl NoticeLine {
    fn ok(text: impl Into<String>) -> NoticeLine {
        NoticeLine {
            text: text.into(),
            failed: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    List,
    Detail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Plugin(String),
    AddMarketplace,
    Marketplace(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Confirm {
    Uninstall { name: String },
    RemoveMarketplace { name: String },
    Untrust { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NamePurpose {
    Source,
    Name { source: String },
}

enum Screen {
    Browse,
    Name {
        purpose: NamePurpose,
        input: String,
        error: Option<String>,
    },
    Confirm(Confirm),
}

pub struct PluginsScreen {
    data: PluginData,
    /// Index over the selectable entries: every plugin, then `+ add marketplace`, then every
    /// marketplace.
    selected: ListCursor,
    focus: Focus,
    /// Index into the selected plugin's skills or the selected marketplace's offered plugins.
    detail_selected: ListCursor,
    screen: Screen,
    notice: Option<NoticeLine>,
    /// Whether the last draw had room for the list and the detail side by side.
    wide: Cell<bool>,
    /// The rows PgUp/PgDn move by: the item room of the last draw.
    page: Cell<usize>,
    /// A request is out and the host has not answered.
    busy: bool,
}

fn plugins_count(n: usize) -> String {
    match n {
        1 => "1 plugin".to_string(),
        n => format!("{n} plugins"),
    }
}

fn count_word(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

impl PluginsScreen {
    pub fn new(data: PluginData) -> PluginsScreen {
        PluginsScreen {
            data,
            selected: ListCursor::default(),
            focus: Focus::List,
            detail_selected: ListCursor::default(),
            screen: Screen::Browse,
            notice: None,
            wide: Cell::new(true),
            page: Cell::new(picker::MAX_ROWS),
            busy: false,
        }
    }

    fn entry_count(&self) -> usize {
        self.data.plugins.len() + 1 + self.data.marketplaces.len()
    }

    fn selected_entry(&self) -> Option<Entry> {
        let at = self.selected.get();
        if at < self.data.plugins.len() {
            return Some(Entry::Plugin(self.data.plugins[at].name.clone()));
        }
        if at == self.data.plugins.len() {
            return Some(Entry::AddMarketplace);
        }
        let market = at - self.data.plugins.len() - 1;
        self.data
            .marketplaces
            .get(market)
            .map(|m| Entry::Marketplace(m.name.clone()))
    }

    fn selected_plugin(&self) -> Option<&PluginRow> {
        match self.selected_entry() {
            Some(Entry::Plugin(name)) => self.data.plugins.iter().find(|p| p.name == name),
            _ => None,
        }
    }

    fn selected_marketplace(&self) -> Option<&MarketplaceRow> {
        match self.selected_entry() {
            Some(Entry::Marketplace(name)) => {
                self.data.marketplaces.iter().find(|m| m.name == name)
            }
            _ => None,
        }
    }

    fn detail_len(&self) -> usize {
        match self.selected_entry() {
            Some(Entry::Plugin(_)) => self.selected_plugin().map_or(0, |p| p.skills.len()),
            Some(Entry::Marketplace(_)) => self
                .selected_marketplace()
                .and_then(|m| m.offered.as_ref())
                .map_or(0, Vec::len),
            _ => 0,
        }
    }

    fn clamp_detail(&mut self) {
        let len = self.detail_len();
        if len == 0 {
            self.detail_selected.set(0);
        } else {
            self.detail_selected
                .set(self.detail_selected.get().min(len - 1));
        }
    }

    fn request(&mut self, key: PluginsKey) -> PluginsKey {
        self.busy = true;
        key
    }

    fn start_add(&mut self) {
        self.screen = Screen::Name {
            purpose: NamePurpose::Source,
            input: String::new(),
            error: None,
        };
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> PluginsKey {
        if key.kind == KeyEventKind::Release {
            return PluginsKey::None;
        }
        if self.busy {
            return if key.code == KeyCode::Esc {
                PluginsKey::Close
            } else {
                PluginsKey::None
            };
        }
        match &self.screen {
            Screen::Browse if self.focus == Focus::Detail => self.detail_key(key),
            Screen::Browse => self.list_key(key),
            Screen::Name { .. } => self.name_key(key),
            Screen::Confirm(_) => self.confirm_key(key),
        }
    }

    fn list_key(&mut self, key: KeyEvent) -> PluginsKey {
        let total = self.entry_count();
        if self.selected.jump_key(&key, total, self.page.get()) {
            self.clamp_detail();
            return PluginsKey::None;
        }
        match key.code {
            KeyCode::Esc => return PluginsKey::Close,
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected.step(total, true);
                self.clamp_detail();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected.step(total, false);
                self.clamp_detail();
            }
            KeyCode::Tab | KeyCode::Right => match self.selected_entry() {
                Some(Entry::Plugin(_)) | Some(Entry::Marketplace(_)) => {
                    self.focus = Focus::Detail;
                    self.clamp_detail();
                }
                _ => {}
            },
            KeyCode::Enter => match self.selected_entry() {
                Some(Entry::AddMarketplace) => self.start_add(),
                Some(_) => {
                    self.focus = Focus::Detail;
                    self.clamp_detail();
                }
                None => {}
            },
            KeyCode::Char('e') => {
                if let Some(Entry::Plugin(name)) = self.selected_entry() {
                    let enabled = self.selected_plugin().is_some_and(|p| !p.enabled);
                    return self.request(PluginsKey::ToggleEnabled {
                        plugin: name,
                        enabled,
                    });
                }
            }
            KeyCode::Char('u') => match self.selected_entry() {
                Some(Entry::Plugin(name)) => {
                    return self.request(PluginsKey::Update { only: Some(name) });
                }
                Some(Entry::Marketplace(name)) => {
                    return self.request(PluginsKey::MarketplaceUpdate(Some(name)));
                }
                _ => {}
            },
            KeyCode::Char('U') => return self.request(PluginsKey::Update { only: None }),
            KeyCode::Char('x') => match self.selected_entry() {
                Some(Entry::Plugin(name)) => {
                    self.screen = Screen::Confirm(Confirm::Uninstall { name });
                }
                Some(Entry::Marketplace(name)) => {
                    self.screen = Screen::Confirm(Confirm::RemoveMarketplace { name });
                }
                _ => {}
            },
            KeyCode::Char('a') => return self.auto_update_key(),
            KeyCode::Char('r') => return self.request(PluginsKey::Reload),
            _ => {}
        }
        PluginsKey::None
    }

    fn auto_update_key(&mut self) -> PluginsKey {
        match self.selected_entry() {
            Some(Entry::Plugin(name)) => {
                let Some(row) = self.selected_plugin() else {
                    return PluginsKey::None;
                };
                match row.auto_update {
                    AutoUpdate::OffGlobal => {
                        self.notice = Some(NoticeLine::ok(format!(
                            "`[plugins] auto_update = false` in your user settings governs `{name}`"
                        )));
                        PluginsKey::None
                    }
                    AutoUpdate::On => self.request(PluginsKey::SetAutoUpdate {
                        target: AutoTarget::Plugin(name),
                        on: false,
                    }),
                    AutoUpdate::OffOptOut => self.request(PluginsKey::SetAutoUpdate {
                        target: AutoTarget::Plugin(name),
                        on: true,
                    }),
                }
            }
            Some(Entry::Marketplace(name)) => {
                let Some(row) = self.selected_marketplace() else {
                    return PluginsKey::None;
                };
                match row.auto_update {
                    AutoUpdate::OffGlobal => {
                        self.notice = Some(NoticeLine::ok(format!(
                            "`[plugins] auto_update = false` in your user settings governs `{name}`"
                        )));
                        PluginsKey::None
                    }
                    AutoUpdate::On => self.request(PluginsKey::SetAutoUpdate {
                        target: AutoTarget::Marketplace(name),
                        on: false,
                    }),
                    AutoUpdate::OffOptOut => self.request(PluginsKey::SetAutoUpdate {
                        target: AutoTarget::Marketplace(name),
                        on: true,
                    }),
                }
            }
            _ => PluginsKey::None,
        }
    }

    fn detail_key(&mut self, key: KeyEvent) -> PluginsKey {
        if key.code == KeyCode::Esc {
            self.focus = Focus::List;
            return PluginsKey::None;
        }
        match self.selected_entry() {
            Some(Entry::Plugin(name)) => self.plugin_detail_key(key, &name),
            Some(Entry::Marketplace(name)) => self.marketplace_detail_key(key, &name),
            Some(Entry::AddMarketplace) => {
                if key.code == KeyCode::Enter {
                    self.start_add();
                }
                PluginsKey::None
            }
            None => PluginsKey::None,
        }
    }

    fn plugin_detail_key(&mut self, key: KeyEvent, name: &str) -> PluginsKey {
        let Some(row) = self.data.plugins.iter().find(|p| p.name == name).cloned() else {
            return PluginsKey::None;
        };
        let total = row.skills.len();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.detail_selected.step(total, true),
            KeyCode::Down | KeyCode::Char('j') => self.detail_selected.step(total, false),
            KeyCode::Char('T') if row.enabled => {
                return self.request(PluginsKey::Trust(format!("{name}:*")));
            }
            KeyCode::Char('t') => {
                if let Some(skill) = row.skills.get(self.detail_selected.get()) {
                    return self.request(PluginsKey::Trust(skill.name.clone()));
                }
            }
            KeyCode::Char('x') => {
                if let Some(skill) = row.skills.get(self.detail_selected.get()) {
                    self.screen = Screen::Confirm(Confirm::Untrust {
                        name: skill.name.clone(),
                    });
                }
            }
            _ => {}
        }
        PluginsKey::None
    }

    fn marketplace_detail_key(&mut self, key: KeyEvent, name: &str) -> PluginsKey {
        let Some(row) = self
            .data
            .marketplaces
            .iter()
            .find(|m| m.name == name)
            .cloned()
        else {
            return PluginsKey::None;
        };
        let offered = row.offered.clone().unwrap_or_default();
        let total = offered.len();
        if self.detail_selected.jump_key(&key, total, self.page.get()) {
            return PluginsKey::None;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.detail_selected.step(total, true),
            KeyCode::Down | KeyCode::Char('j') => self.detail_selected.step(total, false),
            KeyCode::Enter | KeyCode::Char('i') => {
                if let Some(plugin) = offered.get(self.detail_selected.get()) {
                    if plugin.installed {
                        self.notice = Some(NoticeLine::ok(format!(
                            "`{}` is already installed",
                            plugin.name
                        )));
                        return PluginsKey::None;
                    }
                    return self
                        .request(PluginsKey::Install(format!("{}@{}", plugin.name, row.name)));
                }
            }
            _ => {}
        }
        PluginsKey::None
    }

    fn name_key(&mut self, key: KeyEvent) -> PluginsKey {
        if key.code == KeyCode::Esc {
            self.screen = Screen::Browse;
            return PluginsKey::None;
        }
        let Screen::Name {
            purpose,
            input,
            error,
        } = &mut self.screen
        else {
            return PluginsKey::None;
        };
        match key.code {
            KeyCode::Backspace => {
                input.pop();
                *error = None;
            }
            KeyCode::Enter => {
                let value = input.trim().to_string();
                match purpose {
                    NamePurpose::Source => {
                        if value.is_empty() {
                            *error = Some("type a marketplace url or path".to_string());
                        } else {
                            let purpose = NamePurpose::Name { source: value };
                            self.screen = Screen::Name {
                                purpose,
                                input: String::new(),
                                error: None,
                            };
                        }
                    }
                    NamePurpose::Name { source } => {
                        let source = source.clone();
                        let name = (!value.is_empty()).then_some(value);
                        return self.request(PluginsKey::MarketplaceAdd { source, name });
                    }
                }
            }
            _ => {
                if let Some(c) = typed_char(&key) {
                    input.push(c);
                    *error = None;
                }
            }
        }
        PluginsKey::None
    }

    fn confirm_key(&mut self, key: KeyEvent) -> PluginsKey {
        let Screen::Confirm(what) = &self.screen else {
            return PluginsKey::None;
        };
        let what = what.clone();
        match key.code {
            KeyCode::Char('y') => self.request(match what {
                Confirm::Uninstall { name } => PluginsKey::Uninstall(name),
                Confirm::RemoveMarketplace { name } => PluginsKey::MarketplaceRemove(name),
                Confirm::Untrust { name } => PluginsKey::Untrust(name),
            }),
            KeyCode::Char('n') | KeyCode::Esc => {
                self.screen = Screen::Browse;
                PluginsKey::None
            }
            _ => PluginsKey::None,
        }
    }

    pub fn handle_paste(&mut self, text: &str) {
        if self.busy {
            return;
        }
        if let Screen::Name { input, error, .. } = &mut self.screen {
            input.push_str(text.replace(['\r', '\n'], "").trim());
            *error = None;
        }
    }

    /// Takes in what the host did.
    pub fn finish(&mut self, outcome: Outcome) -> PluginsKey {
        match outcome {
            Outcome::Rows(data) => {
                let selected = self.selected_entry();
                let detail_name = self.detail_selected_name();
                self.data = data;
                self.restore_selection(selected);
                if self.focus == Focus::Detail && self.selected_entry().is_none() {
                    self.focus = Focus::List;
                }
                self.restore_detail_selection(detail_name);
            }
            Outcome::Notice { text, failed } => {
                self.busy = false;
                if failed && matches!(self.screen, Screen::Name { .. }) {
                    if let Screen::Name { error, .. } = &mut self.screen {
                        *error = Some(text);
                    }
                    return PluginsKey::None;
                }
                self.screen = Screen::Browse;
                self.notice = Some(NoticeLine { text, failed });
            }
        }
        PluginsKey::None
    }

    fn restore_selection(&mut self, selected: Option<Entry>) {
        let at = match selected {
            Some(Entry::Plugin(name)) => self.data.plugins.iter().position(|p| p.name == name),
            Some(Entry::Marketplace(name)) => {
                let offset = self.data.plugins.len() + 1;
                self.data
                    .marketplaces
                    .iter()
                    .position(|m| m.name == name)
                    .map(|at| at + offset)
            }
            Some(Entry::AddMarketplace) => Some(self.data.plugins.len()),
            None => None,
        };
        let total = self.entry_count();
        let fallback = self.selected.get().min(total.saturating_sub(1));
        self.selected.set(at.unwrap_or(fallback));
    }

    fn detail_selected_name(&self) -> Option<String> {
        match self.selected_entry() {
            Some(Entry::Plugin(_)) => self
                .selected_plugin()
                .and_then(|p| p.skills.get(self.detail_selected.get()))
                .map(|s| s.name.clone()),
            Some(Entry::Marketplace(_)) => self
                .selected_marketplace()
                .and_then(|m| m.offered.as_ref())
                .and_then(|list| list.get(self.detail_selected.get()))
                .map(|p| p.name.clone()),
            _ => None,
        }
    }

    fn restore_detail_selection(&mut self, name: Option<String>) {
        let at = match (self.selected_entry(), name) {
            (Some(Entry::Plugin(_)), Some(name)) => self
                .selected_plugin()
                .and_then(|p| p.skills.iter().position(|s| s.name == name)),
            (Some(Entry::Marketplace(_)), Some(name)) => self
                .selected_marketplace()
                .and_then(|m| m.offered.as_ref())
                .and_then(|list| list.iter().position(|p| p.name == name)),
            _ => None,
        };
        if let Some(at) = at {
            self.detail_selected.set(at);
        }
        self.clamp_detail();
    }

    /// The text field while the add-marketplace form is open.
    pub fn field(&self) -> Option<(&'static str, String)> {
        match &self.screen {
            Screen::Name { purpose, input, .. } => Some(match purpose {
                NamePurpose::Source => ("marketplace url or path: ", input.clone()),
                NamePurpose::Name { .. } => ("name (optional): ", input.clone()),
            }),
            _ => None,
        }
    }

    pub fn footer(&self) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        let text: String = match &self.screen {
            Screen::Name { purpose, .. } => match purpose {
                NamePurpose::Source => {
                    "type a marketplace url or path · Enter next · Esc cancel".to_string()
                }
                NamePurpose::Name { .. } => {
                    "type a name (optional) · Enter add · Esc cancel".to_string()
                }
            },
            Screen::Confirm(_) => "y confirm · n/Esc cancel".to_string(),
            Screen::Browse if self.focus == Focus::Detail => match self.selected_entry() {
                Some(Entry::Plugin(name)) => {
                    let row = self.data.plugins.iter().find(|p| p.name == name);
                    let has_skills = row.is_some_and(|r| !r.skills.is_empty());
                    let enabled = row.is_some_and(|r| r.enabled);
                    let mut parts: Vec<&str> = Vec::new();
                    if has_skills {
                        parts.push("↑↓ skill");
                        parts.push("t trust/re-trust");
                    }
                    if enabled {
                        parts.push("T trust all");
                    }
                    if has_skills {
                        parts.push("x revoke");
                    }
                    parts.push("Esc back");
                    parts.join(" · ")
                }
                Some(Entry::Marketplace(_)) => {
                    let offered = self
                        .selected_marketplace()
                        .and_then(|m| m.offered.as_ref())
                        .is_some_and(|o| !o.is_empty());
                    if offered {
                        "↑↓ PgUp/PgDn plugin · Enter/i install · Esc back".to_string()
                    } else {
                        "Esc back".to_string()
                    }
                }
                Some(Entry::AddMarketplace) => {
                    "Enter add marketplace · Esc back".to_string()
                }
                None => "Esc back".to_string(),
            },
            Screen::Browse => match self.selected_entry() {
                Some(Entry::Plugin(_)) => {
                    "↑↓ PgUp/PgDn select · Tab detail · e enable/disable · u update · U update all · a auto-update · r reload · x uninstall · Esc close".to_string()
                }
                Some(Entry::Marketplace(_)) => {
                    "↑↓ PgUp/PgDn select · Tab detail · u update · a auto-update · U update all · r reload · x remove · Esc close".to_string()
                }
                Some(Entry::AddMarketplace) => {
                    "↑↓ PgUp/PgDn select · Enter add marketplace · U update all · r reload · Esc close".to_string()
                }
                None => "r reload · Esc close".to_string(),
            },
        };
        vec![Line::styled(text, dim)]
    }

    pub fn body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        self.body_as(width, max_rows, theme, false)
    }

    /// [`PluginsScreen::body`]; `linear` is the screen-reader mode, which never splits the width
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
                let notice = self.notice_lines(width, theme);
                let reserved = notice.len().min(max_rows.saturating_sub(1));
                let room = max_rows.saturating_sub(reserved).max(1);
                let mut out = Vec::new();
                if self.wide.get() {
                    out.extend(self.wide_body(width, room, theme));
                } else if self.focus == Focus::Detail {
                    out.extend(self.detail(width, room, theme));
                } else {
                    out.extend(self.list(width, room, true, theme));
                }
                out.extend(notice.into_iter().take(reserved));
                out
            }
            Screen::Name {
                purpose,
                input,
                error,
            } => {
                let (title, field) = match purpose {
                    NamePurpose::Source => (
                        "add a marketplace".to_string(),
                        format!("url or path: {input}▏"),
                    ),
                    NamePurpose::Name { .. } => (
                        "add a marketplace".to_string(),
                        format!("name (optional): {input}▏"),
                    ),
                };
                let mut out = vec![line(title), line(field)];
                match error {
                    Some(error) => out.push(Line::styled(clip(error, width), warn)),
                    None => out.push(Line::styled(
                        match purpose {
                            NamePurpose::Source => {
                                "a git url or a local directory the catalog is read from"
                            }
                            NamePurpose::Name { .. } => {
                                "leave empty to use the name in the catalog"
                            }
                        },
                        dim,
                    )),
                }
                out
            }
            Screen::Confirm(what) => match what {
                Confirm::Uninstall { name } => vec![
                    line(format!("Uninstall plugin `{name}`?")),
                    Line::styled(
                        clip(
                            "This removes its checkout and registry entry, and unloads it from this session.",
                            width,
                        ),
                        dim,
                    ),
                ],
                Confirm::RemoveMarketplace { name } => vec![
                    line(format!("Remove marketplace `{name}`?")),
                    Line::styled(
                        clip(
                            "This drops its checkout and registry entry; it is refused while a plugin installed from it remains.",
                            width,
                        ),
                        dim,
                    ),
                ],
                Confirm::Untrust { name } => vec![
                    line(format!("Revoke the trust of `{name}`?")),
                    Line::styled(
                        clip(
                            "Its allowed-tools stop counting after /reload-plugins or from the next session start.",
                            width,
                        ),
                        dim,
                    ),
                ],
            },
        }
        .into_iter()
        .collect()
    }

    fn notice_lines(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let (text, failed) = match &self.notice {
            Some(notice) => (notice.text.clone(), notice.failed),
            None => match &self.data.trust_warning {
                Some(warning) => (warning.clone(), true),
                None => return Vec::new(),
            },
        };
        let style = if failed {
            Style::default().fg(theme.warning)
        } else {
            Style::default()
        };
        text.lines()
            .map(|line| Line::styled(clip(line, width), style))
            .collect()
    }

    fn wide_body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let left_w = LIST_COLUMNS.min(width / 2);
        let right_w = width.saturating_sub(left_w + 1);
        let left = self.list(left_w, max_rows, false, theme);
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

    fn list(
        &self,
        width: usize,
        max_rows: usize,
        preview: bool,
        theme: &Theme,
    ) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let accent = Style::default().fg(theme.accent);
        let name_w = self
            .data
            .plugins
            .iter()
            .map(|p| p.name.chars().count())
            .chain(
                self.data
                    .marketplaces
                    .iter()
                    .map(|m| m.name.chars().count()),
            )
            .max()
            .unwrap_or(0)
            .max(8);
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut selected_line = 0;
        lines.push(Line::styled("installed", dim));
        for (i, plugin) in self.data.plugins.iter().enumerate() {
            let chosen = i == self.selected.get();
            if chosen {
                selected_line = lines.len();
            }
            let marker = if chosen { ">" } else { " " };
            let state = if plugin.enabled {
                "enabled"
            } else {
                "disabled"
            };
            let mut text = format!("{marker} {:<name_w$}  {state}", plugin.name);
            if preview {
                if let Some(staged) = &plugin.staged_pin {
                    text.push_str(&format!("  staged {}", short_pin(staged)));
                }
                if let Some(held) = &plugin.held_pin {
                    text.push_str(&format!("  held {}", short_pin(held)));
                }
            }
            let text = clip(&text, width);
            lines.push(if chosen && self.focus == Focus::List {
                Line::styled(text, bold.add_modifier(Modifier::REVERSED))
            } else if chosen {
                Line::styled(text, bold)
            } else if !plugin.enabled {
                Line::styled(text, dim)
            } else {
                Line::raw(text)
            });
        }
        let add_at = self.data.plugins.len();
        let add_chosen = self.selected.get() == add_at;
        if add_chosen {
            selected_line = lines.len();
        }
        let add_text = clip(
            &format!("{} + add marketplace", if add_chosen { ">" } else { " " }),
            width,
        );
        lines.push(if add_chosen && self.focus == Focus::List {
            Line::styled(add_text, bold.add_modifier(Modifier::REVERSED))
        } else if add_chosen {
            Line::styled(add_text, bold)
        } else {
            Line::styled(add_text, accent)
        });
        lines.push(Line::styled("marketplaces", dim));
        for (i, market) in self.data.marketplaces.iter().enumerate() {
            let at = self.data.plugins.len() + 1 + i;
            let chosen = at == self.selected.get();
            if chosen {
                selected_line = lines.len();
            }
            let marker = if chosen { ">" } else { " " };
            let count = match &market.offered {
                Some(offered) => plugins_count(offered.len()),
                None => "catalog unreadable".to_string(),
            };
            let text = if preview {
                format!("{marker} {:<name_w$}  {}  {count}", market.name, market.url)
            } else {
                format!("{marker} {:<name_w$}  {count}", market.name)
            };
            let text = clip(&text, width);
            lines.push(if chosen && self.focus == Focus::List {
                Line::styled(text, bold.add_modifier(Modifier::REVERSED))
            } else if chosen {
                Line::styled(text, bold)
            } else {
                Line::raw(text)
            });
        }
        let room = max_rows.max(1);
        self.page.set(room);
        let start = picker::window_start(selected_line, lines.len(), room);
        lines.into_iter().skip(start).take(room).collect()
    }

    fn detail(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        match self.selected_entry() {
            Some(Entry::Plugin(name)) => self
                .data
                .plugins
                .iter()
                .find(|p| p.name == name)
                .map(|row| self.plugin_detail(row, width, max_rows, theme))
                .unwrap_or_default(),
            Some(Entry::Marketplace(name)) => self
                .data
                .marketplaces
                .iter()
                .find(|m| m.name == name)
                .map(|row| self.marketplace_detail(row, width, max_rows, theme))
                .unwrap_or_default(),
            Some(Entry::AddMarketplace) => Vec::new(),
            None => vec![Line::styled(clip("no plugins installed", width), dim)],
        }
    }

    fn plugin_detail(
        &self,
        row: &PluginRow,
        width: usize,
        max_rows: usize,
        theme: &Theme,
    ) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let accent = Style::default().fg(theme.accent);
        let warn = Style::default().fg(theme.warning);
        let label = |name: &str, value: String, style: Style| labelled(name, value, width, style);
        let mut out: Vec<Line<'static>> = Vec::new();
        out.push(title_line(
            &format!("{} · {}", row.name, row.marketplace),
            if row.enabled { "enabled" } else { "disabled" },
            width,
            bold,
            dim,
        ));
        out.push(label("Source", row.source.clone(), Style::default()));
        out.push(label(
            "Pin",
            short_pin(&row.pin).to_string(),
            Style::default(),
        ));
        let update = match (&row.staged_pin, &row.held_pin) {
            (Some(staged), Some(held)) => {
                format!("staged {}, held {}", short_pin(staged), short_pin(held))
            }
            (Some(staged), None) => format!("staged {}", short_pin(staged)),
            (None, Some(held)) => format!("held {}", short_pin(held)),
            (None, None) => "up to date".to_string(),
        };
        let update_style = if row.held_pin.is_some() && row.staged_pin.is_none() {
            warn
        } else if row.staged_pin.is_some() {
            accent
        } else {
            Style::default()
        };
        out.push(label("Update", update, update_style));
        out.push(label(
            "Auto-update",
            row.auto_update.label().to_string(),
            Style::default(),
        ));
        out.push(label(
            "Components",
            format!(
                "{} skill(s), {} agent(s), {} style(s), {} hook(s), {} server(s)",
                row.counts.skills,
                row.counts.agents,
                row.counts.styles,
                row.counts.hooks,
                row.counts.servers
            ),
            Style::default(),
        ));
        out.push(Line::styled("Skills", bold));
        let mut selected_line = out.len();
        let focused = self.focus == Focus::Detail;
        for (i, skill) in row.skills.iter().enumerate() {
            let chosen = focused && i == self.detail_selected.get();
            if chosen {
                selected_line = out.len();
            }
            let marker = if chosen { ">" } else { " " };
            let text = format!(
                "{marker} {} {}  {}{}",
                trust_mark(skill),
                skill.name,
                trust_text(skill),
                if skill.trustable {
                    " · declares allowed-tools"
                } else {
                    ""
                }
            );
            let text = clip(&text, width);
            out.push(if chosen {
                Line::styled(text, bold.add_modifier(Modifier::REVERSED))
            } else {
                Line::raw(text)
            });
        }
        if row.skills.is_empty() {
            let text = if row.enabled {
                "  no skills loaded".to_string()
            } else {
                "  no loaded skills (enable it with e; only enabled plugins load)".to_string()
            };
            out.push(Line::styled(clip(&text, width), dim));
        }
        let room = max_rows.max(1);
        let start = picker::window_start(
            selected_line.min(out.len().saturating_sub(1)),
            out.len(),
            room,
        );
        out.into_iter().skip(start).take(room).collect()
    }

    fn marketplace_detail(
        &self,
        row: &MarketplaceRow,
        width: usize,
        max_rows: usize,
        theme: &Theme,
    ) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let accent = Style::default().fg(theme.accent);
        let warn = Style::default().fg(theme.warning);
        let label = |name: &str, value: String, style: Style| labelled(name, value, width, style);
        let mut out: Vec<Line<'static>> = Vec::new();
        out.push(title_line(
            &format!("{} · marketplace", row.name),
            "",
            width,
            bold,
            dim,
        ));
        out.push(label("Url", row.url.clone(), Style::default()));
        out.push(label(
            "Pin",
            short_pin(&row.pin).to_string(),
            Style::default(),
        ));
        let update = match &row.staged_pin {
            Some(staged) => format!("staged {}", short_pin(staged)),
            None => "up to date".to_string(),
        };
        out.push(label(
            "Update",
            update,
            if row.staged_pin.is_some() {
                accent
            } else {
                Style::default()
            },
        ));
        out.push(label(
            "Auto-update",
            row.auto_update.label().to_string(),
            Style::default(),
        ));
        let installed = if row.installed.is_empty() {
            "none".to_string()
        } else {
            format!(
                "{}: {}",
                count_word(row.installed.len(), "plugin", "plugins"),
                row.installed.join(", ")
            )
        };
        out.push(label("Installed", installed, Style::default()));
        out.push(Line::styled("Offers", bold));
        let mut selected_line = out.len();
        let focused = self.focus == Focus::Detail;
        match &row.offered {
            None => {
                let error = row
                    .catalog_error
                    .clone()
                    .unwrap_or_else(|| "the catalog could not be read".to_string());
                out.push(Line::styled(
                    clip(&format!("  cannot read the catalog: {error}"), width),
                    warn,
                ));
            }
            Some(offered) => {
                if offered.is_empty() {
                    out.push(Line::styled(clip("  no plugins offered", width), dim));
                }
                for (i, plugin) in offered.iter().enumerate() {
                    let chosen = focused && i == self.detail_selected.get();
                    if chosen {
                        selected_line = out.len();
                    }
                    let marker = if chosen { ">" } else { " " };
                    let (mark, action, style) = if plugin.installed {
                        (
                            "●",
                            "installed".to_string(),
                            Style::default().fg(theme.success),
                        )
                    } else {
                        ("○", "Enter install".to_string(), accent)
                    };
                    let text = clip(&format!("{marker} {mark} {}  {action}", plugin.name), width);
                    out.push(if chosen {
                        Line::styled(text, bold.add_modifier(Modifier::REVERSED))
                    } else {
                        Line::styled(text, style)
                    });
                }
            }
        }
        let room = max_rows.max(1);
        let start = picker::window_start(
            selected_line.min(out.len().saturating_sub(1)),
            out.len(),
            room,
        );
        out.into_iter().skip(start).take(room).collect()
    }
}

fn trust_mark(skill: &PluginSkillRow) -> &'static str {
    match skill.trust {
        TrustState::Trusted => "●",
        TrustState::Stale => "●",
        TrustState::Untrusted => "○",
    }
}

fn trust_text(skill: &PluginSkillRow) -> String {
    let base = match skill.trust {
        TrustState::Trusted => "trusted",
        TrustState::Stale => "changed (re-trust)",
        TrustState::Untrusted => "untrusted",
    };
    if skill.trust != skill.in_session {
        format!("{base} (reload to apply)")
    } else {
        base.to_string()
    }
}

fn labelled(name: &str, value: String, width: usize, value_style: Style) -> Line<'static> {
    let width_label: usize = 13;
    let pad = width_label.saturating_sub(name.chars().count()).max(1);
    let label = format!("{name}{}", " ".repeat(pad));
    let room = width.saturating_sub(label.chars().count());
    Line::from(vec![
        Span::styled(
            clip(&label, width),
            Style::default().add_modifier(Modifier::DIM),
        ),
        Span::styled(clip(&value, room), value_style),
    ])
}

fn title_line(title: &str, right: &str, width: usize, bold: Style, dim: Style) -> Line<'static> {
    let gap = width.saturating_sub(title.chars().count() + right.chars().count());
    if right.is_empty() {
        Line::styled(clip(title, width), bold)
    } else {
        Line::from(vec![
            Span::styled(clip(title, width), bold),
            Span::styled(
                clip(&format!("{}{}", " ".repeat(gap.max(1)), right), width),
                dim,
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_sdk::core::plugin_rows::{
        ComponentCounts, MarketplaceRow, OfferedPlugin, PluginData, PluginRow, PluginSkillRow,
    };
    use fontaine_sdk::core::skill_trust::TrustState;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    use ratatui::crossterm::event::KeyModifiers;

    fn skill(
        name: &str,
        trust: TrustState,
        in_session: TrustState,
        trustable: bool,
    ) -> PluginSkillRow {
        PluginSkillRow {
            name: name.to_string(),
            description: "description".to_string(),
            trust,
            in_session,
            trustable,
        }
    }

    fn plugin(name: &str, enabled: bool, auto_update: AutoUpdate) -> PluginRow {
        PluginRow {
            name: name.to_string(),
            marketplace: "team".to_string(),
            source: format!("./plugins/{name}"),
            pin: format!("{name}-pin-one"),
            enabled,
            auto_update,
            held_pin: None,
            staged_pin: None,
            counts: ComponentCounts {
                skills: 1,
                agents: 1,
                styles: 0,
                hooks: 1,
                servers: 0,
            },
            skills: vec![skill(
                &format!("{name}:one"),
                TrustState::Untrusted,
                TrustState::Untrusted,
                true,
            )],
        }
    }

    fn market(name: &str, auto_update: AutoUpdate) -> MarketplaceRow {
        MarketplaceRow {
            name: name.to_string(),
            url: format!("https://example.test/{name}"),
            pin: format!("{name}-pin-one"),
            auto_update,
            staged_pin: None,
            offered: Some(vec![
                OfferedPlugin {
                    name: "installed-one".into(),
                    installed: true,
                },
                OfferedPlugin {
                    name: "fresh-one".into(),
                    installed: false,
                },
            ]),
            catalog_error: None,
            installed: vec!["installed-one".into()],
        }
    }

    fn data() -> PluginData {
        PluginData {
            plugins: vec![plugin("review", true, AutoUpdate::On)],
            marketplaces: vec![market("team", AutoUpdate::On)],
            trust_warning: None,
        }
    }

    fn screen() -> PluginsScreen {
        PluginsScreen::new(data())
    }

    fn text(screen: &PluginsScreen, width: usize, linear: bool) -> String {
        screen
            .body_as(width, 30, &Theme::default(), linear)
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

    fn select_market(screen: &mut PluginsScreen) {
        screen.selected.set(screen.data.plugins.len() + 1);
    }

    #[test]
    fn list_keys_emit_the_expected_requests_on_each_row_kind() {
        let mut s = screen();
        assert_eq!(
            s.handle_key(key(KeyCode::Char('e'))),
            PluginsKey::ToggleEnabled {
                plugin: "review".into(),
                enabled: false
            }
        );
        let mut s = screen();
        assert_eq!(
            s.handle_key(key(KeyCode::Char('u'))),
            PluginsKey::Update {
                only: Some("review".into())
            }
        );
        let mut s = screen();
        assert_eq!(
            s.handle_key(key(KeyCode::Char('U'))),
            PluginsKey::Update { only: None }
        );
        let mut s = screen();
        assert_eq!(s.handle_key(key(KeyCode::Char('r'))), PluginsKey::Reload);
        let mut s = screen();
        s.handle_key(key(KeyCode::Char('x')));
        assert!(matches!(
            s.screen,
            Screen::Confirm(Confirm::Uninstall { .. })
        ));
        assert_eq!(
            s.handle_key(key(KeyCode::Char('y'))),
            PluginsKey::Uninstall("review".into())
        );

        let mut s = screen();
        select_market(&mut s);
        assert_eq!(
            s.handle_key(key(KeyCode::Char('u'))),
            PluginsKey::MarketplaceUpdate(Some("team".into()))
        );
        let mut s = screen();
        select_market(&mut s);
        assert_eq!(
            s.handle_key(key(KeyCode::Char('a'))),
            PluginsKey::SetAutoUpdate {
                target: AutoTarget::Marketplace("team".into()),
                on: false
            }
        );
        let mut s = screen();
        select_market(&mut s);
        s.handle_key(key(KeyCode::Char('x')));
        assert_eq!(
            s.handle_key(key(KeyCode::Char('y'))),
            PluginsKey::MarketplaceRemove("team".into())
        );
        let mut s = screen();
        select_market(&mut s);
        assert_eq!(
            s.handle_key(key(KeyCode::Char('U'))),
            PluginsKey::Update { only: None }
        );

        let mut s = screen();
        s.selected.set(s.data.plugins.len());
        assert_eq!(s.handle_key(key(KeyCode::Enter)), PluginsKey::None);
        assert!(matches!(
            s.screen,
            Screen::Name {
                purpose: NamePurpose::Source,
                ..
            }
        ));
    }

    #[test]
    fn escape_closes_and_a_selected_plugin_opens_the_detail() {
        let mut s = screen();
        assert_eq!(s.handle_key(key(KeyCode::Esc)), PluginsKey::Close);
        assert_eq!(s.handle_key(key(KeyCode::Enter)), PluginsKey::None);
        assert_eq!(s.focus, Focus::Detail);
        assert_eq!(
            s.handle_key(key(KeyCode::Char('T'))),
            PluginsKey::Trust("review:*".into())
        );
        s.finish(Outcome::Notice {
            text: "done".into(),
            failed: false,
        });
        assert_eq!(
            s.handle_key(key(KeyCode::Char('t'))),
            PluginsKey::Trust("review:one".into())
        );
        s.finish(Outcome::Notice {
            text: "done".into(),
            failed: false,
        });
        s.handle_key(key(KeyCode::Char('x')));
        assert_eq!(
            s.handle_key(key(KeyCode::Char('y'))),
            PluginsKey::Untrust("review:one".into())
        );
        let mut s = screen();
        s.data.plugins[0].enabled = false;
        s.handle_key(key(KeyCode::Enter));
        assert_eq!(s.handle_key(key(KeyCode::Char('T'))), PluginsKey::None);
    }

    #[test]
    fn an_offered_plugin_installs_from_the_marketplace_detail_and_an_installed_one_does_not() {
        let mut s = screen();
        select_market(&mut s);
        s.handle_key(key(KeyCode::Enter));
        assert_eq!(s.focus, Focus::Detail);
        assert_eq!(s.handle_key(key(KeyCode::Enter)), PluginsKey::None);
        s.detail_selected.set(1);
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            PluginsKey::Install("fresh-one@team".into())
        );
        let mut s = screen();
        select_market(&mut s);
        s.handle_key(key(KeyCode::Enter));
        assert_eq!(s.handle_key(key(KeyCode::Char('i'))), PluginsKey::None);
        assert!(text(&s, 120, false).contains("already installed"));
    }

    #[test]
    fn busy_ignores_keys_except_escape_and_only_a_notice_clears_it() {
        let mut s = screen();
        assert_eq!(s.handle_key(key(KeyCode::Char('r'))), PluginsKey::Reload);
        assert_eq!(s.handle_key(key(KeyCode::Char('r'))), PluginsKey::None);
        s.finish(Outcome::Rows(data()));
        assert_eq!(s.handle_key(key(KeyCode::Char('r'))), PluginsKey::None);
        assert_eq!(s.handle_key(key(KeyCode::Esc)), PluginsKey::Close);
        s.finish(Outcome::Notice {
            text: "done".into(),
            failed: false,
        });
        assert_eq!(s.handle_key(key(KeyCode::Char('r'))), PluginsKey::Reload);
    }

    #[test]
    fn confirmations_need_y_and_n_emits_nothing() {
        for code in [KeyCode::Char('n'), KeyCode::Esc] {
            let mut s = screen();
            s.handle_key(key(KeyCode::Char('x')));
            assert_eq!(s.handle_key(key(code)), PluginsKey::None);
            assert!(matches!(s.screen, Screen::Browse));
        }
    }

    #[test]
    fn row_refresh_keeps_selection_by_name_and_detail_focus() {
        let mut s = screen();
        s.handle_key(key(KeyCode::Enter));
        assert_eq!(s.focus, Focus::Detail);
        let mut refreshed = data();
        refreshed
            .plugins
            .insert(0, plugin("alpha", true, AutoUpdate::On));
        s.finish(Outcome::Rows(refreshed));
        assert_eq!(s.selected_entry(), Some(Entry::Plugin("review".into())));
        assert_eq!(s.focus, Focus::Detail);
        assert_eq!(
            s.handle_key(key(KeyCode::Char('t'))),
            PluginsKey::Trust("review:one".into())
        );
    }

    #[test]
    fn the_add_form_requires_a_source_accepts_an_empty_name_and_keeps_the_form_on_failure() {
        let mut s = screen();
        s.selected.set(s.data.plugins.len());
        s.handle_key(key(KeyCode::Enter));
        assert_eq!(s.handle_key(key(KeyCode::Enter)), PluginsKey::None);
        assert!(matches!(s.screen, Screen::Name { error: Some(_), .. }));
        s.handle_paste("/tmp/market\n");
        assert_eq!(
            s.field(),
            Some(("marketplace url or path: ", "/tmp/market".into()))
        );
        assert_eq!(s.handle_key(key(KeyCode::Enter)), PluginsKey::None);
        assert_eq!(s.field(), Some(("name (optional): ", String::new())));
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            PluginsKey::MarketplaceAdd {
                source: "/tmp/market".into(),
                name: None
            }
        );
        let mut s = screen();
        s.selected.set(s.data.plugins.len());
        s.handle_key(key(KeyCode::Enter));
        s.handle_paste("/tmp/market");
        s.handle_key(key(KeyCode::Enter));
        s.finish(Outcome::Notice {
            text: "is not a directory".into(),
            failed: true,
        });
        assert!(matches!(s.screen, Screen::Name { error: Some(_), .. }));
        assert_eq!(s.field(), Some(("name (optional): ", String::new())));
        s.handle_paste("custom");
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            PluginsKey::MarketplaceAdd {
                source: "/tmp/market".into(),
                name: Some("custom".into())
            }
        );
    }

    #[test]
    fn auto_update_on_an_off_global_row_shows_a_notice_without_a_request() {
        let mut s = screen();
        s.data.plugins[0].auto_update = AutoUpdate::OffGlobal;
        assert_eq!(s.handle_key(key(KeyCode::Char('a'))), PluginsKey::None);
        assert!(!s.busy);
        assert!(text(&s, 120, false).contains("[plugins] auto_update = false"));
    }

    #[test]
    fn the_detail_renders_plugin_fields_trust_marks_and_offers_at_both_widths_and_linear() {
        let mut s = screen();
        s.data.plugins[0].held_pin = Some("held-pin".into());
        s.data.plugins[0].staged_pin = Some("staged-pin".into());
        s.data.plugins[0].auto_update = AutoUpdate::OffOptOut;
        s.data.plugins[0].skills = vec![
            skill(
                "review:one",
                TrustState::Trusted,
                TrustState::Untrusted,
                true,
            ),
            skill(
                "review:two",
                TrustState::Untrusted,
                TrustState::Trusted,
                false,
            ),
        ];
        let wide = text(&s, 120, false);
        assert!(wide.contains("review · team"), "{wide}");
        assert!(wide.contains("staged staged-"), "{wide}");
        assert!(wide.contains("Auto-update"), "{wide}");
        assert!(wide.contains("off (opt-out)"), "{wide}");
        assert!(wide.contains("Components"), "{wide}");
        assert!(
            wide.contains("● review:one  trusted (reload to apply)"),
            "{wide}"
        );
        assert!(
            wide.contains("○ review:two  untrusted (reload to apply)"),
            "{wide}"
        );
        assert!(wide.contains("declares allowed-tools"), "{wide}");

        s.handle_key(key(KeyCode::Enter));
        let linear = text(&s, 80, true);
        assert!(linear.contains("review · team"), "{linear}");
        assert!(
            linear.contains("staged staged-") && linear.contains("held held-"),
            "{linear}"
        );

        let mut s = screen();
        select_market(&mut s);
        let offers = text(&s, 120, false);
        assert!(offers.contains("Offers"), "{offers}");
        assert!(offers.contains("installed-one  installed"), "{offers}");
        assert!(offers.contains("fresh-one  Enter install"), "{offers}");
        assert!(offers.contains("Installed"), "{offers}");
    }

    #[test]
    fn a_marketplace_catalog_error_shows_its_error_line_and_confirm_lines_and_warn_notice() {
        let mut s = screen();
        s.data.marketplaces[0].offered = None;
        s.data.marketplaces[0].catalog_error = Some("is not a directory".into());
        select_market(&mut s);
        let text_out = text(&s, 120, false);
        assert!(
            text_out.contains("cannot read the catalog: is not a directory"),
            "{text_out}"
        );

        let mut s = screen();
        s.handle_key(key(KeyCode::Char('x')));
        let confirm = text(&s, 80, false);
        assert!(confirm.contains("Uninstall plugin `review`?"), "{confirm}");

        let mut s = screen();
        s.finish(Outcome::Notice {
            text: "it failed".into(),
            failed: true,
        });
        let theme = Theme::default();
        let lines = s.body(80, 20, &theme);
        let last = lines.last().unwrap();
        assert_eq!(last.to_string(), "it failed");
        assert_eq!(last.style.fg, Some(theme.warning));

        let mut s = screen();
        s.data.trust_warning = Some("trust record unreadable".into());
        let lines = s.body(80, 20, &theme);
        let last = lines.last().unwrap();
        assert_eq!(last.to_string(), "trust record unreadable");
        assert_eq!(last.style.fg, Some(theme.warning));
    }
}
