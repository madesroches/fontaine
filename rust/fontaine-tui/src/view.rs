//! Draws the interface into a frame.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::agent_list::ListRow;
use crate::agents_panel::row_label;
use crate::app::App;
use crate::dialogs::{Dialog, DialogKind};
use crate::input::{InputBuffer, PendingMedia, wrap};
use crate::model_picker::PickerPurpose;
use crate::notify::PromptKind;
use crate::overlay_view;
use crate::overlays::Layer;
use crate::text::clip;
use crate::transcript::link_style;
use crate::{spinner, statusbar, welcome};
use fontaine_sdk::core::keybindings::TuiAction;

const MAX_INPUT_ROWS: usize = 6;
const MAX_MENU_ROWS: usize = 8;

/// The wrapped rows of the message box and where the cursor sits in them.
struct InputView {
    rows: Vec<String>,
    cursor: (usize, usize),
    /// Rows the attachment chips take above the typed text, 0 or 1.
    chip_rows: usize,
}

fn chip_label(attachment: &crate::input::PendingAttachment) -> String {
    let kind = match &attachment.media {
        PendingMedia::Image(media) => format!("{media:?}").to_uppercase(),
        PendingMedia::Pdf => "PDF".to_string(),
    };
    format!(
        "[{kind} {} · {}]",
        attachment.label,
        fontaine_sdk::tools::notebook::human_size(attachment.size)
    )
}

/// The chips row above the typed text: one `[PNG name · size]` per attachment, cut to the
/// width when they do not all fit.
fn chip_row(attachments: &[crate::input::PendingAttachment], width: usize) -> Option<String> {
    if attachments.is_empty() {
        return None;
    }
    let row: String = attachments
        .iter()
        .map(chip_label)
        .collect::<Vec<_>>()
        .join(" ");
    Some(clip(&row, width))
}

fn input_view(buffer: &InputBuffer, width: usize) -> InputView {
    let width = width.max(1);
    let (cursor_line, cursor_col) = buffer.cursor_position();
    let mut rows = Vec::new();
    let mut cursor_row = 0;
    for (i, line) in buffer.lines().iter().enumerate() {
        if i == cursor_line {
            cursor_row = rows.len() + cursor_col / width;
        }
        rows.extend(wrap(line, width));
    }
    // A cursor at the end of a full row sits on the row after it.
    while rows.len() < cursor_row + 1 {
        rows.push(String::new());
    }
    let first = (cursor_row + 1).saturating_sub(MAX_INPUT_ROWS);
    let visible: Vec<String> = rows.into_iter().skip(first).take(MAX_INPUT_ROWS).collect();
    let chip_rows = usize::from(chip_row(buffer.attachments(), width).is_some());
    InputView {
        rows: visible,
        cursor: (cursor_col % width, cursor_row - first + chip_rows),
        chip_rows,
    }
}

/// The rows of the live area that are not transcript: overlay, queue, task list, message box and
/// status line. Unclamped, since the caller budgets the transcript against what is left of the
/// screen.
pub fn chrome(app: &App, width: u16, max_height: u16) -> usize {
    let inner_width = usize::from(width.saturating_sub(2)).max(1);
    let Overlay {
        body,
        footer,
        approval,
        ..
    } = overlay(app, inner_width, max_height, false);
    let overlay_rows = if body.is_empty() {
        0
    } else {
        shown_body_rows(body.len(), footer.len(), approval, max_height) + footer.len() + 2
    };
    let overlay_rows = overlay_rows + queued_lines(app, inner_width).len();
    let spinner_rows = spinner::lines(app, usize::from(width).max(1)).len();
    let input_view = input_view(&app.input, inner_width);
    let input_rows = input_view.rows.len() + input_view.chip_rows + 2;
    let queued_rows = queued_lines(app, inner_width).len();
    let list_rows = agent_list_lines(
        app,
        usize::from(width).max(1),
        max_height,
        input_rows,
        queued_rows + spinner_rows,
    )
    .len();
    let overlay_rows = overlay_rows
        + todo_lines(
            app,
            usize::from(width).max(1),
            max_height,
            input_rows,
            queued_rows + spinner_rows,
            list_rows,
        )
        .len();
    overlay_rows + spinner_rows + input_rows + 1 + list_rows
}

/// The rows the live area needs for the next frame, at most `max_height`.
pub fn height(app: &App, width: u16, max_height: u16) -> u16 {
    let columns = usize::from(width).max(1);
    let live = app
        .shown()
        .live_lines_with(columns, &app.theme, &|entry| app.live_tail(entry, columns))
        .len();
    let chrome_rows = chrome(app, width, max_height);
    let extra = if welcome::visible(app) {
        let available = usize::from(max_height)
            .saturating_sub(chrome_rows)
            .saturating_sub(live);
        welcome::reserved(columns, available)
    } else {
        0
    };
    let total = live + chrome_rows + extra;
    u16::try_from(total).unwrap_or(u16::MAX).min(max_height)
}

/// Draws the frame and returns the first row the exit erases: the interface's own rows, below the
/// transcript and any welcome block the transcript leaves room for.
pub fn draw(frame: &mut Frame, app: &App, terminal_height: u16) -> u16 {
    let top = draw_widgets(frame, app, terminal_height);
    let area = frame.area();
    app.links
        .apply(frame.buffer_mut(), area, link_style(&app.theme));
    top
}

