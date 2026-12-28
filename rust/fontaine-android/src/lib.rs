//! The Fontaine Android app: a remote-control device that scans the QR code a host shows, pairs
//! through the host-terminal confirmation and drives the session. Everything outside the
//! `android` module is portable and tested on the host, including `ui`, the Dear ImGui layer,
//! which is built on the host only for tests; the module holds the activity, camera, GLES and
//! input glue that only runs on a phone.

pub mod app;
pub mod back;
pub mod chrome;
pub mod commands;
pub mod composer_images;
pub mod field;
pub mod ime;
pub mod input;
pub mod keys;
pub mod layout;
pub mod link;
pub mod live;
pub mod mirror;
pub mod scan;
pub mod scroll;
pub mod select;
pub mod store;
pub mod swipe;
pub mod zoom;
// Items are used only by the Android glue; host test builds would otherwise flag them as dead.
#[cfg(any(target_os = "android", test))]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod ui;

#[cfg(target_os = "android")]
mod android;
