//! Installs the optional mod settings menu (`fablex-settings-menu`) once mods are loaded.
//!
//! The menu needs the overlay (`[ui] overlay_enabled = true`) and can be turned off with
//! `[settings_menu] enabled = false` in `FableExtMods/_config/fablex.toml`. Nothing else in
//! the runtime depends on it.

use std::path::Path;
use std::sync::{Arc, Mutex};

use fablex_script::ScriptHost;
use fablex_settings_menu::{install, InstalledMenu, MenuOptions, PauseMenuAdapter};
use forzatech_bridge::ForzaTechBridge;

static INSTALLED: Mutex<Option<InstalledMenu>> = Mutex::new(None);

/// What happened; turned into one runtime log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuInstallOutcome {
    /// Overlay off, so no menu.
    OverlayOff,
    /// `[settings_menu] enabled = false`.
    Disabled,
    /// Installed; how it attached to the pause screen and which hotkey opens it.
    Installed {
        /// `native:<adapter>`, `overlay_hint` or `hotkey_only`.
        attachment: String,
        /// Hotkey, if any.
        hotkey: Option<String>,
    },
    /// The overlay refused the window.
    Failed(String),
}

/// Reads options from `<mods_dir>/_config/fablex.toml` and installs the menu.
///
/// `adapter` is the game's native pause-menu integration once one exists (none before the
/// game ships). Returns the outcome and an optional warning about the options table.
pub fn install_from_config(
    mods_dir: &Path,
    overlay_enabled: bool,
    bridge: &ForzaTechBridge,
    script_host: &Arc<ScriptHost>,
    adapter: Option<Arc<dyn PauseMenuAdapter>>,
) -> (MenuInstallOutcome, Option<String>) {
    let root = std::fs::read_to_string(mods_dir.join("_config").join("fablex.toml"))
        .ok()
        .and_then(|raw| toml::from_str::<toml::Value>(&raw).ok());
    let (options, warning) = MenuOptions::from_fablex_toml(root.as_ref());
    if !overlay_enabled {
        return (MenuInstallOutcome::OverlayOff, warning);
    }
    if !options.enabled {
        return (MenuInstallOutcome::Disabled, warning);
    }
    let backend = Arc::clone(script_host) as Arc<dyn fablex_settings_menu::SettingsBackend>;
    let outcome = match install(bridge.overlay_ui(), backend, &options, adapter) {
        Ok(menu) => {
            let attachment = match menu.attachment() {
                fablex_settings_menu::PauseMenuAttachment::Native(n) => format!("native:{n}"),
                fablex_settings_menu::PauseMenuAttachment::OverlayHint => "overlay_hint".into(),
                fablex_settings_menu::PauseMenuAttachment::HotkeyOnly => "hotkey_only".into(),
            };
            let hotkey = menu.hotkey().map(|k| k.to_string());
            *INSTALLED.lock().unwrap_or_else(|e| e.into_inner()) = Some(menu);
            MenuInstallOutcome::Installed { attachment, hotkey }
        }
        Err(e) => MenuInstallOutcome::Failed(e.to_string()),
    };
    (outcome, warning)
}

/// Removes the menu (runtime shutdown).
pub fn uninstall() {
    INSTALLED.lock().unwrap_or_else(|e| e.into_inner()).take();
}
