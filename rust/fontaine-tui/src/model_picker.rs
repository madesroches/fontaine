//! The `/model` and `/guardian-model` overlay: models grouped under their account, the
//! recently used ones first, narrowed by a fuzzy filter typed into it.

use fontaine_sdk::core::config::AccountKind;
use fontaine_sdk::core::models::{AccountListing, ModelRef};
use fontaine_sdk::core::providers::RefusedModel;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use crate::picker::{self, ListCursor, MAX_ROWS};
use crate::text::clip;
use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerPurpose {
    Main,
    Guardian,
    /// An entry for a model role being edited on the roles screen, which stays open under it.
    RoleEntry,
}

/// What the human did with the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerKey {
    None,
    Close,
    /// Switch to `<account>/<model>`.
    Pick(PickerPurpose, String),
    /// The last row, `manage accounts…`, was chosen.
    ManageAccounts,
}

/// The label of the picker's last row.
const MANAGE_ROW: &str = "manage accounts…";

/// One account's models, or why they could not be listed.
pub struct Group {
    account: String,
    kind: AccountKind,
    models: Result<Vec<String>, String>,
    /// Rows the account listed but refuses, shown after its models and never selectable.
    refused: Vec<RefusedModel>,
}

impl Group {
    pub fn new(
        account: String,
        kind: AccountKind,
        models: Result<Vec<String>, String>,
        refused: Vec<RefusedModel>,
    ) -> Group {
        Group {
            account,
            kind,
            models,
            refused,
        }
    }
}

impl From<&AccountListing> for Group {
    fn from(listing: &AccountListing) -> Group {
        Group::new(
            listing.account.clone(),
            listing.kind,
            listing.models.clone(),
            listing.refused.clone(),
        )
    }
}

enum Row {
    Heading(String),
    Model {
        label: String,
        reference: String,
        current: bool,
    },
    Failed(String),
    Refused {
        label: String,
        reference: String,
        reason: String,
    },
}

pub struct ModelPicker {
    purpose: PickerPurpose,
    header: String,
    current: Option<ModelRef>,
    recent: Vec<ModelRef>,
    groups: Vec<Group>,
    query: String,
    /// Index into the visible model rows, with the manage row one past them.
    selected: ListCursor,
    /// Whether the last row opens `/accounts`.
    manage_accounts: bool,
    /// Role names an entry may be, each with the list it stands for; offered ahead of the
    /// accounts.
    roles: Vec<(String, String)>,
}

/// A case-insensitive subsequence match of `query` in `text`, scored higher for contiguous runs
/// and for matches that start the model id or follow a separator. `None` when it does not match.
pub(crate) fn fuzzy(query: &str, text: &str) -> Option<i32> {
    let mut wanted = query.chars().flat_map(char::to_lowercase).peekable();
    let mut score = 0;
    let mut previous: Option<char> = None;
    let mut run = false;
    for c in text.chars() {
        let lower = c.to_lowercase().next().unwrap_or(c);
        if wanted.peek() == Some(&lower) {
            wanted.next();
            score += 1;
            if run {
                score += 3;
            }
            if previous.is_none_or(|p| matches!(p, '/' | '-' | '_' | '.')) {
                score += 5;
            }
            run = true;
        } else {
            run = false;
        }
        previous = Some(c);
    }
    wanted.peek().is_none().then_some(score)
}

/// Whether the listed id `row` is the model `current` names; providers accept aliases such as
/// Ollama's bare name for its `:latest` tag.
fn is_current(kind: AccountKind, account: &str, row: &str, current: Option<&ModelRef>) -> bool {
    current.is_some_and(|c| {
        c.account == account && kind.provider().lists(&[row.to_string()], &c.model)
    })
}

