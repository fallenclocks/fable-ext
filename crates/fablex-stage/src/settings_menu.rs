//! Installs the optional mod settings menu (`fablex-settings-menu`) once mods are loaded,
//! wiring the pinned **Mod Status** view to live Lua/supervisor status, `[Reload script]`,
//! `_config/disabled_mods.toml` persistence, and `_runtime/logs/support_summary.txt` export.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fablex_scene::plugin_crashes::PluginCrashes;
use fablex_scene::ResolvedMod;
use fablex_script::{
    ConfigChangeSource, ModSettings, ModVmStatus, ScriptHost, SupervisorState, CONFIG_CHANGED_TOPIC,
};
use fablex_sdk::{
    diff_against_defaults, get_dotted, load_mod_config, save_user_config_override, set_dotted,
    ConfigUiDocument, ConfigValueError,
};
use fablex_settings_menu::{
    install, CoreSettingsSnapshot, InstalledMenu, MenuOptions, ModProfilerEntry, ModProfilerKind,
    ModStatusEntry, ModStatusKind, PauseMenuAdapter, SettingsBackend, StartupPhaseTiming,
};
use forzatech_bridge::ForzaTechBridge;
use serde_json::{json, Map as JsonMap, Value};

use crate::boot::{load_user_disabled_mods, set_user_mod_disabled};
use crate::notices::{NoticeQueue, NoticeSeverity};
use crate::timing::NativeTimings;

static INSTALLED: Mutex<Option<InstalledMenu>> = Mutex::new(None);

/// Placeholder replacing scrubbed local user profile directories in `support_summary.txt`.
const REDACTED_PROFILE: &str = "<USER_PROFILE>";

/// Static boot-time record for one discovered mod (active or disabled) fed into **Mod Status**.
#[derive(Debug, Clone)]
pub struct ModCatalogEntry {
    /// Canonical `mod_id`.
    pub mod_id: String,
    /// Human-readable display name.
    pub name: String,
    /// SemVer version (or `"unknown"` if manifest failed to parse).
    pub version: String,
    /// `true` when this mod was disabled before or during Stage 0/Stage 1 boot.
    pub boot_disabled: bool,
    /// Plain-English boot disable reason, if disabled.
    pub boot_reason: Option<String>,
    /// Associated `FX-*` diagnostic codes from boot, if disabled.
    pub boot_codes: Vec<String>,
    /// `true` when the mod ships Lua scripts.
    pub has_lua: bool,
    /// 1-based position in the resolved load order, if active in the boot plan.
    pub load_order_index: Option<usize>,
    /// Short summary of tiers enabled by this mod in plain words (e.g. `"Data files + Script"`).
    pub tier_summary: String,
    /// Trust/privilege level in plain words (e.g. `"limited access"`).
    pub trust_level: String,
    /// Notable conflicts involving this mod (VFS overrides, patch conflicts, keybind collisions).
    pub conflicts: Vec<String>,
}

/// Live settings entry for a non-Lua (Tier 1 data/patch or Tier 3 native) mod with `config.ui.toml`.
struct NonLuaModConfig {
    mod_id: String,
    name: String,
    load_order_index: usize,
    ui: Arc<ConfigUiDocument>,
    defaults: JsonMap<String, Value>,
    values: Mutex<JsonMap<String, Value>>,
}

/// Live `SettingsBackend` backing the in-game F10 settings menu.
struct StageSettingsBackend {
    mods_dir: PathBuf,
    game_build_label: String,
    script_host: Arc<ScriptHost>,
    catalog: Vec<ModCatalogEntry>,
    load_order_index: BTreeMap<String, usize>,
    non_lua_configs: BTreeMap<String, NonLuaModConfig>,
    native_configs: Option<Arc<Mutex<BTreeMap<String, String>>>>,
    native_states: Option<Arc<Mutex<BTreeMap<String, SupervisorState>>>>,
    native_timings: Option<NativeTimings>,
    startup_phases: Vec<StartupPhaseTiming>,
    user_disabled: Mutex<BTreeSet<String>>,
    /// Left out at this start because their plugin crashed the game, and still will be.
    crashed: Mutex<BTreeSet<String>>,
    notices: Arc<NoticeQueue>,
}

