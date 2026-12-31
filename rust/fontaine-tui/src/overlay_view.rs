//! The interface the overlays share: one trait for keys and for a serialisable description of
//! what is on screen, and the terminal renderer that draws a description.

use ratatui::crossterm::event::KeyEvent;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use serde::{Deserialize, Serialize};

use crate::agent_list::wrapped_dimming_id;
use crate::input::wrap;
use crate::picker::{MAX_ROWS, window_start};
use crate::text::clip;
use crate::theme::Theme;

/// One overlay the human drives from the keyboard.
pub(crate) trait OverlayWidget {
    /// What a key did; the host maps it to an `Action`.
    type Key;
    fn handle_key(&mut self, key: KeyEvent) -> Self::Key;
    /// Everything a renderer needs, free of terminal types.
    fn view_model(&self) -> OverlayView;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "view", rename_all = "snake_case")]
pub(crate) enum OverlayView {
    List(ListView),
    Confirm(ConfirmView),
    Panel(PanelView),
    Prompt(PromptView),
}

impl OverlayView {
    /// The filter as a prompt and what is typed, for a renderer that echoes typing instead of
    /// redrawing the footer.
    pub(crate) fn field(&self) -> Option<(&'static str, String)> {
        match self {
            OverlayView::List(list) => list.filter.clone().map(|filter| ("filter: ", filter)),
            OverlayView::Confirm(_) | OverlayView::Panel(_) | OverlayView::Prompt(_) => None,
        }
    }

