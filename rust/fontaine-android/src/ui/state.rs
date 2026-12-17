use std::collections::HashSet;

use fontaine_remote::{BindingId, SessionKey};

use crate::chrome::Chrome;
use crate::field::Field;
use crate::layout::{Insets, Rect};
use crate::scroll::Pan;
use crate::select::BlockSelection;
use crate::swipe::SwipeBack;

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
    /// The drawer's Wrap lines button: switch the transcript between wrapped and sideways-scrolling
    /// lines.
    ToggleWrap,
    /// The drawer's handle or the dimmed transcript was touched.
    CloseChrome,
    /// The message button: open the composer.
    Compose,
    Approval(String),
    Question(usize),
    Back,
}

/// Per-frame state that outlives a frame and is not the app's.
#[derive(Default)]
pub struct UiState {
    /// What floats over the transcript: nothing, the composer or the drawer.
    pub chrome: Chrome,
    /// Height of the docked dialog and selection bar, measured last frame; zero while none shows.
    pub(super) dock_h: f32,
    /// Height of the open composer, measured last frame.
    pub(super) composer_h: f32,
    /// The viewed agent changed or lines started wrapping, so the sideways scroll starts over.
    pub(super) reset_scroll_x: bool,
    /// A long press on the field that is still held, whether or not it has been dragged.
    pub(super) selecting: Option<Selecting>,
    /// Reasoning rows the person opened, by the agent on screen (empty is main) and entry index.
    pub(super) open_reasoning: HashSet<(String, usize)>,
    /// Touch-drag scrolling and fling of the transcript, on both axes.
    pub(super) transcript_scroll: Pan,
    /// The leftward swipe on the transcript that leaves the session.
    pub(super) swipe_back: SwipeBack,
    /// The touch in progress stopped a fling, so it must not also toggle a reasoning row.
    pub(super) swallow_tap: bool,
    /// The transcript's blocks the person selected, as indices into this frame's block list.
    pub(super) block_selection: Option<BlockSelection>,
    /// Top and bottom of each block's drawn items in screen pixels, rebuilt every frame.
    pub(super) block_spans: Vec<(f32, f32)>,
    /// Screen rects of the reasoning toggles drawn this frame, which a long press must skip.
    pub(super) toggle_rects: Vec<(f32, f32, f32, f32)>,
    /// The agent the selection belongs to, by the id the transcript uses (empty is main).
    pub(super) viewed_for_selection: String,
    /// Which end a handle drag moves: true is the start.
    pub(super) handle_drag: Option<bool>,
    /// How far below its handle's edge the press landed, taken off the finger so that touching a
    /// handle without moving leaves the selection alone.
    pub(super) handle_grab_dy: f32,
    /// Left and right edge of the transcript's content in screen pixels, where the handles sit.
    pub(super) content_x: (f32, f32),
    /// The press now held began over the transcript and was not given to anything else.
    pub(super) press_owned: bool,
    /// A pinch took the touch over: until ImGui reports the button released, a press is not the
    /// transcript's, since the first finger's press can reach ImGui a frame after the cancel.
    pub(super) touch_cancelled: bool,
    /// The text scale the transcript was last drawn with; `None` until it was drawn once, so the
    /// first frame never anchors the scroll.
    pub(super) last_scale: Option<f32>,
    /// Whether the transcript was last drawn wrapped; `None` until it was drawn once, so the first
    /// frame never anchors the scroll.
    pub(super) last_wrap: Option<bool>,
    /// The text line height `block_spans` were drawn with.
    pub(super) last_line: Option<f32>,
    /// The child's top and ScrollY that `block_spans` were drawn at, to turn them into content
    /// coordinates.
    pub(super) spans_top: f32,
    pub(super) spans_scroll: f32,
    /// The ScrollX the transcript was drawn at, which tests cannot otherwise observe.
    #[cfg(test)]
    pub(super) spans_scroll_x: f32,
    /// The ScrollY the transcript starts the next frame with: this frame's scroll with every
    /// correction and drag already requested.
    pub(super) scroll_next: f32,
    /// The transcript child as drawn last frame, scroll bars excluded.
    pub(super) transcript_rect: Option<Rect>,
    /// The held press already got its long-press decision, so it is not made twice.
    pub(super) long_press_handled: bool,
    /// A long press started a selection that the finger still extends.
    pub(super) selecting_blocks: bool,
    /// The part of an edge auto-scroll step below one pixel.
    pub(super) edge_carry: f32,
    pub(super) todos_open: bool,
    pub(super) commands_open: bool,
    /// Home shows Forget on each binding instead of its scope tag.
    pub(super) managing: bool,
}

impl UiState {
    pub fn clear_block_selection(&mut self) {
        self.block_selection = None;
        self.handle_drag = None;
        self.selecting_blocks = false;
    }

    pub(super) fn selection_gesture(&self) -> bool {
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
pub(super) struct Selecting {
    pub(super) anchor: usize,
    pub(super) moved: bool,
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
    /// Transcript lines wrap at the transcript's width instead of scrolling sideways.
    pub wrap: bool,
    /// The pinch centre in screen pixels, while a pinch moved this frame.
    pub zoom_focus: Option<(f32, f32)>,
}
