use fontaine_sdk::core::accounts::{self, BaseUrlPolicy, NewAccount};
use fontaine_sdk::tools::error_chain::chain;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::{AccountsKey, AccountsScreen, Screen, window};
use crate::picker::ListCursor;
use crate::text::clip;
use crate::text_field::{FieldEvent, TextField, caret};
use crate::theme::Theme;

impl AccountsScreen {
    pub(super) fn start_add(&mut self) -> AccountsKey {
        self.screen = Screen::Kind {
            selected: ListCursor::default(),
        };
        AccountsKey::None
    }

    pub(super) fn kind_key(&mut self, key: KeyEvent) -> AccountsKey {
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
                    field: TextField::default(),
                };
            }
            _ => {}
        }
        AccountsKey::None
    }

    pub(super) fn name_problem(&self, name: &str) -> Option<String> {
        accounts::check_name_in(name, &|taken| self.rows.iter().any(|r| r.name == taken))
            .err()
            .map(|e| chain(&e))
    }

    pub(super) fn name_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::Name { kind, field } = &mut self.screen else {
            return AccountsKey::None;
        };
        let kind = *kind;
        match field.key(&key, |_| true) {
            FieldEvent::Cancel => self.back_to_list(),
            FieldEvent::Submit => {
                let name = field.input.clone();
                if let Some(problem) = self.name_problem(&name) {
                    if let Screen::Name { field, .. } = &mut self.screen {
                        field.error = Some(problem);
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
                    field: TextField::default(),
                };
            }
            FieldEvent::Edited | FieldEvent::Ignored => {}
        }
        AccountsKey::None
    }

    pub(super) fn base_url_key(&mut self, key: KeyEvent) -> AccountsKey {
        let Screen::BaseUrl { kind, name, field } = &mut self.screen else {
            return AccountsKey::None;
        };
        match field.key(&key, |_| true) {
            FieldEvent::Cancel => self.back_to_list(),
            FieldEvent::Submit => {
                let url = field.input.trim();
                if url.is_empty() {
                    if kind.provider().base_url_policy() == BaseUrlPolicy::Required {
                        field.error = Some("a base URL is required for this kind".to_string());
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
            FieldEvent::Edited | FieldEvent::Ignored => {}
        }
        AccountsKey::None
    }

    /// The kind, name and base URL screens of the add flow.
    pub(super) fn add_body(
        &self,
        width: usize,
        max_rows: usize,
        theme: &Theme,
    ) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let warn = Style::default().fg(theme.warning);
        let line = |text: String| Line::raw(clip(&text, width));
        match &self.screen {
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
            Screen::Name { kind, field } => {
                let input = &field.input;
                let mut out = vec![
                    line(format!("new {} account", kind.as_str())),
                    line(format!("name: {}", caret(input, field.cursor))),
                ];
                let problem = field.error.clone().or_else(|| {
                    (!input.is_empty())
                        .then(|| self.name_problem(input))
                        .flatten()
                });
                if let Some(problem) = problem {
                    out.push(Line::styled(clip(&problem, width), warn));
                }
                out
            }
            Screen::BaseUrl { kind, name, field } => {
                let (input, error) = (&field.input, &field.error);
                let required = kind.provider().base_url_policy() == BaseUrlPolicy::Required;
                let mut out = vec![
                    line(format!("account `{name}` ({})", kind.as_str())),
                    line(format!("base URL: {}", caret(input, field.cursor))),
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
            _ => Vec::new(),
        }
    }
}
