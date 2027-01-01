//! Boot settings from `_config/fablex.toml` and the Stage 0 executable allowlist.
//!
//! ```toml
//! [boot]
//! # Only boot inside these executables (file names, case-insensitive). When absent, every
//! # executable boots except known helper processes (crash reporters, anti-cheat launchers).
//! allowed_exes = ["Fable.exe"]
//! # If no DX12 Present is seen this many seconds after Stage 0, run Stage 1 anyway
//! # (Lua and plugins load, but nothing ticks until a Present arrives). 0 disables.
//! stage1_fallback_seconds = 30
//!
//! [dev]
//! # Reload Lua scripts and _config/*.toml when they change on disk (mod authors only).
//! hot_reload = true
//! # Fire on_world_ready after this many presented frames. Only for test beds until the
//! # game's real "world loaded" point is hooked.
//! world_ready_after_frames = 600
//! ```
//!
//! Settings are read from the file only (not environment variables) because Steam drops the
//! environment when it relaunches a game.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Default maximum bytes kept for parked (uninstalled) mod co-save data (16 MiB).
pub const DEFAULT_COSAVE_PARKED_BYTES_MAX: usize = 16 * 1024 * 1024;

/// Policy when a save is loaded with a stale/unpaired co-save (`[cosave] on_unpaired`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UnpairedPolicy {
    /// Load the slot's stale co-save and warn (`FX-W036`). Default.
    #[default]
    Warn,
    /// Ignore the stale co-save and start with empty mod data for this save.
    StartEmpty,
}

/// One-shot marker file under `<mods_dir>/_config/` created by `Start-FableExt-SafeMode.cmd`
/// (`#277`). Consumed and deleted on the very next launch.
pub const SAFE_MODE_ONCE_FILE: &str = "safe_mode_once";

/// The same with the ending Windows adds to new text files, and hides.
pub const SAFE_MODE_ONCE_TXT_FILE: &str = "safe_mode_once.txt";

/// Which host hook drives FableExt's per-frame ticks (`[boot] tick_source`, `#271`).
///
/// Without the setting, `game.update` drives them when the ID table has it, else `Present`.
/// Mods must never assume which OS thread is the frame thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TickSource {
    /// Drive ticks from DXGI `Present`.
    #[default]
    Present,
    /// Drive ticks from the hooked `game.update` simulation tick. `Present` takes over while the
    /// ID is unavailable or the game does not call it.
    GameUpdate,
}

impl TickSource {
    /// Canonical string representation used in `fablex.toml` and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Present => "present",
            Self::GameUpdate => "game_update",
        }
    }

    /// Parses a `[boot] tick_source` string. `None` for `"auto"` and for unknown values.
    #[must_use]
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "present" => Some(Self::Present),
            "game_update" | "game-update" | "game.update" => Some(Self::GameUpdate),
            _ => None,
        }
    }
}

/// Boot-time mod loading safe mode (`[boot] safe_mode` in `fablex.toml`, `#277`).
///
/// Separate from `FABLEX_SAFE_MODE` / `--mode safe-mode` (which only disables the DX12 overlay).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BootSafeMode {
    /// Load all enabled mods normally.
    #[default]
    Off,
    /// Start FableExt and write logs, but load zero mods (no VFS/patches, Lua, or native plugins).
    NoMods,
    /// Load data and Lua mods, but skip native (DLL) plugins.
    NoNative,
}

impl BootSafeMode {
    /// Canonical string representation used in `fablex.toml` and `last_boot.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::NoMods => "no_mods",
            Self::NoNative => "no_native",
        }
    }

    /// Parses a string value from `[boot] safe_mode` or `_config/safe_mode_once`.
    #[must_use]
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "false" | "none" | "0" => Some(Self::Off),
            "no_mods" | "no-mods" | "nomods" | "all" | "true" | "1" | "" => Some(Self::NoMods),
            "no_native" | "no-native" | "nonative" => Some(Self::NoNative),
            _ => None,
        }
    }
}