    /// How many rows the footer takes.
    pub(crate) fn footer_rows(&self) -> usize {
        match self {
            OverlayView::List(list) => 1 + usize::from(list.filter.is_some()),
            OverlayView::Confirm(_) | OverlayView::Panel(_) => 1,
            OverlayView::Prompt(prompt) => prompt.keys.len(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ListView {
    /// The line above the rows.
    pub header: String,
    /// The filter typed so far, when the list has one.
    pub filter: Option<String>,
    pub rows: Vec<ListRow>,
    /// Index into `rows` of the selected row; always an `Item` when set.
    pub selected: Option<usize>,
    /// Shown instead of the rows when there are none.
    pub empty: Option<String>,
    /// Key help, one line.
    pub keys: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "row", rename_all = "snake_case")]
pub(crate) enum ListRow {
    Heading {
        text: String,
    },
    Item {
        label: String,
        /// The complete row text for linear renderers, when `Some`; each `view_model` builds it.
        plain: Option<String>,
        /// Appended after two spaces by the styled renderer (a session's age, a prompt's file
        /// count); when set, `render` clips the label to `max(width - chars(trailing) - 6, 10)`,
        /// whatever the marker.
        trailing: Option<String>,
        marker: Option<String>,
        current: bool,
        dim: bool,
    },
    Note {
        text: String,
        dim: bool,
    },
}

/// Rewind's `Menu` and `Confirm` stages: options that always show under lines that give way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ConfirmView {
    /// `rewind to: {prompt}`, clipped to width.
    pub header: String,
    /// Drawn as is, unclipped.
    pub notice: Option<String>,
    /// The plan lines, each a `Note` clipped to width.
    pub head: Vec<ListRow>,
    /// Always shown between `head` and the options.
    pub tail: Vec<ListRow>,
    pub options: Vec<String>,
    /// Index into `options`.
    pub selected: usize,
    pub keys: String,
}

/// A read-only panel: sections of wrapped entries, some selectable, not windowed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PanelView {
    pub rows: Vec<PanelLine>,
    /// Index into `rows` of the selected entry; always an `Entry` when set.
    pub selected: Option<usize>,
    /// Drawn dim, alone, when `rows` is empty.
    pub empty: Option<String>,
    /// Key help, one line.
    pub keys: String,
}

/// A question answered by a key: a heading over wrapped text, cut after a row budget.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PromptView {
    pub heading: String,
    /// The heading's colour: the heading colour, or the error colour for a prompt reporting
    /// something broken (the guardian cannot be used, the usage window is spent).
    pub tone: PromptTone,
    /// Unwrapped: wrapping depends on the renderer's width.
    pub blocks: Vec<PromptBlock>,
    /// Wrapped rows of `blocks` shown before the rest is counted into a pointer line.
    pub shown_rows: Option<usize>,
    /// Numbered choices drawn under the blocks while the prompt offers some.
    pub options: Vec<String>,
    /// Index into `options` of the highlighted one.
    pub selected: Option<usize>,
    /// Key help and notices, one line each: a prompt's non-picking footer is several raw lines.
    pub keys: Vec<PromptKeyLine>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PromptTone {
    Heading,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PromptKeyLine {
    pub text: String,
    pub dim: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PromptBlock {
    pub text: String,
    pub bold: bool,
    /// Wrapped to the renderer's width; `false` draws the text as one line whatever the width.
    pub wrap: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "line", rename_all = "snake_case")]
pub(crate) enum PanelLine {
    Heading {
        text: String,
    },
    /// A selectable entry: a head line, then its detail lines.
    Entry {
        /// The head without its selection marker; the renderer prefixes `"> "` or `"  "`.
        head: String,
        /// A substring of `head` drawn dim inside the row style (an agent's `(id)`).
        dim_tag: Option<String>,
        details: Vec<PanelText>,
    },
    /// A line that is not selectable (a board task).
    Text(PanelText),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PanelText {
    pub text: String,
    pub dim: bool,
}

fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

fn selected_style() -> Style {
    Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
}

/// Draws `view` as body and footer lines. `max_rows` bounds the rows under the header, so a
/// short terminal still shows the header and the selection. `plain` is for a renderer that reads
/// rows out one at a time: it uses each row's complete text.
pub(crate) fn render(
    view: &OverlayView,
    width: usize,
    max_rows: usize,
    theme: &Theme,
    plain: bool,
) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    match view {
        OverlayView::List(list) => render_list(list, width, max_rows, theme, plain),
        OverlayView::Confirm(confirm) => render_confirm(confirm, width, max_rows),
        OverlayView::Panel(panel) => render_panel(panel, width, theme),
        OverlayView::Prompt(prompt) => render_prompt(prompt, width, theme),
    }
}

// Not windowed by `max_rows`: the prompt's own row budget decides what is cut.
fn render_prompt(
    prompt: &PromptView,
    width: usize,
    theme: &Theme,
) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let heading_colour = match prompt.tone {
        PromptTone::Heading => theme.heading,
        PromptTone::Error => theme.error,
    };
    let mut body = vec![Line::styled(
        prompt.heading.clone(),
        bold.fg(heading_colour),
    )];
    let mut shown = 0;
    let mut hidden = 0;
    for block in &prompt.blocks {
        let style = if block.bold { bold } else { Style::default() };
        let pieces = if block.wrap {
            wrap(&block.text, width)
        } else {
            vec![block.text.clone()]
        };
        for piece in pieces {
            if prompt.shown_rows.is_none_or(|max| shown < max) {
                body.push(Line::styled(piece, style));
                shown += 1;
            } else {
                hidden += 1;
            }
        }
    }
    if hidden > 0 {
        body.push(Line::styled(
            format!("… {hidden} more lines; the whole list is in the transcript above"),
            dim(),
        ));
    }
    for (i, option) in prompt.options.iter().enumerate() {
        let (marker, style) = if prompt.selected == Some(i) {
            (">", selected_style())
        } else {
            (" ", Style::default())
        };
        body.push(Line::styled(format!("{marker} {}. {option}", i + 1), style));
    }
    let footer = prompt
        .keys
        .iter()
        .map(|key| {
            if key.dim {
                Line::styled(key.text.clone(), dim())
            } else {
                Line::raw(key.text.clone())
            }
        })
        .collect();
    (body, footer)
}

fn text_lines(text: &PanelText, width: usize, out: &mut Vec<Line<'static>>) {
    for piece in wrap(&text.text, width) {
        out.push(if text.dim {
            Line::styled(piece, dim())
        } else {
            Line::raw(piece)
        });
    }
}

// Panels are not windowed: `draw_overlay` shows the tail of an over-long body.
fn render_panel(
    panel: &PanelView,
    width: usize,
    theme: &Theme,
) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    let footer = vec![Line::styled(panel.keys.clone(), dim())];
    if panel.rows.is_empty() {
        let body = panel
            .empty
            .iter()
            .map(|empty| Line::styled(empty.clone(), dim()))
            .collect();
        return (body, footer);
    }
    let heading = Style::default()
        .add_modifier(Modifier::BOLD)
        .fg(theme.heading);
    let mut body = Vec::new();
    for (i, row) in panel.rows.iter().enumerate() {
        match row {
            PanelLine::Heading { text } => body.push(Line::styled(text.clone(), heading)),
            PanelLine::Entry {
                head,
                dim_tag,
                details,
            } => {
                let chosen = panel.selected == Some(i);
                let (marker, style) = if chosen {
                    (">", selected_style())
                } else {
                    (" ", Style::default())
                };
                let head = format!("{marker} {head}");
                match dim_tag {
                    Some(tag) => body.extend(wrapped_dimming_id(&head, tag, width, style)),
                    None => body.extend(
                        wrap(&head, width)
                            .into_iter()
                            .map(|p| Line::styled(p, style)),
                    ),
                }
                for detail in details {
                    text_lines(detail, width, &mut body);
                }
            }
            PanelLine::Text(text) => text_lines(text, width, &mut body),
        }
    }
    (body, footer)
}

