//! The welcome block: the live area's empty state, drawn above the message box while the main
//! conversation holds nothing but notices. Pure functions of `App`, like `spinner`, so nothing
//! here reads a clock or touches the transcript.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::commands::BUILTINS;
use crate::text::clip;
use crate::theme::Glyphs;
use crate::updates::UpdateState;

/// The README's one-line description of Fontaine.
const TAGLINE: &str = "A coding agent you can walk away from.";

/// Rows the nib is drawn in.
const NIB_ROWS: usize = 11;
/// Rows the compact block is drawn in.
const COMPACT_ROWS: usize = 4;
/// Column the text beside the nib starts in: the nib's 17 columns and a 2-space gap.
const TEXT_COLUMN: usize = 19;
/// The nib row the name and version share.
const NAME_ROW: usize = 2;
/// Columns between a hint's key and its description.
const KEY_GAP: usize = 2;
/// The widest description column of the two-column hint layout.
const DESCRIPTION_COLUMN: usize = 17;
/// Columns between the two hint columns.
const COLUMN_GAP: usize = 6;
/// Hints the first column of the two-column layout holds.
const COLUMN_ROWS: usize = 3;
/// The narrowest frame that fits the nib beside one hint column.
const NARROW_WIDTH: usize = 45;
/// The narrowest frame that keeps the tagline beside the nib.
const FULL_WIDTH: usize = 64;
/// The narrowest frame that fits the two-column hints beside the nib.
const TWO_COLUMN_WIDTH: usize = 76;
/// Rows the full tier needs on screen.
const FULL_HEIGHT: usize = 13;

/// The nib: the logo's pen tip in text, each row already carrying the 2-space left margin.
const NIB_UNICODE: [&str; NIB_ROWS] = [
    "  ╭─────────────╮",
    "  │     >_      │",
    "  │      ●      │",
    "  │      │      │",
    "   ╲     │     ╱",
    "    ╲    │    ╱",
    "     ╲   │   ╱",
    "      ╲  │  ╱",
    "       ╲ │ ╱",
    "        ╲│╱",
    "         ∨",
];

/// The same nib where the terminal or its font lacks the box-drawing glyphs.
const NIB_ASCII: [&str; NIB_ROWS] = [
    "  +-------------+",
    "  |     >_      |",
    "  |      o      |",
    "  |      |      |",
    "   \\     |     /",
    "    \\    |    /",
    "     \\   |   /",
    "      \\  |  /",
    "       \\ | /",
    "        \\|/",
    "         v",
];

/// One hint: the prefix or command to type, what it does, and the one-word form the compact
/// tier uses.
struct Hint {
    key: &'static str,
    description: &'static str,
    short: &'static str,
    /// The built-in the hint names, when the hint names one rather than an input prefix.
    command: Option<&'static str>,
}

/// In the one-column order.
const HINTS: [Hint; 5] = [
    Hint {
        key: "/",
        description: "commands & skills",
        short: "commands",
        command: None,
    },
    Hint {
        key: "@",
        description: "files & resources",
        short: "files",
        command: None,
    },
    Hint {
        key: "!",
        description: "shell",
        short: "shell",
        command: None,
    },
    Hint {
        key: "/help",
        description: "everything",
        short: "everything",
        command: Some("help"),
    },
    Hint {
        key: "/resume",
        description: "earlier sessions",
        short: "sessions",
        command: Some("resume"),
    },
];

/// A styled run of one row, before the row is clipped to the width.
type Piece = (String, Style);

/// Where the block's text sits among the nib's rows.
#[derive(Clone, Copy)]
struct Slots {
    /// The nib row the tagline shares, when the tier draws it.
    tagline: Option<usize>,
    /// The nib row the update row is drawn on, when there is one.
    update: usize,
    /// The first nib row a hint is drawn on.
    hints: usize,
    /// Whether the hints are laid out in the two-column form.
    two_columns: bool,
}

