//! Draws a `View` with Dear ImGui and reports what was tapped. The state lives in `App`; this
//! only renders it and forwards taps, so no session logic sits behind the unsafe FFI calls: the
//! FFI is confined to `imgui`, whose frame token and drop guards the other files draw with, and
//! the font tables live in `fonts` as plain data.

mod fonts;
mod home;
mod imgui;
mod overlays;
mod screen;
mod session;
mod state;
#[cfg(test)]
mod tests;
mod text;
mod widgets;

#[cfg_attr(not(target_os = "android"), allow(unused_imports))]
pub(crate) use fonts::{Face, chain};
#[cfg_attr(not(target_os = "android"), allow(unused_imports))]
pub(crate) use imgui::{apply_style, install_fonts};
pub use screen::draw;
// The host build only compiles this module for tests, which reach these through `super`.
#[cfg_attr(not(target_os = "android"), allow(unused_imports))]
pub use state::{Frame, PreviewView, Tap, ThumbView, UiState};