fn item_line(row: &ListRow, chosen: bool, width: usize, plain: bool) -> Line<'static> {
    let ListRow::Item {
        label,
        plain: whole,
        trailing,
        marker,
        current,
        dim: faded,
    } = row
    else {
        unreachable!("only an item is drawn as one")
    };
    let text = match (plain, whole) {
        (true, Some(whole)) => whole.clone(),
        _ => {
            let label = match trailing {
                Some(trailing) => clip(
                    label,
                    width.saturating_sub(trailing.chars().count() + 6).max(10),
                ),
                None => label.clone(),
            };
            let marker = marker.as_ref().map_or(String::new(), |m| format!("{m} "));
            let current = if *current { " (current)" } else { "" };
            let trailing = trailing
                .as_ref()
                .map_or(String::new(), |t| format!("  {t}"));
            format!("{marker}{label}{current}{trailing}")
        }
    };
    let style = if chosen {
        selected_style()
    } else if *faded {
        dim()
    } else {
        Style::default()
    };
    Line::styled(clip(&format!("  {text}"), width), style)
}

fn note_line(text: &str, faded: bool, width: usize) -> Line<'static> {
    let text = clip(text, width);
    if faded {
        Line::styled(text, dim())
    } else {
        Line::raw(text)
    }
}

fn render_list(
    list: &ListView,
    width: usize,
    max_rows: usize,
    theme: &Theme,
    plain: bool,
) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    let mut body = vec![Line::raw(clip(&list.header, width))];
    if list.rows.is_empty() {
        if let Some(empty) = &list.empty {
            body.push(Line::styled(clip(empty, width), dim()));
        }
    } else {
        let heading_style = Style::default()
            .add_modifier(Modifier::BOLD)
            .fg(theme.heading);
        let mut heading = None;
        let mut selected_heading = None;
        let mut lines = Vec::with_capacity(list.rows.len());
        for (i, row) in list.rows.iter().enumerate() {
            let chosen = list.selected == Some(i);
            lines.push(match row {
                ListRow::Heading { text } => {
                    heading = Some(i);
                    Line::styled(clip(text, width), heading_style)
                }
                ListRow::Item { .. } => {
                    if chosen {
                        selected_heading = heading;
                    }
                    item_line(row, chosen, width, plain)
                }
                ListRow::Note { text, dim } => note_line(text, *dim, width),
            });
        }
        let selected_row = list.selected.unwrap_or(0);
        let window = max_rows.clamp(1, MAX_ROWS);
        let mut start = window_start(selected_row, lines.len(), window);
        // The heading of the selected group stays in view when the window can hold both.
        if lines.len() > window
            && let Some(h) = selected_heading
            && selected_row - h < window
        {
            start = start.min(h);
        }
        body.extend(lines.into_iter().skip(start).take(window));
    }
    let mut footer = Vec::new();
    if let Some(filter) = &list.filter {
        footer.push(Line::raw(format!("filter: {filter}▏")));
    }
    footer.push(Line::styled(list.keys.clone(), dim()));
    (body, footer)
}

