//! The safe layer over `dear-imgui-sys`. A [`Ui`] proves that a frame is open, so each wrapped
//! call needs no argument but its own, and every push or begin that must be paired is a guard
//! that undoes itself on drop. Nothing here hands out a pointer.

use std::ffi::{CStr, CString};
use std::marker::PhantomData;
use std::path::Path;

use dear_imgui_sys as sys;

use super::Face;

/// The base font size the atlas is built at; `apply_style` sets `FontSizeBase` to the same.
const FONT_SIZE_BASE: f32 = 18.0;

pub(super) type Vec2 = sys::ImVec2_c;

pub(super) fn v2(x: f32, y: f32) -> Vec2 {
    Vec2 { x, y }
}

fn vec4(color: [f32; 4]) -> sys::ImVec4_c {
    sys::ImVec4_c {
        x: color[0],
        y: color[1],
        z: color[2],
        w: color[3],
    }
}

/// NUL bytes cannot cross the C boundary, so they are dropped rather than ending the string early.
pub(super) fn cstr(text: &str) -> CString {
    CString::new(text.replace('\0', "")).expect("NUL bytes were removed")
}

/// Sets the app's look on the current context, scaled by `scale`.
///
/// # Safety
///
/// A context must be current and no frame open.
pub(crate) unsafe fn apply_style(scale: f32) {
    // SAFETY: the caller vouches for a current context with no frame open, so its style is not
    // being read.
    unsafe {
        let style = sys::igGetStyle();
        sys::igStyleColorsDark(style);
        let color = |r: f32, g: f32, b: f32| sys::ImVec4_c {
            x: r,
            y: g,
            z: b,
            w: 1.0,
        };
        (*style).FontSizeBase = FONT_SIZE_BASE;
        (*style).FrameRounding = 8.0;
        (*style).FramePadding = sys::ImVec2_c { x: 14.0, y: 12.0 };
        (*style).ItemSpacing = sys::ImVec2_c { x: 10.0, y: 12.0 };
        (*style).FrameBorderSize = 1.0;
        (*style).ScrollbarSize = 14.0;
        let colors = &mut (*style).Colors;
        colors[sys::ImGuiCol_Border as usize] = color(0.42, 0.45, 0.52);
        colors[sys::ImGuiCol_Button as usize] = color(0.17, 0.42, 0.82);
        colors[sys::ImGuiCol_ButtonHovered as usize] = color(0.23, 0.50, 0.92);
        colors[sys::ImGuiCol_ButtonActive as usize] = color(0.13, 0.34, 0.70);
        sys::ImGuiStyle_ScaleAllSizes(style, scale);
        (*style).FontScaleDpi = scale;
    }
}

/// Adds `faces` to the current context's atlas: the first as the font, the rest merged.
/// Returns, by name, only the faces ImGui accepted (non-null `AddFont*` return), for the
/// caller to log; a system file that is missing or cannot be loaded is skipped.
///
/// # Safety
/// A context must be current and no frame open.
pub(crate) unsafe fn install_fonts(faces: &[Face]) -> Vec<String> {
    // SAFETY: the caller vouches for a current context with no frame open.
    let io = unsafe { sys::igGetIO_Nil() };
    // SAFETY: the IO struct of a current context always has a font atlas.
    let atlas = unsafe { (*io).Fonts };
    let mut added = Vec::new();
    for (at, face) in faces.iter().enumerate() {
        let merge = at > 0;
        let size = if merge { 0.0 } else { FONT_SIZE_BASE };
        let (font, name) = match face {
            Face::Embedded { name, bytes } => {
                // SAFETY: the config is made and destroyed here; ImGui copies it into the atlas.
                // The bytes are `'static`, so the atlas must not free them.
                unsafe {
                    let cfg = sys::ImFontConfig_ImFontConfig();
                    (*cfg).FontDataOwnedByAtlas = false;
                    (*cfg).MergeMode = merge;
                    let len = i32::try_from(bytes.len()).expect("a bundled font fits in an i32");
                    let font = sys::ImFontAtlas_AddFontFromMemoryTTF(
                        atlas,
                        bytes.as_ptr().cast_mut().cast(),
                        len,
                        size,
                        cfg,
                        std::ptr::null(),
                    );
                    sys::ImFontConfig_destroy(cfg);
                    (font, (*name).to_string())
                }
            }
            Face::System { path, index } => {
                if !Path::new(path).is_file() {
                    continue;
                }
                let path_c = cstr(path);
                // SAFETY: the config and the C string are made and destroyed here; ImGui copies
                // the config into the atlas. Error recovery is lowered to logging so an
                // unreadable file or a missing ttc face is skipped instead of aborting.
                unsafe {
                    let cfg = sys::ImFontConfig_ImFontConfig();
                    (*cfg).MergeMode = merge;
                    (*cfg).FontNo = *index;
                    (*cfg).Flags |= sys::ImFontFlags_NoLoadError;
                    let assert = (*io).ConfigErrorRecoveryEnableAssert;
                    (*io).ConfigErrorRecoveryEnableAssert = false;
                    let font = sys::ImFontAtlas_AddFontFromFileTTF(
                        atlas,
                        path_c.as_ptr(),
                        size,
                        cfg,
                        std::ptr::null(),
                    );
                    (*io).ConfigErrorRecoveryEnableAssert = assert;
                    sys::ImFontConfig_destroy(cfg);
                    (font, format!("system:{path}#{index}"))
                }
            }
        };
        if !font.is_null() {
            added.push(name);
        }
    }
    added
}