const FULL_ONE_COLUMN: Slots = Slots {
    tagline: Some(3),
    update: 4,
    hints: 5,
    two_columns: false,
};

const FULL_TWO_COLUMN: Slots = Slots {
    tagline: Some(3),
    update: 4,
    hints: 5,
    two_columns: true,
};

const NARROW: Slots = Slots {
    tagline: None,
    update: 3,
    hints: 4,
    two_columns: false,
};

/// Whether the welcome block belongs on the main conversation's frame.
pub(crate) fn visible(app: &App) -> bool {
    app.viewing.is_none() && app.shown().is_pristine()
}

/// The welcome rows, at most `height` of them, fitted to `width`.
pub(crate) fn lines(app: &App, width: usize, height: usize) -> Vec<Line<'static>> {
    if !visible(app) || width == 0 || height == 0 {
        return Vec::new();
    }
    let shown = hints(|name| BUILTINS.iter().any(|builtin| builtin.name == name));
    let mut rows = block(app, &shown, width, height);
    if rows.len() > height {
        rows.drain(..rows.len() - height);
    }
    rows
}

/// The rows the welcome wants reserved for `available` rows: the tier's gate height, capped at
/// `available`.
pub(crate) fn reserved(width: usize, available: usize) -> usize {
    tier(width, available).gate().min(available)
}

/// The screen-reader text: two plain lines, no art and no box drawing.
pub(crate) fn plain() -> [String; 2] {
    [
        format!(
            "Fontaine {}. {TAGLINE} Type a task, or / for commands,",
            crate::build_version()
        ),
        "@ for files, ! for shell, /help for everything.".to_string(),
    ]
}

fn version() -> String {
    format!("v{}", crate::build_version())
}

/// What a frame of the given size draws.
#[derive(Clone, Copy)]
enum Tier {
    Full { two_columns: bool },
    Narrow,
    Compact,
}

impl Tier {
    /// The rows the tier needs on screen to be drawn whole.
    fn gate(self) -> usize {
        match self {
            Tier::Full { .. } => FULL_HEIGHT,
            Tier::Narrow => NIB_ROWS,
            Tier::Compact => COMPACT_ROWS,
        }
    }
}

fn tier(width: usize, height: usize) -> Tier {
    if width < NARROW_WIDTH || height < NIB_ROWS {
        Tier::Compact
    } else if width >= FULL_WIDTH && height >= FULL_HEIGHT {
        Tier::Full {
            two_columns: width >= TWO_COLUMN_WIDTH,
        }
    } else {
        Tier::Narrow
    }
}

fn block(app: &App, shown: &[&'static Hint], width: usize, height: usize) -> Vec<Line<'static>> {
    match tier(width, height) {
        Tier::Compact => compact_rows(app, shown, width),
        Tier::Full { two_columns } => {
            let slots = if two_columns {
                FULL_TWO_COLUMN
            } else {
                FULL_ONE_COLUMN
            };
            nib_rows(app, shown, width, slots)
        }
        Tier::Narrow => nib_rows(app, shown, width, NARROW),
    }
}

/// The hints whose built-in exists, `has` naming the commands this build has.
fn hints(has: impl Fn(&str) -> bool) -> Vec<&'static Hint> {
    HINTS
        .iter()
        .filter(|hint| hint.command.is_none_or(&has))
        .collect()
}

/// The width of the key column: the widest key of every hint in the block, plus a 2-space gap.
fn key_column(shown: &[&Hint]) -> usize {
    shown
        .iter()
        .map(|hint| hint.key.chars().count())
        .max()
        .unwrap_or(0)
        + KEY_GAP
}

fn nib(glyphs: Glyphs) -> &'static [&'static str; NIB_ROWS] {
    if glyphs == Glyphs::ASCII {
        &NIB_ASCII
    } else {
        &NIB_UNICODE
    }
}