fn render_confirm(
    confirm: &ConfirmView,
    width: usize,
    max_rows: usize,
) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    let note = |row: &ListRow| match row {
        ListRow::Note { text, dim } => note_line(text, *dim, width),
        ListRow::Heading { text } => note_line(text, false, width),
        ListRow::Item { label, dim, .. } => note_line(label, *dim, width),
    };
    let mut head = vec![Line::raw(clip(&confirm.header, width))];
    if let Some(notice) = &confirm.notice {
        head.push(Line::raw(notice.clone()));
    }
    head.extend(confirm.head.iter().map(note));
    let tail: Vec<Line<'static>> = confirm.tail.iter().map(note).collect();
    // The options come last and always show; a long list gives way to them.
    let room = max_rows
        .saturating_sub(tail.len() + confirm.options.len())
        .max(2);
    if head.len() > room {
        let hidden = head.len() - (room - 1);
        head.truncate(room - 1);
        head.push(Line::styled(format!("  … {hidden} more lines"), dim()));
    }
    head.extend(tail);
    for (i, option) in confirm.options.iter().enumerate() {
        let style = if i == confirm.selected {
            selected_style()
        } else {
            Style::default()
        };
        head.push(Line::styled(clip(&format!("  {option}"), width), style));
    }
    (head, vec![Line::styled(confirm.keys.clone(), dim())])
}

/// The view drawn at `width` with the default theme, body then footer, as `dump` lines.
#[cfg(test)]
pub(crate) fn drawn(view: &OverlayView, width: usize) -> Vec<String> {
    let theme = Theme::default();
    let (body, footer) = render(view, width, 20, &theme, false);
    let mut out = dump(&body, &theme);
    out.extend(dump(&footer, &theme));
    out
}

