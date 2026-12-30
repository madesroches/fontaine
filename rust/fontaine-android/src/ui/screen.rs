//! The root window and the frame's layout pieces the screens share: the wrapped text layout and
//! the field that stands in for a text input.

use std::ffi::CString;

use super::home::{home, scan};
use super::imgui::{FontPtr, Ui, VarVec2, Vec2, cstr, flag, v2};
use super::overlays::overlays;
use super::session::session;
use super::state::{Frame, Selecting, Tap, UiState};
use super::widgets::{
    BRIGHT, LONG_PRESS_SECS, OVERLAY_FLAGS, SELECTION, WINDOW_FLAGS, caption, colored, gap,
    half_line, heading, primary_button, primary_button_sized, secondary_button,
};
use crate::app::{Screen, View};
use crate::chrome::Chrome;
use crate::field::Field;
use crate::layout::{self, ChromeRects, Rect};

/// Draws the whole screen into a window covering the display minus the system's insets.
///
/// Must run between `igNewFrame` and `igRender` on the thread that owns the ImGui context, which
/// is the one place the frame token is made.
pub fn draw(view: &View<'_>, frame: &Frame<'_>, state: &mut UiState) -> Vec<Tap> {
    // SAFETY: the caller's frame bracket is the contract of this function, stated above.
    let ui = unsafe { Ui::assume_frame_open() };
    let ui = &ui;
    #[cfg(test)]
    super::widgets::ITEM_RECTS.with(|rects| rects.borrow_mut().clear());
    let mut taps = Vec::new();
    let in_session = matches!(view.screen, Screen::Session);
    let (pos, size) = layout::safe_rect(frame.display, frame.insets);
    ui.set_next_window_pos(v2(pos.0, pos.1), v2(0.0, 0.0));
    ui.set_next_window_size(v2(size.0, size.1));
    let window = {
        // The padding is pushed only around the begin, which is where the window reads it.
        let _padding = ui.style_var_vec2(VarVec2::WindowPadding, v2(frame.margin, frame.margin));
        // The transcript scrolls itself; the window under it never does.
        let flags = flag::NO_BRING_TO_FRONT_ON_FOCUS
            | if in_session {
                OVERLAY_FLAGS
            } else {
                WINDOW_FLAGS
            };
        ui.window("fontaine", flags)
    };
    // The session shows a notice under its pill instead.
    if !in_session && let Some(notice) = view.notice {
        colored(ui, [1.0, 0.8, 0.3, 1.0], notice);
        gap(ui, half_line(ui));
    }
    if !matches!(view.screen, Screen::Home) {
        state.managing = false;
    }
    if !in_session {
        state.dock_h = 0.0;
        state.composer_h = 0.0;
        state.chrome = state.chrome.left_session();
        // The selection indexes the session's blocks, so it must not outlive leaving them.
        state.clear_block_selection();
        state.press_owned = false;
        state.swipe_back.disarm();
        state.touch_cancelled = false;
        state.transcript_rect = None;
        state.last_scale = None;
        state.last_line = None;
    }
    let mut blocks = None;
    match view.screen {
        Screen::Home => home(ui, view, state, &mut taps),
        Screen::Scan => scan(ui, frame, state, &mut taps),
        Screen::Confirm { host } => {
            heading(ui, &format!("Pair with {host}?"));
            caption(
                ui,
                "The terminal on that machine will ask you to confirm before this phone is paired.",
            );
            gap(ui, half_line(ui));
            if primary_button(ui, "Pair") {
                taps.push(Tap::ConfirmPairing);
            }
            if secondary_button(ui, "Cancel") {
                taps.push(Tap::DeclinePairing);
            }
        }
        Screen::Pairing { host, bound } => {
            if *bound {
                heading(ui, &format!("Waiting for {host} to connect…"));
                caption(ui, "The session connects to this app while it is open.");
            } else {
                heading(ui, &format!("Waiting for {host} to confirm"));
                caption(ui, "Answer y in the host terminal.");
            }
            gap(ui, half_line(ui));
            if secondary_button(ui, "Cancel") {
                taps.push(Tap::Back);
            }
        }
        Screen::Session => blocks = Some(session(ui, view, frame, state, &mut taps)),
        Screen::Error(message) => {
            colored(ui, [1.0, 0.45, 0.4, 1.0], message);
            gap(ui, half_line(ui));
            if secondary_button(ui, "Back") {
                taps.push(Tap::Back);
            }
        }
    }
    drop(window);
    if let Some(blocks) = blocks {
        overlays(ui, view, frame, state, &blocks, &mut taps);
    } else if ui.is_popup_open("drawer") {
        // Leaving from the drawer: the modal is only drawn on the session, and an open one that
        // is not drawn still blocks every tap on the other screens.
        ui.close_all_popups();
    }
    taps
}