/// Window, child and hover flags, so callers never name `sys`.
pub(super) mod flag {
    use super::sys;

    pub const NO_TITLE_BAR: i32 = sys::ImGuiWindowFlags_NoTitleBar;
    pub const NO_RESIZE: i32 = sys::ImGuiWindowFlags_NoResize;
    pub const NO_MOVE: i32 = sys::ImGuiWindowFlags_NoMove;
    pub const NO_COLLAPSE: i32 = sys::ImGuiWindowFlags_NoCollapse;
    pub const NO_SAVED_SETTINGS: i32 = sys::ImGuiWindowFlags_NoSavedSettings;
    pub const NO_SCROLLBAR: i32 = sys::ImGuiWindowFlags_NoScrollbar;
    pub const NO_SCROLL_WITH_MOUSE: i32 = sys::ImGuiWindowFlags_NoScrollWithMouse;
    pub const ALWAYS_AUTO_RESIZE: i32 = sys::ImGuiWindowFlags_AlwaysAutoResize;
    pub const NO_BRING_TO_FRONT_ON_FOCUS: i32 = sys::ImGuiWindowFlags_NoBringToFrontOnFocus;
    pub const NO_BACKGROUND: i32 = sys::ImGuiWindowFlags_NoBackground;
    pub const NO_INPUTS: i32 = sys::ImGuiWindowFlags_NoInputs;
    pub const HORIZONTAL_SCROLLBAR: i32 = sys::ImGuiWindowFlags_HorizontalScrollbar;

    pub const CHILD_BORDERS: i32 = sys::ImGuiChildFlags_Borders;
    pub const CHILD_AUTO_RESIZE_Y: i32 = sys::ImGuiChildFlags_AutoResizeY;
    pub const CHILD_FRAME_STYLE: i32 = sys::ImGuiChildFlags_FrameStyle;

    pub const SELECTABLE_NO_AUTO_CLOSE_POPUPS: i32 = sys::ImGuiSelectableFlags_NoAutoClosePopups;

    pub const HOVER_CHILD_WINDOWS: i32 = sys::ImGuiHoveredFlags_ChildWindows;
    pub const HOVER_NO_POPUP_HIERARCHY: i32 = sys::ImGuiHoveredFlags_NoPopupHierarchy;
    pub const HOVER_ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM: i32 =
        sys::ImGuiHoveredFlags_AllowWhenBlockedByActiveItem;
}

/// The style colors the UI pushes.
#[derive(Clone, Copy)]
pub(super) enum Col {
    Text,
    Button,
    ButtonHovered,
    ButtonActive,
    ModalWindowDimBg,
}