impl ModelPicker {
    /// `header` is the line above the rows; `current` is marked wherever it appears.
    pub fn new(
        purpose: PickerPurpose,
        header: String,
        current: Option<ModelRef>,
        recent: Vec<ModelRef>,
        mut groups: Vec<Group>,
    ) -> ModelPicker {
        groups.sort_by(|a, b| a.account.cmp(&b.account));
        let mut picker = ModelPicker {
            purpose,
            header,
            current,
            recent,
            groups,
            query: String::new(),
            selected: ListCursor::default(),
            manage_accounts: false,
            roles: Vec::new(),
        };
        picker.selected = ListCursor::at(picker.current_index().unwrap_or(0));
        picker
    }

    /// Ends the list with a `manage accounts…` row that opens `/accounts`.
    pub fn with_manage_accounts(mut self) -> ModelPicker {
        self.manage_accounts = true;
        self
    }

    /// Offers `roles` (a name and the models it stands for each) in a `Roles` group ahead of the
    /// accounts. `$main` is one of the names when `main` is defined.
    pub fn with_roles(mut self, roles: Vec<(String, String)>) -> ModelPicker {
        self.roles = roles;
        self.selected = ListCursor::at(self.current_index().unwrap_or(0));
        self
    }

    /// Whether the manage row is on screen: it stays under a filter that it matches.
    fn shows_manage(&self) -> bool {
        self.manage_accounts && fuzzy(&self.query, MANAGE_ROW).is_some()
    }

    fn current_index(&self) -> Option<usize> {
        self.visible()
            .iter()
            .filter(|row| matches!(row, Row::Model { .. }))
            .position(|row| matches!(row, Row::Model { current: true, .. }))
    }

    pub fn purpose(&self) -> PickerPurpose {
        self.purpose
    }

    fn recent_rows(&self) -> Vec<(i32, Row)> {
        let mut out = Vec::new();
        for entry in &self.recent {
            let Some(group) = self.groups.iter().find(|g| g.account == entry.account) else {
                continue;
            };
            // A failed listing cannot vouch against the entry; the switch validates it anyway.
            if let Ok(models) = &group.models
                && !group.kind.provider().lists(models, &entry.model)
            {
                continue;
            }
            let reference = entry.to_string();
            let Some(score) = fuzzy(&self.query, &reference) else {
                continue;
            };
            let current = is_current(
                group.kind,
                &entry.account,
                &entry.model,
                self.current.as_ref(),
            );
            out.push((
                score,
                Row::Model {
                    label: reference.clone(),
                    reference,
                    current,
                },
            ));
        }
        out
    }

    fn visible(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let roles: Vec<Row> = self
            .roles
            .iter()
            .filter(|(name, _)| fuzzy(&self.query, name).is_some())
            .map(|(name, list)| Row::Model {
                label: format!("{name} — {list}"),
                reference: name.clone(),
                current: false,
            })
            .collect();
        if !roles.is_empty() {
            rows.push(Row::Heading("Roles".to_string()));
            rows.extend(roles);
        }
        let mut recent = self.recent_rows();
        recent.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        if !recent.is_empty() {
            rows.push(Row::Heading("Recent".to_string()));
            rows.extend(recent.into_iter().map(|(_, row)| row));
        }
        for group in &self.groups {
            match &group.models {
                Ok(models) => {
                    let mut hits: Vec<(i32, &String)> = models
                        .iter()
                        .filter_map(|model| {
                            fuzzy(&self.query, &format!("{}/{model}", group.account))
                                .map(|score| (score, model))
                        })
                        .collect();
                    let refused: Vec<&RefusedModel> = group
                        .refused
                        .iter()
                        .filter(|row| {
                            fuzzy(&self.query, &format!("{}/{}", group.account, row.id)).is_some()
                        })
                        .collect();
                    if hits.is_empty() && refused.is_empty() {
                        continue;
                    }
                    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                    rows.push(Row::Heading(group.account.clone()));
                    for (_, model) in hits {
                        rows.push(Row::Model {
                            label: model.clone(),
                            reference: format!("{}/{model}", group.account),
                            current: is_current(
                                group.kind,
                                &group.account,
                                model,
                                self.current.as_ref(),
                            ),
                        });
                    }
                    for row in refused {
                        rows.push(Row::Refused {
                            label: row.id.clone(),
                            reference: format!("{}/{}", group.account, row.id),
                            reason: row.reason.clone(),
                        });
                    }
                }
                Err(reason) => {
                    if fuzzy(&self.query, &group.account).is_some() {
                        rows.push(Row::Heading(group.account.clone()));
                        rows.push(Row::Failed(format!("could not list: {reason}")));
                    }
                }
            }
        }
        if let Some(typed) = self.typed_row(&rows) {
            rows.push(typed);
        }
        rows
    }