/// The display minus the system's insets, as the floating parts are laid out in it.
pub(super) fn safe_area(frame: &Frame<'_>) -> Rect {
    let (pos, size) = layout::safe_rect(frame.display, frame.insets);
    Rect {
        x: pos.0,
        y: pos.1,
        w: size.0,
        h: size.1,
    }
}

/// Smallest the composer is taken to be while it opens, before its height has been measured.
const COMPOSER_MIN_DP: f32 = 76.0;

pub(super) fn chrome_of(frame: &Frame<'_>, state: &UiState) -> ChromeRects {
    let composer_h = if state.chrome == Chrome::Composing {
        state.composer_h.max(COMPOSER_MIN_DP * frame.scale)
    } else {
        0.0
    };
    layout::chrome_rects(safe_area(frame), frame.scale, composer_h, state.dock_h)
}

/// Whether the press landed inside the rect, limited to the part of it the current window shows:
/// a field scrolled partly out of view is not tappable where it is cut off.
fn mouse_clicked_in(ui: &Ui<'_>, min: Vec2, max: Vec2) -> bool {
    let list = ui.draw_list();
    let (clip_min, clip_max) = (list.clip_rect_min(), list.clip_rect_max());
    let at = ui.io().mouse_clicked_pos(0);
    let (min, max) = (
        v2(min.x.max(clip_min.x), min.y.max(clip_min.y)),
        v2(max.x.min(clip_max.x), max.y.min(clip_max.y)),
    );
    at.x >= min.x && at.x <= max.x && at.y >= min.y && at.y <= max.y
}

/// One visual line of wrapped text: the bytes drawn on it, without the blanks the wrap skipped or
/// the newline that ended it.
struct Line {
    start: usize,
    end: usize,
}

/// The wrapped layout ImGui gives `text` at one width, and the maps between byte offsets and
/// points. Drawing and hit-testing both go through it so they cannot disagree.
struct Layout<'ui> {
    text: String,
    body: CString,
    font: FontPtr<'ui>,
    size: f32,
    wrap: f32,
    lines: Vec<Line>,
}

impl<'ui> Layout<'ui> {
    /// Follows the line loop of `ImFont::RenderText`, which `ImDrawList_AddText_FontPtr` runs, so
    /// the lines are the ones it draws.
    fn new(ui: &'ui Ui<'_>, text: &str, wrap: f32) -> Self {
        let mut layout = Layout {
            text: text.replace('\0', ""),
            body: cstr(text),
            font: ui.font_ptr(),
            size: ui.font_size(),
            wrap,
            lines: Vec::new(),
        };
        layout.wrap_lines(ui);
        layout
    }

    fn wrap_lines(&mut self, ui: &Ui<'_>) {
        let len = self.text.len();
        let mut line_start = 0;
        let mut s = 0;
        let mut wrap_end: Option<usize> = None;
        while s < len {
            let end = *wrap_end.get_or_insert_with(|| {
                self.font
                    .calc_word_wrap_position(self.size, &self.body, s, len, self.wrap)
            });
            if s >= end {
                self.lines.push(Line {
                    start: line_start,
                    end: s,
                });
                let next = ui.word_wrap_next_line_start(&self.body, s, len);
                // A wrap on a character that does not fit starts the next line on that
                // character; a newline or blanks are skipped by `next`. Only a line that ended
                // where it began and skipped nothing takes one character, so a wrap narrower
                // than one character still advances.
                s = if next > s {
                    next
                } else if s > line_start {
                    s
                } else {
                    let c = self.text[s..].chars().next().expect("s is inside the text");
                    s + c.len_utf8()
                }
                .min(len);
                line_start = s;
                wrap_end = None;
                continue;
            }
            let c = self.text[s..].chars().next().expect("s is inside the text");
            s += c.len_utf8();
            if c == '\n' {
                self.lines.push(Line {
                    start: line_start,
                    end: s - 1,
                });
                line_start = s;
            }
        }
        if line_start < len || self.lines.is_empty() || self.text.ends_with('\n') {
            self.lines.push(Line {
                start: line_start,
                end: len,
            });
        }
    }

