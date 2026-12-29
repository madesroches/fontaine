//! What floats over the transcript on the session screen: the status pill, the floating buttons,
//! the composer, the docked dialog and the drawer.

use super::imgui::{Col, Ui, VarFloat, VarVec2, flag, v2};
use super::screen::{chrome_of, field_frame, safe_area};
use super::session::{on_scroll_bar, selection_bar};
use super::state::{Frame, Tap, ThumbView, UiState};
#[cfg(test)]
use super::widgets::record_item_rect;
use super::widgets::{
    ACCENT, DIM, FITTED_FLAGS, NEUTRAL, OVERLAY_FLAGS, avail_width, caption, colored, colored_line,
    combo, gap, half_line, place, place_fitted, secondary_button, selectable, styled_button,
    styled_button_sized, wrapped,
};
use crate::app::{self, AgentHeader, DialogView, View};
use crate::chrome::Chrome;
use crate::commands::{self, device_entries, line};
use crate::layout::{self, ChromeRects, Rect};
use crate::scroll::DragScroll;
use crate::select::Block;
use fontaine_remote::mirror::{DiffKind, TodoItem, TodoStatus};

/// The drawer's agent dropdown: closed it shows the agent on screen, and a pick views that agent.
/// A `!` marks an agent with a dialog waiting.
fn agent_combo(ui: &Ui<'_>, view: &View<'_>, live: bool, taps: &mut Vec<Tap>) {
    let agents = &view.agents;
    if agents.is_empty() {
        return;
    }
    caption(ui, "agents");
    let fallback = view.header.as_ref().map_or("main", |h| h.name);
    let preview = app::agent_combo_label(agents, fallback);
    if let Some(_list) = combo(ui, "agent-combo", &preview, None, live) {
        for (i, chip) in agents.iter().enumerate() {
            let label = format!(
                "{}##agent-{i}",
                layout::agent_combo_preview(chip.name, chip.status, chip.waiting)
            );
            if selectable(ui, &label, chip.selected, live) && live && !chip.selected {
                taps.push(Tap::ViewAgent(chip.id.map(str::to_string)));
            }
        }
    }
}

fn agent_header(ui: &Ui<'_>, header: &AgentHeader<'_>) {
    let mut line = format!("{} - {}", header.name, header.status);
    if !header.model.is_empty() {
        line.push_str(&format!(" - {}", header.model));
    }
    if !header.spend.is_empty() {
        line.push_str(&format!(" - {}", header.spend));
    }
    colored(ui, [0.85, 0.9, 1.0, 1.0], &line);
}

/// The host's todo list, read-only.
fn todo_list(ui: &Ui<'_>, todos: &[TodoItem]) {
    for todo in todos {
        let (mark, color) = match todo.status {
            TodoStatus::Completed => ("[x]", [0.5, 0.9, 0.5, 1.0]),
            TodoStatus::InProgress => ("[~]", [1.0, 0.85, 0.4, 1.0]),
            _ => ("[ ]", [0.7, 0.7, 0.7, 1.0]),
        };
        colored(ui, color, &format!("{mark} {}", todo.content));
    }
}

/// The commands the host runs for a device; a tap puts one in the prompt field.
fn command_list(ui: &Ui<'_>, view: &View<'_>, live: bool, open: &mut bool, taps: &mut Vec<Tap>) {
    for entry in device_entries(view.skills) {
        if drawer_button(
            ui,
            live,
            &entry_label(&entry, "cmd"),
            avail_width(ui),
            &NEUTRAL,
        ) {
            taps.push(Tap::InsertCommand(line(&entry)));
            *open = false;
        }
    }
}

/// A command row's label: `/name hint`, with `id_prefix` and the name as its ImGui id.
fn entry_label(entry: &commands::Entry<'_>, id_prefix: &str) -> String {
    if entry.hint.is_empty() {
        format!("/{}##{id_prefix}-{}", entry.name, entry.name)
    } else {
        format!("/{} {}##{id_prefix}-{}", entry.name, entry.hint, entry.name)
    }
}

/// The most suggestions shown above the prompt field; the rest are reached by typing more.
const MAX_SUGGESTIONS: usize = 6;

