//! The home and scan screens.

use super::imgui::{Col, Ui, Vec2, flag, v2};
use super::screen::field_frame;
use super::state::{Frame, PreviewView, Tap, UiState};
#[cfg(test)]
use super::widgets::record_item_rect;
use super::widgets::{
    BRIGHT, DIM, NEUTRAL, avail, avail_width, caption, colored, dot_color, gap, half_line, heading,
    primary_button, right_button, right_tag, secondary_button, secondary_button_sized, text_width,
    wrapped,
};
use crate::app::{HomeGroup, IdleState, SessionRow, SessionState, View};
use crate::layout;

const LIVE_GREEN: [f32; 3] = [0.3, 0.85, 0.5];
const WAITING_AMBER: [f32; 3] = [1.0, 0.8, 0.3];
const OFF_GREY: [f32; 3] = [0.45, 0.47, 0.52];

/// The dot and word for a session row's state; the word is always drawn so colour is never the
/// only signal.
fn state_look(state: SessionState) -> ([f32; 3], bool, &'static str) {
    match state {
        SessionState::Live => (LIVE_GREEN, false, "live"),
        SessionState::Connecting => (WAITING_AMBER, true, "connecting"),
        SessionState::Reconnecting => (WAITING_AMBER, true, "reconnecting"),
    }
}

pub(super) fn home(ui: &Ui<'_>, view: &View<'_>, state: &mut UiState, taps: &mut Vec<Tap>) {
    if view.is_empty_home() {
        home_empty(ui, taps);
        return;
    }
    heading(ui, "Sessions");
    let word = if state.managing { "Done" } else { "Manage" };
    if right_button(ui, &format!("{word}###manage"), &NEUTRAL) {
        state.managing = !state.managing;
    }
    if state.managing && view.groups.iter().any(|g| g.binding.is_some()) {
        caption(
            ui,
            "Forget rejects a binding's sessions until the next pairing.",
        );
    }
    gap(ui, half_line(ui) * 0.5);

    let style = ui.style();
    let (_, pad_y) = style.frame_padding();
    let (_, spacing_y) = style.item_spacing();
    let line = ui.text_line_height();
    let region_h = (avail(ui).1 - (line + 2.0 * pad_y) - spacing_y).max(line);
    let child = ui.child("groups", v2(0.0, region_h), 0, 0);
    if child.visible() {
        for (at, group) in view.groups.iter().enumerate() {
            home_group(ui, at, group, state.managing, taps);
            gap(ui, half_line(ui));
        }
    }
    drop(child);
    if secondary_button(ui, "Connect a new project") {
        taps.push(Tap::OpenScan);
    }
}

fn home_empty(ui: &Ui<'_>, taps: &mut Vec<Tap>) {
    heading(ui, "Connect to a Fontaine host");
    caption(ui, "Nothing is paired with this phone yet.");
    gap(ui, half_line(ui));
    wrapped(
        ui,
        "1. In a Fontaine terminal on your computer, run /remote-control-project to control every \
         session in that folder, or /remote-control-session for that session only.",
    );
    wrapped(ui, "2. Scan the QR code it shows.");
    wrapped(ui, "3. Press y in the terminal to confirm this phone.");
    gap(ui, half_line(ui));
    if primary_button(ui, "Scan a QR code") {
        taps.push(Tap::OpenScan);
    }
}

fn home_group(ui: &Ui<'_>, at: usize, group: &HomeGroup, managing: bool, taps: &mut Vec<Tap>) {
    let child = ui.child(
        &format!("group-{at}"),
        v2(0.0, 0.0),
        flag::CHILD_BORDERS | flag::CHILD_AUTO_RESIZE_Y,
        0,
    );
    if child.visible() {
        let forget = managing.then_some(group.binding).flatten();
        let tag = if group.this_session {
            "this session only"
        } else {
            "project"
        };
        let style = ui.style();
        let (pad_x, _) = style.frame_padding();
        let reserved = match forget {
            Some(_) => text_width(ui, "Forget") + 2.0 * pad_x,
            None => text_width(ui, tag),
        };
        let (spacing_x, _) = style.item_spacing();
        {
            // Dropped in reverse order of the pushes: wrap, color, font.
            let _font = ui.font(1.15);
            let _color = ui.style_color(Col::Text, BRIGHT);
            let _wrap =
                ui.text_wrap(ui.cursor_pos_x() + (avail_width(ui) - reserved - spacing_x).max(1.0));
            ui.text(&group.title);
        }
        match forget {
            Some(binding) => {
                if right_button(ui, &host_label("Forget", &binding.short()), &NEUTRAL) {
                    taps.push(Tap::ForgetBinding(binding));
                }
            }
            None => right_tag(ui, tag),
        }
        for row in &group.sessions {
            session_row(ui, row, taps);
        }
        if let Some(idle) = group.idle {
            idle_line(ui, idle, group.this_session);
        }
    }
}

