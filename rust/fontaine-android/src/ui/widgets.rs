//! The palette and the drawing helpers every screen shares.

use super::imgui::{Col, ComboToken, Ui, flag, v2};
use crate::layout::Rect;

pub(super) const WINDOW_FLAGS: i32 = flag::NO_TITLE_BAR
    | flag::NO_RESIZE
    | flag::NO_MOVE
    | flag::NO_COLLAPSE
    | flag::NO_SAVED_SETTINGS;

/// A window of the session screen that floats over the transcript, which is drawn first and kept
/// behind them (ImGui puts a window created with `NoBringToFrontOnFocus` at the back).
pub(super) const OVERLAY_FLAGS: i32 =
    WINDOW_FLAGS | flag::NO_SCROLLBAR | flag::NO_SCROLL_WITH_MOUSE;

/// A window that is as tall as its contents, at a width the caller fixes with size constraints.
pub(super) const FITTED_FLAGS: i32 = WINDOW_FLAGS | flag::ALWAYS_AUTO_RESIZE;

pub(super) const ACCENT: [[f32; 4]; 3] = [
    [0.17, 0.42, 0.82, 1.0],
    [0.23, 0.50, 0.92, 1.0],
    [0.13, 0.34, 0.70, 1.0],
];
pub(super) const NEUTRAL: [[f32; 4]; 3] = [
    [0.22, 0.24, 0.30, 1.0],
    [0.28, 0.31, 0.38, 1.0],
    [0.18, 0.20, 0.25, 1.0],
];
pub(super) const BRIGHT: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
pub(super) const DIM: [f32; 4] = [0.62, 0.65, 0.70, 1.0];
/// Held this long without moving, a press on the field starts a selection.
pub(super) const LONG_PRESS_SECS: f32 = 0.5;
pub(super) const SELECTION: [f32; 4] = [0.23, 0.50, 0.92, 0.45];
/// The host's dark-theme link colour.
pub(super) const LINK: [f32; 4] = [120.0 / 255.0, 170.0 / 255.0, 1.0, 1.0];
const HEADING_SCALE: f32 = 1.4;
/// Side of the touch target of a selection handle.
pub(super) const HANDLE_DP: f32 = 36.0;
pub(super) const HANDLE_RADIUS_DP: f32 = 6.0;
/// How fast the transcript scrolls while a selection is dragged to its top or bottom edge.
pub(super) const EDGE_SCROLL_DP: f32 = 12.0;
/// The gutter a folding card's rail and triangle live in, left of its indented rows.
pub(super) const CARD_GUTTER_DP: f32 = 14.0;
/// Width of the rail drawn in a card's gutter.
pub(super) const CARD_RAIL_DP: f32 = 2.0;
/// The side of the filled triangle beside a foldable card's first row.
pub(super) const CARD_TRIANGLE_DP: f32 = 6.0;
/// How opaque a card's rail and triangle are drawn.
pub(super) const CARD_ALPHA: f32 = 0.45;

/// The rail and triangle colour of a card: the accent colour while its reasoning entry streams,
/// else the dim text colour, both at the card alpha.
pub(super) fn card_color(live: bool) -> [f32; 4] {
    let base = if live { ACCENT[0] } else { DIM };
    [base[0], base[1], base[2], CARD_ALPHA]
}

