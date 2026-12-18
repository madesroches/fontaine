//! The `/rewind` overlay: the prompts of this conversation, newest at the bottom, then what to put
//! back, then for a code restore the files it would touch. It is pure state: the host loads the
//! plan for a prompt the human picks and acts on the result.

use fontaine_sdk::core::checkpoint::{PlannedFile, RewindPlan, RewindWhat, TurnSummary};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

use crate::overlay_view::{ConfirmView, ListRow, ListView, OverlayView, OverlayWidget};
use crate::picker::ListCursor;

const SHELL_CAVEAT: &str = "changes made through the shell, `!` commands or MCP tools are not tracked and stay as they are";

/// What the human did with the overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindKey {
    None,
    Close,
    /// The human picked a prompt; the host answers with [`RewindPicker::offer`].
    Select(u64),
    /// The human confirmed an action.
    Run {
        plan: RewindPlan,
        what: RewindWhat,
        overwrite_changed: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Both,
    Conversation,
    Code,
    NeverMind,
}

const CHOICES: [(Choice, &str); 4] = [
    (Choice::Both, "Restore code and conversation"),
    (Choice::Conversation, "Restore conversation"),
    (Choice::Code, "Restore code"),
    (Choice::NeverMind, "Never mind"),
];

#[derive(Clone, Debug)]
enum Stage {
    Turns,
    Menu {
        plan: RewindPlan,
        selected: ListCursor,
    },
    Confirm {
        plan: RewindPlan,
        what: RewindWhat,
        selected: ListCursor,
    },
}

pub struct RewindPicker {
    turns: Vec<TurnSummary>,
    /// Index into `turns`.
    selected: ListCursor,
    stage: Stage,
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string()
}

