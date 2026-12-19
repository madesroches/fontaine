//! The session screen's transcript: scrolling, blocks, handles and the selection gestures.

use std::collections::HashSet;

use super::imgui::{Ui, Vec2, flag, v2};
use super::screen::{chrome_of, safe_area};
use super::state::{Frame, Tap, UiState};
use super::widgets::{
    ACCENT, DIM, EDGE_SCROLL_DP, HANDLE_DP, HANDLE_RADIUS_DP, LONG_PRESS_SECS, NEUTRAL, SELECTION,
    avail_width, caption, colored_line, gap, primary_button_sized, secondary_button_sized,
    styled_button,
};
use crate::app::View;
use crate::chrome::Chrome;
use crate::layout::Rect;
use crate::live;
use crate::select::{self, Block, BlockSelection, ColorTag};
use crate::zoom;
use fontaine_remote::mirror::Entry;

/// The full-screen transcript. What floats over it is drawn by `overlays` after this window ends.
/// Returns the transcript's blocks, which the selection bar copies from.
pub(super) fn session(
    ui: &Ui<'_>,
    view: &View<'_>,
    frame: &Frame<'_>,
    state: &mut UiState,
    taps: &mut Vec<Tap>,
) -> Vec<Block> {
    let rects = chrome_of(frame, state);
    // Pushed before the line height is read so the minimum height, follow mode and edge
    // scrolling use the scaled line; popped after the child ends.
    let _font = ui.font(frame.text_scale);
    let (line, top) = (ui.text_line_height(), ui.cursor_screen_pos().y);
    state.transcript_rect = None;
    // The window scrolls rather than the transcript shrinking to nothing: ImGui reads a zero
    // height as "fill the rest" and a negative one as "rest minus this".
    let height = (rects.transcript_bottom - top).max(3.0 * line);
    let owner = view.viewed.unwrap_or_default();
    let blocks = select::blocks(
        view.entries,
        |at| state.open_reasoning.contains(&(owner.to_string(), at)),
        &view.tails,
    );
    if state.viewed_for_selection != owner {
        state.viewed_for_selection = owner.to_string();
        state.clear_block_selection();
        state.reset_scroll_x = true;
    }
    if let Some(selection) = state.block_selection.as_mut()
        && !selection.clamp(blocks.len())
    {
        state.clear_block_selection();
    }
    // A toggle row released after a long hold is not a tap on it.
    let long_release =
        ui.is_mouse_released(0) && ui.io().mouse_down_duration_prev(0) >= LONG_PRESS_SECS;
    let active_before = ui.active_id();
    let zoomed_from = state.last_scale.filter(|old| *old != frame.text_scale);
    let wrap_changed = state.last_wrap.is_some_and(|old| old != frame.wrap);
    // Reasoning's toggle row is shifted by ScrollX, which would keep a horizontal range alive.
    // Turning wrap off needs no reset: the range is 0 while wrapped, so ScrollX is clamped to 0.
    if wrap_changed && frame.wrap {
        state.reset_scroll_x = true;
    }
    // A wrap switch keeps the first readable row, below the status-pill gap, in place: with the
    // scroll inside that gap no block span would be under the child's top.
    let focus_y = match frame.zoom_focus {
        Some((_, y)) => y - state.spans_top,
        None if wrap_changed => frame_top(frame) + rects.pad_top - state.spans_top,
        None => 0.0,
    };
    // The scroll in effect this frame, not the one last frame's spans were laid out at: a scroll
    // set last frame applies only now, so a pinch that rescales every frame would drift.
    let anchored = (zoomed_from.is_some() || wrap_changed)
        .then(|| {
            let content = content_spans(state, &state.block_spans);
            let focus = focus_y + state.scroll_next;
            // With the focus above block 0 (the view at the top) the scroll is left as it is.
            if wrap_changed && content.first().is_some_and(|first| first.0 > focus) {
                return None;
            }
            let (at, fraction) = zoom::anchor(&content, focus)?;
            Some((at, fraction, content))
        })
        .flatten();
    let estimate = zoomed_from.and_then(|_| {
        let (at, fraction, content) = anchored.as_ref()?;
        // The line height, not the scale: the font size is rounded to whole pixels, so a small
        // scale step often leaves the rows as they were.
        let ratio = line / state.last_line.filter(|l| *l > 0.0)?;
        Some(zoom::scaled_anchor_y(content, *at, *fraction, ratio))
    });
    if let Some(point) = estimate {
        // The rows are laid out at the new size in the frame the scale changes, but a scroll set
        // inside that frame applies a frame later: estimate it now so that frame already keeps
        // the focus in place. A negative x keeps ScrollX. The child's begin below consumes it.
        // A wrap switch has no such estimate, so it corrects one frame late.
        ui.set_next_window_scroll(v2(-1.0, (point - focus_y).max(0.0)));
    }
    let child = ui.child(
        "transcript",
        v2(0.0, height),
        0,
        if frame.wrap {
            0
        } else {
            flag::HORIZONTAL_SCROLLBAR
        },
    );
    if child.visible() {
        // Dropped before the child ends. Wrap position 0 is the child's content edge.
        let _wrap = frame.wrap.then(|| ui.text_wrap(0.0));
        state.block_spans.clear();
        let reset_x = std::mem::take(&mut state.reset_scroll_x);
        if reset_x {
            ui.set_scroll_x(0.0);
        }
        let (origin, scroll_x, scroll_y) = (ui.window_pos(), ui.scroll_x(), ui.scroll_y());
        let focus = frame
            .zoom_focus
            .map_or((0.0, 0.0), |(x, y)| (x - origin.x, y - origin.y));
        let bar = ui.style().scrollbar_size();
        state.transcript_rect = Some(Rect {
            x: origin.x,
            y: origin.y,
            w: ui.window_width() - if ui.scroll_max_y() > 0.0 { bar } else { 0.0 },
            h: ui.window_height() - if ui.scroll_max_x() > 0.0 { bar } else { 0.0 },
        });
        // The cursor starts at -ScrollX; the visible span is the unscrolled one.
        let left = ui.cursor_screen_pos().x + ui.scroll_x();
        state.content_x = (left, left + avail_width(ui));
        // The first line starts below the status pill that floats over the top.
        gap(ui, (frame_top(frame) + rects.pad_top - top).max(0.0));
        state.toggle_rects.clear();
        let selected = state.block_selection.map(|s| s.range());
        let no_toggle = state.swallow_tap || long_release;
        let mut toggled = false;
        let mut next = 0;
        for (at, entry) in view.entries.iter().enumerate() {
            if let Entry::Reasoning { streaming, .. } = entry {
                let text = entry.shown_reasoning().unwrap_or_default();
                toggled |= reasoning_toggle(
                    ui,
                    *streaming,
                    owner,
                    at,
                    &mut state.open_reasoning,
                    no_toggle,
                    &mut state.toggle_rects,
                );
                // Not a block: when it settles the card vanishes, and a block would hand its
                // index to the next entry's block under a live selection.
                if *streaming && !state.open_reasoning.contains(&(owner.to_string(), at)) {
                    reasoning_card(ui, text, state.content_x, &mut state.toggle_rects);
                }
            }
            while let Some(block) = blocks.get(next).filter(|b| b.entry == at) {
                let continues = next > 0 && blocks[next - 1].entry == at;
                let chosen = selected.as_ref().is_some_and(|r| r.contains(&next));
                draw_block(ui, block, continues, chosen, &mut state.block_spans);
                next += 1;
            }
        }
        if toggled {
            // Opening or closing reasoning shifts every later block index.
            state.clear_block_selection();
        }
        state.spans_top = origin.y;
        state.spans_scroll = scroll_y;
        #[cfg(test)]
        {
            state.spans_scroll_x = scroll_x;
        }
        state.last_scale = Some(frame.text_scale);
        state.last_wrap = Some(frame.wrap);
        state.last_line = Some(line);
        // Anchored on the drawn spans, not the font ratio: the item spacing, top gap and
        // padding do not scale, so the ratio would drift. The scroll takes effect next frame.
        if let Some((at, fraction, _)) = anchored
            && let Some(&(top, bottom)) = state.block_spans.get(at)
        {
            let span = (top - origin.y + scroll_y, bottom - origin.y + scroll_y);
            // A pinch's focus is where the fingers are; a wrap switch's is the readable top.
            let focus = if frame.zoom_focus.is_some() {
                focus.1
            } else {
                focus_y
            };
            ui.set_scroll_y(zoom::anchored_scroll_y(span, fraction, focus));
        }
        if let Some(old) = zoomed_from
            && !reset_x
        {
            ui.set_scroll_x(zoom::anchored_scroll(
                scroll_x,
                focus.0,
                frame.text_scale / old,
            ));
        }
        let handle_pressed = handle_press(ui, state, frame.scale, active_before == 0);
        if drag_scroll(
            ui,
            state,
            frame.scale,
            active_before == 0 && !handle_pressed,
        ) {
            taps.push(Tap::Back);
        }
        selection_gestures(ui, state, frame.scale, line);
        // Follow mode is vertical only and leaves ScrollX where the person put it.
        if frame.scroll_to_end
            && !state.transcript_scroll.is_active()
            && !state.selection_gesture()
            && !state.press_owned
            && ui.scroll_y() >= ui.scroll_max_y() - line * 2.0
        {
            ui.set_scroll_here_y(1.0);
        }
        state.scroll_next = ui.scroll_y_next_frame();
    }
    drop(child);
    blocks
}