impl StageSettingsBackend {
    #[allow(clippy::too_many_arguments)]
    fn new(
        mods_dir: PathBuf,
        game_build_label: String,
        script_host: Arc<ScriptHost>,
        catalog: Vec<ModCatalogEntry>,
        resolved_mods: &[ResolvedMod],
        disabled_mods: &BTreeSet<String>,
        native_configs: Option<Arc<Mutex<BTreeMap<String, String>>>>,
        native_states: Option<Arc<Mutex<BTreeMap<String, SupervisorState>>>>,
        native_timings: Option<NativeTimings>,
        startup_phases: Vec<StartupPhaseTiming>,
        ui_locale: Option<&str>,
        notices: Arc<NoticeQueue>,
    ) -> Self {
        let initial_disabled = load_user_disabled_mods(&mods_dir);
        let crashed = PluginCrashes::load(&mods_dir)
            .set_aside
            .into_keys()
            .filter(|id| disabled_mods.contains(id))
            .collect();
        let override_dir = mods_dir.join("_config");
        let loaded_lua: BTreeSet<String> = script_host.loaded_mod_ids().into_iter().collect();
        let mut load_order_index = BTreeMap::new();
        let mut non_lua_configs = BTreeMap::new();

        for (idx, m) in resolved_mods.iter().enumerate() {
            load_order_index.insert(m.mod_id.clone(), idx);
            if disabled_mods.contains(&m.mod_id) || loaded_lua.contains(&m.mod_id) {
                continue;
            }
            let Some(mod_dir) = m.mod_dir.as_deref() else {
                continue;
            };
            let ui = match ConfigUiDocument::load_localized(mod_dir, ui_locale) {
                Ok(Some(doc)) if doc.validate_structure().is_empty() => Arc::new(doc),
                _ => continue,
            };
            let defaults = match ConfigUiDocument::load_defaults(mod_dir) {
                Ok(Value::Object(map)) => map,
                _ => JsonMap::new(),
            };
            let values = match load_mod_config::<Value>(mod_dir, &override_dir, &m.mod_id) {
                Ok(Value::Object(map)) => map,
                _ => defaults.clone(),
            };
            non_lua_configs.insert(
                m.mod_id.clone(),
                NonLuaModConfig {
                    mod_id: m.mod_id.clone(),
                    name: m.manifest.name.clone(),
                    load_order_index: idx,
                    ui,
                    defaults,
                    values: Mutex::new(values),
                },
            );
        }

        Self {
            mods_dir,
            game_build_label,
            script_host,
            catalog,
            load_order_index,
            non_lua_configs,
            native_configs,
            native_states,
            native_timings,
            startup_phases,
            user_disabled: Mutex::new(initial_disabled),
            crashed: Mutex::new(crashed),
            notices,
        }
    }

    fn sync_native_config_toml(&self, mod_id: &str, values: &JsonMap<String, Value>) {
        let Some(ref shared) = self.native_configs else {
            return;
        };
        if let Ok(toml_val) = toml::Value::try_from(Value::Object(values.clone())) {
            if let Ok(rendered) = toml::to_string(&toml_val) {
                shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(mod_id.to_owned(), rendered);
            }
        }
    }

    fn latest_script_fault(&self, mod_id: &str) -> (Option<String>, Vec<String>) {
        let diags = self.script_host.diagnostics();
        if let Some(d) = diags
            .iter()
            .rev()
            .find(|d| d.mods.iter().any(|m| m == mod_id))
        {
            return (Some(d.what.clone()), vec![d.code.as_str().to_owned()]);
        }
        (None, Vec::new())
    }
}

fn load_core_settings_snapshot(mods_dir: &Path) -> CoreSettingsSnapshot {
    let mut snap = CoreSettingsSnapshot::default();
    let cfg_path = mods_dir.join("_config").join("fablex.toml");
    let Ok(raw) = fs::read_to_string(&cfg_path) else {
        return snap;
    };
    let Ok(val) = toml::from_str::<toml::Value>(&raw) else {
        return snap;
    };
    if let Some(ui) = val.get("ui") {
        if let Some(v) = ui.get("ui_scale").and_then(toml_as_f64) {
            snap.ui_scale = v;
        }
        if let Some(v) = ui.get("font_size").and_then(toml_as_f64) {
            snap.font_size = v;
        }
        if let Some(v) = ui.get("locale").and_then(toml::Value::as_str) {
            snap.locale = v.to_owned();
        }
        if let Some(v) = ui.get("console_enabled").and_then(toml::Value::as_bool) {
            snap.console_enabled = v;
        }
        if let Some(v) = ui.get("explorer_enabled").and_then(toml::Value::as_bool) {
            snap.explorer_enabled = v;
        }
        if let Some(v) = ui.get("gamepad_menu_chord").and_then(toml::Value::as_str) {
            snap.gamepad_menu_chord = v.to_owned();
        }
        if let Some(v) = ui.get("persist_layout").and_then(toml::Value::as_bool) {
            snap.persist_layout = v;
        }
    }
    if let Some(boot) = val.get("boot") {
        if let Some(v) = boot.get("safe_mode").and_then(toml::Value::as_str) {
            snap.safe_mode = v.to_owned();
        }
        if let Some(v) = boot.get("tick_source").and_then(toml::Value::as_str) {
            snap.tick_source = v.to_owned();
        }
        if let Some(v) = boot
            .get("stage1_fallback_seconds")
            .and_then(toml::Value::as_integer)
        {
            snap.stage1_fallback_seconds = v;
        }
    }
    if let Some(fx) = val.get("fablex") {
        if let Some(v) = fx.get("recon").and_then(toml::Value::as_bool) {
            snap.recon = v;
        }
    }
    if let Some(lua) = val.get("lua") {
        if let Some(v) = lua.get("frame_budget_ms").and_then(toml_as_f64) {
            snap.lua_frame_budget_ms = v;
        }
        if let Some(v) = lua.get("slow_mod_ms").and_then(toml_as_f64) {
            snap.lua_slow_mod_ms = v;
        }
        if let Some(v) = lua.get("throttle_slow_mods").and_then(toml::Value::as_bool) {
            snap.lua_throttle_slow_mods = v;
        }
    }
    if let Some(dev) = val.get("dev") {
        if let Some(v) = dev.get("hot_reload").and_then(toml::Value::as_bool) {
            snap.dev_hot_reload = v;
        }
    }
    snap
}

