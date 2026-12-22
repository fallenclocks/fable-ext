//! Live per-mod configuration: dotted-key writes validated against `config.ui.toml`,
//! persisted as a minimal user override, and announced on the `config.changed` event.
//!
//! `fablex.config.set` in Lua and the optional settings menu (through
//! `ScriptHost::set_mod_config_value`) share one code path, so a value set from either place
//! is clamped the same way and every listener sees the same event.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fablex_sdk::{
    changed_leaf_keys, diff_against_defaults, get_dotted, save_user_config_override, set_dotted,
    ConfigPathError, ConfigUiDocument, ConfigValueError,
};
use serde::Serialize;
use serde_json::{json, Map as JsonMap, Value as JsonValue};

use crate::runtime::{HostShared, ModVmHandle};

/// How long a changed setting waits before it is written to `_config/<mod_id>.toml` (`#290`).
pub const DEFAULT_CONFIG_WRITE_DEBOUNCE: Duration = Duration::from_millis(80);

/// Shortest time between two writes while settings keep changing, so a mod that changes a
/// value every frame costs about one write per second.
const MIN_WRITE_INTERVAL: Duration = Duration::from_secs(1);

/// A co-save or settings write that takes longer than this gets a log line (`#291`).
pub const SLOW_WRITE: Duration = Duration::from_millis(50);

/// Logs a finished co-save or settings write (`what`) if it took longer than [`SLOW_WRITE`].
pub fn log_slow_write(what: &str, path: &Path, took: Duration) {
    if let Some(message) = slow_write_message(what, path, took) {
        tracing::info!(target: "fablex-timing", "{message}");
    }
}

fn slow_write_message(what: &str, path: &Path, took: Duration) -> Option<String> {
    if took <= SLOW_WRITE {
        return None;
    }
    let bytes = std::fs::metadata(path).map_or(0, |m| m.len());
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    Some(format!(
        "Writing the {what} '{file}' ({bytes} bytes) took {} ms",
        took.as_millis()
    ))
}

struct CoalescerInner {
    pending: BTreeMap<String, JsonMap<String, JsonValue>>,
    deadline: Option<Instant>,
    last_write: Option<Instant>,
    flush_waiters: u64,
    completed_flush: u64,
    writing: bool,
    shutdown: bool,
}

