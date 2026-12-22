//! FableExt Mods: a small Windows app to install, switch and remove mods without a mod manager.
//!
//! Windows only. On other systems this library is empty, so nothing here affects their builds.

#![deny(missing_docs)]

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
pub mod win_shell;

/// Title of the main window.
pub const WINDOW_TITLE: &str = "FableExt Mods";
