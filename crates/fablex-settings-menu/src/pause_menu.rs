//! Reaching the settings menu from the game's own pause screen.
//!
//! Skyrim's MCM adds a "Mod Configuration" entry to the native system menu. Doing the same in
//! Fable needs the game's UI code: the function that builds the pause menu's entry list, the
//! one that dispatches a selected entry, and the pause menu's open/close transitions. None of
//! that can be found before the game is out, so this module defines the seam now:
//!
//! - [`PauseMenuAdapter`] is what a game-specific integration implements once those
//!   functions are in the address library. It adds one entry and calls back when the player
//!   picks it.
//! - Until an adapter is available, [`PauseMenuMode::Auto`] falls back to the overlay: while
//!   the pause menu is open (a native menu event whose id is in `pause_menu_ids`) a small
//!   overlay line shows the hotkey, and closing the pause menu also closes the settings window.
//! - The hotkey always works, pause menu or not.

use std::sync::Arc;

/// How the settings menu attaches to the game's pause screen (`[settings_menu] pause_menu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseMenuMode {
    /// Use the native adapter when it is available for this game build, otherwise the
    /// overlay hint.
    #[default]
    Auto,
    /// Always use the overlay hint, even when a native adapter is available.
    Overlay,
    /// Hotkey only: nothing is shown on the pause screen.
    Off,
}

/// The entry a [`PauseMenuAdapter`] adds to the native pause menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseMenuEntry {
    /// Text shown in the game's menu ("Mod Settings").
    pub label: String,
    /// Hotkey shown next to it where the game's menu has room ("F10").
    pub hotkey_hint: Option<String>,
}

/// Called when the player picks the entry. Runs on whatever thread the game's UI uses; it
/// only flips the overlay window open, which is safe from any thread.
pub type PauseMenuSelect = Arc<dyn Fn() + Send + Sync>;

/// Why an adapter could not install.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PauseMenuError {
    /// A function or structure the adapter needs is not resolved for this game build.
    #[error("pause menu hook unavailable: {0}")]
    Unavailable(String),
    /// Installing the hook failed.
    #[error("pause menu hook failed: {0}")]
    HookFailed(String),
}

/// A game-specific integration that puts the settings menu into the native pause screen.
///
/// Implementations live next to the game's other hooks (they need address-library ids for
/// the pause menu's build-entries and on-select functions). The settings menu only calls
/// these methods; it never touches game memory itself.
pub trait PauseMenuAdapter: Send + Sync {
    /// Short name for logs ("fable-native").
    fn name(&self) -> &str;

    /// `true` when every hook the adapter needs resolved for the running game build.
    fn is_available(&self) -> bool;

    /// Adds `entry` to the pause menu. `on_select` must be called when the player picks it.
    fn install(
        &self,
        entry: &PauseMenuEntry,
        on_select: PauseMenuSelect,
    ) -> Result<(), PauseMenuError>;

    /// Removes the entry and unhooks. Called when the menu is uninstalled or the runtime
    /// shuts down; must be safe to call when `install` failed.
    fn uninstall(&self);

    /// Native menu ids (as sent in menu events) that count as the pause screen. Lets the
    /// adapter tell the overlay which menu event means "pause menu".
    fn pause_menu_ids(&self) -> Vec<String> {
        Vec::new()
    }
}

/// What the menu ended up using; logged once at install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PauseMenuAttachment {
    /// The native adapter added an entry.
    Native(String),
    /// The overlay hint is shown while the pause menu is open.
    OverlayHint,
    /// Hotkey only.
    HotkeyOnly,
}

/// Picks native or overlay integration for `mode`.
#[must_use]
pub fn choose_attachment(
    mode: PauseMenuMode,
    adapter: Option<&dyn PauseMenuAdapter>,
) -> PauseMenuAttachment {
    match (mode, adapter) {
        (PauseMenuMode::Off, _) => PauseMenuAttachment::HotkeyOnly,
        (PauseMenuMode::Auto, Some(a)) if a.is_available() => {
            PauseMenuAttachment::Native(a.name().to_owned())
        }
        _ => PauseMenuAttachment::OverlayHint,
    }
}