/// One full-width tappable row. The text is drawn on the draw list, so a `##` in a name the host
/// supplied cannot cut it.
fn session_row(ui: &Ui<'_>, row: &SessionRow, taps: &mut Vec<Tap>) {
    let short = fontaine_remote::short_node(&row.key.0.to_string());
    let (pad_x, pad_y) = ui.style().frame_padding();
    let line = ui.text_line_height();
    let height = line + 2.0 * pad_y + pad_y;
    let (rgb, pulsing, word) = state_look(row.state);
    let word_w = text_width(ui, word);
    let pressed = ui.invisible_button(&format!("##{short}"), v2(avail_width(ui), height));
    #[cfg(test)]
    record_item_rect(ui, &short);
    let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
    let list = ui.draw_list();
    let held = ui.is_item_active();
    list.add_rect_filled(
        min,
        max,
        ui.color_u32(if held {
            [0.18, 0.20, 0.26, 1.0]
        } else {
            [0.12, 0.14, 0.19, 1.0]
        }),
        height * 0.25,
    );
    let dot = line * 0.6;
    let mid = min.y + height * 0.5;
    list.add_circle_filled(
        v2(min.x + pad_x + dot * 0.5, mid),
        dot * 0.5,
        dot_color(ui, rgb, pulsing),
    );
    let text_y = mid - line * 0.5;
    let word_x = max.x - pad_x - word_w;
    list.add_text(v2(word_x, text_y), dot_color(ui, rgb, false), word);
    let label_x = min.x + pad_x + dot + line * 0.4;
    {
        let _clip = ui.clip_rect(
            v2(label_x, min.y),
            v2((word_x - line * 0.4).max(label_x), max.y),
            true,
        );
        list.add_text(v2(label_x, text_y), ui.color_u32(BRIGHT), &row.label);
    }
    if pressed {
        taps.push(Tap::OpenSession(row.key));
    }
}

/// Why a group shows no session, after its dot.
fn idle_line(ui: &Ui<'_>, idle: IdleState, this_session: bool) {
    let (rgb, pulsing, message) = match idle {
        IdleState::Waiting => (WAITING_AMBER, true, "Waiting for the session to connect…"),
        IdleState::NoSession if this_session => (
            OFF_GREY,
            false,
            "No session running. Run /remote-control-session again to pair.",
        ),
        IdleState::NoSession => (
            OFF_GREY,
            false,
            "No session running. Start fontaine in this folder.",
        ),
    };
    let line = ui.text_line_height();
    let dot = line * 0.6;
    ui.dummy(v2(dot, line));
    let min = ui.item_rect_min();
    ui.draw_list().add_circle_filled(
        v2(min.x + dot * 0.5, min.y + line * 0.5),
        dot * 0.5,
        dot_color(ui, rgb, pulsing),
    );
    ui.same_line(0.0, line * 0.4);
    colored(ui, DIM, message);
}

pub(super) fn scan(ui: &Ui<'_>, frame: &Frame<'_>, state: &mut UiState, taps: &mut Vec<Tap>) {
    if secondary_button_sized(ui, "Back", 0.0) {
        taps.push(Tap::Back);
    }
    heading(ui, "Connect a new project");
    caption(
        ui,
        "Scan the QR code the host shows, or paste a pairing link.",
    );
    gap(ui, half_line(ui));

    let style = ui.style();
    let (_, pad_y) = style.frame_padding();
    let (_, spacing_y) = style.item_spacing();
    let line = ui.text_line_height();
    let below = line + (line + 2.0 * pad_y) + (line + 2.0 * pad_y) + 3.0 * spacing_y;
    let (avail_w, avail_h) = avail(ui);
    let side = layout::card_side(avail_w, avail_h, below, 8.0 * line);
    scan_card(ui, frame, side, avail_w, taps);

    caption(ui, "Or paste a pairing link or ticket");
    field_frame(
        ui,
        "field",
        frame.field,
        "type here",
        state,
        taps,
        avail_width(ui),
    );
    if !frame.field.is_empty() && primary_button(ui, "Use this") {
        taps.push(Tap::SubmitField);
    }
}

/// A button label whose visible text is `name` as given and whose ImGui id is the short id, so
/// two entries never share one. ImGui hides everything from the first `##`, so a name must not
/// hold one: a space goes between consecutive `#`, and another before the `###` id.
pub(super) fn host_label(name: &str, short: &str) -> String {
    let mut label = String::with_capacity(name.len() + short.len() + 4);
    let mut prev = None;
    for ch in name.chars() {
        if ch == '#' && prev == Some('#') {
            label.push(' ');
        }
        label.push(ch);
        prev = Some(ch);
    }
    label.push_str(" ###");
    label.push_str(short);
    label
}

fn text_height(ui: &Ui<'_>, body: &str, width: f32) -> f32 {
    ui.calc_text_size(body, false, width.max(1.0)).y
}