/// The glyphs of the mode names the host's terminal draws are not in the app's font.
fn plain(label: &str) -> String {
    label.replace('\u{23f5}', ">")
}

fn mode_color(name: &str) -> [f32; 4] {
    match name {
        "acceptEdits" => [0.5, 0.9, 0.5, 1.0],
        "auto" => [1.0, 0.8, 0.3, 1.0],
        "afk" => [1.0, 0.5, 0.4, 1.0],
        _ => [0.8, 0.85, 0.9, 1.0],
    }
}

/// Draws what floats over the transcript, after the transcript's own window: the status pill,
/// the floating buttons, the composer, the docked dialog and the drawer.
pub(super) fn overlays(
    ui: &Ui<'_>,
    view: &View<'_>,
    frame: &Frame<'_>,
    state: &mut UiState,
    blocks: &[Block],
    taps: &mut Vec<Tap>,
) {
    let safe = safe_area(frame);
    let rects = chrome_of(frame, state);
    let composing = state.chrome == Chrome::Composing;
    status_pill(ui, view, rects.pill, taps);
    if let Some(notice) = view.notice {
        notice_line(ui, notice, rects.pill, frame.scale);
    }
    if !composing {
        floating_buttons(ui, view, frame, &rects, taps);
    }
    dock(ui, view, state, blocks, &rects, safe, taps);
    if composing {
        composer(ui, view, frame, state, safe, taps);
    } else {
        state.composer_h = 0.0;
    }
    drawer(ui, view, frame, state, &rects, safe, taps);
}

/// The pill's text: the mode, the agent on screen and how many agents wait on a dialog; the
/// reconnect countdown takes its place while the link is down.
fn pill_body(ui: &Ui<'_>, view: &View<'_>, size: (f32, f32), taps: &mut Vec<Tap>) {
    let origin = ui.cursor_screen_pos();
    let list = ui.draw_list();
    list.add_rect_filled(
        origin,
        v2(origin.x + size.0, origin.y + size.1),
        ui.color_u32([0.12, 0.14, 0.19, 0.96]),
        size.1 * 0.5,
    );
    list.add_rect(
        origin,
        v2(origin.x + size.0, origin.y + size.1),
        ui.color_u32([0.42, 0.45, 0.52, 1.0]),
        size.1 * 0.5,
        1.0,
    );
    let pressed = ui.invisible_button("##pill", v2(size.0, size.1));
    #[cfg(test)]
    record_item_rect(ui, "pill");
    if pressed && !ui.is_mouse_drag_past_threshold(0) {
        taps.push(Tap::ToggleDrawer);
    }
    let (line, pad) = (ui.text_line_height(), size.1 * 0.5);
    // Moves the cursor back over the button for the labels.
    ui.set_cursor_screen_pos(v2(origin.x + pad, origin.y + (size.1 - line) * 0.5));
    if let Some(ms) = view.reconnecting_in_ms {
        colored_line(
            ui,
            [1.0, 0.8, 0.3, 1.0],
            &format!("reconnecting in {:.1}s", ms as f32 / 1000.0),
        );
        return;
    }
    match &view.mode {
        Some(mode) => colored_line(ui, mode_color(mode.name), &plain(mode.label)),
        None => colored_line(ui, DIM, "connecting"),
    }
    ui.same_line(0.0, -1.0);
    colored_line(
        ui,
        DIM,
        view.header.as_ref().map_or("main", |header| header.name),
    );
    let waiting = view.agents.iter().filter(|chip| chip.waiting).count();
    if waiting > 0 {
        ui.same_line(0.0, -1.0);
        colored_line(ui, [1.0, 0.8, 0.3, 1.0], &format!("! {waiting}"));
    }
}

fn status_pill(ui: &Ui<'_>, view: &View<'_>, rect: Rect, taps: &mut Vec<Tap>) {
    place(ui, rect);
    let window = {
        // Pushed only around the begin, which is where the window reads it.
        let _padding = ui.style_var_vec2(VarVec2::WindowPadding, v2(0.0, 0.0));
        ui.window("pill", OVERLAY_FLAGS | super::imgui::flag::NO_BACKGROUND)
    };
    pill_body(ui, view, (rect.w, rect.h), taps);
    drop(window);
}