/// Every line's style and every span's content and style, for tests that pin a drawing exactly:
/// `B` bold, `D` dim, `R` reversed, `H` the heading colour, `-` no style at all.
#[cfg(test)]
pub(crate) fn dump(lines: &[Line<'_>], theme: &Theme) -> Vec<String> {
    fn style(style: Style, theme: &Theme) -> String {
        let mut out = String::new();
        for (modifier, letter) in [
            (Modifier::BOLD, 'B'),
            (Modifier::DIM, 'D'),
            (Modifier::REVERSED, 'R'),
        ] {
            if style.add_modifier.contains(modifier) {
                out.push(letter);
            }
        }
        match style.fg {
            Some(fg) if fg == theme.heading => out.push('H'),
            Some(fg) => out.push_str(&format!("{fg:?}")),
            None => {}
        }
        if style.bg.is_some() || !style.sub_modifier.is_empty() {
            out.push('!');
        }
        if out.is_empty() {
            out.push('-');
        }
        out
    }
    lines
        .iter()
        .map(|line| {
            let spans: Vec<String> = line
                .spans
                .iter()
                .map(|s| format!("«{}»{}", s.content, style(s.style, theme)))
                .collect();
            format!("[{}] {}", style(line.style, theme), spans.join(" "))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    fn item(label: &str) -> ListRow {
        ListRow::Item {
            label: label.to_string(),
            plain: None,
            trailing: None,
            marker: None,
            current: false,
            dim: false,
        }
    }

    fn list(rows: Vec<ListRow>, selected: Option<usize>) -> ListView {
        ListView {
            header: "head".into(),
            filter: None,
            rows,
            selected,
            empty: None,
            keys: "keys".into(),
        }
    }

    fn draw(view: ListView, width: usize, max_rows: usize, plain: bool) -> Vec<String> {
        let (body, _) = render(
            &OverlayView::List(view),
            width,
            max_rows,
            &Theme::default(),
            plain,
        );
        text(&body)
    }

    #[test]
    fn a_long_list_is_windowed_around_the_selection() {
        let rows: Vec<ListRow> = (0..40).map(|i| item(&format!("r{i:02}"))).collect();
        let shown = draw(list(rows, Some(30)), 80, 10, false);
        assert_eq!(shown.len(), 11);
        assert!(shown.contains(&"  r30".to_string()), "{shown:?}");
        assert!(!shown.contains(&"  r00".to_string()), "{shown:?}");
    }

    #[test]
    fn the_selected_items_heading_stays_in_view() {
        let mut rows = vec![ListRow::Heading { text: "grp".into() }];
        rows.extend((0..40).map(|i| item(&format!("r{i:02}"))));
        let shown = draw(list(rows, Some(5)), 80, 10, false);
        assert_eq!(shown[1], "grp", "{shown:?}");
        let rows: Vec<ListRow> = std::iter::once(ListRow::Heading { text: "grp".into() })
            .chain((0..40).map(|i| item(&format!("r{i:02}"))))
            .collect();
        let far = draw(list(rows, Some(30)), 80, 10, false);
        assert!(!far.contains(&"grp".to_string()), "{far:?}");
    }

    #[test]
    fn an_empty_list_shows_its_text_and_the_filter_footer() {
        let mut view = list(Vec::new(), None);
        view.empty = Some("nothing here".into());
        view.filter = Some("ab".into());
        let (body, footer) = render(&OverlayView::List(view), 80, 10, &Theme::default(), false);
        assert_eq!(text(&body), ["head", "nothing here"]);
        assert_eq!(text(&footer), ["filter: ab▏", "keys"]);
    }

    #[test]
    fn the_plain_text_replaces_the_styled_row() {
        let row = ListRow::Item {
            label: "label".into(),
            plain: Some("whole".into()),
            trailing: Some("2h ago".into()),
            marker: Some("⎇".into()),
            current: false,
            dim: false,
        };
        let view = list(vec![row], Some(0));
        assert_eq!(draw(view.clone(), 80, 10, false)[1], "  ⎇ label  2h ago");
        assert_eq!(draw(view, 80, 10, true)[1], "  whole");
    }

    #[test]
    fn the_trailing_text_leaves_the_label_a_fixed_budget() {
        let long = "x".repeat(40);
        let with = |marker: Option<&str>| ListRow::Item {
            label: long.clone(),
            plain: None,
            trailing: Some("(1 file)".into()),
            marker: marker.map(str::to_string),
            current: false,
            dim: false,
        };
        // width 30 - 8 - 6 = 16 columns for the label, whatever the marker.
        let bare = draw(list(vec![with(None)], None), 30, 10, false);
        assert_eq!(bare[1], format!("  {}…  (1 file)", "x".repeat(15)));
        let marked = draw(list(vec![with(Some(" "))], None), 30, 10, false);
        assert_eq!(marked[1], format!("    {}…  (1 file)", "x".repeat(15)));
    }

    #[test]
    fn the_selected_row_is_reversed_and_headings_are_bold() {
        let view = list(
            vec![ListRow::Heading { text: "h".into() }, item("a")],
            Some(1),
        );
        let (body, _) = render(&OverlayView::List(view), 80, 10, &Theme::default(), false);
        assert!(body[2].style.add_modifier.contains(Modifier::REVERSED));
        assert!(body[1].style.add_modifier.contains(Modifier::BOLD));
    }

    fn confirm(files: usize, options: usize) -> ConfirmView {
        ConfirmView {
            header: "rewind to: p".into(),
            notice: None,
            head: (0..files)
                .map(|i| ListRow::Note {
                    text: format!("file {i}"),
                    dim: false,
                })
                .collect(),
            tail: vec![ListRow::Note {
                text: "caveat".into(),
                dim: true,
            }],
            options: (0..options).map(|i| format!("opt {i}")).collect(),
            selected: 0,
            keys: "keys".into(),
        }
    }

    #[test]
    fn a_long_plan_gives_way_to_the_options() {
        let (body, footer) = render(
            &OverlayView::Confirm(confirm(30, 2)),
            80,
            10,
            &Theme::default(),
            false,
        );
        let shown = text(&body);
        // Room for 7 lines: the header, 5 plan lines and the hidden count, then the caveat and
        // two options.
        assert_eq!(shown.len(), 10, "{shown:?}");
        assert_eq!(shown[6], "  … 25 more lines");
        assert_eq!(&shown[7..], ["caveat", "  opt 0", "  opt 1"]);
        assert_eq!(text(&footer), ["keys"]);
    }

    #[test]
    fn a_menu_is_drawn_whole_at_a_small_height() {
        let mut menu = confirm(0, 4);
        menu.tail.clear();
        let (body, _) = render(&OverlayView::Confirm(menu), 80, 2, &Theme::default(), false);
        assert_eq!(
            text(&body),
            ["rewind to: p", "  opt 0", "  opt 1", "  opt 2", "  opt 3"]
        );
    }

    fn entry(head: &str, dim_tag: Option<&str>, details: Vec<PanelText>) -> PanelLine {
        PanelLine::Entry {
            head: head.into(),
            dim_tag: dim_tag.map(str::to_string),
            details,
        }
    }

    fn detail(text: &str, dim: bool) -> PanelText {
        PanelText {
            text: text.into(),
            dim,
        }
    }

    fn panel(rows: Vec<PanelLine>, selected: Option<usize>) -> PanelView {
        PanelView {
            rows,
            selected,
            empty: Some("nothing".into()),
            keys: "keys".into(),
        }
    }

    fn draw_panel(view: PanelView, width: usize) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
        render(&OverlayView::Panel(view), width, 1, &Theme::default(), true)
    }

    #[test]
    fn an_empty_panel_shows_only_its_dim_text() {
        let (body, footer) = draw_panel(panel(Vec::new(), None), 80);
        assert_eq!(text(&body), ["nothing"]);
        assert!(body[0].style.add_modifier.contains(Modifier::DIM));
        assert_eq!(text(&footer), ["keys"]);
    }

    #[test]
    fn a_panel_marks_the_selection_and_dims_the_tag_and_details() {
        let rows = vec![
            PanelLine::Heading { text: "H".into() },
            entry("a (id-1) x", Some("(id-1)"), vec![detail("  more", true)]),
            entry("b", None, vec![detail("  raw", false)]),
            PanelLine::Text(detail("  task", false)),
        ];
        let theme = Theme::default();
        let (body, _) = draw_panel(panel(rows, Some(1)), 80);
        assert_eq!(
            text(&body),
            ["H", "> a (id-1) x", "  more", "  b", "  raw", "  task"]
        );
        assert_eq!(body[0].style.fg, Some(theme.heading));
        assert!(body[0].style.add_modifier.contains(Modifier::BOLD));
        assert!(body[1].style.add_modifier.contains(Modifier::REVERSED));
        let tag: Vec<_> = body[1]
            .spans
            .iter()
            .filter(|s| s.style.add_modifier.contains(Modifier::DIM))
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(tag, ["(id-1)"]);
        assert!(body[2].style.add_modifier.contains(Modifier::DIM));
        assert_eq!(body[3].style, Style::default());
        assert_eq!(body[4].style, Style::default());
    }

    #[test]
    fn panel_details_wrap_and_the_panel_ignores_the_row_budget() {
        let rows = vec![entry("a", None, vec![detail("  abcdefghij", true)])];
        let (body, _) = draw_panel(panel(rows, None), 6);
        assert_eq!(text(&body), ["  a", "  abcd", "efghij"]);
    }

    #[test]
    fn a_wrapped_marked_head_dims_both_halves_of_its_tag() {
        let rows = vec![entry("ab (id-1)", Some("(id-1)"), Vec::new())];
        let (body, _) = draw_panel(panel(rows, Some(0)), 8);
        assert_eq!(text(&body), ["> ab (id", "-1)"]);
        let dimmed: String = body
            .iter()
            .flat_map(|l| &l.spans)
            .filter(|s| s.style.add_modifier.contains(Modifier::DIM))
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(dimmed, "(id-1)");
        assert!(
            body.iter()
                .all(|l| l.style.add_modifier.contains(Modifier::REVERSED))
        );
    }

    #[test]
    fn a_panel_round_trips_through_json() {
        let view = OverlayView::Panel(panel(
            vec![
                PanelLine::Heading { text: "h".into() },
                entry("a (i)", Some("(i)"), vec![detail("d", true)]),
                PanelLine::Text(detail("t", false)),
            ],
            Some(1),
        ));
        let json = serde_json::to_string(&view).unwrap();
        assert!(json.contains("\"view\":\"panel\""), "{json}");
        assert!(json.contains("\"line\":\"entry\""), "{json}");
        assert_eq!(serde_json::from_str::<OverlayView>(&json).unwrap(), view);
        assert_eq!(view.footer_rows(), 1);
        assert_eq!(view.field(), None);
    }

    fn prompt(shown_rows: Option<usize>) -> PromptView {
        PromptView {
            heading: "H".into(),
            tone: PromptTone::Heading,
            blocks: vec![
                PromptBlock {
                    text: "aaa bbb ccc".into(),
                    bold: false,
                    wrap: true,
                },
                PromptBlock {
                    text: "ddd".into(),
                    bold: true,
                    wrap: true,
                },
            ],
            shown_rows,
            options: Vec::new(),
            selected: None,
            keys: vec![PromptKeyLine {
                text: "keys".into(),
                dim: true,
            }],
        }
    }

    #[test]
    fn a_prompt_ignores_the_row_budget_of_the_window_and_the_plain_flag() {
        let view = OverlayView::Prompt(prompt(None));
        let theme = Theme::default();
        let full = render(&view, 4, 20, &theme, false);
        assert_eq!(render(&view, 4, 1, &theme, true), full);
        assert_eq!(text(&full.0), ["H", "aaa ", "bbb ", "ccc", "ddd"]);
    }

    #[test]
    fn an_error_tone_heading_is_drawn_in_the_error_colour() {
        let mut view = prompt(None);
        view.tone = PromptTone::Error;
        let theme = Theme::default();
        let (body, _) = render(&OverlayView::Prompt(view), 80, 20, &theme, false);
        assert_eq!(body[0].style.fg, Some(theme.error));
        assert!(body[0].style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn a_block_that_does_not_wrap_stays_one_line_at_any_width() {
        let mut view = prompt(None);
        view.blocks = vec![PromptBlock {
            text: "abcdefgh".into(),
            bold: false,
            wrap: false,
        }];
        let theme = Theme::default();
        let (body, _) = render(&OverlayView::Prompt(view), 4, 20, &theme, false);
        assert_eq!(text(&body), ["H", "abcdefgh"]);
    }

    #[test]
    fn options_are_numbered_and_only_the_selected_one_is_marked() {
        let mut view = prompt(None);
        view.options = vec!["a/one".into(), "b/two".into()];
        let theme = Theme::default();
        let (body, _) = render(&OverlayView::Prompt(view.clone()), 80, 20, &theme, false);
        assert_eq!(
            text(&body),
            ["H", "aaa bbb ccc", "ddd", "  1. a/one", "  2. b/two"]
        );
        assert_eq!(body[3].style, Style::default());
        assert_eq!(body[4].style, Style::default());

        view.selected = Some(1);
        let (body, _) = render(&OverlayView::Prompt(view), 80, 20, &theme, false);
        assert_eq!(
            text(&body),
            ["H", "aaa bbb ccc", "ddd", "  1. a/one", "> 2. b/two"]
        );
        assert_eq!(body[3].style, Style::default());
        assert!(body[4].style.add_modifier.contains(Modifier::BOLD));
        assert!(body[4].style.add_modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn a_multi_line_footer_draws_each_key_line_raw_or_dim() {
        let mut view = prompt(None);
        view.keys = vec![
            PromptKeyLine {
                text: "[r] retry".into(),
                dim: false,
            },
            PromptKeyLine {
                text: "Esc closes".into(),
                dim: true,
            },
        ];
        let theme = Theme::default();
        let (_, footer) = render(&OverlayView::Prompt(view.clone()), 80, 20, &theme, false);
        assert_eq!(text(&footer), ["[r] retry", "Esc closes"]);
        assert_eq!(footer[0].style, Style::default());
        assert!(footer[1].style.add_modifier.contains(Modifier::DIM));
        assert_eq!(OverlayView::Prompt(view).footer_rows(), 2);
    }

    #[test]
    fn a_prompt_round_trips_through_json() {
        let mut view = prompt(Some(2));
        view.options = vec!["a/one".into(), "b/two".into()];
        view.selected = Some(1);
        view.keys = vec![
            PromptKeyLine {
                text: "[r] retry".into(),
                dim: false,
            },
            PromptKeyLine {
                text: "Esc closes".into(),
                dim: true,
            },
        ];
        let view = OverlayView::Prompt(view);
        let json = serde_json::to_string(&view).unwrap();
        assert!(json.contains("\"view\":\"prompt\""), "{json}");
        assert!(json.contains("\"tone\":\"heading\""), "{json}");
        assert_eq!(serde_json::from_str::<OverlayView>(&json).unwrap(), view);
        assert_eq!(view.footer_rows(), 2);
        assert_eq!(view.field(), None);
    }

    #[test]
    fn the_view_models_round_trip_through_json() {
        let mut view = list(
            vec![ListRow::Heading { text: "h".into() }, item("a")],
            Some(1),
        );
        view.filter = Some("f".into());
        let list = OverlayView::List(view);
        let json = serde_json::to_string(&list).unwrap();
        assert!(json.contains("\"view\":\"list\""), "{json}");
        assert_eq!(serde_json::from_str::<OverlayView>(&json).unwrap(), list);
        let mut with_notice = confirm(2, 2);
        with_notice.notice = Some("n".into());
        let confirm = OverlayView::Confirm(with_notice);
        let json = serde_json::to_string(&confirm).unwrap();
        assert_eq!(serde_json::from_str::<OverlayView>(&json).unwrap(), confirm);
    }
}
