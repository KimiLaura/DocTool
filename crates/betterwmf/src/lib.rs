//! BetterWMF library: clipboard access, config and the tray daemon.

#[cfg(windows)]
pub mod clipboard;
pub mod config;
pub mod console;
#[cfg(windows)]
pub mod daemon;
#[cfg(windows)]
pub mod render;

pub use config::Config;