/// A host notice, a short line under the pill.
fn notice_line(ui: &Ui<'_>, notice: &str, pill: Rect, scale: f32) {
    place_fitted(
        ui,
        (pill.x, pill.bottom() + 6.0 * scale),
        (0.0, 0.0),
        pill.w,
        pill.w * 2.0,
    );
    ui.set_next_window_bg_alpha(0.9);
    let _window = ui.window("notice", FITTED_FLAGS | super::imgui::flag::NO_INPUTS);
    colored(ui, [1.0, 0.8, 0.3, 1.0], notice);
}

/// A circular button of a fixed size. The horizontal frame padding is zeroed because the app
/// style's padding leaves less room than the label needs, and ImGui then starts the label at the
/// padding instead of centering it.
fn round_styled_button(ui: &Ui<'_>, label: &str, side: (f32, f32), colors: &[[f32; 4]; 3]) -> bool {
    let (_, pad_y) = ui.style().frame_padding();
    let _rounding = ui.style_var_float(VarFloat::FrameRounding, side.0 * 0.5);
    let _padding = ui.style_var_vec2(VarVec2::FramePadding, v2(0.0, pad_y));
    styled_button_sized(ui, label, side, colors)
}

/// A round button in a window of its own. `dot` marks a draft left in the field.
fn round_button(
    ui: &Ui<'_>,
    id: &str,
    rect: Rect,
    label: &str,
    colors: &[[f32; 4]; 3],
    dot: bool,
) -> bool {
    place(ui, rect);
    let window = {
        let _padding = ui.style_var_vec2(VarVec2::WindowPadding, v2(0.0, 0.0));
        ui.window(id, OVERLAY_FLAGS | super::imgui::flag::NO_BACKGROUND)
    };
    let pressed = round_styled_button(ui, label, (rect.w, rect.h), colors);
    if dot {
        let radius = rect.w * 0.12;
        ui.draw_list().add_circle_filled(
            v2(rect.x + rect.w - radius * 1.4, rect.y + radius * 1.4),
            radius,
            ui.color_u32([1.0, 0.8, 0.3, 1.0]),
        );
    }
    drop(window);
    pressed
}

/// The stop button, while the agent on screen runs, and the message button.
fn floating_buttons(
    ui: &Ui<'_>,
    view: &View<'_>,
    frame: &Frame<'_>,
    rects: &ChromeRects,
    taps: &mut Vec<Tap>,
) {
    let running = match &view.header {
        Some(header) => matches!(header.status, "running" | "waiting-on-permission" | "idle"),
        None => view.running,
    };
    if running && round_button(ui, "stop", rects.stop, "Stop", &NEUTRAL, false) {
        taps.push(if view.header.is_some() {
            Tap::StopAgent
        } else {
            Tap::Interrupt
        });
    }
    if round_button(
        ui,
        "message",
        rects.message,
        "Msg",
        &ACCENT,
        !frame.field.is_empty() || !frame.images.is_empty(),
    ) {
        taps.push(Tap::Compose);
    }
}

/// The dialog and the block-selection bar, docked as one card at the bottom, above the composer
/// when it is open.
fn dock(
    ui: &Ui<'_>,
    view: &View<'_>,
    state: &mut UiState,
    blocks: &[Block],
    rects: &ChromeRects,
    safe: Rect,
    taps: &mut Vec<Tap>,
) {
    if view.dialog.is_none() && state.block_selection.is_none() {
        state.dock_h = 0.0;
        return;
    }
    let bottom = if state.chrome == Chrome::Composing {
        rects.composer.y
    } else {
        safe.bottom()
    };
    place_fitted(ui, (safe.x, bottom), (0.0, 1.0), safe.w, safe.h * 0.6);
    let window = ui.window("dock", FITTED_FLAGS);
    if let Some(dialog) = &view.dialog {
        dialog_panel(ui, dialog, taps);
    }
    if view.dialog.is_some() && state.block_selection.is_some() {
        ui.separator();
    }
    selection_bar(ui, state, blocks, taps);
    state.dock_h = ui.window_height();
    drop(window);
}

