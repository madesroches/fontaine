use fontaine_sdk::core::account_fields::Group;
use fontaine_sdk::core::accounts::DefinedIn;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::{AccountsScreen, Focus, LIST_COLUMNS};
use crate::text::clip;
use crate::theme::Theme;

fn age(secs: u64) -> String {
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", secs / 60),
        _ => format!("{}h ago", secs / 3600),
    }
}

impl AccountsScreen {
    /// The list on the left and the selected account's detail on the right.
    pub(super) fn wide_body(
        &self,
        width: usize,
        max_rows: usize,
        theme: &Theme,
    ) -> Vec<Line<'static>> {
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
    pub(super) fn detail_body(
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

    pub(super) fn list_body(
        &self,
        width: usize,
        max_rows: usize,
        theme: &Theme,
    ) -> Vec<Line<'static>> {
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
}