    /// For an entry picker, the filter text as a model of a configured account the listings do
    /// not show: an account whose listing failed, or a deployment name.
    fn typed_row(&self, rows: &[Row]) -> Option<Row> {
        if self.purpose != PickerPurpose::RoleEntry {
            return None;
        }
        let typed = self.query.trim();
        let reference = ModelRef::parse(typed)?;
        if !self.groups.iter().any(|g| g.account == reference.account) {
            return None;
        }
        let listed = rows
            .iter()
            .any(|row| matches!(row, Row::Model { reference: shown, .. } if shown == typed))
            || self.groups.iter().any(|g| {
                g.account == reference.account
                    && g.models
                        .as_ref()
                        .is_ok_and(|models| g.kind.provider().lists(models, &reference.model))
            });
        (!listed).then(|| Row::Model {
            label: format!("add `{typed}` as typed"),
            reference: typed.to_string(),
            current: false,
        })
    }

    fn model_count(rows: &[Row]) -> usize {
        rows.iter()
            .filter(|row| matches!(row, Row::Model { .. }))
            .count()
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> PickerKey {
        if key.kind == KeyEventKind::Release {
            return PickerKey::None;
        }
        match key.code {
            KeyCode::Esc => return PickerKey::Close,
            KeyCode::Enter => {
                // The current model is picked too: that is how a model given by `--model`, or
                // one the settings file no longer names, becomes the saved default.
                let rows = self.visible();
                if self.shows_manage() && self.selected.get() == Self::model_count(&rows) {
                    return PickerKey::ManageAccounts;
                }
                let mut picked = rows.into_iter().filter_map(|row| match row {
                    Row::Model { reference, .. } => Some(reference),
                    _ => None,
                });
                return match picked.nth(self.selected.get()) {
                    Some(reference) => PickerKey::Pick(self.purpose, reference),
                    None => PickerKey::None,
                };
            }
            KeyCode::Up | KeyCode::Down => {
                let n = Self::model_count(&self.visible()) + usize::from(self.shows_manage());
                self.selected.step(n, key.code == KeyCode::Up);
            }
            _ => {
                picker::edit_query(&mut self.query, &mut self.selected, &key);
            }
        }
        PickerKey::None
    }

    /// `max_rows` bounds the rows under the header (headings included), so a short terminal
    /// still shows the header and the selection.
    pub fn body(&self, width: usize, max_rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        self.body_as(width, max_rows, theme, false)
    }

    /// `qualified` labels each model row with its full `account/model` reference: a linear
    /// renderer has no group headings in view when a row is announced, and two accounts can
    /// list the same model name.
    pub fn body_as(
        &self,
        width: usize,
        max_rows: usize,
        theme: &Theme,
        qualified: bool,
    ) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let fit = |text: String| -> String { clip(&text, width) };
        let mut out = vec![Line::raw(fit(self.header.clone()))];
        let rows = self.visible();
        if rows.is_empty() && !self.shows_manage() {
            out.push(Line::styled(
                if self.query.is_empty() {
                    "no models to choose from".to_string()
                } else {
                    fit(format!("no model matches \"{}\"", self.query))
                },
                dim,
            ));
            return out;
        }
        let mut seen = 0;
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut selected_row = 0;
        let mut heading = None;
        let mut selected_heading = None;
        for (i, row) in rows.iter().enumerate() {
            match row {
                Row::Heading(name) => {
                    heading = Some(i);
                    lines.push(Line::styled(fit(name.clone()), bold.fg(theme.heading)));
                }
                Row::Failed(reason) => lines.push(Line::styled(fit(format!("  {reason}")), dim)),
                Row::Refused {
                    label,
                    reference,
                    reason,
                } => {
                    let name = if qualified { reference } else { label };
                    lines.push(Line::styled(
                        fit(format!("  {name} — unavailable: {reason}")),
                        dim,
                    ));
                }
                Row::Model {
                    label,
                    reference,
                    current,
                } => {
                    let chosen = seen == self.selected.get();
                    let mark = if *current { " (current)" } else { "" };
                    let style = if chosen {
                        selected_row = i;
                        selected_heading = heading;
                        bold.add_modifier(Modifier::REVERSED)
                    } else {
                        Style::default()
                    };
                    let name = if qualified { reference } else { label };
                    lines.push(Line::styled(fit(format!("  {name}{mark}")), style));
                    seen += 1;
                }
            }
        }
        if self.shows_manage() {
            let chosen = seen == self.selected.get();
            let style = if chosen {
                selected_row = lines.len();
                selected_heading = None;
                bold.add_modifier(Modifier::REVERSED)
            } else {
                dim
            };
            lines.push(Line::styled(fit(format!("  {MANAGE_ROW}")), style));
        }
        let window = max_rows.clamp(1, MAX_ROWS);
        let mut start = picker::window_start(selected_row, lines.len(), window);
        if lines.len() > window
            && let Some(h) = selected_heading
            && selected_row - h < window
        {
            start = start.min(h);
        }
        out.extend(lines.into_iter().skip(start).take(window));
        out
    }