    fn height(&self) -> f32 {
        self.lines.len() as f32 * self.size
    }

    /// Unrounded, as the draw uses.
    fn width(&self, from: usize, to: usize) -> f32 {
        self.font.calc_text_size(self.size, &self.body, from, to).x
    }

    fn line_of(&self, idx: usize) -> usize {
        self.lines
            .iter()
            .rposition(|line| line.start <= idx)
            .unwrap_or(0)
    }

    /// Offset from the text origin of the top of the caret at byte `idx`.
    fn caret(&self, idx: usize) -> (f32, f32) {
        let row = self.line_of(idx);
        let line = &self.lines[row];
        (
            self.width(line.start, idx.min(line.end)),
            row as f32 * self.size,
        )
    }

    /// The boxes behind the selected range, as offsets from the text origin.
    fn selection_boxes(&self, range: std::ops::Range<usize>) -> Vec<(f32, f32, f32, f32)> {
        let mut boxes = Vec::new();
        for (row, line) in self.lines.iter().enumerate() {
            let limit = self
                .lines
                .get(row + 1)
                .map_or(self.text.len(), |next| next.start);
            if range.start >= limit.max(line.end) || range.end <= line.start {
                continue;
            }
            let from = range.start.max(line.start);
            let to = range.end.min(line.end).max(from);
            let left = self.width(line.start, from);
            let mut right = self.width(line.start, to);
            if range.end > line.end && line.end < limit {
                // Text between this line's end and the next line's start is a newline or skipped
                // blank; a soft wrap has none, so it gets no sliver.
                right += self.size * 0.25;
            }
            let top = row as f32 * self.size;
            boxes.push((left, top, right, top + self.size));
        }
        boxes
    }

    /// The byte offset nearest the point, given as an offset from the text origin.
    fn hit(&self, dx: f32, dy: f32) -> usize {
        let row = ((dy / self.size).floor().max(0.0) as usize).min(self.lines.len() - 1);
        let line = &self.lines[row];
        let mut previous = 0.0;
        for (at, c) in self.text[line.start..line.end].char_indices() {
            let next = self.width(line.start, line.start + at + c.len_utf8());
            if dx < (previous + next) * 0.5 {
                return line.start + at;
            }
            previous = next;
        }
        line.end
    }
}

