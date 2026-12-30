//! The activity: a NativeActivity loop that owns the EGL surface, Dear ImGui, the camera and the
//! controller sessions dial, and feeds the portable `App`. It holds no session logic; each frame it
//! moves input into the app, controller events into the app, and the app's view onto the screen.
//! The controller exists only while the activity is in the foreground.

mod camera;
mod error;
mod image_bridge;
mod ime_bridge;
mod jni_bridge;

use std::ffi::c_void;
use std::sync::Arc;
use std::time::{Duration, Instant};

use android_activity::input::{InputEvent, KeyAction, KeyMapChar, Keycode, MotionAction};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent, Rect};
use dear_imgui_sys as sys;
use fontaine_remote::{Controller, ControllerEvent, ControllerStore, RelayMode, ResumePoints};
use khronos_egl as egl;
use sha2::{Digest, Sha256};

use crate::app::{Action, App, Screen};
use crate::back::{self, BackKey};
use crate::chrome::Chrome;
use crate::composer_images::{Added, ComposerImages};
use crate::field::Field;
use crate::ime::ImeSync;
use crate::input::{self, Effect, Input};
use crate::keys::Key;
use crate::layout::{self, Insets};
use crate::link::is_pair_link;
use crate::scan::decode_luma;
use crate::store::DirStore;
use crate::ui::{self, PreviewView, Tap, ThumbView, UiState};
use crate::zoom::{self, Route, TouchAction, TouchRouter};
use camera::{Camera, Luma};
use error::{Context, Error};
use fontaine_remote::error_chain::chain;
use jni_bridge::RawInsets;

/// How often a camera frame is decoded: a QR decode costs more than a frame's budget.
const SCAN_INTERVAL: Duration = Duration::from_millis(150);

/// How often the window insets are asked of Java between the events that change them.
const INSETS_INTERVAL: Duration = Duration::from_millis(500);

/// How long leaving the app from the image picker may keep the controller and its sessions up:
/// long enough to browse the picker and return, short enough that the link still stops when the
/// app is abandoned from the picker.
const PICKER_PAUSE_HOLD: Duration = Duration::from_secs(60);

/// Android touch slop in dp.
const TOUCH_SLOP_DP: f32 = 8.0;

type EglInstance = egl::DynamicInstance<egl::EGL1_4>;

const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_RED: u32 = 0x1903;
const GL_RGBA: u32 = 0x1908;
const GL_RGBA8: i32 = 0x8058;
const GL_R8: i32 = 0x8229;
const GL_ONE: i32 = 1;
const GL_LINEAR: i32 = 0x2601;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;
const GL_TEXTURE_SWIZZLE_R: u32 = 0x8E42;
const GL_TEXTURE_SWIZZLE_G: u32 = 0x8E43;
const GL_TEXTURE_SWIZZLE_B: u32 = 0x8E44;
const GL_TEXTURE_SWIZZLE_A: u32 = 0x8E45;

/// The GLES entry points the app calls itself; ImGui's backend loads its own.
#[derive(Clone, Copy)]
struct Procs {
    clear_color: unsafe extern "system" fn(f32, f32, f32, f32),
    clear: unsafe extern "system" fn(u32),
    gen_textures: unsafe extern "system" fn(i32, *mut u32),
    bind_texture: unsafe extern "system" fn(u32, u32),
    tex_image_2d: unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
    tex_sub_image_2d:
        unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
    tex_parameteri: unsafe extern "system" fn(u32, u32, i32),
    pixel_storei: unsafe extern "system" fn(u32, i32),
    delete_textures: unsafe extern "system" fn(i32, *const u32),
}

type Made = (egl::Context, egl::Surface, Procs);

struct Gl {
    egl: EglInstance,
    display: egl::Display,
    surface: egl::Surface,
    context: egl::Context,
    procs: Procs,
}

impl Gl {
    fn new(window: &ndk::native_window::NativeWindow) -> Result<Gl, Error> {
        // SAFETY: loading the system's EGL library; its symbols are used only through `egl`.
        let egl = unsafe { EglInstance::load_required_from_filename("libEGL.so") }
            .context("cannot load EGL")?;
        // SAFETY: the default display needs no native handle.
        let display = unsafe { egl.get_display(egl::DEFAULT_DISPLAY) }
            .ok_or_else(|| Error::new("EGL has no display"))?;
        egl.initialize(display).context("cannot initialize EGL")?;
        match Self::with_display(&egl, display, window) {
            Ok((context, surface, procs)) => Ok(Gl {
                egl,
                display,
                surface,
                context,
                procs,
            }),
            Err(e) => {
                let _ = egl.terminate(display);
                Err(e)
            }
        }
    }

