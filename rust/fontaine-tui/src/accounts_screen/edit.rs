use fontaine_sdk::core::account_fields::{self, FieldEdit, Raw};
use fontaine_sdk::core::accounts::{self, SignInState};
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use toml_edit::Value;

use super::{AccountsKey, AccountsScreen, Confirm, Focus, Screen, window};
use crate::input::typed_char;
use crate::picker::ListCursor;
use crate::text::clip;
use crate::text_field::{FieldEvent, TextField, caret, edit_text};
use crate::theme::Theme;

#[derive(Clone, Copy)]
pub(super) enum TextKind {
    Text(fn(&str) -> Result<(), String>),
    Path,
    Int { min: u32 },
}

pub(super) struct TextEdit {
    pub(super) account: String,
    pub(super) key: &'static str,
    pub(super) kind: TextKind,
    pub(super) field: TextField,
    /// Set while asking for the second half of the client certificate pair: the key already
    /// typed and its path. Nothing is written until both are in.
    pub(super) first: Option<(&'static str, String)>,
}

pub(super) struct MapTyping {
    /// The pair being changed; `None` for a new one.
    pub(super) index: Option<usize>,
    pub(super) name: TextField,
    pub(super) value: TextField,
    pub(super) on_value: bool,
}

pub(super) struct MapEdit {
    pub(super) account: String,
    pub(super) key: &'static str,
    pub(super) pairs: Vec<(String, String)>,
    pub(super) original: Vec<(String, String)>,
    pub(super) selected: ListCursor,
    pub(super) typing: Option<MapTyping>,
    pub(super) discard_ask: bool,
    pub(super) error: Option<String>,
}

impl MapEdit {
    fn dirty(&self) -> bool {
        self.pairs != self.original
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

/// The map editor's lines and the number of pair rows it had room for.
pub(super) fn map_body(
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
    let fixed = 2
        + if edit.typing.is_some() { 2 } else { 0 }
        + usize::from(edit.error.is_some())
        + usize::from(edit.discard_ask);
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
            &if typing.on_value {
                format!("name: {}", typing.name.input)
            } else {
                format!("> name: {}", caret(&typing.name.input, typing.name.cursor))
            },
            width,
        )));
        out.push(Line::raw(clip(
            &if typing.on_value {
                format!(
                    "> value: {}",
                    caret(&typing.value.input, typing.value.cursor)
                )
            } else {
                format!("value: {}", typing.value.input)
            },
            width,
        )));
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
    pub(super) fn fields_key(&mut self, key: KeyEvent) -> AccountsKey {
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
            KeyCode::Char(c) if !matches!(c, 'd' | 'j' | 'k') && typed_char(&key) == Some(c) => {
                return self.account_action(c);
            }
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
                field: TextField::new(current.clone()),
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
                    original: pairs.clone(),
                    pairs,
                    selected: ListCursor::default(),
                    typing: None,
                    discard_ask: false,
                    error: None,
                });
            }
        }
        AccountsKey::None
    }

    pub(super) fn edit_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Edit(edit) = &mut self.screen else {
            return AccountsKey::None;
        };
        let kind = edit.kind;
        let event = edit.field.key(&key, |c| {
            !matches!(kind, TextKind::Int { .. }) || c.is_ascii_digit()
        });
        match event {
            FieldEvent::Cancel => {
                self.back_to_list();
                AccountsKey::None
            }
            FieldEvent::Submit => self.submit_edit(),
            FieldEvent::Edited | FieldEvent::Ignored => AccountsKey::None,
        }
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
            edit.field.error = Some(message.to_string());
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
        let text = edit.field.input.trim().to_string();
        let pending = edit.first.clone();
        let unchanged = current.as_deref().unwrap_or("") == text;
        let value: Option<Value> = if text.is_empty() {
            None
        } else {
            match edit.kind {
                TextKind::Text(validate) => match validate(&text) {
                    Ok(()) => Some(Value::from(text.as_str())),
                    Err(problem) => {
                        edit.field.error = Some(problem);
                        return AccountsKey::None;
                    }
                },
                TextKind::Path => {
                    if !std::path::Path::new(&text).is_absolute() {
                        edit.field.error = Some("must be an absolute path".to_string());
                        return AccountsKey::None;
                    }
                    Some(Value::from(text.as_str()))
                }
                TextKind::Int { min } => match text.parse::<u32>() {
                    Ok(n) if n >= min => Some(Value::from(i64::from(n))),
                    Ok(_) => {
                        edit.field.error = Some(format!("must be at least {min}"));
                        return AccountsKey::None;
                    }
                    Err(_) => {
                        edit.field.error = Some("a whole number".to_string());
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
                        field: TextField::default(),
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

    pub(super) fn map_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Map(edit) = &mut self.screen else {
            return AccountsKey::None;
        };
        if let Some(typing) = &mut edit.typing {
            match key.code {
                KeyCode::Esc => {
                    edit.typing = None;
                    return AccountsKey::None;
                }
                KeyCode::Tab | KeyCode::BackTab => {
                    typing.on_value = !typing.on_value;
                    return AccountsKey::None;
                }
                _ => {}
            }
            let active = if typing.on_value {
                &mut typing.value
            } else {
                &mut typing.name
            };
            match edit_text(&mut active.input, &mut active.cursor, &key, |_| true) {
                FieldEvent::Edited => edit.error = None,
                FieldEvent::Submit => {
                    if !typing.on_value {
                        if typing.name.input.trim().is_empty() {
                            edit.error = Some("a name is required".to_string());
                        } else {
                            typing.on_value = true;
                        }
                        return AccountsKey::None;
                    }
                    let pair = (
                        typing.name.input.trim().to_string(),
                        typing.value.input.trim().to_string(),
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
                FieldEvent::Cancel | FieldEvent::Ignored => {}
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
        let count = edit.pairs.len();
        if edit.selected.jump_key(&key, count, self.page.get()) {
            return AccountsKey::None;
        }
        let removing = key.code == KeyCode::Delete
            || (key.code == KeyCode::Char('x') && typed_char(&key) == Some('x'));
        match key.code {
            KeyCode::Esc => {
                if edit.dirty() {
                    edit.discard_ask = true;
                } else {
                    self.back_to_list();
                }
            }
            KeyCode::Up | KeyCode::Char('k') => edit.selected.step(count, true),
            KeyCode::Down | KeyCode::Char('j') => edit.selected.step(count, false),
            KeyCode::Char('a') if typed_char(&key) == Some('a') => {
                edit.typing = Some(MapTyping {
                    index: None,
                    name: TextField::default(),
                    value: TextField::default(),
                    on_value: false,
                });
            }
            KeyCode::Char(c)
                if matches!(c, 'e' | ' ') && count > 0 && typed_char(&key) == Some(c) =>
            {
                let (name, value) = edit.pairs[edit.selected.get()].clone();
                edit.typing = Some(MapTyping {
                    index: Some(edit.selected.get()),
                    name: TextField::new(name),
                    value: TextField::new(value),
                    on_value: true,
                });
            }
            _ if removing && count > 0 => {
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

    pub(super) fn rename_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Rename { from, field } = &mut self.screen else {
            return AccountsKey::None;
        };
        match field.key(&key, |_| true) {
            FieldEvent::Cancel => self.back_to_list(),
            FieldEvent::Submit => {
                let (from, to) = (from.clone(), field.input.clone());
                if to == from {
                    self.back_to_list();
                    return AccountsKey::None;
                }
                if let Some(problem) = self.name_problem(&to) {
                    if let Screen::Rename { field, .. } = &mut self.screen {
                        field.error = Some(problem);
                    }
                    return AccountsKey::None;
                }
                self.screen = Screen::Confirm {
                    what: Confirm::Rename { to },
                    account: from,
                };
            }
            FieldEvent::Edited | FieldEvent::Ignored => {}
        }
        AccountsKey::None
    }

    pub(super) fn edit_body(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        let warn = Style::default().fg(theme.warning);
        let line = |text: String| Line::raw(clip(&text, width));
        let Screen::Edit(edit) = &self.screen else {
            return Vec::new();
        };
        let mut out = vec![line(format!("{} · {}", edit.account, edit.key))];
        out.push(line(format!(
            "{}: {}",
            edit.key,
            caret(&edit.field.input, edit.field.cursor)
        )));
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
        if let Some(error) = &edit.field.error {
            out.push(Line::styled(clip(error, width), warn));
        }
        out
    }

    pub(super) fn rename_body(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let warn = Style::default().fg(theme.warning);
        let line = |text: String| Line::raw(clip(&text, width));
        let Screen::Rename { from, field } = &self.screen else {
            return Vec::new();
        };
        let input = &field.input;
        let mut out = vec![
            line(format!("rename `{from}`")),
            line(format!("new name: {}", caret(input, field.cursor))),
        ];
        let problem = field.error.clone().or_else(|| {
            (!input.is_empty() && input != from)
                .then(|| self.name_problem(input))
                .flatten()
        });
        if let Some(problem) = problem {
            out.push(Line::styled(clip(&problem, width), warn));
        }
        out
    }
}