/// The thumbnails of the attached images, each with a corner button that removes it.
fn image_chips(ui: &Ui<'_>, frame: &Frame<'_>, taps: &mut Vec<Tap>) {
    let side = 48.0 * frame.scale;
    let cross = 22.0 * frame.scale;
    let (spacing_x, _) = ui.style().item_spacing();
    let start = ui.cursor_screen_pos();
    for (
        n,
        ThumbView {
            id,
            texture,
            locked,
        },
    ) in frame.images.iter().enumerate()
    {
        let x = start.x + n as f32 * (side + spacing_x);
        let alpha = if *locked { 0.4 } else { 1.0 };
        let tint = ui.color_u32([1.0, 1.0, 1.0, alpha]);
        let (min, max) = (v2(x, start.y), v2(x + side, start.y + side));
        ui.draw_list().add_image_quad(
            *texture,
            [min, v2(max.x, min.y), max, v2(min.x, max.y)],
            [v2(0.0, 0.0), v2(1.0, 0.0), v2(1.0, 1.0), v2(0.0, 1.0)],
            tint,
        );
        ui.set_cursor_screen_pos(v2(x + side - cross, start.y));
        let removed = {
            let _disabled = ui.disabled(*locked);
            styled_button_sized(ui, &format!("×##rm{id}"), (cross, cross), &NEUTRAL)
        };
        if removed {
            taps.push(Tap::RemoveImage(*id));
        }
    }
    ui.set_cursor_screen_pos(start);
    ui.dummy(v2(1.0, side));
}

/// The composer: the prompt field and a round send button, on the keyboard.
fn composer(
    ui: &Ui<'_>,
    view: &View<'_>,
    frame: &Frame<'_>,
    state: &mut UiState,
    safe: Rect,
    taps: &mut Vec<Tap>,
) {
    place_fitted(
        ui,
        (safe.x, safe.bottom()),
        (0.0, 1.0),
        safe.w,
        safe.h * 0.5,
    );
    let window = ui.window("composer", FITTED_FLAGS);
    let hint = if view.header.is_some() {
        "message this agent"
    } else {
        "message the session"
    };
    let (spacing_x, _) = ui.style().item_spacing();
    let send = 56.0 * frame.scale;
    let matches = view.suggestions(frame.field.as_str(), frame.field.cursor());
    if !matches.is_empty() {
        let (_, pad_y) = ui.style().window_padding();
        let row_h = ui.frame_height_with_spacing();
        let room = safe.h * 0.5 - send - 2.0 * pad_y;
        let shown = layout::suggestion_rows(room, row_h, matches.len(), MAX_SUGGESTIONS);
        for entry in &matches[..shown] {
            if styled_button(ui, &entry_label(entry, "sug"), avail_width(ui), &NEUTRAL) {
                taps.push(Tap::InsertCommand(line(entry)));
            }
        }
    }
    if view.images_allowed && !frame.images.is_empty() {
        image_chips(ui, frame, taps);
    }
    let mut width = (avail_width(ui) - spacing_x - send).max(1.0);
    if view.images_allowed {
        let locked = frame.images.iter().any(|image| image.locked);
        let full = frame.images.len() >= fontaine_remote::MAX_IMAGES;
        let attach = {
            let _disabled = ui.disabled(locked || full);
            round_styled_button(ui, "+##attach", (send, send), &NEUTRAL)
        };
        if attach {
            taps.push(Tap::PickImages);
        }
        ui.same_line(0.0, -1.0);
        width = (width - spacing_x - send).max(1.0);
    }
    field_frame(ui, "prompt", frame.field, hint, state, taps, width);
    ui.same_line(0.0, -1.0);
    if round_styled_button(ui, "Send", (send, send), &ACCENT) {
        taps.push(Tap::SubmitField);
    }
    state.composer_h = ui.window_height();
    drop(window);
}