    /// Everything after `initialize`; the caller terminates the display when this fails, so each
    /// path here releases only what it made itself.
    fn with_display(
        egl: &EglInstance,
        display: egl::Display,
        window: &ndk::native_window::NativeWindow,
    ) -> Result<Made, Error> {
        let config = egl
            .choose_first_config(
                display,
                &[
                    egl::RENDERABLE_TYPE,
                    egl::OPENGL_ES3_BIT,
                    egl::SURFACE_TYPE,
                    egl::WINDOW_BIT,
                    egl::RED_SIZE,
                    8,
                    egl::GREEN_SIZE,
                    8,
                    egl::BLUE_SIZE,
                    8,
                    egl::NONE,
                ],
            )
            .context("cannot choose an EGL config")?
            .ok_or_else(|| Error::new("no EGL config supports GLES 3"))?;
        egl.bind_api(egl::OPENGL_ES_API)
            .context("cannot bind the GLES API")?;
        let context = egl
            .create_context(
                display,
                config,
                None,
                &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE],
            )
            .context("cannot create the EGL context")?;
        match Self::with_context(egl, display, config, context, window) {
            Ok((surface, procs)) => Ok((context, surface, procs)),
            Err(e) => {
                let _ = egl.destroy_context(display, context);
                Err(e)
            }
        }
    }

    fn with_context(
        egl: &EglInstance,
        display: egl::Display,
        config: egl::Config,
        context: egl::Context,
        window: &ndk::native_window::NativeWindow,
    ) -> Result<(egl::Surface, Procs), Error> {
        // SAFETY: the pointer is the live ANativeWindow, which outlives the surface because the
        // surface is destroyed before the window is terminated.
        let surface = unsafe {
            egl.create_window_surface(
                display,
                config,
                window.ptr().as_ptr().cast::<c_void>() as egl::NativeWindowType,
                None,
            )
        }
        .context("cannot create the EGL surface")?;
        let loaded = (|| -> Result<_, Error> {
            egl.make_current(display, Some(surface), Some(surface), Some(context))
                .context("cannot make the EGL context current")?;
            let proc = |name: &str| {
                egl.get_proc_address(name)
                    .ok_or_else(|| Error::new(format!("GLES has no {name}")))
            };
            // SAFETY: each name is the GLES entry point whose signature the field of `Procs` it
            // fills declares.
            unsafe {
                Ok(Procs {
                    clear_color: load(proc("glClearColor")?),
                    clear: load(proc("glClear")?),
                    gen_textures: load(proc("glGenTextures")?),
                    bind_texture: load(proc("glBindTexture")?),
                    tex_image_2d: load(proc("glTexImage2D")?),
                    tex_sub_image_2d: load(proc("glTexSubImage2D")?),
                    tex_parameteri: load(proc("glTexParameteri")?),
                    pixel_storei: load(proc("glPixelStorei")?),
                    delete_textures: load(proc("glDeleteTextures")?),
                })
            }
        })();
        let procs = match loaded {
            Ok(procs) => procs,
            Err(e) => {
                let _ = egl.make_current(display, None, None, None);
                let _ = egl.destroy_surface(display, surface);
                return Err(e);
            }
        };
        Ok((surface, procs))
    }

    fn swap(&self) {
        let _ = self.egl.swap_buffers(self.display, self.surface);
    }
}

/// Types a loaded GLES entry point as its real signature.
///
/// # Safety
/// `T` must be the function pointer type of the symbol `f` was loaded for.
unsafe fn load<T: Copy>(f: extern "system" fn()) -> T {
    assert_eq!(
        std::mem::size_of::<T>(),
        std::mem::size_of::<extern "system" fn()>()
    );
    // SAFETY: the caller vouches for the type, and the assert holds both to pointer size.
    unsafe { std::mem::transmute_copy(&f) }
}

impl Drop for Gl {
    fn drop(&mut self) {
        let _ = self.egl.make_current(self.display, None, None, None);
        let _ = self.egl.destroy_surface(self.display, self.surface);
        let _ = self.egl.destroy_context(self.display, self.context);
        let _ = self.egl.terminate(self.display);
    }
}

/// Dear ImGui with the Android and GLES3 backends, alive from window creation to termination.
struct Imgui {
    context: *mut sys::ImGuiContext,
}

impl Imgui {
    fn new(window: &ndk::native_window::NativeWindow, scale: f32) -> Result<Imgui, Error> {
        // SAFETY: called on the one UI thread with a current GLES context and a live window; the
        // shutdown pairs are in `Drop`, which runs before the surface and window go away.
        unsafe {
            let context = sys::igCreateContext(std::ptr::null_mut());
            let added = ui::install_fonts(&ui::chain());
            log::info!("fonts: {}", added.join(", "));
            let io = sys::igGetIO_Nil();
            (*io).IniFilename = std::ptr::null();
            ui::apply_style(scale);
            // ImGui's default drag threshold is physical pixels and ScaleAllSizes leaves it, so
            // finger jitter would cancel both a tap and a long press.
            (*io).MouseDragThreshold = TOUCH_SLOP_DP * scale;
            if !sys::backend_shim::android::dear_imgui_backend_android_init(
                window.ptr().as_ptr().cast(),
            ) {
                sys::igDestroyContext(context);
                return Err(Error::new("the Android backend did not start"));
            }
            if !sys::backend_shim::opengl3::dear_imgui_backend_opengl3_init(
                c"#version 300 es".as_ptr(),
            ) {
                sys::backend_shim::android::dear_imgui_backend_android_shutdown();
                sys::igDestroyContext(context);
                return Err(Error::new("the GLES backend did not start"));
            }
            Ok(Imgui { context })
        }
    }

    fn display_size(&self) -> (f32, f32) {
        // SAFETY: the context is current and the io struct lives as long as it.
        let size = unsafe { (*sys::igGetIO_Nil()).DisplaySize };
        (size.x, size.y)
    }

    fn mouse(&self, x: f32, y: f32, down: Option<bool>) {
        // SAFETY: the context is current; these only queue events.
        unsafe {
            let io = sys::igGetIO_Nil();
            sys::ImGuiIO_AddMousePosEvent(io, x, y);
            if let Some(down) = down {
                sys::ImGuiIO_AddMouseButtonEvent(io, sys::ImGuiMouseButton_Left, down);
            }
        }
    }
}

