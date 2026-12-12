//! BetterWMF library: clipboard access, config and the tray daemon.

#[cfg(windows)]
pub mod clipboard;
pub mod config;
pub mod console;
#[cfg(windows)]
pub mod daemon;
#[cfg(windows)]
pub mod render;
#[cfg(windows)]
pub mod trim;

pub use config::Config;
