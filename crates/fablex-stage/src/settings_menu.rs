//! Installs the optional mod settings menu (`fablex-settings-menu`) once mods are loaded,
//! wiring the pinned **Mod Status** view to live Lua/supervisor status, `[Reload Lua]`,
//! `_config/disabled_mods.toml` persistence, and `_runtime/logs/support_summary.txt` export.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fablex_script::{ConfigChangeSource, ModSettings, ModVmStatus, ScriptHost};
use fablex_settings_menu::{
    install, InstalledMenu, MenuOptions, ModStatusEntry, ModStatusKind, PauseMenuAdapter,
    SettingsBackend,
};
use forzatech_bridge::ForzaTechBridge;
use serde_json::Value;

use crate::boot::{load_user_disabled_mods, set_user_mod_disabled};
use crate::notices::{NoticeQueue, NoticeSeverity};

static INSTALLED: Mutex<Option<InstalledMenu>> = Mutex::new(None);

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
}

/// Live `SettingsBackend` backing the in-game F10 settings menu.
struct StageSettingsBackend {
    mods_dir: PathBuf,
    game_build_label: String,
    script_host: Arc<ScriptHost>,
    catalog: Vec<ModCatalogEntry>,
    user_disabled: Mutex<BTreeSet<String>>,
    notices: Arc<NoticeQueue>,
}

impl StageSettingsBackend {
    fn new(
        mods_dir: PathBuf,
        game_build_label: String,
        script_host: Arc<ScriptHost>,
        catalog: Vec<ModCatalogEntry>,
        notices: Arc<NoticeQueue>,
    ) -> Self {
        let initial_disabled = load_user_disabled_mods(&mods_dir);
        Self {
            mods_dir,
            game_build_label,
            script_host,
            catalog,
            user_disabled: Mutex::new(initial_disabled),
            notices,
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

impl SettingsBackend for StageSettingsBackend {
    fn mods(&self) -> Vec<ModSettings> {
        self.script_host.mods_with_settings()
    }

    fn set(&self, mod_id: &str, key: &str, value: Value) -> Result<Value, String> {
        self.script_host
            .set_mod_config_value(mod_id, key, value, ConfigChangeSource::Menu)
            .map_err(|e| e.to_string())
    }

    fn has_status_page(&self) -> bool {
        true
    }

    fn mod_statuses(&self) -> Vec<ModStatusEntry> {
        let disabled_next = self
            .user_disabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let loaded_lua: BTreeSet<String> = self.script_host.loaded_mod_ids().into_iter().collect();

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
                    match self.script_host.mod_status(&item.mod_id) {
                        Some(ModVmStatus::Quarantined) => {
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
                        Some(ModVmStatus::Suspended) => (
                            ModStatusKind::Suspended,
                            Some("Temporarily suspended after repeated frame faults".to_owned()),
                            vec!["FX-W430".to_owned()],
                        ),
                        Some(ModVmStatus::Active) | None => {
                            (ModStatusKind::Active, None, Vec::new())
                        }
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
                }
            })
            .collect()
    }

    fn has_profiler_page(&self) -> bool {
        true
    }

    fn mod_profiler(&self) -> Option<fablex_settings_menu::ModProfilerSnapshot> {
        Some(fablex_settings_menu::profiler_snapshot_from_host(
            &self.script_host,
        ))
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
        Ok(())
    }

    fn export_support_summary(&self) -> Result<String, String> {
        let statuses = self.mod_statuses();
        write_support_summary(&self.mods_dir, &self.game_build_label, &statuses)
    }
}

/// Writes a plain-text support summary to `<mods_dir>/_runtime/logs/support_summary.txt`.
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
    out.push_str(&format!("Mods Folder: {}\n\n", mods_dir.display()));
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
                        reason,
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
                        reason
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
                out.push_str(line);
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