impl Drop for Imgui {
    fn drop(&mut self) {
        // SAFETY: undoes `new` in reverse order, on the same thread, before the window dies.
        unsafe {
            sys::backend_shim::opengl3::dear_imgui_backend_opengl3_shutdown();
            sys::backend_shim::android::dear_imgui_backend_android_shutdown();
            sys::igDestroyContext(self.context);
        }
    }
}

/// The newest camera frame as a GL texture, made on the first upload and deleted when the scan
/// screen has no live camera.
struct Preview {
    procs: Procs,
    /// Zero while there is no texture.
    texture: u32,
    size: (usize, usize),
}

impl Preview {
    fn new(procs: Procs) -> Preview {
        Preview {
            procs,
            texture: 0,
            size: (0, 0),
        }
    }

    /// Needs the GL context current.
    fn upload(&mut self, luma: &Luma) {
        let (Ok(width), Ok(height)) = (i32::try_from(luma.width), i32::try_from(luma.height))
        else {
            return;
        };
        if luma.width == 0 || luma.data.len() != luma.width * luma.height {
            return;
        }
        let p = self.procs;
        // SAFETY: the GLES context is current on this thread, and `luma.data` holds exactly
        // width * height bytes, which is what a GL_R8 upload at alignment 1 reads.
        unsafe {
            (p.pixel_storei)(GL_UNPACK_ALIGNMENT, 1);
            if self.texture == 0 {
                (p.gen_textures)(1, &mut self.texture);
                (p.bind_texture)(GL_TEXTURE_2D, self.texture);
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                // A GL_R8 texture samples as (r, 0, 0, 1); gray needs r in all three channels.
                for channel in [
                    GL_TEXTURE_SWIZZLE_R,
                    GL_TEXTURE_SWIZZLE_G,
                    GL_TEXTURE_SWIZZLE_B,
                ] {
                    (p.tex_parameteri)(GL_TEXTURE_2D, channel, GL_RED as i32);
                }
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_SWIZZLE_A, GL_ONE);
                self.size = (0, 0);
            } else {
                (p.bind_texture)(GL_TEXTURE_2D, self.texture);
            }
            let data = luma.data.as_ptr().cast::<c_void>();
            if self.size == (luma.width, luma.height) {
                (p.tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    width,
                    height,
                    GL_RED,
                    GL_UNSIGNED_BYTE,
                    data,
                );
            } else {
                (p.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_R8,
                    width,
                    height,
                    0,
                    GL_RED,
                    GL_UNSIGNED_BYTE,
                    data,
                );
                self.size = (luma.width, luma.height);
            }
        }
    }

    fn texture(&self) -> Option<u32> {
        (self.texture != 0).then_some(self.texture)
    }

    /// Needs the GL context current.
    fn release(&mut self) {
        if self.texture != 0 {
            // SAFETY: the GLES context is current and `texture` is a name this made.
            unsafe { (self.procs.delete_textures)(1, &self.texture) };
            self.texture = 0;
            self.size = (0, 0);
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.release();
    }
}

/// The composer's thumbnails as GL textures, by image id: made from the RGBA the picker returned
/// the first time an id is drawn and deleted when its image leaves the composer.
struct Thumbs {
    procs: Procs,
    textures: Vec<(u64, u32)>,
}

impl Thumbs {
    fn new(procs: Procs) -> Thumbs {
        Thumbs {
            procs,
            textures: Vec::new(),
        }
    }

    /// Makes the textures for new images and drops those of images that are gone. Needs the GL
    /// context current.
    fn sync(&mut self, images: &ComposerImages) {
        let p = self.procs;
        self.textures.retain(|(id, texture)| {
            let keep = images.items().iter().any(|image| image.id == *id);
            if !keep {
                // SAFETY: the GLES context is current and `texture` is a name this made.
                unsafe { (p.delete_textures)(1, texture) };
            }
            keep
        });
        for image in images.items() {
            if self.textures.iter().any(|(id, _)| *id == image.id) {
                continue;
            }
            let (Ok(w), Ok(h)) = (i32::try_from(image.thumb.w), i32::try_from(image.thumb.h))
            else {
                continue;
            };
            if image.thumb.rgba.len() != (image.thumb.w as usize) * (image.thumb.h as usize) * 4 {
                continue;
            }
            let mut texture = 0;
            // SAFETY: the GLES context is current on this thread, and `rgba` holds exactly
            // w * h * 4 bytes, which is what a GL_RGBA8 upload at alignment 1 reads.
            unsafe {
                (p.pixel_storei)(GL_UNPACK_ALIGNMENT, 1);
                (p.gen_textures)(1, &mut texture);
                (p.bind_texture)(GL_TEXTURE_2D, texture);
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (p.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                (p.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA8,
                    w,
                    h,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    image.thumb.rgba.as_ptr().cast::<c_void>(),
                );
            }
            self.textures.push((image.id, texture));
        }
    }

    fn views(&self, images: &ComposerImages) -> Vec<ThumbView> {
        images
            .items()
            .iter()
            .filter_map(|image| {
                self.textures
                    .iter()
                    .find(|(id, _)| *id == image.id)
                    .map(|(_, texture)| ThumbView {
                        id: image.id,
                        texture: *texture,
                        locked: images.is_sending(),
                    })
            })
            .collect()
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        for (_, texture) in self.textures.drain(..) {
            // SAFETY: the GLES context is still current (`thumbs` drops before `gl`), and
            // `texture` is a name this made.
            unsafe { (self.procs.delete_textures)(1, &texture) };
        }
    }
}

// `imgui` first: fields drop in declaration order and its backends need the GL context current.
// `preview` and `thumbs` before `gl` so their textures are deleted while the context is still
// current.
struct Surface {
    imgui: Imgui,
    preview: Preview,
    thumbs: Thumbs,
    gl: Gl,
}

/// What `render` needs beyond the app: the typed text, the camera state and the raw numbers the
/// platform reported about the window.
struct FrameParams<'a> {
    field: &'a Field,
    images: &'a [ThumbView],
    camera_ready: bool,
    camera_denied: bool,
    preview: Option<PreviewView>,
    raw_insets: Option<RawInsets>,
    content_rect: Rect,
    scale: f32,
    text_scale: f32,
    wrap: bool,
    zoom_focus: Option<(f32, f32)>,
    pinching: bool,
}

