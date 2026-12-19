//! Live per-mod configuration: dotted-key writes validated against `config.ui.toml`,
//! persisted as a minimal user override, and announced on the `config.changed` event.
//!
//! `fablex.config.set` in Lua and the optional settings menu (through
//! `ScriptHost::set_mod_config_value`) share one code path, so a value set from either place
//! is clamped the same way and every listener sees the same event.

use std::path::Path;
use std::sync::Arc;

use fablex_sdk::{
    changed_leaf_keys, diff_against_defaults, get_dotted, set_dotted, ConfigPathError,
    ConfigUiDocument, ConfigValueError,
};
use serde::Serialize;
use serde_json::{json, Map as JsonMap, Value as JsonValue};

use crate::runtime::{HostShared, ModVmHandle};

/// Event topic emitted once per changed key, on the shared event bus.
///
/// Payload: `{ mod_id, key, value, old_value, source }`. `value` is `null` when the key was
/// removed. Lua mods usually listen with `fablex.config.on_change`.
pub const CONFIG_CHANGED_TOPIC: &str = "config.changed";

/// Who changed a config value; sent as `source` in the [`CONFIG_CHANGED_TOPIC`] payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigChangeSource {
    /// The mod's own script (`fablex.config.set`).
    Script,
    /// The in-game settings menu.
    Menu,
    /// `fablex.config.reload` picked up an edited file.
    Reload,
}

impl ConfigChangeSource {
    /// Name used in the event payload.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Script => "script",
            Self::Menu => "menu",
            Self::Reload => "reload",
        }
    }
}

/// Why a config value could not be changed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ConfigSetError {
    /// No loaded mod has this id.
    #[error("no loaded mod '{0}'")]
    UnknownMod(String),
    /// The key is malformed or runs through a non-table value.
    #[error(transparent)]
    Path(#[from] ConfigPathError),
    /// `config.ui.toml` declares the key and the value does not fit it.
    #[error("invalid value for '{key}': {source}")]
    InvalidValue {
        /// Dotted key.
        key: String,
        /// What was wrong.
        #[source]
        source: ConfigValueError,
    },
    /// The user override file could not be written; the change was rolled back.
    #[error("config save failed: {0}")]
    Save(String),
}

/// Settings data the menu needs for one mod.
#[derive(Debug, Clone)]
pub struct ModSettings {
    /// Mod id.
    pub mod_id: String,
    /// Manifest display name.
    pub name: String,
    /// Parsed `config.ui.toml`.
    pub ui: Arc<ConfigUiDocument>,
    /// `config.defaults.toml` as JSON.
    pub defaults: JsonMap<String, JsonValue>,
    /// Current effective values (defaults merged with the user override).
    pub values: JsonMap<String, JsonValue>,
}

/// Static config inputs of a mod, read once when its VM boots.
#[derive(Debug, Default)]
pub(crate) struct ModConfigSource {
    pub defaults: JsonMap<String, JsonValue>,
    pub ui: Option<Arc<ConfigUiDocument>>,
}

impl ModConfigSource {
    /// Reads `config.defaults.toml` and `config.ui.toml` (plus an optional `config.ui.<lang>.toml`
    /// translation sidecar when `lang` is set, `#285`). A missing or broken file leaves that part
    /// empty: `fablex check` reports broken files to the author.
    pub fn load_with_language(mod_dir: Option<&Path>, lang: Option<&str>) -> Self {
        let Some(dir) = mod_dir else {
            return Self::default();
        };
        let defaults = match ConfigUiDocument::load_defaults(dir) {
            Ok(JsonValue::Object(m)) => m,
            _ => JsonMap::new(),
        };
        let ui = match ConfigUiDocument::load_localized(dir, lang) {
            Ok(Some(doc)) if doc.validate_structure().is_empty() => Some(Arc::new(doc)),
            Ok(Some(_)) => {
                tracing::warn!(
                    mod_dir = %dir.display(),
                    "config.ui.toml has structural errors (run `fablex check`); settings menu page and value checks disabled"
                );
                None
            }
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(mod_dir = %dir.display(), error = %e, "config.ui.toml unreadable");
                None
            }
        };
        Self { defaults, ui }
    }
}