/// Converts last frame's screen-space spans to content coordinates, using the child top and
/// ScrollY they were drawn at.
fn content_spans(state: &UiState, spans: &[(f32, f32)]) -> Vec<(f32, f32)> {
    spans
        .iter()
        .map(|&(top, bottom)| {
            (
                top - state.spans_top + state.spans_scroll,
                bottom - state.spans_top + state.spans_scroll,
            )
        })
        .collect()
}

fn frame_top(frame: &Frame<'_>) -> f32 {
    safe_area(frame).y
}

/// Screen x where the current window's scroll bar begins.
fn scrollbar_left(ui: &Ui<'_>) -> f32 {
    ui.window_pos().x + ui.window_width() - ui.style().scrollbar_size()
}

/// Screen y where the current window's horizontal scroll bar begins.
fn scrollbar_top(ui: &Ui<'_>) -> f32 {
    ui.window_pos().y + ui.window_height() - ui.style().scrollbar_size()
}

/// Whether the press at `at` is on a scroll bar of the current window: the right one by its x, the
/// bottom one by its y, each only while it exists.
pub(super) fn on_scroll_bar(ui: &Ui<'_>, at: Vec2) -> bool {
    let (max_x, max_y) = (ui.scroll_max_x(), ui.scroll_max_y());
    (max_y > 0.0 && at.x >= scrollbar_left(ui)) || (max_x > 0.0 && at.y >= scrollbar_top(ui))
}