fn resolve_insets(raw: Option<RawInsets>, rect: Rect, display: (f32, f32)) -> Insets {
    layout::resolve_insets(
        raw.map(|raw| layout::WindowInsets {
            top: raw.top,
            left: raw.left,
            right: raw.right,
            bottom: raw.bottom,
            includes_keyboard: raw.includes_keyboard,
            ime_visible: raw.ime_visible,
        }),
        (rect.left, rect.top, rect.right, rect.bottom),
        display,
    )
}

fn render(surface: &Surface, app: &App, state: &mut UiState, params: &FrameParams<'_>) -> Vec<Tap> {
    let view = app.view();
    // SAFETY: one frame on the UI thread with the context and the GLES context current.
    let taps = unsafe {
        sys::backend_shim::opengl3::dear_imgui_backend_opengl3_new_frame();
        sys::backend_shim::android::dear_imgui_backend_android_new_frame();
        sys::igNewFrame();
        let display = surface.imgui.display_size();
        let frame = ui::Frame {
            display,
            insets: resolve_insets(params.raw_insets, params.content_rect.clone(), display),
            margin: layout::margin(params.scale),
            scale: params.scale,
            field: params.field,
            images: params.images,
            camera_ready: params.camera_ready,
            camera_denied: params.camera_denied,
            preview: params.preview,
            // Follow mode would snap a transcript at the bottom to the end and discard the
            // anchor the pinch sets.
            scroll_to_end: !params.pinching,
            text_scale: params.text_scale,
            wrap: params.wrap,
            zoom_focus: params.zoom_focus,
        };
        let taps = ui::draw(&view, &frame, state);
        sys::igRender();
        (surface.gl.procs.clear_color)(0.06, 0.06, 0.08, 1.0);
        (surface.gl.procs.clear)(0x4000);
        sys::backend_shim::opengl3::dear_imgui_backend_opengl3_render_draw_data(
            sys::igGetDrawData(),
        );
        taps
    };
    surface.gl.swap();
    taps
}

struct Activity {
    android: AndroidApp,
    app: App,
    store: Arc<DirStore>,
    runtime: tokio::runtime::Runtime,
    /// What sessions dial; present only while the activity is in the foreground.
    controller: Option<Controller>,
    /// Where each session's stream stood, kept across a pause so a session resumes on return.
    resume: ResumePoints,
    surface: Option<Surface>,
    camera: Option<Camera>,
    /// The newest camera frame, kept for the preview and the decoder; cleared with `camera`.
    latest: Option<Luma>,
    /// `latest` arrived since the texture was last filled.
    latest_unuploaded: bool,
    /// `latest` arrived since the decoder last looked.
    latest_undecoded: bool,
    last_scan: Instant,
    /// What has been typed into the paste or prompt field, with its cursor and selection.
    field: Field,
    /// The images attached to the message being written.
    images: ComposerImages,
    /// What the keyboard's mirror of `field` holds, so a change is pushed to Java and never echoed.
    ime: ImeSync,
    camera_denied: bool,
    camera_granted: bool,
    /// The permission is asked of Java only when it may have changed, not every frame.
    permission_stale: bool,
    /// A failed start is not retried until the permission is checked again.
    camera_failed: bool,
    /// The camera is held only while the activity is in the foreground.
    resumed: bool,
    /// When the pause the image picker held back began, so its hold is bounded.
    pause_held_since: Option<Instant>,
    /// Digest of the last pairing link taken from the intent, so a resume does not process it
    /// twice; a digest because the link carries a bearer secret.
    last_link: Option<[u8; 32]>,
    label: String,
    scale: f32,
    /// Transcript text size as a factor of the base size, changed by pinching.
    text_scale: f32,
    /// Transcript lines wrap at the screen width instead of scrolling sideways.
    wrap: bool,
    router: TouchRouter,
    /// The pinch centre in screen pixels, while a pinch moved since the last frame.
    zoom_focus: Option<(f32, f32)>,
    ui_state: UiState,
    /// The window insets as last read from Java, in physical pixels.
    insets: Option<RawInsets>,
    insets_read: Instant,
    /// An event that moves the bars or keyboard arrived since the last read.
    insets_stale: bool,
    /// `Display.getRotation()` as last read, refreshed with the insets; 0 when Java cannot say.
    display_quadrant: i32,
    /// The keyboard was showing as of the last frame, so its closing is an edge.
    keyboard_visible: bool,
    back_key: BackKey,
}

