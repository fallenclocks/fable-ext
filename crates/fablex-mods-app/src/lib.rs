//! `FableExt Mods` — small Windows desktop app to install, switch, and remove FableExt mods
//! without a mod manager (`#287`).
//!
//! All GUI and Win32 dependencies are strictly gated behind `cfg(windows)` so Linux CI builds
//! and tests remain completely unaffected.

#![deny(missing_docs)]

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
pub mod win_shell;

/// Canonical workspace crate name for `fablex-mods-app`.
pub const CRATE_NAME: &str = "fablex-mods-app";

#[cfg(windows)]
pub use app::{AppPlatform, ModsApp, WinShellPlatform};
#[cfg(windows)]
pub use win_shell::{install_windows_fonts, load_windows_fonts, SingleInstanceGuard};