/// Scrolls the transcript child, which must be the current window with its rows submitted, by a
/// finger drag and the fling after it, on both axes. `free` is whether no other widget owned the
/// active ID when the child began, so a press on one (the reasoning button excepted, which is
/// submitted inside) is not taken for a scroll. Returns whether the touch ended as a swipe back.
fn drag_scroll(ui: &Ui<'_>, state: &mut UiState, scale: f32, free: bool) -> bool {
    let mut swiped = false;
    let io = ui.io();
    let now = ui.time() as f32;
    let down = ui.is_mouse_down(0);
    let released = ui.is_mouse_released(0);
    let mouse = ui.mouse_pos();
    let scroll = &mut state.transcript_scroll;
    let mut delta = (0.0, 0.0);

    if ui.is_mouse_clicked(0) {
        // The scroll bars are submitted by `igEndChild`, so they are tested by their rects.
        let on_bar = on_scroll_bar(ui, mouse);
        let hovered = ui.is_window_hovered(flag::HOVER_ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM);
        state.press_owned = free && !on_bar && hovered && !state.touch_cancelled;
        // Armed only where a leftward drag has nothing to scroll, and only with nothing open
        // over the transcript: leaving does not hide the keyboard.
        let armed = state.press_owned
            && state.chrome == Chrome::Reading
            && (ui.scroll_max_x() <= 0.0 || ui.scroll_x() >= ui.scroll_max_x() - 0.5);
        state.swipe_back.press(mouse.x, now, armed);
        if state.press_owned {
            state.swallow_tap = scroll.press(mouse.x, mouse.y, now);
        } else {
            scroll.abandon_press();
            // A fling left running would resume after release and scroll the next agent's
            // transcript, which shares this scroll state.
            scroll.cancel();
        }
    }
    if down {
        delta = scroll.drag(mouse.x, mouse.y, now, io.mouse_drag_threshold());
        state.swipe_back.drag(mouse.x, now);
    } else {
        if released {
            let width = state.transcript_rect.map_or(0.0, |r| r.w);
            swiped = state
                .swipe_back
                .release(now, scroll.is_horizontal(), width, scale);
            scroll.release(now, scale);
            if swiped {
                scroll.cancel();
            }
        }
        // Compared with the bounds rather than last frame's offset: a sub-pixel step leaves
        // the offset unchanged without being at an edge.
        if scroll.is_flinging_x() {
            let at = ui.scroll_x();
            let towards_start = scroll.velocity_x() < 0.0;
            if (towards_start && at <= 0.0) || (!towards_start && at >= ui.scroll_max_x()) {
                scroll.hit_edge_x();
            }
        }
        if scroll.is_flinging_y() {
            let at = ui.scroll_y();
            let towards_top = scroll.velocity_y() < 0.0;
            if (towards_top && at <= 0.0) || (!towards_top && at >= ui.scroll_max_y()) {
                scroll.hit_edge_y();
            }
        }
        let step = scroll.step(io.delta_time(), scale);
        delta = (delta.0 + step.0, delta.1 + step.1);
        if !released {
            state.swallow_tap = false;
        }
    }
    if delta.0 != 0.0 {
        ui.set_scroll_x(ui.scroll_x() + delta.0);
    }
    if delta.1 != 0.0 {
        ui.set_scroll_y(ui.scroll_y() + delta.1);
    }
    swiped
}