impl Activity {
    fn refresh_insets(&mut self) {
        if !self.insets_stale && self.insets_read.elapsed() < INSETS_INTERVAL {
            return;
        }
        self.insets_stale = false;
        self.insets_read = Instant::now();
        self.insets = jni_bridge::system_insets(&self.android);
        self.display_quadrant = jni_bridge::display_rotation(&self.android).unwrap_or(0);
    }

    /// Closes the composer when the keyboard goes away under it, keeping the draft. Only the
    /// shown-to-hidden edge counts: the composer opens before the keyboard is up.
    fn track_keyboard(&mut self) {
        let Some(surface) = &self.surface else {
            return;
        };
        let display = surface.imgui.display_size();
        let visible = resolve_insets(self.insets, self.android.content_rect(), display).ime_visible;
        self.ui_state.chrome = self
            .ui_state
            .chrome
            .keyboard_edge(self.keyboard_visible, visible);
        self.keyboard_visible = visible;
    }

    /// The frame is dropped with the camera, which is what keeps the texture from outliving it.
    fn drop_camera(&mut self) {
        self.camera = None;
        self.latest = None;
        self.latest_unuploaded = false;
        self.latest_undecoded = false;
    }

    /// Fills the texture from the newest frame and says how to draw it, or deletes the texture
    /// when the scan screen has no live camera.
    fn upload_preview(&mut self) -> Option<PreviewView> {
        let surface = self.surface.as_mut()?;
        let (Some(camera), Some(luma)) = (self.camera.as_ref(), self.latest.as_ref()) else {
            surface.preview.release();
            return None;
        };
        if self.latest_unuploaded {
            surface.preview.upload(luma);
            self.latest_unuploaded = false;
        }
        let texture = surface.preview.texture()?;
        let rotation = layout::preview_rotation(
            camera.sensor_orientation(),
            camera.front_facing(),
            self.display_quadrant,
        );
        Some(PreviewView {
            texture,
            uv: layout::fit_cover((luma.width as u32, luma.height as u32), rotation),
        })
    }

    fn take_intent_link(&mut self) {
        let Some(link) = jni_bridge::intent_link(&self.android).filter(|l| is_pair_link(l)) else {
            return;
        };
        let digest: [u8; 32] = Sha256::digest(link.as_bytes()).into();
        if self.last_link == Some(digest) {
            return;
        }
        self.app.submit_link(&link);
        self.last_link = Some(digest);
    }

    /// Logs the failure and shows the same text as a notice.
    fn report(&mut self, what: &str, error: &(dyn std::error::Error + 'static)) {
        let text = format!("{what}: {}", chain(error));
        log::warn!("{text}");
        self.app.set_notice(text);
    }

    fn refresh_bindings(&mut self) {
        match self.store.bindings() {
            Ok(bindings) => self.app.set_bindings(bindings.bindings),
            Err(e) => {
                self.report("cannot read the bindings", &e);
            }
        }
    }

    /// Starts the controller if the activity is in the foreground and has none. Sessions find it
    /// by node id, so it is up for exactly as long as the app is open.
    fn start_controller(&mut self) {
        if !self.resumed || self.controller.is_some() {
            return;
        }
        let store: Arc<dyn ControllerStore> = self.store.clone();
        let started = self.runtime.block_on(Controller::start(
            store,
            RelayMode::Default,
            &self.label,
            self.resume.clone(),
        ));
        match started {
            Ok(controller) => {
                self.controller = Some(controller);
                self.app.resume(Instant::now());
            }
            Err(e) => {
                self.report("cannot start the controller", &e);
            }
        }
    }

    /// The activity is paused: drops the controller, which says goodbye to every session, and
    /// marks the sessions down so they redial when the app is back. A pause the image picker
    /// holds back leaves the controller and its sessions up, bounded by `PICKER_PAUSE_HOLD`.
    fn pause_link(&mut self) {
        if self.app.pause() {
            self.controller = None;
            self.pause_held_since = None;
        } else {
            self.pause_held_since = Some(Instant::now());
        }
    }

    /// The pause that kept the controller went on to outlive the image picker: stop it now that
    /// the picker has closed, or once the hold ran out while it is still open, keeping the
    /// selection so the images it picks still land in the session.
    fn settle_pause(&mut self) {
        if self.resumed || self.controller.is_none() {
            return;
        }
        if self.app.pause() {
            self.controller = None;
            self.pause_held_since = None;
            return;
        }
        if self
            .pause_held_since
            .is_some_and(|since| since.elapsed() >= PICKER_PAUSE_HOLD)
        {
            self.app.link_down();
            self.controller = None;
            self.pause_held_since = None;
        }
    }

    fn input_mut(&mut self) -> Input<'_> {
        Input {
            app: &mut self.app,
            field: &mut self.field,
            ime: &mut self.ime,
            chrome: &mut self.ui_state.chrome,
            images: &mut self.images,
        }
    }

