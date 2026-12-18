//! Where the menu reads mod settings, live mod status, and sends player changes.

use fablex_script::{ConfigChangeSource, ModSettings, ScriptHost};
use serde_json::Value;

/// Runtime lifecycle state of an installed mod shown on the F10 **Mod Status** page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModStatusKind {
    /// Loaded and running normally.
    Active,
    /// Skipped before or during boot (player toggle, missing IDs `FX-E304`, missing dependency `FX-E102`, plugin load failure `FX-E406`, etc.).
    Disabled,
    /// Temporarily paused by the frame/fault supervisor after repeated faults.
    Suspended,
    /// Permanently stopped for this session after fatal script/plugin faults (`FX-E401` / `FX-E402`).
    Quarantined,
}

impl ModStatusKind {
    /// Short human-readable badge text shown in the Mod Status list.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Disabled => "Disabled",
            Self::Suspended => "Suspended",
            Self::Quarantined => "Quarantined",
        }
    }
}

/// One row on the pinned F10 **Mod Status** view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModStatusEntry {
    /// Canonical `mod_id`.
    pub mod_id: String,
    /// Human-readable display name (`manifest.name`, or `mod_id` when manifest failed to parse).
    pub name: String,
    /// Mod version string (`"1.0.0"`, or `"unknown"` when manifest failed to parse).
    pub version: String,
    /// Current session lifecycle status.
    pub status: ModStatusKind,
    /// Plain-English explanation when the mod is disabled, suspended, or quarantined.
    pub reason: Option<String>,
    /// Trailing `FX-*` diagnostic codes associated with `reason` (e.g. `["FX-E304"]`).
    pub codes: Vec<String>,
    /// `true` when the mod has a Lua VM that can be reloaded live from the status view.
    pub has_lua: bool,
    /// `true` when `<mods_dir>/_config/disabled_mods.toml` marks this mod disabled for the next launch.
    pub disabled_next_boot: bool,
}

/// Source of the mods shown in the menu and sink for the values and actions the player picks.
///
/// Bare [`ScriptHost`] implements the config-only subset; `fablex-stage` wraps [`ScriptHost`]
/// with full boot catalog, Lua reload, `_config/disabled_mods.toml` toggle, and support-summary export.
pub trait SettingsBackend: Send + Sync {
    /// Mods with a valid `config.ui.toml`, in load order, with their current values.
    fn mods(&self) -> Vec<ModSettings>;

    /// Sets `key` of `mod_id` to `value` (`null` resets to the default). Returns the value
    /// actually stored after clamping, or a message for the player.
    fn set(&self, mod_id: &str, key: &str, value: Value) -> Result<Value, String>;

    /// Whether to pin the **Mod Status** entry at the top of the left sidebar (even when zero
    /// mods ship `config.ui.toml`).
    fn has_status_page(&self) -> bool {
        !self.mod_statuses().is_empty()
    }

    /// Snapshot of all discovered mods (active, disabled, suspended, quarantined) for **Mod Status**.
    fn mod_statuses(&self) -> Vec<ModStatusEntry> {
        Vec::new()
    }

    /// Reloads `mod_id`'s Lua 5.4 VM from disk (`[Reload Lua]`).
    fn reload_lua_mod(&self, _mod_id: &str) -> Result<(), String> {
        Err("Lua reload is not available in this context.".to_owned())
    }

    /// Persists whether `mod_id` should be skipped on the next game launch (`_config/disabled_mods.toml`).
    fn set_mod_disabled_next_boot(&self, _mod_id: &str, _disabled: bool) -> Result<(), String> {
        Err("Next-boot mod toggle is not available in this context.".to_owned())
    }

    /// Writes a plain-text support summary (`_runtime/logs/support_summary.txt`) and returns its path.
    fn export_support_summary(&self) -> Result<String, String> {
        Err("Support summary export is not available in this context.".to_owned())
    }
}

impl SettingsBackend for ScriptHost {
    fn mods(&self) -> Vec<ModSettings> {
        self.mods_with_settings()
    }

    fn set(&self, mod_id: &str, key: &str, value: Value) -> Result<Value, String> {
        self.set_mod_config_value(mod_id, key, value, ConfigChangeSource::Menu)
            .map_err(|e| e.to_string())
    }
}