/// Reads and deletes `<mods_dir>/_config/safe_mode_once` if present (`#277`).
///
/// An empty marker file defaults to [`BootSafeMode::NoMods`].
#[must_use]
pub fn consume_safe_mode_once(mods_dir: &Path) -> Option<BootSafeMode> {
    let path = [SAFE_MODE_ONCE_FILE, SAFE_MODE_ONCE_TXT_FILE]
        .iter()
        .map(|name| mods_dir.join("_config").join(name))
        .find(|path| path.is_file())?;
    let raw = fs::read_to_string(&path).unwrap_or_default();
    let _ = fs::remove_file(&path);
    Some(BootSafeMode::parse_str(&raw).unwrap_or(BootSafeMode::NoMods))
}

/// Mod supervisor policy settings (`[supervisor]` in `fablex.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupervisorConfig {
    /// Rolling strike window in frames (default `600`).
    pub window_frames: u64,
    /// Strikes inside the window that suspend the mod (default `3`).
    pub strikes_to_suspend: u32,
    /// First suspension length in frames; each later suspension doubles (default `600`).
    pub suspend_frames: u64,
    /// Suspensions allowed before the mod is quarantined (default `2`).
    pub max_suspensions: u32,
    /// Clean frames after which earlier suspensions are forgiven (default `36_000`).
    pub forgive_frames: u64,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            window_frames: 600,
            strikes_to_suspend: 3,
            suspend_frames: 600,
            max_suspensions: 2,
            forgive_frames: 36_000,
        }
    }
}

/// Default for [`BootConfig::stage1_fallback_seconds`].
pub const DEFAULT_STAGE1_FALLBACK_SECONDS: u64 = 30;

/// Helper executables that can load a proxy DLL from the game folder but must never get the
/// runtime. The proxy filters these too; this list is the second line of defence. Crash
/// reporters are also told by their name, see [`is_helper_exe`].
pub const BUILTIN_DENIED_EXES: &[&str] = &[
    "crashreportclient.exe",
    "unitycrashhandler64.exe",
    "steamerrorreporter.exe",
    "steamerrorreporter64.exe",
    "fablex-crashwatch.exe",
    "rundll32.exe",
    "easyanticheat_eos_setup.exe",
    "start_protected_game.exe",
    "beservice.exe",
    "bssndrpt64.exe",
];

/// `true` for a program that is never the game: one of [`BUILTIN_DENIED_EXES`], or any crash
/// reporter. A game's own crash reporter runs at the same time as the game, so booting there
/// would run every mod twice and replace the game's log.
///
/// Only names decide. "Another FableExt is already running" would also keep it out of a game
/// that is started by its launcher.
#[must_use]
pub fn is_helper_exe(exe_file_name: &str) -> bool {
    BUILTIN_DENIED_EXES
        .iter()
        .any(|d| d.eq_ignore_ascii_case(exe_file_name))
        || fablex_scene::safety_config::is_crash_reporter_exe(exe_file_name)
}