/// The drawer: a modal window the full width of the screen, hung from its top, that holds the
/// mode and every other control. The pill is drawn again at its place on the drawer so it stays
/// where the finger touched.
fn drawer(
    ui: &Ui<'_>,
    view: &View<'_>,
    frame: &Frame<'_>,
    state: &mut UiState,
    rects: &ChromeRects,
    safe: Rect,
    taps: &mut Vec<Tap>,
) {
    let was_open = ui.is_popup_open("drawer");
    let wanted = state.chrome == Chrome::Drawer;
    if !wanted && !was_open {
        return;
    }
    let opening = wanted && !was_open;
    if opening {
        ui.open_popup("drawer");
        state.drawer_scroll = DragScroll::default();
        state.drawer_swallow = false;
    }
    place_fitted(ui, (safe.x, safe.y), (0.0, 0.0), safe.w, rects.drawer_max.h);
    let popup = {
        // Popped right after the begin, which is where the dimming reads it.
        let _dim = ui.style_color(Col::ModalWindowDimBg, [0.0, 0.0, 0.0, 0.6]);
        ui.popup_modal("drawer", FITTED_FLAGS)
    };
    let Some(_popup) = popup else {
        return;
    };
    #[cfg(test)]
    super::widgets::record_window_rect(ui, "drawer-window");
    if wanted {
        drawer_body(ui, view, frame, state, rects, opening, taps);
        // A press outside the drawer, on the dimmed transcript, closes it.
        if pressed_outside_current_window(ui) {
            taps.push(Tap::CloseChrome);
        }
    } else {
        ui.close_current_popup();
    }
}

/// Whether the mouse was pressed this frame outside the current window and its children.
///
/// Dear ImGui's `IsWindowHovered` is false whenever some item is active, unless told otherwise.
/// A button takes the active ID on the very frame its press lands, before this runs, so without
/// `AllowWhenBlockedByActiveItem` every press on a control inside the window reads as outside.
fn pressed_outside_current_window(ui: &Ui<'_>) -> bool {
    ui.is_mouse_clicked(0)
        && !ui.is_window_hovered(
            super::imgui::flag::HOVER_CHILD_WINDOWS
                | super::imgui::flag::HOVER_ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM,
        )
}

fn drawer_body(
    ui: &Ui<'_>,
    view: &View<'_>,
    frame: &Frame<'_>,
    state: &mut UiState,
    rects: &ChromeRects,
    opening: bool,
    taps: &mut Vec<Tap>,
) {
    // The pill sits where it does on the transcript, over the drawer's top; the cursor is put
    // back below it after the pill's button.
    ui.set_cursor_screen_pos(v2(rects.pill.x, rects.pill.y));
    pill_body(ui, view, (rects.pill.w, rects.pill.h), taps);
    let below = rects.pill.bottom() - rects.drawer_max.y;
    ui.set_cursor_pos(v2(ui.cursor_start_pos().x, below));
    gap(ui, half_line(ui));
    // The pill stays where the finger touched; what follows it scrolls inside a child capped at
    // the room the drawer has left, so the fitted drawer still shrinks to short contents.
    let (_, pad_y) = ui.style().window_padding();
    let room = (rects.drawer_max.h - ui.cursor_pos_y() - pad_y).max(0.0);
    ui.set_next_window_size_constraints(v2(0.0, 0.0), v2(f32::MAX, room));
    if opening {
        ui.set_next_window_scroll(v2(-1.0, 0.0));
    }
    let child = ui.child("drawer-scroll", v2(0.0, 0.0), flag::CHILD_AUTO_RESIZE_Y, 0);
    if child.visible() {
        // A drag scrolls, so a release that ends one or stopped a fling is not a tap.
        let live = !ui.is_mouse_drag_past_threshold(0) && !state.drawer_swallow;
        drawer_contents(ui, view, frame.wrap, state, live, taps);
        #[cfg(test)]
        super::widgets::record_window_rect(ui, "drawer-scroll");
        drag_scroll_drawer(ui, state, frame.scale);
    }
    drop(child);
}