fn toml_as_f64(v: &toml::Value) -> Option<f64> {
    v.as_float().or_else(|| v.as_integer().map(|i| i as f64))
}

fn write_core_setting_atomic(
    mods_dir: &Path,
    section: &str,
    key: &str,
    value: &Value,
) -> Result<(), String> {
    let allowed = matches!(
        (section, key),
        (
            "ui",
            "ui_scale"
                | "font_size"
                | "locale"
                | "console_enabled"
                | "explorer_enabled"
                | "gamepad_menu_chord"
                | "persist_layout"
        ) | (
            "boot",
            "safe_mode" | "tick_source" | "stage1_fallback_seconds"
        ) | ("fablex", "recon")
            | (
                "lua",
                "frame_budget_ms" | "slow_mod_ms" | "throttle_slow_mods"
            )
            | ("dev", "hot_reload")
    );
    if !allowed {
        return Err(format!(
            "Unsupported FableExt core setting [{section}] {key}"
        ));
    }
    let toml_val = toml::Value::try_from(value.clone())
        .map_err(|e| format!("Invalid value for [{section}] {key}: {e}"))?;
    let cfg_dir = mods_dir.join("_config");
    fs::create_dir_all(&cfg_dir).map_err(|e| format!("create {}: {e}", cfg_dir.display()))?;
    let cfg_path = cfg_dir.join("fablex.toml");
    let mut root: toml::Table = fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|raw| toml::from_str::<toml::Table>(&raw).ok())
        .unwrap_or_default();
    let table_entry = root
        .entry(section.to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !table_entry.is_table() {
        *table_entry = toml::Value::Table(toml::Table::new());
    }
    if let Some(tbl) = table_entry.as_table_mut() {
        tbl.insert(key.to_owned(), toml_val);
    }
    let rendered = toml::to_string_pretty(&root).map_err(|e| format!("encode fablex.toml: {e}"))?;
    let tmp = cfg_dir.join(format!("fablex.toml.{}.tmp", std::process::id()));
    let started = std::time::Instant::now();
    fs::write(&tmp, rendered.as_bytes()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, &cfg_path) {
        let _ = fs::remove_file(&cfg_path);
        fs::rename(&tmp, &cfg_path).map_err(|e2| {
            let _ = fs::remove_file(&tmp);
            format!("replace {}: {err}; retry: {e2}", cfg_path.display())
        })?;
    }
    fablex_script::mod_config::log_slow_write("FableExt settings", &cfg_path, started.elapsed());
    Ok(())
}