fn draw_widgets(frame: &mut Frame, app: &App, terminal_height: u16) -> u16 {
    let area = frame.area();
    let inner_width = usize::from(area.width.saturating_sub(2)).max(1);
    let Overlay {
        title,
        body,
        footer,
        approval: is_approval,
        ..
    } = overlay_in(app, inner_width, area.height, terminal_height, false);
    let view = input_view(&app.input, inner_width);
    let input_height = view.rows.len() as u16 + view.chip_rows as u16 + 2;
    let queued = queued_lines(app, inner_width);
    let spinner = spinner::lines(app, usize::from(area.width).max(1));
    let list = agent_list_lines(
        app,
        usize::from(area.width).max(1),
        area.height,
        usize::from(input_height),
        queued.len() + spinner.len(),
    );
    let todos = todo_lines(
        app,
        usize::from(area.width).max(1),
        area.height,
        usize::from(input_height),
        queued.len() + spinner.len(),
        list.len(),
    );
    let approval_height = if body.is_empty() {
        0
    } else {
        ((shown_body_rows(body.len(), footer.len(), is_approval, area.height) + footer.len())
            as u16
            + 2)
        .min(area.height.saturating_sub(
            input_height
                + queued.len() as u16
                + spinner.len() as u16
                + todos.len() as u16
                + list.len() as u16
                + 1,
        ))
    };
    let [
        transcript,
        approval,
        queued_area,
        todo_area,
        spinner_area,
        input,
        status,
        list_area,
    ] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(approval_height),
        Constraint::Length(queued.len() as u16),
        Constraint::Length(todos.len() as u16),
        Constraint::Length(spinner.len() as u16),
        Constraint::Length(input_height),
        Constraint::Length(1),
        Constraint::Length(list.len() as u16),
    ])
    .areas(area);

    let below_transcript = transcript.bottom();
    let welcome_top = draw_transcript(frame, transcript, app);
    if approval_height > 0 {
        if is_approval {
            draw_approval(frame, approval, app, body, footer);
        } else {
            draw_overlay(frame, approval, title, body, footer);
        }
    }
    frame.render_widget(Paragraph::new(queued), queued_area);
    frame.render_widget(Paragraph::new(todos), todo_area);
    frame.render_widget(Paragraph::new(spinner), spinner_area);
    draw_input(frame, input, app, &view);
    statusbar::render(frame, status, app);
    frame.render_widget(Paragraph::new(list), list_area);
    welcome_top.unwrap_or(below_transcript)
}

/// A long call under approval scrolls so the prompt takes at most half the screen, so the pending call it
/// asks about keeps room above the input and never has to be written to scrollback unsettled.
fn shown_body_rows(rows: usize, footer: usize, approval: bool, height: u16) -> usize {
    if approval {
        rows.min(usize::from(height / 2).saturating_sub(footer + 2).max(3))
    } else {
        rows
    }
}

/// The messages waiting for the agent's next tool result, one dimmed row each: the main
/// conversation's, or the viewed agent's while its view is on screen.
fn queued_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let viewing = app.viewing.is_some();
    let waiting = if viewing {
        &app.session.queued_agent
    } else {
        &app.session.queued
    };
    if waiting.is_empty() {
        return Vec::new();
    }
    let dim = Style::default().add_modifier(Modifier::DIM);
    let mut lines: Vec<Line<'static>> = waiting
        .iter()
        .map(|message| {
            let first = message.lines().next().unwrap_or("");
            let shown = clip(&format!("queued: {first}"), width);
            Line::styled(shown, dim)
        })
        .collect();
    if !viewing {
        lines.push(Line::styled("  ↑ to edit", dim));
    }
    lines
}

/// The agent list below the status line, at most what the screen leaves after the message box
/// and the queued messages, so the task list and the transcript give way to it first.
fn agent_list_lines(
    app: &App,
    width: usize,
    height: u16,
    input_rows: usize,
    queued_rows: usize,
) -> Vec<Line<'static>> {
    let cap = usize::from(height).saturating_sub(input_rows + queued_rows + 2);
    app.agent_list.lines(app.viewing.as_deref(), width, cap)
}

/// The task list's rows. An expanded list gets what the screen leaves after the message box,
/// the status row and the queued messages, and at least one row; the approval prompt shrinks
/// before it does.
fn todo_lines(
    app: &App,
    width: usize,
    height: u16,
    input_rows: usize,
    queued_rows: usize,
    list_rows: usize,
) -> Vec<Line<'static>> {
    let cap = usize::from(height)
        .saturating_sub(input_rows + queued_rows + list_rows + 1)
        .max(1);
    app.todos.lines(width, cap)
}

/// Rows a dialog body may use so its header and the selection stay inside what `draw` allows.
fn body_rows(app: &App, width: usize, height: u16, footer_len: usize) -> usize {
    let view = input_view(&app.input, width);
    let input_rows = view.rows.len() + view.chip_rows + 2;
    let queued_rows = queued_lines(app, width).len() + spinner::lines(app, width + 2).len();
    let list_rows = agent_list_lines(app, width + 2, height, input_rows, queued_rows).len();
    let reserved = input_rows
        + queued_rows
        + list_rows
        + todo_lines(app, width + 2, height, input_rows, queued_rows, list_rows).len()
        + 1
        + 2
        + footer_len
        + 1;
    usize::from(height).saturating_sub(reserved).max(1)
}

/// What sits above the message box.
pub(crate) struct Overlay {
    pub title: &'static str,
    pub body: Vec<Line<'static>>,
    pub footer: Vec<Line<'static>>,
    /// The approval prompt is the overlay, so it needs the scrolling and cursor handling only it
    /// has.
    pub approval: bool,
    /// Tells two overlays with the same title apart, for a renderer that announces when one
    /// opens.
    pub instance: Option<u64>,
    /// A text field while it is open (the approval's deny reason, an accounts screen input): its prompt and the text typed.
    pub field: Option<(&'static str, String)>,
    /// The kind of prompt this overlay is, for the overlays that wait on an answer.
    pub prompt: Option<PromptKind>,
}

impl Overlay {
    fn new(title: &'static str, body: Vec<Line<'static>>, footer: Vec<Line<'static>>) -> Overlay {
        Overlay {
            title,
            body,
            footer,
            approval: false,
            instance: None,
            field: None,
            prompt: None,
        }
    }

    fn with_instance(self, id: u64) -> Overlay {
        Overlay {
            instance: Some(id),
            ..self
        }
    }