    /// The filter as a prompt and what is typed, for a renderer that echoes typing instead of
    /// redrawing the footer.
    pub fn field(&self) -> (&'static str, String) {
        ("filter: ", self.query.clone())
    }

    pub fn footer(&self) -> Vec<Line<'static>> {
        let dim = Style::default().add_modifier(Modifier::DIM);
        vec![
            Line::raw(format!("filter: {}▏", self.query)),
            Line::styled(
                if self.purpose == PickerPurpose::RoleEntry {
                    "type to filter · ↑/↓ select · Enter add to the role · Esc back"
                } else {
                    "type to filter · ↑/↓ select · Enter switch · Esc cancel"
                },
                dim,
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn model(text: &str) -> ModelRef {
        ModelRef::parse(text).unwrap()
    }

    fn kind(name: &str) -> AccountKind {
        AccountKind::named(name)
    }

    fn ok(models: &[&str]) -> Result<Vec<String>, String> {
        Ok(models.iter().map(ToString::to_string).collect())
    }

    fn picker(recent: &[&str], groups: Vec<Group>) -> ModelPicker {
        ModelPicker::new(
            PickerPurpose::Main,
            "header".to_string(),
            Some(model("cloud/sonnet")),
            recent.iter().map(|r| model(r)).collect(),
            groups,
        )
    }

    fn two_accounts() -> Vec<Group> {
        vec![
            Group::new(
                "local".into(),
                kind("ollama"),
                ok(&["llama3:latest", "qwen3:4b"]),
                vec![],
            ),
            Group::new(
                "cloud".into(),
                kind("openai-compatible"),
                ok(&["haiku", "sonnet", "opus"]),
                vec![],
            ),
        ]
    }

    fn text(picker: &ModelPicker) -> Vec<String> {
        picker
            .body(80, MAX_ROWS, &Theme::default())
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    fn type_text(picker: &mut ModelPicker, query: &str) {
        for c in query.chars() {
            picker.handle_key(key(KeyCode::Char(c)));
        }
    }

    #[test]
    fn the_last_row_opens_the_accounts_and_follows_the_filter() {
        let mut p = picker(&[], two_accounts()).with_manage_accounts();
        let shown = text(&p);
        assert_eq!(
            shown.last().map(|l| l.trim()),
            Some("manage accounts…"),
            "{shown:?}"
        );
        let rows = ModelPicker::model_count(&p.visible());
        p.selected.set(rows);
        assert_eq!(p.handle_key(key(KeyCode::Enter)), PickerKey::ManageAccounts);
        // A filter the row does not match hides it.
        p.selected.set(0);
        type_text(&mut p, "sonnet");
        assert!(!text(&p).iter().any(|l| l.contains("manage accounts")));
        // A picker without it has no such row.
        let plain = picker(&[], two_accounts());
        assert!(!text(&plain).iter().any(|l| l.contains("manage accounts")));
    }

    #[test]
    fn fuzzy_matches_subsequences_case_insensitively() {
        assert!(fuzzy("", "anything").is_some());
        assert!(fuzzy("clso", "cloud/sonnet").is_some());
        assert!(fuzzy("CLOUD", "cloud/sonnet").is_some());
        assert!(fuzzy("sx", "cloud/sonnet").is_none());
        assert!(fuzzy("tt", "cloud/sonne").is_none());
    }

    #[test]
    fn fuzzy_ranks_runs_and_boundaries_higher() {
        let run = fuzzy("son", "cloud/sonnet").unwrap();
        let scattered = fuzzy("son", "sxoxn/zzzzzz").unwrap();
        assert!(run > scattered);
        let boundary = fuzzy("o", "a/opus").unwrap();
        let inside = fuzzy("o", "a/zoom").unwrap();
        assert!(boundary > inside);
    }

    #[test]
    fn filtering_keeps_the_headings_of_groups_with_matches() {
        let mut p = picker(&[], two_accounts());
        let all = text(&p);
        assert!(all.contains(&"cloud".to_string()));
        assert!(all.contains(&"local".to_string()));
        type_text(&mut p, "qwen");
        let rows = text(&p);
        assert!(rows.contains(&"local".to_string()), "{rows:?}");
        assert!(!rows.contains(&"cloud".to_string()), "{rows:?}");
        assert!(rows.contains(&"  qwen3:4b".to_string()), "{rows:?}");
    }

    #[test]
    fn matches_are_ordered_by_score() {
        let mut p = picker(&[], two_accounts());
        type_text(&mut p, "cloud/o");
        let rows = text(&p);
        let opus = rows.iter().position(|r| r == "  opus").unwrap();
        let sonnet = rows.iter().position(|r| r.starts_with("  sonnet"));
        assert!(sonnet.is_none_or(|s| opus < s), "{rows:?}");
    }

    #[test]
    fn a_failed_account_shows_its_reason_unless_the_query_excludes_it() {
        let mut groups = two_accounts();
        groups.push(Group::new(
            "broken".into(),
            kind("openai-compatible"),
            Err("500 boom".into()),
            vec![],
        ));
        let mut p = picker(&[], groups);
        let rows = text(&p);
        assert!(rows.contains(&"broken".to_string()), "{rows:?}");
        assert!(
            rows.contains(&"  could not list: 500 boom".to_string()),
            "{rows:?}"
        );
        type_text(&mut p, "brok");
        assert!(text(&p).contains(&"broken".to_string()));
        type_text(&mut p, "zzz");
        assert!(!text(&p).contains(&"broken".to_string()));
    }

    #[test]
    fn up_and_down_skip_headings_and_wrap() {
        let mut p = ModelPicker::new(
            PickerPurpose::Main,
            "header".to_string(),
            None,
            vec![],
            two_accounts(),
        );
        // cloud: haiku, sonnet, opus; local: llama3:latest, qwen3:4b
        let pick = |p: &mut ModelPicker| match p.handle_key(key(KeyCode::Enter)) {
            PickerKey::Pick(_, r) => r,
            other => panic!("{other:?}"),
        };
        assert_eq!(pick(&mut p), "cloud/haiku");
        p.handle_key(key(KeyCode::Up));
        assert_eq!(pick(&mut p), "local/qwen3:4b");
        p.handle_key(key(KeyCode::Down));
        assert_eq!(pick(&mut p), "cloud/haiku");
        for _ in 0..3 {
            p.handle_key(key(KeyCode::Down));
        }
        assert_eq!(pick(&mut p), "local/llama3:latest");
    }

    #[test]
    fn editing_the_query_selects_the_first_match() {
        let mut p = picker(&[], two_accounts());
        p.handle_key(key(KeyCode::Down));
        p.handle_key(key(KeyCode::Down));
        type_text(&mut p, "o");
        let PickerKey::Pick(_, first) = p.handle_key(key(KeyCode::Enter)) else {
            panic!("a match is selected");
        };
        let rows = text(&p);
        let first_model = rows.iter().find(|r| r.starts_with("  ")).unwrap();
        assert!(first.ends_with(first_model.trim().trim_end_matches(" (current)")));
        p.handle_key(key(KeyCode::Down));
        p.handle_key(key(KeyCode::Backspace));
        let PickerKey::Pick(_, again) = p.handle_key(key(KeyCode::Enter)) else {
            panic!("a match is selected");
        };
        assert_eq!(again, "cloud/haiku");
    }

    #[test]
    fn enter_picks_the_full_reference_and_nothing_when_nothing_matches() {
        let mut p = picker(&[], two_accounts());
        type_text(&mut p, "qwen");
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            PickerKey::Pick(PickerPurpose::Main, "local/qwen3:4b".into())
        );
        type_text(&mut p, "zzz");
        assert_eq!(p.handle_key(key(KeyCode::Enter)), PickerKey::None);
        assert!(
            text(&p).iter().any(|l| l == "no model matches \"qwenzzz\""),
            "{:?}",
            text(&p)
        );
    }

    #[test]
    fn escape_closes_and_jkq_are_typed() {
        let mut p = picker(&[], two_accounts());
        assert_eq!(p.handle_key(key(KeyCode::Char('j'))), PickerKey::None);
        assert_eq!(p.handle_key(key(KeyCode::Char('q'))), PickerKey::None);
        assert_eq!(p.query, "jq");
        assert_eq!(p.handle_key(key(KeyCode::Esc)), PickerKey::Close);
    }

    #[test]
    fn control_and_alt_characters_are_not_typed_but_shift_is() {
        let mut p = picker(&[], two_accounts());
        p.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        p.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
        p.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT));
        assert_eq!(p.query, "X");
    }