fn tag_color(tag: ColorTag) -> Option<[f32; 4]> {
    match tag {
        ColorTag::Plain => None,
        ColorTag::User => Some([0.5, 0.8, 1.0, 1.0]),
        ColorTag::Dim => Some(DIM),
        ColorTag::Output => Some([0.6, 0.6, 0.6, 1.0]),
        ColorTag::Pending => Some([0.7, 0.7, 0.7, 1.0]),
        ColorTag::Ok => Some([0.5, 0.9, 0.5, 1.0]),
        ColorTag::Failed => Some([1.0, 0.45, 0.4, 1.0]),
        ColorTag::Caution => Some([1.0, 0.7, 0.3, 1.0]),
        ColorTag::Warning => Some([1.0, 0.8, 0.3, 1.0]),
    }
}

/// Draws one block's parts, records its vertical span and highlights it when selected. The span
/// runs from the first item's top to the last item's bottom, so the gaps between items belong to
/// the block.
fn draw_block(
    ui: &Ui<'_>,
    block: &Block,
    continues: bool,
    chosen: bool,
    spans: &mut Vec<(f32, f32)>,
) {
    if continues {
        // One blank line between paragraphs; the item spacing above and below the dummy is
        // already part of it.
        let spacing_y = ui.style().item_spacing().1;
        let line = ui.text_line_height();
        gap(ui, (line - 2.0 * spacing_y).max(0.0));
    }
    let left = ui.cursor_screen_pos().x;
    // The cursor sits at -ScrollX, so the visible right edge is one window width past the
    // unscrolled left one.
    let mut right = left + ui.scroll_x() + avail_width(ui);
    let mut top = None;
    let mut bottom = 0.0;
    for part in &block.parts {
        match tag_color(part.color) {
            Some(color) => colored_line(ui, color, &part.text),
            None => ui.text(&part.text),
        }
        let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
        top.get_or_insert(min.y);
        bottom = max.y;
        // A line wider than the window is highlighted to its end.
        right = right.max(max.x);
    }
    let Some(top) = top else {
        return;
    };
    spans.push((top, bottom));
    if chosen {
        // The fill is translucent so the text under it stays readable.
        ui.draw_list().add_rect_filled(
            v2(left, top),
            v2(right, bottom),
            ui.color_u32(SELECTION),
            0.0,
        );
    }
}

