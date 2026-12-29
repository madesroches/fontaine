use std::collections::HashSet;
use std::time::Instant;

use fontaine_sdk::core::account_fields::Raw;
use fontaine_sdk::core::accounts::Probe;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::{AccountsKey, AccountsScreen, Screen, window};
use crate::input::typed_char;
use crate::picker::{self, ListCursor};
use crate::text::clip;
use crate::text_field::{FieldEvent, TextField, caret, edit_text};

pub(super) struct ModelItem {
    pub(super) id: String,
    pub(super) on: bool,
    /// The current list names it, but the provider's listing does not.
    pub(super) unlisted: bool,
}

pub(super) struct ModelsEdit {
    pub(super) account: String,
    /// The provider's own listing is narrowed to the checked entries; unchecked, it applies whole.
    pub(super) only: bool,
    pub(super) items: Vec<ModelItem>,
    /// 0 and 1 are the two options, then the items, then "add a name".
    pub(super) selected: ListCursor,
    pub(super) adding: Option<TextField>,
    /// Whether the provider's listing was read; without it only the current names are offered.
    pub(super) has_listing: bool,
    /// Why the listing is missing, when it is.
    pub(super) note: Option<String>,
    pub(super) error: Option<String>,
    /// The kind's list only narrows what the CLI offers.
    pub(super) narrows: bool,
    pub(super) query: String,
    /// The ids shown while reviewing the checked models: a snapshot taken when Tab turns the
    /// view on, so a model unchecked there stays in view and a second Space re-checks it.
    pub(super) checked_only: Option<HashSet<String>>,
    /// The items and option the editor opened with, to tell a changed draft from a clean one.
    pub(super) original: Vec<(String, bool)>,
    pub(super) original_only: bool,
    pub(super) discard_ask: bool,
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
        self.adding = Some(TextField::new(self.add_offer().unwrap_or_default()));
    }

    fn dirty(&self) -> bool {
        self.only != self.original_only
            || self.items.len() != self.original.len()
            || self
                .items
                .iter()
                .zip(&self.original)
                .any(|(item, (id, on))| item.id != *id || item.on != *on)
    }
}

/// The models editor's lines and the number of item rows it had room for.
pub(super) fn models_body(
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

    let fixed = out.len() + 1 + usize::from(edit.error.is_some()) + usize::from(edit.discard_ask);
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
        Some(field) => out.push(Line::raw(clip(
            &format!("      name: {}", caret(&field.input, field.cursor)),
            width,
        ))),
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
    if edit.discard_ask {
        out.push(Line::styled(
            clip("discard unsaved changes? y discard · n keep editing", width),
            warn,
        ));
    }
    if let Some(error) = &edit.error {
        out.push(Line::styled(clip(error, width), warn));
    }
    (out, room)
}

impl AccountsScreen {
    pub(super) fn open_models(&mut self, account: &str) -> AccountsKey {
        self.screen = Screen::Probing {
            account: account.to_string(),
            for_models: true,
        };
        self.request(AccountsKey::OpenModels(account.to_string()))
    }

    pub(super) fn models_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Models(edit) = &mut self.screen else {
            return AccountsKey::None;
        };
        if let Some(name) = &mut edit.adding {
            match edit_text(&mut name.input, &mut name.cursor, &key, |c| {
                !c.is_whitespace()
            }) {
                FieldEvent::Cancel => edit.adding = None,
                FieldEvent::Edited => edit.error = None,
                FieldEvent::Ignored => {}
                FieldEvent::Submit => {
                    let id = name.input.trim().to_string();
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
            }
            return AccountsKey::None;
        }
        if edit.discard_ask {
            if typed_char(&key) == Some('y') {
                self.back_to_list();
            } else if typed_char(&key) == Some('n') || key.code == KeyCode::Esc {
                edit.discard_ask = false;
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
            KeyCode::Esc if !edit.query.is_empty() => {
                edit.query.clear();
                edit.selected.set(2);
            }
            KeyCode::Esc => {
                if edit.dirty() {
                    edit.discard_ask = true;
                } else {
                    self.back_to_list();
                }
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
            KeyCode::Delete => {
                let at = edit.selected.get();
                if at >= 2 && at < shown.len() + 2 {
                    if !edit.only {
                        for item in &mut edit.items {
                            item.on = true;
                        }
                    }
                    edit.only = true;
                    edit.items.remove(shown[at - 2]);
                    let after = edit.matches().len();
                    edit.selected.set(at.min(after + 2));
                    edit.error = None;
                }
            }
            KeyCode::Char(' ') if typed_char(&key) == Some(' ') => match edit.selected.get() {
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

    pub(super) fn listed(&mut self, account: String, probe: Probe) -> AccountsKey {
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
        let only = current.is_some();
        let items: Vec<ModelItem> = ids
            .into_iter()
            .map(|id| ModelItem {
                on: current.as_ref().is_some_and(|list| list.contains(&id)),
                unlisted: has_listing && listed.as_ref().is_some_and(|l| !l.contains(&id)),
                id,
            })
            .collect();
        let original: Vec<(String, bool)> = items
            .iter()
            .map(|item| (item.id.clone(), item.on))
            .collect();
        let narrows = self
            .row(&account)
            .is_some_and(|r| r.kind.provider().requires_discovery());
        self.screen = Screen::Models(ModelsEdit {
            account,
            only,
            items,
            selected: ListCursor::default(),
            adding: None,
            has_listing,
            note,
            error: None,
            narrows,
            query: String::new(),
            checked_only: None,
            original,
            original_only: only,
            discard_ask: false,
        });
        AccountsKey::None
    }

    pub(super) fn probing_body(&self, width: usize) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        let Screen::Probing {
            account,
            for_models,
        } = &self.screen
        else {
            return Vec::new();
        };
        vec![
            Line::raw(clip(&format!("asking `{account}` for its models…"), width)),
            Line::styled(
                if *for_models {
                    "the list opens when it answers"
                } else {
                    "asking the provider · up to 10 s"
                },
                dim,
            ),
        ]
    }
}