#[cfg(test)]
thread_local! {
    /// Where each button was drawn this frame, keyed by the part of its label after `##` (the
    /// whole label without one), so tests find a control without sweeping coordinates.
    pub(super) static ITEM_RECTS: std::cell::RefCell<Vec<(String, Rect)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(super) fn item_key(label: &str) -> &str {
    label
        .split_once("###")
        .or_else(|| label.split_once("##"))
        .map_or(label, |(_, id)| id)
}

/// Records the rect of the item just drawn.
#[cfg(test)]
pub(super) fn record_item_rect(ui: &Ui<'_>, key: &str) {
    let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
    record_rect(
        key,
        Rect {
            x: min.x,
            y: min.y,
            w: max.x - min.x,
            h: max.y - min.y,
        },
    );
}

/// Records the rect of the current window, such as a scrolling child, under `key`.
#[cfg(test)]
pub(super) fn record_window_rect(ui: &Ui<'_>, key: &str) {
    let pos = ui.window_pos();
    record_rect(
        key,
        Rect {
            x: pos.x,
            y: pos.y,
            w: ui.window_width(),
            h: ui.window_height(),
        },
    );
}

#[cfg(test)]
fn record_rect(key: &str, rect: Rect) {
    ITEM_RECTS.with(|rects| rects.borrow_mut().push((key.to_string(), rect)));
}

/// One line as it comes: not wrapped at the window edge unless the caller pushed a wrap
/// position, so a wide one scrolls sideways.
pub(super) fn colored_line(ui: &Ui<'_>, rgba: [f32; 4], body: &str) {
    let _color = ui.style_color(Col::Text, rgba);
    ui.text(body);
}

pub(super) fn wrapped(ui: &Ui<'_>, body: &str) {
    // Wrap position 0 wraps at the window edge.
    let _wrap = ui.text_wrap(0.0);
    ui.text(body);
}

pub(super) fn colored(ui: &Ui<'_>, rgba: [f32; 4], body: &str) {
    let _color = ui.style_color(Col::Text, rgba);
    wrapped(ui, body);
}

pub(super) fn avail_width(ui: &Ui<'_>) -> f32 {
    ui.avail().x
}

pub(super) fn avail(ui: &Ui<'_>) -> (f32, f32) {
    let v = ui.avail();
    (v.x, v.y)
}

pub(super) fn styled_button(ui: &Ui<'_>, label: &str, width: f32, colors: &[[f32; 4]; 3]) -> bool {
    styled_button_sized(ui, label, (width, 0.0), colors)
}

pub(super) fn styled_button_sized(
    ui: &Ui<'_>,
    label: &str,
    size: (f32, f32),
    colors: &[[f32; 4]; 3],
) -> bool {
    let pushed = ui.style_colors(&[
        (Col::Button, colors[0]),
        (Col::ButtonHovered, colors[1]),
        (Col::ButtonActive, colors[2]),
    ]);
    let pressed = ui.button(label, v2(size.0, size.1));
    drop(pushed);
    #[cfg(test)]
    record_item_rect(ui, item_key(label));
    pressed
}

pub(super) fn primary_button(ui: &Ui<'_>, label: &str) -> bool {
    primary_button_sized(ui, label, avail_width(ui))
}

pub(super) fn primary_button_sized(ui: &Ui<'_>, label: &str, width: f32) -> bool {
    styled_button(ui, label, width, &ACCENT)
}

pub(super) fn secondary_button(ui: &Ui<'_>, label: &str) -> bool {
    secondary_button_sized(ui, label, avail_width(ui))
}

pub(super) fn secondary_button_sized(ui: &Ui<'_>, label: &str, width: f32) -> bool {
    styled_button(ui, label, width, &NEUTRAL)
}

pub(super) fn heading(ui: &Ui<'_>, body: &str) {
    // Named locals drop in reverse order, so the color pops before the font, as it was pushed
    // after it.
    let _font = ui.font(HEADING_SCALE);
    let _color = ui.style_color(Col::Text, BRIGHT);
    wrapped(ui, body);
}

pub(super) fn caption(ui: &Ui<'_>, body: &str) {
    colored(ui, DIM, body);
}

pub(super) fn gap(ui: &Ui<'_>, px: f32) {
    ui.dummy(v2(0.0, px));
}

pub(super) fn half_line(ui: &Ui<'_>) -> f32 {
    ui.text_line_height() * 0.5
}

pub(super) fn text_width(ui: &Ui<'_>, body: &str) -> f32 {
    ui.calc_text_size(body, true, -1.0).x
}

pub(super) fn dot_color(ui: &Ui<'_>, rgb: [f32; 3], pulsing: bool) -> u32 {
    let alpha = if pulsing {
        0.55 + 0.45 * (ui.time() as f32 * 5.0).sin()
    } else {
        1.0
    };
    ui.color_u32([rgb[0], rgb[1], rgb[2], alpha])
}

/// A small button at the right end of the line the cursor is on.
pub(super) fn right_button(ui: &Ui<'_>, label: &str, colors: &[[f32; 4]; 3]) -> bool {
    let (pad_x, _) = ui.style().frame_padding();
    let width = text_width(ui, label) + 2.0 * pad_x;
    ui.same_line(0.0, -1.0);
    ui.set_cursor_pos_x(ui.cursor_pos_x() + (avail_width(ui) - width).max(0.0));
    styled_button_sized(ui, label, (width, 0.0), colors)
}

/// Dim text at the right end of the line the cursor is on.
pub(super) fn right_tag(ui: &Ui<'_>, body: &str) {
    let width = text_width(ui, body);
    ui.same_line(0.0, -1.0);
    ui.set_cursor_pos_x(ui.cursor_pos_x() + (avail_width(ui) - width).max(0.0));
    colored_line(ui, DIM, body);
}

/// A full-width dropdown whose closed box shows `preview`, in `color` when given. Returns the
/// token while the list is open: the caller draws its items and drops the token. A list that
/// was closed is not opened while `live` is false.
pub(super) fn combo<'ui>(
    ui: &'ui Ui<'_>,
    id: &str,
    preview: &str,
    color: Option<[f32; 4]>,
    live: bool,
) -> Option<ComboToken<'ui>> {
    // The `##` hides the id: the box shows only the preview, not a label beside it.
    let id = format!("##{id}");
    ui.set_next_item_width(avail_width(ui));
    let was_open = ui.is_combo_open(&id);
    // The text color is for the preview only, so the list items keep the default one.
    let open = {
        let _color = color.map(|color| ui.style_color(Col::Text, color));
        ui.combo(&id, preview)
    };
    // The popup is opened inside the call, so a press that became a drag, which scrolls the
    // drawer, or one that stopped a fling, closes the list instead of picking from it. A list
    // already open when the press began is being dragged by its own scroll bar, which a long list
    // needs.
    if open.is_some() && !was_open && !live {
        ui.close_current_popup();
        return None;
    }
    #[cfg(test)]
    if open.is_some() {
        record_window_rect(ui, &format!("{id}-list"));
    }
    // An open combo's popup Begin overwrites the last-item data, so only a closed one has its own
    // rect to record.
    #[cfg(test)]
    if open.is_none() {
        record_item_rect(ui, item_key(&id));
    }
    open
}

/// One row of a dropdown's list; true when picked. The list closes on a pick only while `live`,
/// so a drag that returns to its starting row and lifts there picks nothing and leaves it open.
pub(super) fn selectable(ui: &Ui<'_>, label: &str, selected: bool, live: bool) -> bool {
    let picked = ui.selectable(label, selected);
    if picked && live {
        ui.close_current_popup();
    }
    #[cfg(test)]
    record_item_rect(ui, item_key(label));
    picked
}

/// Sets the position and size of the next window, in screen pixels.
pub(super) fn place(ui: &Ui<'_>, rect: Rect) {
    ui.set_next_window_pos(v2(rect.x, rect.y), v2(0.0, 0.0));
    ui.set_next_window_size(v2(rect.w, rect.h));
}

/// A window of exactly `width` that is as tall as its contents up to `max_height`, hanging from
/// `at` by the corner `pivot` names.
pub(super) fn place_fitted(
    ui: &Ui<'_>,
    at: (f32, f32),
    pivot: (f32, f32),
    width: f32,
    max_height: f32,
) {
    ui.set_next_window_pos(v2(at.0, at.1), v2(pivot.0, pivot.1));
    ui.set_next_window_size_constraints(v2(width, 0.0), v2(width, max_height));
}