    /// Whether this overlay waits for the human, as opposed to a panel that does not need an
    /// answer. Both renderers ask, so they agree on which dialogs those are.
    pub(crate) fn needs_answer(&self) -> bool {
        self.prompt.is_some()
    }
}

/// Whether the transcript view has the keyboard and the slot: it is the top of [`App::layers`].
pub(crate) fn transcript_has_keys(app: &App) -> bool {
    app.top_layer() == Some(Layer::Transcript)
}

/// What sits above the message box, if anything: the top of [`App::layers`], else the history
/// search or the file completion list, then the `/` menu (at most `MAX_MENU_ROWS` rows and a
/// key-help footer), in that order of precedence.
pub(crate) fn overlay(app: &App, width: usize, height: u16, linear: bool) -> Overlay {
    overlay_in(app, width, height, height, linear)
}

/// `overlay` for a viewport shorter than the terminal. The ticket dialog sizes its QR code from
/// `terminal_height`, which `chrome` and the draw path share, so it never flips between the code
/// and the text across the two.
pub(crate) fn overlay_in(
    app: &App,
    width: usize,
    height: u16,
    terminal_height: u16,
    linear: bool,
) -> Overlay {
    if let Some(layer) = app.top_layer() {
        return Overlay {
            prompt: layer.prompt_kind(),
            ..layer_overlay(app, layer, width, height, terminal_height, linear)
        };
    }
    if let Some(search) = &app.search {
        let found = app.search_match().map_or_else(
            || Line::styled("no match", Style::default().add_modifier(Modifier::DIM)),
            |text| Line::raw(text.lines().next().unwrap_or("").to_string()),
        );
        return Overlay::new(
            "history search",
            vec![
                Line::raw(format!("history search: {}", search.query)),
                found,
            ],
            vec![Line::styled(
                "Enter/Tab use · Ctrl-R older · Esc cancel",
                Style::default().add_modifier(Modifier::DIM),
            )],
        );
    }
    if let Some(list) = &app.slash.completion {
        let first = window_first(list.selected, MAX_MENU_ROWS);
        let body = list
            .matches
            .iter()
            .enumerate()
            .skip(first)
            .take(MAX_MENU_ROWS)
            .map(|(i, candidate)| {
                let label = candidate.label();
                if i == list.selected {
                    Line::styled(
                        format!("> {label}"),
                        Style::default().add_modifier(Modifier::BOLD),
                    )
                } else {
                    Line::raw(format!("  {label}"))
                }
            })
            .collect();
        return Overlay::new(
            "files",
            body,
            vec![Line::styled(
                "↑/↓ select · Tab/Enter complete · Esc close",
                Style::default().add_modifier(Modifier::DIM),
            )],
        );
    }
    let menu = menu_lines(app, width);
    if !menu.is_empty() {
        // A screen reader is not made to hear the key help.
        let footer = if linear {
            Vec::new()
        } else {
            let keys = if app.slash_menu().is_some_and(|m| m.bare) {
                "↑/↓ select · Tab complete · Enter run · Esc close"
            } else {
                "↑/↓ select · Tab complete · Esc close"
            };
            vec![Line::styled(
                keys,
                Style::default().add_modifier(Modifier::DIM),
            )]
        };
        return Overlay::new("commands", menu, footer);
    }
    Overlay::new("", Vec::new(), Vec::new())
}

/// The overlay for the top layer; the layers are exhaustive, so a new one must be drawn here.
fn layer_overlay(
    app: &App,
    layer: Layer,
    width: usize,
    height: u16,
    terminal_height: u16,
    linear: bool,
) -> Overlay {
    let theme = &app.theme;
    match layer {
        Layer::Dialog(DialogKind::Ticket) => {
            let Some(Dialog::Ticket(prompt)) = app.dialogs.get(DialogKind::Ticket) else {
                unreachable!("the ticket is the top layer, so it is open")
            };
            let footer = prompt.footer();
            let rows = body_rows(app, width, terminal_height, footer.len());
            Overlay {
                instance: Some(prompt.id),
                ..Overlay::new("remote", prompt.body(width, rows, linear, theme), footer)
            }
        }
        Layer::Dialog(kind) => {
            let Some(dialog) = app.dialogs.get(kind) else {
                unreachable!("a dialog is the top layer, so it is open")
            };
            if let Some(view) = app.overlay_view(layer) {
                let rows = body_rows(app, width, terminal_height, view.footer_rows());
                let (body, footer) = crate::overlay_view::render(&view, width, rows, theme, linear);
                return Overlay::new(kind.title(), body, footer).with_instance(dialog.id());
            }
            let (body, footer) = match dialog {
                Dialog::Unavailable(p) => (p.body(width, theme), p.footer()),
                Dialog::UsagePause(p) => {
                    let status = app.session.usage_pause_text.as_deref().unwrap_or_default();
                    (p.body(width, theme, status), p.footer())
                }
                Dialog::Server(_)
                | Dialog::Pairing(_)
                | Dialog::GuardianOff(_)
                | Dialog::AfkReview(_)
                | Dialog::SkillTrust(_)
                | Dialog::Plugin(_)
                | Dialog::SetupReview(_) => {
                    unreachable!("a confirmation is drawn from its view model above")
                }
                Dialog::Bug(p) => (p.body(width, theme), p.footer()),
                Dialog::SetupComposition(p) => (p.body(width, theme), p.footer()),
                // Drawn by the arm above.
                Dialog::Ticket(_) => unreachable!("the ticket dialog is drawn by its own arm"),
            };
            Overlay::new(kind.title(), body, footer).with_instance(dialog.id())
        }
        Layer::Models | Layer::Resume | Layer::Rewind | Layer::Denied | Layer::Agents => {
            let view = app
                .overlay_view(layer)
                .expect("an overlay with a view model is the top layer, so it is open");
            let title = match (layer, &app.models) {
                (Layer::Models, Some(picker)) => match picker.purpose() {
                    PickerPurpose::Main => "model",
                    PickerPurpose::GuardianEntry => "guardian model",
                    PickerPurpose::RoleEntry => "role entry",
                },
                (Layer::Resume, _) => "resume",
                (Layer::Denied, _) => "denied",
                (Layer::Agents, _) => "agents",
                _ => "rewind",
            };
            let rows = body_rows(app, width, height, view.footer_rows());
            let (body, footer) = overlay_view::render(&view, width, rows, theme, linear);
            Overlay {
                field: view.field(),
                ..Overlay::new(title, body, footer)
            }
        }
        Layer::Config => {
            let Some(panel) = &app.config else {
                unreachable!("config is the top layer, so it is open")
            };
            let footer = panel.footer();
            let rows = body_rows(app, width, height, footer.len());
            Overlay {
                field: Some(panel.field()),
                ..Overlay::new("config", panel.body_as(width, rows, theme, linear), footer)
            }
        }
        Layer::Accounts => {
            let Some(dialog) = &app.accounts else {
                unreachable!("accounts is the top layer, so it is open")
            };
            let footer = dialog.footer();
            let rows = body_rows(app, width, height, footer.len());
            Overlay {
                field: dialog.field(),
                ..Overlay::new(
                    "accounts",
                    dialog.body_as(width, rows, theme, linear),
                    footer,
                )
            }
        }
        Layer::Roles => {
            let Some(screen) = &app.roles else {
                unreachable!("roles is the top layer, so it is open")
            };
            let footer = screen.footer();
            let rows = body_rows(app, width, height, footer.len());
            Overlay {
                field: screen.field(),
                ..Overlay::new("roles", screen.body_as(width, rows, theme, linear), footer)
            }
        }
        Layer::Plugins => {
            let Some(screen) = &app.plugins else {
                unreachable!("plugins is the top layer, so it is open")
            };
            let footer = screen.footer();
            let rows = body_rows(app, width, height, footer.len());
            Overlay {
                field: screen.field(),
                ..Overlay::new(
                    "plugins",
                    screen.body_as(width, rows, theme, linear),
                    footer,
                )
            }
        }
        Layer::Approval => {
            let Some(approval) = &app.approval else {
                unreachable!("the approval is the top layer, so it is open")
            };
            Overlay {
                approval: true,
                instance: Some(approval.id),
                field: approval.field(),
                ..Overlay::new(
                    "approval",
                    approval.body(width, theme),
                    approval.footer(width),
                )
            }
        }
        Layer::Question => {
            let Some(panel) = app.questions.front() else {
                unreachable!("a question is the top layer, so it is open")
            };
            let footer = panel.footer();
            let rows = body_rows(app, width, height, footer.len());
            Overlay {
                instance: Some(panel.id),
                field: panel.field(),
                ..Overlay::new("question", panel.body(width, rows, theme), footer)
            }
        }
        Layer::Elicitation => {
            let Some(panel) = app.elicitations.front() else {
                unreachable!("an elicitation is the top layer, so it is open")
            };
            let footer = panel.footer();
            let rows = body_rows(app, width, height, footer.len());
            Overlay {
                instance: Some(panel.id()),
                field: panel.field(),
                ..Overlay::new(panel.title(), panel.body(width, rows, theme), footer)
            }
        }
        Layer::Transcript => {
            let Some(open) = &app.transcript_view else {
                unreachable!("the transcript view is the top layer, so it is open")
            };
            let card_keys: Vec<String> = [TuiAction::CardPrevious, TuiAction::CardNext]
                .into_iter()
                .flat_map(|action| app.keymap.keys_for(action))
                .map(|key| key.to_string())
                .chain(["[".to_string(), "]".to_string()])
                .collect();
            let footer = open.footer(&card_keys.join("/"));
            let rows = body_rows(app, width, height, footer.len());
            let body = open.window(app.shown(), app.viewing.as_deref(), width, theme, rows);
            Overlay::new("transcript", body, footer)
        }
    }
}

/// First index to show so that `selected` stays within a window of `max` rows.
fn window_first(selected: usize, max: usize) -> usize {
    (selected + 1).saturating_sub(max)
}

/// The `/` menu: the commands and skills the text typed so far could be, the selected one
/// marked. Shown while the cursor is in a `/name` at the start of the message or after a space.
fn menu_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let Some(menu) = app.slash_menu() else {
        return Vec::new();
    };
    let dim = Style::default().add_modifier(Modifier::DIM);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    // The window follows the selection so it stays visible; `draw_overlay` would otherwise
    // show only the tail.
    let first = window_first(menu.selected, MAX_MENU_ROWS);
    menu.matches
        .iter()
        .enumerate()
        .skip(first)
        .take(MAX_MENU_ROWS)
        .map(|(i, entry)| {
            let hint = entry
                .hint
                .as_deref()
                .map_or(String::new(), |h| format!(" {h}"));
            let alias = entry
                .matched_alias(&menu.token.query)
                .map_or(String::new(), |a| format!(" ({a})"));
            let marker = if i == menu.selected { "> " } else { "  " };
            let head = format!("{marker}/{}{alias}{hint}", entry.name);
            let room = width.saturating_sub(head.chars().count() + 2);
            let description = clip(&entry.description, room);
            let head_style = if i == menu.selected {
                bold
            } else {
                Style::default()
            };
            Line::from(vec![
                ratatui::text::Span::styled(head, head_style),
                ratatui::text::Span::styled(format!("  {description}"), dim),
            ])
        })
        .collect()
}

