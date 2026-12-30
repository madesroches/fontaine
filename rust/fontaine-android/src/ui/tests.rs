use std::sync::{Mutex, MutexGuard};

use serde_json::json;

use fontaine_remote::ClientEvent;

use dear_imgui_sys as sys;

use super::draw;
use super::imgui::{Col, Ui, VarFloat, VarVec2, cstr, v2};
use super::state::{Frame, Tap, ThumbView, UiState};
use super::widgets::{CARD_GUTTER_DP, ITEM_RECTS, LINK, card_color};
use crate::app::App;
use crate::app::fixtures::{approval, event, paired, with_agents, with_modes};
use crate::app::{Screen, View};
use crate::chrome::Chrome;
use crate::field::Field;
use crate::input::chrome_after;
use crate::layout::{self, Insets, Rect};
use crate::select::BlockSelection;
use crate::zoom;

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
    fonts: Vec<String>,
    field: Field,
    display: (f32, f32),
    images: Vec<ThumbView>,
    camera_ready: bool,
    text_scale: f32,
    wrap: bool,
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
        let (context, fonts) = unsafe {
            let context = sys::igCreateContext(std::ptr::null_mut());
            let fonts = super::imgui::install_fonts(&super::fonts::test_chain());
            let io = sys::igGetIO_Nil();
            (*io).BackendFlags |= sys::ImGuiBackendFlags_RendererHasTextures;
            // No imgui.ini written into the crate directory on destroy.
            (*io).IniFilename = std::ptr::null();
            (*io).DisplaySize = v2(DISPLAY.0, DISPLAY.1);
            (*io).DeltaTime = 1.0 / 60.0;
            (context, fonts)
        };
        Harness {
            context,
            fonts,
            field: Field::default(),
            images: Vec::new(),
            display: DISPLAY,
            camera_ready: true,
            text_scale: 1.0,
            wrap: false,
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
            images: &self.images,
            camera_ready: self.camera_ready,
            camera_denied: false,
            preview: None,
            scroll_to_end: self.scroll_to_end,
            text_scale: self.text_scale,
            wrap: self.wrap,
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
            state.chrome = chrome_after(state.chrome, tap);
        }
        taps
    }

    /// Runs `body` inside a bare frame, with no `draw` and so no windows but the debug one.
    fn with_ui<R>(&mut self, body: impl FnOnce(&Ui<'_>) -> R) -> R {
        // SAFETY: the context is current and the frame is closed below, on this thread.
        unsafe {
            sys::igNewFrame();
            let ui = Ui::assume_frame_open();
            let result = body(&ui);
            sys::igRender();
            result
        }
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

/// The horizontal extent of the label's glyphs drawn inside `button` in the window `window`,
/// read from the last rendered frame.
fn label_ink(window: &str, button: Rect) -> (f32, f32) {
    let name = cstr(window);
    // SAFETY: the context is current under the harness guard and no frame is open, so the
    // window and its draw list are not being written; the vertex buffer holds `Size` vertices.
    let vertices = unsafe {
        let found = sys::igFindWindowByName(name.as_ptr());
        assert!(!found.is_null(), "no window {window} was drawn");
        let list = &*(*found).DrawList;
        let size = usize::try_from(list.VtxBuffer.Size).expect("a vertex count is not negative");
        std::slice::from_raw_parts(list.VtxBuffer.Data, size)
    };
    // SAFETY: the context is current; this only reads the style.
    let text = unsafe { sys::igGetColorU32_Col(sys::ImGuiCol_Text, 1.0) };
    let xs: Vec<f32> = vertices
        .iter()
        .filter(|v| {
            v.col == text
                && v.pos.x >= button.x
                && v.pos.x <= button.x + button.w
                && v.pos.y >= button.y
                && v.pos.y <= button.y + button.h
        })
        .map(|v| v.pos.x)
        .collect();
    assert!(!xs.is_empty(), "no label was drawn in {window}");
    let min = xs.iter().copied().fold(f32::INFINITY, f32::min);
    let max = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    (min, max)
}

fn assert_label_centered(window: &str, id: &str) {
    let rect = rect_of(id);
    let (min, max) = label_ink(window, rect);
    let offset = (min + max) * 0.5 - (rect.x + rect.w * 0.5);
    assert!(
        offset.abs() <= 1.0,
        "{id} label is {offset} px off center ({min}..{max} in {rect:?})"
    );
}

#[test]
fn round_button_labels_are_centered() {
    let mut app = paired();
    with_modes(&mut app, "manual", &["manual"]);
    app.on_client_event(crate::app::fixtures::event(json!({
        "kind": "status",
        "status": { "mode": "manual", "model": "m", "running": true },
    })));
    let view = app.view();
    let mut h = Harness::new();
    // The host default style fits the labels; the app's own padding is what overflows them.
    // SAFETY: the context is current and no frame is open.
    unsafe { super::apply_style(1.0) };
    let mut state = UiState::default();
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    assert_label_centered("stop", "Stop");
    assert_label_centered("message", "Msg");

    h.field.insert("hello");
    let mut state = composing();
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    assert_label_centered("composer", "Send");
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

fn images_app() -> App {
    let mut app = paired();
    app.on_client_event(event(json!({
        "kind": "status",
        "status": { "mode": "manual", "model": "m", "lines": true, "images": true },
    })));
    app
}

fn thumbs(n: u64) -> Vec<ThumbView> {
    (0..n)
        .map(|id| ThumbView {
            id,
            texture: 1,
            locked: false,
        })
        .collect()
}

#[test]
fn the_attach_button_and_chips_show_only_with_the_capability() {
    let app = paired();
    let view = app.view();
    let mut h = Harness::new();
    h.images = thumbs(1);
    let mut state = composing();
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    assert!(!drawn("attach") && !drawn("rm0"));
}

#[test]
fn tapping_attach_picks_and_tapping_a_cross_removes_that_image() {
    let app = images_app();
    let view = app.view();
    let mut h = Harness::new();
    h.images = thumbs(2);
    let mut state = composing();
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    assert_eq!(h.tap(&view, &mut state, "attach"), [Tap::PickImages]);
    let mut state = composing();
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    assert_eq!(h.tap(&view, &mut state, "rm1"), [Tap::RemoveImage(1)]);
}

#[test]
fn chips_raise_the_composer() {
    let app = images_app();
    let view = app.view();
    let mut h = Harness::new();
    let mut state = composing();
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    let bare = state.composer_h;
    h.images = thumbs(1);
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    assert!(state.composer_h > bare, "{} vs {bare}", state.composer_h);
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
fn a_host_skill_is_suggested_by_its_name() {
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
fn a_namespaced_host_skill_is_suggested_by_part_of_its_name() {
    let mut app = paired();
    app.on_client_event(crate::app::fixtures::snapshot(json!({
        "status": { "skills": [{ "name": "dev-skills:review", "hint": "[pr]" }] },
    })));
    let view = app.view();
    let mut h = Harness::new();
    h.field.insert("/rev");
    let mut state = composing();
    settle(&mut h, &view, &mut state);
    assert_eq!(
        h.tap(&view, &mut state, "sug-dev-skills:review"),
        [Tap::InsertCommand("/dev-skills:review ".into())]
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

#[test]
fn a_long_approval_args_list_is_capped_so_its_choices_stay_in_the_docked_card() {
    let mut app = paired();
    let args: Vec<String> = (1..=30).map(|i| format!("key{i}: value")).collect();
    app.on_client_event(crate::app::fixtures::snapshot(json!({
        "dialog": {
            "dialog": "approval", "id": 7, "tool": "bash", "agent": "",
            "agent_name": "", "summary": "rm x", "args": args.join("\n"),
            "reason": "r", "choices": ["allow once", "deny"], "preview": null,
            "proposed_rule": null,
        },
    })));
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    for _ in 0..3 {
        h.idle(&view, &mut state);
    }
    assert!(state.dock_h <= DISPLAY.1 * 0.6 + 0.5, "{}", state.dock_h);
    let deny = rect_of("deny");
    assert!(
        deny.y >= 0.0 && deny.bottom() <= DISPLAY.1 + 0.5,
        "{deny:?}"
    );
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
fn a_scale_change_keeps_the_block_under_the_focus_in_place_on_every_frame_of_a_deep_transcript() {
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
fn a_cancelled_touch_neither_toggles_a_card_nor_flings() {
    let app = transcript_app(vec![reasoning_json(8, false, false)]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let (x, y) = span_center(&state, 0);
    h.frame(&view, &mut state, Input::Move(x, y));
    h.frame(&view, &mut state, Input::Down(x, y));
    state.cancel_touch();
    h.frame(&view, &mut state, Input::Move(x, y - 120.0));
    h.frame(&view, &mut state, Input::Up(x, y - 120.0));
    h.idle(&view, &mut state);
    assert!(state.expanded.is_empty());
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

fn skills_json(count: usize) -> Vec<serde_json::Value> {
    (0..count)
        .map(|i| json!({ "name": format!("skill-{i:02}"), "hint": "" }))
        .collect()
}

fn agents_json(count: usize) -> Vec<serde_json::Value> {
    (0..count)
        .map(|i| match i {
            0 => json!({ "id": null, "name": "main", "status": "idle" }),
            _ => json!({ "id": format!("a{i}"), "name": format!("n{i}"), "status": "done" }),
        })
        .collect()
}

/// A paired app with 15 skills and the four modes, for the drawer's mode dropdown.
fn app_with_modes_and_skills() -> App {
    let mut app = paired();
    app.on_client_event(crate::app::fixtures::snapshot(json!({
        "status": { "mode": "manual", "model": "m", "skills": skills_json(15),
            "modes": ["manual", "acceptEdits", "auto", "afk"] },
    })));
    app
}

fn app_with_agents(count: usize) -> App {
    let mut app = paired();
    app.on_client_event(crate::app::fixtures::snapshot(json!({
        "entries": [],
        "status": { "mode": "manual", "model": "m", "running": false,
            "agents": agents_json(count) },
        "dialog": null,
    })));
    app
}

fn app_with_skills(count: usize) -> App {
    let skills = skills_json(count);
    let mut app = paired();
    app.on_client_event(crate::app::fixtures::snapshot(json!({
        "status": { "skills": skills },
    })));
    app
}

fn open_commands(h: &mut Harness, view: &View<'_>, state: &mut UiState) {
    h.open_drawer(view, state);
    assert!(h.tap(view, state, "commands").is_empty());
    settle(h, view, state);
}

#[test]
fn every_command_row_including_skills_is_reachable_in_the_drawer() {
    let app = app_with_skills(15);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    open_commands(&mut h, &view, &mut state);
    let last = "cmd-skill-14";
    let window = rect_of("drawer-window");
    assert!(
        rect_of(last).y >= window.bottom(),
        "clipped before scrolling: {:?} in {window:?}",
        rect_of(last)
    );
    let from = rect_of("cmd-cost");
    let (x, y) = (from.x + from.w * 0.5, from.y + from.h * 0.5);
    let taps = drag(&mut h, &view, &mut state, (x, y), (x, y - 400.0), 10);
    assert!(taps.is_empty(), "{taps:?}");
    // Past the fling.
    for _ in 0..120 {
        h.idle(&view, &mut state);
    }
    let visible = rect_of("drawer-scroll");
    let row = rect_of(last);
    assert!(
        row.y >= visible.y && row.bottom() <= visible.bottom(),
        "{row:?} not inside {visible:?}"
    );
    assert_eq!(
        h.tap(&view, &mut state, last),
        [Tap::InsertCommand("/skill-14".into())]
    );
}

#[test]
fn a_drag_that_starts_on_a_command_row_does_not_insert_it() {
    let app = app_with_skills(15);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    open_commands(&mut h, &view, &mut state);
    let row = rect_of("cmd-cost");
    let (x, y) = (row.x + row.w * 0.5, row.y + row.h * 0.5);
    let taps = drag(&mut h, &view, &mut state, (x, y), (x, y - 30.0), 6);
    assert!(taps.is_empty(), "{taps:?}");
    assert_eq!(state.chrome, Chrome::Drawer);
}

#[test]
fn a_drag_inside_a_long_agent_list_keeps_it_open() {
    let app = app_with_agents(12);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.open_drawer(&view, &mut state);
    assert!(h.tap(&view, &mut state, "agent-combo").is_empty());
    let row = rect_of("agent-1");
    let (x, y) = (row.x + row.w * 0.5, row.y + row.h * 0.5);
    let mut taps = h.frame(&view, &mut state, Input::Move(x, y));
    taps.extend(h.frame(&view, &mut state, Input::Down(x, y)));
    for i in 1..=6 {
        taps.extend(h.frame(&view, &mut state, Input::Move(x, y - 8.0 * i as f32)));
    }
    assert!(drawn("agent-1"), "the drag closed the list");
    // Back to the starting row, so the release lands where the press began.
    taps.extend(h.frame(&view, &mut state, Input::Move(x, y)));
    taps.extend(h.frame(&view, &mut state, Input::Up(x, y)));
    taps.extend(h.frame(&view, &mut state, Input::None));
    taps.extend(h.frame(&view, &mut state, Input::None));
    assert!(drawn("agent-1"), "the release closed the list");
    assert!(taps.is_empty(), "{taps:?}");
}

#[test]
fn a_drag_on_an_open_lists_scroll_bar_does_not_scroll_the_drawer() {
    let mut app = paired();
    app.on_client_event(crate::app::fixtures::snapshot(json!({
        "entries": [],
        "status": { "mode": "manual", "model": "m", "running": false,
            "skills": skills_json(15), "agents": agents_json(12) },
        "dialog": null,
    })));
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    open_commands(&mut h, &view, &mut state);
    assert!(h.tap(&view, &mut state, "agent-combo").is_empty());
    let list = rect_of("##agent-combo-list");
    let before = rect_of("cmd-cost");
    let (x, y) = (list.x + list.w - 3.0, list.y + list.h * 0.5);
    let taps = drag(&mut h, &view, &mut state, (x, y), (x, y - 40.0), 8);
    assert!(taps.is_empty(), "{taps:?}");
    assert!(drawn("agent-1"), "the drag closed the list");
    assert_eq!(rect_of("cmd-cost").y, before.y, "the drawer scrolled");
}

#[test]
fn a_press_that_stops_a_fling_does_not_open_a_closed_combo() {
    let app = app_with_modes_and_skills();
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    open_commands(&mut h, &view, &mut state);
    let from = rect_of("cmd-cost");
    let (x, y) = (from.x + from.w * 0.5, from.y + from.h * 0.5);
    drag(&mut h, &view, &mut state, (x, y), (x, y - 30.0), 6);
    let box_ = rect_of("mode-combo");
    h.press(
        &view,
        &mut state,
        box_.x + box_.w * 0.5,
        box_.y + box_.h * 0.5,
    );
    h.idle(&view, &mut state);
    assert!(
        !drawn("mode-auto"),
        "the press that stopped the fling opened the list"
    );
}

#[test]
fn a_drag_from_the_closed_mode_box_scrolls_the_drawer_and_leaves_the_list_shut() {
    let app = app_with_modes_and_skills();
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    open_commands(&mut h, &view, &mut state);
    let box_ = rect_of("mode-combo");
    let (x, y) = (box_.x + box_.w * 0.5, box_.y + box_.h * 0.5);
    let taps = drag(&mut h, &view, &mut state, (x, y), (x, y - 20.0), 8);
    assert!(taps.is_empty(), "{taps:?}");
    for _ in 0..3 {
        h.idle(&view, &mut state);
    }
    assert!(!drawn("mode-auto"), "the drag opened the list");
    assert!(
        rect_of("mode-combo").y < box_.y,
        "the drawer did not scroll"
    );
}

#[test]
fn a_press_during_a_fling_does_not_insert_a_command() {
    let app = app_with_skills(15);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    open_commands(&mut h, &view, &mut state);
    let from = rect_of("cmd-cost");
    let (x, y) = (from.x + from.w * 0.5, from.y + from.h * 0.5);
    let taps = drag(&mut h, &view, &mut state, (x, y), (x, y - 100.0), 6);
    assert!(taps.is_empty(), "{taps:?}");
    // The fling is still running: this press stops it.
    let taps = h.press(&view, &mut state, x, y);
    assert!(taps.is_empty(), "{taps:?}");
    assert_eq!(state.chrome, Chrome::Drawer);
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

#[test]
fn style_guards_restore_the_stacks_on_drop_and_on_early_return() {
    let mut h = Harness::new();
    h.with_ui(|ui| {
        let _window = ui.window("guards", 0);
        let (colors, vars) = (ui.color_stack_len(), ui.style_var_stack_len());
        {
            let _one = ui.style_color(Col::Text, [1.0; 4]);
            let _three = ui.style_colors(&[
                (Col::Button, [0.0; 4]),
                (Col::ButtonHovered, [0.0; 4]),
                (Col::ButtonActive, [0.0; 4]),
            ]);
            let _pad = ui.style_var_vec2(VarVec2::WindowPadding, v2(1.0, 1.0));
            let _round = ui.style_var_float(VarFloat::FrameRounding, 2.0);
            assert_eq!(ui.color_stack_len(), colors + 4);
            assert_eq!(ui.style_var_stack_len(), vars + 2);
        }
        assert_eq!(ui.color_stack_len(), colors);
        assert_eq!(ui.style_var_stack_len(), vars);

        let early = |ui: &Ui<'_>| -> Option<()> {
            let _color = ui.style_color(Col::Text, [1.0; 4]);
            None?;
            Some(())
        };
        assert!(early(ui).is_none());
        assert_eq!(ui.color_stack_len(), colors);
    });
}

#[test]
fn a_collapsed_window_is_still_ended() {
    let mut h = Harness::new();
    // A window's first frames auto-fit and never skip, so it only reports hidden from the
    // second frame on.
    h.with_ui(|ui| {
        let _window = ui.window("outer", 0);
    });
    h.with_ui(|ui| {
        let depth = ui.window_stack_len();
        {
            // SAFETY: a frame is open and the next `igBegin` consumes the setting.
            unsafe { sys::igSetNextWindowCollapsed(true, sys::ImGuiCond_Always as _) };
            let window = ui.window("outer", 0);
            assert!(!window.visible());
            assert!(ui.window_stack_len() > depth);
        }
        assert_eq!(ui.window_stack_len(), depth);
    });
    // The frame above would have asserted on a missing end; one more shows the stack is sound.
    h.with_ui(|ui| {
        let _window = ui.window("again", 0);
    });
}

#[test]
fn closed_popups_and_combos_give_no_token() {
    let mut h = Harness::new();
    h.with_ui(|ui| {
        let _window = ui.window("closed", 0);
        assert!(ui.popup("nothing-opened", 0).is_none());
        assert!(ui.popup_modal("nothing-opened-either", 0).is_none());
        let combo = ui.combo("##shut", "preview");
        // Closed until clicked, so the guard-free path ran without calling `igEndCombo`.
        assert!(combo.is_none());
    });
}

#[test]
fn nul_bytes_are_stripped_not_fatal() {
    assert_eq!(cstr("a\0b").to_bytes(), b"ab");
    let mut h = Harness::new();
    h.with_ui(|ui| {
        let _window = ui.window("nul\0window", 0);
        ui.text("te\0xt");
        assert!(!ui.button("la\0bel", v2(0.0, 0.0)));
    });
}

fn transcript_app(entries: Vec<serde_json::Value>) -> App {
    let mut app = paired();
    app.on_client_event(crate::app::fixtures::snapshot(
        json!({ "entries": entries }),
    ));
    app
}

fn reasoning_json(rows: usize, streaming: bool, clipped: bool) -> serde_json::Value {
    let text = (0..rows)
        .map(|i| format!("think {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    json!({ "Reasoning": { "text": text.clone(), "live": text,
        "streaming": streaming, "clipped": clipped, "ended": !streaming } })
}

fn tool_json(args: usize, output: usize, clipped: bool) -> serde_json::Value {
    let args = (0..args)
        .map(|i| format!("key{i}: value"))
        .collect::<Vec<_>>()
        .join("\n");
    let output = (0..output)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    json!({ "Tool": { "tool": "bash", "summary": "ls", "call": "ls",
        "status": "Done", "args": args,
        "output": { "text": output, "clipped": clipped } } })
}

fn shell_json(rows: usize) -> serde_json::Value {
    let output = (0..rows)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    json!({ "Shell": { "command": "ls", "output": output, "exit_code": 0 } })
}

fn span_center(state: &UiState, at: usize) -> (f32, f32) {
    let (top, bottom) = state.block_spans[at];
    (100.0, (top + bottom) * 0.5)
}

fn transcript_vertices() -> Vec<sys::ImDrawVert> {
    // SAFETY: the context is current under the harness guard and no frame is open, so the
    // windows and their draw lists are not being written.
    unsafe {
        let ctx = sys::igGetCurrentContext();
        let windows = &(*ctx).Windows;
        let ptrs = std::slice::from_raw_parts(windows.Data, windows.Size as usize);
        for &window in ptrs {
            let name = std::ffi::CStr::from_ptr((*window).Name).to_string_lossy();
            if name.starts_with("fontaine/transcript_") {
                let list = &*(*window).DrawList;
                let size = usize::try_from(list.VtxBuffer.Size).expect("a vertex count");
                return std::slice::from_raw_parts(list.VtxBuffer.Data, size).to_vec();
            }
        }
        panic!("no transcript window was drawn");
    }
}

fn packed(rgba: [f32; 4]) -> u32 {
    // SAFETY: the context is current under the harness guard.
    unsafe {
        sys::igGetColorU32_Vec4(sys::ImVec4_c {
            x: rgba[0],
            y: rgba[1],
            z: rgba[2],
            w: rgba[3],
        })
    }
}

/// Splits the card-coloured vertices into the rail (left of the gutter's middle) and the triangle.
fn split_decor(
    vertices: &[sys::ImDrawVert],
    color: u32,
    left: f32,
) -> (Vec<sys::ImDrawVert>, Vec<sys::ImDrawVert>) {
    let mut rail = Vec::new();
    let mut tri = Vec::new();
    for v in vertices.iter().filter(|v| v.col == color) {
        if v.pos.x <= left + 3.25 {
            rail.push(*v);
        } else {
            tri.push(*v);
        }
    }
    (rail, tri)
}

fn points_right(tri: &[sys::ImDrawVert]) -> bool {
    let max_x = tri
        .iter()
        .map(|v| v.pos.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let (min_y, max_y) = tri
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v.pos.y), hi.max(v.pos.y))
        });
    tri.iter()
        .any(|v| (v.pos.x - max_x).abs() < 0.01 && v.pos.y > min_y + 0.01 && v.pos.y < max_y - 0.01)
}

fn points_down(tri: &[sys::ImDrawVert]) -> bool {
    let max_y = tri
        .iter()
        .map(|v| v.pos.y)
        .fold(f32::NEG_INFINITY, f32::max);
    let (min_x, max_x) = tri
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v.pos.x), hi.max(v.pos.x))
        });
    tri.iter()
        .any(|v| (v.pos.y - max_y).abs() < 0.01 && v.pos.x > min_x + 0.01 && v.pos.x < max_x - 0.01)
}

#[test]
fn a_tap_on_a_folded_card_expands_it_and_a_second_tap_folds_it() {
    let app = transcript_app(vec![
        json!({ "User": "ask" }),
        reasoning_json(8, false, false),
    ]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let folded = state.block_spans[1].1 - state.block_spans[1].0;
    let (x, y) = span_center(&state, 1);
    h.press(&view, &mut state, x, y);
    settle(&mut h, &view, &mut state);
    assert!(state.expanded.contains(&("".to_string(), 1)));
    let expanded = state.block_spans[1].1 - state.block_spans[1].0;
    assert!(expanded > folded, "{folded} -> {expanded}");
    let (x, y) = span_center(&state, 1);
    h.press(&view, &mut state, x, y);
    settle(&mut h, &view, &mut state);
    assert!(!state.expanded.contains(&("".to_string(), 1)));
    let refolded = state.block_spans[1].1 - state.block_spans[1].0;
    assert!((refolded - folded).abs() < 1.0, "{folded} vs {refolded}");
}

#[test]
fn taps_expand_tool_and_shell_cards() {
    let app = transcript_app(vec![tool_json(8, 8, false), shell_json(8)]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let folded = [
        state.block_spans[0].1 - state.block_spans[0].0,
        state.block_spans[1].1 - state.block_spans[1].0,
    ];
    for at in 0..2 {
        let (x, y) = span_center(&state, at);
        h.press(&view, &mut state, x, y);
        settle(&mut h, &view, &mut state);
        assert!(state.expanded.contains(&("".to_string(), at)));
        let height = state.block_spans[at].1 - state.block_spans[at].0;
        assert!(height > folded[at], "card {at}: {} -> {height}", folded[at]);
        let (x, y) = span_center(&state, at);
        h.press(&view, &mut state, x, y);
        settle(&mut h, &view, &mut state);
        assert!(!state.expanded.contains(&("".to_string(), at)));
        let refolded = state.block_spans[at].1 - state.block_spans[at].0;
        assert!(
            (refolded - folded[at]).abs() < 1.0,
            "{refolded} vs {}",
            folded[at]
        );
    }
}

#[test]
fn a_tap_on_a_card_with_nothing_hidden_changes_nothing() {
    let app = transcript_app(vec![reasoning_json(5, false, false)]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let (x, y) = span_center(&state, 0);
    h.press(&view, &mut state, x, y);
    settle(&mut h, &view, &mut state);
    assert!(state.expanded.is_empty());
}

#[test]
fn a_folded_reasoning_card_draws_its_rail_triangle_and_indent() {
    let app = transcript_app(vec![reasoning_json(8, false, false)]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let (top, bottom) = state.block_spans[0];
    let left = state.content_x.0;
    let verts = transcript_vertices();
    let text_min = verts
        .iter()
        .filter(|v| (v.col >> 24) == 0xFF)
        .filter(|v| v.pos.y >= top && v.pos.y <= bottom)
        .map(|v| v.pos.x)
        .fold(f32::INFINITY, f32::min);
    assert!(
        (text_min - (left + CARD_GUTTER_DP)).abs() <= 1.5,
        "card text starts at {text_min}, not {}",
        left + CARD_GUTTER_DP
    );
    let dim = packed(card_color(false));
    let (rail, tri) = split_decor(&verts, dim, left);
    assert!(!rail.is_empty(), "no rail drawn");
    let rail_top = rail.iter().map(|v| v.pos.y).fold(f32::INFINITY, f32::min);
    let rail_bottom = rail
        .iter()
        .map(|v| v.pos.y)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(rail_top <= top + 1.0, "rail top {rail_top} vs {top}");
    assert!(
        rail_bottom >= bottom - 1.0,
        "rail bottom {rail_bottom} vs {bottom}"
    );
    assert!(
        rail.iter()
            .all(|v| v.pos.x >= left && v.pos.x <= left + CARD_GUTTER_DP)
    );
    assert_eq!(tri.len(), 3, "the triangle is three vertices");
    assert!(points_right(&tri), "folded triangle: {tri:?}");

    let (x, y) = span_center(&state, 0);
    h.press(&view, &mut state, x, y);
    settle(&mut h, &view, &mut state);
    let verts = transcript_vertices();
    let left = state.content_x.0;
    let (rail, tri) = split_decor(&verts, dim, left);
    let rail_bottom = rail
        .iter()
        .map(|v| v.pos.y)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        rail_bottom >= state.block_spans[0].1 - 1.0,
        "the rail grew to the expanded card"
    );
    assert_eq!(tri.len(), 3);
    assert!(points_down(&tri), "expanded triangle: {tri:?}");
}

#[test]
fn a_streaming_reasoning_card_draws_its_rail_and_triangle_in_the_accent_colour() {
    let app = transcript_app(vec![reasoning_json(7, true, false)]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let left = state.content_x.0;
    let verts = transcript_vertices();
    let accent = packed(card_color(true));
    let dim = packed(card_color(false));
    let (rail, tri) = split_decor(&verts, accent, left);
    assert!(!rail.is_empty(), "no accent rail drawn");
    assert_eq!(tri.len(), 3, "the streaming card's triangle is accent too");
    let (no_rail, no_tri) = split_decor(&verts, dim, left);
    assert!(no_rail.is_empty() && no_tri.is_empty());
}

#[test]
fn a_card_with_nothing_hidden_draws_a_rail_but_no_triangle() {
    let app = transcript_app(vec![reasoning_json(5, false, false)]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let left = state.content_x.0;
    let verts = transcript_vertices();
    let (rail, tri) = split_decor(&verts, packed(card_color(false)), left);
    assert!(!rail.is_empty(), "the rail is always drawn");
    assert!(tri.is_empty(), "no triangle when nothing toggles");
}

#[test]
fn a_long_card_line_wraps_at_the_window_edge() {
    let long = "word ".repeat(200);
    let app = transcript_app(vec![json!({ "Reasoning": {
        "text": long, "live": "", "streaming": false, "clipped": false, "ended": true
    } })]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.wrap = true;
    settle(&mut h, &view, &mut state);
    let line = state.last_line.expect("a line height");
    let (top, bottom) = state.block_spans[0];
    assert!(bottom - top > 2.0 * line, "{} vs {line}", bottom - top);
    let right = state.content_x.1;
    let verts = transcript_vertices();
    let max_x = verts
        .iter()
        .filter(|v| (v.col >> 24) == 0xFF && v.pos.y >= top && v.pos.y <= bottom)
        .map(|v| v.pos.x)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(max_x <= right + 0.5, "overflowed {max_x} past {right}");
    assert!(
        max_x > right - 4.0 * line,
        "stopped at {max_x}, not {right}"
    );
}

#[test]
fn a_tap_with_a_block_selection_clears_it_and_does_not_toggle() {
    let app = transcript_app(vec![
        json!({ "User": "ask" }),
        reasoning_json(8, false, false),
    ]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    state.block_selection = Some(BlockSelection::new(0));
    let (x, y) = span_center(&state, 1);
    h.press(&view, &mut state, x, y);
    settle(&mut h, &view, &mut state);
    assert!(state.block_selection.is_none());
    assert!(state.expanded.is_empty());
}

#[test]
fn a_long_press_on_a_card_selects_it_and_does_not_toggle() {
    let app = transcript_app(vec![
        json!({ "User": "ask" }),
        reasoning_json(8, false, false),
    ]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let (x, y) = span_center(&state, 1);
    h.frame(&view, &mut state, Input::Move(x, y));
    h.frame(&view, &mut state, Input::Down(x, y));
    for _ in 0..45 {
        h.idle(&view, &mut state);
    }
    assert_eq!(state.block_selection, Some(BlockSelection::new(1)));
    assert!(state.expanded.is_empty());
    h.frame(&view, &mut state, Input::Up(x, y));
    h.idle(&view, &mut state);
    assert_eq!(state.block_selection, Some(BlockSelection::new(1)));
    assert!(state.expanded.is_empty());
}

#[test]
fn a_drag_starting_on_a_card_scrolls_and_does_not_toggle() {
    let mut entries = vec![json!({ "User": "top" }), reasoning_json(8, false, false)];
    for i in 0..60 {
        entries.push(json!({ "User": format!("line {i}") }));
    }
    let app = transcript_app(entries);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.scroll_to_end = false;
    settle(&mut h, &view, &mut state);
    let before = state.block_spans[1];
    let (x, y) = span_center(&state, 1);
    let taps = drag(&mut h, &view, &mut state, (x, y), (x, y - 100.0), 10);
    assert!(taps.is_empty(), "{taps:?}");
    for _ in 0..5 {
        h.idle(&view, &mut state);
    }
    assert!(state.expanded.is_empty());
    assert_ne!(state.block_spans[1].0, before.0, "the transcript scrolled");
}

#[test]
fn a_tap_that_stopped_a_fling_does_not_toggle_and_clears_a_selection() {
    for selected in [false, true] {
        let mut entries = vec![json!({ "User": "top" }), reasoning_json(8, false, false)];
        for i in 0..60 {
            entries.push(json!({ "User": format!("line {i}") }));
        }
        let app = transcript_app(entries);
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        h.scroll_to_end = false;
        settle(&mut h, &view, &mut state);
        if selected {
            state.block_selection = Some(BlockSelection::new(1));
        }
        let (x0, y0) = (200.0, 600.0);
        h.frame(&view, &mut state, Input::Move(x0, y0));
        h.frame(&view, &mut state, Input::Down(x0, y0));
        for i in 1..=4 {
            h.frame(&view, &mut state, Input::Move(x0, y0 - 12.0 * i as f32));
        }
        h.frame(&view, &mut state, Input::Up(x0, y0 - 48.0));
        assert!(state.transcript_scroll.is_flinging_y());
        let (x, y) = span_center(&state, 1);
        h.frame(&view, &mut state, Input::Move(x, y));
        let (x, y) = span_center(&state, 1);
        h.frame(&view, &mut state, Input::Down(x, y));
        h.frame(&view, &mut state, Input::Up(x, y));
        h.frame(&view, &mut state, Input::None);
        assert!(state.expanded.is_empty(), "selected {selected}: it toggled");
        if selected {
            assert!(state.block_selection.is_none(), "the selection was cleared");
        }
    }
}

#[test]
fn a_streaming_reasoning_card_is_selectable_and_survives_settling() {
    let text = (0..7)
        .map(|i| format!("think {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut app = paired();
    app.on_client_event(crate::app::fixtures::snapshot(json!({ "entries": [
        { "User": "ask" },
        { "Reasoning": { "text": text, "live": text, "streaming": true,
            "clipped": false, "ended": false } },
    ] })));
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    assert_eq!(state.block_spans.len(), 2);
    let folded = state.block_spans[1].1 - state.block_spans[1].0;

    let (x, y) = span_center(&state, 1);
    h.frame(&view, &mut state, Input::Move(x, y));
    h.frame(&view, &mut state, Input::Down(x, y));
    for _ in 0..45 {
        h.idle(&view, &mut state);
    }
    let selection = state.block_selection.expect("the card is selectable");
    let blocks = crate::select::blocks(view.entries, |_| false, &view.tails, view.github);
    assert_eq!(
        crate::select::copy_text(&blocks, &selection),
        "think 2\nthink 3\nthink 4\nthink 5\nthink 6"
    );
    h.frame(&view, &mut state, Input::Up(x, y));
    h.idle(&view, &mut state);
    assert!(state.block_selection.is_some());

    // The first tap clears the selection; the second expands the card.
    let (x, y) = span_center(&state, 1);
    h.press(&view, &mut state, x, y);
    settle(&mut h, &view, &mut state);
    assert!(state.block_selection.is_none());
    assert!(state.expanded.is_empty());
    let (x, y) = span_center(&state, 1);
    h.press(&view, &mut state, x, y);
    settle(&mut h, &view, &mut state);
    assert!(state.expanded.contains(&("".to_string(), 1)));
    let expanded = state.block_spans[1].1 - state.block_spans[1].0;
    assert!(expanded > folded, "{folded} -> {expanded}");

    // Settling and an assistant entry appended after it keep the card's index and open state.
    app.on_client_event(crate::app::fixtures::event(json!({ "kind": "set", "at": 1,
        "entry": { "Reasoning": { "text": text, "live": "", "streaming": false,
            "clipped": false, "ended": true } } })));
    app.on_client_event(crate::app::fixtures::event(json!({ "kind": "set", "at": 2,
        "entry": { "Assistant": { "text": "done", "streaming": false } } })));
    let view = app.view();
    settle(&mut h, &view, &mut state);
    assert_eq!(state.block_spans.len(), 3);
    assert!(state.expanded.contains(&("".to_string(), 1)));
    let still_expanded = state.block_spans[1].1 - state.block_spans[1].0;
    assert!(still_expanded > folded, "{folded} -> {still_expanded}");
}

#[test]
fn a_tool_card_is_taller_expanded_than_folded() {
    let app = transcript_app(vec![tool_json(8, 8, false)]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let folded = state.block_spans[0].1 - state.block_spans[0].0;
    let (x, y) = span_center(&state, 0);
    h.press(&view, &mut state, x, y);
    settle(&mut h, &view, &mut state);
    assert!(state.expanded.contains(&("".to_string(), 0)));
    let expanded = state.block_spans[0].1 - state.block_spans[0].0;
    assert!(expanded > folded, "{folded} -> {expanded}");
}

fn two_session_app_with_reasoning() -> App {
    use crate::app::fixtures::{binding, session_key, snapshot, up};
    use fontaine_remote::{BindingScope, ControllerEvent};
    let mut app = App::new();
    app.set_bindings(vec![binding(1, BindingScope::Project)]);
    app.on_controller_event(up(5, 1));
    app.on_controller_event(up(6, 1));
    let entries = json!({ "entries": [ { "User": "ask" }, {
        "Reasoning": { "text": "a\nb\nc\nd\ne\nf\ng\nh", "live": "",
            "streaming": false, "clipped": false, "ended": true } } ] });
    for seed in [5, 6] {
        app.on_controller_event(ControllerEvent::Session(
            session_key(seed),
            snapshot(entries.clone()),
        ));
    }
    app
}

#[test]
fn open_state_does_not_leak_across_sessions() {
    use crate::app::fixtures::session_key;
    let mut app = two_session_app_with_reasoning();
    app.open_session(session_key(5));
    let mut h = Harness::new();
    let mut state = UiState::default();
    let folded;
    {
        let view = app.view();
        settle(&mut h, &view, &mut state);
        folded = state.block_spans[1].1 - state.block_spans[1].0;
        let (x, y) = span_center(&state, 1);
        h.press(&view, &mut state, x, y);
        settle(&mut h, &view, &mut state);
        assert!(state.expanded.contains(&("".to_string(), 1)));
    }
    app.open_session(session_key(6));
    let view = app.view();
    settle(&mut h, &view, &mut state);
    assert!(state.expanded.is_empty(), "the card leaked across sessions");
    let height = state.block_spans[1].1 - state.block_spans[1].0;
    assert!((height - folded).abs() < 1.0, "{height} vs {folded}");
}

#[test]
fn a_truncation_folds_an_open_card() {
    let mut app = transcript_app(vec![
        json!({ "User": "ask" }),
        reasoning_json(8, false, false),
    ]);
    let mut h = Harness::new();
    let mut state = UiState::default();
    {
        let view = app.view();
        settle(&mut h, &view, &mut state);
        let (x, y) = span_center(&state, 1);
        h.press(&view, &mut state, x, y);
        settle(&mut h, &view, &mut state);
        assert!(state.expanded.contains(&("".to_string(), 1)));
    }
    app.on_client_event(crate::app::fixtures::event(
        json!({ "kind": "truncate", "len": 2 }),
    ));
    let view = app.view();
    settle(&mut h, &view, &mut state);
    assert!(state.expanded.is_empty(), "a truncation folds open cards");
    assert_eq!(state.block_spans.len(), 2);
}

#[test]
fn a_pending_job_output_draws_the_subagent_tail_inside_its_block() {
    let call = json!({ "Tool": { "tool": "job_output", "summary": "one", "call": "one",
        "status": "Pending", "output": null } });
    let build = |agent_lines: &[&str]| {
        let entries: Vec<_> = agent_lines.iter().map(|l| json!({ "User": l })).collect();
        let mut app = paired();
        app.on_client_event(crate::app::fixtures::snapshot(json!({
            "entries": [call.clone()],
            "agent_entries": { "a1": entries },
            "status": { "mode": "manual", "agents": [
                { "id": null, "name": "main" },
                { "id": "a1", "name": "one", "status": "running" },
            ]},
        })));
        app
    };
    let height = |app: &App| {
        let view = app.view();
        let mut h = Harness::new();
        let mut state = UiState::default();
        settle(&mut h, &view, &mut state);
        let span = state.block_spans[0];
        span.1 - span.0
    };
    assert!(height(&build(&["a", "b", "c"])) > height(&build(&[])));
}

fn wide_lines(rows: usize, chars: usize) -> App {
    let mut app = paired();
    let entries: Vec<_> = (0..rows)
        .map(|_| json!({ "User": "x".repeat(chars) }))
        .collect();
    app.on_client_event(crate::app::fixtures::snapshot(
        json!({ "entries": entries }),
    ));
    app
}

#[test]
fn wrapped_lines_take_several_rows_and_leave_no_sideways_scroll() {
    let app = wide_session(300);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let unwrapped = state.block_spans[0].1 - state.block_spans[0].0;
    let bar_rect = state.transcript_rect().expect("the transcript was drawn");

    h.wrap = true;
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let wrapped = state.block_spans[0].1 - state.block_spans[0].0;
    assert!(wrapped > unwrapped * 3.0, "{unwrapped} -> {wrapped}");
    let rect = state.transcript_rect().expect("the transcript was drawn");
    assert!(rect.h > bar_rect.h, "{bar_rect:?} -> {rect:?}");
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
fn turning_wrap_on_while_scrolled_sideways_resets_the_sideways_scroll() {
    let mut app = paired();
    app.on_client_event(crate::app::fixtures::snapshot(json!({ "entries": [
        { "User": "x".repeat(300) },
        { "Reasoning": { "text": "t", "live": "", "streaming": false, "clipped": false, "ended": true } },
    ] })));
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    drag(
        &mut h,
        &view,
        &mut state,
        (350.0, 400.0),
        (100.0, 400.0),
        10,
    );
    // Past the fling, which would override the reset.
    for _ in 0..120 {
        h.idle(&view, &mut state);
    }
    assert!(state.spans_scroll_x > 0.0);
    h.wrap = true;
    settle(&mut h, &view, &mut state);
    assert_eq!(state.spans_scroll_x, 0.0);
}

#[test]
fn switching_wrap_at_the_top_leaves_the_first_block_where_it_was() {
    let app = wide_lines(3, 300);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.scroll_to_end = false;
    settle(&mut h, &view, &mut state);
    let top = state.block_spans[0].0;
    h.wrap = true;
    settle(&mut h, &view, &mut state);
    assert_eq!(state.block_spans[0].0, top);
    h.wrap = false;
    settle(&mut h, &view, &mut state);
    assert_eq!(state.block_spans[0].0, top);
}

#[test]
fn switching_wrap_keeps_the_point_at_the_top_of_the_view_in_place() {
    let app = wide_lines(150, 300);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.scroll_to_end = false;
    settle(&mut h, &view, &mut state);
    // The first readable row, which the transcript anchors on: below the status pill's gap.
    let readable_top = rect_of("pill").bottom();
    for _ in 0..3 {
        drag(
            &mut h,
            &view,
            &mut state,
            (200.0, 700.0),
            (200.0, 100.0),
            10,
        );
    }
    for _ in 0..120 {
        h.idle(&view, &mut state);
    }
    for wrap in [true, false] {
        let (at, fraction) =
            zoom::anchor(&state.block_spans, readable_top).expect("blocks are drawn");
        assert!(at > 0, "the view is scrolled away from the top");
        h.wrap = wrap;
        settle(&mut h, &view, &mut state);
        let (top, bottom) = state.block_spans[at];
        let point = top + fraction * (bottom - top);
        assert!(
            (point - readable_top).abs() <= 2.0,
            "wrap {wrap}: the point is at {point}, not {readable_top}"
        );
    }
}

#[test]
fn a_block_selection_survives_a_wrap_switch() {
    let app = wide_lines(5, 300);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    state.block_selection = Some(BlockSelection::new(1));
    h.wrap = true;
    settle(&mut h, &view, &mut state);
    assert_eq!(state.block_selection, Some(BlockSelection::new(1)));
    assert_eq!(state.block_spans.len(), 5);
    h.wrap = false;
    settle(&mut h, &view, &mut state);
    assert_eq!(state.block_selection, Some(BlockSelection::new(1)));
}

#[test]
fn the_drawer_shows_the_wrap_state_and_a_tap_asks_for_a_toggle() {
    let app = paired();
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.open_drawer(&view, &mut state);
    assert!(drawn("wrap-off"));
    assert!(!drawn("wrap-on"));
    assert_eq!(h.tap(&view, &mut state, "wrap-off"), [Tap::ToggleWrap]);
    assert_eq!(state.chrome, Chrome::Drawer);

    h.wrap = true;
    ITEM_RECTS.with(|rects| rects.borrow_mut().clear());
    settle(&mut h, &view, &mut state);
    assert!(drawn("wrap-on"));
    assert!(!drawn("wrap-off"));
    assert_eq!(h.tap(&view, &mut state, "wrap-on"), [Tap::ToggleWrap]);
    assert_eq!(state.chrome, Chrome::Drawer);
}

#[test]
fn every_text_class_has_a_glyph() {
    let mut h = Harness::new();
    h.with_ui(|ui| {
        let font = ui.font_ptr();
        let size = ui.font_size();
        for c in [
            '\u{2500}',  // box drawing
            '\u{2588}',  // block
            '\u{2192}',  // arrow
            '\u{221A}',  // sqrt
            '\u{2211}',  // sum
            '\u{03B1}',  // Greek
            '\u{0416}',  // Cyrillic
            '\u{65E5}',  // CJK, from the fixture
            '\u{2801}',  // braille
            '\u{2713}',  // check mark
            '\u{0301}',  // combining acute
            '\u{200D}',  // zero-width joiner
            '\u{1F680}', // rocket
            '\u{1F44D}', // thumbs up
        ] {
            assert!(font.has_glyph(size, c), "no glyph for U+{:04X}", c as u32);
        }
        assert!(
            !font.has_glyph(size, '\u{10FFFE}'),
            "U+10FFFE must stay on the ? fallback"
        );
    });
}

#[test]
fn the_chain_is_the_shipped_one() {
    let h = Harness::new();
    assert_eq!(
        h.fonts,
        [
            "DejaVuSansMono.ttf",
            "DejaVuSans.ttf",
            "cjk.otf",
            "NotoEmoji.ttf"
        ]
    );
}

#[test]
fn the_device_chain_skips_the_missing_system_files() {
    let _guard = CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the guard makes this the only live context; it is destroyed on this thread below.
    let installed = unsafe {
        let context = sys::igCreateContext(std::ptr::null_mut());
        let installed = super::imgui::install_fonts(&super::fonts::chain());
        sys::igDestroyContext(context);
        installed
    };
    assert_eq!(
        installed,
        ["DejaVuSansMono.ttf", "DejaVuSans.ttf", "NotoEmoji.ttf"]
    );
    assert!(installed.iter().all(|name| !name.starts_with("system:")));
}

#[test]
fn wider_faces_measure_wider_and_only_unmapped_text_falls_back() {
    let mut h = Harness::new();
    h.with_ui(|ui| {
        let font = ui.font_ptr();
        let size = ui.font_size();
        let width = |text: &str| {
            let body = cstr(text);
            font.calc_text_size(size, &body, 0, body.to_bytes().len()).x
        };
        let mono = width("a");
        let cjk = width("\u{65E5}");
        let emoji = width("\u{1F680}");
        assert!(cjk > mono, "CJK {cjk} is not wider than mono {mono}");
        assert!(emoji > mono, "emoji {emoji} is not wider than mono {mono}");
        assert_eq!(width("\u{10FFFE}"), width("?"));
    });
}

#[test]
fn a_cjk_run_wraps_inside_itself_without_overflow() {
    let mut h = Harness::new();
    let text = "\u{65E5}\u{672C}\u{8A9E}\u{4E2D}\u{6587}\u{D55C}\u{65E5}\u{672C}\u{8A9E}";
    let body = cstr(text);
    let len = body.to_bytes().len();
    let wrap = 60.0;
    h.with_ui(|ui| {
        let font = ui.font_ptr();
        let size = ui.font_size();
        let mut lines = Vec::new();
        let mut s = 0;
        while s < len {
            let end = font.calc_word_wrap_position(size, &body, s, len, wrap);
            assert!(end > s, "empty or stuck line at {s}");
            let width = font.calc_text_size(size, &body, s, end).x;
            assert!(width <= wrap + 0.5, "line {s}..{end} is {width} wide");
            lines.push((s, end));
            let next = ui.word_wrap_next_line_start(&body, end, len);
            s = if next > end { next } else { end };
        }
        assert!(lines.len() > 1, "the line did not wrap: {lines:?}");
    });
}

#[test]
fn a_cjk_field_wraps_without_splitting_a_character() {
    let app = paired();
    let view = app.view();
    let mut h = Harness::new();
    let mut state = composing();
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    let bare = state.composer_h;
    h.field.insert(&"日本語中文한국어".repeat(12));
    h.idle(&view, &mut state);
    h.idle(&view, &mut state);
    assert!(
        state.composer_h > bare,
        "the CJK field did not grow: {} vs {bare}",
        state.composer_h
    );
}

fn assistant_json(text: &str) -> serde_json::Value {
    json!({ "Assistant": { "text": text, "streaming": false } })
}

fn center_of(rect: Rect) -> (f32, f32) {
    (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
}

fn folded_reasoning_with_url() -> serde_json::Value {
    json!({ "Reasoning": {
        "text": "see https://a.io/x\nrow 1\nrow 2\nrow 3\nrow 4\nrow 5",
        "live": "", "streaming": false, "clipped": false, "ended": true
    } })
}

#[test]
fn a_tap_on_a_transcript_link_opens_it_and_a_tap_away_does_not() {
    let app = transcript_app(vec![
        json!({ "User": "ask" }),
        assistant_json("read https://a.io/x and [docs](https://b.io/y) now"),
    ]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let links = state.link_spans.clone();
    assert_eq!(links.len(), 2);
    for (link, expected) in [(&links[0], "https://a.io/x"), (&links[1], "https://b.io/y")] {
        assert_eq!(link.url, expected);
        assert!(link.rect.w > 0.0 && link.rect.h > 0.0, "{link:?}");
        let (top, bottom) = state.block_spans[1];
        assert!(
            link.rect.y >= top - 1.0 && link.rect.bottom() <= bottom + 1.0,
            "{link:?} out of {top}..{bottom}"
        );
        let (x, y) = center_of(link.rect);
        assert_eq!(
            h.press(&view, &mut state, x, y),
            [Tap::OpenLink(expected.into())]
        );
        settle(&mut h, &view, &mut state);
    }
    let link = state.link_spans[0].clone();
    let x = state.content_x.0 + 5.0;
    let y = link.rect.y + link.rect.h * 0.5;
    let taps = h.press(&view, &mut state, x, y);
    assert!(
        !taps.iter().any(|tap| matches!(tap, Tap::OpenLink(_))),
        "{taps:?}"
    );
}

#[test]
fn a_wrapped_link_keeps_its_boxes_inside_the_content_and_its_lower_box_taps() {
    let url = format!("https://a.io/{}", "x".repeat(80));
    let app = transcript_app(vec![assistant_json(&format!("see {url} now"))]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.wrap = true;
    settle(&mut h, &view, &mut state);
    let links = state.link_spans.clone();
    assert!(links.len() > 1, "the link did not wrap: {links:?}");
    let (left, right) = state.content_x;
    for link in &links {
        assert_eq!(link.url, url);
        assert!(
            link.rect.x >= left - 0.5 && link.rect.right() <= right + 0.5,
            "{link:?} outside {left}..{right}"
        );
    }
    let lower = links.last().expect("a lower box").clone();
    assert!(lower.rect.y > links[0].rect.y);
    let (x, y) = center_of(lower.rect);
    assert_eq!(h.press(&view, &mut state, x, y), [Tap::OpenLink(url)]);
}

#[test]
fn a_tap_on_a_link_in_a_folding_card_opens_it_instead_of_folding() {
    let app = transcript_app(vec![json!({ "User": "ask" }), folded_reasoning_with_url()]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let link = state.link_spans[0].clone();
    assert_eq!(link.url, "https://a.io/x");
    let (x, y) = center_of(link.rect);
    assert_eq!(
        h.press(&view, &mut state, x, y),
        [Tap::OpenLink("https://a.io/x".into())]
    );
    assert!(state.expanded.is_empty());

    let line = state.last_line.expect("a line height");
    let x = state.content_x.0 + 4.0;
    let y = state.block_spans[1].1 - line * 0.5;
    let taps = h.press(&view, &mut state, x, y);
    assert!(taps.is_empty(), "{taps:?}");
    assert!(state.expanded.contains(&(String::new(), 1)));
}

#[test]
fn a_tap_on_a_link_with_a_block_selection_clears_it_without_opening() {
    let app = transcript_app(vec![assistant_json("see https://a.io/x")]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    state.block_selection = Some(BlockSelection::new(0));
    let link = state.link_spans[0].clone();
    let (x, y) = center_of(link.rect);
    let taps = h.press(&view, &mut state, x, y);
    assert!(state.block_selection.is_none());
    assert!(
        !taps.iter().any(|tap| matches!(tap, Tap::OpenLink(_))),
        "{taps:?}"
    );
}

#[test]
fn a_long_press_on_a_link_selects_its_block_without_opening_it() {
    let app = transcript_app(vec![assistant_json("see https://a.io/x")]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let link = state.link_spans[0].clone();
    let (x, y) = center_of(link.rect);
    let mut taps = h.frame(&view, &mut state, Input::Move(x, y));
    taps.extend(h.frame(&view, &mut state, Input::Down(x, y)));
    for _ in 0..45 {
        taps.extend(h.frame(&view, &mut state, Input::None));
    }
    assert_eq!(state.block_selection, Some(BlockSelection::new(0)));
    taps.extend(h.frame(&view, &mut state, Input::Up(x, y)));
    taps.extend(h.frame(&view, &mut state, Input::None));
    assert_eq!(state.block_selection, Some(BlockSelection::new(0)));
    assert!(
        !taps.iter().any(|tap| matches!(tap, Tap::OpenLink(_))),
        "{taps:?}"
    );
}

#[test]
fn a_drag_from_a_link_scrolls_and_does_not_open_it() {
    let mut entries = vec![assistant_json("see https://a.io/x")];
    for i in 0..60 {
        entries.push(json!({ "User": format!("line {i}") }));
    }
    let app = transcript_app(entries);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.scroll_to_end = false;
    settle(&mut h, &view, &mut state);
    let before = state.block_spans[0];
    let link = state.link_spans[0].clone();
    let (x, y) = center_of(link.rect);
    let taps = drag(&mut h, &view, &mut state, (x, y), (x, y - 100.0), 10);
    assert!(
        !taps.iter().any(|tap| matches!(tap, Tap::OpenLink(_))),
        "{taps:?}"
    );
    for _ in 0..5 {
        h.idle(&view, &mut state);
    }
    assert_ne!(state.block_spans[0].0, before.0, "the transcript scrolled");
}

#[test]
fn a_tap_on_a_link_that_stops_a_fling_does_not_open_it() {
    let mut entries: Vec<serde_json::Value> = (0..8)
        .map(|i| json!({ "User": format!("top {i}") }))
        .collect();
    entries.push(folded_reasoning_with_url());
    for i in 0..60 {
        entries.push(json!({ "User": format!("line {i}") }));
    }
    let app = transcript_app(entries);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    h.scroll_to_end = false;
    settle(&mut h, &view, &mut state);
    let (x0, y0) = (200.0, 600.0);
    h.frame(&view, &mut state, Input::Move(x0, y0));
    h.frame(&view, &mut state, Input::Down(x0, y0));
    for i in 1..=4 {
        h.frame(&view, &mut state, Input::Move(x0, y0 - 12.0 * i as f32));
    }
    h.frame(&view, &mut state, Input::Up(x0, y0 - 48.0));
    assert!(state.transcript_scroll.is_flinging_y());
    // Let one fling frame pass, then aim at the link near the top of its box so the next
    // frame's scroll keeps it under the finger.
    let link = state.link_spans[0].clone();
    let (mut x, mut y) = center_of(link.rect);
    h.frame(&view, &mut state, Input::Move(x, y));
    let link = state.link_spans[0].clone();
    x = link.rect.x + link.rect.w * 0.5;
    y = link.rect.y + 2.0;
    let mut taps = h.frame(&view, &mut state, Input::Down(x, y));
    assert!(state.swallow_tap, "the press did not stop the fling");
    assert!(
        state.link_spans.iter().any(|span| {
            x >= span.rect.x
                && x <= span.rect.right()
                && y >= span.rect.y
                && y <= span.rect.bottom()
        }),
        "the link moved off the tap"
    );
    taps.extend(h.frame(&view, &mut state, Input::Up(x, y)));
    taps.extend(h.frame(&view, &mut state, Input::None));
    assert!(state.expanded.is_empty());
    assert!(
        !taps.iter().any(|tap| matches!(tap, Tap::OpenLink(_))),
        "{taps:?}"
    );
}

#[test]
fn a_link_run_is_drawn_in_the_link_colour_and_underlined() {
    let app = transcript_app(vec![assistant_json("see https://a.io/x now")]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let link = state.link_spans[0].clone();
    let color = packed(LINK);
    let verts: Vec<_> = transcript_vertices()
        .into_iter()
        .filter(|v| v.col == color)
        .filter(|v| {
            v.pos.x >= link.rect.x - 0.5
                && v.pos.x <= link.rect.right() + 0.5
                && v.pos.y >= link.rect.y - 0.5
                && v.pos.y <= link.rect.bottom() + 0.5
        })
        .collect();
    assert!(!verts.is_empty(), "no link-coloured vertices");
    assert!(
        verts
            .iter()
            .any(|v| { v.pos.x > link.rect.x + 1.0 && v.pos.x < link.rect.right() - 1.0 }),
        "no link glyph vertices inside the box: {verts:?}"
    );
    let y = link.rect.bottom() - 1.0;
    let left_ys: Vec<f32> = verts
        .iter()
        .filter(|v| (v.pos.x - link.rect.x).abs() <= 0.5 && (v.pos.y - y).abs() <= 2.0)
        .map(|v| v.pos.y)
        .collect();
    let right_ys: Vec<f32> = verts
        .iter()
        .filter(|v| (v.pos.x - link.rect.right()).abs() <= 0.5 && (v.pos.y - y).abs() <= 2.0)
        .map(|v| v.pos.y)
        .collect();
    assert!(
        left_ys
            .iter()
            .any(|a| right_ys.iter().any(|b| (a - b).abs() < 0.01)),
        "no underline across the box: left {left_ys:?}, right {right_ys:?}"
    );
}

#[test]
fn a_part_with_a_non_web_scheme_records_no_link_box() {
    let app = transcript_app(vec![assistant_json(
        "see [x](javascript:alert) and [y](file:///etc/passwd) and [z](fontaine://pair/q)",
    )]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    assert!(state.link_spans.is_empty(), "{:?}", state.link_spans);
}

#[test]
fn the_transcript_has_no_link_boxes_without_links() {
    let app = transcript_app(vec![json!({ "User": "just text" })]);
    let view = app.view();
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    assert!(state.link_spans.is_empty(), "{:?}", state.link_spans);
}

#[test]
fn an_issue_reference_links_when_the_snapshot_names_the_repository() {
    let url = "https://github.com/acme/proj/issues/1106";
    let mut with = paired();
    with.on_client_event(crate::app::fixtures::snapshot(json!({
        "entries": [{ "User": "ask" }, assistant_json("see #1106")],
        "github": "acme/proj",
    })));
    let view = with.view();
    assert_eq!(view.github, Some(("acme", "proj")));
    let mut h = Harness::new();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    let links = state.link_spans.clone();
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(links[0].url, url);
    let (x, y) = center_of(links[0].rect);
    assert_eq!(
        h.press(&view, &mut state, x, y),
        [Tap::OpenLink(url.into())]
    );

    let without = transcript_app(vec![json!({ "User": "ask" }), assistant_json("see #1106")]);
    let view = without.view();
    let mut state = UiState::default();
    settle(&mut h, &view, &mut state);
    assert!(state.link_spans.is_empty(), "{:?}", state.link_spans);
}