impl SettingsBackend for StageSettingsBackend {
    fn mods(&self) -> Vec<ModSettings> {
        let mut combined: Vec<(usize, ModSettings)> = self
            .script_host
            .mods_with_settings()
            .into_iter()
            .map(|m| {
                let order = self
                    .load_order_index
                    .get(&m.mod_id)
                    .copied()
                    .unwrap_or(usize::MAX);
                (order, m)
            })
            .collect();

        for cfg in self.non_lua_configs.values() {
            let values = cfg.values.lock().unwrap_or_else(|e| e.into_inner()).clone();
            combined.push((
                cfg.load_order_index,
                ModSettings {
                    mod_id: cfg.mod_id.clone(),
                    name: cfg.name.clone(),
                    ui: Arc::clone(&cfg.ui),
                    defaults: cfg.defaults.clone(),
                    values,
                },
            ));
        }

        combined.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.mod_id.cmp(&b.1.mod_id)));
        combined.into_iter().map(|(_, m)| m).collect()
    }

    fn set(&self, mod_id: &str, key: &str, value: Value) -> Result<Value, String> {
        if self.script_host.mod_config(mod_id).is_some() {
            let stored = self
                .script_host
                .set_mod_config_value(mod_id, key, value, ConfigChangeSource::Menu)
                .map_err(|e| e.to_string())?;
            if let Some(full) = self.script_host.mod_config(mod_id) {
                self.sync_native_config_toml(mod_id, &full);
            }
            return Ok(stored);
        }

        let Some(cfg) = self.non_lua_configs.get(mod_id) else {
            return Err(format!("no loaded mod '{mod_id}'"));
        };
        let coerced = if value.is_null() {
            get_dotted(&cfg.defaults, key)
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            match cfg.ui.coerce_user_value(key, &value) {
                Ok(v) => v,
                Err(ConfigValueError::UnknownKey(_)) => value,
                Err(err) => return Err(format!("invalid value for '{key}': {err}")),
            }
        };

        let override_dir = self.mods_dir.join("_config");
        let (old, snapshot) = {
            let mut guard = cfg.values.lock().unwrap_or_else(|e| e.into_inner());
            let old = set_dotted(&mut guard, key, coerced.clone()).map_err(|e| e.to_string())?;
            if old.as_ref() == Some(&coerced) || (old.is_none() && coerced.is_null()) {
                return Ok(coerced);
            }
            let diff = diff_against_defaults(&guard, &cfg.defaults);
            if let Err(err) = save_user_config_override(&override_dir, mod_id, &Value::Object(diff))
            {
                let _ = set_dotted(&mut guard, key, old.clone().unwrap_or(Value::Null));
                return Err(format!("config save failed: {err}"));
            }
            (old, guard.clone())
        };

        self.sync_native_config_toml(mod_id, &snapshot);
        let payload = json!({
            "mod_id": mod_id,
            "key": key,
            "value": coerced,
            "old_value": old.unwrap_or(Value::Null),
            "source": ConfigChangeSource::Menu.as_str(),
        });
        let _ = self
            .script_host
            .event_bus()
            .emit(CONFIG_CHANGED_TOPIC, &payload);
        Ok(coerced)
    }

    fn has_status_page(&self) -> bool {
        true
    }

    fn mod_statuses(&self) -> Vec<ModStatusEntry> {
        let mut disabled_next = self
            .user_disabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        disabled_next.extend(
            self.crashed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .cloned(),
        );
        let loaded_lua: BTreeSet<String> = self.script_host.loaded_mod_ids().into_iter().collect();
        let native_states = self
            .native_states
            .as_ref()
            .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()).clone())
            .unwrap_or_default();

        self.catalog
            .iter()
            .map(|item| {
                let has_lua = item.has_lua || loaded_lua.contains(&item.mod_id);
                let (status, reason, codes) = if item.boot_disabled {
                    (
                        ModStatusKind::Disabled,
                        item.boot_reason.clone(),
                        item.boot_codes.clone(),
                    )
                } else {
                    let lua_state = self.script_host.mod_status(&item.mod_id);
                    let native_state = native_states.get(&item.mod_id).copied();
                    match (lua_state, native_state) {
                        (Some(ModVmStatus::Quarantined), _) => {
                            let (why, c) = self.latest_script_fault(&item.mod_id);
                            (
                                ModStatusKind::Quarantined,
                                Some(why.unwrap_or_else(|| {
                                    "Quarantined after Lua script fault".to_owned()
                                })),
                                if c.is_empty() {
                                    vec!["FX-E401".to_owned()]
                                } else {
                                    c
                                },
                            )
                        }
                        (_, Some(SupervisorState::Quarantined)) => (
                            ModStatusKind::Quarantined,
                            Some("Quarantined after native plugin fault".to_owned()),
                            vec!["FX-E401".to_owned()],
                        ),
                        (Some(ModVmStatus::Suspended), _) => (
                            ModStatusKind::Suspended,
                            Some("Temporarily suspended after repeated frame faults".to_owned()),
                            vec!["FX-W430".to_owned()],
                        ),
                        (_, Some(SupervisorState::Suspended { .. })) => (
                            ModStatusKind::Suspended,
                            Some(
                                "Temporarily suspended after repeated native plugin faults"
                                    .to_owned(),
                            ),
                            vec!["FX-W430".to_owned()],
                        ),
                        _ => (ModStatusKind::Active, None, Vec::new()),
                    }
                };
                ModStatusEntry {
                    mod_id: item.mod_id.clone(),
                    name: item.name.clone(),
                    version: item.version.clone(),
                    status,
                    reason,
                    codes,
                    has_lua,
                    disabled_next_boot: disabled_next.contains(&item.mod_id),
                    load_order_index: item.load_order_index,
                    tier_summary: item.tier_summary.clone(),
                    trust_level: item.trust_level.clone(),
                    conflicts: item.conflicts.clone(),
                }
            })
            .collect()
    }

    fn has_profiler_page(&self) -> bool {
        true
    }

    fn mod_profiler(&self) -> Option<fablex_settings_menu::ModProfilerSnapshot> {
        let mut snap = fablex_settings_menu::profiler_snapshot_from_host(&self.script_host);
        snap.startup_phases = self.startup_phases.clone();
        if let Some(ref timings_map) = self.native_timings {
            let native_states = self
                .native_states
                .as_ref()
                .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .unwrap_or_default();
            let guard = timings_map.lock().unwrap_or_else(|e| e.into_inner());
            for (mod_id, st) in guard.iter() {
                let status = match native_states.get(mod_id).copied() {
                    Some(SupervisorState::Quarantined) => ModStatusKind::Quarantined,
                    Some(SupervisorState::Suspended { .. }) => ModStatusKind::Suspended,
                    _ => ModStatusKind::Active,
                };
                snap.entries.push(ModProfilerEntry {
                    mod_id: mod_id.clone(),
                    kind: ModProfilerKind::Native,
                    avg_ms: st.avg_ms,
                    peak_ms: st.peak_ms,
                    last_ms: st.last_ms,
                    deferred: 0,
                    max_tick_wait_frames: 0,
                    overruns: 0,
                    throttle_interval: 1,
                    active_strikes: 0,
                    suspensions: 0,
                    status,
                });
            }
            snap.entries.sort_by(|a, b| {
                b.avg_ms
                    .partial_cmp(&a.avg_ms)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.mod_id.cmp(&b.mod_id))
            });
        }
        Some(snap)
    }

    fn has_core_settings_page(&self) -> bool {
        true
    }

    fn core_settings(&self) -> Option<CoreSettingsSnapshot> {
        Some(load_core_settings_snapshot(&self.mods_dir))
    }

    fn update_core_setting(&self, section: &str, key: &str, value: Value) -> Result<(), String> {
        write_core_setting_atomic(&self.mods_dir, section, key, &value)?;
        if section == "lua" {
            let mut fs = self.script_host.frame_settings();
            match key {
                "frame_budget_ms" => {
                    if let Some(ms) = value.as_f64().filter(|v| v.is_finite() && *v > 0.0) {
                        fs.budget = std::time::Duration::from_micros((ms * 1000.0).round() as u64);
                    }
                }
                "slow_mod_ms" => {
                    if let Some(ms) = value.as_f64().filter(|v| v.is_finite() && *v > 0.0) {
                        fs.slow_mod =
                            std::time::Duration::from_micros((ms * 1000.0).round() as u64);
                    }
                }
                "throttle_slow_mods" => {
                    if let Some(b) = value.as_bool() {
                        fs.throttle_slow_mods = b;
                    }
                }
                _ => {}
            }
            self.script_host.set_frame_settings(fs);
        }
        Ok(())
    }

    fn reload_lua_mod(&self, mod_id: &str) -> Result<(), String> {
        let frame = self.notices.current_frame();
        match self.script_host.reload_mod(mod_id) {
            Ok(()) => {
                let line = serde_json::json!({
                    "code": "FX-I020",
                    "level": "info",
                    "component": "settings-menu",
                    "mod_id": mod_id,
                    "reloaded": true,
                    "message": format!("Reloaded Lua scripts for '{mod_id}' from Mod Settings"),
                })
                .to_string();
                crate::runtime_log::enqueue_json(&self.mods_dir, &line);
                self.notices.push(
                    "FX-I020",
                    Some(mod_id.to_owned()),
                    NoticeSeverity::Info,
                    format!("Reloaded Lua scripts for '{mod_id}'"),
                    frame,
                );
                Ok(())
            }
            Err(diag) => {
                let line = serde_json::json!({
                    "code": diag.code.as_str(),
                    "level": "error",
                    "component": "settings-menu",
                    "mod_id": mod_id,
                    "reloaded": false,
                    "message": diag.what,
                    "why": diag.why,
                })
                .to_string();
                crate::runtime_log::enqueue_json(&self.mods_dir, &line);
                self.notices.push(
                    diag.code.as_str(),
                    Some(mod_id.to_owned()),
                    NoticeSeverity::Error,
                    format!("Lua reload failed for '{mod_id}': {}", diag.what),
                    frame,
                );
                Err(diag.what)
            }
        }
    }

    fn set_mod_disabled_next_boot(&self, mod_id: &str, disabled: bool) -> Result<(), String> {
        let updated = set_user_mod_disabled(&self.mods_dir, mod_id, disabled)?;
        *self.user_disabled.lock().unwrap_or_else(|e| e.into_inner()) = updated;
        if !disabled {
            PluginCrashes::forgive(&self.mods_dir, mod_id).map_err(|e| e.to_string())?;
            self.crashed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(mod_id);
        }
        Ok(())
    }

    fn export_support_summary(&self) -> Result<String, String> {
        let statuses = self.mod_statuses();
        write_support_summary(&self.mods_dir, &self.game_build_label, &statuses)
    }
}