pub(crate) fn draw_overlay(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    body: Vec<Line<'static>>,
    footer: Vec<Line<'static>>,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" {title} "));
    let inner = block.inner(area);
    let [body_area, footer_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(footer.len() as u16)])
            .areas(inner);
    frame.render_widget(block, area);
    // A long list shows its tail, where the newest entry and the selection start out.
    let hidden = body.len().saturating_sub(usize::from(body_area.height));
    frame.render_widget(Paragraph::new(body).scroll((hidden as u16, 0)), body_area);
    frame.render_widget(Paragraph::new(footer), footer_area);
}

/// Draws the transcript rows and returns the first row drawn that is not transcript: the welcome
/// block's top, when the block is on screen.
fn draw_transcript(frame: &mut Frame, area: Rect, app: &App) -> Option<u16> {
    let columns = usize::from(area.width).max(1);
    let mut lines = app
        .shown()
        .live_lines_with(columns, &app.theme, &|entry| app.live_tail(entry, columns));
    let live = lines.len();
    // The welcome is no entry: it takes the rows the live rows leave and is gone the moment the
    // conversation has something in it.
    let mut welcome = 0;
    if welcome::visible(app) {
        let room = usize::from(area.height).saturating_sub(lines.len());
        let block = welcome::lines(app, columns, room);
        welcome = block.len();
        lines.extend(block);
    }
    let start = lines.len().saturating_sub(usize::from(area.height));
    let shown = lines[start..].to_vec();
    let spare = usize::from(area.height).saturating_sub(shown.len()) as u16;
    // Rows already written sit right above this area, so the held rows continue them and the
    // rows a closed prompt freed fall below the transcript. With nothing written, a short
    // transcript sits on the row above the input and the empty rows are above it.
    let top = if app.shown().has_committed() {
        0
    } else {
        spare
    };
    let drawn = Rect::new(area.x, area.y + top, area.width, area.height - spare);
    frame.render_widget(Paragraph::new(shown), drawn);
    (welcome > 0).then(|| {
        let above = u16::try_from(live.saturating_sub(start)).unwrap_or(u16::MAX);
        drawn.y + above.min(drawn.height)
    })
}