    fn run(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            self.effect(effect);
        }
    }

    fn effect(&mut self, effect: Effect) {
        match effect {
            Effect::ShowKeyboard => ime_bridge::show(&self.android),
            Effect::HideKeyboard => ime_bridge::hide(&self.android),
            Effect::ReadClipboard => {
                if let Some(text) = jni_bridge::clipboard_text(&self.android) {
                    self.input_mut().paste(&text);
                }
            }
            Effect::WriteClipboard { text, then } => {
                if jni_bridge::set_clipboard_text(&self.android, &text).is_some() {
                    let effects = self.input_mut().copied(then);
                    self.run(effects);
                } else {
                    self.input_mut().copy_failed();
                }
            }
            Effect::RequestCamera => {
                jni_bridge::request_camera(&self.android);
                self.camera_denied = false;
                self.permission_stale = true;
            }
            Effect::OpenUrl(url) => {
                if !jni_bridge::open_url(&self.android, &url) {
                    self.input_mut().open_failed();
                }
            }
            Effect::ClearBlockSelection => self.ui_state.clear_block_selection(),
            Effect::ToggleWrap => {
                self.wrap = !self.wrap;
                if let Err(e) = self.store.set_wrap(self.wrap) {
                    self.report("cannot save the line wrap setting", &e);
                }
            }
            Effect::RefreshBindings => self.refresh_bindings(),
            Effect::PickImages { max } => {
                self.app.picker_opened();
                if !image_bridge::pick(&self.android, max) {
                    self.app.picker_closed();
                    self.app
                        .set_notice("the image picker could not be opened".to_string());
                }
            }
            Effect::Perform(action) => self.perform(Some(action)),
        }
    }

    fn perform(&mut self, action: Option<Action>) {
        match action {
            Some(Action::Pair(ticket)) => {
                // `pair` spawns its tasks, and this thread is not one of the runtime's.
                let _enter = self.runtime.enter();
                self.drop_camera();
                self.start_controller();
                match &self.controller {
                    Some(controller) => controller.pair(*ticket),
                    None => {
                        let _ = self.app.back_home();
                    }
                }
            }
            Some(Action::Send(message)) => {
                if let (Some(controller), Some(session)) = (&self.controller, self.app.selected()) {
                    controller.send(session, message);
                }
            }
            Some(Action::SendAll(messages)) => {
                if let (Some(controller), Some(session)) = (&self.controller, self.app.selected()) {
                    for message in messages {
                        controller.send(session, message);
                    }
                }
            }
            Some(Action::CancelPairing) => {
                if let Some(controller) = &self.controller {
                    controller.cancel_pairing();
                }
            }
            Some(Action::Forget(id)) => {
                let forgotten = match &self.controller {
                    Some(controller) => controller.forget(&id),
                    None => self.store.update_bindings(&mut |list| {
                        list.remove(&id);
                    }),
                };
                if let Err(e) = forgotten {
                    self.report("cannot forget the binding", &e);
                }
                self.refresh_bindings();
            }
            None => {}
        }
    }

    fn drain_controller(&mut self) {
        loop {
            let Some(controller) = self.controller.as_mut() else {
                return;
            };
            let Ok(event) = controller.events.try_recv() else {
                return;
            };
            // A session binding is deleted by the controller when its host says goodbye, and a
            // pairing stores its binding there too; the app's list follows the store.
            let stored_changed = !matches!(event, ControllerEvent::Session(..));
            self.app.on_controller_event(event);
            if stored_changed {
                self.refresh_bindings();
            }
        }
    }

    fn handle_tap(&mut self, tap: Tap) {
        let effects = self.input_mut().tap(tap);
        self.run(effects);
    }

    fn scan(&mut self) {
        let want_camera =
            *self.app.screen() == Screen::Scan && self.surface.is_some() && self.resumed;
        if !want_camera {
            self.drop_camera();
            return;
        }
        if self.camera.as_ref().is_some_and(Camera::is_dead) {
            self.drop_camera();
        }
        if self.permission_stale {
            self.permission_stale = false;
            self.camera_granted = jni_bridge::camera_granted(&self.android);
            self.camera_failed = false;
        }
        if self.camera.is_none() {
            if !self.camera_granted || self.camera_failed {
                self.camera_denied = true;
                return;
            }
            match Camera::start() {
                Ok(camera) => {
                    self.camera = Some(camera);
                    self.camera_denied = false;
                }
                Err(e) => {
                    log::warn!("the camera did not start: {}", chain(&e));
                    self.camera_failed = true;
                    self.camera_denied = true;
                    return;
                }
            }
        }
        if let Some(luma) = self.camera.as_mut().and_then(Camera::latest_luma) {
            self.latest = Some(luma);
            self.latest_unuploaded = true;
            self.latest_undecoded = true;
        }
        if self.last_scan.elapsed() < SCAN_INTERVAL {
            return;
        }
        self.last_scan = Instant::now();
        if !std::mem::take(&mut self.latest_undecoded) {
            return;
        }
        let text = self
            .latest
            .as_ref()
            .and_then(|luma| decode_luma(luma.width, luma.height, &luma.data));
        if let Some(text) = text {
            self.app.submit_link(&text);
        }
    }

    /// Saves the text size a pinch ended on. A failure is shown once; the size in memory stays.
    fn save_text_scale(&mut self) {
        if let Err(e) = self.store.set_text_scale(self.text_scale) {
            self.report("cannot save the text size", &e);
        }
    }

    fn input(&mut self) {
        // Applied before the key and tap handling below, so what the app does in the same frame
        // lands on top of the keyboard's state and is pushed back by `push_ime`.
        let (reported, ime_submit) = ime_bridge::take();
        if let Some((state, generation)) = reported {
            self.ime.incoming(&mut self.field, state, generation);
        }
        let Ok(mut events) = self.android.input_events_iter() else {
            return;
        };
        let mut pressed: Vec<Key> = Vec::new();
        // The system Back (key, button or edge swipe) closes the drawer or the composer, then
        // leaves any screen but home for home; on home it is left to the system, which sends the
        // app to the background.
        let back_route = back::route(self.app.screen(), self.ui_state.chrome);
        let mut back = None;
        let imgui = self.surface.as_ref().map(|s| &s.imgui);
        let mut pinch_ended = false;
        while events.next(|event| match event {
            InputEvent::MotionEvent(motion) => {
                if let Some(imgui) = imgui
                    && motion.pointer_count() > 0
                {
                    let first = motion.pointer_at_index(0);
                    let (x, y) = (first.x(), first.y());
                    let action = match motion.action() {
                        MotionAction::Down => Some(TouchAction::Down),
                        MotionAction::PointerDown => Some(TouchAction::PointerDown),
                        MotionAction::Move => Some(TouchAction::Move),
                        MotionAction::PointerUp => Some(TouchAction::PointerUp),
                        MotionAction::Up => Some(TouchAction::Up),
                        MotionAction::Cancel => Some(TouchAction::Cancel),
                        _ => None,
                    };
                    let Some(action) = action else {
                        imgui.mouse(x, y, None);
                        return InputStatus::Handled;
                    };
                    let pointers: Vec<(i32, (f32, f32))> = motion
                        .pointers()
                        .map(|p| (p.pointer_id(), (p.x(), p.y())))
                        .collect();
                    let acting = motion.pointer_at_index(motion.pointer_index()).pointer_id();
                    // Tested per event, so two fingers landing in one batch, before ImGui has
                    // seen the first press, still count.
                    let may_start = input::pinch_may_start(
                        self.app.screen(),
                        self.ui_state.chrome,
                        self.ui_state.transcript_rect(),
                        (x, y),
                    );
                    let route = self.router.route(
                        action,
                        acting,
                        &pointers,
                        self.text_scale,
                        TOUCH_SLOP_DP * self.scale,
                        may_start,
                    );
                    match route {
                        Route::Forward => match action {
                            TouchAction::Down => imgui.mouse(x, y, Some(true)),
                            TouchAction::Up | TouchAction::Cancel => imgui.mouse(x, y, Some(false)),
                            _ => imgui.mouse(x, y, None),
                        },
                        Route::Suppress => {}
                        Route::StartPinch(_) => {
                            // Released off-screen, so no button under the finger fires.
                            imgui.mouse(-f32::MAX, -f32::MAX, Some(false));
                            self.ui_state.cancel_touch();
                            self.zoom_focus = self.router.centre();
                        }
                        Route::Pinch(scale) => {
                            self.text_scale = scale;
                            self.zoom_focus = self.router.centre();
                        }
                        Route::EndPinch => pinch_ended = true,
                    }
                }
                InputStatus::Handled
            }
            InputEvent::KeyEvent(key) => {
                let code = key.key_code();
                if code == Keycode::Back {
                    let taken = match key.action() {
                        KeyAction::Down if key.repeat_count() > 0 => self.back_key.repeat(),
                        KeyAction::Down => {
                            back = Some(back_route);
                            self.back_key.down(back_route)
                        }
                        KeyAction::Up => self.back_key.up(),
                        _ => false,
                    };
                    return if taken {
                        InputStatus::Handled
                    } else {
                        InputStatus::Unhandled
                    };
                }
                if key.action() != KeyAction::Down {
                    return InputStatus::Handled;
                }
                pressed.push(match code {
                    Keycode::Enter | Keycode::NumpadEnter => Key::Enter,
                    Keycode::Del => Key::Backspace,
                    Keycode::ForwardDel => Key::Delete,
                    Keycode::DpadLeft => Key::Left,
                    Keycode::DpadRight => Key::Right,
                    _ => match self
                        .android
                        .device_key_character_map(key.device_id())
                        .and_then(|map| map.get(code, key.meta_state()))
                    {
                        Ok(KeyMapChar::Unicode(c)) => Key::Char(c),
                        _ => return InputStatus::Unhandled,
                    },
                });
                InputStatus::Handled
            }
            _ => InputStatus::Unhandled,
        }) {}
        if pinch_ended {
            self.save_text_scale();
        }
        let effects = self.input_mut().after_events(back, &pressed, ime_submit);
        self.run(effects);
    }

    /// Mirrors a field change the keyboard has not seen (tap, key, paste, submit) into Java.
    fn push_ime(&mut self) {
        let Some(state) = self.ime.outgoing(&self.field) else {
            return;
        };
        if ime_bridge::set_state(
            &self.android,
            &state,
            self.ime.next_gen(),
            self.ime.wholesale(),
        ) {
            self.ime.mark_sent(state);
        }
    }

    /// Takes what the picker returned since the last frame into the composer.
    fn drain_images(&mut self) {
        for event in image_bridge::take() {
            match event {
                image_bridge::Event::Picked { jpeg, thumb } => {
                    match self.input_mut().attach_image(jpeg, thumb) {
                        Added::Yes => {}
                        Added::Full => self.app.set_notice(format!(
                            "only {} images fit in a message; the rest were left out",
                            fontaine_remote::MAX_IMAGES
                        )),
                        Added::Locked => self
                            .app
                            .set_notice("wait for the host to take the images first".to_string()),
                    }
                }
                image_bridge::Event::Failed(why) => {
                    self.app.picker_closed();
                    if !why.is_empty() {
                        self.app.set_notice(why);
                    }
                }
            }
        }
        while let Some((session, outcome)) = self.app.take_image_outcome() {
            self.input_mut().settle_images(session, outcome);
        }
    }

    fn frame(&mut self) {
        self.input();
        self.push_ime();
        self.drain_controller();
        self.drain_images();
        if jni_bridge::take_open_failed() {
            self.input_mut().open_failed();
        }
        self.app
            .tick(Instant::now(), self.ui_state.chrome != Chrome::Drawer);
        self.scan();
        self.refresh_insets();
        self.track_keyboard();
        let preview = self.upload_preview();
        let thumbs = match &mut self.surface {
            Some(surface) => {
                surface.thumbs.sync(&self.images);
                surface.thumbs.views(&self.images)
            }
            None => Vec::new(),
        };
        let params = FrameParams {
            field: &self.field,
            images: &thumbs,
            camera_ready: self.camera.is_some(),
            camera_denied: self.camera_denied,
            preview,
            raw_insets: self.insets,
            content_rect: self.android.content_rect(),
            scale: self.scale,
            text_scale: self.text_scale,
            wrap: self.wrap,
            zoom_focus: self.zoom_focus,
            pinching: self.router.is_pinching(),
        };
        let taps = match &self.surface {
            Some(surface) => render(surface, &self.app, &mut self.ui_state, &params),
            None => Vec::new(),
        };
        self.zoom_focus = None;
        for tap in taps {
            self.handle_tap(tap);
        }
        self.push_ime();
    }

    fn open_surface(&mut self) {
        let Some(window) = self.android.native_window() else {
            return;
        };
        let built = Gl::new(&window)
            .and_then(|gl| Imgui::new(&window, self.scale).map(|imgui| (gl, imgui)));
        match built {
            Ok((gl, imgui)) => {
                let preview = Preview::new(gl.procs);
                let thumbs = Thumbs::new(gl.procs);
                self.surface = Some(Surface {
                    imgui,
                    preview,
                    thumbs,
                    gl,
                });
            }
            Err(e) => log::error!("the screen could not start: {}", chain(&e)),
        }
    }
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("fontaine"),
    );
    // The pending slot is process-global and outlives an activity instance; a leftover report
    // must not be applied by this instance's fresh sync.
    let _ = ime_bridge::take();
    let _ = image_bridge::take();
    let _ = jni_bridge::take_open_failed();
    let Some(files) = app.internal_data_path() else {
        log::error!("the app has no private files directory");
        return;
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            log::error!("cannot start the async runtime: {e}");
            return;
        }
    };
    let scale = app
        .config()
        .density()
        .map_or(2.0, |dpi| (dpi as f32 / 160.0).max(1.0));
    let label = jni_bridge::device_model(&app);
    let store = Arc::new(DirStore::new(&files));
    let text_scale = store.text_scale().unwrap_or_else(|e| {
        log::warn!("cannot read the text size: {}", chain(&e));
        zoom::DEFAULT_TEXT_SCALE
    });
    let wrap = store.wrap().unwrap_or_else(|e| {
        log::warn!("cannot read the line wrap setting: {}", chain(&e));
        false
    });
    let mut activity = Activity {
        android: app.clone(),
        app: App::new(),
        store,
        runtime,
        controller: None,
        resume: ResumePoints::default(),
        surface: None,
        camera: None,
        latest: None,
        latest_unuploaded: false,
        latest_undecoded: false,
        last_scan: Instant::now(),
        field: Field::default(),
        images: ComposerImages::default(),
        ime: ImeSync::default(),
        camera_denied: false,
        camera_granted: false,
        permission_stale: true,
        camera_failed: false,
        resumed: false,
        pause_held_since: None,
        last_link: None,
        label,
        scale,
        text_scale,
        wrap,
        router: TouchRouter::default(),
        zoom_focus: None,
        ui_state: UiState::default(),
        insets: None,
        insets_read: Instant::now(),
        insets_stale: true,
        display_quadrant: 0,
        keyboard_visible: false,
        back_key: BackKey::default(),
    };
    activity.refresh_bindings();
    activity.take_intent_link();

    let mut running = true;
    while running {
        let timeout = if activity.surface.is_some() {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(250)
        };
        app.poll_events(Some(timeout), |event| {
            if let PollEvent::Main(event) = event {
                match event {
                    MainEvent::InitWindow { .. } => activity.open_surface(),
                    MainEvent::TerminateWindow { .. } => {
                        activity.drop_camera();
                        activity.surface = None;
                    }
                    MainEvent::WindowResized { .. } | MainEvent::ContentRectChanged { .. } => {
                        activity.insets_stale = true;
                    }
                    MainEvent::Pause => {
                        activity.resumed = false;
                        activity.drop_camera();
                        activity.pause_link();
                    }
                    MainEvent::Resume { .. } => {
                        activity.resumed = true;
                        activity.pause_held_since = None;
                        activity.start_controller();
                        activity.refresh_bindings();
                        activity.insets_stale = true;
                        activity.drop_camera();
                        activity.camera_failed = false;
                        activity.permission_stale = true;
                        // getIntent() stays the launch intent, so this only catches a launch link
                        // after the activity was recreated; a link opened while running is not seen.
                        activity.take_intent_link();
                    }
                    MainEvent::Destroy => running = false,
                    _ => {}
                }
            }
        });
        activity.settle_pause();
        activity.frame();
    }
}