/// The toggle row of a reasoning entry. Returns whether this frame flipped its open state.
fn reasoning_toggle(
    ui: &Ui<'_>,
    streaming: bool,
    owner: &str,
    at: usize,
    open: &mut HashSet<(String, usize)>,
    no_toggle: bool,
    rects: &mut Vec<(f32, f32, f32, f32)>,
) -> bool {
    let key = (owner.to_string(), at);
    let opened = open.contains(&key);
    let mark = if opened { "-" } else { "+" };
    let label = format!(
        "{mark} reasoning{}##reasoning-{at}",
        if streaming { " ..." } else { "" }
    );
    // The row stays in the visible span however far the transcript is scrolled sideways; its
    // width is taken before the move, which would shrink what the window reports as left.
    let width = avail_width(ui);
    ui.set_cursor_pos_x(ui.cursor_pos_x() + ui.scroll_x());
    let clicked = styled_button(ui, &label, width, &NEUTRAL);
    let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
    rects.push((min.x, min.y, max.x, max.y));
    // The release frame of a drag is still past the threshold; `igIsMouseDragging` is false by
    // then.
    let dragged = ui.is_mouse_drag_past_threshold(0);
    if clicked && !dragged && !no_toggle {
        if opened {
            open.remove(&key);
        } else {
            open.insert(key);
        }
        return true;
    }
    false
}

/// The last rows of streaming reasoning under its closed toggle. Its rect joins the toggle rects
/// so a long press on it starts no selection.
fn reasoning_card(
    ui: &Ui<'_>,
    text: &str,
    content_x: (f32, f32),
    rects: &mut Vec<(f32, f32, f32, f32)>,
) {
    let rows = live::last_rows(text);
    if rows.is_empty() {
        return;
    }
    colored_line(ui, DIM, &rows.join("\n"));
    let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
    rects.push((content_x.0, min.y, content_x.1, max.y));
}

/// Where the two handles of the selection sit, as screen points: the top-left of its first block
/// and the bottom-right of its last.
fn handle_centers(ui: &Ui<'_>, state: &UiState, scale: f32) -> Option<((f32, f32), (f32, f32))> {
    let range = state.block_selection?.range();
    let first = state.block_spans.get(*range.start())?;
    let last = state.block_spans.get(*range.end())?;
    // Inset by the radius so the whole circle is inside the child's clip and touchable.
    let inset = HANDLE_RADIUS_DP * scale;
    let right = state.content_x.1.min(scrollbar_left(ui)) - inset;
    Some(((state.content_x.0 + inset, first.0), (right, last.1)))
}

fn draw_handles(ui: &Ui<'_>, state: &UiState, scale: f32) {
    let Some((start, end)) = handle_centers(ui, state, scale) else {
        return;
    };
    // The draw list is the current window's, which clips the handles to the transcript.
    let list = ui.draw_list();
    let color = ui.color_u32(ACCENT[1]);
    for (x, y) in [start, end] {
        list.add_circle_filled(v2(x, y), HANDLE_RADIUS_DP * scale, color);
    }
}

/// Starts a handle drag when the press that just began is on a handle, and keeps that press from
/// scrolling. Returns whether it did.
fn handle_press(ui: &Ui<'_>, state: &mut UiState, scale: f32, free: bool) -> bool {
    if !ui.is_mouse_clicked(0) {
        return false;
    }
    state.handle_drag = None;
    state.selecting_blocks = false;
    state.long_press_handled = false;
    state.edge_carry = 0.0;
    if state.touch_cancelled {
        return false;
    }
    let Some((start, end)) = handle_centers(ui, state, scale) else {
        return false;
    };
    if !free || !ui.is_window_hovered(flag::HOVER_ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM) {
        return false;
    }
    let at = ui.mouse_pos();
    if on_scroll_bar(ui, at) {
        return false;
    }
    let half = HANDLE_DP * scale * 0.5;
    let near = |(x, y): (f32, f32)| (at.x - x).abs() <= half && (at.y - y).abs() <= half;
    // The end handle wins a tie, which is a one-block selection whose handles are close.
    let which = if near(end) {
        false
    } else if near(start) {
        true
    } else {
        return false;
    };
    state.handle_drag = Some(which);
    state.handle_grab_dy = at.y - if which { start.1 } else { end.1 };
    state.long_press_handled = true;
    state.press_owned = false;
    state.swallow_tap = true;
    true
}