fn draw_approval(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    body: Vec<Line<'static>>,
    footer: Vec<Line<'static>>,
) {
    let Some(approval) = app.approval.as_ref() else {
        return;
    };
    let mut block = Block::default().borders(Borders::ALL).title(" approval ");
    let inner = block.inner(area);
    let [body_area, footer_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(footer.len() as u16)])
            .areas(inner);
    let max_scroll = body.len().saturating_sub(usize::from(body_area.height));
    approval.set_max_scroll(max_scroll);
    if max_scroll > 0 {
        block = block.title(" approval · PgUp/PgDn scroll the call ");
    }
    frame.render_widget(block, area);
    let offset = approval.scroll().min(max_scroll) as u16;
    frame.render_widget(Paragraph::new(body).scroll((offset, 0)), body_area);
    let count = footer.len();
    frame.render_widget(Paragraph::new(footer), footer_area);
    if let Some(x) = approval.feedback_cursor() {
        let row = count
            .saturating_sub(1)
            .min(usize::from(footer_area.height.saturating_sub(1)));
        let x = x.min(usize::from(footer_area.width.saturating_sub(1)));
        frame.set_cursor_position(Position::new(
            footer_area.x + x as u16,
            footer_area.y + row as u16,
        ));
    }
}

/// The viewed agent as `name (id)`, or just the id when it has no other name.
fn viewed_label(app: &App) -> String {
    let id = app.viewing.as_deref().unwrap_or_default();
    match app.viewed_row() {
        Some(row) if row.name != id => format!("{} ({id})", row.name),
        _ => id.to_string(),
    }
}