impl Col {
    fn raw(self) -> i32 {
        match self {
            Col::Text => sys::ImGuiCol_Text,
            Col::Button => sys::ImGuiCol_Button,
            Col::ButtonHovered => sys::ImGuiCol_ButtonHovered,
            Col::ButtonActive => sys::ImGuiCol_ButtonActive,
            Col::ModalWindowDimBg => sys::ImGuiCol_ModalWindowDimBg,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum VarVec2 {
    WindowPadding,
    FramePadding,
}

#[derive(Clone, Copy)]
pub(super) enum VarFloat {
    FrameRounding,
}

/// Proof that a frame is open on this thread: it exists only between `igNewFrame` and
/// `igRender`. Every guard and wrapper borrows it, so none outlives the frame it was made in.
/// Not `Send` or `Sync`, since ImGui's state belongs to one thread.
pub(super) struct Ui<'f> {
    _frame: PhantomData<(&'f (), *const ())>,
}

impl<'f> Ui<'f> {
    /// # Safety
    ///
    /// The caller is between `igNewFrame` and `igRender` on the thread that owns the current
    /// context, and stays so for the lifetime of the token.
    pub(super) unsafe fn assume_frame_open() -> Ui<'f> {
        Ui {
            _frame: PhantomData,
        }
    }
}

macro_rules! guard {
    ($(#[$doc:meta])* $name:ident { $($field:ident: $ty:ty),* }, |$self_:ident| $undo:expr) => {
        $(#[$doc])*
        #[must_use = "the push is undone when this is dropped"]
        pub(super) struct $name<'ui> {
            $($field: $ty,)*
            _ui: PhantomData<(&'ui (), *const ())>,
        }

        impl Drop for $name<'_> {
            fn drop(&mut self) {
                let $self_ = &*self;
                // SAFETY: the guard borrows the `Ui`, so the frame is still open, and it was
                // created by the push this balances.
                unsafe { $undo };
            }
        }
    };
}

guard!(
    /// Pops the style colors it pushed.
    StyleColor { count: i32 },
    |g| sys::igPopStyleColor(g.count)
);
guard!(
    /// Pops the style var it pushed.
    StyleVar {},
    |_g| sys::igPopStyleVar(1)
);
guard!(
    /// Pops the font it pushed.
    FontToken {},
    |_g| sys::igPopFont()
);
guard!(
    /// Pops the wrap position it pushed.
    WrapToken {},
    |_g| sys::igPopTextWrapPos()
);
guard!(
    /// Pops the clip rect it pushed.
    ClipToken {},
    |_g| sys::igPopClipRect()
);
guard!(
    /// Ends the disabled section it began.
    DisabledToken {},
    |_g| sys::igEndDisabled()
);
guard!(
    /// Ends the popup whose begin returned true.
    PopupToken {},
    |_g| sys::igEndPopup()
);
guard!(
    /// Ends the combo whose begin returned true.
    ComboToken {},
    |_g| sys::igEndCombo()
);
guard!(
    /// Pops the indent it pushed.
    IndentToken { width: f32 },
    |g| sys::igUnindent(g.width)
);

/// A window begun with `igBegin`, which wants its end whether or not the window is visible.
#[must_use = "the window ends when this is dropped"]
pub(super) struct Window<'ui> {
    // Only tests inspect it; production ends the window the same way either way.
    #[cfg(test)]
    visible: bool,
    _ui: PhantomData<(&'ui (), *const ())>,
}

impl Window<'_> {
    #[cfg(test)]
    pub(super) fn visible(&self) -> bool {
        self.visible
    }
}

impl Drop for Window<'_> {
    fn drop(&mut self) {
        // SAFETY: the guard borrows the `Ui`, so the frame is open; `igEnd` balances the `igBegin`
        // that made this, which requires it even when the window is hidden.
        unsafe { sys::igEnd() };
    }
}

/// A child begun with `igBeginChild_Str`, which also wants its end whether or not it is visible.
#[must_use = "the child ends when this is dropped"]
pub(super) struct Child<'ui> {
    visible: bool,
    _ui: PhantomData<(&'ui (), *const ())>,
}

impl Child<'_> {
    pub(super) fn visible(&self) -> bool {
        self.visible
    }
}

impl Drop for Child<'_> {
    fn drop(&mut self) {
        // SAFETY: the guard borrows the `Ui`, so the frame is open; `igEndChild` balances the
        // `igBeginChild_Str` that made this, which requires it even when the child is hidden.
        unsafe { sys::igEndChild() };
    }
}

/// Style values copied out at one moment.
#[derive(Clone, Copy)]
pub(super) struct Style {
    frame_padding: (f32, f32),
    item_spacing: (f32, f32),
    window_padding: (f32, f32),
    frame_border_size: f32,
    scrollbar_size: f32,
    font_size_base: f32,
}

impl Style {
    pub(super) fn frame_padding(&self) -> (f32, f32) {
        self.frame_padding
    }

    pub(super) fn item_spacing(&self) -> (f32, f32) {
        self.item_spacing
    }

    pub(super) fn window_padding(&self) -> (f32, f32) {
        self.window_padding
    }

    pub(super) fn frame_border_size(&self) -> f32 {
        self.frame_border_size
    }

    pub(super) fn scrollbar_size(&self) -> f32 {
        self.scrollbar_size
    }
}

/// Input values copied out at one moment.
#[derive(Clone, Copy)]
pub(super) struct Io {
    mouse_clicked_pos: [Vec2; 5],
    mouse_down_duration: [f32; 5],
    mouse_down_duration_prev: [f32; 5],
    mouse_drag_threshold: f32,
    delta_time: f32,
}

impl Io {
    pub(super) fn mouse_clicked_pos(&self, button: usize) -> Vec2 {
        self.mouse_clicked_pos[button]
    }

    pub(super) fn mouse_down_duration(&self, button: usize) -> f32 {
        self.mouse_down_duration[button]
    }

    pub(super) fn mouse_down_duration_prev(&self, button: usize) -> f32 {
        self.mouse_down_duration_prev[button]
    }

    pub(super) fn mouse_drag_threshold(&self) -> f32 {
        self.mouse_drag_threshold
    }

    pub(super) fn delta_time(&self) -> f32 {
        self.delta_time
    }
}

/// The font of the current window, valid for the frame it was read in.
#[derive(Clone, Copy)]
pub(super) struct FontPtr<'ui> {
    raw: *mut sys::ImFont,
    _ui: PhantomData<&'ui ()>,
}