fn centered_wrapped(ui: &Ui<'_>, body: &str, tint: [f32; 4]) {
    let width = avail_width(ui);
    let size = ui.calc_text_size(body, false, width.max(1.0));
    if size.x < width {
        ui.set_cursor_pos_x(ui.cursor_pos_x() + (width - size.x) * 0.5);
    }
    colored(ui, tint, body);
}

fn scan_card(ui: &Ui<'_>, frame: &Frame<'_>, side: f32, avail_w: f32, taps: &mut Vec<Tap>) {
    if side < avail_w {
        ui.set_cursor_pos_x(ui.cursor_pos_x() + (avail_w - side) * 0.5);
    }
    let child = ui.child(
        "scan-card",
        v2(side, side),
        flag::CHILD_BORDERS,
        flag::NO_SCROLLBAR | flag::NO_SCROLL_WITH_MOUSE,
    );
    if child.visible() {
        let (inner_w, inner_h) = avail(ui);
        let style = ui.style();
        let (_, spacing_y) = style.item_spacing();
        let (_, pad_y) = style.frame_padding();
        let line = ui.text_line_height();
        let button_h = line + 2.0 * pad_y;
        if frame.camera_ready {
            let hint = "Point the camera at the code in the terminal.";
            let total = line + spacing_y + text_height(ui, hint, inner_w);
            if let Some(preview) = frame.preview {
                draw_preview(ui, &preview, inner_w, inner_h, total + 2.0 * spacing_y);
                // Sit the label in the strip at the bottom of the image.
                ui.set_cursor_pos_y(ui.cursor_pos_y() + (inner_h - total - spacing_y).max(0.0));
            } else {
                center_vertically(ui, inner_h, total);
            }
            scanning_label(ui, line);
            centered_wrapped(ui, hint, DIM);
        } else {
            let (title, detail) = if frame.camera_denied {
                (
                    "Camera access is off",
                    "Allow it, or hold the field below and tap Paste to use a copied pairing link.",
                )
            } else {
                ("Camera is not running", "")
            };
            let detail_h = if detail.is_empty() {
                0.0
            } else {
                text_height(ui, detail, inner_w) + spacing_y
            };
            let total = line + spacing_y + detail_h + button_h;
            center_vertically(ui, inner_h, total);
            centered_wrapped(ui, title, BRIGHT);
            if !detail.is_empty() {
                centered_wrapped(ui, detail, DIM);
            }
            if primary_button(ui, "Allow camera") {
                taps.push(Tap::GrantCamera);
            }
        }
    }
}

/// Fills the card's content area with the camera image and darkens a strip of `strip_h` at the
/// bottom so the label stays legible over a bright scene.
fn draw_preview(ui: &Ui<'_>, preview: &PreviewView, width: f32, height: f32, strip_h: f32) {
    let origin = ui.cursor_screen_pos();
    let list = ui.draw_list();
    let at = |x: f32, y: f32| v2(origin.x + x, origin.y + y);
    let uv = |i: usize| -> Vec2 { v2(preview.uv[i].0, preview.uv[i].1) };
    list.add_image_quad(
        preview.texture,
        [
            at(0.0, 0.0),
            at(width, 0.0),
            at(width, height),
            at(0.0, height),
        ],
        [uv(0), uv(1), uv(2), uv(3)],
        0xFFFF_FFFF,
    );
    let strip = ui.color_u32([0.0, 0.0, 0.0, 0.6]);
    list.add_rect_filled(
        at(0.0, (height - strip_h).max(0.0)),
        at(width, height),
        strip,
        0.0,
    );
}

fn center_vertically(ui: &Ui<'_>, inner_h: f32, content_h: f32) {
    let offset = ((inner_h - content_h) * 0.5).max(0.0);
    if offset > 0.0 {
        ui.set_cursor_pos_y(ui.cursor_pos_y() + offset);
    }
}

/// "Scanning" with a dot that pulses, so a stalled frame loop is visible.
fn scanning_label(ui: &Ui<'_>, line: f32) {
    let label = "Scanning";
    let dot = line * 0.6;
    let spacing = line * 0.4;
    let text_w = ui.calc_text_size(label, false, -1.0).x;
    let width = avail_width(ui);
    let total = dot + spacing + text_w;
    if total < width {
        ui.set_cursor_pos_x(ui.cursor_pos_x() + (width - total) * 0.5);
    }
    ui.dummy(v2(dot, line));
    let min = ui.item_rect_min();
    let pulse = 0.55 + 0.45 * (ui.time() as f32 * 5.0).sin();
    let color = ui.color_u32([0.3, 0.85, 0.5, pulse]);
    ui.draw_list()
        .add_circle_filled(v2(min.x + dot * 0.5, min.y + line * 0.5), dot * 0.5, color);
    ui.same_line(0.0, spacing);
    ui.text(label);
}
