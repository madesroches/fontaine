//! Draws a `View` with Dear ImGui and reports what was tapped. The state lives in `App`; this
//! only renders it and forwards taps, so no session logic sits behind the unsafe FFI calls.

use std::collections::HashSet;
use std::ffi::{CString, c_char};

use dear_imgui_sys as sys;
use fontaine_remote::{BindingId, SessionKey};
use sys::{ImVec2_c, ImVec4_c};

use crate::app::{
    self, AgentHeader, DialogView, HomeGroup, IdleState, Screen, SessionRow, SessionState, View,
};
use crate::chrome::Chrome;
use crate::commands::{self, device_entries, line};
use crate::field::Field;
use crate::layout::{self, ChromeRects, Insets, Rect};
use crate::model::{DiffKind, Entry, TodoItem};
use crate::scroll::Pan;
use crate::select::{self, Block, BlockSelection, ColorTag};
use crate::swipe::SwipeBack;
use crate::zoom;

/// What the person did this frame.
#[derive(Debug, PartialEq)]
pub enum Tap {
    /// Put the cursor at this byte offset of the field and open the keyboard.
    MoveCursor(usize),
    /// Select from the first offset to the second, which is the moving end.
    SelectRange(usize, usize),
    Cut,
    Copy,
    /// Put this text, the selected transcript blocks, on the system clipboard.
    CopyBlocks(String),
    SelectAll,
    SubmitField,
    PasteField,
    GrantCamera,
    /// Open the scan view from home.
    OpenScan,
    ConfirmPairing,
    DeclinePairing,
    /// Open this live session.
    OpenSession(SessionKey),
    /// Delete this binding.
    ForgetBinding(BindingId),
    Interrupt,
    /// Show this agent's transcript; `None` is the main conversation.
    ViewAgent(Option<String>),
    /// Stop the agent on screen.
    StopAgent,
    /// Put this line in the prompt field and open the composer.
    InsertCommand(String),
    /// Ask the host for this permission mode, by its settings name.
    SetMode(String),
    /// The status pill was touched: open the drawer, or close it.
    ToggleDrawer,
    /// The drawer's handle or the dimmed transcript was touched.
    CloseChrome,
    /// The message button: open the composer.
    Compose,
    Approval(String),
    Question(usize),
    Back,
}

const WINDOW_FLAGS: i32 = sys::ImGuiWindowFlags_NoTitleBar
    | sys::ImGuiWindowFlags_NoResize
    | sys::ImGuiWindowFlags_NoMove
    | sys::ImGuiWindowFlags_NoCollapse
    | sys::ImGuiWindowFlags_NoSavedSettings;

/// A window of the session screen that floats over the transcript, which is drawn first and kept
/// behind them (ImGui puts a window created with `NoBringToFrontOnFocus` at the back).
const OVERLAY_FLAGS: i32 =
    WINDOW_FLAGS | sys::ImGuiWindowFlags_NoScrollbar | sys::ImGuiWindowFlags_NoScrollWithMouse;

/// A window that is as tall as its contents, at a width the caller fixes with size constraints.
const FITTED_FLAGS: i32 = WINDOW_FLAGS | sys::ImGuiWindowFlags_AlwaysAutoResize;

fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).expect("NUL bytes were removed")
}

fn v2(x: f32, y: f32) -> ImVec2_c {
    ImVec2_c { x, y }
}

fn text(body: &str) {
    let body = c(body);
    // SAFETY: a frame is open and `body` is a NUL-terminated string that outlives the call.
    unsafe { sys::igTextUnformatted(body.as_ptr(), std::ptr::null()) };
}

/// One line as it comes: never wrapped at the window edge, so a wide one scrolls sideways.
fn colored_line(rgba: [f32; 4], body: &str) {
    // SAFETY: a frame is open; the pushed color is popped below.
    unsafe { sys::igPushStyleColor_Vec4(sys::ImGuiCol_Text, self::rgba(rgba)) };
    text(body);
    // SAFETY: balances the push above.
    unsafe { sys::igPopStyleColor(1) };
}

fn wrapped(body: &str) {
    // SAFETY: a frame is open; wrap position 0 wraps at the window edge.
    unsafe { sys::igPushTextWrapPos(0.0) };
    text(body);
    // SAFETY: balances the push above.
    unsafe { sys::igPopTextWrapPos() };
}

fn colored(rgba: [f32; 4], body: &str) {
    let color = ImVec4_c {
        x: rgba[0],
        y: rgba[1],
        z: rgba[2],
        w: rgba[3],
    };
    // SAFETY: a frame is open; the pushed color is popped below.
    unsafe { sys::igPushStyleColor_Vec4(sys::ImGuiCol_Text, color) };
    wrapped(body);
    // SAFETY: balances the push above.
    unsafe { sys::igPopStyleColor(1) };
}

fn separator() {
    // SAFETY: a frame is open.
    unsafe { sys::igSeparator() };
}

fn avail_width() -> f32 {
    // SAFETY: a frame is open and a window is current.
    unsafe { sys::igGetContentRegionAvail() }.x
}

const ACCENT: [[f32; 4]; 3] = [
    [0.17, 0.42, 0.82, 1.0],
    [0.23, 0.50, 0.92, 1.0],
    [0.13, 0.34, 0.70, 1.0],
];
const NEUTRAL: [[f32; 4]; 3] = [
    [0.22, 0.24, 0.30, 1.0],
    [0.28, 0.31, 0.38, 1.0],
    [0.18, 0.20, 0.25, 1.0],
];
const BRIGHT: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const DIM: [f32; 4] = [0.62, 0.65, 0.70, 1.0];
/// Held this long without moving, a press on the field starts a selection.
const LONG_PRESS_SECS: f32 = 0.5;
const SELECTION: [f32; 4] = [0.23, 0.50, 0.92, 0.45];
const HEADING_SCALE: f32 = 1.4;
/// Side of the touch target of a selection handle.
const HANDLE_DP: f32 = 36.0;
const HANDLE_RADIUS_DP: f32 = 6.0;
/// How fast the transcript scrolls while a selection is dragged to its top or bottom edge.
const EDGE_SCROLL_DP: f32 = 12.0;

/// Per-frame state that outlives a frame and is not the app's.
#[derive(Default)]
pub struct UiState {
    /// What floats over the transcript: nothing, the composer or the drawer.
    pub chrome: Chrome,
    /// Height of the docked dialog and selection bar, measured last frame; zero while none shows.
    dock_h: f32,
    /// Height of the open composer, measured last frame.
    composer_h: f32,
    /// The viewed agent changed, so the sideways scroll starts over.
    reset_scroll_x: bool,
    /// A long press on the field that is still held, whether or not it has been dragged.
    selecting: Option<Selecting>,
    /// Reasoning rows the person opened, by the agent on screen (empty is main) and entry index.
    open_reasoning: HashSet<(String, usize)>,
    /// Touch-drag scrolling and fling of the transcript, on both axes.
    transcript_scroll: Pan,
    /// The leftward swipe on the transcript that leaves the session.
    swipe_back: SwipeBack,
    /// The touch in progress stopped a fling, so it must not also toggle a reasoning row.
    swallow_tap: bool,
    /// The transcript's blocks the person selected, as indices into this frame's block list.
    block_selection: Option<BlockSelection>,
    /// Top and bottom of each block's drawn items in screen pixels, rebuilt every frame.
    block_spans: Vec<(f32, f32)>,
    /// Screen rects of the reasoning toggles drawn this frame, which a long press must skip.
    toggle_rects: Vec<(f32, f32, f32, f32)>,
    /// The agent the selection belongs to, by the id the transcript uses (empty is main).
    viewed_for_selection: String,
    /// Which end a handle drag moves: true is the start.
    handle_drag: Option<bool>,
    /// How far below its handle's edge the press landed, taken off the finger so that touching a
    /// handle without moving leaves the selection alone.
    handle_grab_dy: f32,
    /// Left and right edge of the transcript's content in screen pixels, where the handles sit.
    content_x: (f32, f32),
    /// The press now held began over the transcript and was not given to anything else.
    press_owned: bool,
    /// A pinch took the touch over: until ImGui reports the button released, a press is not the
    /// transcript's, since the first finger's press can reach ImGui a frame after the cancel.
    touch_cancelled: bool,
    /// The text scale the transcript was last drawn with; `None` until it was drawn once, so the
    /// first frame never anchors the scroll.
    last_scale: Option<f32>,
    /// The text line height `block_spans` were drawn with.
    last_line: Option<f32>,
    /// The child's top and ScrollY that `block_spans` were drawn at, to turn them into content
    /// coordinates.
    spans_top: f32,
    spans_scroll: f32,
    /// The ScrollY the transcript starts the next frame with: this frame's scroll with every
    /// correction and drag already requested.
    scroll_next: f32,
    /// The transcript child as drawn last frame, scroll bars excluded.
    transcript_rect: Option<Rect>,
    /// The held press already got its long-press decision, so it is not made twice.
    long_press_handled: bool,
    /// A long press started a selection that the finger still extends.
    selecting_blocks: bool,
    /// The part of an edge auto-scroll step below one pixel.
    edge_carry: f32,
    todos_open: bool,
    commands_open: bool,
    /// Home shows Forget on each binding instead of its scope tag.
    managing: bool,
}

impl UiState {
    pub fn clear_block_selection(&mut self) {
        self.block_selection = None;
        self.handle_drag = None;
        self.selecting_blocks = false;
    }

    fn selection_gesture(&self) -> bool {
        self.selecting_blocks || self.handle_drag.is_some()
    }

    /// Where the transcript was drawn last frame, minus its scroll bars; `None` off the session
    /// screen.
    pub fn transcript_rect(&self) -> Option<Rect> {
        self.transcript_rect
    }

    /// A pinch took the touch from the transcript: it must neither scroll, fling, select, open the
    /// copy popup nor toggle a reasoning row. An existing block selection stays; its indices do
    /// not change with the text size.
    pub fn cancel_touch(&mut self) {
        self.transcript_scroll.abandon_press();
        self.transcript_scroll.cancel();
        self.swipe_back.disarm();
        self.press_owned = false;
        self.selecting_blocks = false;
        self.handle_drag = None;
        self.long_press_handled = false;
        self.swallow_tap = true;
        self.touch_cancelled = true;
    }
}

#[derive(Clone, Copy)]
struct Selecting {
    anchor: usize,
    moved: bool,
}

/// The camera image as a GL texture and the UV of each card corner (top-left, top-right,
/// bottom-right, bottom-left), already turned upright and cropped to a square.
#[derive(Clone, Copy, Debug)]
pub struct PreviewView {
    pub texture: u32,
    pub uv: [(f32, f32); 4],
}

/// Everything `draw` needs besides the view.
pub struct Frame<'a> {
    pub display: (f32, f32),
    pub insets: Insets,
    pub margin: f32,
    /// Display density: pixels per dp.
    pub scale: f32,
    /// The text typed so far, with its cursor and selection.
    pub field: &'a Field,
    /// Whether the scan screen can show the camera.
    pub camera_ready: bool,
    pub camera_denied: bool,
    /// The live image behind the scan card's label; `None` until a frame has arrived.
    pub preview: Option<PreviewView>,
    pub scroll_to_end: bool,
    /// Transcript text size as a factor of the base size; the rest of the UI keeps its size.
    pub text_scale: f32,
    /// The pinch centre in screen pixels, while a pinch moved this frame.
    pub zoom_focus: Option<(f32, f32)>,
}