impl FontPtr<'_> {
    /// The offset in `text` where a line wrapped at `wrap` ends, for the part from `from` to `to`.
    pub(super) fn calc_word_wrap_position(
        &self,
        size: f32,
        text: &CStr,
        from: usize,
        to: usize,
        wrap: f32,
    ) -> usize {
        let (begin, end) = bounds(text, from, to);
        // SAFETY: the font belongs to the current context, which the guard's `Ui` keeps open;
        // both pointers lie within `text`, checked by `bounds`.
        let found = unsafe { sys::ImFont_CalcWordWrapPosition(self.raw, size, begin, end, wrap) };
        offset_of(text, found)
    }

    /// The unrounded size of the part of `text` from `from` to `to`, on one line.
    pub(super) fn calc_text_size(&self, size: f32, text: &CStr, from: usize, to: usize) -> Vec2 {
        let (begin, end) = bounds(text, from, to);
        // SAFETY: the font belongs to the current context, which the guard's `Ui` keeps open;
        // both pointers lie within `text`, checked by `bounds`.
        unsafe {
            sys::ImFont_CalcTextSizeA(
                self.raw,
                size,
                f32::MAX,
                0.0,
                begin,
                end,
                std::ptr::null_mut(),
            )
        }
    }

    /// Whether the current font, baked at `size`, has a glyph of its own for `c` rather than the
    /// `?` fallback.
    #[cfg(test)]
    pub(super) fn has_glyph(&self, size: f32, c: char) -> bool {
        // SAFETY: the font belongs to the current context, which the guard's `Ui` keeps open;
        // `GetFontBaked` returns a baked font owned by the atlas, null if it cannot make one.
        unsafe {
            let baked = sys::ImFont_GetFontBaked(self.raw, size, -1.0);
            !baked.is_null() && !sys::ImFontBaked_FindGlyphNoFallback(baked, c as u32).is_null()
        }
    }
}

fn bounds(
    text: &CStr,
    from: usize,
    to: usize,
) -> (*const std::ffi::c_char, *const std::ffi::c_char) {
    assert!(from <= to && to <= text.to_bytes().len());
    let base = text.as_ptr();
    // SAFETY: both offsets are at most the string's length, so the pointers stay in it (or one past
    // its last byte, where the NUL is).
    unsafe { (base.add(from), base.add(to)) }
}

fn offset_of(text: &CStr, pointer: *const std::ffi::c_char) -> usize {
    let at = pointer as usize - text.as_ptr() as usize;
    assert!(at <= text.to_bytes().len());
    at
}

/// The current window's draw list.
pub(super) struct DrawList<'ui> {
    raw: *mut sys::ImDrawList,
    _ui: PhantomData<&'ui ()>,
}

impl DrawList<'_> {
    pub(super) fn add_rect_filled(&self, min: Vec2, max: Vec2, color: u32, rounding: f32) {
        // SAFETY: the list was read from the open frame and the borrow keeps it open.
        unsafe { sys::ImDrawList_AddRectFilled(self.raw, min, max, color, rounding, 0) };
    }

    pub(super) fn add_rect(&self, min: Vec2, max: Vec2, color: u32, rounding: f32, thickness: f32) {
        // SAFETY: the list was read from the open frame and the borrow keeps it open.
        unsafe { sys::ImDrawList_AddRect(self.raw, min, max, color, rounding, thickness, 0) };
    }

    pub(super) fn add_line(&self, from: Vec2, to: Vec2, color: u32, thickness: f32) {
        // SAFETY: the list was read from the open frame and the borrow keeps it open.
        unsafe { sys::ImDrawList_AddLine(self.raw, from, to, color, thickness, 0) };
    }

    pub(super) fn add_circle_filled(&self, center: Vec2, radius: f32, color: u32) {
        // SAFETY: the list was read from the open frame and the borrow keeps it open.
        unsafe { sys::ImDrawList_AddCircleFilled(self.raw, center, radius, color, 0) };
    }

    pub(super) fn add_triangle_filled(&self, p1: Vec2, p2: Vec2, p3: Vec2, color: u32) {
        // SAFETY: the list was read from the open frame and the borrow keeps it open.
        unsafe { sys::ImDrawList_AddTriangleFilled(self.raw, p1, p2, p3, color) };
    }

    pub(super) fn add_text(&self, pos: Vec2, color: u32, text: &str) {
        let text = cstr(text);
        // SAFETY: the list was read from the open frame and the borrow keeps it open; `text` is
        // NUL-terminated and outlives the call.
        unsafe {
            sys::ImDrawList_AddText_Vec2(self.raw, pos, color, text.as_ptr(), std::ptr::null())
        };
    }

    /// Wraps at `wrap` like the layout that measured it with the same font and size.
    pub(super) fn add_text_font(
        &self,
        font: FontPtr<'_>,
        size: f32,
        pos: Vec2,
        color: u32,
        text: &CStr,
        wrap: f32,
    ) {
        // SAFETY: the list and the font were read from the open frame and the borrows keep it
        // open; `text` is NUL-terminated and outlives the call.
        unsafe {
            sys::ImDrawList_AddText_FontPtr(
                self.raw,
                font.raw,
                size,
                pos,
                color,
                text.as_ptr(),
                std::ptr::null(),
                wrap,
                std::ptr::null(),
            )
        };
    }

    /// A GL texture, by name, over the quad `p` with the matching corners `uv` of the image.
    pub(super) fn add_image_quad(&self, texture: u32, p: [Vec2; 4], uv: [Vec2; 4], color: u32) {
        let texture = sys::ImTextureRef_c {
            _TexID: u64::from(texture),
            ..Default::default()
        };
        // SAFETY: the list was read from the open frame and the borrow keeps it open; the texture
        // name is a live GL texture of the current context for this frame's render.
        unsafe {
            sys::ImDrawList_AddImageQuad(
                self.raw, texture, p[0], p[1], p[2], p[3], uv[0], uv[1], uv[2], uv[3], color,
            )
        };
    }

    pub(super) fn clip_rect_min(&self) -> Vec2 {
        // SAFETY: the list was read from the open frame and the borrow keeps it open.
        unsafe { sys::ImDrawList_GetClipRectMin(self.raw) }
    }

    pub(super) fn clip_rect_max(&self) -> Vec2 {
        // SAFETY: the list was read from the open frame and the borrow keeps it open.
        unsafe { sys::ImDrawList_GetClipRectMax(self.raw) }
    }
}