impl RewindPicker {
    /// `turns` are the prompts a rewind may go back to, oldest first.
    pub fn new(turns: Vec<TurnSummary>) -> RewindPicker {
        RewindPicker {
            selected: ListCursor::at(turns.len().saturating_sub(1)),
            turns,
            stage: Stage::Turns,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    /// The host's answer to [`RewindKey::Select`]: what the prompt's rewind would do.
    pub fn offer(&mut self, plan: RewindPlan) {
        self.stage = Stage::Menu {
            plan,
            selected: ListCursor::default(),
        };
    }

    /// The options of the confirmation: with files changed since, the human chooses whether
    /// they are overwritten.
    fn confirm_options(plan: &RewindPlan) -> Vec<(&'static str, Option<bool>)> {
        if plan.changed_since().next().is_some() {
            vec![
                ("Restore, overwriting the files changed since", Some(true)),
                ("Restore, keeping the files changed since", Some(false)),
                ("Cancel", None),
            ]
        } else {
            vec![("Restore", Some(false)), ("Cancel", None)]
        }
    }
}

impl OverlayWidget for RewindPicker {
    type Key = RewindKey;

    fn handle_key(&mut self, key: KeyEvent) -> RewindKey {
        if key.kind == KeyEventKind::Release {
            return RewindKey::None;
        }
        let up = match key.code {
            KeyCode::Up => Some(true),
            KeyCode::Down => Some(false),
            _ => None,
        };
        match &mut self.stage {
            Stage::Turns => match key.code {
                KeyCode::Esc => return RewindKey::Close,
                KeyCode::Enter => {
                    if let Some(turn) = self.turns.get(self.selected.get()) {
                        return RewindKey::Select(turn.turn);
                    }
                }
                _ => {
                    if let Some(up) = up {
                        self.selected.step(self.turns.len(), up);
                    }
                }
            },
            Stage::Menu { plan, selected } => match key.code {
                KeyCode::Esc => self.stage = Stage::Turns,
                KeyCode::Enter => {
                    let plan = plan.clone();
                    match CHOICES[selected.get()].0 {
                        Choice::NeverMind => return RewindKey::Close,
                        Choice::Conversation => {
                            return RewindKey::Run {
                                plan,
                                what: RewindWhat::Conversation,
                                overwrite_changed: false,
                            };
                        }
                        Choice::Both => {
                            self.stage = Stage::Confirm {
                                plan,
                                what: RewindWhat::Both,
                                selected: ListCursor::default(),
                            }
                        }
                        Choice::Code => {
                            self.stage = Stage::Confirm {
                                plan,
                                what: RewindWhat::Code,
                                selected: ListCursor::default(),
                            }
                        }
                    }
                }
                _ => {
                    if let Some(up) = up {
                        selected.step(CHOICES.len(), up);
                    }
                }
            },
            Stage::Confirm {
                plan,
                what,
                selected,
            } => {
                let options = Self::confirm_options(plan);
                match key.code {
                    KeyCode::Esc => {
                        let plan = plan.clone();
                        self.stage = Stage::Menu {
                            plan,
                            selected: ListCursor::default(),
                        };
                    }
                    KeyCode::Enter => match options[selected.get()].1 {
                        None => return RewindKey::Close,
                        Some(overwrite_changed) => {
                            return RewindKey::Run {
                                plan: plan.clone(),
                                what: *what,
                                overwrite_changed,
                            };
                        }
                    },
                    _ => {
                        if let Some(up) = up {
                            selected.step(options.len(), up);
                        }
                    }
                }
            }
        }
        RewindKey::None
    }

    fn view_model(&self) -> OverlayView {
        match &self.stage {
            Stage::Turns => OverlayView::List(ListView {
                header: "rewind to the start of a prompt".to_string(),
                filter: None,
                rows: self
                    .turns
                    .iter()
                    .map(|turn| ListRow::Item {
                        label: first_line(&turn.prompt),
                        plain: None,
                        trailing: Some(match turn.files {
                            0 => "(no files)".to_string(),
                            1 => "(1 file)".to_string(),
                            n => format!("({n} files)"),
                        }),
                        marker: None,
                        current: false,
                        dim: false,
                    })
                    .collect(),
                selected: (!self.turns.is_empty()).then_some(self.selected.get()),
                empty: Some("no prompt to rewind to yet".to_string()),
                keys: "↑/↓ select · Enter choose · Esc cancel".to_string(),
            }),
            Stage::Menu { plan, selected } => OverlayView::Confirm(ConfirmView {
                header: format!("rewind to: {}", first_line(&plan.prompt)),
                notice: None,
                head: Vec::new(),
                tail: Vec::new(),
                options: CHOICES
                    .iter()
                    .map(|(_, label)| (*label).to_string())
                    .collect(),
                selected: selected.get(),
                keys: "↑/↓ select · Enter confirm · Esc back".to_string(),
            }),
            Stage::Confirm {
                plan,
                what,
                selected,
            } => OverlayView::Confirm(ConfirmView {
                header: format!("rewind to: {}", first_line(&plan.prompt)),
                notice: (*what == RewindWhat::Both)
                    .then(|| "the conversation goes back to that prompt too".to_string()),
                head: plan_lines(plan),
                tail: vec![ListRow::Note {
                    text: SHELL_CAVEAT.to_string(),
                    dim: true,
                }],
                options: Self::confirm_options(plan)
                    .iter()
                    .map(|(label, _)| (*label).to_string())
                    .collect(),
                selected: selected.get(),
                keys: "↑/↓ select · Enter confirm · Esc back".to_string(),
            }),
        }
    }
}

fn plan_lines(plan: &RewindPlan) -> Vec<ListRow> {
    let mut out = Vec::new();
    let mut group = |title: &str, files: Vec<String>| {
        if files.is_empty() {
            return;
        }
        out.push(ListRow::Note {
            text: format!("{title} ({}):", files.len()),
            dim: false,
        });
        for file in files {
            out.push(ListRow::Note {
                text: format!("    {file}"),
                dim: true,
            });
        }
    };
    let shown = |f: &PlannedFile| f.path.display().to_string();
    group("files restored", plan.to_restore().map(shown).collect());
    group(
        "files deleted (the turn created them)",
        plan.to_delete().map(shown).collect(),
    );
    group(
        "changed since Fontaine last wrote them",
        plan.changed_since().map(shown).collect(),
    );
    group(
        "not restorable",
        plan.not_restorable()
            .map(|(path, why)| format!("{} ({why})", path.display()))
            .collect(),
    );
    if plan.files.is_empty() {
        out.push(ListRow::Note {
            text: "no file was changed by tracked edits".to_string(),
            dim: true,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use fontaine_sdk::core::checkpoint::{ContentHash, Step};
    use ratatui::crossterm::event::KeyModifiers;

    use super::*;
    use crate::overlay_view::render;
    use crate::theme::Theme;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn turns() -> Vec<TurnSummary> {
        ["first", "second", "third"]
            .iter()
            .enumerate()
            .map(|(i, p)| TurnSummary {
                turn: i as u64 + 1,
                prompt: (*p).to_string(),
                files: i,
            })
            .collect()
    }

    fn plan(turn: u64, changed: bool) -> RewindPlan {
        RewindPlan {
            turn,
            prompt: "second".into(),
            conv_n: 4,
            user_messages_before: 1,
            files: vec![PlannedFile {
                path: PathBuf::from("/w/a.txt"),
                step: Step::Delete,
                changed_since: changed,
            }],
        }
    }

    fn text(picker: &RewindPicker) -> String {
        render(&picker.view_model(), 80, 14, &Theme::default(), false)
            .0
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_newest_prompt_starts_selected_and_enter_selects_it() {
        let mut picker = RewindPicker::new(turns());
        assert_eq!(picker.handle_key(key(KeyCode::Enter)), RewindKey::Select(3));
        picker.handle_key(key(KeyCode::Up));
        assert_eq!(picker.handle_key(key(KeyCode::Enter)), RewindKey::Select(2));
    }

    #[test]
    fn rows_show_the_prompt_and_its_file_count() {
        let picker = RewindPicker::new(turns());
        let shown = text(&picker);
        assert!(shown.contains("first  (no files)"), "{shown}");
        assert!(shown.contains("second  (1 file)"), "{shown}");
        assert!(shown.contains("third  (2 files)"), "{shown}");
    }

    #[test]
    fn escape_closes_from_the_list_and_steps_back_from_the_menu() {
        let mut picker = RewindPicker::new(turns());
        picker.offer(plan(2, false));
        assert_eq!(picker.handle_key(key(KeyCode::Esc)), RewindKey::None);
        assert_eq!(picker.handle_key(key(KeyCode::Esc)), RewindKey::Close);
    }

    #[test]
    fn a_conversation_restore_runs_without_a_confirmation() {
        let mut picker = RewindPicker::new(turns());
        picker.offer(plan(2, false));
        picker.handle_key(key(KeyCode::Down));
        match picker.handle_key(key(KeyCode::Enter)) {
            RewindKey::Run { what, plan, .. } => {
                assert_eq!(what, RewindWhat::Conversation);
                assert_eq!(plan.turn, 2);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_code_restore_shows_the_plan_first() {
        let mut picker = RewindPicker::new(turns());
        picker.offer(plan(2, false));
        picker.handle_key(key(KeyCode::Down));
        picker.handle_key(key(KeyCode::Down));
        assert_eq!(picker.handle_key(key(KeyCode::Enter)), RewindKey::None);
        let shown = text(&picker);
        assert!(shown.contains("files deleted"), "{shown}");
        assert!(shown.contains("/w/a.txt"), "{shown}");
        assert!(shown.contains("not tracked"), "{shown}");
        assert!(matches!(
            picker.handle_key(key(KeyCode::Enter)),
            RewindKey::Run {
                what: RewindWhat::Code,
                overwrite_changed: false,
                ..
            }
        ));
    }

    #[test]
    fn files_changed_since_need_a_choice_of_whether_to_overwrite() {
        let mut picker = RewindPicker::new(turns());
        picker.offer(plan(2, true));
        picker.handle_key(key(KeyCode::Enter));
        let shown = text(&picker);
        assert!(
            shown.contains("changed since Fontaine last wrote them"),
            "{shown}"
        );
        assert!(matches!(
            picker.handle_key(key(KeyCode::Enter)),
            RewindKey::Run {
                what: RewindWhat::Both,
                overwrite_changed: true,
                ..
            }
        ));
        let mut picker = RewindPicker::new(turns());
        picker.offer(plan(2, true));
        picker.handle_key(key(KeyCode::Enter));
        picker.handle_key(key(KeyCode::Down));
        assert!(matches!(
            picker.handle_key(key(KeyCode::Enter)),
            RewindKey::Run {
                overwrite_changed: false,
                ..
            }
        ));
    }

    #[test]
    fn never_mind_closes() {
        let mut picker = RewindPicker::new(turns());
        picker.offer(plan(2, false));
        for _ in 0..3 {
            picker.handle_key(key(KeyCode::Down));
        }
        assert_eq!(picker.handle_key(key(KeyCode::Enter)), RewindKey::Close);
    }

    #[test]
    fn restore_steps_name_their_files() {
        let hash: ContentHash = serde_json::from_str(&format!("\"{}\"", "a".repeat(64))).unwrap();
        let plan = RewindPlan {
            files: vec![PlannedFile {
                path: PathBuf::from("/w/b.txt"),
                step: Step::Restore {
                    hash,
                    unix_mode: None,
                },
                changed_since: false,
            }],
            ..plan(1, false)
        };
        let lines = plan_lines(&plan);
        assert!(
            matches!(&lines[0], ListRow::Note { text, .. } if text.starts_with("files restored (1)")),
            "{lines:?}"
        );
    }
}