    #[test]
    fn the_current_model_is_marked_in_recent_and_in_its_group() {
        let p = picker(&["cloud/sonnet", "cloud/haiku"], two_accounts());
        let rows = text(&p);
        assert_eq!(rows[1], "Recent");
        assert_eq!(rows[2], "  cloud/sonnet (current)");
        assert_eq!(rows[3], "  cloud/haiku");
        assert!(rows.contains(&"  sonnet (current)".to_string()), "{rows:?}");
    }

    #[test]
    fn a_bare_ollama_name_matches_its_latest_tag() {
        let p = ModelPicker::new(
            PickerPurpose::Main,
            "h".into(),
            Some(model("local/llama3")),
            vec![model("local/llama3")],
            two_accounts(),
        );
        let rows = text(&p);
        assert!(
            rows.contains(&"  local/llama3 (current)".to_string()),
            "{rows:?}"
        );
        assert!(
            rows.contains(&"  llama3:latest (current)".to_string()),
            "{rows:?}"
        );
    }

    #[test]
    fn recent_drops_models_no_longer_offered_but_keeps_those_of_failed_accounts() {
        let mut groups = two_accounts();
        groups.push(Group::new(
            "broken".into(),
            kind("openai-compatible"),
            Err("down".into()),
            vec![],
        ));
        let p = picker(
            &["cloud/gone", "broken/x", "removed/y", "cloud/opus"],
            groups,
        );
        let rows = text(&p);
        assert!(rows.contains(&"  broken/x".to_string()), "{rows:?}");
        assert!(rows.contains(&"  cloud/opus".to_string()), "{rows:?}");
        assert!(!rows.iter().any(|r| r.contains("gone")), "{rows:?}");
        assert!(!rows.iter().any(|r| r.contains("removed")), "{rows:?}");
    }