fn drawer_contents(
    ui: &Ui<'_>,
    view: &View<'_>,
    wrap: bool,
    state: &mut UiState,
    live: bool,
    taps: &mut Vec<Tap>,
) {
    let mut facts = vec![view.host.clone()];
    if !view.model.is_empty() {
        facts.push(view.model.to_string());
    }
    if let Some(branch) = view.branch {
        facts.push(branch.to_string());
    }
    caption(ui, &facts.join(" · "));
    if !view.chips.is_empty() {
        caption(ui, &view.chips.join(" · "));
    }
    if let Some(header) = &view.header {
        agent_header(ui, header);
    }
    mode_combo(ui, view, live, taps);
    agent_combo(ui, view, live, taps);
    session_tiles(ui, view, state, live, taps);
    let (label, colors) = if wrap {
        ("Wrap lines: on##wrap-on", &ACCENT)
    } else {
        ("Wrap lines: off##wrap-off", &NEUTRAL)
    };
    if drawer_button(ui, live, label, avail_width(ui), colors) {
        taps.push(Tap::ToggleWrap);
    }
    if !view.queued.is_empty() {
        caption(ui, "queued");
        for line in view.queued {
            wrapped(ui, &format!("- {line}"));
        }
    }
    if drawer_button(ui, live, "^##drawer-handle", avail_width(ui), &NEUTRAL) {
        taps.push(Tap::CloseChrome);
    }
}

/// A button of the drawer: pressed only when `live`, since a press that became a drag scrolls the
/// drawer instead.
fn drawer_button(ui: &Ui<'_>, live: bool, label: &str, width: f32, colors: &[[f32; 4]; 3]) -> bool {
    styled_button(ui, label, width, colors) && live
}

/// Scrolls the drawer's child, which must be the current window with its rows submitted, by a
/// finger drag and the fling after it. A press anywhere in the drawer below the pill belongs to
/// the drag, since every row is a button.
fn drag_scroll_drawer(ui: &Ui<'_>, state: &mut UiState, scale: f32) {
    let now = ui.time() as f32;
    let released = ui.is_mouse_released(0);
    let mouse = ui.mouse_pos();
    let scroll = &mut state.drawer_scroll;
    let mut delta = 0.0;
    if ui.is_mouse_clicked(0) {
        // Without NoPopupHierarchy an open combo list, a popup of the drawer's, counts as hovered.
        let hovered = ui.is_window_hovered(
            flag::HOVER_CHILD_WINDOWS
                | flag::HOVER_ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM
                | flag::HOVER_NO_POPUP_HIERARCHY,
        );
        if hovered && !on_scroll_bar(ui, mouse) {
            state.drawer_swallow = scroll.press(mouse.y, now);
        } else {
            scroll.abandon_press();
            scroll.cancel();
        }
    }
    if ui.is_mouse_down(0) {
        delta = scroll.drag(mouse.y, now, ui.io().mouse_drag_threshold());
    } else {
        if released {
            scroll.release(now, scale);
        }
        if scroll.is_flinging() {
            let at = ui.scroll_y();
            let towards_top = scroll.velocity() < 0.0;
            if (towards_top && at <= 0.0) || (!towards_top && at >= ui.scroll_max_y()) {
                scroll.hit_edge();
            }
        }
        delta += scroll.step(ui.io().delta_time(), scale);
        if !released {
            state.drawer_swallow = false;
        }
    }
    if delta != 0.0 {
        ui.set_scroll_y(ui.scroll_y() + delta);
    }
}

/// The mode dropdown, its list in cycle order. A pick asks the host and leaves the drawer open;
/// the closed box moves when the host confirms.
fn mode_combo(ui: &Ui<'_>, view: &View<'_>, live: bool, taps: &mut Vec<Tap>) {
    let Some(mode) = &view.mode else {
        return;
    };
    caption(ui, "mode");
    if view.mode_choices.is_empty() {
        colored(ui, mode_color(mode.name), &plain(mode.label));
        caption(ui, "this host changes the mode at its own terminal");
        return;
    }
    let _disabled = ui.disabled(!mode.settable);
    if let Some(_list) = combo(
        ui,
        "mode-combo",
        &plain(mode.label),
        Some(mode_color(mode.name)),
        live,
    ) {
        for choice in &view.mode_choices {
            let label = format!("{}##mode-{}", plain(&choice.label), choice.name);
            let picked = {
                let _color = ui.style_color(Col::Text, mode_color(&choice.name));
                selectable(ui, &label, choice.current, live)
            };
            if picked && live && !choice.current {
                taps.push(Tap::SetMode(choice.name.clone()));
            }
        }
    }
}