/// Scrubs OS user profile directories (`USERPROFILE`, `HOME`, `<drive>:\Users\<name>`,
/// `/home/<name>`, `/Users/<name>`) before writing `support_summary.txt`.
#[must_use]
pub(crate) fn redact_user_paths(input: &str) -> String {
    let mut out = input.to_owned();
    for var in ["USERPROFILE", "HOME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim_end_matches(['\\', '/']);
            if trimmed.len() >= 4 {
                out = replace_ascii_case_insensitive(&out, trimmed, REDACTED_PROFILE);
                let fwd = trimmed.replace('\\', "/");
                out = replace_ascii_case_insensitive(&out, &fwd, REDACTED_PROFILE);
                let escaped = trimmed.replace('\\', "\\\\");
                out = replace_ascii_case_insensitive(&out, &escaped, REDACTED_PROFILE);
            }
        }
    }
    out = scrub_windows_user_paths(&out);
    scrub_unix_home_paths(&out)
}

fn is_path_terminator(b: u8) -> bool {
    matches!(
        b,
        b'\\'
            | b'/'
            | b'"'
            | b'\''
            | b' '
            | b'\t'
            | b'\r'
            | b'\n'
            | b','
            | b';'
            | b':'
            | b')'
            | b'}'
            | b']'
    )
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || haystack.len() < needle.len() {
        return haystack.to_owned();
    }
    let hay = haystack.as_bytes();
    let ndl = needle.as_bytes();
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0;
    while i < hay.len() {
        if i + ndl.len() <= hay.len() && hay[i..i + ndl.len()].eq_ignore_ascii_case(ndl) {
            out.push_str(replacement);
            i += ndl.len();
        } else {
            let ch = haystack[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn match_sep(bytes: &[u8], pos: usize) -> Option<usize> {
    if pos + 2 <= bytes.len() && &bytes[pos..pos + 2] == b"\\\\" {
        Some(2)
    } else if pos < bytes.len() && (bytes[pos] == b'\\' || bytes[pos] == b'/') {
        Some(1)
    } else {
        None
    }
}

fn scrub_windows_user_paths(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 9 < bytes.len() && bytes[i].is_ascii_alphabetic() && bytes[i + 1] == b':' {
            if let Some(sep1) = match_sep(bytes, i + 2) {
                let u_start = i + 2 + sep1;
                if u_start + 5 <= bytes.len()
                    && bytes[u_start..u_start + 5].eq_ignore_ascii_case(b"Users")
                {
                    if let Some(sep2) = match_sep(bytes, u_start + 5) {
                        let name_start = u_start + 5 + sep2;
                        let mut end = name_start;
                        while end < bytes.len() && !is_path_terminator(bytes[end]) {
                            end += 1;
                        }
                        if end > name_start {
                            out.push_str(REDACTED_PROFILE);
                            i = end;
                            continue;
                        }
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scrub_unix_home_paths(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        let prefix_len = if bytes[i..].starts_with(b"/home/") {
            Some(6)
        } else if bytes[i..].starts_with(b"/Users/") {
            Some(7)
        } else {
            None
        };
        if let Some(plen) = prefix_len {
            let name_start = i + plen;
            let mut end = name_start;
            while end < bytes.len() && !is_path_terminator(bytes[end]) {
                end += 1;
            }
            if end > name_start {
                out.push_str(REDACTED_PROFILE);
                i = end;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Writes a plain-text support summary to `<mods_dir>/_runtime/logs/support_summary.txt`
/// with local user profile paths scrubbed.
pub fn write_support_summary(
    mods_dir: &Path,
    game_build_label: &str,
    statuses: &[ModStatusEntry],
) -> Result<String, String> {
    let logs_dir = mods_dir.join("_runtime").join("logs");
    fs::create_dir_all(&logs_dir).map_err(|e| format!("create {}: {e}", logs_dir.display()))?;
    let out_path = logs_dir.join("support_summary.txt");

    let mut out = String::new();
    out.push_str(&format!(
        "FableExt Support Summary (v{}, commit {})\n",
        env!("CARGO_PKG_VERSION"),
        crate::boot_state::build_commit_hash()
            .as_deref()
            .unwrap_or("unknown")
    ));
    out.push_str(&format!("Game Build: {game_build_label}\n"));
    out.push_str(&format!(
        "Mods Folder: {}\n\n",
        redact_user_paths(&mods_dir.display().to_string())
    ));
    out.push_str(&format!("Mods ({} discovered):\n", statuses.len()));
    if statuses.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for s in statuses {
            let next_tag = if s.disabled_next_boot {
                " [disabled next boot]"
            } else {
                ""
            };
            match (&s.reason, s.codes.is_empty()) {
                (Some(reason), false) => {
                    out.push_str(&format!(
                        "  - [{}] {} ({} v{}){}: {} ({})\n",
                        s.status.label(),
                        s.name,
                        s.mod_id,
                        s.version,
                        next_tag,
                        redact_user_paths(reason),
                        s.codes.join(", ")
                    ));
                }
                (Some(reason), true) => {
                    out.push_str(&format!(
                        "  - [{}] {} ({} v{}){}: {}\n",
                        s.status.label(),
                        s.name,
                        s.mod_id,
                        s.version,
                        next_tag,
                        redact_user_paths(reason)
                    ));
                }
                (None, _) => {
                    out.push_str(&format!(
                        "  - [{}] {} ({} v{}){}\n",
                        s.status.label(),
                        s.name,
                        s.mod_id,
                        s.version,
                        next_tag
                    ));
                }
            }
        }
    }

    let plain_log = logs_dir.join(crate::runtime_log::CURRENT_TEXT_LOG_FILE);
    if let Ok(raw) = fs::read_to_string(&plain_log) {
        let tail: Vec<&str> = raw.lines().rev().take(25).collect();
        if !tail.is_empty() {
            out.push_str("\nRecent Log Lines (fablex.log):\n");
            for line in tail.into_iter().rev() {
                out.push_str("  ");
                out.push_str(&redact_user_paths(line));
                out.push('\n');
            }
        }
    }

    fs::write(&out_path, out.as_bytes())
        .map_err(|e| format!("write {}: {e}", out_path.display()))?;
    Ok("_runtime/logs/support_summary.txt".to_owned())
}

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
#[allow(clippy::too_many_arguments)]
pub fn install_from_config(
    mods_dir: &Path,
    overlay_enabled: bool,
    bridge: &ForzaTechBridge,
    script_host: &Arc<ScriptHost>,
    catalog: Vec<ModCatalogEntry>,
    resolved_mods: &[ResolvedMod],
    disabled_mods: &BTreeSet<String>,
    native_configs: Option<Arc<Mutex<BTreeMap<String, String>>>>,
    native_states: Option<Arc<Mutex<BTreeMap<String, SupervisorState>>>>,
    native_timings: Option<NativeTimings>,
    startup_phases: Vec<StartupPhaseTiming>,
    ui_locale: Option<&str>,
    game_build_label: String,
    notices: Arc<NoticeQueue>,
    adapter: Option<Arc<dyn PauseMenuAdapter>>,
) -> (MenuInstallOutcome, Option<String>) {
    let root = fs::read_to_string(mods_dir.join("_config").join("fablex.toml"))
        .ok()
        .and_then(|raw| toml::from_str::<toml::Value>(&raw).ok());
    let (options, warning) = MenuOptions::from_fablex_toml(root.as_ref());
    if !overlay_enabled {
        return (MenuInstallOutcome::OverlayOff, warning);
    }
    if !options.enabled {
        return (MenuInstallOutcome::Disabled, warning);
    }
    let backend: Arc<dyn SettingsBackend> = Arc::new(StageSettingsBackend::new(
        mods_dir.to_path_buf(),
        game_build_label,
        Arc::clone(script_host),
        catalog,
        resolved_mods,
        disabled_mods,
        native_configs,
        native_states,
        native_timings,
        startup_phases,
        ui_locale,
        notices,
    ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timing::NativeTickStats;
    use fablex_bridge_api::{EngineBridge, MockEngineBridge};
    use fablex_scene::ModManifest;
    use fablex_script::ScriptHostOptions;
    use fablex_sdk::CoSaveStore;

    #[test]
    fn redact_user_paths_scrubs_windows_and_unix_profiles() {
        assert_eq!(
            redact_user_paths(r"C:\Users\Alice\Games\Fable\FableExtMods"),
            "<USER_PROFILE>\\Games\\Fable\\FableExtMods"
        );
        assert_eq!(
            redact_user_paths("/home/alice/.local/share/FableExtMods"),
            "<USER_PROFILE>/.local/share/FableExtMods"
        );
        assert_eq!(
            redact_user_paths("/Users/bob/Library/FableExtMods"),
            "<USER_PROFILE>/Library/FableExtMods"
        );
    }

    #[test]
    fn write_support_summary_redacts_mods_folder_and_recent_log_lines() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_mods = tmp.path().join("Users").join("FableExtMods");
        let logs = fake_mods.join("_runtime").join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join(crate::runtime_log::CURRENT_TEXT_LOG_FILE),
            "[INFO] Loaded C:\\Users\\SecretPlayer\\Fable\\FableExtMods\\hero\n\
             [WARN] Fallback /home/secretuser/mods/foo\n",
        )
        .unwrap();

        let rel = write_support_summary(&fake_mods, "1.0.0", &[]).expect("write summary");
        assert_eq!(rel, "_runtime/logs/support_summary.txt");
        let text = fs::read_to_string(logs.join("support_summary.txt")).unwrap();
        assert!(
            !text.contains("SecretPlayer"),
            "summary leaked Windows user:\n{text}"
        );
        assert!(
            !text.contains("secretuser"),
            "summary leaked Unix user:\n{text}"
        );
        assert!(text.contains(REDACTED_PROFILE));
    }

    #[test]
    fn stage_settings_backend_exposes_non_lua_configs_and_native_supervisor_status() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mods_dir = tmp.path().join("FableExtMods");
        let native_dir = mods_dir.join("native_tweaks");
        fs::create_dir_all(&native_dir).unwrap();
        fs::write(
            native_dir.join("config.defaults.toml"),
            "[general]\nenabled = true\nmultiplier = 1.5\n",
        )
        .unwrap();
        fs::write(
            native_dir.join("config.ui.toml"),
            r#"schema_version = 1

[[pages]]
id = "main"
label = "Main"

[[pages.sections]]
id = "general"
label = "General"

[[pages.sections.settings]]
type = "bool"
key = "general.enabled"
label = "Enabled"

[[pages.sections.settings]]
type = "float"
key = "general.multiplier"
label = "Multiplier"
min = 0.5
max = 3.0
step = 0.5
"#,
        )
        .unwrap();

        let bridge = Arc::new(MockEngineBridge::new());
        let script_host = Arc::new(ScriptHost::new(ScriptHostOptions {
            engine_bridge: bridge as Arc<dyn EngineBridge>,
            multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            config_override_dir: Some(mods_dir.join("_config")),
        }));

        let seen_events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let seen_clone = Arc::clone(&seen_events);
        let _ = script_host.event_bus().subscribe(
            "observer",
            CONFIG_CHANGED_TOPIC,
            Arc::new(move |_, payload| {
                seen_clone.lock().unwrap().push(payload.clone());
            }),
        );

        let manifest: ModManifest = serde_json::from_str(
            r#"{
              "schema_version": 1,
              "mod_id": "native_tweaks",
              "name": "Native Tweaks",
              "version": "1.0.0"
            }"#,
        )
        .unwrap();
        let resolved = vec![ResolvedMod {
            mod_id: "native_tweaks".to_owned(),
            priority: 0,
            manifest,
            mod_dir: Some(native_dir.clone()),
            real_path: None,
            source_mod_name: None,
        }];
        let catalog = vec![ModCatalogEntry {
            mod_id: "native_tweaks".to_owned(),
            name: "Native Tweaks".to_owned(),
            version: "1.0.0".to_owned(),
            boot_disabled: false,
            boot_reason: None,
            boot_codes: Vec::new(),
            has_lua: false,
            load_order_index: Some(1),
            tier_summary: "Native plugin".to_owned(),
            trust_level: "full access to your PC".to_owned(),
            conflicts: Vec::new(),
        }];
        let native_configs = Arc::new(Mutex::new(BTreeMap::new()));
        let native_states = Arc::new(Mutex::new(BTreeMap::from([(
            "native_tweaks".to_owned(),
            SupervisorState::Suspended { until_frame: 120 },
        )])));
        let mut timing = NativeTickStats::default();
        timing.avg_ms = 0.42;
        timing.peak_ms = 0.90;
        timing.last_ms = 0.35;
        let native_timings = Arc::new(Mutex::new(BTreeMap::from([(
            "native_tweaks".to_owned(),
            timing,
        )])));
        let startup_phases = vec![StartupPhaseTiming {
            name: "Stage 0: total".to_owned(),
            duration_ms: 12.5,
        }];

        let backend = StageSettingsBackend::new(
            mods_dir.clone(),
            "1.0.0".to_owned(),
            Arc::clone(&script_host),
            catalog,
            &resolved,
            &BTreeSet::new(),
            Some(Arc::clone(&native_configs)),
            Some(Arc::clone(&native_states)),
            Some(Arc::clone(&native_timings)),
            startup_phases,
            None,
            Arc::new(NoticeQueue::new()),
        );

        // Non-Lua Tier 1/3 mod appears in settings list!
        let mods = backend.mods();
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].mod_id, "native_tweaks");

        // Setting a clamped value persists `_config/native_tweaks.toml`, updates live native TOML,
        // and emits `config.changed` on the shared event bus.
        let stored = backend
            .set("native_tweaks", "general.multiplier", json!(99.0))
            .expect("set clamped multiplier");
        assert_eq!(stored, json!(3.0));
        let override_text =
            fs::read_to_string(mods_dir.join("_config").join("native_tweaks.toml")).unwrap();
        assert!(override_text.contains("multiplier = 3.0"));
        let live_toml = native_configs
            .lock()
            .unwrap()
            .get("native_tweaks")
            .cloned()
            .expect("native_configs updated");
        assert!(live_toml.contains("multiplier = 3.0"));
        assert_eq!(seen_events.lock().unwrap().len(), 1);
        assert_eq!(seen_events.lock().unwrap()[0]["mod_id"], "native_tweaks");
        assert_eq!(seen_events.lock().unwrap()[0]["key"], "general.multiplier");

        // Native plugin supervisor state & rich fields reflected in Mod Status!
        let statuses = backend.mod_statuses();
        assert_eq!(statuses[0].status, ModStatusKind::Suspended);
        assert_eq!(statuses[0].codes, vec!["FX-W430"]);
        assert_eq!(statuses[0].load_order_index, Some(1));
        assert_eq!(statuses[0].tier_summary, "Native plugin");

        // Native timings and startup phases reflected in Mod Profiler!
        let prof = backend.mod_profiler().expect("profiler snapshot");
        assert_eq!(prof.startup_phases.len(), 1);
        assert_eq!(prof.entries.len(), 1);
        assert_eq!(prof.entries[0].kind, ModProfilerKind::Native);
        assert!((prof.entries[0].avg_ms - 0.42).abs() < 1e-6);

        // FableExt Settings editor updates `_config/fablex.toml` atomically & updates live [lua] budget.
        backend
            .update_core_setting("lua", "frame_budget_ms", json!(4.5))
            .expect("update lua budget");
        let core = backend.core_settings().expect("core settings");
        assert!((core.lua_frame_budget_ms - 4.5).abs() < 1e-6);
        assert_eq!(
            script_host.frame_settings().budget,
            std::time::Duration::from_micros(4500)
        );

        native_states
            .lock()
            .unwrap()
            .insert("native_tweaks".to_owned(), SupervisorState::Quarantined);
        let statuses = backend.mod_statuses();
        assert_eq!(statuses[0].status, ModStatusKind::Quarantined);
        assert_eq!(statuses[0].codes, vec!["FX-E401"]);
    }
}