/// The long press that starts a selection, its extension by the finger or a handle, the
/// auto-scroll at the edges and the clearing taps. Runs inside the transcript child after its
/// rows, so the spans are this frame's.
fn selection_gestures(ui: &Ui<'_>, state: &mut UiState, scale: f32, line: f32) {
    let io = ui.io();
    let down = ui.is_mouse_down(0);
    let released = ui.is_mouse_released(0);
    let mouse = ui.mouse_pos();
    let past_threshold = ui.is_mouse_drag_past_threshold(0);

    if down
        && state.press_owned
        && !state.touch_cancelled
        && !state.long_press_handled
        && io.mouse_down_duration(0) >= LONG_PRESS_SECS
        && !past_threshold
    {
        state.long_press_handled = true;
        let pressed = mouse;
        let on_toggle = state.toggle_rects.iter().any(|&(x0, y0, x1, y1)| {
            pressed.x >= x0 && pressed.x <= x1 && pressed.y >= y0 && pressed.y <= y1
        });
        // The press is a long one either way, so it must not scroll or toggle afterwards.
        state.transcript_scroll.abandon_press();
        state.swipe_back.disarm();
        state.swallow_tap = true;
        if !on_toggle && let Some(at) = select::block_at(&state.block_spans, pressed.y) {
            state.block_selection = Some(BlockSelection::new(at));
            state.selecting_blocks = true;
        }
    }

    if down {
        let grab = if state.handle_drag.is_some() {
            state.handle_grab_dy
        } else {
            0.0
        };
        let at = select::block_at(&state.block_spans, mouse.y - grab);
        if let (Some(selection), Some(at)) = (state.block_selection.as_mut(), at) {
            if state.selecting_blocks {
                selection.extend_to(at);
            } else if let Some(start) = state.handle_drag {
                state.handle_drag = Some(selection.move_handle(start, at));
            }
        }
        if state.selection_gesture() {
            edge_scroll(ui, state, mouse.y, scale, line, io.delta_time());
        }
    }

    if released
        && state.press_owned
        && !state.touch_cancelled
        && !state.long_press_handled
        && !past_threshold
        && state.block_selection.is_some()
    {
        state.clear_block_selection();
    }
    if !down {
        state.handle_drag = None;
        state.selecting_blocks = false;
        state.edge_carry = 0.0;
    }
    if released {
        state.press_owned = false;
        state.touch_cancelled = false;
    }
    draw_handles(ui, state, scale);
}

/// Scrolls the transcript while the finger is within a line of its top or bottom edge, so a
/// selection can reach blocks that are off screen.
fn edge_scroll(ui: &Ui<'_>, state: &mut UiState, mouse_y: f32, scale: f32, line: f32, dt: f32) {
    let top = ui.window_pos().y;
    // The zone ends above the horizontal bar, which the finger would otherwise be on.
    let bar = if ui.scroll_max_x() > 0.0 {
        ui.style().scrollbar_size()
    } else {
        0.0
    };
    let bottom = top + ui.window_height() - bar;
    let direction = if mouse_y < top + line {
        -1.0
    } else if mouse_y > bottom - line {
        1.0
    } else {
        state.edge_carry = 0.0;
        return;
    };
    state.edge_carry += direction * EDGE_SCROLL_DP * scale * dt;
    let whole = state.edge_carry.trunc();
    if whole != 0.0 {
        state.edge_carry -= whole;
        ui.set_scroll_y(ui.scroll_y() + whole);
    }
}

/// The bar above the prompt field while blocks are selected. Buttons rather than selectables, so
/// the release that ends a long press cannot trigger them.
pub(super) fn selection_bar(
    ui: &Ui<'_>,
    state: &mut UiState,
    blocks: &[Block],
    taps: &mut Vec<Tap>,
) {
    let Some(selection) = state.block_selection else {
        return;
    };
    let count = selection.range().count();
    caption(
        ui,
        &format!(
            "{count} block{} selected",
            if count == 1 { "" } else { "s" }
        ),
    );
    let (spacing_x, _) = ui.style().item_spacing();
    let half = (avail_width(ui) - spacing_x) * 0.5;
    if primary_button_sized(ui, "Copy##copy-blocks", half) {
        taps.push(Tap::CopyBlocks(select::copy_text(blocks, &selection)));
    }
    ui.same_line(0.0, -1.0);
    if secondary_button_sized(ui, "Clear##clear-blocks", avail_width(ui)) {
        state.clear_block_selection();
    }
}