/// A framed, wrapped text area standing in for a text input: the soft keyboard types into
/// `field` outside ImGui. A tap places the cursor and opens the keyboard; holding it selects a
/// word, or dragging after the hold selects a range, and either opens the edit menu.
pub(super) fn field_frame(
    ui: &Ui<'_>,
    id: &str,
    field: &Field,
    hint: &str,
    state: &mut UiState,
    taps: &mut Vec<Tap>,
    width: f32,
) {
    let style = ui.style();
    let (pad_x, pad_y) = style.frame_padding();
    let border = style.frame_border_size();
    // Whole pixels, so the wrap is the same at every use; valid while the padding is at least the
    // frame border.
    let wrap = (width.floor() - 2.0 * pad_x).max(1.0);
    let layout = Layout::new(ui, field.as_str(), wrap);
    let hint_layout = field.is_empty().then(|| Layout::new(ui, hint, wrap));
    let shown = hint_layout.as_ref().unwrap_or(&layout);
    let line_h = ui.text_line_height();
    let height = shown.height().max(line_h) + 2.0 * pad_y + 2.0 * border;
    let min = ui.cursor_screen_pos();
    let max = v2(min.x + width, min.y + height);
    let mut origin = v2(min.x + pad_x, min.y + pad_y);
    let child = ui.child(
        id,
        v2(width, height),
        flag::CHILD_FRAME_STYLE,
        flag::NO_SCROLLBAR | flag::NO_SCROLL_WITH_MOUSE,
    );
    if child.visible() {
        // The wrap is the layout's, so the text breaks where the layout says.
        let at = ui.cursor_screen_pos();
        origin = v2(at.x.trunc(), at.y.trunc());
        let list = ui.draw_list();
        if let Some(range) = field.selection() {
            let color = ui.color_u32(SELECTION);
            for (left, top, right, bottom) in layout.selection_boxes(range) {
                list.add_rect_filled(
                    v2(origin.x + left, origin.y + top),
                    v2(origin.x + right, origin.y + bottom),
                    color,
                    0.0,
                );
            }
        }
        if let Some(range) = field.composing()
            && !field.is_empty()
        {
            let color = ui.color_u32(BRIGHT);
            for (left, _, right, bottom) in layout.selection_boxes(range) {
                let y = origin.y + bottom - 1.0;
                list.add_line(v2(origin.x + left, y), v2(origin.x + right, y), color, 1.5);
            }
        }
        let tint = if field.is_empty() {
            [0.55, 0.55, 0.55, 1.0]
        } else {
            BRIGHT
        };
        list.add_text_font(
            shown.font,
            shown.size,
            origin,
            ui.color_u32(tint),
            &shown.body,
            shown.wrap,
        );
        let (x, y) = layout.caret(field.cursor());
        list.add_line(
            v2(origin.x + x, origin.y + y),
            v2(origin.x + x, origin.y + y + layout.size),
            ui.color_u32(BRIGHT),
            1.5,
        );
        ui.dummy(v2(wrap, shown.height().max(line_h)));
    }
    drop(child);

    let menu = format!("{id}-menu");
    let index_at = |at: Vec2| layout.hit(at.x - origin.x, at.y - origin.y);
    let io = ui.io();
    let popup_open = ui.is_popup_open(&menu);
    let press_here = mouse_clicked_in(ui, min, max);
    let down = ui.is_mouse_down(0);
    let released = ui.is_mouse_released(0);
    let held = io.mouse_down_duration(0);
    if !down && !released {
        state.selecting = None;
    }
    if press_here
        && !popup_open
        && state.selecting.is_none()
        && down
        && held >= LONG_PRESS_SECS
        && !ui.is_mouse_dragging(0)
    {
        state.selecting = Some(Selecting {
            anchor: index_at(io.mouse_clicked_pos(0)),
            moved: false,
        });
    }
    if let Some(selecting) = state.selecting.as_mut()
        && down
        && ui.is_mouse_dragging(0)
    {
        selecting.moved = true;
        taps.push(Tap::SelectRange(selecting.anchor, index_at(ui.mouse_pos())));
    }
    if released && let Some(selecting) = state.selecting.take() {
        if !selecting.moved {
            let anchor = selecting.anchor;
            let inside = field
                .selection()
                .is_some_and(|range| range.start <= anchor && anchor <= range.end);
            if !inside {
                let word = field.word_range_at(anchor);
                taps.push(Tap::SelectRange(word.start, word.end));
            }
        }
        ui.open_popup(&menu);
    }
    // `igIsMouseDragging` is false once the button is up, so the release frame asks whether
    // the finger ever moved past the threshold instead.
    if press_here
        && !popup_open
        && released
        && io.mouse_down_duration_prev(0) < LONG_PRESS_SECS
        && !ui.is_mouse_drag_past_threshold(0)
    {
        taps.push(Tap::MoveCursor(index_at(ui.mouse_pos())));
    }
    // The popup is drawn after the release check above, so a tap on its entry, which sits over
    // the field, still sees it open and does not also count as a tap on the field.
    if let Some(_popup) = ui.popup(&menu, 0) {
        // Buttons, not selectables: the release that ends the long press cannot trigger
        // them, only a fresh tap can.
        if field.selection().is_some() {
            if primary_button_sized(ui, "Cut", 0.0) {
                taps.push(Tap::Cut);
                ui.close_current_popup();
            }
            if primary_button_sized(ui, "Copy", 0.0) {
                taps.push(Tap::Copy);
                ui.close_current_popup();
            }
        }
        if primary_button_sized(ui, "Paste", 0.0) {
            taps.push(Tap::PasteField);
            ui.close_current_popup();
        }
        if primary_button_sized(ui, "Select all", 0.0) {
            taps.push(Tap::SelectAll);
            ui.close_current_popup();
        }
    }
}