// Each wrapper below is one call whose only precondition is that a frame is open, which `&self`
// proves; a call with another precondition says so.
impl Ui<'_> {
    pub(super) fn style_color(&self, idx: Col, rgba: [f32; 4]) -> StyleColor<'_> {
        self.style_colors(&[(idx, rgba)])
    }

    pub(super) fn style_colors(&self, colors: &[(Col, [f32; 4])]) -> StyleColor<'_> {
        for (idx, rgba) in colors {
            // SAFETY: `&self` proves a frame is open; the guard pops every color pushed here.
            unsafe { sys::igPushStyleColor_Vec4(idx.raw(), vec4(*rgba)) };
        }
        StyleColor {
            count: i32::try_from(colors.len()).expect("a handful of colors"),
            _ui: PhantomData,
        }
    }

    pub(super) fn style_var_vec2(&self, idx: VarVec2, value: Vec2) -> StyleVar<'_> {
        let idx = match idx {
            VarVec2::WindowPadding => sys::ImGuiStyleVar_WindowPadding,
            VarVec2::FramePadding => sys::ImGuiStyleVar_FramePadding,
        };
        // SAFETY: `&self` proves a frame is open; the guard pops it.
        unsafe { sys::igPushStyleVar_Vec2(idx, value) };
        StyleVar { _ui: PhantomData }
    }

    pub(super) fn style_var_float(&self, idx: VarFloat, value: f32) -> StyleVar<'_> {
        let idx = match idx {
            VarFloat::FrameRounding => sys::ImGuiStyleVar_FrameRounding,
        };
        // SAFETY: `&self` proves a frame is open; the guard pops it.
        unsafe { sys::igPushStyleVar_Float(idx, value) };
        StyleVar { _ui: PhantomData }
    }

    /// The current font at `scale` times the base size.
    pub(super) fn font(&self, scale_of_base: f32) -> FontToken<'_> {
        let size = self.style().font_size_base * scale_of_base;
        // SAFETY: `&self` proves a frame is open; a null font keeps the current one; the guard
        // pops it.
        unsafe { sys::igPushFont(std::ptr::null_mut(), size) };
        FontToken { _ui: PhantomData }
    }

    /// Wraps text at `pos` from the window's left; 0 is the window's edge.
    pub(super) fn text_wrap(&self, pos: f32) -> WrapToken<'_> {
        // SAFETY: `&self` proves a frame is open; the guard pops it.
        unsafe { sys::igPushTextWrapPos(pos) };
        WrapToken { _ui: PhantomData }
    }

    pub(super) fn clip_rect(&self, min: Vec2, max: Vec2, intersect: bool) -> ClipToken<'_> {
        // SAFETY: `&self` proves a frame is open and a window is current; the guard pops it.
        unsafe { sys::igPushClipRect(min, max, intersect) };
        ClipToken { _ui: PhantomData }
    }

    /// Indents subsequent content by `width`; the guard unindents it on drop.
    pub(super) fn indent(&self, width: f32) -> IndentToken<'_> {
        // SAFETY: `&self` proves a frame is open; the guard pops it.
        unsafe { sys::igIndent(width) };
        IndentToken {
            width,
            _ui: PhantomData,
        }
    }

    pub(super) fn disabled(&self, on: bool) -> DisabledToken<'_> {
        // SAFETY: `&self` proves a frame is open; the guard ends it.
        unsafe { sys::igBeginDisabled(on) };
        DisabledToken { _ui: PhantomData }
    }

    pub(super) fn window(&self, name: &str, flags: i32) -> Window<'_> {
        let name = cstr(name);
        // SAFETY: `&self` proves a frame is open; `name` is NUL-terminated; the guard ends the
        // window whether or not it is visible.
        #[cfg_attr(not(test), allow(unused_variables))]
        let visible = unsafe { sys::igBegin(name.as_ptr(), std::ptr::null_mut(), flags) };
        Window {
            #[cfg(test)]
            visible,
            _ui: PhantomData,
        }
    }

    pub(super) fn child(
        &self,
        name: &str,
        size: Vec2,
        child_flags: i32,
        window_flags: i32,
    ) -> Child<'_> {
        let name = cstr(name);
        // SAFETY: `&self` proves a frame is open and a window is current; `name` is
        // NUL-terminated; the guard ends the child whether or not it is visible.
        let visible =
            unsafe { sys::igBeginChild_Str(name.as_ptr(), size, child_flags, window_flags) };
        Child {
            visible,
            _ui: PhantomData,
        }
    }

    pub(super) fn popup(&self, name: &str, flags: i32) -> Option<PopupToken<'_>> {
        let name = cstr(name);
        // SAFETY: `&self` proves a frame is open; `name` is NUL-terminated.
        let open = unsafe { sys::igBeginPopup(name.as_ptr(), flags) };
        open.then(|| PopupToken { _ui: PhantomData })
    }

    pub(super) fn popup_modal(&self, name: &str, flags: i32) -> Option<PopupToken<'_>> {
        let name = cstr(name);
        // SAFETY: `&self` proves a frame is open; `name` is NUL-terminated and a null `p_open`
        // gives the modal no close button.
        let open = unsafe { sys::igBeginPopupModal(name.as_ptr(), std::ptr::null_mut(), flags) };
        open.then(|| PopupToken { _ui: PhantomData })
    }

    pub(super) fn combo(&self, id: &str, preview: &str) -> Option<ComboToken<'_>> {
        let id = cstr(id);
        let preview = cstr(preview);
        // SAFETY: `&self` proves a frame is open; both strings are NUL-terminated.
        let open = unsafe { sys::igBeginCombo(id.as_ptr(), preview.as_ptr(), 0) };
        open.then(|| ComboToken { _ui: PhantomData })
    }

    /// Whether the list of the combo labelled `label`, about to be submitted in the current ID
    /// scope, is open: ImGui keys it by the label's ID hashed with a fixed name.
    pub(super) fn is_combo_open(&self, label: &str) -> bool {
        let label = cstr(label);
        let popup = c"##ComboPopup";
        // SAFETY: `&self` proves a frame is open; both strings are NUL-terminated, and a data
        // size of 0 hashes up to the terminator.
        unsafe {
            let id = sys::igGetID_Str(label.as_ptr());
            sys::igIsPopupOpen_ID(sys::igImHashStr(popup.as_ptr(), 0, id), 0)
        }
    }

    pub(super) fn is_popup_open(&self, name: &str) -> bool {
        let name = cstr(name);
        // SAFETY: `&self` proves a frame is open; `name` is NUL-terminated.
        unsafe { sys::igIsPopupOpen_Str(name.as_ptr(), 0) }
    }

    pub(super) fn open_popup(&self, name: &str) {
        let name = cstr(name);
        // SAFETY: `&self` proves a frame is open; `name` is NUL-terminated.
        unsafe { sys::igOpenPopup_Str(name.as_ptr(), 0) };
    }

    pub(super) fn close_all_popups(&self) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igClosePopupToLevel(0, true) };
    }

    /// Must be inside an open popup.
    pub(super) fn close_current_popup(&self) {
        // SAFETY: `&self` proves a frame is open; callers hold the popup's token.
        unsafe { sys::igCloseCurrentPopup() };
    }

    pub(super) fn text(&self, body: &str) {
        let body = cstr(body);
        // SAFETY: `&self` proves a frame is open; `body` is NUL-terminated and outlives the call.
        unsafe { sys::igTextUnformatted(body.as_ptr(), std::ptr::null()) };
    }

    pub(super) fn button(&self, label: &str, size: Vec2) -> bool {
        let label = cstr(label);
        // SAFETY: `&self` proves a frame is open; `label` is NUL-terminated.
        unsafe { sys::igButton(label.as_ptr(), size) }
    }

    pub(super) fn invisible_button(&self, id: &str, size: Vec2) -> bool {
        let id = cstr(id);
        // SAFETY: `&self` proves a frame is open; `id` is NUL-terminated.
        unsafe { sys::igInvisibleButton(id.as_ptr(), size, 0) }
    }

    /// Must be inside an open popup or combo. The row never closes it: the caller does, on a pick
    /// it accepts.
    pub(super) fn selectable(&self, label: &str, selected: bool) -> bool {
        let label = cstr(label);
        // SAFETY: `&self` proves a frame is open; `label` is NUL-terminated.
        unsafe {
            sys::igSelectable_Bool(
                label.as_ptr(),
                selected,
                flag::SELECTABLE_NO_AUTO_CLOSE_POPUPS,
                v2(0.0, 0.0),
            )
        }
    }

    pub(super) fn separator(&self) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igSeparator() };
    }

    pub(super) fn dummy(&self, size: Vec2) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igDummy(size) };
    }

    pub(super) fn same_line(&self, offset: f32, spacing: f32) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igSameLine(offset, spacing) };
    }

    /// With `wrap` negative the text is not wrapped.
    pub(super) fn calc_text_size(&self, body: &str, hide_after_hash: bool, wrap: f32) -> Vec2 {
        let body = cstr(body);
        // SAFETY: `&self` proves a frame is open; `body` is NUL-terminated.
        unsafe { sys::igCalcTextSize(body.as_ptr(), std::ptr::null(), hide_after_hash, wrap) }
    }

    pub(super) fn set_next_item_width(&self, width: f32) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igSetNextItemWidth(width) };
    }

    pub(super) fn set_next_window_pos(&self, pos: Vec2, pivot: Vec2) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igSetNextWindowPos(pos, sys::ImGuiCond_Always, pivot) };
    }

    pub(super) fn set_next_window_size(&self, size: Vec2) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igSetNextWindowSize(size, sys::ImGuiCond_Always) };
    }

    pub(super) fn set_next_window_size_constraints(&self, min: Vec2, max: Vec2) {
        // SAFETY: `&self` proves a frame is open; no resize callback is given.
        unsafe { sys::igSetNextWindowSizeConstraints(min, max, None, std::ptr::null_mut()) };
    }

    pub(super) fn set_next_window_bg_alpha(&self, alpha: f32) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igSetNextWindowBgAlpha(alpha) };
    }

    /// A negative x keeps the scroll on that axis.
    pub(super) fn set_next_window_scroll(&self, scroll: Vec2) {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igSetNextWindowScroll(scroll) };
    }

    pub(super) fn avail(&self) -> Vec2 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetContentRegionAvail() }
    }

    pub(super) fn text_line_height(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igGetTextLineHeight() }
    }

    pub(super) fn frame_height_with_spacing(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igGetFrameHeightWithSpacing() }
    }

    pub(super) fn cursor_screen_pos(&self) -> Vec2 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetCursorScreenPos() }
    }

    pub(super) fn set_cursor_screen_pos(&self, pos: Vec2) {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igSetCursorScreenPos(pos) };
    }

    pub(super) fn cursor_pos_x(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetCursorPosX() }
    }

    pub(super) fn cursor_pos_y(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetCursorPosY() }
    }

    pub(super) fn set_cursor_pos_x(&self, x: f32) {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igSetCursorPosX(x) };
    }

    pub(super) fn set_cursor_pos_y(&self, y: f32) {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igSetCursorPosY(y) };
    }

    pub(super) fn set_cursor_pos(&self, pos: Vec2) {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igSetCursorPos(pos) };
    }

    pub(super) fn cursor_start_pos(&self) -> Vec2 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetCursorStartPos() }
    }

    pub(super) fn window_pos(&self) -> Vec2 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetWindowPos() }
    }

    pub(super) fn window_width(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetWindowWidth() }
    }

    pub(super) fn window_height(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetWindowHeight() }
    }

    pub(super) fn scroll_x(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetScrollX() }
    }

    pub(super) fn scroll_y(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetScrollY() }
    }

    pub(super) fn scroll_max_x(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetScrollMaxX() }
    }

    pub(super) fn scroll_max_y(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igGetScrollMaxY() }
    }

    pub(super) fn set_scroll_x(&self, x: f32) {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igSetScrollX_Float(x) };
    }

    pub(super) fn set_scroll_y(&self, y: f32) {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igSetScrollY_Float(y) };
    }

    pub(super) fn set_scroll_here_y(&self, ratio: f32) {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igSetScrollHereY(ratio) };
    }

    /// Where the current window's pending scroll request, if any, will leave ScrollY, else its
    /// ScrollY now. A request is a content position to place at `ScrollTargetCenterRatio` of the
    /// view, not a scroll, so this mirrors ImGui's own conversion for the y axis (edge snapping is
    /// never requested). FLT_MAX in the target means no request is pending.
    pub(super) fn scroll_y_next_frame(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open and callers are inside a window, so the current
        // window is non-null; this only reads it.
        unsafe {
            let window = &*sys::igGetCurrentWindow();
            let pending = window.ScrollTarget.y;
            if pending == f32::MAX {
                return sys::igGetScrollY();
            }
            let deco = window.DecoOuterSizeY1 + window.DecoInnerSizeY1 + window.DecoOuterSizeY2;
            let scroll = pending - window.ScrollTargetCenterRatio.y * (window.SizeFull.y - deco);
            // The clamp happens at the next Begin, against the content submitted this frame;
            // `ScrollMax` still holds last frame's, which a rescale makes too small.
            let content = (window.DC.CursorMaxPos.y - window.DC.CursorStartPos.y).trunc();
            let inner = window.InnerRect.Max.y - window.InnerRect.Min.y;
            let max = (content + window.WindowPadding.y * 2.0 - inner).max(0.0);
            (scroll.max(0.0) + 0.5).floor().min(max)
        }
    }

    pub(super) fn item_rect_min(&self) -> Vec2 {
        // SAFETY: `&self` proves a frame is open; callers just submitted an item.
        unsafe { sys::igGetItemRectMin() }
    }

    pub(super) fn item_rect_max(&self) -> Vec2 {
        // SAFETY: `&self` proves a frame is open; callers just submitted an item.
        unsafe { sys::igGetItemRectMax() }
    }

    pub(super) fn is_item_active(&self) -> bool {
        // SAFETY: `&self` proves a frame is open; callers just submitted an item.
        unsafe { sys::igIsItemActive() }
    }

    pub(super) fn active_id(&self) -> u32 {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igGetActiveID() }
    }

    pub(super) fn time(&self) -> f64 {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igGetTime() }
    }

    /// The packed color for `rgba`, with the style's alpha applied.
    pub(super) fn color_u32(&self, rgba: [f32; 4]) -> u32 {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igGetColorU32_Vec4(vec4(rgba)) }
    }

    /// The style's text color, as a packed color.
    pub(super) fn text_color(&self) -> u32 {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igGetColorU32_Col(sys::ImGuiCol_Text, 1.0) }
    }

    pub(super) fn is_mouse_down(&self, button: i32) -> bool {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igIsMouseDown_Nil(button) }
    }

    pub(super) fn is_mouse_released(&self, button: i32) -> bool {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igIsMouseReleased_Nil(button) }
    }

    pub(super) fn is_mouse_clicked(&self, button: i32) -> bool {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igIsMouseClicked_Bool(button, false) }
    }

    pub(super) fn is_mouse_dragging(&self, button: i32) -> bool {
        // SAFETY: `&self` proves a frame is open; a negative threshold is the default one.
        unsafe { sys::igIsMouseDragging(button, -1.0) }
    }

    pub(super) fn is_mouse_drag_past_threshold(&self, button: i32) -> bool {
        // SAFETY: `&self` proves a frame is open; a negative threshold is the default one.
        unsafe { sys::igIsMouseDragPastThreshold(button, -1.0) }
    }

    pub(super) fn mouse_pos(&self) -> Vec2 {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igGetMousePos() }
    }

    pub(super) fn is_window_hovered(&self, flags: i32) -> bool {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        unsafe { sys::igIsWindowHovered(flags) }
    }

    pub(super) fn font_ptr(&self) -> FontPtr<'_> {
        // SAFETY: `&self` proves a frame is open; the font is the current window's.
        let raw = unsafe { sys::igGetFont() };
        FontPtr {
            raw,
            _ui: PhantomData,
        }
    }

    pub(super) fn font_size(&self) -> f32 {
        // SAFETY: `&self` proves a frame is open.
        unsafe { sys::igGetFontSize() }
    }

    /// The offset in `text` where the line after the one ending at `from` starts, skipping the
    /// blanks the wrap left, for text that ends at `to`.
    pub(super) fn word_wrap_next_line_start(&self, text: &CStr, from: usize, to: usize) -> usize {
        let (begin, end) = bounds(text, from, to);
        // SAFETY: `&self` proves a frame is open; both pointers lie within `text`, checked by
        // `bounds`, and the call only reads between them.
        let next = unsafe { sys::igImTextCalcWordWrapNextLineStart(begin, end, 0) };
        offset_of(text, next)
    }

    pub(super) fn draw_list(&self) -> DrawList<'_> {
        // SAFETY: `&self` proves a frame is open; callers are inside a window.
        let raw = unsafe { sys::igGetWindowDrawList() };
        DrawList {
            raw,
            _ui: PhantomData,
        }
    }

    pub(super) fn style(&self) -> Style {
        // SAFETY: `&self` proves a frame is open, so the context and its style exist; this copies
        // plain data out.
        let style = unsafe { &*sys::igGetStyle() };
        Style {
            frame_padding: (style.FramePadding.x, style.FramePadding.y),
            item_spacing: (style.ItemSpacing.x, style.ItemSpacing.y),
            window_padding: (style.WindowPadding.x, style.WindowPadding.y),
            frame_border_size: style.FrameBorderSize,
            scrollbar_size: style.ScrollbarSize,
            font_size_base: style.FontSizeBase,
        }
    }

    #[cfg(test)]
    pub(super) fn color_stack_len(&self) -> i32 {
        // SAFETY: `&self` proves a frame is open, so the current context exists.
        unsafe { (*sys::igGetCurrentContext()).ColorStack.Size }
    }

    #[cfg(test)]
    pub(super) fn style_var_stack_len(&self) -> i32 {
        // SAFETY: `&self` proves a frame is open, so the current context exists.
        unsafe { (*sys::igGetCurrentContext()).StyleVarStack.Size }
    }

    #[cfg(test)]
    pub(super) fn window_stack_len(&self) -> i32 {
        // SAFETY: `&self` proves a frame is open, so the current context exists.
        unsafe { (*sys::igGetCurrentContext()).CurrentWindowStack.Size }
    }

    pub(super) fn io(&self) -> Io {
        // SAFETY: `&self` proves a frame is open, so the context and its io struct exist; this
        // copies plain data out.
        let io = unsafe { &*sys::igGetIO_Nil() };
        Io {
            mouse_clicked_pos: io.MouseClickedPos,
            mouse_down_duration: io.MouseDownDuration,
            mouse_down_duration_prev: io.MouseDownDurationPrev,
            mouse_drag_threshold: io.MouseDragThreshold,
            delta_time: io.DeltaTime,
        }
    }
}