    #[test]
    fn guardian_recent_drops_models_the_listing_no_longer_offers() {
        let listing = vec![Group::new(
            "cloud".into(),
            kind("openai-compatible"),
            ok(&["judge-b"]),
            vec![],
        )];
        let p = ModelPicker::new(
            PickerPurpose::Guardian,
            "h".into(),
            None,
            vec![model("cloud/judge-a"), model("cloud/judge-b")],
            listing,
        );
        let rows = text(&p);
        assert!(rows.contains(&"  cloud/judge-b".to_string()), "{rows:?}");
        assert!(!rows.iter().any(|r| r.contains("judge-a")), "{rows:?}");
    }

    #[test]
    fn the_window_follows_the_selection_in_a_long_list() {
        let models: Vec<String> = (0..60).map(|i| format!("m{i:02}")).collect();
        let group = Group::new("big".into(), kind("openai-compatible"), Ok(models), vec![]);
        let mut p = picker(&[], vec![group]);
        let rows = p.body(80, MAX_ROWS, &Theme::default());
        assert_eq!(rows.len(), 1 + MAX_ROWS);
        assert_eq!(text(&p)[1], "big");
        for _ in 0..40 {
            p.handle_key(key(KeyCode::Down));
        }
        let rows = text(&p);
        assert_eq!(rows.len(), 1 + MAX_ROWS);
        assert!(rows.contains(&"  m40".to_string()), "{rows:?}");
        p.handle_key(key(KeyCode::Up));
        p.handle_key(key(KeyCode::Up));
        assert!(text(&p).contains(&"  m38".to_string()));
        // Wrapping to the last model scrolls to the end.
        let mut p = picker(
            &[],
            vec![Group::new(
                "big".into(),
                kind("openai-compatible"),
                Ok((0..60).map(|i| format!("m{i:02}")).collect()),
                vec![],
            )],
        );
        p.handle_key(key(KeyCode::Up));
        assert!(text(&p).contains(&"  m59".to_string()));
    }