#[cfg(test)]
thread_local! {
    /// Where each button was drawn this frame, keyed by the part of its label after `##` (the
    /// whole label without one), so tests find a control without sweeping coordinates.
    static ITEM_RECTS: std::cell::RefCell<Vec<(String, Rect)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn item_key(label: &str) -> &str {
    label
        .split_once("###")
        .or_else(|| label.split_once("##"))
        .map_or(label, |(_, id)| id)
}

/// Records the rect of the item just drawn.
#[cfg(test)]
fn record_item_rect(key: &str) {
    // SAFETY: a frame is open and an item was just submitted.
    let (min, max) = unsafe { (sys::igGetItemRectMin(), sys::igGetItemRectMax()) };
    ITEM_RECTS.with(|rects| {
        rects.borrow_mut().push((
            key.to_string(),
            Rect {
                x: min.x,
                y: min.y,
                w: max.x - min.x,
                h: max.y - min.y,
            },
        ));
    });
}

fn rgba(color: [f32; 4]) -> ImVec4_c {
    ImVec4_c {
        x: color[0],
        y: color[1],
        z: color[2],
        w: color[3],
    }
}

fn styled_button(label: &str, width: f32, colors: &[[f32; 4]; 3]) -> bool {
    styled_button_sized(label, (width, 0.0), colors)
}

fn styled_button_sized(label: &str, size: (f32, f32), colors: &[[f32; 4]; 3]) -> bool {
    let label = c(label);
    // SAFETY: a frame is open; the three pushed colors are popped below and `label` is
    // NUL-terminated.
    unsafe {
        sys::igPushStyleColor_Vec4(sys::ImGuiCol_Button, rgba(colors[0]));
        sys::igPushStyleColor_Vec4(sys::ImGuiCol_ButtonHovered, rgba(colors[1]));
        sys::igPushStyleColor_Vec4(sys::ImGuiCol_ButtonActive, rgba(colors[2]));
        let pressed = sys::igButton(label.as_ptr(), v2(size.0, size.1));
        sys::igPopStyleColor(3);
        #[cfg(test)]
        record_item_rect(item_key(label.to_str().expect("labels are built from str")));
        pressed
    }
}

fn primary_button(label: &str) -> bool {
    primary_button_sized(label, avail_width())
}

fn primary_button_sized(label: &str, width: f32) -> bool {
    styled_button(label, width, &ACCENT)
}

fn secondary_button(label: &str) -> bool {
    secondary_button_sized(label, avail_width())
}

fn secondary_button_sized(label: &str, width: f32) -> bool {
    styled_button(label, width, &NEUTRAL)
}

fn heading(body: &str) {
    // SAFETY: a frame is open; the font and color pushed here are popped below.
    unsafe {
        sys::igPushFont(
            std::ptr::null_mut(),
            (*sys::igGetStyle()).FontSizeBase * HEADING_SCALE,
        );
        sys::igPushStyleColor_Vec4(sys::ImGuiCol_Text, rgba(BRIGHT));
    }
    wrapped(body);
    // SAFETY: balances the pushes above.
    unsafe {
        sys::igPopStyleColor(1);
        sys::igPopFont();
    }
}

fn caption(body: &str) {
    colored(DIM, body);
}

fn gap(px: f32) {
    // SAFETY: a frame is open.
    unsafe { sys::igDummy(v2(0.0, px)) };
}

fn half_line() -> f32 {
    // SAFETY: a frame is open.
    let line = unsafe { sys::igGetTextLineHeight() };
    line * 0.5
}

fn style_pair(pick: impl FnOnce(&sys::ImGuiStyle) -> ImVec2_c) -> (f32, f32) {
    // SAFETY: the style lives as long as the context.
    let v = pick(unsafe { &*sys::igGetStyle() });
    (v.x, v.y)
}

fn avail() -> (f32, f32) {
    // SAFETY: a frame is open and a window is current.
    let v = unsafe { sys::igGetContentRegionAvail() };
    (v.x, v.y)
}

/// Draws the whole screen into a window covering the display minus the system's insets.
pub fn draw(view: &View<'_>, frame: &Frame<'_>, state: &mut UiState) -> Vec<Tap> {
    #[cfg(test)]
    ITEM_RECTS.with(|rects| rects.borrow_mut().clear());
    let mut taps = Vec::new();
    let in_session = matches!(view.screen, Screen::Session);
    let title = c("fontaine");
    let (pos, size) = layout::safe_rect(frame.display, frame.insets);
    // SAFETY: a frame is open; the window is closed by the `igEnd` below, and the padding is
    // pushed only around `igBegin`, which is where the window reads it.
    unsafe {
        sys::igSetNextWindowPos(v2(pos.0, pos.1), sys::ImGuiCond_Always, v2(0.0, 0.0));
        sys::igSetNextWindowSize(v2(size.0, size.1), sys::ImGuiCond_Always);
        sys::igPushStyleVar_Vec2(
            sys::ImGuiStyleVar_WindowPadding,
            v2(frame.margin, frame.margin),
        );
        // The transcript scrolls itself; the window under it never does.
        let flags = sys::ImGuiWindowFlags_NoBringToFrontOnFocus
            | if in_session {
                OVERLAY_FLAGS
            } else {
                WINDOW_FLAGS
            };
        sys::igBegin(title.as_ptr(), std::ptr::null_mut(), flags);
        sys::igPopStyleVar(1);
    }
    // The session shows a notice under its pill instead.
    if !in_session && let Some(notice) = view.notice {
        colored([1.0, 0.8, 0.3, 1.0], notice);
        gap(half_line());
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
        Screen::Home => home(view, state, &mut taps),
        Screen::Scan => scan(frame, state, &mut taps),
        Screen::Confirm { host } => {
            heading(&format!("Pair with {host}?"));
            caption(
                "The terminal on that machine will ask you to confirm before this phone is paired.",
            );
            gap(half_line());
            if primary_button("Pair") {
                taps.push(Tap::ConfirmPairing);
            }
            if secondary_button("Cancel") {
                taps.push(Tap::DeclinePairing);
            }
        }
        Screen::Pairing { host, bound } => {
            if *bound {
                heading(&format!("Waiting for {host} to connect…"));
                caption("The session connects to this app while it is open.");
            } else {
                heading(&format!("Waiting for {host} to confirm"));
                caption("Answer y in the host terminal.");
            }
            gap(half_line());
            if secondary_button("Cancel") {
                taps.push(Tap::Back);
            }
        }
        Screen::Session => blocks = Some(session(view, frame, state, &mut taps)),
        Screen::Error(message) => {
            colored([1.0, 0.45, 0.4, 1.0], message);
            gap(half_line());
            if secondary_button("Back") {
                taps.push(Tap::Back);
            }
        }
    }
    // SAFETY: closes the window opened above.
    unsafe { sys::igEnd() };
    if let Some(blocks) = blocks {
        overlays(view, frame, state, &blocks, &mut taps);
    } else {
        // Leaving from the drawer: the modal is only drawn on the session, and an open one that
        // is not drawn still blocks every tap on the other screens.
        let name = c("drawer");
        // SAFETY: a frame is open; this closes the drawer popup, if it is still open.
        unsafe {
            if sys::igIsPopupOpen_Str(name.as_ptr(), 0) {
                sys::igClosePopupToLevel(0, true);
            }
        }
    }
    taps
}

/// Whether the press landed inside the rect, limited to the part of it the current window shows:
/// a field scrolled partly out of view is not tappable where it is cut off.
fn mouse_clicked_in(min: ImVec2_c, max: ImVec2_c) -> bool {
    // SAFETY: a frame is open; the context is current and the io struct lives as long as it.
    let (at, clip_min, clip_max) = unsafe {
        let list = sys::igGetWindowDrawList();
        (
            (*sys::igGetIO_Nil()).MouseClickedPos[0],
            sys::ImDrawList_GetClipRectMin(list),
            sys::ImDrawList_GetClipRectMax(list),
        )
    };
    let (min, max) = (
        ImVec2_c {
            x: min.x.max(clip_min.x),
            y: min.y.max(clip_min.y),
        },
        ImVec2_c {
            x: max.x.min(clip_max.x),
            y: max.y.min(clip_max.y),
        },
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
struct Layout {
    text: String,
    body: CString,
    font: *mut sys::ImFont,
    size: f32,
    wrap: f32,
    lines: Vec<Line>,
}

impl Layout {
    /// Follows the line loop of `ImFont::RenderText`, which `ImDrawList_AddText_FontPtr` runs, so
    /// the lines are the ones it draws.
    fn new(text: &str, wrap: f32) -> Self {
        let body = c(text);
        // SAFETY: a frame is open.
        let (font, size) = unsafe { (sys::igGetFont(), sys::igGetFontSize()) };
        let mut layout = Layout {
            text: text.replace('\0', ""),
            body,
            font,
            size,
            wrap,
            lines: Vec::new(),
        };
        layout.wrap_lines();
        layout
    }

    fn at(&self, offset: usize) -> *const c_char {
        // SAFETY: callers pass offsets within the text, so the pointer stays inside `body`.
        unsafe { self.body.as_ptr().add(offset) }
    }

    fn offset_of(&self, pointer: *const c_char) -> usize {
        pointer as usize - self.body.as_ptr() as usize
    }

    fn wrap_lines(&mut self) {
        let len = self.text.len();
        let mut line_start = 0;
        let mut s = 0;
        let mut wrap_end: Option<usize> = None;
        while s < len {
            let end = *wrap_end.get_or_insert_with(|| {
                // SAFETY: `s` is within the text and `len` is its end; the font belongs to the
                // current context.
                let found = unsafe {
                    sys::ImFont_CalcWordWrapPosition(
                        self.font,
                        self.size,
                        self.at(s),
                        self.at(len),
                        self.wrap,
                    )
                };
                self.offset_of(found)
            });
            if s >= end {
                self.lines.push(Line {
                    start: line_start,
                    end: s,
                });
                // SAFETY: both pointers lie within the text; the call only reads between them.
                let next =
                    unsafe { sys::igImTextCalcWordWrapNextLineStart(self.at(s), self.at(len), 0) };
                // A wrap width too small for one char would not advance: take the char.
                s = self.offset_of(next).max(s + 1).min(len);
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

    fn width(&self, from: usize, to: usize) -> f32 {
        // SAFETY: both offsets are within the text; unrounded widths, as the draw uses.
        unsafe {
            sys::ImFont_CalcTextSizeA(
                self.font,
                self.size,
                f32::MAX,
                0.0,
                self.at(from),
                self.at(to),
                std::ptr::null_mut(),
            )
        }
        .x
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
fn field_frame(
    id: &str,
    field: &Field,
    hint: &str,
    state: &mut UiState,
    taps: &mut Vec<Tap>,
    width: f32,
) {
    let (pad_x, pad_y) = style_pair(|s| s.FramePadding);
    // SAFETY: the style lives as long as the context.
    let border = unsafe { (*sys::igGetStyle()).FrameBorderSize };
    // Whole pixels, so the wrap is the same at every use; valid while the padding is at least the
    // frame border.
    let wrap = (width.floor() - 2.0 * pad_x).max(1.0);
    let layout = Layout::new(field.as_str(), wrap);
    let hint_layout = field.is_empty().then(|| Layout::new(hint, wrap));
    let shown = hint_layout.as_ref().unwrap_or(&layout);
    // SAFETY: a frame is open.
    let line_h = unsafe { sys::igGetTextLineHeight() };
    let height = shown.height().max(line_h) + 2.0 * pad_y + 2.0 * border;
    // SAFETY: a frame is open.
    let min = unsafe { sys::igGetCursorScreenPos() };
    let max = ImVec2_c {
        x: min.x + width,
        y: min.y + height,
    };
    let mut origin = v2(min.x + pad_x, min.y + pad_y);
    let child = c(id);
    // SAFETY: a frame is open; the child is ended below whether or not it is visible.
    let open = unsafe {
        sys::igBeginChild_Str(
            child.as_ptr(),
            v2(width, height),
            sys::ImGuiChildFlags_FrameStyle,
            sys::ImGuiWindowFlags_NoScrollbar | sys::ImGuiWindowFlags_NoScrollWithMouse,
        )
    };
    if open {
        // SAFETY: a frame is open and this child is its current window; `shown.body` is
        // NUL-terminated and outlives the draw calls. The wrap is the layout's, so the text breaks
        // where the layout says.
        unsafe {
            let at = sys::igGetCursorScreenPos();
            origin = v2(at.x.trunc(), at.y.trunc());
            let list = sys::igGetWindowDrawList();
            if let Some(range) = field.selection() {
                let color = sys::igGetColorU32_Vec4(rgba(SELECTION));
                for (left, top, right, bottom) in layout.selection_boxes(range) {
                    sys::ImDrawList_AddRectFilled(
                        list,
                        v2(origin.x + left, origin.y + top),
                        v2(origin.x + right, origin.y + bottom),
                        color,
                        0.0,
                        0,
                    );
                }
            }
            if let Some(range) = field.composing()
                && !field.is_empty()
            {
                let color = sys::igGetColorU32_Vec4(rgba(BRIGHT));
                for (left, _, right, bottom) in layout.selection_boxes(range) {
                    let y = origin.y + bottom - 1.0;
                    sys::ImDrawList_AddLine(
                        list,
                        v2(origin.x + left, y),
                        v2(origin.x + right, y),
                        color,
                        1.5,
                        0,
                    );
                }
            }
            let tint = if field.is_empty() {
                [0.55, 0.55, 0.55, 1.0]
            } else {
                BRIGHT
            };
            sys::ImDrawList_AddText_FontPtr(
                list,
                shown.font,
                shown.size,
                origin,
                sys::igGetColorU32_Vec4(rgba(tint)),
                shown.body.as_ptr(),
                std::ptr::null(),
                shown.wrap,
                std::ptr::null(),
            );
            let (x, y) = layout.caret(field.cursor());
            sys::ImDrawList_AddLine(
                list,
                v2(origin.x + x, origin.y + y),
                v2(origin.x + x, origin.y + y + layout.size),
                sys::igGetColorU32_Vec4(rgba(BRIGHT)),
                1.5,
                0,
            );
            sys::igDummy(v2(wrap, shown.height().max(line_h)));
        }
    }
    // SAFETY: balances `igBeginChild_Str`, which requires an end call even when it returned false.
    unsafe { sys::igEndChild() };

    let menu = c(&format!("{id}-menu"));
    let index_at = |at: ImVec2_c| layout.hit(at.x - origin.x, at.y - origin.y);
    // SAFETY: a frame is open; these only read input state and open or draw a popup of this window.
    unsafe {
        let io = sys::igGetIO_Nil();
        let popup_open = sys::igIsPopupOpen_Str(menu.as_ptr(), 0);
        let press_here = mouse_clicked_in(min, max);
        let down = sys::igIsMouseDown_Nil(0);
        let released = sys::igIsMouseReleased_Nil(0);
        let held = (*io).MouseDownDuration[0];
        if !down && !released {
            state.selecting = None;
        }
        if press_here
            && !popup_open
            && state.selecting.is_none()
            && down
            && held >= LONG_PRESS_SECS
            && !sys::igIsMouseDragging(0, -1.0)
        {
            state.selecting = Some(Selecting {
                anchor: index_at((*io).MouseClickedPos[0]),
                moved: false,
            });
        }
        if let Some(selecting) = state.selecting.as_mut()
            && down
            && sys::igIsMouseDragging(0, -1.0)
        {
            selecting.moved = true;
            taps.push(Tap::SelectRange(
                selecting.anchor,
                index_at(sys::igGetMousePos()),
            ));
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
            sys::igOpenPopup_Str(menu.as_ptr(), 0);
        }
        // `igIsMouseDragging` is false once the button is up, so the release frame asks whether
        // the finger ever moved past the threshold instead.
        if press_here
            && !popup_open
            && released
            && (*io).MouseDownDurationPrev[0] < LONG_PRESS_SECS
            && !sys::igIsMouseDragPastThreshold(0, -1.0)
        {
            taps.push(Tap::MoveCursor(index_at(sys::igGetMousePos())));
        }
        // The popup is drawn after the release check above, so a tap on its entry, which sits over
        // the field, still sees it open and does not also count as a tap on the field.
        if sys::igBeginPopup(menu.as_ptr(), 0) {
            // Buttons, not selectables: the release that ends the long press cannot trigger
            // them, only a fresh tap can.
            if field.selection().is_some() {
                if primary_button_sized("Cut", 0.0) {
                    taps.push(Tap::Cut);
                    sys::igCloseCurrentPopup();
                }
                if primary_button_sized("Copy", 0.0) {
                    taps.push(Tap::Copy);
                    sys::igCloseCurrentPopup();
                }
            }
            if primary_button_sized("Paste", 0.0) {
                taps.push(Tap::PasteField);
                sys::igCloseCurrentPopup();
            }
            if primary_button_sized("Select all", 0.0) {
                taps.push(Tap::SelectAll);
                sys::igCloseCurrentPopup();
            }
            sys::igEndPopup();
        }
    }
}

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

fn dot_color(rgb: [f32; 3], pulsing: bool) -> u32 {
    // SAFETY: a frame is open.
    unsafe {
        let alpha = if pulsing {
            0.55 + 0.45 * (sys::igGetTime() as f32 * 5.0).sin()
        } else {
            1.0
        };
        sys::igGetColorU32_Vec4(ImVec4_c {
            x: rgb[0],
            y: rgb[1],
            z: rgb[2],
            w: alpha,
        })
    }
}

fn text_width(body: &str) -> f32 {
    let body = c(body);
    // SAFETY: a frame is open and `body` is NUL-terminated.
    unsafe { sys::igCalcTextSize(body.as_ptr(), std::ptr::null(), true, -1.0) }.x
}

/// A small button at the right end of the line the cursor is on.
fn right_button(label: &str, colors: &[[f32; 4]; 3]) -> bool {
    let (pad_x, _) = style_pair(|s| s.FramePadding);
    let width = text_width(label) + 2.0 * pad_x;
    // SAFETY: a frame is open.
    unsafe {
        sys::igSameLine(0.0, -1.0);
        sys::igSetCursorPosX(sys::igGetCursorPosX() + (avail_width() - width).max(0.0));
    }
    styled_button_sized(label, (width, 0.0), colors)
}

/// Dim text at the right end of the line the cursor is on.
fn right_tag(body: &str) {
    let width = text_width(body);
    // SAFETY: a frame is open.
    unsafe {
        sys::igSameLine(0.0, -1.0);
        sys::igSetCursorPosX(sys::igGetCursorPosX() + (avail_width() - width).max(0.0));
    }
    colored_line(DIM, body);
}

fn home(view: &View<'_>, state: &mut UiState, taps: &mut Vec<Tap>) {
    if view.is_empty_home() {
        home_empty(taps);
        return;
    }
    heading("Sessions");
    let word = if state.managing { "Done" } else { "Manage" };
    if right_button(&format!("{word}###manage"), &NEUTRAL) {
        state.managing = !state.managing;
    }
    if state.managing && view.groups.iter().any(|g| g.binding.is_some()) {
        caption("Forget rejects a binding's sessions until the next pairing.");
    }
    gap(half_line() * 0.5);

    let (_, pad_y) = style_pair(|s| s.FramePadding);
    let (_, spacing_y) = style_pair(|s| s.ItemSpacing);
    // SAFETY: a frame is open.
    let line = unsafe { sys::igGetTextLineHeight() };
    let region_h = (avail().1 - (line + 2.0 * pad_y) - spacing_y).max(line);
    let name = c("groups");
    // SAFETY: a frame is open; the child is ended below whether or not it is visible.
    let open = unsafe { sys::igBeginChild_Str(name.as_ptr(), v2(0.0, region_h), 0, 0) };
    if open {
        for (at, group) in view.groups.iter().enumerate() {
            home_group(at, group, state.managing, taps);
            gap(half_line());
        }
    }
    // SAFETY: balances `igBeginChild_Str`, which requires an end call even when it returned false.
    unsafe { sys::igEndChild() };
    if secondary_button("Connect a new project") {
        taps.push(Tap::OpenScan);
    }
}

fn home_empty(taps: &mut Vec<Tap>) {
    heading("Connect to a Fontaine host");
    caption("Nothing is paired with this phone yet.");
    gap(half_line());
    wrapped(
        "1. In a Fontaine terminal on your computer, run /remote-control-project to control every \
         session in that folder, or /remote-control-session for that session only.",
    );
    wrapped("2. Scan the QR code it shows.");
    wrapped("3. Press y in the terminal to confirm this phone.");
    gap(half_line());
    if primary_button("Scan a QR code") {
        taps.push(Tap::OpenScan);
    }
}

fn home_group(at: usize, group: &HomeGroup, managing: bool, taps: &mut Vec<Tap>) {
    let id = c(&format!("group-{at}"));
    // SAFETY: a frame is open; the child is ended below whether or not it is visible.
    let open = unsafe {
        sys::igBeginChild_Str(
            id.as_ptr(),
            v2(0.0, 0.0),
            sys::ImGuiChildFlags_Borders | sys::ImGuiChildFlags_AutoResizeY,
            0,
        )
    };
    if open {
        let forget = managing.then_some(group.binding).flatten();
        let tag = if group.this_session {
            "this session only"
        } else {
            "project"
        };
        let (pad_x, _) = style_pair(|s| s.FramePadding);
        let reserved = match forget {
            Some(_) => text_width("Forget") + 2.0 * pad_x,
            None => text_width(tag),
        };
        let (spacing_x, _) = style_pair(|s| s.ItemSpacing);
        // SAFETY: a frame is open inside a child; the pushes are popped below.
        unsafe {
            sys::igPushFont(
                std::ptr::null_mut(),
                (*sys::igGetStyle()).FontSizeBase * 1.15,
            );
            sys::igPushStyleColor_Vec4(sys::ImGuiCol_Text, rgba(BRIGHT));
            sys::igPushTextWrapPos(
                sys::igGetCursorPosX() + (avail_width() - reserved - spacing_x).max(1.0),
            );
        }
        text(&group.title);
        // SAFETY: balances the pushes above.
        unsafe {
            sys::igPopTextWrapPos();
            sys::igPopStyleColor(1);
            sys::igPopFont();
        }
        match forget {
            Some(binding) => {
                if right_button(&host_label("Forget", &binding.short()), &NEUTRAL) {
                    taps.push(Tap::ForgetBinding(binding));
                }
            }
            None => right_tag(tag),
        }
        for row in &group.sessions {
            session_row(row, taps);
        }
        if let Some(idle) = group.idle {
            idle_line(idle, group.this_session);
        }
    }
    // SAFETY: balances `igBeginChild_Str`, which requires an end call even when it returned false.
    unsafe { sys::igEndChild() };
}

/// One full-width tappable row. The text is drawn on the draw list, so a `##` in a name the host
/// supplied cannot cut it.
fn session_row(row: &SessionRow, taps: &mut Vec<Tap>) {
    let short = fontaine_remote::short_node(&row.key.0.to_string());
    let id = c(&format!("##{short}"));
    let (pad_x, pad_y) = style_pair(|s| s.FramePadding);
    // SAFETY: a frame is open.
    let line = unsafe { sys::igGetTextLineHeight() };
    let height = line + 2.0 * pad_y + pad_y;
    let (rgb, pulsing, word) = state_look(row.state);
    let label = c(&row.label);
    let word_c = c(word);
    let word_w = text_width(word);
    // SAFETY: a frame is open; the draw list and the invisible button belong to the current
    // window, the strings are NUL-terminated and the clip rect is popped below.
    let pressed = unsafe {
        let pressed = sys::igInvisibleButton(id.as_ptr(), v2(avail_width(), height), 0);
        #[cfg(test)]
        record_item_rect(&short);
        let (min, max) = (sys::igGetItemRectMin(), sys::igGetItemRectMax());
        let list = sys::igGetWindowDrawList();
        let held = sys::igIsItemActive();
        sys::ImDrawList_AddRectFilled(
            list,
            min,
            max,
            sys::igGetColorU32_Vec4(rgba(if held {
                [0.18, 0.20, 0.26, 1.0]
            } else {
                [0.12, 0.14, 0.19, 1.0]
            })),
            height * 0.25,
            0,
        );
        let dot = line * 0.6;
        let mid = min.y + height * 0.5;
        sys::ImDrawList_AddCircleFilled(
            list,
            v2(min.x + pad_x + dot * 0.5, mid),
            dot * 0.5,
            dot_color(rgb, pulsing),
            0,
        );
        let text_y = mid - line * 0.5;
        let word_x = max.x - pad_x - word_w;
        sys::ImDrawList_AddText_Vec2(
            list,
            v2(word_x, text_y),
            dot_color(rgb, false),
            word_c.as_ptr(),
            std::ptr::null(),
        );
        let label_x = min.x + pad_x + dot + line * 0.4;
        sys::igPushClipRect(
            v2(label_x, min.y),
            v2((word_x - line * 0.4).max(label_x), max.y),
            true,
        );
        sys::ImDrawList_AddText_Vec2(
            list,
            v2(label_x, text_y),
            sys::igGetColorU32_Vec4(rgba(BRIGHT)),
            label.as_ptr(),
            std::ptr::null(),
        );
        sys::igPopClipRect();
        pressed
    };
    if pressed {
        taps.push(Tap::OpenSession(row.key));
    }
}

/// Why a group shows no session, after its dot.
fn idle_line(idle: IdleState, this_session: bool) {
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
    // SAFETY: a frame is open inside a child; the draw list is the current window's.
    unsafe {
        let line = sys::igGetTextLineHeight();
        let dot = line * 0.6;
        sys::igDummy(v2(dot, line));
        let min = sys::igGetItemRectMin();
        sys::ImDrawList_AddCircleFilled(
            sys::igGetWindowDrawList(),
            v2(min.x + dot * 0.5, min.y + line * 0.5),
            dot * 0.5,
            dot_color(rgb, pulsing),
            0,
        );
        sys::igSameLine(0.0, line * 0.4);
    }
    colored(DIM, message);
}

fn scan(frame: &Frame<'_>, state: &mut UiState, taps: &mut Vec<Tap>) {
    if secondary_button_sized("Back", 0.0) {
        taps.push(Tap::Back);
    }
    heading("Connect a new project");
    caption("Scan the QR code the host shows, or paste a pairing link.");
    gap(half_line());

    let (_, pad_y) = style_pair(|s| s.FramePadding);
    let (_, spacing_y) = style_pair(|s| s.ItemSpacing);
    // SAFETY: a frame is open.
    let line = unsafe { sys::igGetTextLineHeight() };
    let below = line + (line + 2.0 * pad_y) + (line + 2.0 * pad_y) + 3.0 * spacing_y;
    let (avail_w, avail_h) = avail();
    let side = layout::card_side(avail_w, avail_h, below, 8.0 * line);
    scan_card(frame, side, avail_w, taps);

    caption("Or paste a pairing link or ticket");
    field_frame(
        "field",
        frame.field,
        "type here",
        state,
        taps,
        avail_width(),
    );
    if !frame.field.is_empty() && primary_button("Use this") {
        taps.push(Tap::SubmitField);
    }
}

/// A button label whose visible text is `name` as given and whose ImGui id is the short id, so
/// two entries never share one. ImGui hides everything from the first `##`, so a name must not
/// hold one: a space goes between consecutive `#`, and another before the `###` id.
fn host_label(name: &str, short: &str) -> String {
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

fn text_height(body: &str, width: f32) -> f32 {
    let body = c(body);
    // SAFETY: a frame is open and `body` is NUL-terminated.
    unsafe { sys::igCalcTextSize(body.as_ptr(), std::ptr::null(), false, width.max(1.0)) }.y
}

fn centered_wrapped(body: &str, tint: [f32; 4]) {
    let width = avail_width();
    let c_body = c(body);
    // SAFETY: a frame is open and `c_body` is NUL-terminated.
    let size =
        unsafe { sys::igCalcTextSize(c_body.as_ptr(), std::ptr::null(), false, width.max(1.0)) };
    if size.x < width {
        // SAFETY: a frame is open.
        unsafe { sys::igSetCursorPosX(sys::igGetCursorPosX() + (width - size.x) * 0.5) };
    }
    colored(tint, body);
}

fn scan_card(frame: &Frame<'_>, side: f32, avail_w: f32, taps: &mut Vec<Tap>) {
    let id = c("scan-card");
    // SAFETY: a frame is open.
    unsafe {
        if side < avail_w {
            sys::igSetCursorPosX(sys::igGetCursorPosX() + (avail_w - side) * 0.5);
        }
    }
    // SAFETY: a frame is open; the child is ended below whether or not it is visible.
    let open = unsafe {
        sys::igBeginChild_Str(
            id.as_ptr(),
            v2(side, side),
            sys::ImGuiChildFlags_Borders,
            sys::ImGuiWindowFlags_NoScrollbar | sys::ImGuiWindowFlags_NoScrollWithMouse,
        )
    };
    if open {
        let (inner_w, inner_h) = avail();
        let (_, spacing_y) = style_pair(|s| s.ItemSpacing);
        let (_, pad_y) = style_pair(|s| s.FramePadding);
        // SAFETY: a frame is open.
        let line = unsafe { sys::igGetTextLineHeight() };
        let button_h = line + 2.0 * pad_y;
        if frame.camera_ready {
            let hint = "Point the camera at the code in the terminal.";
            let total = line + spacing_y + text_height(hint, inner_w);
            if let Some(preview) = frame.preview {
                draw_preview(&preview, inner_w, inner_h, total + 2.0 * spacing_y);
                // Sit the label in the strip at the bottom of the image.
                // SAFETY: a frame is open and inside a child window.
                unsafe {
                    sys::igSetCursorPosY(
                        sys::igGetCursorPosY() + (inner_h - total - spacing_y).max(0.0),
                    );
                }
            } else {
                center_vertically(inner_h, total);
            }
            scanning_label(line);
            centered_wrapped(hint, DIM);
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
                text_height(detail, inner_w) + spacing_y
            };
            let total = line + spacing_y + detail_h + button_h;
            center_vertically(inner_h, total);
            centered_wrapped(title, BRIGHT);
            if !detail.is_empty() {
                centered_wrapped(detail, DIM);
            }
            if primary_button("Allow camera") {
                taps.push(Tap::GrantCamera);
            }
        }
    }
    // SAFETY: balances `igBeginChild_Str`, which requires an end call even when it returned false.
    unsafe { sys::igEndChild() };
}

/// Fills the card's content area with the camera image and darkens a strip of `strip_h` at the
/// bottom so the label stays legible over a bright scene.
fn draw_preview(preview: &PreviewView, width: f32, height: f32, strip_h: f32) {
    // SAFETY: a frame is open inside the card; the draw list is the current window's and the
    // texture name is a live GL texture of the current context for this frame's render.
    unsafe {
        let origin = sys::igGetCursorScreenPos();
        let list = sys::igGetWindowDrawList();
        let at = |x: f32, y: f32| v2(origin.x + x, origin.y + y);
        let uv = |i: usize| v2(preview.uv[i].0, preview.uv[i].1);
        let texture = sys::ImTextureRef_c {
            _TexID: u64::from(preview.texture),
            ..Default::default()
        };
        sys::ImDrawList_AddImageQuad(
            list,
            texture,
            at(0.0, 0.0),
            at(width, 0.0),
            at(width, height),
            at(0.0, height),
            uv(0),
            uv(1),
            uv(2),
            uv(3),
            0xFFFF_FFFF,
        );
        let strip = sys::igGetColorU32_Vec4(ImVec4_c {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 0.6,
        });
        sys::ImDrawList_AddRectFilled(
            list,
            at(0.0, (height - strip_h).max(0.0)),
            at(width, height),
            strip,
            0.0,
            0,
        );
    }
}

fn center_vertically(inner_h: f32, content_h: f32) {
    let offset = ((inner_h - content_h) * 0.5).max(0.0);
    if offset > 0.0 {
        // SAFETY: a frame is open and inside a child window.
        unsafe { sys::igSetCursorPosY(sys::igGetCursorPosY() + offset) };
    }
}

/// "Scanning" with a dot that pulses, so a stalled frame loop is visible.
fn scanning_label(line: f32) {
    let label = "Scanning";
    let dot = line * 0.6;
    let spacing = line * 0.4;
    let text_w = {
        let c_label = c(label);
        // SAFETY: a frame is open and `c_label` is NUL-terminated.
        unsafe { sys::igCalcTextSize(c_label.as_ptr(), std::ptr::null(), false, -1.0) }.x
    };
    let width = avail_width();
    let total = dot + spacing + text_w;
    // SAFETY: a frame is open inside the card; the draw list is the current window's.
    unsafe {
        if total < width {
            sys::igSetCursorPosX(sys::igGetCursorPosX() + (width - total) * 0.5);
        }
        sys::igDummy(v2(dot, line));
        let min = sys::igGetItemRectMin();
        let pulse = 0.55 + 0.45 * (sys::igGetTime() as f32 * 5.0).sin();
        let color = sys::igGetColorU32_Vec4(ImVec4_c {
            x: 0.3,
            y: 0.85,
            z: 0.5,
            w: pulse,
        });
        sys::ImDrawList_AddCircleFilled(
            sys::igGetWindowDrawList(),
            v2(min.x + dot * 0.5, min.y + line * 0.5),
            dot * 0.5,
            color,
            0,
        );
        sys::igSameLine(0.0, spacing);
    }
    text(label);
}

/// The display minus the system's insets, as the floating parts are laid out in it.
fn safe_area(frame: &Frame<'_>) -> Rect {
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

fn chrome_of(frame: &Frame<'_>, state: &UiState) -> ChromeRects {
    let composer_h = if state.chrome == Chrome::Composing {
        state.composer_h.max(COMPOSER_MIN_DP * frame.scale)
    } else {
        0.0
    };
    layout::chrome_rects(safe_area(frame), frame.scale, composer_h, state.dock_h)
}

/// The full-screen transcript. What floats over it is drawn by `overlays` after this window ends.
/// Returns the transcript's blocks, which the selection bar copies from.
fn session(
    view: &View<'_>,
    frame: &Frame<'_>,
    state: &mut UiState,
    taps: &mut Vec<Tap>,
) -> Vec<Block> {
    let rects = chrome_of(frame, state);
    // SAFETY: a frame is open; the font is popped after the child ends. Pushed before the line
    // height is read so the minimum height, follow mode and edge scrolling use the scaled line.
    unsafe {
        sys::igPushFont(
            std::ptr::null_mut(),
            (*sys::igGetStyle()).FontSizeBase * frame.text_scale,
        );
    }
    // SAFETY: a frame is open.
    let (line, top) = unsafe { (sys::igGetTextLineHeight(), sys::igGetCursorScreenPos().y) };
    state.transcript_rect = None;
    // The window scrolls rather than the transcript shrinking to nothing: ImGui reads a zero
    // height as "fill the rest" and a negative one as "rest minus this".
    let height = (rects.transcript_bottom - top).max(3.0 * line);
    let id = c("transcript");
    let owner = view.viewed.unwrap_or_default();
    let blocks = select::blocks(view.entries, |at| {
        state.open_reasoning.contains(&(owner.to_string(), at))
    });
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
    // SAFETY: a frame is open; this only reads input state.
    let long_release = unsafe {
        sys::igIsMouseReleased_Nil(0)
            && (*sys::igGetIO_Nil()).MouseDownDurationPrev[0] >= LONG_PRESS_SECS
    };
    // SAFETY: a frame is open.
    let active_before = unsafe { sys::igGetActiveID() };
    let zoomed_from = state.last_scale.filter(|old| *old != frame.text_scale);
    let focus_y = frame.zoom_focus.map_or(0.0, |(_, y)| y - state.spans_top);
    // The scroll in effect this frame, not the one last frame's spans were laid out at: a scroll
    // set last frame applies only now, so a pinch that rescales every frame would drift.
    let anchored = zoomed_from.and_then(|_| {
        let content = content_spans(state, &state.block_spans);
        let (at, fraction) = zoom::anchor(&content, focus_y + state.scroll_next)?;
        // The line height, not the scale: the font size is rounded to whole pixels, so a small
        // scale step often leaves the rows as they were.
        let ratio = line / state.last_line.filter(|l| *l > 0.0)?;
        Some((
            at,
            fraction,
            zoom::scaled_anchor_y(&content, at, fraction, ratio),
        ))
    });
    if let Some((_, _, point)) = anchored {
        // The rows are laid out at the new size in the frame the scale changes, but a scroll set
        // inside that frame applies a frame later: estimate it now so that frame already keeps
        // the focus in place. A negative x keeps ScrollX.
        // SAFETY: a frame is open; the child's begin below consumes it.
        unsafe { sys::igSetNextWindowScroll(v2(-1.0, (point - focus_y).max(0.0))) };
    }
    // SAFETY: a frame is open; the child is ended below whether or not it is visible.
    let open = unsafe {
        sys::igBeginChild_Str(
            id.as_ptr(),
            v2(0.0, height),
            0,
            sys::ImGuiWindowFlags_HorizontalScrollbar,
        )
    };
    if open {
        state.block_spans.clear();
        let reset_x = std::mem::take(&mut state.reset_scroll_x);
        // SAFETY: inside the child.
        unsafe {
            if reset_x {
                sys::igSetScrollX_Float(0.0);
            }
        }
        // SAFETY: inside the child; this only reads window state.
        let (origin, scroll_x, scroll_y) = unsafe {
            (
                sys::igGetWindowPos(),
                sys::igGetScrollX(),
                sys::igGetScrollY(),
            )
        };
        let focus = frame
            .zoom_focus
            .map_or((0.0, 0.0), |(x, y)| (x - origin.x, y - origin.y));
        // SAFETY: inside the child; this only reads window and style state.
        state.transcript_rect = Some(unsafe {
            let bar = (*sys::igGetStyle()).ScrollbarSize;
            Rect {
                x: origin.x,
                y: origin.y,
                w: sys::igGetWindowWidth()
                    - if sys::igGetScrollMaxY() > 0.0 {
                        bar
                    } else {
                        0.0
                    },
                h: sys::igGetWindowHeight()
                    - if sys::igGetScrollMaxX() > 0.0 {
                        bar
                    } else {
                        0.0
                    },
            }
        });
        // SAFETY: a frame is open and the child is the current window.
        // The cursor starts at -ScrollX; the visible span is the unscrolled one.
        let left = unsafe { sys::igGetCursorScreenPos().x + sys::igGetScrollX() };
        state.content_x = (left, left + avail_width());
        // The first line starts below the status pill that floats over the top.
        gap((frame_top(frame) + rects.pad_top - top).max(0.0));
        state.toggle_rects.clear();
        let selected = state.block_selection.map(|s| s.range());
        let no_toggle = state.swallow_tap || long_release;
        let mut toggled = false;
        let mut next = 0;
        for (at, entry) in view.entries.iter().enumerate() {
            if let Entry::Reasoning { streaming, .. } = entry {
                toggled |= reasoning_toggle(
                    *streaming,
                    owner,
                    at,
                    &mut state.open_reasoning,
                    no_toggle,
                    &mut state.toggle_rects,
                );
            }
            while let Some(block) = blocks.get(next).filter(|b| b.entry == at) {
                let continues = next > 0 && blocks[next - 1].entry == at;
                let chosen = selected.as_ref().is_some_and(|r| r.contains(&next));
                draw_block(block, continues, chosen, &mut state.block_spans);
                next += 1;
            }
        }
        if toggled {
            // Opening or closing reasoning shifts every later block index.
            state.clear_block_selection();
        }
        state.spans_top = origin.y;
        state.spans_scroll = scroll_y;
        state.last_scale = Some(frame.text_scale);
        state.last_line = Some(line);
        if let Some(old) = zoomed_from {
            // Anchored on the drawn spans, not the font ratio: the item spacing, top gap and
            // padding do not scale, so the ratio would drift.
            // SAFETY: inside the child; the scroll takes effect next frame.
            unsafe {
                if let Some((at, fraction, _)) = anchored
                    && let Some(&(top, bottom)) = state.block_spans.get(at)
                {
                    let span = (top - origin.y + scroll_y, bottom - origin.y + scroll_y);
                    sys::igSetScrollY_Float(zoom::anchored_scroll_y(span, fraction, focus.1));
                }
                if !reset_x {
                    sys::igSetScrollX_Float(zoom::anchored_scroll(
                        scroll_x,
                        focus.0,
                        frame.text_scale / old,
                    ));
                }
            }
        }
        let handle_pressed = handle_press(state, frame.scale, active_before == 0);
        if drag_scroll(state, frame.scale, active_before == 0 && !handle_pressed) {
            taps.push(Tap::Back);
        }
        selection_gestures(state, frame.scale, line);
        // SAFETY: inside the child window. Follow mode is vertical only and leaves ScrollX where
        // the person put it.
        unsafe {
            if frame.scroll_to_end
                && !state.transcript_scroll.is_active()
                && !state.selection_gesture()
                && !state.press_owned
                && sys::igGetScrollY() >= sys::igGetScrollMaxY() - line * 2.0
            {
                sys::igSetScrollHereY(1.0);
            }
        }
        // SAFETY: inside the child; FLT_MAX in the target means no scroll is pending. A target is
        // a content position to place at `ScrollTargetCenterRatio` of the view, not a scroll, so
        // this mirrors ImGui's own conversion for the y axis (edge snapping is never requested).
        state.scroll_next = unsafe {
            let window = &*sys::igGetCurrentWindow();
            let pending = window.ScrollTarget.y;
            if pending == f32::MAX {
                sys::igGetScrollY()
            } else {
                let deco = window.DecoOuterSizeY1 + window.DecoInnerSizeY1 + window.DecoOuterSizeY2;
                let scroll =
                    pending - window.ScrollTargetCenterRatio.y * (window.SizeFull.y - deco);
                // The clamp happens at the next Begin, against the content submitted this frame;
                // `ScrollMax` still holds last frame's, which a rescale makes too small.
                let content = (window.DC.CursorMaxPos.y - window.DC.CursorStartPos.y).trunc();
                let inner = window.InnerRect.Max.y - window.InnerRect.Min.y;
                let max = (content + window.WindowPadding.y * 2.0 - inner).max(0.0);
                (scroll.max(0.0) + 0.5).floor().min(max)
            }
        };
    }
    // SAFETY: balances `igBeginChild_Str`, which requires an end call even when it returned false,
    // and the font pushed above.
    unsafe {
        sys::igEndChild();
        sys::igPopFont();
    }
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
fn scrollbar_left() -> f32 {
    // SAFETY: a frame is open and the transcript child is the current window; this only reads
    // window and style state.
    unsafe {
        sys::igGetWindowPos().x + sys::igGetWindowWidth() - (*sys::igGetStyle()).ScrollbarSize
    }
}

/// Screen y where the current window's horizontal scroll bar begins.
fn scrollbar_top() -> f32 {
    // SAFETY: a frame is open and the transcript child is the current window; this only reads
    // window and style state.
    unsafe {
        sys::igGetWindowPos().y + sys::igGetWindowHeight() - (*sys::igGetStyle()).ScrollbarSize
    }
}

/// Whether the press at `at` is on a scroll bar the transcript draws: the right one by its x, the
/// bottom one by its y, each only while it exists.
fn on_scroll_bar(at: ImVec2_c) -> bool {
    // SAFETY: a frame is open and the transcript child is the current window.
    let (max_x, max_y) = unsafe { (sys::igGetScrollMaxX(), sys::igGetScrollMaxY()) };
    (max_y > 0.0 && at.x >= scrollbar_left()) || (max_x > 0.0 && at.y >= scrollbar_top())
}

/// Scrolls the transcript child, which must be the current window with its rows submitted, by a
/// finger drag and the fling after it, on both axes. `free` is whether no other widget owned the
/// active ID when the child began, so a press on one (the reasoning button excepted, which is
/// submitted inside) is not taken for a scroll. Returns whether the touch ended as a swipe back.
fn drag_scroll(state: &mut UiState, scale: f32, free: bool) -> bool {
    let mut swiped = false;
    // SAFETY: a frame is open and the transcript child is the current window; this only reads
    // input and window state, and sets the child's scroll for the next frame.
    unsafe {
        let io = sys::igGetIO_Nil();
        let now = sys::igGetTime() as f32;
        let down = sys::igIsMouseDown_Nil(0);
        let released = sys::igIsMouseReleased_Nil(0);
        let mouse = sys::igGetMousePos();
        let scroll = &mut state.transcript_scroll;
        let mut delta = (0.0, 0.0);

        if sys::igIsMouseClicked_Bool(0, false) {
            // The scroll bars are submitted by `igEndChild`, so they are tested by their rects.
            let on_bar = on_scroll_bar(mouse);
            let hovered =
                sys::igIsWindowHovered(sys::ImGuiHoveredFlags_AllowWhenBlockedByActiveItem);
            state.press_owned = free && !on_bar && hovered && !state.touch_cancelled;
            // Armed only where a leftward drag has nothing to scroll, and only with nothing open
            // over the transcript: leaving does not hide the keyboard.
            let armed = state.press_owned
                && state.chrome == Chrome::Reading
                && (sys::igGetScrollMaxX() <= 0.0
                    || sys::igGetScrollX() >= sys::igGetScrollMaxX() - 0.5);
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
            delta = scroll.drag(mouse.x, mouse.y, now, (*io).MouseDragThreshold);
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
                let at = sys::igGetScrollX();
                let towards_start = scroll.velocity_x() < 0.0;
                if (towards_start && at <= 0.0) || (!towards_start && at >= sys::igGetScrollMaxX())
                {
                    scroll.hit_edge_x();
                }
            }
            if scroll.is_flinging_y() {
                let at = sys::igGetScrollY();
                let towards_top = scroll.velocity_y() < 0.0;
                if (towards_top && at <= 0.0) || (!towards_top && at >= sys::igGetScrollMaxY()) {
                    scroll.hit_edge_y();
                }
            }
            let step = scroll.step((*io).DeltaTime, scale);
            delta = (delta.0 + step.0, delta.1 + step.1);
            if !released {
                state.swallow_tap = false;
            }
        }
        if delta.0 != 0.0 {
            sys::igSetScrollX_Float(sys::igGetScrollX() + delta.0);
        }
        if delta.1 != 0.0 {
            sys::igSetScrollY_Float(sys::igGetScrollY() + delta.1);
        }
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
fn draw_block(block: &Block, continues: bool, chosen: bool, spans: &mut Vec<(f32, f32)>) {
    if continues {
        // One blank line between paragraphs; the item spacing above and below the dummy is
        // already part of it.
        let spacing_y = style_pair(|s| s.ItemSpacing).1;
        // SAFETY: a frame is open.
        let line = unsafe { sys::igGetTextLineHeight() };
        gap((line - 2.0 * spacing_y).max(0.0));
    }
    // SAFETY: a frame is open and a window is current.
    let left = unsafe { sys::igGetCursorScreenPos() }.x;
    // The cursor sits at -ScrollX, so the visible right edge is one window width past the
    // unscrolled left one.
    // SAFETY: a frame is open and a window is current.
    let mut right = left + unsafe { sys::igGetScrollX() } + avail_width();
    let mut top = None;
    let mut bottom = 0.0;
    for part in &block.parts {
        match tag_color(part.color) {
            Some(color) => colored_line(color, &part.text),
            None => text(&part.text),
        }
        // SAFETY: a frame is open; the last item is the text just drawn.
        let (min, max) = unsafe { (sys::igGetItemRectMin(), sys::igGetItemRectMax()) };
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
        // SAFETY: a frame is open; the draw list is the current window's. The fill is translucent
        // so the text under it stays readable.
        unsafe {
            sys::ImDrawList_AddRectFilled(
                sys::igGetWindowDrawList(),
                v2(left, top),
                v2(right, bottom),
                sys::igGetColorU32_Vec4(rgba(SELECTION)),
                0.0,
                0,
            );
        }
    }
}

/// The toggle row of a reasoning entry. Returns whether this frame flipped its open state.
fn reasoning_toggle(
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
    let width = avail_width();
    // SAFETY: a frame is open and the transcript child is the current window.
    unsafe { sys::igSetCursorPosX(sys::igGetCursorPosX() + sys::igGetScrollX()) };
    let clicked = styled_button(&label, width, &NEUTRAL);
    // SAFETY: a frame is open; the last item is the button.
    let (min, max) = unsafe { (sys::igGetItemRectMin(), sys::igGetItemRectMax()) };
    rects.push((min.x, min.y, max.x, max.y));
    // The release frame of a drag is still past the threshold; `igIsMouseDragging` is false by
    // then.
    // SAFETY: a frame is open.
    let dragged = unsafe { sys::igIsMouseDragPastThreshold(0, -1.0) };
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

/// Where the two handles of the selection sit, as screen points: the top-left of its first block
/// and the bottom-right of its last.
fn handle_centers(state: &UiState, scale: f32) -> Option<((f32, f32), (f32, f32))> {
    let range = state.block_selection?.range();
    let first = state.block_spans.get(*range.start())?;
    let last = state.block_spans.get(*range.end())?;
    // Inset by the radius so the whole circle is inside the child's clip and touchable.
    let inset = HANDLE_RADIUS_DP * scale;
    let right = state.content_x.1.min(scrollbar_left()) - inset;
    Some(((state.content_x.0 + inset, first.0), (right, last.1)))
}

fn draw_handles(state: &UiState, scale: f32) {
    let Some((start, end)) = handle_centers(state, scale) else {
        return;
    };
    // SAFETY: a frame is open; the draw list is the current window's, which clips the handles to
    // the transcript.
    unsafe {
        let list = sys::igGetWindowDrawList();
        let color = sys::igGetColorU32_Vec4(rgba(ACCENT[1]));
        for (x, y) in [start, end] {
            sys::ImDrawList_AddCircleFilled(list, v2(x, y), HANDLE_RADIUS_DP * scale, color, 0);
        }
    }
}

/// Starts a handle drag when the press that just began is on a handle, and keeps that press from
/// scrolling. Returns whether it did.
fn handle_press(state: &mut UiState, scale: f32, free: bool) -> bool {
    // SAFETY: a frame is open and the transcript child is the current window; this only reads
    // input state.
    unsafe {
        if !sys::igIsMouseClicked_Bool(0, false) {
            return false;
        }
        state.handle_drag = None;
        state.selecting_blocks = false;
        state.long_press_handled = false;
        state.edge_carry = 0.0;
        if state.touch_cancelled {
            return false;
        }
        let Some((start, end)) = handle_centers(state, scale) else {
            return false;
        };
        if !free || !sys::igIsWindowHovered(sys::ImGuiHoveredFlags_AllowWhenBlockedByActiveItem) {
            return false;
        }
        let at = sys::igGetMousePos();
        if on_scroll_bar(at) {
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
}

/// The long press that starts a selection, its extension by the finger or a handle, the
/// auto-scroll at the edges and the clearing taps. Runs inside the transcript child after its
/// rows, so the spans are this frame's.
fn selection_gestures(state: &mut UiState, scale: f32, line: f32) {
    // SAFETY: a frame is open and the transcript child is the current window; this only reads
    // input and window state and sets the child's scroll for the next frame.
    unsafe {
        let io = sys::igGetIO_Nil();
        let down = sys::igIsMouseDown_Nil(0);
        let released = sys::igIsMouseReleased_Nil(0);
        let mouse = sys::igGetMousePos();
        let past_threshold = sys::igIsMouseDragPastThreshold(0, -1.0);

        if down
            && state.press_owned
            && !state.touch_cancelled
            && !state.long_press_handled
            && (*io).MouseDownDuration[0] >= LONG_PRESS_SECS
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
                edge_scroll(state, mouse.y, scale, line, (*io).DeltaTime);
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
    }
    draw_handles(state, scale);
}

/// Scrolls the transcript while the finger is within a line of its top or bottom edge, so a
/// selection can reach blocks that are off screen.
fn edge_scroll(state: &mut UiState, mouse_y: f32, scale: f32, line: f32, dt: f32) {
    // SAFETY: a frame is open and the transcript child is the current window.
    unsafe {
        let top = sys::igGetWindowPos().y;
        // The zone ends above the horizontal bar, which the finger would otherwise be on.
        let bar = if sys::igGetScrollMaxX() > 0.0 {
            (*sys::igGetStyle()).ScrollbarSize
        } else {
            0.0
        };
        let bottom = top + sys::igGetWindowHeight() - bar;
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
            sys::igSetScrollY_Float(sys::igGetScrollY() + whole);
        }
    }
}

/// The bar above the prompt field while blocks are selected. Buttons rather than selectables, so
/// the release that ends a long press cannot trigger them.
fn selection_bar(state: &mut UiState, blocks: &[Block], taps: &mut Vec<Tap>) {
    let Some(selection) = state.block_selection else {
        return;
    };
    let count = selection.range().count();
    caption(&format!(
        "{count} block{} selected",
        if count == 1 { "" } else { "s" }
    ));
    let (spacing_x, _) = style_pair(|s| s.ItemSpacing);
    let half = (avail_width() - spacing_x) * 0.5;
    if primary_button_sized("Copy##copy-blocks", half) {
        taps.push(Tap::CopyBlocks(select::copy_text(blocks, &selection)));
    }
    // SAFETY: a frame is open.
    unsafe { sys::igSameLine(0.0, -1.0) };
    if secondary_button_sized("Clear##clear-blocks", avail_width()) {
        state.clear_block_selection();
    }
}

/// The drawer's agent dropdown: closed it shows the agent on screen, and a pick views that agent.
/// A `!` marks an agent with a dialog waiting.
fn agent_combo(view: &View<'_>, taps: &mut Vec<Tap>) {
    let agents = &view.agents;
    if agents.is_empty() {
        return;
    }
    caption("agents");
    let fallback = view.header.as_ref().map_or("main", |h| h.name);
    let preview = app::agent_combo_label(agents, fallback);
    if combo("agent-combo", &preview, None) {
        for (i, chip) in agents.iter().enumerate() {
            let label = format!(
                "{}##agent-{i}",
                layout::agent_combo_preview(chip.name, chip.status, chip.waiting)
            );
            if selectable(&label, chip.selected) && !chip.selected {
                taps.push(Tap::ViewAgent(chip.id.map(str::to_string)));
            }
        }
        // SAFETY: balances the true `igBeginCombo` in `combo`.
        unsafe { sys::igEndCombo() };
    }
}

/// A full-width dropdown whose closed box shows `preview`, in `color` when given. Returns whether
/// the list is open: the caller then draws its items and ends the combo.
fn combo(id: &str, preview: &str, color: Option<[f32; 4]>) -> bool {
    // The `##` hides the id: the box shows only the preview, not a label beside it.
    let id = c(&format!("##{id}"));
    let preview = c(preview);
    // SAFETY: a frame is open; the text color pushed for the preview is popped right after
    // `igBeginCombo`, so the list items keep the default one, and both strings are NUL-terminated.
    let open = unsafe {
        sys::igSetNextItemWidth(avail_width());
        if let Some(color) = color {
            sys::igPushStyleColor_Vec4(sys::ImGuiCol_Text, rgba(color));
        }
        let open = sys::igBeginCombo(id.as_ptr(), preview.as_ptr(), 0);
        if color.is_some() {
            sys::igPopStyleColor(1);
        }
        open
    };
    // An open combo's popup Begin overwrites the last-item data, so only a closed one has its own
    // rect to record.
    #[cfg(test)]
    if !open {
        record_item_rect(item_key(id.to_str().expect("ids are built from str")));
    }
    open
}

/// One row of a dropdown's list; true when picked.
fn selectable(label: &str, selected: bool) -> bool {
    let label = c(label);
    // SAFETY: a frame is open inside an open popup and `label` is NUL-terminated.
    let picked = unsafe { sys::igSelectable_Bool(label.as_ptr(), selected, 0, v2(0.0, 0.0)) };
    #[cfg(test)]
    record_item_rect(item_key(label.to_str().expect("labels are built from str")));
    picked
}

fn agent_header(header: &AgentHeader<'_>) {
    let mut line = format!("{} - {}", header.name, header.status);
    if !header.model.is_empty() {
        line.push_str(&format!(" - {}", header.model));
    }
    if !header.spend.is_empty() {
        line.push_str(&format!(" - {}", header.spend));
    }
    colored([0.85, 0.9, 1.0, 1.0], &line);
}

/// The host's todo list, read-only.
fn todo_list(todos: &[TodoItem]) {
    for todo in todos {
        let (mark, color) = match todo.status.as_str() {
            "completed" => ("[x]", [0.5, 0.9, 0.5, 1.0]),
            "in_progress" => ("[~]", [1.0, 0.85, 0.4, 1.0]),
            _ => ("[ ]", [0.7, 0.7, 0.7, 1.0]),
        };
        colored(color, &format!("{mark} {}", todo.content));
    }
}

/// The commands the host runs for a device; a tap puts one in the prompt field.
fn command_list(view: &View<'_>, open: &mut bool, taps: &mut Vec<Tap>) {
    for entry in device_entries(view.skills) {
        if styled_button(&entry_label(&entry, "cmd"), avail_width(), &NEUTRAL) {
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

/// Sets the position and size of the next window, in screen pixels.
fn place(rect: Rect) {
    // SAFETY: a frame is open; this only sets what the next `igBegin` reads.
    unsafe {
        sys::igSetNextWindowPos(v2(rect.x, rect.y), sys::ImGuiCond_Always, v2(0.0, 0.0));
        sys::igSetNextWindowSize(v2(rect.w, rect.h), sys::ImGuiCond_Always);
    }
}

/// A window of exactly `width` that is as tall as its contents up to `max_height`, hanging from
/// `at` by the corner `pivot` names.
fn place_fitted(at: (f32, f32), pivot: (f32, f32), width: f32, max_height: f32) {
    // SAFETY: a frame is open; this only sets what the next `igBegin` reads.
    unsafe {
        sys::igSetNextWindowPos(v2(at.0, at.1), sys::ImGuiCond_Always, v2(pivot.0, pivot.1));
        sys::igSetNextWindowSizeConstraints(
            v2(width, 0.0),
            v2(width, max_height),
            None,
            std::ptr::null_mut(),
        );
    }
}

/// Draws what floats over the transcript, after the transcript's own window: the status pill,
/// the floating buttons, the composer, the docked dialog and the drawer.
fn overlays(
    view: &View<'_>,
    frame: &Frame<'_>,
    state: &mut UiState,
    blocks: &[Block],
    taps: &mut Vec<Tap>,
) {
    let safe = safe_area(frame);
    let rects = chrome_of(frame, state);
    let composing = state.chrome == Chrome::Composing;
    status_pill(view, rects.pill, taps);
    if let Some(notice) = view.notice {
        notice_line(notice, rects.pill, frame.scale);
    }
    if !composing {
        floating_buttons(view, frame, &rects, taps);
    }
    dock(view, state, blocks, &rects, safe, taps);
    if composing {
        composer(view, frame, state, safe, taps);
    } else {
        state.composer_h = 0.0;
    }
    drawer(view, state, &rects, safe, taps);
}

/// The pill's text: the mode, the agent on screen and how many agents wait on a dialog; the
/// reconnect countdown takes its place while the link is down.
fn pill_body(view: &View<'_>, size: (f32, f32), taps: &mut Vec<Tap>) {
    let id = c("##pill");
    // SAFETY: a frame is open; the draw list and the invisible button belong to the current
    // window, and the id is NUL-terminated.
    let (origin, pressed) = unsafe {
        let origin = sys::igGetCursorScreenPos();
        let list = sys::igGetWindowDrawList();
        sys::ImDrawList_AddRectFilled(
            list,
            origin,
            v2(origin.x + size.0, origin.y + size.1),
            sys::igGetColorU32_Vec4(rgba([0.12, 0.14, 0.19, 0.96])),
            size.1 * 0.5,
            0,
        );
        sys::ImDrawList_AddRect(
            list,
            origin,
            v2(origin.x + size.0, origin.y + size.1),
            sys::igGetColorU32_Vec4(rgba([0.42, 0.45, 0.52, 1.0])),
            size.1 * 0.5,
            1.0,
            0,
        );
        let pressed = sys::igInvisibleButton(id.as_ptr(), v2(size.0, size.1), 0);
        #[cfg(test)]
        record_item_rect("pill");
        (origin, pressed)
    };
    if pressed {
        taps.push(Tap::ToggleDrawer);
    }
    // SAFETY: a frame is open.
    let (line, pad) = unsafe { (sys::igGetTextLineHeight(), size.1 * 0.5) };
    // SAFETY: a frame is open; this moves the cursor back over the button for the labels.
    unsafe {
        sys::igSetCursorScreenPos(v2(origin.x + pad, origin.y + (size.1 - line) * 0.5));
    }
    if let Some(ms) = view.reconnecting_in_ms {
        colored_line(
            [1.0, 0.8, 0.3, 1.0],
            &format!("reconnecting in {:.1}s", ms as f32 / 1000.0),
        );
        return;
    }
    match &view.mode {
        Some(mode) => colored_line(mode_color(mode.name), &plain(mode.label)),
        None => colored_line(DIM, "connecting"),
    }
    // SAFETY: a frame is open.
    unsafe { sys::igSameLine(0.0, -1.0) };
    colored_line(
        DIM,
        view.header.as_ref().map_or("main", |header| header.name),
    );
    let waiting = view.agents.iter().filter(|chip| chip.waiting).count();
    if waiting > 0 {
        // SAFETY: a frame is open.
        unsafe { sys::igSameLine(0.0, -1.0) };
        colored_line([1.0, 0.8, 0.3, 1.0], &format!("! {waiting}"));
    }
}

fn status_pill(view: &View<'_>, rect: Rect, taps: &mut Vec<Tap>) {
    let id = c("pill");
    place(rect);
    // SAFETY: a frame is open; the window is closed by the `igEnd` below, and the style is
    // pushed only around `igBegin`, which is where the window reads it.
    unsafe {
        sys::igPushStyleVar_Vec2(sys::ImGuiStyleVar_WindowPadding, v2(0.0, 0.0));
        sys::igBegin(
            id.as_ptr(),
            std::ptr::null_mut(),
            OVERLAY_FLAGS | sys::ImGuiWindowFlags_NoBackground,
        );
        sys::igPopStyleVar(1);
    }
    pill_body(view, (rect.w, rect.h), taps);
    // SAFETY: closes the window opened above.
    unsafe { sys::igEnd() };
}

/// A host notice, a short line under the pill.
fn notice_line(notice: &str, pill: Rect, scale: f32) {
    let id = c("notice");
    place_fitted(
        (pill.x, pill.bottom() + 6.0 * scale),
        (0.0, 0.0),
        pill.w,
        pill.w * 2.0,
    );
    // SAFETY: a frame is open; the window is closed by the `igEnd` below.
    unsafe {
        sys::igSetNextWindowBgAlpha(0.9);
        sys::igBegin(
            id.as_ptr(),
            std::ptr::null_mut(),
            FITTED_FLAGS | sys::ImGuiWindowFlags_NoInputs,
        );
    }
    colored([1.0, 0.8, 0.3, 1.0], notice);
    // SAFETY: closes the window opened above.
    unsafe { sys::igEnd() };
}

/// A round button in a window of its own. `dot` marks a draft left in the field.
fn round_button(id: &str, rect: Rect, label: &str, colors: &[[f32; 4]; 3], dot: bool) -> bool {
    let window = c(id);
    place(rect);
    // SAFETY: a frame is open; the window is closed by the `igEnd` below, and the style is
    // pushed only around the calls that read it.
    unsafe {
        sys::igPushStyleVar_Vec2(sys::ImGuiStyleVar_WindowPadding, v2(0.0, 0.0));
        sys::igBegin(
            window.as_ptr(),
            std::ptr::null_mut(),
            OVERLAY_FLAGS | sys::ImGuiWindowFlags_NoBackground,
        );
        sys::igPopStyleVar(1);
        sys::igPushStyleVar_Float(sys::ImGuiStyleVar_FrameRounding, rect.w * 0.5);
        let pressed = styled_button_sized(label, (rect.w, rect.h), colors);
        sys::igPopStyleVar(1);
        if dot {
            let radius = rect.w * 0.12;
            sys::ImDrawList_AddCircleFilled(
                sys::igGetWindowDrawList(),
                v2(rect.x + rect.w - radius * 1.4, rect.y + radius * 1.4),
                radius,
                sys::igGetColorU32_Vec4(rgba([1.0, 0.8, 0.3, 1.0])),
                0,
            );
        }
        sys::igEnd();
        pressed
    }
}

/// The stop button, while the agent on screen runs, and the message button.
fn floating_buttons(view: &View<'_>, frame: &Frame<'_>, rects: &ChromeRects, taps: &mut Vec<Tap>) {
    let running = match &view.header {
        Some(header) => matches!(header.status, "running" | "waiting-on-permission" | "idle"),
        None => view.running,
    };
    if running && round_button("stop", rects.stop, "Stop", &NEUTRAL, false) {
        taps.push(if view.header.is_some() {
            Tap::StopAgent
        } else {
            Tap::Interrupt
        });
    }
    if round_button(
        "message",
        rects.message,
        "Msg",
        &ACCENT,
        !frame.field.is_empty(),
    ) {
        taps.push(Tap::Compose);
    }
}

/// The dialog and the block-selection bar, docked as one card at the bottom, above the composer
/// when it is open.
fn dock(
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
    let id = c("dock");
    let bottom = if state.chrome == Chrome::Composing {
        rects.composer.y
    } else {
        safe.bottom()
    };
    place_fitted((safe.x, bottom), (0.0, 1.0), safe.w, safe.h * 0.6);
    // SAFETY: a frame is open; the window is closed by the `igEnd` below.
    unsafe { sys::igBegin(id.as_ptr(), std::ptr::null_mut(), FITTED_FLAGS) };
    if let Some(dialog) = &view.dialog {
        dialog_panel(dialog, taps);
    }
    if view.dialog.is_some() && state.block_selection.is_some() {
        separator();
    }
    selection_bar(state, blocks, taps);
    // SAFETY: inside the window opened above.
    state.dock_h = unsafe { sys::igGetWindowHeight() };
    // SAFETY: closes the window opened above.
    unsafe { sys::igEnd() };
}

/// The composer: the prompt field and a round send button, on the keyboard.
fn composer(
    view: &View<'_>,
    frame: &Frame<'_>,
    state: &mut UiState,
    safe: Rect,
    taps: &mut Vec<Tap>,
) {
    let id = c("composer");
    place_fitted((safe.x, safe.bottom()), (0.0, 1.0), safe.w, safe.h * 0.5);
    // SAFETY: a frame is open; the window is closed by the `igEnd` below.
    unsafe { sys::igBegin(id.as_ptr(), std::ptr::null_mut(), FITTED_FLAGS) };
    let hint = if view.header.is_some() {
        "message this agent"
    } else {
        "message the session"
    };
    let (spacing_x, _) = style_pair(|s| s.ItemSpacing);
    let send = 56.0 * frame.scale;
    let matches = view.suggestions(frame.field.as_str(), frame.field.cursor());
    if !matches.is_empty() {
        let (_, pad_y) = style_pair(|s| s.WindowPadding);
        // SAFETY: a frame is open.
        let row_h = unsafe { sys::igGetFrameHeightWithSpacing() };
        let room = safe.h * 0.5 - send - 2.0 * pad_y;
        let shown = layout::suggestion_rows(room, row_h, matches.len(), MAX_SUGGESTIONS);
        for entry in &matches[..shown] {
            if styled_button(&entry_label(entry, "sug"), avail_width(), &NEUTRAL) {
                taps.push(Tap::InsertCommand(line(entry)));
            }
        }
    }
    let width = (avail_width() - spacing_x - send).max(1.0);
    field_frame("prompt", frame.field, hint, state, taps, width);
    // SAFETY: a frame is open; the rounding is popped right after the button.
    unsafe {
        sys::igSameLine(0.0, -1.0);
        sys::igPushStyleVar_Float(sys::ImGuiStyleVar_FrameRounding, send * 0.5);
    }
    if styled_button_sized("Send", (send, send), &ACCENT) {
        taps.push(Tap::SubmitField);
    }
    // SAFETY: balances the push above; inside the window opened above.
    unsafe {
        sys::igPopStyleVar(1);
        state.composer_h = sys::igGetWindowHeight();
        sys::igEnd();
    }
}

/// The drawer: a modal window the full width of the screen, hung from its top, that holds the
/// mode and every other control. The pill is drawn again at its place on the drawer so it stays
/// where the finger touched.
fn drawer(
    view: &View<'_>,
    state: &mut UiState,
    rects: &ChromeRects,
    safe: Rect,
    taps: &mut Vec<Tap>,
) {
    let name = c("drawer");
    // SAFETY: a frame is open; this only reads popup state.
    let was_open = unsafe { sys::igIsPopupOpen_Str(name.as_ptr(), 0) };
    let wanted = state.chrome == Chrome::Drawer;
    if !wanted && !was_open {
        return;
    }
    if wanted && !was_open {
        // SAFETY: a frame is open.
        unsafe { sys::igOpenPopup_Str(name.as_ptr(), 0) };
    }
    place_fitted((safe.x, safe.y), (0.0, 0.0), safe.w, rects.drawer_max.h);
    // SAFETY: a frame is open; the style color is popped right after `igBeginPopupModal`, which
    // is where the dimming reads it.
    let open = unsafe {
        sys::igPushStyleColor_Vec4(sys::ImGuiCol_ModalWindowDimBg, rgba([0.0, 0.0, 0.0, 0.6]));
        let open = sys::igBeginPopupModal(name.as_ptr(), std::ptr::null_mut(), FITTED_FLAGS);
        sys::igPopStyleColor(1);
        open
    };
    if !open {
        return;
    }
    if wanted {
        drawer_body(view, state, rects, safe, taps);
        // A press outside the drawer, on the dimmed transcript, closes it.
        if pressed_outside_current_window() {
            taps.push(Tap::CloseChrome);
        }
    } else {
        // SAFETY: inside the popup window.
        unsafe { sys::igCloseCurrentPopup() };
    }
    // SAFETY: balances the `igBeginPopupModal` that returned true.
    unsafe { sys::igEndPopup() };
}

/// Whether the mouse was pressed this frame outside the current window and its children.
///
/// Dear ImGui's `IsWindowHovered` is false whenever some item is active, unless told otherwise.
/// A button takes the active ID on the very frame its press lands, before this runs, so without
/// `AllowWhenBlockedByActiveItem` every press on a control inside the window reads as outside.
fn pressed_outside_current_window() -> bool {
    // SAFETY: a frame is open and a window is current.
    unsafe {
        sys::igIsMouseClicked_Bool(0, false)
            && !sys::igIsWindowHovered(
                sys::ImGuiHoveredFlags_ChildWindows
                    | sys::ImGuiHoveredFlags_AllowWhenBlockedByActiveItem,
            )
    }
}

fn drawer_body(
    view: &View<'_>,
    state: &mut UiState,
    rects: &ChromeRects,
    safe: Rect,
    taps: &mut Vec<Tap>,
) {
    // The pill sits where it does on the transcript, over the drawer's top.
    // SAFETY: a frame is open and the drawer is the current window; the cursor is put back below
    // the pill after the pill's button.
    unsafe {
        sys::igSetCursorScreenPos(v2(rects.pill.x, rects.pill.y));
    }
    pill_body(view, (rects.pill.w, rects.pill.h), taps);
    let below = rects.pill.bottom() - safe.y;
    // SAFETY: a frame is open; this moves the cursor under the pill.
    unsafe {
        sys::igSetCursorPos(v2(sys::igGetCursorStartPos().x, below));
    }
    gap(half_line());
    let mut facts = vec![view.host.clone()];
    if !view.model.is_empty() {
        facts.push(view.model.to_string());
    }
    if let Some(branch) = view.branch {
        facts.push(branch.to_string());
    }
    caption(&facts.join(" · "));
    if !view.chips.is_empty() {
        caption(&view.chips.join(" · "));
    }
    if let Some(header) = &view.header {
        agent_header(header);
    }
    mode_combo(view, taps);
    agent_combo(view, taps);
    session_tiles(view, state, taps);
    if !view.queued.is_empty() {
        caption("queued");
        for line in view.queued {
            wrapped(&format!("- {line}"));
        }
    }
    if secondary_button("^##drawer-handle") {
        taps.push(Tap::CloseChrome);
    }
}

/// The mode dropdown, its list in cycle order. A pick asks the host and leaves the drawer open;
/// the closed box moves when the host confirms.
fn mode_combo(view: &View<'_>, taps: &mut Vec<Tap>) {
    let Some(mode) = &view.mode else {
        return;
    };
    caption("mode");
    if view.mode_choices.is_empty() {
        colored(mode_color(mode.name), &plain(mode.label));
        caption("this host changes the mode at its own terminal");
        return;
    }
    // SAFETY: a frame is open; balanced below.
    unsafe { sys::igBeginDisabled(!mode.settable) };
    if combo(
        "mode-combo",
        &plain(mode.label),
        Some(mode_color(mode.name)),
    ) {
        for choice in &view.mode_choices {
            let label = format!("{}##mode-{}", plain(&choice.label), choice.name);
            // SAFETY: a frame is open; balanced by the pop below.
            unsafe {
                sys::igPushStyleColor_Vec4(sys::ImGuiCol_Text, rgba(mode_color(&choice.name)))
            };
            let picked = selectable(&label, choice.current);
            // SAFETY: balances the push above.
            unsafe { sys::igPopStyleColor(1) };
            if picked && !choice.current {
                taps.push(Tap::SetMode(choice.name.clone()));
            }
        }
        // SAFETY: balances the true `igBeginCombo` in `combo`.
        unsafe { sys::igEndCombo() };
    }
    // SAFETY: balances `igBeginDisabled`.
    unsafe { sys::igEndDisabled() };
}

/// The Todos, Commands and Leave tiles, with the todo or command list opened under them.
fn session_tiles(view: &View<'_>, state: &mut UiState, taps: &mut Vec<Tap>) {
    let (spacing_x, _) = style_pair(|s| s.ItemSpacing);
    let width = (avail_width() - 2.0 * spacing_x) / 3.0;
    let done = view
        .todos
        .iter()
        .filter(|t| t.status == "completed")
        .count();
    let todos = format!("Todos {done}/{}##todos", view.todos.len());
    if styled_button(
        &todos,
        width,
        if state.todos_open { &ACCENT } else { &NEUTRAL },
    ) {
        state.todos_open = !state.todos_open;
    }
    // SAFETY: a frame is open.
    unsafe { sys::igSameLine(0.0, -1.0) };
    // SAFETY: a frame is open; balanced below.
    unsafe { sys::igBeginDisabled(!view.commands_allowed) };
    if styled_button(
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
    // SAFETY: balances `igBeginDisabled`; a frame is open.
    unsafe {
        sys::igEndDisabled();
        sys::igSameLine(0.0, -1.0);
    }
    if secondary_button_sized("Leave##leave-session", avail_width()) {
        taps.push(Tap::Back);
    }
    if state.todos_open {
        todo_list(view.todos);
    }
    if view.commands_allowed {
        if state.commands_open {
            command_list(view, &mut state.commands_open, taps);
        }
    } else {
        state.commands_open = false;
    }
}

fn dialog_panel(dialog: &DialogView<'_>, taps: &mut Vec<Tap>) {
    match dialog {
        DialogView::Approval {
            title,
            summary,
            reason,
            preview,
            choices,
            answerable,
        } => {
            colored([1.0, 0.85, 0.4, 1.0], title);
            wrapped(summary);
            if !reason.is_empty() {
                wrapped(reason);
            }
            if let Some(preview) = preview {
                wrapped(&format!(
                    "{} (+{} -{})",
                    preview.path, preview.added, preview.removed
                ));
                for line in preview.lines.iter().take(12) {
                    let (sign, color) = match line.kind {
                        DiffKind::Added => ("+ ", [0.5, 0.9, 0.5, 1.0]),
                        DiffKind::Removed => ("- ", [1.0, 0.5, 0.5, 1.0]),
                        _ => ("  ", [0.7, 0.7, 0.7, 1.0]),
                    };
                    colored(color, &format!("{sign}{}", line.text));
                }
            }
            // SAFETY: a frame is open; balanced below.
            unsafe { sys::igBeginDisabled(!answerable) };
            for choice in choices {
                if secondary_button(choice) {
                    taps.push(Tap::Approval((*choice).to_string()));
                }
            }
            // SAFETY: balances `igBeginDisabled`.
            unsafe { sys::igEndDisabled() };
        }
        DialogView::Question {
            question,
            answerable,
            host_only_note,
        } => {
            colored([1.0, 0.85, 0.4, 1.0], &question.question);
            if let Some(note) = host_only_note {
                wrapped(note);
            }
            // SAFETY: a frame is open; balanced below.
            unsafe { sys::igBeginDisabled(!answerable) };
            for (i, option) in question.options.iter().enumerate() {
                if secondary_button(&option.label) {
                    taps.push(Tap::Question(i));
                }
                if !option.description.is_empty() {
                    colored([0.6, 0.6, 0.6, 1.0], &option.description);
                }
            }
            // SAFETY: balances `igBeginDisabled`.
            unsafe { sys::igEndDisabled() };
        }
        DialogView::HostWaiting(what) => {
            colored(
                [1.0, 0.85, 0.4, 1.0],
                &format!("the host is waiting on {what}"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard};

    use serde_json::json;

    use fontaine_remote::ClientEvent;

    use super::*;
    use crate::app::App;
    use crate::app::fixtures::{approval, paired, with_agents, with_modes};

    /// Dear ImGui's current context is a process-wide global, so one harness lives at a time.
    static CONTEXT: Mutex<()> = Mutex::new(());

    const DISPLAY: (f32, f32) = (400.0, 800.0);

    #[derive(Clone, Copy)]
    enum Input {
        None,
        Move(f32, f32),
        Down(f32, f32),
        Up(f32, f32),
    }

    struct Harness {
        context: *mut sys::ImGuiContext,
        field: Field,
        display: (f32, f32),
        camera_ready: bool,
        text_scale: f32,
        zoom_focus: Option<(f32, f32)>,
        scroll_to_end: bool,
        _guard: MutexGuard<'static, ()>,
    }

    impl Harness {
        fn new() -> Harness {
            // A poisoned guard protects no data.
            let guard = CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: the guard makes this the only live context; `Drop` destroys it on this
            // thread.
            let context = unsafe {
                let context = sys::igCreateContext(std::ptr::null_mut());
                let io = sys::igGetIO_Nil();
                (*io).BackendFlags |= sys::ImGuiBackendFlags_RendererHasTextures;
                // No imgui.ini written into the crate directory on destroy.
                (*io).IniFilename = std::ptr::null();
                (*io).DisplaySize = v2(DISPLAY.0, DISPLAY.1);
                (*io).DeltaTime = 1.0 / 60.0;
                context
            };
            Harness {
                context,
                field: Field::default(),
                display: DISPLAY,
                camera_ready: true,
                text_scale: 1.0,
                zoom_focus: None,
                scroll_to_end: true,
                _guard: guard,
            }
        }

        fn frame(&mut self, view: &View<'_>, state: &mut UiState, input: Input) -> Vec<Tap> {
            let frame = Frame {
                display: self.display,
                insets: Insets::default(),
                margin: layout::margin(1.0),
                scale: 1.0,
                field: &self.field,
                camera_ready: self.camera_ready,
                camera_denied: false,
                preview: None,
                scroll_to_end: self.scroll_to_end,
                text_scale: self.text_scale,
                zoom_focus: self.zoom_focus,
            };
            // SAFETY: the context is current; one frame, closed by `igRender`.
            let taps = unsafe {
                let io = sys::igGetIO_Nil();
                (*io).DisplaySize = v2(self.display.0, self.display.1);
                match input {
                    Input::None => {}
                    Input::Move(x, y) => sys::ImGuiIO_AddMousePosEvent(io, x, y),
                    Input::Down(x, y) => {
                        sys::ImGuiIO_AddMousePosEvent(io, x, y);
                        sys::ImGuiIO_AddMouseButtonEvent(io, sys::ImGuiMouseButton_Left, true);
                    }
                    Input::Up(x, y) => {
                        sys::ImGuiIO_AddMousePosEvent(io, x, y);
                        sys::ImGuiIO_AddMouseButtonEvent(io, sys::ImGuiMouseButton_Left, false);
                    }
                }
                sys::igNewFrame();
                let taps = draw(view, &frame, state);
                sys::igRender();
                taps
            };
            for tap in &taps {
                mirror(tap, state);
            }
            taps
        }

        fn idle(&mut self, view: &View<'_>, state: &mut UiState) {
            self.frame(view, state, Input::None);
        }

        fn press(&mut self, view: &View<'_>, state: &mut UiState, x: f32, y: f32) -> Vec<Tap> {
            let mut taps = self.frame(view, state, Input::Move(x, y));
            taps.extend(self.frame(view, state, Input::Down(x, y)));
            taps.extend(self.frame(view, state, Input::Up(x, y)));
            taps.extend(self.frame(view, state, Input::None));
            taps
        }

        fn tap(&mut self, view: &View<'_>, state: &mut UiState, id: &str) -> Vec<Tap> {
            let rect = rect_of(id);
            self.press(view, state, rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
        }

        fn open_drawer(&mut self, view: &View<'_>, state: &mut UiState) {
            state.chrome = Chrome::Drawer;
            self.idle(view, state);
            self.idle(view, state);
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            // SAFETY: undoes `new`, on the same thread, under the same guard.
            unsafe { sys::igDestroyContext(self.context) };
        }
    }

    /// What `Activity::handle_tap` does to the chrome.
    fn mirror(tap: &Tap, state: &mut UiState) {
        state.chrome = match tap {
            Tap::ToggleDrawer => state.chrome.pill_tap(),
            Tap::CloseChrome | Tap::ViewAgent(_) => state.chrome.dismiss_drawer(),
            Tap::InsertCommand(_) | Tap::Compose => state.chrome.compose(),
            Tap::SubmitField => state.chrome.sent(),
            Tap::Back => state.chrome.left_session(),
            _ => state.chrome,
        };
    }

    fn rect_of(id: &str) -> Rect {
        ITEM_RECTS.with(|rects| {
            rects
                .borrow()
                .iter()
                .find(|(key, _)| key == id)
                .unwrap_or_else(|| panic!("no control {id} was drawn"))
                .1
        })
    }

    fn drawn(id: &str) -> bool {
        ITEM_RECTS.with(|rects| rects.borrow().iter().any(|(key, _)| key == id))
    }

    fn modes_app() -> App {
        let mut app = paired();
        with_modes(
            &mut app,
            "manual",
            &["manual", "acceptEdits", "auto", "afk"],
        );
        app
    }

    #[test]
    fn an_agent_pick_from_the_dropdown_views_it_and_closes_the_drawer() {
        let app = with_agents();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(h.tap(&view, &mut state, "agent-combo").is_empty());
        assert_eq!(state.chrome, Chrome::Drawer);
        // The list has main, then the running, then the failed, then the rest: a1 is last.
        let taps = h.tap(&view, &mut state, "agent-3");
        assert_eq!(taps, [Tap::ViewAgent(Some("a1".into()))]);
        assert_eq!(state.chrome, Chrome::Reading);
    }

    #[test]
    fn picking_main_from_the_agent_dropdown_views_main() {
        let mut app = with_agents();
        app.view_agent(Some("a1"));
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(h.tap(&view, &mut state, "agent-combo").is_empty());
        assert_eq!(h.tap(&view, &mut state, "agent-0"), [Tap::ViewAgent(None)]);
    }

    #[test]
    fn a_mode_pick_from_the_dropdown_asks_for_that_mode_and_keeps_the_drawer_open() {
        let app = modes_app();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(h.tap(&view, &mut state, "mode-combo").is_empty());
        assert_eq!(state.chrome, Chrome::Drawer);
        // A press on the combo list is not a press outside the drawer.
        let taps = h.tap(&view, &mut state, "mode-auto");
        assert_eq!(taps, [Tap::SetMode("auto".into())]);
        assert_eq!(state.chrome, Chrome::Drawer);
    }

    #[test]
    fn picking_the_current_mode_sends_nothing() {
        let app = modes_app();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(h.tap(&view, &mut state, "mode-combo").is_empty());
        assert!(h.tap(&view, &mut state, "mode-manual").is_empty());
    }

    #[test]
    fn the_mode_dropdown_cannot_open_while_reconnecting() {
        let mut app = modes_app();
        app.on_client_event(ClientEvent::Reconnecting { after_ms: 1000 });
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        h.tap(&view, &mut state, "mode-combo");
        assert!(!drawn("mode-auto"));
    }

    #[test]
    fn an_older_host_shows_the_mode_read_only() {
        let mut app = paired();
        with_modes(&mut app, "manual", &[]);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(!drawn("mode-combo"));
    }

    #[test]
    fn only_one_control_per_list_is_drawn_while_closed() {
        let mut app = paired();
        app.on_client_event(crate::app::fixtures::snapshot(json!({
            "entries": [],
            "status": { "mode": "manual", "model": "m", "running": false,
                "modes": ["manual", "acceptEdits", "auto", "afk"], "agents": [
                { "id": null, "name": "main", "status": "idle" },
                { "id": "a1", "name": "one", "status": "done" },
            ]},
            "dialog": null,
        })));
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(drawn("mode-combo"));
        assert!(drawn("agent-combo"));
        for choice in &view.mode_choices {
            assert!(!drawn(&format!("mode-{}", choice.name)));
        }
        for i in 0..view.agents.len() {
            assert!(!drawn(&format!("agent-{i}")));
        }
    }

    #[test]
    fn no_agent_dropdown_with_only_main() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(!drawn("agent-combo"));
    }

    #[test]
    fn the_commands_tile_opens_the_list_and_a_command_is_inserted() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(h.tap(&view, &mut state, "commands").is_empty());
        assert_eq!(state.chrome, Chrome::Drawer);
        let taps = h.tap(&view, &mut state, "cmd-cost");
        assert_eq!(taps, [Tap::InsertCommand("/cost".into())]);
        assert_eq!(state.chrome, Chrome::Composing);
    }

    #[test]
    fn the_todos_tile_toggles_the_list_and_leave_goes_back() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert!(h.tap(&view, &mut state, "todos").is_empty());
        assert!(state.todos_open);
        assert_eq!(state.chrome, Chrome::Drawer);
        assert!(h.tap(&view, &mut state, "todos").is_empty());
        assert!(!state.todos_open);
        assert_eq!(h.tap(&view, &mut state, "leave-session"), [Tap::Back]);
    }

    #[test]
    fn the_handle_and_a_press_on_the_dimmed_transcript_close_the_drawer() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert_eq!(
            h.tap(&view, &mut state, "drawer-handle"),
            [Tap::CloseChrome]
        );
        assert_eq!(state.chrome, Chrome::Reading);

        h.open_drawer(&view, &mut state);
        let taps = h.press(&view, &mut state, DISPLAY.0 * 0.5, DISPLAY.1 - 10.0);
        assert_eq!(taps, [Tap::CloseChrome]);
        assert_eq!(state.chrome, Chrome::Reading);
    }

    #[test]
    fn the_pill_on_the_drawer_toggles_it_without_a_close_first() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert_eq!(h.tap(&view, &mut state, "pill"), [Tap::ToggleDrawer]);
        assert_eq!(state.chrome, Chrome::Reading);
    }

    #[test]
    fn the_pill_while_reading_opens_the_drawer() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.idle(&view, &mut state);
        assert_eq!(h.tap(&view, &mut state, "pill"), [Tap::ToggleDrawer]);
        assert_eq!(state.chrome, Chrome::Drawer);
    }

    #[test]
    fn the_message_button_opens_the_composer() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.idle(&view, &mut state);
        assert_eq!(h.tap(&view, &mut state, "Msg"), [Tap::Compose]);
        assert_eq!(state.chrome, Chrome::Composing);
    }

    #[test]
    fn the_stop_button_interrupts_main_and_stops_a_subagent() {
        let mut app = paired();
        with_modes(&mut app, "manual", &["manual"]);
        app.on_client_event(crate::app::fixtures::event(json!({
            "kind": "status",
            "status": { "mode": "manual", "model": "m", "running": true },
        })));
        let mut h = Harness::new();
        let mut state = UiState::default();
        {
            let view = app.view();
            h.idle(&view, &mut state);
            assert_eq!(h.tap(&view, &mut state, "Stop"), [Tap::Interrupt]);
        }

        let mut app = with_agents();
        app.view_agent(Some("a2"));
        let view = app.view();
        h.idle(&view, &mut state);
        assert_eq!(h.tap(&view, &mut state, "Stop"), [Tap::StopAgent]);
    }

    #[test]
    fn the_composers_send_button_submits_the_field() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        h.field.insert("hello");
        let mut state = UiState {
            chrome: Chrome::Composing,
            ..UiState::default()
        };
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        assert_eq!(h.tap(&view, &mut state, "Send"), [Tap::SubmitField]);
        assert_eq!(state.chrome, Chrome::Reading);
    }

    fn composing() -> UiState {
        UiState {
            chrome: Chrome::Composing,
            ..UiState::default()
        }
    }

    fn suggestion_ids() -> Vec<String> {
        ITEM_RECTS.with(|rects| {
            rects
                .borrow()
                .iter()
                .filter(|(key, _)| key.starts_with("sug-"))
                .map(|(key, _)| key.clone())
                .collect()
        })
    }

    #[test]
    fn a_slash_prefix_offers_matching_commands_and_a_tap_inserts_one() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        h.field.insert("/co");
        let mut state = composing();
        settle(&mut h, &view, &mut state);
        assert!(drawn("sug-cost"));
        assert!(!drawn("sug-btw"));
        assert_eq!(
            h.tap(&view, &mut state, "sug-cost"),
            [Tap::InsertCommand("/cost".into())]
        );
        assert_eq!(state.chrome, Chrome::Composing);
    }

    #[test]
    fn a_suggestion_for_a_command_with_an_argument_inserts_a_trailing_space() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        h.field.insert("/comp");
        let mut state = composing();
        settle(&mut h, &view, &mut state);
        assert_eq!(
            h.tap(&view, &mut state, "sug-compact"),
            [Tap::InsertCommand("/compact ".into())]
        );
    }

    #[test]
    fn no_suggestion_is_drawn_after_a_space_or_without_a_slash() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = composing();
        for text in ["/btw x", "hello"] {
            h.field = Field::default();
            h.field.insert(text);
            ITEM_RECTS.with(|rects| rects.borrow_mut().clear());
            settle(&mut h, &view, &mut state);
            assert!(suggestion_ids().is_empty(), "{text:?}");
        }
    }

    #[test]
    fn no_suggestion_is_drawn_in_a_subagent_view() {
        let mut app = with_agents();
        app.view_agent(Some("a1"));
        let view = app.view();
        let mut h = Harness::new();
        h.field.insert("/co");
        let mut state = composing();
        ITEM_RECTS.with(|rects| rects.borrow_mut().clear());
        settle(&mut h, &view, &mut state);
        assert!(suggestion_ids().is_empty());
    }

    #[test]
    fn a_host_skill_is_suggested_by_its_name_prefix() {
        let mut app = paired();
        app.on_client_event(crate::app::fixtures::snapshot(json!({
            "status": { "skills": [{ "name": "review", "hint": "[pr]" }] },
        })));
        let view = app.view();
        let mut h = Harness::new();
        h.field.insert("/rev");
        let mut state = composing();
        settle(&mut h, &view, &mut state);
        assert_eq!(
            h.tap(&view, &mut state, "sug-review"),
            [Tap::InsertCommand("/review ".into())]
        );
    }

    #[test]
    fn the_field_and_send_stay_inside_the_composer_on_a_short_display() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        h.display = (400.0, 320.0);
        h.field.insert("/");
        let mut state = composing();
        settle(&mut h, &view, &mut state);
        let send = rect_of("Send");
        assert!(send.bottom() <= h.display.1 + 0.5, "{send:?}");
        assert!(send.y >= h.display.1 * 0.5 - 0.5, "{send:?}");
        for id in suggestion_ids() {
            let row = rect_of(&id);
            assert!(row.bottom() <= send.y + send.h, "{id} {row:?}");
        }
        assert!(suggestion_ids().len() < 6);
    }

    #[test]
    fn a_docked_approval_choice_answers_the_dialog() {
        let mut app = paired();
        app.on_client_event(crate::app::fixtures::snapshot(json!({
            "dialog": approval(&["allow once", "deny"]),
        })));
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        assert_eq!(
            h.tap(&view, &mut state, "deny"),
            [Tap::Approval("deny".into())]
        );
    }

    fn long_session(rows: usize) -> App {
        let mut app = paired();
        let entries: Vec<_> = (0..rows)
            .map(|i| json!({ "User": format!("line {i}") }))
            .collect();
        app.on_client_event(crate::app::fixtures::snapshot(
            json!({ "entries": entries }),
        ));
        app
    }

    fn settle(h: &mut Harness, view: &View<'_>, state: &mut UiState) {
        for _ in 0..4 {
            h.idle(view, state);
        }
    }

    #[test]
    fn a_larger_text_scale_grows_the_transcript_rows_and_not_the_buttons() {
        let app = long_session(40);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let msg = rect_of("Msg");
        let before = state.block_spans[1].0 - state.block_spans[0].0;
        h.text_scale = 2.0;
        settle(&mut h, &view, &mut state);
        let after = state.block_spans[1].0 - state.block_spans[0].0;
        assert!(after > before * 1.4, "{before} -> {after}");
        let msg_after = rect_of("Msg");
        assert_eq!((msg.w, msg.h), (msg_after.w, msg_after.h));
        let rect = state.transcript_rect().expect("the transcript was drawn");
        assert!(rect.w > 0.0 && rect.h > 0.0);
    }

    #[test]
    fn a_scale_change_keeps_the_block_under_the_focus_in_place_over_many_steps() {
        let app = long_session(80);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        // Scroll away from the top, off the end.
        h.scroll_to_end = false;
        settle(&mut h, &view, &mut state);
        h.press(&view, &mut state, 200.0, 400.0);
        let focus = (200.0, 400.0);
        h.zoom_focus = Some(focus);
        let mut scale = 1.0;
        for _ in 0..4 {
            scale += 0.1;
            h.text_scale = scale;
            h.idle(&view, &mut state);
        }
        let (at, fraction) = zoom::anchor(&state.block_spans, focus.1).expect("blocks are drawn");
        let mut points = Vec::new();
        for _ in 0..15 {
            scale += 0.1;
            h.text_scale = scale;
            h.idle(&view, &mut state);
            let (top, bottom) = state.block_spans[at];
            points.push(top + fraction * (bottom - top));
        }
        // Each frame is drawn at the new scale with the scroll set for the previous one, so a
        // pinch lags by a step; the anchor must not accumulate beyond that.
        for point in &points {
            assert!((point - points[0]).abs() <= 40.0, "drifted: {points:?}");
        }
    }

    #[test]
    fn a_scale_change_keeps_the_block_under_the_focus_in_place_on_every_frame_of_a_deep_transcript()
    {
        let app = long_session(400);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.scroll_to_end = false;
        settle(&mut h, &view, &mut state);
        let focus = (200.0, 400.0);
        h.zoom_focus = Some(focus);
        h.idle(&view, &mut state);
        let (at, fraction) = zoom::anchor(&state.block_spans, focus.1).expect("blocks are drawn");
        let mut scale = 1.0;
        for _ in 0..40 {
            scale += 0.02;
            h.text_scale = scale;
            h.idle(&view, &mut state);
            let (top, bottom) = state.block_spans[at];
            let point = top + fraction * (bottom - top);
            // Rounding the font size moves a row by under a pixel, and the item spacing does not
            // scale; a frame laid out about the top instead of the focus is hundreds off.
            assert!(
                (point - focus.1).abs() <= 8.0,
                "scale {scale}: the anchored point is at {point}, not {}",
                focus.1
            );
        }
    }

    #[test]
    fn a_pinch_from_the_bottom_in_follow_mode_anchors_the_block_under_the_focus() {
        let app = long_session(80);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        // Follow mode pins the transcript to its end.
        settle(&mut h, &view, &mut state);
        let focus = (200.0, 400.0);
        h.zoom_focus = Some(focus);
        // This frame follows, so a bottom-edge scroll target is pending at its end; the next
        // frame reads it as the scroll to anchor against.
        let (at, fraction) = zoom::anchor(&state.block_spans, focus.1).expect("blocks are drawn");
        // The activity stops following once the pinch starts.
        h.scroll_to_end = false;
        // At the bottom the pending target resolves to the scroll already in effect.
        assert_eq!(state.scroll_next, state.spans_scroll);
        let mut scale = 1.0;
        for _ in 0..8 {
            scale += 0.1;
            h.text_scale = scale;
            h.idle(&view, &mut state);
        }
        let (top, bottom) = state.block_spans[at];
        let point = top + fraction * (bottom - top);
        assert!(
            (point - focus.1).abs() <= 40.0,
            "the anchored point is at {point}, not {}",
            focus.1
        );
    }

    #[test]
    fn the_first_frame_with_a_non_default_scale_leaves_the_scroll_unchanged() {
        let app = long_session(80);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.text_scale = 2.0;
        h.zoom_focus = Some((200.0, 400.0));
        h.scroll_to_end = false;
        h.idle(&view, &mut state);
        assert_eq!(state.last_scale, Some(2.0));
        let top = state.block_spans[0].0;
        h.idle(&view, &mut state);
        assert_eq!(state.block_spans[0].0, top);
    }

    #[test]
    fn a_cancelled_touch_neither_toggles_a_reasoning_row_nor_flings() {
        let mut app = paired();
        app.on_client_event(crate::app::fixtures::snapshot(json!({ "entries": [
            { "Reasoning": { "text": "t", "live": "", "streaming": false, "clipped": false, "ended": true } },
        ] })));
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let row = rect_of("reasoning-0");
        let (x, y) = (row.x + row.w * 0.5, row.y + row.h * 0.5);
        h.frame(&view, &mut state, Input::Move(x, y));
        h.frame(&view, &mut state, Input::Down(x, y));
        state.cancel_touch();
        h.frame(&view, &mut state, Input::Move(x, y - 120.0));
        h.frame(&view, &mut state, Input::Up(x, y - 120.0));
        h.idle(&view, &mut state);
        assert!(state.open_reasoning.is_empty());
        assert!(!state.transcript_scroll.is_active());
        assert!(!state.touch_cancelled);
    }

    #[test]
    fn a_long_hold_after_a_cancelled_touch_starts_no_selection() {
        let app = long_session(10);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let at = state.block_spans[2];
        let (x, y) = (60.0, (at.0 + at.1) * 0.5);
        h.frame(&view, &mut state, Input::Move(x, y));
        h.frame(&view, &mut state, Input::Down(x, y));
        state.cancel_touch();
        for _ in 0..45 {
            h.idle(&view, &mut state);
        }
        assert!(state.block_selection.is_none());
        h.frame(&view, &mut state, Input::Up(x, y));
        h.idle(&view, &mut state);
        assert!(state.block_selection.is_none());
    }

    #[test]
    fn a_press_and_cancel_in_one_frame_leave_a_selection_alone_on_release() {
        let app = long_session(10);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        state.block_selection = Some(BlockSelection::new(3));
        let at = state.block_spans[5];
        let (x, y) = (60.0, (at.0 + at.1) * 0.5);
        h.frame(&view, &mut state, Input::Move(x, y));
        // ImGui sees the press only on the next frame, after the cancel.
        state.cancel_touch();
        h.frame(&view, &mut state, Input::Down(x, y));
        h.frame(&view, &mut state, Input::Up(x, y));
        h.idle(&view, &mut state);
        assert!(state.block_selection.is_some());
        assert!(!state.touch_cancelled);
        // The next touch is the transcript's again.
        h.press(&view, &mut state, x, y);
        assert!(state.block_selection.is_none());
    }

    #[test]
    fn leaving_from_the_drawer_leaves_no_modal_over_the_scan_view() {
        let app = paired();
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.open_drawer(&view, &mut state);
        assert_eq!(h.tap(&view, &mut state, "leave-session"), [Tap::Back]);

        let mut app = App::new();
        h.camera_ready = false;
        let view = app.view();
        assert_eq!(*view.screen, Screen::Home);
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        assert!(!drawn("Allow camera"), "home runs no camera");
        app.open_scan();
        let view = app.view();
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        assert!(drawn("Allow camera"));
        assert_eq!(h.tap(&view, &mut state, "Allow camera"), [Tap::GrantCamera]);
        assert_eq!(h.tap(&view, &mut state, "Back"), [Tap::Back]);
    }

    #[test]
    fn the_empty_home_leads_into_the_scan_view() {
        let app = App::new();
        let view = app.view();
        assert!(view.is_empty_home());
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        assert!(!drawn("Allow camera"));
        assert_eq!(h.tap(&view, &mut state, "Scan a QR code"), [Tap::OpenScan]);
    }

    #[test]
    fn the_populated_home_offers_connect_a_new_project() {
        let app = scan_with_sessions(&[("box", "one")]);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        assert_eq!(
            h.tap(&view, &mut state, "Connect a new project"),
            [Tap::OpenScan]
        );
    }

    /// A home with one live session per `(computer, task)`, all of one project binding.
    fn scan_with_sessions(names: &[(&str, &str)]) -> App {
        use crate::app::fixtures::{binding, event, session_key, up};
        use fontaine_remote::{BindingScope, ControllerEvent};
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        for (at, (computer, task)) in names.iter().enumerate() {
            let seed = u8::try_from(at).unwrap() + 5;
            app.on_controller_event(up(seed, 1));
            app.on_controller_event(ControllerEvent::Session(
                session_key(seed),
                event(serde_json::json!({
                    "kind": "status",
                    "status": { "mode": "manual", "model": "m", "session": {
                        "computer": computer, "root": "/p", "name": null, "task": task,
                    } },
                })),
            ));
        }
        app
    }

    #[test]
    fn live_sessions_that_differ_only_by_descriptor_each_draw_and_open() {
        let app = scan_with_sessions(&[("box", "one"), ("box", "two")]);
        let view = app.view();
        let names: Vec<&str> = view.session_rows().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["box · p · one", "box · p · two"]);
        let mut h = Harness::new();
        h.camera_ready = false;
        let mut state = UiState::default();
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        let key = |seed: u8| crate::app::fixtures::session_key(seed);
        let first = fontaine_remote::short_node(&key(5).0.to_string());
        let second = fontaine_remote::short_node(&key(6).0.to_string());
        assert!(drawn(&first) && drawn(&second));
        assert_eq!(
            h.tap(&view, &mut state, &second),
            [Tap::OpenSession(key(6))]
        );
    }

    #[test]
    fn session_names_with_hash_marks_are_not_cut_and_still_open() {
        let app = scan_with_sessions(&[("box", "fix"), ("box", "## x")]);
        let view = app.view();
        let hashed = view
            .session_rows()
            .find(|row| row.name.contains("##"))
            .expect("a name holding ## stays whole in the row");
        assert!(hashed.label.contains("## x"));
        let mut h = Harness::new();
        h.camera_ready = false;
        let mut state = UiState::default();
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        let first = fontaine_remote::short_node(&hashed.key.0.to_string());
        assert!(drawn(&first));
        assert_eq!(
            h.tap(&view, &mut state, &first),
            [Tap::OpenSession(hashed.key)]
        );
    }

    #[test]
    fn forget_sits_behind_manage_and_done_hides_it_again() {
        use crate::app::fixtures::binding;
        use fontaine_remote::{BindingId, BindingScope};
        let mut app = App::new();
        app.set_bindings(vec![
            binding(1, BindingScope::Project),
            binding(2, BindingScope::Session),
        ]);
        let view = app.view();
        let mut h = Harness::new();
        h.camera_ready = false;
        let mut state = UiState::default();
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        let second = BindingId([2; 16]).short();
        assert!(!drawn(&second), "no Forget until Manage");
        assert!(h.tap(&view, &mut state, "manage").is_empty());
        assert!(state.managing);
        h.idle(&view, &mut state);
        assert!(drawn(&second));
        assert_eq!(
            h.tap(&view, &mut state, &second),
            [Tap::ForgetBinding(BindingId([2; 16]))]
        );
        assert!(h.tap(&view, &mut state, "manage").is_empty());
        assert!(!state.managing);
        h.idle(&view, &mut state);
        assert!(!drawn(&second));
    }

    /// A drag from `from` to `to` in `steps` frames, then the release; every frame's taps.
    fn drag(
        h: &mut Harness,
        view: &View<'_>,
        state: &mut UiState,
        from: (f32, f32),
        to: (f32, f32),
        steps: usize,
    ) -> Vec<Tap> {
        let mut taps = h.frame(view, state, Input::Move(from.0, from.1));
        taps.extend(h.frame(view, state, Input::Down(from.0, from.1)));
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let at = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            taps.extend(h.frame(view, state, Input::Move(at.0, at.1)));
        }
        taps.extend(h.frame(view, state, Input::Up(to.0, to.1)));
        taps.extend(h.frame(view, state, Input::None));
        taps
    }

    fn wide_session(chars: usize) -> App {
        let mut app = paired();
        app.on_client_event(crate::app::fixtures::snapshot(
            json!({ "entries": [{ "User": "x".repeat(chars) }] }),
        ));
        app
    }

    #[test]
    fn a_leftward_drag_across_a_narrow_transcript_leaves() {
        let app = long_session(3);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let taps = drag(
            &mut h,
            &view,
            &mut state,
            (350.0, 400.0),
            (100.0, 400.0),
            10,
        );
        assert_eq!(taps, [Tap::Back]);
    }

    #[test]
    fn a_vertical_drag_and_a_short_leftward_drag_do_not_leave() {
        let app = long_session(60);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let taps = drag(
            &mut h,
            &view,
            &mut state,
            (200.0, 600.0),
            (200.0, 200.0),
            10,
        );
        assert!(!taps.contains(&Tap::Back));
        let taps = drag(
            &mut h,
            &view,
            &mut state,
            (350.0, 400.0),
            (300.0, 400.0),
            10,
        );
        assert!(!taps.contains(&Tap::Back));
        let taps = drag(
            &mut h,
            &view,
            &mut state,
            (350.0, 600.0),
            (150.0, 300.0),
            10,
        );
        assert!(!taps.contains(&Tap::Back), "a diagonal drag");
    }

    #[test]
    fn a_wide_transcript_scrolls_sideways_until_its_right_edge_and_then_leaves() {
        let app = wide_session(300);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let first = drag(
            &mut h,
            &view,
            &mut state,
            (350.0, 400.0),
            (100.0, 400.0),
            10,
        );
        assert!(!first.contains(&Tap::Back));
        let mut scrolls = 0;
        for _ in 0..30 {
            let taps = drag(
                &mut h,
                &view,
                &mut state,
                (350.0, 400.0),
                (100.0, 400.0),
                10,
            );
            if taps == [Tap::Back] {
                break;
            }
            assert!(taps.is_empty());
            scrolls += 1;
        }
        assert!(
            (1..30).contains(&scrolls),
            "it scrolled for {scrolls} drags before leaving"
        );
    }

    #[test]
    fn a_drag_that_reaches_the_right_edge_part_way_does_not_leave() {
        // Wider than the view by less than the drag.
        let app = wide_session(62);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let taps = drag(&mut h, &view, &mut state, (380.0, 400.0), (60.0, 400.0), 12);
        assert!(taps.is_empty(), "{taps:?}");
    }

    #[test]
    fn a_long_press_then_a_leftward_drag_selects_and_does_not_leave() {
        let app = long_session(10);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let at = state.block_spans[2];
        let (x, y) = (350.0, (at.0 + at.1) * 0.5);
        h.frame(&view, &mut state, Input::Move(x, y));
        h.frame(&view, &mut state, Input::Down(x, y));
        for _ in 0..45 {
            h.idle(&view, &mut state);
        }
        assert!(state.block_selection.is_some());
        let mut taps = Vec::new();
        for i in 1..=10 {
            taps.extend(h.frame(&view, &mut state, Input::Move(x - 25.0 * i as f32, y)));
        }
        taps.extend(h.frame(&view, &mut state, Input::Up(100.0, y)));
        taps.extend(h.frame(&view, &mut state, Input::None));
        assert!(!taps.contains(&Tap::Back));
        assert!(state.block_selection.is_some());
    }

    #[test]
    fn a_drag_in_the_composer_does_not_leave() {
        let app = long_session(3);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = composing();
        settle(&mut h, &view, &mut state);
        let send = rect_of("Send");
        let y = send.y + send.h * 0.5;
        let taps = drag(&mut h, &view, &mut state, (send.x - 20.0, y), (10.0, y), 10);
        assert!(!taps.contains(&Tap::Back), "{taps:?}");
    }

    #[test]
    fn a_drag_on_the_transcript_above_the_composer_does_not_leave() {
        let app = long_session(3);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = composing();
        settle(&mut h, &view, &mut state);
        let taps = drag(
            &mut h,
            &view,
            &mut state,
            (350.0, 200.0),
            (100.0, 200.0),
            10,
        );
        assert!(!taps.contains(&Tap::Back), "{taps:?}");
        assert_eq!(state.chrome, Chrome::Composing);
    }

    #[test]
    fn a_press_on_an_overlay_after_an_armed_touch_never_leaves() {
        let app = long_session(3);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        h.frame(&view, &mut state, Input::Move(350.0, 400.0));
        h.frame(&view, &mut state, Input::Down(350.0, 400.0));
        h.frame(&view, &mut state, Input::Move(340.0, 400.0));
        h.frame(&view, &mut state, Input::Up(340.0, 400.0));
        h.idle(&view, &mut state);
        let pill = rect_of("Msg");
        let (x, y) = (pill.x + pill.w * 0.5, pill.y + pill.h * 0.5);
        let taps = drag(&mut h, &view, &mut state, (x, y), (x - 300.0, y), 10);
        assert!(!taps.contains(&Tap::Back), "{taps:?}");
    }

    #[test]
    fn an_idle_group_says_why_it_has_no_session() {
        use crate::app::fixtures::binding;
        use fontaine_remote::BindingScope;
        let mut app = App::new();
        app.set_bindings(vec![binding(1, BindingScope::Project)]);
        let mut h = Harness::new();
        let mut state = UiState::default();
        let view = app.view();
        assert_eq!(view.groups[0].idle, Some(crate::app::IdleState::NoSession));
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
        app.resume(std::time::Instant::now());
        let view = app.view();
        assert_eq!(view.groups[0].idle, Some(crate::app::IdleState::Waiting));
        h.idle(&view, &mut state);
        h.idle(&view, &mut state);
    }
}
