mod afk;
mod appearance;
mod auto_mode_setup;
mod bug;
mod config;
mod context;
mod guardian;
pub(crate) mod keybindings;
mod memory;
mod model;
mod plugin;
mod reports;
mod rewind;
mod session;
mod skills;

pub(crate) use plugin::{PluginNotice, PluginOutcome};
mod vim;
mod workspace;

pub(crate) use memory::Launcher;