    #[test]
    fn a_short_terminal_keeps_the_header_and_selection() {
        let group = Group::new(
            "big".into(),
            kind("openai-compatible"),
            Ok((0..60).map(|i| format!("m{i:02}")).collect()),
            vec![],
        );
        let mut p = picker(&[], vec![group]);
        for _ in 0..30 {
            p.handle_key(key(KeyCode::Down));
        }
        let rows: Vec<String> = p
            .body(80, 3, &Theme::default())
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], "header");
        assert!(rows.contains(&"  m30".to_string()), "{rows:?}");
    }

    #[test]
    fn open_preselects_the_current_model_and_enter_picks_it() {
        let mut p = picker(&[], two_accounts());
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            PickerKey::Pick(PickerPurpose::Main, "cloud/sonnet".into())
        );
    }

    fn with_refused() -> Vec<Group> {
        vec![Group::new(
            "claude".into(),
            kind("claude-subscription"),
            ok(&["haiku", "sonnet"]),
            vec![RefusedModel {
                id: "future".into(),
                reason: "no listed family".into(),
            }],
        )]
    }

    #[test]
    fn a_refused_row_is_drawn_with_its_reason_after_the_models() {
        let p = picker(&[], with_refused());
        assert_eq!(
            text(&p),
            [
                "header",
                "claude",
                "  haiku",
                "  sonnet",
                "  future — unavailable: no listed family"
            ]
        );
        let qualified: Vec<String> = p
            .body_as(80, MAX_ROWS, &Theme::default(), true)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(
            qualified[4],
            "  claude/future — unavailable: no listed family"
        );
    }

    #[test]
    fn a_refused_row_is_never_selected() {
        let mut p = picker(&[], with_refused());
        let pick = |p: &mut ModelPicker| match p.handle_key(key(KeyCode::Enter)) {
            PickerKey::Pick(_, r) => r,
            other => panic!("{other:?}"),
        };
        assert_eq!(pick(&mut p), "claude/haiku");
        p.handle_key(key(KeyCode::Down));
        assert_eq!(pick(&mut p), "claude/sonnet");
        p.handle_key(key(KeyCode::Down));
        assert_eq!(pick(&mut p), "claude/haiku");
        p.handle_key(key(KeyCode::Up));
        assert_eq!(pick(&mut p), "claude/sonnet");
        type_text(&mut p, "future");
        assert_eq!(p.handle_key(key(KeyCode::Enter)), PickerKey::None);
    }

    #[test]
    fn a_refused_row_follows_the_filter_and_keeps_a_heading_when_alone() {
        let mut p = picker(&[], with_refused());
        type_text(&mut p, "futu");
        let rows = text(&p);
        assert_eq!(
            rows,
            [
                "header",
                "claude",
                "  future — unavailable: no listed family"
            ]
        );
        type_text(&mut p, "zzz");
        assert!(!text(&p).iter().any(|r| r.contains("future")));
        let mut p = picker(&[], with_refused());
        type_text(&mut p, "haik");
        assert!(!text(&p).iter().any(|r| r.contains("future")));
    }

    #[test]
    fn the_footer_shows_the_filter() {
        let mut p = picker(&[], two_accounts());
        type_text(&mut p, "ab");
        let footer: String = p.footer()[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(footer, "filter: ab▏");
    }

    fn entry_picker(roles: Vec<(String, String)>) -> ModelPicker {
        ModelPicker::new(
            PickerPurpose::RoleEntry,
            "entry".to_string(),
            None,
            vec![],
            two_accounts(),
        )
        .with_roles(roles)
    }

    #[test]
    fn roles_lead_the_list_and_main_is_offered_only_when_passed() {
        let roles = vec![
            ("$main".to_string(), "cloud/opus".to_string()),
            ("fast".to_string(), "cloud/haiku".to_string()),
        ];
        let p = entry_picker(roles);
        let shown = text(&p);
        assert_eq!(shown[1].trim(), "Roles", "{shown:?}");
        assert!(shown[2].contains("$main — cloud/opus"), "{shown:?}");
        assert!(shown[3].contains("fast — cloud/haiku"), "{shown:?}");
        let without = entry_picker(vec![("fast".to_string(), "cloud/haiku".to_string())]);
        assert!(!text(&without).iter().any(|l| l.contains("$main")));
        let mut p = entry_picker(vec![("fast".to_string(), "cloud/haiku".to_string())]);
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            PickerKey::Pick(PickerPurpose::RoleEntry, "fast".to_string())
        );
    }

    #[test]
    fn a_model_the_listing_lacks_is_offered_as_typed_for_a_configured_account_only() {
        let mut p = entry_picker(vec![]);
        type_text(&mut p, "cloud/deployment-7");
        let shown = text(&p);
        assert!(
            shown
                .iter()
                .any(|l| l.contains("add `cloud/deployment-7` as typed")),
            "{shown:?}"
        );
        assert_eq!(
            p.handle_key(key(KeyCode::Enter)),
            PickerKey::Pick(PickerPurpose::RoleEntry, "cloud/deployment-7".to_string())
        );
        let mut listed = entry_picker(vec![]);
        type_text(&mut listed, "cloud/sonnet");
        assert!(!text(&listed).iter().any(|l| l.contains("as typed")));
        let mut unknown = entry_picker(vec![]);
        type_text(&mut unknown, "nowhere/x");
        assert!(!text(&unknown).iter().any(|l| l.contains("as typed")));
        let mut main = picker(&[], two_accounts());
        type_text(&mut main, "cloud/deployment-7");
        assert!(!text(&main).iter().any(|l| l.contains("as typed")));
    }
}
