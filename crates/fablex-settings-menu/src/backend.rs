//! Where the menu reads mod settings and sends changes.

use fablex_script::{ConfigChangeSource, ModSettings, ScriptHost};
use serde_json::Value;

/// Source of the mods shown in the menu and sink for the values the player picks.
///
/// The in-game implementation is [`ScriptHost`]; tests can supply their own.
pub trait SettingsBackend: Send + Sync {
    /// Mods with a valid `config.ui.toml`, in load order, with their current values.
    fn mods(&self) -> Vec<ModSettings>;

    /// Sets `key` of `mod_id` to `value` (`null` resets to the default). Returns the value
    /// actually stored after clamping, or a message for the player.
    fn set(&self, mod_id: &str, key: &str, value: Value) -> Result<Value, String>;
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