fn draw_input(frame: &mut Frame, area: Rect, app: &App, view: &InputView) {
    let covered = app.covered() || app.search.is_some();
    let style = if covered {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default()
    };
    let (title, style) = if app.shell_mode() {
        (
            " shell · Enter runs · output goes to the agent with your next message ",
            style.fg(app.theme.shell),
        )
    } else {
        (" message · Enter sends · Alt+Enter new line ", style)
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(style);
    let viewed = app.viewing.as_deref();
    if let Some(id) = viewed {
        let name = app
            .viewed_row()
            .map_or(id, |row| row.name.as_str())
            .to_string();
        let tag = Span::styled(
            if name == id {
                String::new()
            } else {
                format!("({id})")
            },
            Style::default().add_modifier(Modifier::DIM),
        );
        let tail = match app.viewed_row() {
            Some(ListRow {
                agent_type,
                status: Some(status),
                idle,
                ..
            }) => format!(" · {agent_type} · {} ", row_label(*status, *idle)),
            _ => " ".to_string(),
        };
        block = block.title_top(
            Line::from(vec![Span::raw(format!(" {name} ")), tag, Span::raw(tail)]).right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines: Vec<Line> = Vec::new();
    if let Some(chips) = chip_row(app.input.attachments(), usize::from(inner.width).max(1)) {
        lines.push(Line::styled(
            chips,
            Style::default()
                .fg(app.theme.success)
                .add_modifier(Modifier::DIM),
        ));
    }
    if viewed.is_some() && app.input.is_empty() && !app.input.has_attachments() && !covered {
        let dim = Style::default().add_modifier(Modifier::DIM);
        lines.push(Line::styled(format!("Message {}…", viewed_label(app)), dim));
    } else {
        lines.extend(view.rows.iter().map(|r| Line::raw(r.clone())));
        if let (Some(ghost), Some(last)) = (app.ghost_text(), view.rows.last()) {
            let room = usize::from(inner.width).saturating_sub(last.chars().count());
            let ghost = clip(ghost, room);
            if !ghost.is_empty()
                && let Some(row) = lines.last_mut()
            {
                row.push_span(Span::styled(
                    ghost,
                    Style::default().add_modifier(Modifier::DIM),
                ));
            }
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
    if !covered {
        frame.set_cursor_position(Position::new(
            inner.x + view.cursor.0 as u16,
            inner.y + view.cursor.1 as u16,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linear::flatten_all;
    use fontaine_sdk::core::config::PermissionMode;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use crate::app::Input;

    fn typed(text: &str) -> App {
        let mut app = App::new(PermissionMode::Manual, "m".into());
        for c in text.chars() {
            app.handle_input(Input::Key(KeyEvent::new(
                KeyCode::Char(c),
                KeyModifiers::NONE,
            )));
        }
        app
    }

    #[test]
    fn the_ticket_dialog_draws_the_whole_code_at_any_height_on_both_paths() {
        if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return;
        }
        let mut app = App::new(PermissionMode::Manual, "m".into());
        app.dialogs
            .begin(Dialog::Ticket(crate::ticket_prompt::TicketPrompt::new(
                "fontaine-attach1abc".into(),
                crate::qr::sample_payload(639),
                "10m".into(),
            )));
        let has_code = |o: Overlay| o.body.iter().any(|l| l.to_string().contains('█'));
        // `chrome` sees the whole terminal; the draw path sees a viewport one row shorter.
        assert!(has_code(overlay(&app, 78, 50, false)));
        assert!(has_code(overlay_in(&app, 78, 49, 50, false)));
        assert!(has_code(overlay(&app, 78, 40, false)));
        assert!(has_code(overlay_in(&app, 78, 39, 40, false)));
        assert!(!has_code(overlay(&app, 30, 50, false)));
    }

    fn down(app: &mut App, times: usize) {
        for _ in 0..times {
            app.handle_input(Input::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)));
        }
    }

    fn body(app: &App) -> Vec<String> {
        let overlay = overlay(app, 80, 40, false);
        assert_eq!(overlay.title, "commands");
        overlay
            .body
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn the_selected_row_is_marked_and_the_footer_lists_the_keys() {
        let mut app = typed("/model");
        down(&mut app, 1);
        let rows = body(&app);
        assert!(rows[0].starts_with("  /model"), "{rows:?}");
        assert!(rows[1].starts_with("> /guardian-model"), "{rows:?}");
        let footer = flatten_all(&overlay(&app, 80, 40, false).footer);
        assert_eq!(
            footer,
            ["↑/↓ select · Tab complete · Enter run · Esc close"]
        );
        assert!(overlay(&app, 80, 40, true).footer.is_empty());
    }

    #[test]
    fn an_inline_menu_footer_leaves_out_enter() {
        let app = typed("hello /mod");
        let footer = flatten_all(&overlay(&app, 80, 40, false).footer);
        assert_eq!(footer, ["↑/↓ select · Tab complete · Esc close"]);
    }

    #[test]
    fn a_row_matched_by_an_alias_shows_it() {
        let app = typed("/res");
        let rows = body(&app);
        assert!(rows[0].starts_with("> /clear (reset)"), "{rows:?}");
    }

    #[test]
    fn a_long_list_is_windowed_to_eight_rows_around_the_selection() {
        let mut app = typed("/");
        assert!(app.slash.menu.len() > MAX_MENU_ROWS);
        let rows = body(&app);
        assert_eq!(rows.len(), MAX_MENU_ROWS);
        assert!(rows[0].starts_with("> /accounts"), "{rows:?}");

        down(&mut app, MAX_MENU_ROWS + 2);
        let rows = body(&app);
        assert_eq!(rows.len(), MAX_MENU_ROWS);
        assert!(!rows[0].contains("add-dir"), "{rows:?}");
        assert!(rows[MAX_MENU_ROWS - 1].starts_with("> "), "{rows:?}");
        // The fresh conversation's welcome takes the full tier's gate height below the menu.
        assert_eq!(
            height(&app, 80, 60) as usize,
            rows.len() + 1 + 2 + 3 + 1 + crate::welcome::reserved(80, 60 - 15)
        );
    }

    fn completion_body(app: &App) -> Vec<String> {
        let ov = overlay(app, 80, 40, false);
        assert_eq!(
            ov.title, "files",
            "expected files overlay, got {:?}",
            ov.title
        );
        ov.body
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn a_long_completion_list_is_windowed_to_eight_rows_around_the_selection() {
        use std::sync::Arc;
        let mut app = App::new(
            fontaine_sdk::core::config::PermissionMode::Manual,
            "m".into(),
        );
        app.primary_root = std::path::PathBuf::from("/w");
        let files: Vec<String> = (0..20).map(|i| format!("/w/file{i:02}.rs")).collect();
        app.set_files(Arc::new(files));
        app.handle_input(crate::app::Input::Key(KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::NONE,
        )));
        app.handle_input(crate::app::Input::Key(KeyEvent::new(
            KeyCode::Char('f'),
            KeyModifiers::NONE,
        )));

        // At the start the first MAX_MENU_ROWS matches are shown.
        let rows = completion_body(&app);
        assert_eq!(rows.len(), MAX_MENU_ROWS);
        assert!(rows[0].starts_with("> "), "{rows:?}");

        // Down past the initial window; the window must follow the selection.
        down(&mut app, MAX_MENU_ROWS + 2);
        let rows = completion_body(&app);
        assert_eq!(rows.len(), MAX_MENU_ROWS);
        assert!(rows[MAX_MENU_ROWS - 1].starts_with("> "), "{rows:?}");
    }

    fn list_row(id: Option<&str>) -> ListRow {
        ListRow {
            id: id.map(str::to_string),
            name: id.map_or("main", |_| "scout").into(),
            depth: usize::from(id.is_some()),
            agent_type: if id.is_some() { "worker" } else { "" }.into(),
            model: String::new(),
            effort: None,
            status: id.map(|_| fontaine_sdk::agents::runner::ChildStatus::Running),
            elapsed: std::time::Duration::from_secs(5),
            spend: "12 tok".into(),
            unpriced: false,
            writing: 0,
            context: None,
            idle: false,
        }
    }

    fn drawn(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                draw(frame, app, height);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        buffer
            .content()
            .chunks(usize::from(width))
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect()
    }

    #[test]
    fn issue_279_the_box_keeps_its_closing_corner_with_the_menu_open() {
        let mut app = typed("/guardian-en");
        app.running = true;
        let rows = drawn(&app, 59, 24);
        let bottom = rows
            .iter()
            .rposition(|r| r.contains('┘'))
            .expect("the box's bottom border");
        assert!(rows[bottom].trim_end().ends_with('┘'), "{rows:?}");
        assert!(rows[bottom].starts_with('└'), "{rows:?}");
    }

    #[test]
    fn the_agent_list_sits_below_the_status_line_and_counts_in_the_chrome() {
        let mut app = App::new(PermissionMode::Manual, "m".into());
        let bare = chrome(&app, 80, 30);
        app.agent_list
            .set_rows(vec![list_row(None), list_row(Some("agent-1"))]);
        assert_eq!(chrome(&app, 80, 30), bare + 2);
        crate::statusbar::render_default(&mut app);
        let rows = drawn(&app, 80, 12);
        let status = rows
            .iter()
            .position(|r| r.contains("manual"))
            .expect("the status line");
        assert!(rows[status + 1].starts_with("● main"), "{rows:?}");
        assert!(
            rows[status + 2].starts_with("◯ scout (agent-1) worker running"),
            "{rows:?}"
        );
        // The hint joins the rows while the list has the keyboard.
        app.agent_list.focus();
        assert_eq!(chrome(&app, 80, 30), bare + 3);
        let rows = drawn(&app, 80, 12);
        let status = rows.iter().position(|r| r.contains("manual")).unwrap();
        assert!(rows[status + 1].contains("Enter view · x stop"), "{rows:?}");
    }

    #[test]
    fn the_spinner_row_sits_above_the_box_and_counts_in_the_chrome() {
        let mut app = App::new(PermissionMode::Manual, "m".into());
        let bare = chrome(&app, 80, 30);
        // A fresh conversation's welcome reserves the full tier's gate height as well.
        assert_eq!(height(&app, 80, 30) as usize, bare + 13);
        app.running = true;
        assert_eq!(chrome(&app, 80, 30), bare + 1);
        assert_eq!(height(&app, 80, 30) as usize, bare + 1 + 13);
        let rows = drawn(&app, 80, 12);
        let spinner = rows
            .iter()
            .position(|r| r.contains("Working…"))
            .expect("the spinner row");
        assert!(rows[spinner + 1].starts_with('┌'), "{rows:?}");
        let (reply, _answer) = tokio::sync::oneshot::channel();
        app.approval = Some(crate::approval::Approval::new(
            fontaine_sdk::core::permissions::ApprovalRequest {
                tool: "shell".into(),
                agent: "main".into(),
                agent_name: String::new(),
                tool_use_id: None,
                args: serde_json::json!({}),
                summary: "ls".into(),
                arg_rows: String::new(),
                tier: fontaine_sdk::core::tier::Tier::AllowRule,
                reason: "r".into(),
                offers: fontaine_sdk::core::permissions::Offers::default(),
                proposed_rule: None,
                preview: None,
            },
            reply,
        ));
        assert_eq!(
            lines_with_label(&drawn(&app, 80, 12)),
            0,
            "a waiting prompt is not working"
        );
    }

    fn lines_with_label(rows: &[String]) -> usize {
        rows.iter().filter(|r| r.contains("Working…")).count()
    }

    #[test]
    fn the_welcome_reserves_its_tier_gate_and_never_exceeds_the_terminal() {
        let app = App::new(PermissionMode::Manual, "m".into());
        let wide = chrome(&app, 80, 40);
        assert_eq!(height(&app, 80, 40) as usize, wide + 13);
        let narrow = chrome(&app, 56, 40);
        assert_eq!(height(&app, 56, 40) as usize, narrow + 11);
        for terminal in 1..=24u16 {
            assert!(height(&app, 80, terminal) <= terminal);
        }
        // A cap the fresh welcome's own rows cannot be squeezed under.
        assert_eq!(height(&app, 80, 3), 3);
    }

    #[test]
    fn the_budget_stays_exact_with_the_spinner_and_an_expanded_todo_list() {
        for height_rows in 6..=20u16 {
            let mut app = App::new(PermissionMode::Manual, "m".into());
            app.running = true;
            app.todos.set_items(
                (0..8)
                    .map(|n| fontaine_sdk::tools::todo::TodoItem {
                        content: format!("task {n}"),
                        status: fontaine_sdk::tools::todo::TodoStatus::Pending,
                    })
                    .collect(),
            );
            app.todos.toggle();
            crate::statusbar::render_default(&mut app);
            let rows = drawn(&app, 60, height_rows);
            assert_eq!(rows.len(), usize::from(height_rows));
            let chrome_rows = chrome(&app, 60, height_rows);
            let welcome =
                crate::welcome::reserved(60, usize::from(height_rows).saturating_sub(chrome_rows));
            assert_eq!(
                (chrome_rows + welcome).min(usize::from(height_rows)),
                usize::from(height(&app, 60, height_rows)),
                "{height_rows}: {rows:?}"
            );
            assert!(
                rows.iter().any(|r| r.contains("manual")),
                "the status row survives at {height_rows}: {rows:?}"
            );
        }
    }

    #[test]
    fn the_task_list_gives_way_to_the_agent_list() {
        let mut app = App::new(PermissionMode::Manual, "m".into());
        app.todos.set_items(
            (0..8)
                .map(|n| fontaine_sdk::tools::todo::TodoItem {
                    content: format!("task {n}"),
                    status: fontaine_sdk::tools::todo::TodoStatus::Pending,
                })
                .collect(),
        );
        app.todos.expanded = true;
        app.agent_list
            .set_rows(vec![list_row(None), list_row(Some("agent-1"))]);
        let with_list = drawn(&app, 60, 9);
        assert!(
            with_list.iter().any(|r| r.starts_with("◯ scout")),
            "{with_list:?}"
        );
        assert!(
            with_list.iter().any(|r| r.contains("more")),
            "{with_list:?}"
        );
    }

    #[test]
    fn an_agents_view_names_the_agent_on_the_input_border_and_in_the_placeholder() {
        let mut app = App::new(PermissionMode::Manual, "m".into());
        app.agent_list
            .set_rows(vec![list_row(None), list_row(Some("agent-1"))]);
        app.view(Some("agent-1".into()));
        crate::statusbar::render_default(&mut app);
        let rows = drawn(&app, 80, 12);
        let border = rows.iter().find(|r| r.contains("message ·")).unwrap();
        assert!(
            border.contains("scout (agent-1) · worker · running"),
            "{border}"
        );
        assert!(
            rows.iter().any(|r| r.contains("Message scout (agent-1)…")),
            "{rows:?}"
        );
        let wide = drawn(&app, 120, 12);
        let status = wide.iter().find(|r| r.contains("manual")).unwrap();
        assert!(
            status.contains("viewing scout (agent-1) · working"),
            "{status}"
        );
        // The viewed row is the marked one.
        assert!(rows.iter().any(|r| r.starts_with("● scout")), "{rows:?}");
        assert!(rows.iter().any(|r| r.starts_with("◯ main")), "{rows:?}");
        // Typing replaces the placeholder.
        app.input.insert_str("hi");
        assert!(
            !drawn(&app, 80, 12)
                .iter()
                .any(|r| r.contains("Message scout (agent-1)…"))
        );
    }

    #[test]
    fn a_queued_message_for_the_viewed_agent_shows_dimmed_without_the_edit_hint() {
        let mut app = App::new(PermissionMode::Manual, "m".into());
        app.agent_list
            .set_rows(vec![list_row(None), list_row(Some("agent-1"))]);
        app.view(Some("agent-1".into()));
        app.session.queued = vec!["for main".into()];
        app.session.queued_agent = vec!["for the agent".into()];
        let rows = drawn(&app, 80, 14);
        assert!(
            rows.iter().any(|r| r.contains("queued: for the agent")),
            "{rows:?}"
        );
        assert!(!rows.iter().any(|r| r.contains("for main")), "{rows:?}");
        assert!(!rows.iter().any(|r| r.contains("↑ to edit")), "{rows:?}");
    }

    fn shot() -> crate::input::PendingAttachment {
        crate::input::PendingAttachment {
            label: "shot.png".into(),
            path: std::path::PathBuf::from("/scratch/shot.png"),
            media: PendingMedia::Image(rig_core::message::ImageMediaType::PNG),
            size: 231_000,
        }
    }

    #[test]
    fn attachment_chips_draw_above_the_text_and_count_in_the_height() {
        let mut app = typed("what does this show?");
        let bare = chrome(&app, 80, 30);
        app.input.attach(shot());
        app.input.attach(crate::input::PendingAttachment {
            label: "notes.pdf".into(),
            path: std::path::PathBuf::from("/w/notes.pdf"),
            media: PendingMedia::Pdf,
            size: 90_112,
        });
        assert_eq!(chrome(&app, 80, 30), bare + 1, "the chips row");
        let rows = drawn(&app, 80, 14);
        let chips = rows
            .iter()
            .find(|r| r.contains("shot.png") && r.contains("notes.pdf"))
            .expect("the chips row");
        assert!(chips.contains("PNG"), "{chips}");
        assert!(chips.contains("PDF"), "{chips}");
        assert!(chips.contains("226 KB"), "{chips}");
        assert!(chips.contains("88 KB"), "{chips}");
        // The chips row sits inside the box, above the typed text.
        let typed = rows
            .iter()
            .position(|r| r.contains("what does this show?"))
            .expect("the typed text");
        let chip_at = rows
            .iter()
            .position(|r| r.contains("shot.png"))
            .expect("the chips");
        assert!(chip_at < typed, "{rows:?}");
    }

    #[test]
    fn an_attach_marker_renders_under_the_users_line() {
        let mut transcript = crate::transcript::Transcript::default();
        transcript.user("why did it deny that read?".into());
        transcript.attached("image", "shot.png", 231_000);
        let theme = crate::theme::Theme::default();
        let lines: Vec<String> = transcript
            .lines(80, &theme)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let at = lines
            .iter()
            .position(|l| l.contains("[image attached: shot.png · 226 KB]"))
            .expect("the marker line");
        let user = lines
            .iter()
            .position(|l| l.contains("why did it deny"))
            .expect("the user line");
        assert!(user < at, "{lines:?}");
    }

    #[test]
    fn the_live_area_draws_links_when_enabled_and_plain_text_otherwise() {
        use fontaine_sdk::core::turn::SessionEvent;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let drawn = |enabled: bool| {
            let mut app = App::new(PermissionMode::Manual, "m".into());
            app.links.enabled = enabled;
            app.on_event(SessionEvent::AssistantDelta("see https://a.io/x ok".into()));
            let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
            terminal
                .draw(|frame| {
                    draw(frame, &app, 12);
                })
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol().to_string())
                .collect::<Vec<_>>()
                .join("")
        };
        assert!(drawn(true).contains("\x1b]8;id="));
        assert!(drawn(true).contains(";https://a.io/x\x1b\\"));
        let off = drawn(false);
        assert!(!off.contains('\x1b'));
        assert!(off.contains("see https://a.io/x ok"));
    }

    fn drawn_cells(app: &App, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                draw(frame, app, height);
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn dim_text(buffer: &ratatui::buffer::Buffer, row: u16, width: u16) -> String {
        (0..width)
            .map(|x| &buffer[(x, row)])
            .filter(|cell| cell.modifier.contains(Modifier::DIM))
            .map(|cell| cell.symbol())
            .collect()
    }

    fn input_row(rows: &[String], marker: &str) -> usize {
        rows.iter()
            .position(|r| r.starts_with('│') && r.contains(marker))
            .unwrap_or_else(|| panic!("no input row with {marker}: {rows:?}"))
    }

    #[test]
    fn a_suggestion_is_dim_ghost_text_in_the_empty_input() {
        let mut app = App::new(PermissionMode::Manual, "m".into());
        app.set_suggestion("run the tests".into());
        let rows = drawn(&app, 60, 12);
        let at = input_row(&rows, "run the tests");
        let buffer = drawn_cells(&app, 60, 12);
        assert!(dim_text(&buffer, at as u16, 60).contains("run the tests"));
        assert_eq!(app.input.text(), "");
    }

    #[test]
    fn history_completion_is_dim_after_the_typed_text_only() {
        let mut app = typed("fix the");
        app.history.push("fix the parser");
        app.history_completion = true;
        let rows = drawn(&app, 60, 12);
        let at = input_row(&rows, "fix the parser");
        let buffer = drawn_cells(&app, 60, 12);
        let dim = dim_text(&buffer, at as u16, 60);
        assert_eq!(dim.trim(), "parser", "{dim:?}");
        assert_eq!(app.input.text(), "fix the");
    }

    #[test]
    fn shell_history_completion_is_dim_after_the_typed_command_and_clipped() {
        let mut app = typed("!git s");
        app.history.push("!git status");
        app.history_completion = true;
        let rows = drawn(&app, 60, 12);
        let at = input_row(&rows, "git status");
        let buffer = drawn_cells(&app, 60, 12);
        assert_eq!(dim_text(&buffer, at as u16, 60).trim(), "tatus");
        assert_eq!(app.input.text(), "!git s");

        let mut long = typed("!echo ");
        long.history.push(&format!("!echo {}", "long ".repeat(40)));
        let rows = drawn(&long, 30, 14);
        let at = input_row(&rows, "echo");
        assert!(rows[at].contains('…'), "{rows:?}");
        assert!(rows[at].trim_end().ends_with('│'), "{rows:?}");
    }

    #[test]
    fn ghost_text_is_clipped_so_the_input_height_does_not_change() {
        let mut app = typed("fix the ");
        app.history.push(&format!("fix the {}", "long ".repeat(40)));
        let bare = chrome(&app, 30, 24);
        let rows = drawn(&app, 30, 14);
        // The ghost ends in an ellipsis at the box's edge and adds no row.
        let at = input_row(&rows, "fix the");
        assert!(rows[at].contains('…'), "{rows:?}");
        assert!(rows[at].trim_end().ends_with('│'), "{rows:?}");
        let mut plain = typed("fix the ");
        plain.history_completion = false;
        assert_eq!(chrome(&plain, 30, 24), bare);
        assert_eq!(
            drawn(&plain, 30, 14).len(),
            rows.len(),
            "the same frame height"
        );
        let plain_rows = drawn(&plain, 30, 14);
        assert_eq!(
            plain_rows.iter().position(|r| r.contains("fix the")),
            Some(at)
        );
    }

    #[test]
    fn a_suggestion_wider_than_the_box_is_clipped_to_its_first_row() {
        let mut app = App::new(PermissionMode::Manual, "m".into());
        app.set_suggestion("word ".repeat(30));
        let bare = chrome(&App::new(PermissionMode::Manual, "m".into()), 30, 24);
        assert_eq!(chrome(&app, 30, 24), bare);
        let rows = drawn(&app, 30, 14);
        let at = input_row(&rows, "word");
        assert!(rows[at].contains('…'), "{rows:?}");
        assert!(!rows[at + 1].contains("word"), "{rows:?}");
    }
}