fn nib_rows(app: &App, shown: &[&'static Hint], width: usize, slots: Slots) -> Vec<Line<'static>> {
    let accent = Style::default().fg(app.theme.accent);
    let dim = Style::default().add_modifier(Modifier::DIM);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let art = nib(app.transcript.glyphs);
    let keys = key_column(shown);
    let (first, second): (&[&Hint], &[&Hint]) = if slots.two_columns {
        shown.split_at(shown.len().min(COLUMN_ROWS))
    } else {
        (shown, &[])
    };
    // The first column's descriptions are padded to the second column's key, when there is one.
    let column = if slots.two_columns {
        DESCRIPTION_COLUMN + COLUMN_GAP
    } else {
        0
    };
    let mut rows: Vec<Line<'static>> = Vec::with_capacity(NIB_ROWS);
    for (i, glyphs) in art.iter().enumerate() {
        let mut text: Vec<Piece> = Vec::new();
        if i == NAME_ROW {
            text.push(("fontaine".to_string(), bold));
            text.push(("  ".to_string(), Style::default()));
            text.push((version(), dim));
        } else if slots.tagline == Some(i) {
            text.push((TAGLINE.to_string(), dim));
        } else if i == slots.update {
            if let Some(pieces) = update_pieces(app, keys, accent, dim) {
                text.extend(pieces);
            }
        } else if let Some(k) = i.checked_sub(slots.hints) {
            if let Some(hint) = first.get(k) {
                hint_pieces(&mut text, hint, keys, column, accent, dim);
            }
            if let Some(hint) = second.get(k) {
                hint_pieces(&mut text, hint, keys, 0, accent, dim);
            }
        }
        let prefix = if text.is_empty() {
            (*glyphs).to_string()
        } else {
            format!("{:<width$}", glyphs, width = TEXT_COLUMN)
        };
        let mut pieces = vec![(prefix, accent)];
        pieces.append(&mut text);
        rows.push(line(pieces, width));
    }
    rows
}

/// One hint's pieces: the key in the accent colour, left-aligned in `keys`, then its
/// description dimmed and padded to `description`.
fn hint_pieces(
    pieces: &mut Vec<Piece>,
    hint: &Hint,
    keys: usize,
    description: usize,
    accent: Style,
    dim: Style,
) {
    pieces.push((hint.key.to_string(), accent));
    let pad = keys.saturating_sub(hint.key.chars().count());
    pieces.push((" ".repeat(pad), dim));
    pieces.push((hint.description.to_string(), dim));
    let rest = description.saturating_sub(hint.description.chars().count());
    pieces.push((" ".repeat(rest), dim));
}

fn compact_rows(app: &App, shown: &[&'static Hint], width: usize) -> Vec<Line<'static>> {
    let accent = Style::default().fg(app.theme.accent);
    let dim = Style::default().add_modifier(Modifier::DIM);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut second = vec![("  ".to_string(), Style::default())];
    match update_pieces(app, key_column(shown), accent, dim) {
        Some(pieces) => second.extend(pieces),
        None => second.push((TAGLINE.to_string(), dim)),
    }
    vec![
        line(
            vec![
                ("  ".to_string(), Style::default()),
                ("fontaine".to_string(), bold),
                ("  ".to_string(), Style::default()),
                (version(), dim),
            ],
            width,
        ),
        line(second, width),
        Line::default(),
        line(compact_hint_pieces(shown, width, accent, dim), width),
    ]
}

/// The update row's pieces: an available build keeps the `/update` key in the hint column so
/// `install …` lines up with the descriptions, and the other states are one dim run. `None` when
/// there is nothing to show.
fn update_pieces(app: &App, keys: usize, accent: Style, dim: Style) -> Option<Vec<Piece>> {
    const KEY: &str = "/update";
    match &app.update {
        UpdateState::Idle => None,
        UpdateState::Available { version } => Some(vec![
            (KEY.to_string(), accent),
            (" ".repeat(keys.saturating_sub(KEY.chars().count())), dim),
            (format!("install {version}"), dim),
        ]),
        UpdateState::Updating => Some(vec![("updating…".to_string(), dim)]),
        UpdateState::Installed { version } => Some(vec![(
            format!("updated to {version} · restart to use it"),
            dim,
        )]),
        UpdateState::Staged { version } => Some(vec![(
            format!("{version} staged · installs when you quit"),
            dim,
        )]),
    }
}

/// The compact tier's one hint row: whole trailing clauses, with their separators, are dropped
/// until what is left fits `width`.
fn compact_hint_pieces(shown: &[&Hint], width: usize, accent: Style, dim: Style) -> Vec<Piece> {
    const SEPARATOR: &str = " · ";
    let mut pieces = Vec::new();
    let mut used = 0;
    for (i, hint) in shown.iter().enumerate() {
        let clause = format!("{} {}", hint.key, hint.short);
        let length = clause.chars().count();
        if i > 0 {
            let separator = SEPARATOR.chars().count();
            if used + separator + length > width {
                break;
            }
            pieces.push((SEPARATOR.to_string(), dim));
            used += separator;
        }
        pieces.push((hint.key.to_string(), accent));
        pieces.push((" ".to_string(), dim));
        pieces.push((hint.short.to_string(), dim));
        used += length;
    }
    pieces
}

/// One row clipped to `width`; the ellipsis a cut leaves keeps the style of the run it lands in.
fn line(pieces: Vec<Piece>, width: usize) -> Line<'static> {
    let plain: String = pieces.iter().map(|(text, _)| text.as_str()).collect();
    let kept = clip(&plain, width);
    if kept == plain {
        return Line::from(
            pieces
                .into_iter()
                .filter(|(text, _)| !text.is_empty())
                .map(|(text, style)| Span::styled(text, style))
                .collect::<Vec<_>>(),
        );
    }
    if kept.is_empty() {
        return Line::default();
    }
    // `clip` kept `width - 1` characters and the ellipsis.
    let mut left = kept.chars().count() - 1;
    let mut spans = Vec::new();
    for (text, style) in pieces {
        if left == 0 {
            break;
        }
        let count = text.chars().count();
        if count <= left {
            if !text.is_empty() {
                spans.push(Span::styled(text, style));
            }
            left -= count;
        } else {
            spans.push(Span::styled(
                text.chars().take(left).collect::<String>(),
                style,
            ));
            left = 0;
        }
    }
    let cut = spans.last().map_or_else(Style::default, |span| span.style);
    spans.push(Span::styled("…".to_string(), cut));
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontaine_sdk::core::config::PermissionMode;
    use fontaine_sdk::core::turn::SessionEvent;

    fn app() -> App {
        App::new(PermissionMode::Manual, "model".into())
    }

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn texts(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(text).collect()
    }

    fn style_of(line: &Line<'_>, content: &str) -> Style {
        line.spans
            .iter()
            .find(|s| s.content.as_ref() == content)
            .unwrap_or_else(|| panic!("no span {content:?} in {:?}", text(line)))
            .style
    }

    #[test]
    fn the_full_tier_draws_the_nib_name_tagline_and_two_hint_columns() {
        let rows = texts(&lines(&app(), 80, 20));
        assert_eq!(rows.len(), NIB_ROWS, "{rows:?}");
        assert_eq!(rows[0], NIB_UNICODE[0]);
        assert!(
            rows[2].contains(&format!("fontaine  v{}", crate::build_version())),
            "{:?}",
            rows[2]
        );
        assert!(
            rows[3].contains("A coding agent you can walk away from."),
            "{:?}",
            rows[3]
        );
        assert!(
            rows[5].contains("/        commands & skills")
                && rows[5].contains("/help    everything"),
            "{:?}",
            rows[5]
        );
        assert!(
            rows[6].contains("@        files & resources")
                && rows[6].contains("/resume  earlier sessions"),
            "{:?}",
            rows[6]
        );
        assert!(
            rows[7].contains("!        shell") && !rows[7].contains("/resume"),
            "{:?}",
            rows[7]
        );
        assert!(rows.iter().all(|row| row.chars().count() <= 80), "{rows:?}");
    }

    #[test]
    fn the_narrow_tier_drops_the_tagline_and_stacks_the_hints() {
        let rows = texts(&lines(&app(), 56, 14));
        assert_eq!(rows.len(), NIB_ROWS, "{rows:?}");
        assert!(rows[2].contains("fontaine"), "{:?}", rows[2]);
        assert!(
            rows.iter().all(|row| !row.contains("A coding agent")),
            "{rows:?}"
        );
        for (row, hint) in rows[4..9].iter().zip(HINTS.iter()) {
            assert!(
                row.contains(&format!(
                    "{}{}{}",
                    hint.key,
                    " ".repeat(9 - hint.key.len()),
                    hint.description
                )),
                "{row:?} should carry {}",
                hint.key
            );
        }
        assert!(rows.iter().all(|row| row.chars().count() <= 56), "{rows:?}");
    }

    #[test]
    fn the_compact_tier_draws_four_rows_without_art() {
        let rows = texts(&lines(&app(), 80, 8));
        let expected_version = format!("  fontaine  v{}", crate::build_version());
        assert_eq!(
            rows,
            [
                expected_version,
                "  A coding agent you can walk away from.".to_string(),
                String::new(),
                "/ commands · @ files · ! shell · /help everything · /resume sessions".to_string(),
            ]
        );
        let narrow = texts(&lines(&app(), 40, 20));
        assert_eq!(narrow.len(), COMPACT_ROWS);
        assert_eq!(narrow[3], "/ commands · @ files · ! shell");
    }

    #[test]
    fn a_full_tier_between_64_and_75_columns_stacks_the_hints_and_keeps_the_tagline() {
        let rows = texts(&lines(&app(), 64, 20));
        assert_eq!(rows.len(), NIB_ROWS);
        assert!(
            rows[3].contains("A coding agent you can walk away from."),
            "{:?}",
            rows[3]
        );
        assert!(
            rows[5].contains("/        commands & skills") && !rows[5].contains("/help"),
            "{:?}",
            rows[5]
        );
        assert!(
            rows[9].contains("/resume  earlier sessions"),
            "{:?}",
            rows[9]
        );
        assert!(rows.iter().all(|row| row.chars().count() <= 64), "{rows:?}");

        // One column wider and the two-column row is whole.
        let wide = texts(&lines(&app(), 76, 20));
        assert!(
            wide[6].ends_with("@        files & resources      /resume  earlier sessions"),
            "{:?}",
            wide[6]
        );
        assert!(wide.iter().all(|row| row.chars().count() <= 76), "{wide:?}");
    }

    #[test]
    fn the_compact_hint_line_drops_whole_trailing_clauses_to_fit() {
        let app = app();
        for (width, expected) in [
            (44, "/ commands · @ files · ! shell"),
            (34, "/ commands · @ files · ! shell"),
            (20, "/ commands · @ files"),
            (10, "/ commands"),
        ] {
            let rows = texts(&lines(&app, width, 20));
            assert_eq!(rows[3], expected, "at {width} columns");
            assert!(rows[3].chars().count() <= width, "at {width} columns");
            assert!(!rows[3].contains('…'), "at {width} columns");
            assert!(
                HINTS.iter().any(|hint| rows[3].starts_with(hint.key)),
                "at {width} columns"
            );
        }
        // Narrower than the first clause the line is clipped like any other.
        let tiny = texts(&lines(&app, 6, 20));
        assert_eq!(tiny[3], "/ com…");
    }

    #[test]
    fn a_short_height_keeps_the_bottom_rows() {
        let app = app();
        let two = texts(&lines(&app, 80, 2));
        assert_eq!(two.len(), 2);
        assert_eq!(
            two[1],
            "/ commands · @ files · ! shell · /help everything · /resume sessions"
        );
        let one = texts(&lines(&app, 80, 1));
        assert_eq!(one.len(), 1);
        assert!(one[0].starts_with("/ commands"));
        assert!(lines(&app, 0, 20).is_empty());
        assert!(lines(&app, 80, 0).is_empty());
    }

    #[test]
    fn the_ascii_glyph_flag_swaps_the_nib() {
        let mut app = app();
        app.transcript.glyphs = Glyphs::ASCII;
        let rows = texts(&lines(&app, 80, 20));
        for (row, art) in rows.iter().zip(NIB_ASCII.iter()) {
            assert!(row.starts_with(art), "{row:?} should start with {art:?}");
        }
        let all = rows.join("\n");
        for glyph in ['╭', '●', '∨', '╲', '│'] {
            assert!(
                !all.contains(glyph),
                "{glyph:?} reached the ASCII nib: {all}"
            );
        }
        assert!(rows[0].starts_with("  +-------------+"), "{:?}", rows[0]);
        assert!(rows[2].contains('o'), "{:?}", rows[2]);
        assert!(rows[10].starts_with("         v"), "{:?}", rows[10]);
    }

    #[test]
    fn the_nib_keys_and_name_carry_the_theme_and_emphasis() {
        let app = app();
        let accent = Style::default().fg(app.theme.accent);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let rows = lines(&app, 80, 20);
        assert_eq!(rows[0].spans[0].style, accent, "the nib");
        assert_eq!(style_of(&rows[2], "fontaine"), bold);
        assert_eq!(
            style_of(&rows[2], &format!("v{}", crate::build_version())),
            dim
        );
        assert_eq!(rows[3].spans.last().unwrap().style, dim, "the tagline");
        assert_eq!(style_of(&rows[5], "/"), accent, "a hint key");
        assert_eq!(style_of(&rows[5], "/help"), accent, "a hint key");
        let description = rows[5]
            .spans
            .iter()
            .find(|s| s.content.contains("commands & skills"))
            .expect("the first hint's description");
        assert_eq!(description.style, dim);
    }

    #[test]
    fn a_missing_builtin_drops_its_hint_from_every_layout() {
        let missing: Vec<&Hint> = hints(|name| name != "help" && name != "resume");
        assert_eq!(
            missing.iter().map(|h| h.key).collect::<Vec<_>>(),
            ["/", "@", "!"]
        );
        let app = app();
        let accent = Style::default().fg(app.theme.accent);
        let dim = Style::default().add_modifier(Modifier::DIM);

        let compact = line(compact_hint_pieces(&missing, 80, accent, dim), 80);
        assert_eq!(text(&compact), "/ commands · @ files · ! shell");

        let narrow = nib_rows(&app, &missing, 80, NARROW);
        let narrow = texts(&narrow);
        assert!(
            narrow
                .iter()
                .all(|row| !row.contains("/help") && !row.contains("/resume")),
            "{narrow:?}"
        );
        // The key column narrows to the keys that are left.
        assert!(narrow[4].contains("/  commands & skills"), "{narrow:?}");
        assert!(narrow[6].contains("!  shell"), "{narrow:?}");
        assert!(
            narrow[7..].iter().all(|row| !row.contains("shell")),
            "{narrow:?}"
        );

        let columns = nib_rows(&app, &missing, 80, FULL_TWO_COLUMN);
        let columns = texts(&columns);
        assert!(
            columns
                .iter()
                .all(|row| !row.contains("/help") && !row.contains("/resume")),
            "{columns:?}"
        );
        assert!(columns[5].contains("/  commands & skills"), "{columns:?}");
        assert!(columns[7].contains("!  shell"), "{columns:?}");
    }

    #[test]
    fn the_welcome_hides_while_viewing_an_agent_or_after_an_entry() {
        let mut app = app();
        assert!(visible(&app));
        app.view(Some("agent-1".into()));
        assert!(!visible(&app), "a viewed agent never gets the welcome");
        app.view(None);
        app.transcript
            .on_event(SessionEvent::AssistantDelta("hi".into()));
        assert!(!visible(&app));
        assert!(lines(&app, 80, 20).is_empty());
    }

    #[test]
    fn the_reserved_rows_are_the_tier_gate_capped_by_what_is_available() {
        assert_eq!(reserved(80, 20), FULL_HEIGHT);
        assert_eq!(reserved(76, 13), FULL_HEIGHT);
        assert_eq!(reserved(80, 12), NIB_ROWS);
        assert_eq!(reserved(56, 20), NIB_ROWS);
        assert_eq!(reserved(80, 10), COMPACT_ROWS);
        assert_eq!(reserved(44, 20), COMPACT_ROWS);
        assert_eq!(reserved(80, 2), 2);
        assert_eq!(reserved(80, 0), 0);
    }

    fn with_update(state: UpdateState) -> App {
        let mut app = app();
        app.update = state;
        app
    }

    fn available() -> UpdateState {
        UpdateState::Available {
            version: "v0.4.1".into(),
        }
    }

    #[test]
    fn an_available_build_is_drawn_on_the_full_rows_free_line() {
        let app = with_update(available());
        let rows = texts(&lines(&app, 80, 20));
        assert_eq!(rows.len(), NIB_ROWS, "{rows:?}");
        assert!(rows[2].contains("fontaine"), "{:?}", rows[2]);
        assert!(
            rows[3].contains("A coding agent you can walk away from."),
            "{:?}",
            rows[3]
        );
        assert!(rows[4].contains("/update  install v0.4.1"), "{:?}", rows[4]);
        assert!(
            rows[5].contains("/        commands & skills"),
            "{:?}",
            rows[5]
        );
        assert!(rows.iter().all(|row| row.chars().count() <= 80), "{rows:?}");
    }

    #[test]
    fn the_narrow_tier_draws_the_update_row_where_the_tagline_would_be() {
        let app = with_update(available());
        let rows = texts(&lines(&app, 56, 14));
        assert!(rows[3].contains("/update  install v0.4.1"), "{:?}", rows[3]);
        assert!(
            rows.iter().all(|row| !row.contains("A coding agent")),
            "{rows:?}"
        );
        for (row, hint) in rows[4..9].iter().zip(HINTS.iter()) {
            assert!(
                row.contains(hint.description),
                "{row:?} should carry {}",
                hint.key
            );
        }
        assert!(rows.iter().all(|row| row.chars().count() <= 56), "{rows:?}");
    }

    #[test]
    fn the_compact_tier_draws_the_update_row_in_place_of_the_tagline() {
        let app = with_update(available());
        let rows = texts(&lines(&app, 80, 8));
        assert_eq!(rows.len(), COMPACT_ROWS);
        assert!(rows[0].contains("fontaine"), "{:?}", rows[0]);
        assert_eq!(rows[1], "  /update  install v0.4.1");
        assert!(
            rows.iter().all(|row| !row.contains("A coding agent")),
            "{rows:?}"
        );
        assert!(rows[3].contains("/ commands"), "{:?}", rows[3]);
    }

    #[test]
    fn an_idle_update_leaves_every_row_as_it_was() {
        let app = app();
        for (width, height) in [(80, 20), (56, 14), (80, 8), (40, 20)] {
            let rows = texts(&lines(&app, width, height));
            assert!(
                rows.iter().all(|row| !row.contains("/update")),
                "{width}x{height}: {rows:?}"
            );
        }
    }

    #[test]
    fn every_other_update_state_draws_its_own_line() {
        let cases = [
            (UpdateState::Updating, "updating…"),
            (
                UpdateState::Installed {
                    version: "v0.4.1".into(),
                },
                "updated to v0.4.1 · restart to use it",
            ),
            (
                UpdateState::Staged {
                    version: "v0.4.1".into(),
                },
                "v0.4.1 staged · installs when you quit",
            ),
        ];
        for (state, expected) in cases {
            let app = with_update(state.clone());
            let rows = texts(&lines(&app, 80, 20));
            assert!(rows[4].contains(expected), "{state:?}: {:?}", rows[4]);
            assert!(rows[3].contains("A coding agent"), "{state:?}");
            assert!(rows[5].contains("commands & skills"), "{state:?}");
        }
    }

    #[test]
    fn the_update_row_puts_the_key_in_the_accent_colour_and_the_rest_dim() {
        let app = with_update(available());
        let accent = Style::default().fg(app.theme.accent);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let rows = lines(&app, 80, 20);
        assert_eq!(style_of(&rows[4], "/update"), accent);
        let description = rows[4]
            .spans
            .iter()
            .find(|s| s.content.contains("install v0.4.1"))
            .expect("the description");
        assert_eq!(description.style, dim);

        for state in [
            UpdateState::Updating,
            UpdateState::Installed {
                version: "v0.4.1".into(),
            },
            UpdateState::Staged {
                version: "v0.4.1".into(),
            },
        ] {
            let rows = lines(&with_update(state.clone()), 80, 20);
            let row = &rows[4];
            assert!(
                row.spans[1..].iter().all(|s| s.style == dim),
                "{state:?}: {row:?}"
            );
        }
    }

    #[test]
    fn the_update_row_is_clipped_with_an_ellipsis_and_never_exceeds_the_width() {
        for state in [
            UpdateState::Installed {
                version: "v0.4.1".into(),
            },
            UpdateState::Staged {
                version: "v0.4.1".into(),
            },
        ] {
            let rows = texts(&lines(&with_update(state.clone()), 45, 20));
            assert!(rows[3].ends_with('…'), "{state:?}: {:?}", rows[3]);
            assert!(rows[3].chars().count() <= 45, "{state:?}: {:?}", rows[3]);
        }
        // The 42-column available row is whole at 45 columns.
        let available = with_update(available());
        let rows = texts(&lines(&available, 45, 20));
        assert!(rows[3].ends_with("install v0.4.1"), "{:?}", rows[3]);
        assert!(!rows[3].contains('…'), "{:?}", rows[3]);
        assert_eq!(rows[3].chars().count(), 42);

        // In a compact frame it is 25 columns wide, so it clips below that.
        let whole = texts(&lines(&available, 25, 8));
        assert_eq!(whole[1], "  /update  install v0.4.1");
        let clipped = texts(&lines(&available, 24, 8));
        assert_eq!(clipped[1].chars().count(), 24);
        assert!(clipped[1].ends_with('…'), "{:?}", clipped[1]);
    }

    #[test]
    fn the_update_row_hides_with_the_welcome() {
        let mut app = with_update(available());
        app.view(Some("agent-1".into()));
        assert!(lines(&app, 80, 20).is_empty());
        app.view(None);
        app.transcript
            .on_event(SessionEvent::AssistantDelta("hi".into()));
        assert!(lines(&app, 80, 20).is_empty());
    }

    #[test]
    fn the_screen_reader_text_is_two_plain_lines_with_the_build_version() {
        let lines = plain();
        assert_eq!(
            lines,
            [
                format!(
                    "Fontaine {}. A coding agent you can walk away from. Type a task, or / for commands,",
                    crate::build_version()
                ),
                "@ for files, ! for shell, /help for everything.".to_string(),
            ]
        );
        for line in &lines {
            assert!(line.is_ascii(), "{line:?}");
        }
    }
}