/// `[boot]` and boot-related `[dev]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootConfig {
    /// `boot.allowed_exes`; `None` means "any executable except helpers ([`is_helper_exe`])".
    pub allowed_exes: Option<Vec<String>>,
    /// `boot.stage1_fallback_seconds` (`0` disables the fallback).
    pub stage1_fallback_seconds: u64,
    /// `boot.safe_mode`: skip all mods (`no_mods`) or native plugins (`no_native`) for debugging (`#277`).
    pub safe_mode: BootSafeMode,
    /// `boot.tick_source`: which hook drives FableExt's per-frame ticks (`present` or `game_update`, `#271`).
    /// `None` (`auto`, the default) picks `game_update` when the ID table has `game.update`.
    pub tick_source: Option<TickSource>,
    /// `dev.world_ready_after_frames`: synthetic world-ready for test beds.
    pub dev_world_ready_after_frames: Option<u64>,
    /// `dev.hot_reload`: watch `scripts/` and `_config/` and reload Lua on change.
    pub dev_hot_reload: bool,
    /// `[dev] live_link`: tools of the same user may talk to the running game.
    pub dev_live_link: bool,
    /// `lua.frame_budget_ms`, in microseconds: shared Lua time per frame (`0` = no deferral).
    pub lua_frame_budget_us: u64,
    /// `lua.slow_mod_ms`, in microseconds: average per-frame cost that marks a mod slow.
    pub lua_slow_mod_us: u64,
    /// `lua.throttle_slow_mods`: throttle slow mods (`true`) or only warn (`false`).
    pub lua_throttle_slow_mods: bool,
    /// `lifecycle.save_dir`: the game's save folder (`%VAR%` expanded), which
    /// replaces the path of the ID table's `save_folder`.
    pub lifecycle_save_dir: Option<String>,
    /// `cosave.orphan_keep_saves`: saves an uninstalled mod's co-save data is kept for.
    pub cosave_orphan_keep_saves: u64,
    /// Explicit `cosave.orphan_keep_saves` setting when configured by the player (`None` = park by size limit).
    pub cosave_orphan_keep_saves_override: Option<u64>,
    /// `cosave.parked_bytes_max`: maximum bytes kept for uninstalled mods' parked data (default 16 MiB).
    pub cosave_parked_bytes_max: usize,
    /// `cosave.on_unpaired`: action when a loaded save's co-save is stale (`warn` or `start_empty`).
    pub cosave_on_unpaired: UnpairedPolicy,
    /// `cosave.actor_limit_kib` and `cosave.mod_actor_limit_mib`: per-actor data limits.
    pub cosave_actor_limits: fablex_sdk::ActorLimits,
    /// Combined global and actor record bytes per mod.
    pub cosave_mod_total_limit: usize,
    /// `cosave.backup_count`: number of rolling `.fablex.bak.N` backups kept per save slot (default `3`, `0` disables).
    pub cosave_backup_count: usize,
    /// `[pipelines.winners]`: player-pinned winning `mod_id` per seam (e.g. `"economy.price" => "better_shops"`).
    pub pipeline_winners: BTreeMap<String, String>,
    /// `[supervisor]`: mod fault supervision policy.
    pub supervisor: SupervisorConfig,
    /// `[vfs] strict_format_check` (default `false`): refuse recognized ForzaTech containers with newer version bytes / TFIT-encrypted `.slt` instead of mounting with warning.
    pub vfs_strict_format_check: bool,
    /// `[database] live_patches` (default `false`): mods may change values in the SQLite
    /// databases the game has open, through hooks on the game's SQLite functions.
    pub database_live_patches: bool,
    /// `[database] list_tables` (default `false`): for mod authors, note the names of the tables
    /// and columns in the databases the game opens.
    pub database_list_tables: bool,
}

/// Default rolling `.fablex.bak.N` backup count per save slot.
pub const DEFAULT_COSAVE_BACKUP_COUNT: usize = 3;

/// Default for [`BootConfig::lua_frame_budget_us`] (2 ms).
pub const DEFAULT_LUA_FRAME_BUDGET_US: u64 = 2_000;

/// Default for [`BootConfig::lua_slow_mod_us`] (1 ms).
pub const DEFAULT_LUA_SLOW_MOD_US: u64 = 1_000;

/// Largest accepted `lua.frame_budget_ms` / `lua.slow_mod_ms` (100 ms).
const MAX_LUA_TIMING_US: u64 = 100_000;

fn ms_to_us(value: &toml::Value) -> Option<u64> {
    let ms = value
        .as_float()
        .or_else(|| value.as_integer().map(|i| i as f64))?;
    if !ms.is_finite() || ms < 0.0 {
        return None;
    }
    Some(((ms * 1000.0).round() as u64).min(MAX_LUA_TIMING_US))
}