/// Sets `key` for `vm`, persists the user override and emits [`CONFIG_CHANGED_TOPIC`].
///
/// - Keys declared in `config.ui.toml` are validated and clamped with
///   [`ConfigUiDocument::coerce_user_value`]; undeclared keys are stored as given.
/// - `null` resets the key to its default (or removes it when there is no default).
/// - Returns the value actually stored. No event is sent when nothing changed.
pub(crate) fn apply_config_change(
    shared: &HostShared,
    vm: &ModVmHandle,
    key: &str,
    value: JsonValue,
    source: ConfigChangeSource,
) -> Result<JsonValue, ConfigSetError> {
    let value = if value.is_null() {
        get_dotted(&vm.config_source.defaults, key)
            .cloned()
            .unwrap_or(JsonValue::Null)
    } else {
        match vm.config_source.ui.as_deref() {
            Some(doc) => match doc.coerce_user_value(key, &value) {
                Ok(v) => v,
                Err(ConfigValueError::UnknownKey(_)) => value,
                Err(source) => {
                    return Err(ConfigSetError::InvalidValue {
                        key: key.to_owned(),
                        source,
                    })
                }
            },
            None => value,
        }
    };

    let old = {
        let mut guard = vm.config.write().unwrap_or_else(|e| e.into_inner());
        let old = set_dotted(&mut guard, key, value.clone())?;
        if old.as_ref() == Some(&value) || (old.is_none() && value.is_null()) {
            return Ok(value);
        }
        if let Some(ref dir) = shared.config_override_dir {
            let diff = diff_against_defaults(&guard, &vm.config_source.defaults);
            // #290: enqueue onto the debounced background writer instead of flushing synchronously
            // on the frame thread. Write errors log FX-W414 once and keep the value in memory.
            shared
                .config_writer
                .enqueue(dir, &vm.mod_id, JsonValue::Object(diff));
        }
        old
    };

    emit_change(
        shared,
        &vm.mod_id,
        key,
        &value,
        old.as_ref().unwrap_or(&JsonValue::Null),
        source,
    );
    Ok(value)
}

/// Replaces `vm`'s effective config with `fresh` and emits one event per changed key.
pub(crate) fn replace_config(
    shared: &HostShared,
    vm: &ModVmHandle,
    fresh: JsonMap<String, JsonValue>,
    source: ConfigChangeSource,
) {
    let (before, changed) = {
        let mut guard = vm.config.write().unwrap_or_else(|e| e.into_inner());
        let changed = changed_leaf_keys(&guard, &fresh);
        let before = std::mem::replace(&mut *guard, fresh);
        (before, changed)
    };
    if changed.is_empty() {
        return;
    }
    let after = vm.config.read().unwrap_or_else(|e| e.into_inner()).clone();
    for key in changed {
        let new = get_dotted(&after, &key).cloned().unwrap_or(JsonValue::Null);
        let old = get_dotted(&before, &key)
            .cloned()
            .unwrap_or(JsonValue::Null);
        emit_change(shared, &vm.mod_id, &key, &new, &old, source);
    }
}

fn emit_change(
    shared: &HostShared,
    mod_id: &str,
    key: &str,
    value: &JsonValue,
    old: &JsonValue,
    source: ConfigChangeSource,
) {
    let payload = json!({
        "mod_id": mod_id,
        "key": key,
        "value": value,
        "old_value": old,
        "source": source.as_str(),
    });
    if let Err(e) = shared.event_bus.emit(CONFIG_CHANGED_TOPIC, &payload) {
        tracing::warn!(mod_id, key, error = %e, "config.changed listeners not run");
    }
}

/// `true` when `key` is `filter` or lies under it (`"cheats"` matches `"cheats.scale"`).
#[must_use]
pub(crate) fn key_matches(filter: &str, key: &str) -> bool {
    key == filter
        || (key.len() > filter.len()
            && key.starts_with(filter)
            && key.as_bytes()[filter.len()] == b'.')
}

#[cfg(test)]
mod tests {
    use super::key_matches;

    #[test]
    fn key_filter_matches_whole_segments() {
        assert!(key_matches("cheats", "cheats"));
        assert!(key_matches("cheats", "cheats.scale"));
        assert!(!key_matches("cheats", "cheatsheet"));
        assert!(!key_matches("cheats.scale", "cheats"));
    }
}