/// The Todos, Commands and Leave tiles, with the todo or command list opened under them.
fn session_tiles(
    ui: &Ui<'_>,
    view: &View<'_>,
    state: &mut UiState,
    live: bool,
    taps: &mut Vec<Tap>,
) {
    let (spacing_x, _) = ui.style().item_spacing();
    let width = (avail_width(ui) - 2.0 * spacing_x) / 3.0;
    let done = view
        .todos
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count();
    let todos = format!("Todos {done}/{}##todos", view.todos.len());
    if drawer_button(
        ui,
        live,
        &todos,
        width,
        if state.todos_open { &ACCENT } else { &NEUTRAL },
    ) {
        state.todos_open = !state.todos_open;
    }
    ui.same_line(0.0, -1.0);
    let disabled = ui.disabled(!view.commands_allowed);
    if drawer_button(
        ui,
        live,
        "Commands##commands",
        width,
        if state.commands_open {
            &ACCENT
        } else {
            &NEUTRAL
        },
    ) {
        state.commands_open = !state.commands_open;
    }
    drop(disabled);
    ui.same_line(0.0, -1.0);
    if drawer_button(ui, live, "Leave##leave-session", avail_width(ui), &NEUTRAL) {
        taps.push(Tap::Back);
    }
    if state.todos_open {
        todo_list(ui, view.todos);
    }
    if view.commands_allowed {
        if state.commands_open {
            command_list(ui, view, live, &mut state.commands_open, taps);
        }
    } else {
        state.commands_open = false;
    }
}

fn dialog_panel(ui: &Ui<'_>, dialog: &DialogView<'_>, taps: &mut Vec<Tap>) {
    match dialog {
        DialogView::Approval {
            title,
            summary,
            args,
            reason,
            preview,
            choices,
            answerable,
        } => {
            colored(ui, [1.0, 0.85, 0.4, 1.0], title);
            wrapped(ui, summary);
            if !args.is_empty() {
                let rows: Vec<&str> = args.lines().collect();
                for row in rows.iter().take(crate::select::TOOL_ARG_LINES) {
                    colored(ui, DIM, row);
                }
                if rows.len() > crate::select::TOOL_ARG_LINES {
                    colored(
                        ui,
                        DIM,
                        &format!("… {} more rows", rows.len() - crate::select::TOOL_ARG_LINES),
                    );
                }
            }
            if !reason.is_empty() {
                wrapped(ui, reason);
            }
            if let Some(preview) = preview {
                wrapped(
                    ui,
                    &format!("{} (+{} -{})", preview.path, preview.added, preview.removed),
                );
                for line in preview.lines.iter().take(12) {
                    let (sign, color) = match line.kind {
                        DiffKind::Added => ("+ ", [0.5, 0.9, 0.5, 1.0]),
                        DiffKind::Removed => ("- ", [1.0, 0.5, 0.5, 1.0]),
                        _ => ("  ", [0.7, 0.7, 0.7, 1.0]),
                    };
                    colored(ui, color, &format!("{sign}{}", line.text));
                }
            }
            let _disabled = ui.disabled(!answerable);
            for choice in choices {
                if secondary_button(ui, choice) {
                    taps.push(Tap::Approval((*choice).to_string()));
                }
            }
        }
        DialogView::Question {
            question,
            answerable,
            host_only_note,
        } => {
            colored(ui, [1.0, 0.85, 0.4, 1.0], &question.question);
            if let Some(note) = host_only_note {
                wrapped(ui, note);
            }
            let _disabled = ui.disabled(!answerable);
            for (i, option) in question.options.iter().enumerate() {
                if secondary_button(ui, &option.label) {
                    taps.push(Tap::Question(i));
                }
                if !option.description.is_empty() {
                    colored(ui, [0.6, 0.6, 0.6, 1.0], &option.description);
                }
            }
        }
        DialogView::HostWaiting(what) => {
            colored(
                ui,
                [1.0, 0.85, 0.4, 1.0],
                &format!("the host is waiting on {what}"),
            );
        }
    }
}