impl Default for BootConfig {
    fn default() -> Self {
        Self {
            allowed_exes: None,
            stage1_fallback_seconds: DEFAULT_STAGE1_FALLBACK_SECONDS,
            safe_mode: BootSafeMode::Off,
            tick_source: None,
            dev_world_ready_after_frames: None,
            dev_hot_reload: false,
            dev_live_link: false,
            lua_frame_budget_us: DEFAULT_LUA_FRAME_BUDGET_US,
            lua_slow_mod_us: DEFAULT_LUA_SLOW_MOD_US,
            lua_throttle_slow_mods: true,
            lifecycle_save_dir: None,
            cosave_orphan_keep_saves: fablex_sdk::DEFAULT_ORPHAN_KEEP_SAVES,
            cosave_orphan_keep_saves_override: None,
            cosave_parked_bytes_max: DEFAULT_COSAVE_PARKED_BYTES_MAX,
            cosave_on_unpaired: UnpairedPolicy::Warn,
            cosave_actor_limits: fablex_sdk::ActorLimits::default(),
            cosave_mod_total_limit: fablex_sdk::MAX_COSAVE_FILE_BYTES,
            cosave_backup_count: DEFAULT_COSAVE_BACKUP_COUNT,
            pipeline_winners: BTreeMap::new(),
            supervisor: SupervisorConfig::default(),
            vfs_strict_format_check: false,
            database_live_patches: false,
            database_list_tables: false,
        }
    }
}

impl BootConfig {
    /// `true` when a `[database]` setting needs the game's SQLite.
    #[must_use]
    pub const fn uses_databases(&self) -> bool {
        self.database_live_patches || self.database_list_tables
    }

    /// Reads `<mods_dir>/_config/fablex.toml`; a missing or invalid file gives the defaults.
    #[must_use]
    pub fn load(mods_dir: &Path) -> Self {
        fs::read_to_string(mods_dir.join("_config").join("fablex.toml"))
            .map(|raw| Self::parse(&raw))
            .unwrap_or_default()
    }

    /// Why FableExt ignores `<mods_dir>/_config/fablex.toml`, in one line, or `None` when the
    /// file is fine or missing (`FX-W005`).
    #[must_use]
    pub fn problem(mods_dir: &Path) -> Option<String> {
        let raw = fs::read(mods_dir.join("_config").join("fablex.toml")).ok()?;
        let Ok(text) = String::from_utf8(raw) else {
            return Some("it is not saved as UTF-8 text".to_owned());
        };
        let err = toml::from_str::<toml::Value>(&text).err()?;
        let line = err
            .span()
            .and_then(|span| text.get(..span.start))
            .map_or(1, |before| before.matches('\n').count() + 1);
        let why = err.message().lines().next().unwrap_or("cannot be read");
        Some(format!("line {line} has a mistake ({why})"))
    }

    pub(crate) fn apply_cosave_limits(&self, store: &mut fablex_sdk::CoSaveStore) {
        store.set_actor_limits(self.cosave_actor_limits);
        store.set_mod_total_limit(self.cosave_mod_total_limit);
    }