/// Off-frame-thread debounced writer for `<mods_dir>/_config/<mod_id>.toml` (`#290`).
///
/// Rapid slider drags or scripted `fablex.config.set()` bursts coalesce into a single atomic
/// disk write per mod without stalling the render/simulation thread.
pub(crate) struct ConfigWriteCoalescer {
    state: Arc<(Mutex<CoalescerInner>, Condvar)>,
    debounce: Duration,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl ConfigWriteCoalescer {
    pub fn spawn(override_dir: PathBuf, debounce: Duration) -> Self {
        let state = Arc::new((
            Mutex::new(CoalescerInner {
                pending: BTreeMap::new(),
                deadline: None,
                last_write: None,
                flush_waiters: 0,
                completed_flush: 0,
                writing: false,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        let handle = std::thread::Builder::new()
            .name("fablex-cfg-writer".to_owned())
            .spawn(move || {
                let (lock, cv) = &*worker_state;
                // Mods whose last write failed: only the first failure in a row is logged.
                let mut failing = BTreeSet::new();
                loop {
                    let batch: BTreeMap<String, JsonMap<String, JsonValue>>;
                    let flush_target: u64;
                    let exiting: bool;
                    {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            let force_flush = guard.flush_waiters > guard.completed_flush;
                            if guard.shutdown || force_flush {
                                break;
                            }
                            if let Some(deadline) = guard.deadline {
                                let now = Instant::now();
                                if now >= deadline {
                                    break;
                                }
                                let wait = deadline.saturating_duration_since(now);
                                let (g, _) = cv
                                    .wait_timeout(guard, wait)
                                    .unwrap_or_else(|e| e.into_inner());
                                guard = g;
                            } else {
                                guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                            }
                        }
                        batch = std::mem::take(&mut guard.pending);
                        guard.deadline = None;
                        flush_target = guard.flush_waiters;
                        exiting = guard.shutdown;
                        if !batch.is_empty() {
                            guard.last_write = Some(Instant::now());
                            guard.writing = true;
                        }
                    }

                    for (mod_id, diff) in batch {
                        let started = Instant::now();
                        if let Err(err) = save_user_config_override(
                            &override_dir,
                            &mod_id,
                            &JsonValue::Object(diff),
                        ) {
                            if failing.insert(mod_id.clone()) {
                                tracing::warn!(
                                    mod_id = %mod_id,
                                    error = %err,
                                    "Could not save this mod's settings to _config. They stay in use until the game closes, and the next change tries again."
                                );
                            }
                        } else {
                            failing.remove(&mod_id);
                            let path = override_dir.join(format!("{mod_id}.toml"));
                            log_slow_write("mod settings", &path, started.elapsed());
                        }
                    }

                    {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        guard.writing = false;
                        if flush_target > guard.completed_flush && guard.pending.is_empty() {
                            guard.completed_flush = flush_target;
                            cv.notify_all();
                        }
                        if exiting && guard.pending.is_empty() {
                            guard.completed_flush = guard.flush_waiters;
                            cv.notify_all();
                            break;
                        }
                    }
                }
            })
            .ok();
        Self {
            state,
            debounce,
            worker: Mutex::new(handle),
        }
    }

    pub fn enqueue(&self, mod_id: String, diff: JsonMap<String, JsonValue>) {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending.insert(mod_id, diff);
        // The first change sets the deadline. Moving it with every change would put off the
        // write for as long as a mod keeps changing a value.
        if guard.deadline.is_none() {
            let soon = Instant::now() + self.debounce;
            let spaced = guard.last_write.map(|t| t + MIN_WRITE_INTERVAL);
            guard.deadline = Some(spaced.map_or(soon, |t| t.max(soon)));
        }
        cv.notify_all();
    }

    pub fn flush(&self) {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.pending.is_empty() && !guard.writing {
            return;
        }
        guard.flush_waiters = guard.flush_waiters.saturating_add(1);
        let target = guard.flush_waiters;
        cv.notify_all();
        while guard.completed_flush < target {
            guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for ConfigWriteCoalescer {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.state;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            cv.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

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

/// Writes queued settings to disk now, so the files on disk are current.
pub(crate) fn flush_pending_writes(shared: &HostShared) {
    let writer = shared
        .config_writer
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(writer) = writer {
        writer.flush();
    }
}

/// Static config inputs of a mod, read once when its VM boots.
#[derive(Debug, Default)]
pub(crate) struct ModConfigSource {
    pub defaults: JsonMap<String, JsonValue>,
    pub ui: Option<Arc<ConfigUiDocument>>,
}

impl ModConfigSource {
    /// Reads `config.defaults.toml` and `config.ui.toml` (applying `locales/<lang>.toml` when
    /// `locale` is set). A missing or broken file leaves that part empty: `fablex check` reports
    /// broken files to the author.
    pub fn load_with_locale(mod_dir: Option<&Path>, locale: Option<&str>) -> Self {
        let Some(dir) = mod_dir else {
            return Self::default();
        };
        let defaults = match ConfigUiDocument::load_defaults(dir) {
            Ok(JsonValue::Object(m)) => m,
            _ => JsonMap::new(),
        };
        let ui = match ConfigUiDocument::load_localized(dir, locale) {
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
    let (defaults_val, ui_doc) = {
        let src = vm.config_source.read().unwrap_or_else(|e| e.into_inner());
        (get_dotted(&src.defaults, key).cloned(), src.ui.clone())
    };
    let value = if value.is_null() {
        defaults_val.unwrap_or(JsonValue::Null)
    } else {
        match ui_doc.as_deref() {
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

    let (old, pending_async_diff) = {
        let mut guard = vm.config.write().unwrap_or_else(|e| e.into_inner());
        let old = set_dotted(&mut guard, key, value.clone())?;
        if old.as_ref() == Some(&value) || (old.is_none() && value.is_null()) {
            return Ok(value);
        }
        let mut async_diff = None;
        if let Some(ref dir) = shared.config_override_dir {
            let src = vm.config_source.read().unwrap_or_else(|e| e.into_inner());
            let diff = diff_against_defaults(&guard, &src.defaults);
            drop(src);
            let coalescer = shared
                .config_writer
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if coalescer.is_some() {
                async_diff = Some((coalescer, diff));
            } else if let Err(e) =
                save_user_config_override(dir, &vm.mod_id, &JsonValue::Object(diff))
            {
                let _ = set_dotted(&mut guard, key, old.clone().unwrap_or(JsonValue::Null));
                return Err(ConfigSetError::Save(e.to_string()));
            }
        }
        (old, async_diff)
    };

    if let Some((Some(coalescer), diff)) = pending_async_diff {
        coalescer.enqueue(vm.mod_id.clone(), diff);
    }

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

/// Replaces `vm`'s effective config with `fresh`, emits one event per changed key, and returns
/// the number of changed keys.
pub(crate) fn replace_config(
    shared: &HostShared,
    vm: &ModVmHandle,
    fresh: JsonMap<String, JsonValue>,
    source: ConfigChangeSource,
) -> usize {
    let (before, changed) = {
        let mut guard = vm.config.write().unwrap_or_else(|e| e.into_inner());
        let changed = changed_leaf_keys(&guard, &fresh);
        let before = std::mem::replace(&mut *guard, fresh);
        (before, changed)
    };
    let count = changed.len();
    if count == 0 {
        return 0;
    }
    let after = vm.config.read().unwrap_or_else(|e| e.into_inner()).clone();
    for key in changed {
        let new = get_dotted(&after, &key).cloned().unwrap_or(JsonValue::Null);
        let old = get_dotted(&before, &key)
            .cloned()
            .unwrap_or(JsonValue::Null);
        emit_change(shared, &vm.mod_id, &key, &new, &old, source);
    }
    count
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
    if let Err(e) = shared.emit_event(CONFIG_CHANGED_TOPIC, payload) {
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

    #[test]
    fn only_slow_writes_are_logged() {
        use super::{slow_write_message, Duration, SLOW_WRITE};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("slot1.fablex");
        std::fs::write(&file, [0u8; 1234]).unwrap();
        assert_eq!(slow_write_message("co-save", &file, SLOW_WRITE), None);
        assert_eq!(
            slow_write_message("co-save", &file, Duration::from_millis(80)).unwrap(),
            "Writing the co-save 'slot1.fablex' (1234 bytes) took 80 ms"
        );
    }
}
