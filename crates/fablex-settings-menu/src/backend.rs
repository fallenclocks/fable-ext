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

/// One row on the pinned F10 **Mod Profiler** view (AUD-08).
#[derive(Debug, Clone, PartialEq)]
pub struct ModProfilerEntry {
    /// Canonical `mod_id`.
    pub mod_id: String,
    /// Exponential moving average frame time in milliseconds.
    pub avg_ms: f64,
    /// Worst observed single-frame time in milliseconds.
    pub peak_ms: f64,
    /// Most recent frame time in milliseconds.
    pub last_ms: f64,
    /// Total frames postponed by the shared frame budget.
    pub deferred: u64,
    /// Longest streak of consecutive frames waiting for a tick.
    pub max_tick_wait_frames: u64,
    /// Per-frame instruction-budget overruns (`FX-W410`).
    pub overruns: u64,
    /// Current throttling cadence (`1` = every frame, `2` = every 2nd, up to `8`).
    pub throttle_interval: u32,
    /// Active strikes inside the supervisor's rolling window.
    pub active_strikes: u32,
    /// Suspensions accrued since the last forgiveness or reload.
    pub suspensions: u32,
    /// Current lifecycle status (Active, Suspended, Quarantined, Disabled).
    pub status: ModStatusKind,
}

/// Live snapshot rendered by the pinned F10 **Mod Profiler** page.
#[derive(Debug, Clone, PartialEq)]
pub struct ModProfilerSnapshot {
    /// Shared per-frame Lua budget in milliseconds (`[lua_limits] frame_budget_ms`).
    pub budget_ms: f64,
    /// Slow-mod warning/throttling threshold in milliseconds (`[lua_limits] slow_mod_ms`).
    pub slow_mod_ms: f64,
    /// Whether slow-mod throttling is currently enabled.
    pub throttling_enabled: bool,
    /// Per-mod profiler rows.
    pub entries: Vec<ModProfilerEntry>,
}

/// Source of the mods shown in the menu and sink for the values and actions the player picks.
///
/// Bare [`ScriptHost`] implements the config + profiler subset; `fablex-stage` wraps [`ScriptHost`]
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

    /// Whether to pin the live **Mod Profiler** view in the left sidebar (AUD-08).
    fn has_profiler_page(&self) -> bool {
        false
    }

    /// Live per-mod frame timing and supervisor metrics for **Mod Profiler**.
    fn mod_profiler(&self) -> Option<ModProfilerSnapshot> {
        None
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

/// Builds a [`ModProfilerSnapshot`] directly from a live [`ScriptHost`].
#[must_use]
pub fn profiler_snapshot_from_host(host: &ScriptHost) -> ModProfilerSnapshot {
    let settings = host.frame_settings();
    let entries = host
        .frame_stats()
        .into_iter()
        .filter(|s| s.mod_id != "__fablex_console__")
        .map(|st| {
            let (active_strikes, suspensions) = host.supervisor_counts(&st.mod_id);
            let status = match host.mod_status(&st.mod_id) {
                Some(fablex_script::ModVmStatus::Quarantined) => ModStatusKind::Quarantined,
                Some(fablex_script::ModVmStatus::Suspended) => ModStatusKind::Suspended,
                Some(fablex_script::ModVmStatus::Active) | None => ModStatusKind::Active,
            };
            ModProfilerEntry {
                mod_id: st.mod_id,
                avg_ms: st.avg_ms,
                peak_ms: st.peak.as_secs_f64() * 1000.0,
                last_ms: st.last.as_secs_f64() * 1000.0,
                deferred: st.deferred,
                max_tick_wait_frames: st.max_tick_wait_frames,
                overruns: st.overruns,
                throttle_interval: st.interval,
                active_strikes,
                suspensions,
                status,
            }
        })
        .collect();
    ModProfilerSnapshot {
        budget_ms: settings.budget.as_secs_f64() * 1000.0,
        slow_mod_ms: settings.slow_mod.as_secs_f64() * 1000.0,
        throttling_enabled: settings.throttle_slow_mods,
        entries,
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

    fn has_profiler_page(&self) -> bool {
        !self.frame_stats().is_empty()
    }

    fn mod_profiler(&self) -> Option<ModProfilerSnapshot> {
        Some(profiler_snapshot_from_host(self))
    }
}