    /// Parses the TOML text of `fablex.toml`.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let mut cfg = Self::default();
        let Ok(val) = toml::from_str::<toml::Value>(raw) else {
            return cfg;
        };
        if let Some(boot) = val.get("boot") {
            if let Some(list) = boot.get("allowed_exes").and_then(toml::Value::as_array) {
                cfg.allowed_exes = Some(
                    list.iter()
                        .filter_map(toml::Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                );
            }
            if let Some(secs) = boot
                .get("stage1_fallback_seconds")
                .and_then(toml::Value::as_integer)
            {
                cfg.stage1_fallback_seconds = u64::try_from(secs).unwrap_or(0);
            }
            if let Some(sm) = boot.get("safe_mode") {
                if let Some(b) = sm.as_bool() {
                    cfg.safe_mode = if b {
                        BootSafeMode::NoMods
                    } else {
                        BootSafeMode::Off
                    };
                } else if let Some(s) = sm.as_str() {
                    if let Some(parsed) = BootSafeMode::parse_str(s) {
                        cfg.safe_mode = parsed;
                    }
                }
            }
            if let Some(ts) = boot.get("tick_source").and_then(toml::Value::as_str) {
                cfg.tick_source = TickSource::parse_str(ts);
            }
        }
        cfg.lifecycle_save_dir = val
            .get("lifecycle")
            .and_then(|l| l.get("save_dir"))
            .and_then(toml::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        if let Some(dev) = val.get("dev") {
            cfg.dev_world_ready_after_frames = dev
                .get("world_ready_after_frames")
                .and_then(toml::Value::as_integer)
                .and_then(|n| u64::try_from(n).ok())
                .filter(|n| *n > 0);
            cfg.dev_live_link = dev
                .get("live_link")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            cfg.dev_hot_reload = dev
                .get("hot_reload")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
        }
        if let Some(lua) = val.get("lua") {
            if let Some(us) = lua.get("frame_budget_ms").and_then(ms_to_us) {
                cfg.lua_frame_budget_us = us;
            }
            if let Some(us) = lua.get("slow_mod_ms").and_then(ms_to_us) {
                cfg.lua_slow_mod_us = us;
            }
            if let Some(on) = lua.get("throttle_slow_mods").and_then(toml::Value::as_bool) {
                cfg.lua_throttle_slow_mods = on;
            }
        }
        if let Some(cosave) = val.get("cosave") {
            let positive = |key: &str| {
                cosave
                    .get(key)
                    .and_then(toml::Value::as_integer)
                    .and_then(|n| u64::try_from(n).ok())
            };
            if let Some(n) = positive("orphan_keep_saves") {
                let capped = n.min(10_000);
                cfg.cosave_orphan_keep_saves = capped;
                cfg.cosave_orphan_keep_saves_override = Some(capped);
            }
            if let Some(bytes) = positive("parked_bytes_max") {
                cfg.cosave_parked_bytes_max = bytes.min(256 * 1024 * 1024) as usize;
            }
            if let Some(mode) = cosave.get("on_unpaired").and_then(toml::Value::as_str) {
                match mode {
                    "warn" => cfg.cosave_on_unpaired = UnpairedPolicy::Warn,
                    "start_empty" => cfg.cosave_on_unpaired = UnpairedPolicy::StartEmpty,
                    _ => {}
                }
            }
            if let Some(mib) = positive("mod_total_limit_mib").filter(|n| *n > 0) {
                cfg.cosave_mod_total_limit = (mib.min(64) * 1024 * 1024) as usize;
            }
            if let Some(kib) = positive("actor_limit_kib").filter(|n| *n > 0) {
                cfg.cosave_actor_limits.bytes_per_actor = (kib.min(16 * 1024) * 1024) as usize;
            }
            if let Some(mib) = positive("mod_actor_limit_mib").filter(|n| *n > 0) {
                cfg.cosave_actor_limits.bytes_per_mod = (mib.min(64) * 1024 * 1024) as usize;
            }
            if let Some(count) = positive("backup_count") {
                cfg.cosave_backup_count = count.min(10) as usize;
            }
        }
        if let Some(winners) = val
            .get("pipelines")
            .and_then(|p| p.get("winners"))
            .and_then(toml::Value::as_table)
        {
            for (seam, winner) in winners {
                if let Some(mod_id) = winner.as_str().filter(|s| !s.trim().is_empty()) {
                    cfg.pipeline_winners.insert(seam.clone(), mod_id.to_owned());
                }
            }
        }
        if let Some(sup) = val.get("supervisor") {
            let positive = |key: &str| {
                sup.get(key)
                    .and_then(toml::Value::as_integer)
                    .and_then(|n| u64::try_from(n).ok())
            };
            if let Some(v) = positive("window_frames").filter(|n| *n > 0) {
                cfg.supervisor.window_frames = v;
            }
            if let Some(v) = positive("strikes_to_suspend").filter(|n| *n > 0) {
                cfg.supervisor.strikes_to_suspend = u32::try_from(v).unwrap_or(u32::MAX);
            }
            if let Some(v) = positive("suspend_frames").filter(|n| *n > 0) {
                cfg.supervisor.suspend_frames = v;
            }
            if let Some(v) = positive("max_suspensions") {
                cfg.supervisor.max_suspensions = u32::try_from(v).unwrap_or(u32::MAX);
            }
            if let Some(v) = positive("forgive_frames").filter(|n| *n > 0) {
                cfg.supervisor.forgive_frames = v;
            }
        }
        if let Some(strict) = val
            .get("vfs")
            .and_then(|v| v.get("strict_format_check"))
            .and_then(toml::Value::as_bool)
        {
            cfg.vfs_strict_format_check = strict;
        }
        if let Some(live) = val
            .get("database")
            .and_then(|v| v.get("live_patches"))
            .and_then(toml::Value::as_bool)
        {
            cfg.database_live_patches = live;
        }
        if let Some(list) = val
            .get("database")
            .and_then(|v| v.get("list_tables"))
            .and_then(toml::Value::as_bool)
        {
            cfg.database_list_tables = list;
        }
        cfg
    }
}

/// Decides whether the runtime may boot inside `exe_file_name` (for example `Fable.exe`).
///
/// This is the Stage 0 gate. The store-build / anti-cheat / online safety gate adds its own
/// verdict next to this call.
pub fn exe_allowed(exe_file_name: &str, cfg: &BootConfig) -> Result<(), String> {
    if let Some(ref allowed) = cfg.allowed_exes {
        if allowed
            .iter()
            .any(|a| a.eq_ignore_ascii_case(exe_file_name))
        {
            return Ok(());
        }
        return Err(format!(
            "'{exe_file_name}' is not in boot.allowed_exes ({})",
            allowed.join(", ")
        ));
    }
    if is_helper_exe(exe_file_name) {
        return Err(format!(
            "'{exe_file_name}' is a helper process, not the game"
        ));
    }
    Ok(())
}

/// File name of the current executable, or an empty string if it cannot be determined.
#[must_use]
pub fn current_exe_file_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

/// Player-toggled disabled-mod list persisted under `<mods_dir>/_config/disabled_mods.toml`.
pub const DISABLED_MODS_FILE: &str = "disabled_mods.toml";

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct DisabledModsDoc {
    #[serde(default)]
    disabled: Vec<String>,
}

/// Path to `<mods_dir>/_config/disabled_mods.toml`.
#[must_use]
pub fn disabled_mods_path(mods_dir: &Path) -> PathBuf {
    mods_dir.join("_config").join(DISABLED_MODS_FILE)
}

/// Loads the player's disabled-mod set from `<mods_dir>/_config/disabled_mods.toml`.
#[must_use]
pub fn load_user_disabled_mods(mods_dir: &Path) -> BTreeSet<String> {
    let path = disabled_mods_path(mods_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return BTreeSet::new();
    };
    let Ok(doc) = toml::from_str::<DisabledModsDoc>(&raw) else {
        return BTreeSet::new();
    };
    doc.disabled
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Atomically writes `disabled` to `<mods_dir>/_config/disabled_mods.toml`.
pub fn save_user_disabled_mods(mods_dir: &Path, disabled: &BTreeSet<String>) -> Result<(), String> {
    let path = disabled_mods_path(mods_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let doc = DisabledModsDoc {
        disabled: disabled.iter().cloned().collect(),
    };
    let mut text = String::from(
        "# Managed by FableExt Mod Settings (F10). Mods listed here stay disabled at boot.\n",
    );
    let body =
        toml::to_string_pretty(&doc).map_err(|e| format!("encode disabled_mods.toml: {e}"))?;
    text.push_str(&body);
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, text.as_bytes()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&path);
        fs::rename(&tmp, &path).map_err(|e| format!("commit {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Updates whether `mod_id` is disabled for the next launch in `<mods_dir>/_config/disabled_mods.toml`.
pub fn set_user_mod_disabled(
    mods_dir: &Path,
    mod_id: &str,
    disabled: bool,
) -> Result<BTreeSet<String>, String> {
    fablex_sdk::validate_mod_id(mod_id).map_err(|e| e.to_string())?;
    let mut set = load_user_disabled_mods(mods_dir);
    if disabled {
        set.insert(mod_id.to_owned());
    } else {
        set.remove(mod_id);
    }
    save_user_disabled_mods(mods_dir, &set)?;
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_cosave_budget_is_opt_in_and_bounded() {
        for (mib, expected) in [(0, 64), (-1, 64), (8, 8), (100, 64)] {
            let cfg = BootConfig::parse(&format!("[cosave]\nmod_total_limit_mib = {mib}"));
            let mut store = fablex_sdk::CoSaveStore::new();
            cfg.apply_cosave_limits(&mut store);
            assert_eq!(store.mod_total_limit(), expected * 1024 * 1024);
        }
    }

    #[test]
    fn defaults_allow_games_and_deny_helpers() {
        let cfg = BootConfig::default();
        assert!(exe_allowed("Fable.exe", &cfg).is_ok());
        assert!(exe_allowed("dummy-dx12-host.exe", &cfg).is_ok());
        assert!(exe_allowed("CrashReportClient.exe", &cfg).is_err());
        assert!(exe_allowed("RUNDLL32.EXE", &cfg).is_err());
        assert!(exe_allowed("REDEngineErrorReporter.exe", &cfg).is_err());
    }

    #[test]
    fn explicit_allowlist_is_exclusive_and_case_insensitive() {
        let cfg = BootConfig::parse("[boot]\nallowed_exes = [\"Fable.exe\"]\n");
        assert!(exe_allowed("fable.EXE", &cfg).is_ok());
        assert!(exe_allowed("Launcher.exe", &cfg).is_err());
        // The player's list wins over the name check.
        let cfg = BootConfig::parse("[boot]\nallowed_exes = [\"CrashReporter.exe\"]\n");
        assert!(exe_allowed("CrashReporter.exe", &cfg).is_ok());
    }

    #[test]
    fn parses_fallback_and_dev_settings() {
        let cfg = BootConfig::parse(
            "[boot]\nstage1_fallback_seconds = 0\n[dev]\nworld_ready_after_frames = 5\n[lifecycle]\nsave_dir = '%LOCALAPPDATA%\\Fable\\Saves'\n",
        );
        assert_eq!(cfg.stage1_fallback_seconds, 0);
        assert_eq!(cfg.dev_world_ready_after_frames, Some(5));
        assert_eq!(
            cfg.lifecycle_save_dir.as_deref(),
            Some("%LOCALAPPDATA%\\Fable\\Saves")
        );
        assert!(!cfg.dev_hot_reload);
        assert!(BootConfig::parse("[dev]\nhot_reload = true\n").dev_hot_reload);
        assert_eq!(BootConfig::parse("not toml ["), BootConfig::default());
        let lua = BootConfig::parse(
            "[lua]\nframe_budget_ms = 3.5\nslow_mod_ms = 2\nthrottle_slow_mods = false\n",
        );
        assert_eq!(lua.lua_frame_budget_us, 3_500);
        assert_eq!(lua.lua_slow_mod_us, 2_000);
        assert!(!lua.lua_throttle_slow_mods);
        let bad = BootConfig::parse("[lua]\nframe_budget_ms = -1\nslow_mod_ms = 9999\n");
        assert_eq!(bad.lua_frame_budget_us, DEFAULT_LUA_FRAME_BUDGET_US);
        assert_eq!(bad.lua_slow_mod_us, 100_000);
        let neg = BootConfig::parse("[boot]\nstage1_fallback_seconds = -3\n");
        assert_eq!(neg.stage1_fallback_seconds, 0);
    }

    #[test]
    fn parses_boot_safe_mode_and_consumes_one_shot_marker() {
        assert_eq!(BootConfig::default().safe_mode, BootSafeMode::Off);
        assert_eq!(
            BootConfig::parse("[boot]\nsafe_mode = \"no_mods\"\n").safe_mode,
            BootSafeMode::NoMods
        );
        assert_eq!(
            BootConfig::parse("[boot]\nsafe_mode = true\n").safe_mode,
            BootSafeMode::NoMods
        );
        assert_eq!(
            BootConfig::parse("[boot]\nsafe_mode = \"no_native\"\n").safe_mode,
            BootSafeMode::NoNative
        );
        assert_eq!(
            BootConfig::parse("[boot]\nsafe_mode = \"off\"\n").safe_mode,
            BootSafeMode::Off
        );

        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("_config");
        fs::create_dir_all(&cfg_dir).unwrap();
        let marker = cfg_dir.join(SAFE_MODE_ONCE_FILE);
        fs::write(&marker, "no_native\n").unwrap();
        assert_eq!(
            consume_safe_mode_once(tmp.path()),
            Some(BootSafeMode::NoNative)
        );
        assert!(!marker.exists(), "one-shot marker must be deleted on read");
        assert_eq!(consume_safe_mode_once(tmp.path()), None);
    }

    // End-to-end Windows execution of `scripts/release/Start-FableExt-SafeMode.cmd` now
    // lives in `crates/fablex-cli/tests/doctor.rs` so it can stage the real `fablex.exe`
    // binary under `_bin/fablex.exe` (AUD-02 removed PowerShell from the `.cmd` launcher).

    #[test]
    fn a_marker_that_windows_named_txt_counts() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("_config").join(SAFE_MODE_ONCE_TXT_FILE);
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, "").unwrap();
        assert_eq!(
            consume_safe_mode_once(tmp.path()),
            Some(BootSafeMode::NoMods)
        );
        assert!(!marker.exists());
    }

    #[test]
    fn a_broken_settings_file_says_which_line() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("_config").join("fablex.toml");
        assert_eq!(BootConfig::problem(tmp.path()), None);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "[ui]\noverlay_enabled = true\n").unwrap();
        assert_eq!(BootConfig::problem(tmp.path()), None);
        fs::write(&file, "[ui]\noverlay_enabled = yes\n").unwrap();
        let why = BootConfig::problem(tmp.path()).unwrap();
        assert!(why.contains("line 2"), "{why}");
        fs::write(&file, b"\xff\xfe[\0u\0i\0]\0").unwrap();
        let why = BootConfig::problem(tmp.path()).unwrap();
        assert!(why.contains("UTF-8"), "{why}");
    }

    #[test]
    fn parses_tick_source_with_auto_default() {
        assert_eq!(BootConfig::default().tick_source, None);
        for (raw, expected) in [
            ("game_update", Some(TickSource::GameUpdate)),
            ("present", Some(TickSource::Present)),
            ("auto", None),
            ("bogus", None),
        ] {
            let toml = format!("[boot]\ntick_source = \"{raw}\"\n");
            assert_eq!(BootConfig::parse(&toml).tick_source, expected, "{raw}");
        }
    }

    #[test]
    fn live_database_patches_are_off_unless_switched_on() {
        assert!(!BootConfig::default().database_live_patches);
        assert!(!BootConfig::parse("[database]\nlive_patches = 1\n").database_live_patches);
        assert!(BootConfig::parse("[database]\nlive_patches = true\n").database_live_patches);
        assert!(!BootConfig::default().uses_databases());
        let lists = BootConfig::parse("[database]\nlist_tables = true\n");
        assert!(lists.uses_databases() && !lists.database_live_patches);
    }

    #[test]
    fn parses_vfs_strict_format_check_and_persists_disabled_mods_toml() {
        assert!(!BootConfig::default().vfs_strict_format_check);
        assert!(BootConfig::parse("[vfs]\nstrict_format_check = true\n").vfs_strict_format_check);
        assert!(!BootConfig::parse("[vfs]\nstrict_format_check = false\n").vfs_strict_format_check);

        let tmp = tempfile::tempdir().unwrap();
        assert!(load_user_disabled_mods(tmp.path()).is_empty());
        let s1 = set_user_mod_disabled(tmp.path(), "broken_mod", true).unwrap();
        assert!(s1.contains("broken_mod"));
        assert_eq!(load_user_disabled_mods(tmp.path()), s1);
        let s2 = set_user_mod_disabled(tmp.path(), "broken_mod", false).unwrap();
        assert!(s2.is_empty());
        assert!(load_user_disabled_mods(tmp.path()).is_empty());
    }
}
